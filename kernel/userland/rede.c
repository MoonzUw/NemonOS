/*
 * rede: teste de sockets, poll, select, epoll e eventfd do NemonOS.
 * Tudo no próprio computador: Unix sockets, socketpair e TCP/UDP no 127.0.0.1,
 * com servidores em threads.
 */
#define _GNU_SOURCE
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <netdb.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <poll.h>
#include <pthread.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/epoll.h>
#include <sys/eventfd.h>
#include <sys/select.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <time.h>
#include <unistd.h>

static int falhas = 0;
#define CONFERE(cond, nome) do { int _ok = (cond); printf("%-40s %s\n", nome, _ok ? "ok" : "FALHOU"); if (!_ok) falhas++; } while (0)

static long agora_ms(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec * 1000 + t.tv_nsec / 1000000;
}

/* lê exatamente n bytes */
static int le_tudo(int fd, void *buf, size_t n) {
    size_t f = 0;
    while (f < n) {
        ssize_t r = read(fd, (char *)buf + f, n - f);
        if (r <= 0) return -1;
        f += r;
    }
    return 0;
}

/* ---- servidor de eco (uma conexão) ---- */
static void *eco(void *arg) {
    int ls = (int)(long)arg;
    int c = accept(ls, NULL, NULL);
    char buf[4096];
    ssize_t n;
    while ((n = read(c, buf, sizeof buf)) > 0) {
        size_t f = 0;
        while (f < (size_t)n) f += write(c, buf + f, n - f);
    }
    close(c);
    return NULL;
}

/* ---- cliente que conecta e manda uma mensagem (para o teste de epoll) ---- */
static int porta_epoll;
static void *cliente_epoll(void *arg) {
    long id = (long)arg;
    usleep(10000 * id);
    int s = socket(AF_INET, SOCK_STREAM, 0);
    struct sockaddr_in a = {0};
    a.sin_family = AF_INET;
    a.sin_port = htons(porta_epoll);
    a.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    connect(s, (struct sockaddr *)&a, sizeof a);
    char msg[32];
    int n = snprintf(msg, sizeof msg, "cliente %ld", id);
    write(s, msg, n);
    char r[8];
    read(s, r, 2); /* espera o "ok" do servidor */
    close(s);
    return NULL;
}

static int efd;
static void *acorda(void *a) {
    (void)a;
    usleep(50000);
    uint64_t v = 3;
    write(efd, &v, 8);
    return NULL;
}

int main(void) {
    printf("== teste de rede do NemonOS ==\n");
    signal(SIGPIPE, SIG_IGN);
    char buf[256];

    /* 1. socketpair */
    int sp[2];
    socketpair(AF_UNIX, SOCK_STREAM, 0, sp);
    write(sp[0], "ping", 4);
    int n = read(sp[1], buf, sizeof buf);
    write(sp[1], "pong", 4);
    int m = read(sp[0], buf + 10, sizeof buf - 10);
    CONFERE(n == 4 && m == 4 && !memcmp(buf, "ping", 4) && !memcmp(buf + 10, "pong", 4), "socketpair: ida e volta");
    close(sp[1]);
    CONFERE(read(sp[0], buf, sizeof buf) == 0, "socketpair: fim de arquivo ao fechar");
    close(sp[0]);

    /* 2. Unix stream por caminho, servidor numa thread */
    int us = socket(AF_UNIX, SOCK_STREAM, 0);
    struct sockaddr_un ua = {0};
    ua.sun_family = AF_UNIX;
    strcpy(ua.sun_path, "/tmp/eco.sock");
    int b1 = bind(us, (struct sockaddr *)&ua, sizeof ua);
    listen(us, 4);
    pthread_t t;
    pthread_create(&t, NULL, eco, (void *)(long)us);
    int uc = socket(AF_UNIX, SOCK_STREAM, 0);
    int c1 = connect(uc, (struct sockaddr *)&ua, sizeof ua);
    write(uc, "ola unix", 8);
    int r1 = le_tudo(uc, buf, 8);
    close(uc);
    pthread_join(t, NULL);
    close(us);
    CONFERE(b1 == 0 && c1 == 0 && r1 == 0 && !memcmp(buf, "ola unix", 8), "Unix socket: servidor de eco");

    /* 3. TCP no loopback: porta escolhida pelo sistema, nome "localhost", 1 MB de eco */
    int ts = socket(AF_INET, SOCK_STREAM, 0);
    int um = 1;
    setsockopt(ts, SOL_SOCKET, SO_REUSEADDR, &um, sizeof um);
    struct sockaddr_in ta = {0};
    ta.sin_family = AF_INET;
    ta.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    bind(ts, (struct sockaddr *)&ta, sizeof ta);
    socklen_t tl = sizeof ta;
    getsockname(ts, (struct sockaddr *)&ta, &tl);
    listen(ts, 8);
    pthread_create(&t, NULL, eco, (void *)(long)ts);
    char porta[16];
    snprintf(porta, sizeof porta, "%d", ntohs(ta.sin_port));
    struct addrinfo dica = {0}, *res = NULL;
    dica.ai_family = AF_INET;
    dica.ai_socktype = SOCK_STREAM;
    int g = getaddrinfo("localhost", porta, &dica, &res);
    int tc = socket(AF_INET, SOCK_STREAM, 0);
    int c2 = res ? connect(tc, res->ai_addr, res->ai_addrlen) : -1;
    setsockopt(tc, IPPROTO_TCP, TCP_NODELAY, &um, sizeof um);
    size_t total = 1024 * 1024;
    char *envio = malloc(total), *volta = malloc(total);
    for (size_t i = 0; i < total; i++) envio[i] = (char)(i * 7 + 3);
    size_t enviado = 0, recebido = 0;
    /* manda e recebe intercalado (o buffer do eco tem limite) */
    fcntl(tc, F_SETFL, O_NONBLOCK);
    long t0 = agora_ms();
    while (recebido < total && agora_ms() - t0 < 20000) {
        if (enviado < total) {
            ssize_t k = write(tc, envio + enviado, total - enviado > 65536 ? 65536 : total - enviado);
            if (k > 0) enviado += k;
        }
        ssize_t k = read(tc, volta + recebido, total - recebido);
        if (k > 0) recebido += k;
        else if (k < 0 && errno == EAGAIN) {
            struct pollfd pf = {tc, POLLIN, 0};
            poll(&pf, 1, 10);
        }
    }
    struct sockaddr_in pa;
    socklen_t pl = sizeof pa;
    getpeername(tc, (struct sockaddr *)&pa, &pl);
    close(tc);
    pthread_join(t, NULL);
    close(ts);
    CONFERE(g == 0 && c2 == 0, "TCP: getaddrinfo(localhost) + connect");
    CONFERE(recebido == total && !memcmp(envio, volta, total), "TCP: eco de 1 MB (não bloqueante + poll)");
    CONFERE(pa.sin_port == ta.sin_port && pa.sin_addr.s_addr == htonl(INADDR_LOOPBACK), "TCP: getpeername");
    freeaddrinfo(res);
    free(envio);
    free(volta);

    /* 4. UDP no loopback */
    int ua1 = socket(AF_INET, SOCK_DGRAM, 0), ua2 = socket(AF_INET, SOCK_DGRAM, 0);
    struct sockaddr_in d1 = {0}, de;
    d1.sin_family = AF_INET;
    d1.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    bind(ua1, (struct sockaddr *)&d1, sizeof d1);
    socklen_t dl = sizeof d1;
    getsockname(ua1, (struct sockaddr *)&d1, &dl);
    sendto(ua2, "datagrama", 9, 0, (struct sockaddr *)&d1, sizeof d1);
    socklen_t el = sizeof de;
    n = recvfrom(ua1, buf, sizeof buf, 0, (struct sockaddr *)&de, &el);
    sendto(ua1, "resposta", 8, 0, (struct sockaddr *)&de, el);
    m = recv(ua2, buf + 20, sizeof buf - 20, 0);
    CONFERE(n == 9 && m == 8 && !memcmp(buf, "datagrama", 9) && !memcmp(buf + 20, "resposta", 8), "UDP: sendto/recvfrom e resposta");
    close(ua1);
    close(ua2);

    /* 5. poll com prazo (nada chega) e com dado */
    int pp[2];
    if (pipe(pp) != 0) return 1;
    struct pollfd pf = {pp[0], POLLIN, 0};
    long a0 = agora_ms();
    int pr = poll(&pf, 1, 100);
    long dt = agora_ms() - a0;
    write(pp[1], "x", 1);
    int pr2 = poll(&pf, 1, 1000);
    CONFERE(pr == 0 && dt >= 95 && dt < 400 && pr2 == 1 && (pf.revents & POLLIN), "poll: prazo de 100 ms e POLLIN");

    /* 6. select */
    fd_set rs;
    FD_ZERO(&rs);
    FD_SET(pp[0], &rs);
    struct timeval tv = {0, 100000};
    int sr = select(pp[0] + 1, &rs, NULL, NULL, &tv);
    CONFERE(sr == 1 && FD_ISSET(pp[0], &rs), "select: pipe pronto");
    close(pp[0]);
    close(pp[1]);

    /* 7. eventfd acordando um epoll_wait vindo de outra thread */
    efd = eventfd(0, 0);
    int ep = epoll_create1(0);
    struct epoll_event ev = {.events = EPOLLIN, .data.u64 = 77};
    epoll_ctl(ep, EPOLL_CTL_ADD, efd, &ev);
    pthread_create(&t, NULL, acorda, NULL);
    struct epoll_event out[4];
    a0 = agora_ms();
    int en = epoll_wait(ep, out, 4, 2000);
    dt = agora_ms() - a0;
    uint64_t val = 0;
    read(efd, &val, 8);
    pthread_join(t, NULL);
    CONFERE(en == 1 && out[0].data.u64 == 77 && val == 3 && dt >= 40 && dt < 1000, "eventfd + epoll_wait entre threads");
    close(efd);
    close(ep);

    /* 8. servidor com epoll atendendo 3 clientes */
    int es = socket(AF_INET, SOCK_STREAM | SOCK_NONBLOCK, 0);
    struct sockaddr_in eaddr = {0};
    eaddr.sin_family = AF_INET;
    eaddr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    bind(es, (struct sockaddr *)&eaddr, sizeof eaddr);
    socklen_t ealen = sizeof eaddr;
    getsockname(es, (struct sockaddr *)&eaddr, &ealen);
    porta_epoll = ntohs(eaddr.sin_port);
    listen(es, 8);
    ep = epoll_create1(0);
    ev.events = EPOLLIN;
    ev.data.fd = es;
    epoll_ctl(ep, EPOLL_CTL_ADD, es, &ev);
    pthread_t cl[3];
    for (long i = 0; i < 3; i++) pthread_create(&cl[i], NULL, cliente_epoll, (void *)(i + 1));
    int recebidas = 0, conexoes = 0;
    a0 = agora_ms();
    while (recebidas < 3 && agora_ms() - a0 < 5000) {
        int k = epoll_wait(ep, out, 4, 500);
        for (int i = 0; i < k; i++) {
            if (out[i].data.fd == es) {
                int c;
                while ((c = accept4(es, NULL, NULL, SOCK_NONBLOCK)) >= 0) {
                    struct epoll_event ce = {.events = EPOLLIN | EPOLLET, .data.fd = c};
                    epoll_ctl(ep, EPOLL_CTL_ADD, c, &ce);
                    conexoes++;
                }
            } else {
                int c = out[i].data.fd;
                ssize_t r = read(c, buf, sizeof buf);
                if (r > 0 && !strncmp(buf, "cliente", 7)) {
                    recebidas++;
                    write(c, "ok", 2);
                }
                if (r == 0) close(c);
            }
        }
    }
    for (int i = 0; i < 3; i++) pthread_join(cl[i], NULL);
    close(ep);
    close(es);
    CONFERE(conexoes == 3 && recebidas == 3, "epoll: servidor com 3 clientes (EPOLLET)");

    /* 9. erros */
    int x = socket(AF_INET, SOCK_STREAM, 0);
    struct sockaddr_in fe = {0};
    fe.sin_family = AF_INET;
    fe.sin_port = htons(1);
    fe.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    int r = connect(x, (struct sockaddr *)&fe, sizeof fe);
    int e1 = errno;
    close(x);
    CONFERE(r == -1 && e1 == ECONNREFUSED, "connect sem servidor: ECONNREFUSED");

    /* 9b. rede de verdade: sem placa, ENETUNREACH; com placa, connect não bloqueante
       para o gateway numa porta fechada (resposta: ECONNREFUSED pelo SO_ERROR) */
    unsigned gw = 0;
    FILE *rt = fopen("/proc/net/route", "r");
    if (rt) {
        char l[256], ifn[16];
        unsigned dst, g;
        while (fgets(l, sizeof l, rt))
            if (sscanf(l, "%15s %x %x", ifn, &dst, &g) == 3 && dst == 0 && g != 0) gw = g;
        fclose(rt);
    }
    x = socket(AF_INET, SOCK_STREAM | SOCK_NONBLOCK, 0);
    struct sockaddr_in ge = {0};
    ge.sin_family = AF_INET;
    ge.sin_port = htons(9);
    if (gw) ge.sin_addr.s_addr = gw; /* já está na ordem da rede */
    else inet_pton(AF_INET, "8.8.8.8", &ge.sin_addr);
    int r2 = connect(x, (struct sockaddr *)&ge, sizeof ge);
    int e2 = errno;
    if (!gw) {
        CONFERE(r2 == -1 && e2 == ENETUNREACH, "sem rede: ENETUNREACH");
    } else {
        struct pollfd gp = {x, POLLOUT, 0};
        int pr3 = poll(&gp, 1, 3000);
        int soerr = 0;
        socklen_t sl = sizeof soerr;
        getsockopt(x, SOL_SOCKET, SO_ERROR, &soerr, &sl);
        if (pr3 == 0) printf("%-40s %s\n", "rede: gateway não respondeu (pulado)", "--");
        else CONFERE(r2 == -1 && e2 == EINPROGRESS && soerr == ECONNREFUSED, "rede: connect não bloqueante (EINPROGRESS + SO_ERROR)");
    }
    close(x);

    /* 10. escrever com o outro lado fechado: EPIPE */
    socketpair(AF_UNIX, SOCK_STREAM, 0, sp);
    close(sp[1]);
    r = send(sp[0], "x", 1, MSG_NOSIGNAL);
    e1 = errno;
    close(sp[0]);
    CONFERE(r == -1 && e1 == EPIPE, "outro lado fechado: EPIPE");

    /* 11. recv não bloqueante sem dados */
    socketpair(AF_UNIX, SOCK_STREAM | SOCK_NONBLOCK, 0, sp);
    r = recv(sp[0], buf, 10, 0);
    e1 = errno;
    shutdown(sp[1], SHUT_WR);
    r2 = recv(sp[0], buf, 10, 0);
    close(sp[0]);
    close(sp[1]);
    CONFERE(r == -1 && e1 == EAGAIN && r2 == 0, "não bloqueante: EAGAIN; shutdown: EOF");

    printf(falhas ? "%d teste(s) FALHARAM\n" : "tudo certo!\n", falhas);
    return falhas != 0;
}

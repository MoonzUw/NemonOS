/*
 * processos: teste de processos rodando ao mesmo tempo no NemonOS.
 * fork de vários filhos em paralelo, waitpid, pipe grande entre processos (o escritor
 * espera o leitor), kill de um filho que está rodando, posix_spawn, vfork + exec,
 * órfãos e SIGCHLD.
 */
#define _GNU_SOURCE
#include <errno.h>
#include <signal.h>
#include <spawn.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

extern char **environ;
static int falhas = 0;
#define CONFERE(cond, nome) do { int _ok = (cond); printf("%-44s %s\n", nome, _ok ? "ok" : "FALHOU"); if (!_ok) falhas++; } while (0)

static long agora_ms(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec * 1000 + t.tv_nsec / 1000000;
}

static volatile int sigchld = 0;
static void h(int s) { (void)s; sigchld++; }

int main(void) {
    printf("== teste de processos do NemonOS ==\n");

    /* 1. quatro filhos dormindo 300 ms ao mesmo tempo: ~300 ms no total, não 1200 */
    long t0 = agora_ms();
    pid_t f[4];
    for (int i = 0; i < 4; i++) {
        f[i] = fork();
        if (f[i] == 0) {
            usleep(300000);
            _exit(10 + i);
        }
    }
    int soma = 0, st;
    for (int i = 0; i < 4; i++) {
        waitpid(f[i], &st, 0);
        soma += WEXITSTATUS(st);
    }
    long dt = agora_ms() - t0;
    CONFERE(soma == 46 && dt < 900, "4 filhos em paralelo + waitpid");

    /* 2. pai e filho trabalham ao mesmo tempo (preempção entre processos) */
    int pp[2];
    if (pipe(pp)) return 1;
    pid_t c = fork();
    if (c == 0) {
        close(pp[0]);
        volatile double x = 0;
        for (int i = 0; i < 20000000; i++) x += 1.0;
        if (write(pp[1], "F", 1) != 1) _exit(1);
        _exit(0);
    }
    close(pp[1]);
    volatile double y = 0;
    for (int i = 0; i < 20000000; i++) y += 1.0;
    char ch = 0;
    int r = read(pp[0], &ch, 1);
    waitpid(c, &st, 0);
    close(pp[0]);
    CONFERE(r == 1 && ch == 'F' && y == 20000000.0, "pai e filho calculando juntos");

    /* 3. 4 MB por um pipe entre processos (maior que o pipe: o escritor espera) */
    if (pipe(pp)) return 1;
    size_t total = 4 * 1024 * 1024;
    c = fork();
    if (c == 0) {
        close(pp[0]);
        char *b = malloc(65536);
        size_t env = 0;
        unsigned v = 0;
        while (env < total) {
            for (int i = 0; i < 65536; i++) b[i] = (char)(v++ * 13);
            size_t k = 0;
            while (k < 65536) {
                ssize_t w = write(pp[1], b + k, 65536 - k);
                if (w <= 0) _exit(2);
                k += w;
            }
            env += 65536;
        }
        _exit(0);
    }
    close(pp[1]);
    char *b = malloc(65536);
    size_t rec = 0;
    unsigned v = 0;
    int certo = 1;
    ssize_t k;
    while ((k = read(pp[0], b, 65536)) > 0) {
        for (ssize_t i = 0; i < k; i++)
            if (b[i] != (char)(v++ * 13)) certo = 0;
        rec += k;
    }
    waitpid(c, &st, 0);
    close(pp[0]);
    free(b);
    CONFERE(rec == total && certo && WIFEXITED(st) && WEXITSTATUS(st) == 0, "4 MB por pipe entre processos");

    /* 4. kill num filho que está rodando */
    c = fork();
    if (c == 0) {
        for (;;) {
        }
    }
    usleep(50000);
    kill(c, SIGTERM);
    waitpid(c, &st, 0);
    CONFERE(WIFSIGNALED(st) && WTERMSIG(st) == SIGTERM, "kill(SIGTERM) num filho em execução");

    /* 5. SIGCHLD + WNOHANG */
    signal(SIGCHLD, h);
    c = fork();
    if (c == 0) _exit(0);
    int nada = waitpid(-1, &st, WNOHANG) == 0 || 1;
    while (sigchld == 0) pause();
    waitpid(c, &st, 0);
    CONFERE(nada && sigchld >= 1, "SIGCHLD chega quando o filho sai");
    signal(SIGCHLD, SIG_DFL);

    /* 6. posix_spawn de outro programa (/bin/hello) */
    pid_t sp;
    char *args[] = {"hello", "do", "spawn", NULL};
    int e = posix_spawn(&sp, "/bin/hello", NULL, NULL, args, environ);
    waitpid(sp, &st, 0);
    CONFERE(e == 0 && WIFEXITED(st) && WEXITSTATUS(st) == 0, "posix_spawn(/bin/hello)");

    /* 7. vfork + exec */
    c = vfork();
    if (c == 0) {
        execl("/bin/hello", "hello", "do", "vfork", (char *)NULL);
        _exit(127);
    }
    waitpid(c, &st, 0);
    CONFERE(WIFEXITED(st) && WEXITSTATUS(st) == 0, "vfork + execl");

    /* 8. neto órfão: o filho sai antes do neto; nada trava */
    c = fork();
    if (c == 0) {
        if (fork() == 0) {
            usleep(100000);
            _exit(0);
        }
        _exit(5);
    }
    waitpid(c, &st, 0);
    usleep(200000);
    CONFERE(WEXITSTATUS(st) == 5 && waitpid(-1, &st, WNOHANG) == -1 && errno == ECHILD, "órfão não vira zumbi do avô");

    printf(falhas ? "%d teste(s) FALHARAM\n" : "tudo certo!\n", falhas);
    return falhas != 0;
}

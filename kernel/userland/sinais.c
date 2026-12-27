/*
 * sinais: teste dos sinais do NemonOS.
 * Handlers, SA_SIGINFO, máscaras, alarm/pause, setitimer, SIGSEGV/SIGFPE tratados com
 * siglongjmp (em pilha alternativa), EINTR, SIGCHLD, sinal para uma thread,
 * sigtimedwait, SIGPIPE e o estado de ponto flutuante preservado pelo handler.
 */
#define _GNU_SOURCE
#include <errno.h>
#include <pthread.h>
#include <setjmp.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/syscall.h>
#include <sys/time.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

static int falhas = 0;
#define CONFERE(cond, nome) do { int _ok = (cond); printf("%-38s %s\n", nome, _ok ? "ok" : "FALHOU"); if (!_ok) falhas++; } while (0)

static volatile sig_atomic_t usr1 = 0, alrm = 0, chld = 0;
static volatile pid_t quem = 0;
static volatile int codigo = 0;
static volatile long tid_handler = 0;
static sigjmp_buf volta;
static volatile void *endereco_falha;

static void h_usr1(int s) { (void)s; usr1++; }
static void h_info(int s, siginfo_t *i, void *uc) { (void)s; (void)uc; quem = i->si_pid; codigo = i->si_code; }
static void h_alrm(int s) { (void)s; alrm++; }
static void h_chld(int s) { (void)s; chld++; }
static void h_tid(int s) { (void)s; tid_handler = syscall(SYS_gettid); }
static void h_segv(int s, siginfo_t *i, void *uc) {
    (void)s; (void)uc;
    endereco_falha = i->si_addr;
    siglongjmp(volta, 1);
}
static void h_fpu(int s) {
    (void)s;
    /* mexe nos registradores SSE dentro do handler */
    volatile double x = 3.0;
    for (int i = 0; i < 1000; i++) x = x * 1.0001 + 0.1;
    usr1 = (int)x;
}

static volatile long thread_tid = 0;
static void *espera(void *a) {
    (void)a;
    thread_tid = syscall(SYS_gettid);
    struct timespec t = {0, 300 * 1000 * 1000};
    nanosleep(&t, NULL);
    return NULL;
}

int main(void) {
    printf("== teste de sinais do NemonOS ==\n");
    struct sigaction sa;

    /* 1. handler simples */
    memset(&sa, 0, sizeof sa);
    sa.sa_handler = h_usr1;
    sigaction(SIGUSR1, &sa, NULL);
    raise(SIGUSR1);
    CONFERE(usr1 == 1, "handler simples (raise)");

    /* 2. SA_SIGINFO com kill() */
    memset(&sa, 0, sizeof sa);
    sa.sa_sigaction = h_info;
    sa.sa_flags = SA_SIGINFO;
    sigaction(SIGUSR2, &sa, NULL);
    kill(getpid(), SIGUSR2);
    CONFERE(quem == getpid() && codigo == SI_USER, "SA_SIGINFO: si_pid e si_code");

    /* 3. máscara: bloqueia, fica pendente, desbloqueia e chega */
    sigset_t m, velha, pend;
    sigemptyset(&m);
    sigaddset(&m, SIGUSR1);
    sigprocmask(SIG_BLOCK, &m, &velha);
    usr1 = 0;
    raise(SIGUSR1);
    sigpending(&pend);
    int pendente = sigismember(&pend, SIGUSR1) && usr1 == 0;
    sigprocmask(SIG_SETMASK, &velha, NULL);
    CONFERE(pendente && usr1 == 1, "sigprocmask + sigpending");

    /* 4. alarm + pause */
    memset(&sa, 0, sizeof sa);
    sa.sa_handler = h_alrm;
    sigaction(SIGALRM, &sa, NULL);
    alarm(1);
    pause();
    CONFERE(alrm == 1, "alarm(1) + pause()");

    /* 5. setitimer periódico + sigsuspend */
    struct itimerval it = {{0, 50000}, {0, 50000}};
    setitimer(ITIMER_REAL, &it, NULL);
    sigset_t vazio;
    sigemptyset(&vazio);
    while (alrm < 6) sigsuspend(&vazio);
    memset(&it, 0, sizeof it);
    setitimer(ITIMER_REAL, &it, NULL);
    CONFERE(alrm == 6, "setitimer 50 ms + sigsuspend (5x)");

    /* 6. nanosleep interrompido -> EINTR */
    struct itimerval um = {{0, 0}, {0, 100000}};
    setitimer(ITIMER_REAL, &um, NULL);
    struct timespec longo = {5, 0}, t0, t1;
    clock_gettime(CLOCK_MONOTONIC, &t0);
    int r = nanosleep(&longo, NULL);
    int e = errno;
    clock_gettime(CLOCK_MONOTONIC, &t1);
    long ms = (t1.tv_sec - t0.tv_sec) * 1000 + (t1.tv_nsec - t0.tv_nsec) / 1000000;
    CONFERE(r == -1 && e == EINTR && ms < 1000, "nanosleep interrompido (EINTR)");

    /* 7. SIGSEGV tratado numa pilha alternativa */
    stack_t ss;
    ss.ss_sp = malloc(64 * 1024);
    ss.ss_size = 64 * 1024;
    ss.ss_flags = 0;
    sigaltstack(&ss, NULL);
    memset(&sa, 0, sizeof sa);
    sa.sa_sigaction = h_segv;
    sa.sa_flags = SA_SIGINFO | SA_ONSTACK;
    sigaction(SIGSEGV, &sa, NULL);
    if (sigsetjmp(volta, 1) == 0) {
        volatile int *p = (int *)0x1234;
        *p = 7;
        CONFERE(0, "SIGSEGV tratado (siglongjmp)");
    } else {
        CONFERE(endereco_falha == (void *)0x1234, "SIGSEGV tratado (siglongjmp)");
    }

    /* 8. SIGFPE (divisão por zero) tratado */
    sigaction(SIGFPE, &sa, NULL);
    if (sigsetjmp(volta, 1) == 0) {
        volatile int z = 0;
        volatile int x = 10 / z;
        (void)x;
        CONFERE(0, "SIGFPE tratado");
    } else {
        CONFERE(1, "SIGFPE tratado");
    }

    /* 9. o handler mexe em SSE; os registradores do programa voltam iguais */
    memset(&sa, 0, sizeof sa);
    sa.sa_handler = h_fpu;
    sigaction(SIGUSR1, &sa, NULL);
    double a = 1.0;
    for (int i = 0; i < 100; i++) {
        a = a * 1.5 + 0.125;
        if (i == 50) raise(SIGUSR1);
    }
    double b = 1.0;
    for (int i = 0; i < 100; i++) b = b * 1.5 + 0.125;
    CONFERE(a == b, "SSE preservado pelo handler");

    /* 10. SIGCHLD quando o filho termina */
    memset(&sa, 0, sizeof sa);
    sa.sa_handler = h_chld;
    sigaction(SIGCHLD, &sa, NULL);
    pid_t f = fork();
    if (f == 0) _exit(3);
    int st;
    waitpid(f, &st, 0);
    CONFERE(chld == 1 && WIFEXITED(st) && WEXITSTATUS(st) == 3, "SIGCHLD + waitpid");

    /* 11. filho morto por sinal */
    f = fork();
    if (f == 0) {
        raise(SIGTERM);
        _exit(0);
    }
    waitpid(f, &st, 0);
    CONFERE(WIFSIGNALED(st) && WTERMSIG(st) == SIGTERM, "filho morto por SIGTERM");

    /* 12. sinal para uma thread específica */
    memset(&sa, 0, sizeof sa);
    sa.sa_handler = h_tid;
    sigaction(SIGUSR2, &sa, NULL);
    pthread_t th;
    pthread_create(&th, NULL, espera, NULL);
    while (!thread_tid) sched_yield();
    pthread_kill(th, SIGUSR2);
    pthread_join(th, NULL);
    CONFERE(tid_handler == thread_tid && tid_handler != getpid(), "pthread_kill: handler na thread certa");

    /* 13. sigtimedwait */
    sigemptyset(&m);
    sigaddset(&m, SIGUSR1);
    sigprocmask(SIG_BLOCK, &m, NULL);
    raise(SIGUSR1);
    siginfo_t si;
    struct timespec tmo = {0, 100 * 1000 * 1000};
    int s1 = sigtimedwait(&m, &si, &tmo);
    int s2 = sigtimedwait(&m, &si, &tmo);
    int e2 = errno;
    sigprocmask(SIG_UNBLOCK, &m, NULL);
    CONFERE(s1 == SIGUSR1 && s2 == -1 && e2 == EAGAIN, "sigtimedwait (pega e expira)");

    /* 14. SIGPIPE ignorado -> EPIPE */
    signal(SIGPIPE, SIG_IGN);
    int fds[2];
    if (pipe(fds) != 0) return 1;
    close(fds[0]);
    r = write(fds[1], "x", 1);
    e = errno;
    CONFERE(r == -1 && e == EPIPE, "pipe sem leitor: EPIPE");

    printf(falhas ? "%d teste(s) FALHARAM\n" : "tudo certo!\n", falhas);
    return falhas != 0;
}

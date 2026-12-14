/*
 * threads: teste das threads (pthreads) do NemonOS.
 * Exercita o escalonador preemptivo, futex (mutex, condição, join), sleep dentro de
 * threads, TLS por thread e se o SSE/AVX de cada thread sobrevive às trocas.
 */
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

#define N 4
#define VOLTAS 200000

static pthread_mutex_t trava = PTHREAD_MUTEX_INITIALIZER;
static long contador = 0;
static __thread int meu_id = -1; /* TLS: cada thread tem o seu */

static double conta(int semente) {
    /* conta de ponto flutuante longa e determinística: se a troca de thread
       estragar os registradores XMM, o resultado muda */
    double x = semente;
    for (int i = 0; i < 3000000; i++) x = x * 0.9999999 + 0.5;
    return x;
}

static void *trabalhador(void *arg) {
    int id = (int)(long)arg;
    meu_id = id;
    for (int i = 0; i < VOLTAS; i++) {
        pthread_mutex_lock(&trava);
        contador++;
        pthread_mutex_unlock(&trava);
    }
    double r = conta(id);
    struct timespec t = {0, 20 * 1000 * 1000};
    nanosleep(&t, NULL);
    if (meu_id != id) printf("ERRO: TLS da thread %d virou %d\n", id, meu_id);
    double *res = malloc(sizeof *res);
    *res = r;
    return res;
}

/* produtor/consumidor com variável de condição */
static pthread_mutex_t m2 = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t cheio = PTHREAD_COND_INITIALIZER, vazio = PTHREAD_COND_INITIALIZER;
static int fila[8], ini = 0, qtd = 0;

static void *produtor(void *arg) {
    (void)arg;
    for (int i = 1; i <= 1000; i++) {
        pthread_mutex_lock(&m2);
        while (qtd == 8) pthread_cond_wait(&vazio, &m2);
        fila[(ini + qtd) % 8] = i;
        qtd++;
        pthread_cond_signal(&cheio);
        pthread_mutex_unlock(&m2);
    }
    return NULL;
}

static void *consumidor(void *arg) {
    long *soma = arg;
    for (int i = 0; i < 1000; i++) {
        pthread_mutex_lock(&m2);
        while (qtd == 0) pthread_cond_wait(&cheio, &m2);
        *soma += fila[ini];
        ini = (ini + 1) % 8;
        qtd--;
        pthread_cond_signal(&vazio);
        pthread_mutex_unlock(&m2);
    }
    return NULL;
}

int main(void) {
    printf("== teste de threads do NemonOS ==\n");
    struct timespec t0, t1;
    clock_gettime(CLOCK_MONOTONIC, &t0);

    pthread_t th[N];
    for (long i = 0; i < N; i++) pthread_create(&th[i], NULL, trabalhador, (void *)i);
    int ok = 1;
    for (int i = 0; i < N; i++) {
        double *r;
        pthread_join(th[i], (void **)&r);
        double esperado = conta(i);
        printf("thread %d: conta = %.6f %s\n", i, *r, *r == esperado ? "(certo)" : "(ERRADO!)");
        if (*r != esperado) ok = 0;
        free(r);
    }
    printf("contador = %ld (esperado %d) %s\n", contador, N * VOLTAS, contador == N * VOLTAS ? "(certo)" : "(ERRADO!)");
    if (contador != N * VOLTAS) ok = 0;

    long soma = 0;
    pthread_t p, c;
    pthread_create(&c, NULL, consumidor, &soma);
    pthread_create(&p, NULL, produtor, NULL);
    pthread_join(p, NULL);
    pthread_join(c, NULL);
    printf("produtor/consumidor: soma = %ld (esperado 500500) %s\n", soma, soma == 500500 ? "(certo)" : "(ERRADO!)");
    if (soma != 500500) ok = 0;

    clock_gettime(CLOCK_MONOTONIC, &t1);
    long ms = (t1.tv_sec - t0.tv_sec) * 1000 + (t1.tv_nsec - t0.tv_nsec) / 1000000;
    printf("pid %d, thread principal tid %ld, %ld ms\n", getpid(), (long)syscall(SYS_gettid), ms);
    printf(ok ? "tudo certo!\n" : "FALHOU\n");
    return ok ? 0 : 1;
}

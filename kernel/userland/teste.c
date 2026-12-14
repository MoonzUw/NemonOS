/*
 * teste: programa Linux "de verdade", compilado com a glibc estática (gcc -static).
 * Exercita printf, malloc (brk e mmap), arquivos, diretórios, tempo e o ambiente.
 */
#include <dirent.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/utsname.h>
#include <time.h>
#include <unistd.h>

int main(int argc, char **argv) {
    printf("== teste da camada Linux do NemonOS (glibc estática) ==\n");

    struct utsname u;
    uname(&u);
    printf("sistema: %s %s (%s) em %s\n", u.sysname, u.release, u.version, u.machine);

    char *pequeno = malloc(100);
    char *grande = malloc(8 * 1024 * 1024); /* esse vem do mmap */
    memset(grande, 0xAB, 8 * 1024 * 1024);
    snprintf(pequeno, 100, "malloc ok: %p e %p (8 MB)", (void *)pequeno, (void *)grande);
    puts(pequeno);
    free(grande);
    free(pequeno);

    double x = 2.0;
    for (int i = 0; i < 5; i++) x = x * 1.5 + 0.25;
    printf("ponto flutuante: %.4f, sqrt(2)=%.6f\n", x, sqrt(2.0));

    time_t t = time(NULL);
    struct tm *tm = localtime(&t);
    printf("data/hora: %02d/%02d/%04d %02d:%02d\n", tm->tm_mday, tm->tm_mon + 1, tm->tm_year + 1900, tm->tm_hour, tm->tm_min);

    char cwd[256];
    printf("diretório atual: %s, HOME=%s\n", getcwd(cwd, sizeof cwd), getenv("HOME"));

    FILE *f = fopen("/etc/os-release", "r");
    if (f) {
        char line[128];
        while (fgets(line, sizeof line, f))
            if (strncmp(line, "PRETTY_NAME", 11) == 0) printf("os-release: %s", line);
        fclose(f);
    }

    f = fopen("/home/linux.txt", "w");
    if (f) {
        fprintf(f, "Arquivo criado por um programa Linux (pid %d).\n", getpid());
        fclose(f);
        printf("gravei /home/linux.txt (veja no app Arquivos)\n");
    }

    printf("programas em /bin:");
    DIR *d = opendir("/bin");
    struct dirent *e;
    while (d && (e = readdir(d)))
        if (e->d_type == DT_REG) printf(" %s", e->d_name);
    if (d) closedir(d);
    printf("\n");

    for (int i = 1; i < argc; i++) printf("argumento %d: %s\n", i, argv[i]);
    printf("tudo certo!\n");
    return 0;
}

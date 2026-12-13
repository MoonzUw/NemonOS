#ifndef _NM_STDIO_H
#define _NM_STDIO_H
#include <stddef.h>
#include <stdarg.h>
typedef struct NM_FILE {
    int kind;      /* 0 = saida serial, 1 = WAD embutido */
    long pos;
    int eof;
} FILE;
extern FILE *stdin, *stdout, *stderr;
#define EOF (-1)
#define SEEK_SET 0
#define SEEK_CUR 1
#define SEEK_END 2
#define BUFSIZ 512
int printf(const char *f, ...) __attribute__((format(printf, 1, 2)));
int fprintf(FILE *fp, const char *f, ...) __attribute__((format(printf, 2, 3)));
int sprintf(char *b, const char *f, ...) __attribute__((format(printf, 2, 3)));
int snprintf(char *b, size_t n, const char *f, ...) __attribute__((format(printf, 3, 4)));
int vsnprintf(char *b, size_t n, const char *f, va_list ap);
int vfprintf(FILE *fp, const char *f, va_list ap);
int vprintf(const char *f, va_list ap);
int puts(const char *s);
int putchar(int c);
int fputs(const char *s, FILE *fp);
int fputc(int c, FILE *fp);
FILE *fopen(const char *p, const char *m);
int fclose(FILE *fp);
size_t fread(void *b, size_t sz, size_t n, FILE *fp);
size_t fwrite(const void *b, size_t sz, size_t n, FILE *fp);
int fseek(FILE *fp, long off, int wh);
long ftell(FILE *fp);
int fflush(FILE *fp);
int feof(FILE *fp);
int fileno(FILE *fp);
int remove(const char *p);
int rename(const char *a, const char *b);
int sscanf(const char *s, const char *f, ...);
int fscanf(FILE *fp, const char *f, ...);
#endif

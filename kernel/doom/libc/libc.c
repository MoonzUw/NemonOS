/*
 * libc minima para rodar o Doom (doomgeneric) dentro do NemonOS.
 * So existe o que o Doom usa. As funcoes mem* (memcpy, memset...) vem do
 * compiler_builtins do Rust; aqui ficam string, ctype, stdio, malloc e afins.
 * Os "ganchos" nm_* sao implementados em Rust (kernel/src/doom.rs).
 */
#include <stddef.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <ctype.h>
#include <errno.h>
#include <unistd.h>
#include <sys/stat.h>
#include <math.h>

/* ---- ganchos fornecidos pelo kernel (Rust) --------------------------------- */
extern void nm_log(const char *s, size_t n);
extern void *nm_alloc(size_t n);
extern void nm_dealloc(void *p, size_t n);
extern const unsigned char *nm_wad(void);
extern size_t nm_wad_len(void);
extern void nm_sleep_ms(unsigned ms);

extern void doomgeneric_Create(int argc, char **argv);
extern void doomgeneric_Tick(void);

int errno;

/* ---- setjmp/longjmp: o Doom sai com exit(); voltamos para o kernel ----------- */
extern int nm_setjmp(long *buf);
extern void nm_longjmp(long *buf, int val) __attribute__((noreturn));
__asm__(
    ".text\n"
    ".global nm_setjmp\n"
    "nm_setjmp:\n"
    "  mov %rbx, 0(%rdi)\n"
    "  mov %rbp, 8(%rdi)\n"
    "  mov %r12, 16(%rdi)\n"
    "  mov %r13, 24(%rdi)\n"
    "  mov %r14, 32(%rdi)\n"
    "  mov %r15, 40(%rdi)\n"
    "  lea 8(%rsp), %rdx\n"
    "  mov %rdx, 48(%rdi)\n"
    "  mov (%rsp), %rdx\n"
    "  mov %rdx, 56(%rdi)\n"
    "  xor %eax, %eax\n"
    "  ret\n"
    ".global nm_longjmp\n"
    "nm_longjmp:\n"
    "  mov %esi, %eax\n"
    "  test %eax, %eax\n"
    "  jnz 1f\n"
    "  inc %eax\n"
    "1:\n"
    "  mov 0(%rdi), %rbx\n"
    "  mov 8(%rdi), %rbp\n"
    "  mov 16(%rdi), %r12\n"
    "  mov 24(%rdi), %r13\n"
    "  mov 32(%rdi), %r14\n"
    "  mov 40(%rdi), %r15\n"
    "  mov 48(%rdi), %rsp\n"
    "  jmp *56(%rdi)\n");

static long g_jb[8];
static int g_jb_valid;
static char g_err[256];
static int g_err_len;

const char *nm_doom_error(void) { return g_err; }

/* Retorna 0 = ok; != 0 = o Doom saiu (codigo = valor - 2). */
int nm_doom_create(int argc, char **argv)
{
    int r;
    g_jb_valid = 1;
    r = nm_setjmp(g_jb);
    if (r == 0) {
        doomgeneric_Create(argc, argv);
        return 0;
    }
    g_jb_valid = 0;
    return r;
}

int nm_doom_tick(void)
{
    int r;
    g_jb_valid = 1;
    r = nm_setjmp(g_jb);
    if (r == 0) {
        doomgeneric_Tick();
        return 0;
    }
    g_jb_valid = 0;
    return r;
}

void exit(int code)
{
    if (g_jb_valid)
        nm_longjmp(g_jb, code + 2);
    for (;;)
        __asm__ volatile("hlt");
}

void abort(void)
{
    exit(134);
}

int atexit(void (*f)(void))
{
    (void)f;
    return 0;
}

/* ---- memoria: lista de blocos, para liberar tudo quando o Doom sai ---------- */
typedef struct blk {
    struct blk *prev, *next;
    size_t size;
    size_t pad;
} blk;
static blk *g_head;

void *malloc(size_t n)
{
    blk *b = (blk *)nm_alloc(n + sizeof(blk));
    if (!b)
        return NULL;
    b->size = n + sizeof(blk);
    b->prev = NULL;
    b->next = g_head;
    if (g_head)
        g_head->prev = b;
    g_head = b;
    return b + 1;
}

void free(void *p)
{
    blk *b;
    if (!p)
        return;
    b = (blk *)p - 1;
    if (b->prev)
        b->prev->next = b->next;
    else
        g_head = b->next;
    if (b->next)
        b->next->prev = b->prev;
    nm_dealloc(b, b->size);
}

void *calloc(size_t n, size_t m)
{
    size_t t = n * m;
    void *p = malloc(t);
    if (p)
        memset(p, 0, t);
    return p;
}

void *realloc(void *p, size_t n)
{
    void *q;
    size_t old;
    if (!p)
        return malloc(n);
    old = ((blk *)p - 1)->size - sizeof(blk);
    if (n <= old)
        return p;
    q = malloc(n);
    if (!q)
        return NULL;
    memcpy(q, p, old);
    free(p);
    return q;
}

void nm_free_all(void)
{
    while (g_head) {
        blk *n = g_head->next;
        nm_dealloc(g_head, g_head->size);
        g_head = n;
    }
}

/* ---- mem*: versoes fracas (weak) com "rep movsb/stosb". O compilador_builtins do Rust
 * tambem tem; se ele ja existir no link, vale o que vier primeiro, os dois funcionam. -- */
__attribute__((weak)) void *memcpy(void *d, const void *s, size_t n)
{
    void *r = d;
    __asm__ volatile("rep movsb" : "+D"(d), "+S"(s), "+c"(n) : : "memory");
    return r;
}

__attribute__((weak)) void *memmove(void *d, const void *s, size_t n)
{
    unsigned char *dd = (unsigned char *)d;
    const unsigned char *ss = (const unsigned char *)s;
    if (dd == ss || n == 0)
        return d;
    if (dd < ss || dd >= ss + n) {
        __asm__ volatile("rep movsb" : "+D"(dd), "+S"(ss), "+c"(n) : : "memory");
    } else {
        dd += n - 1;
        ss += n - 1;
        __asm__ volatile("std\n\trep movsb\n\tcld" : "+D"(dd), "+S"(ss), "+c"(n) : : "memory");
    }
    return d;
}

__attribute__((weak)) void *memset(void *d, int c, size_t n)
{
    void *r = d;
    __asm__ volatile("rep stosb" : "+D"(d), "+c"(n) : "a"(c) : "memory");
    return r;
}

__attribute__((weak)) int memcmp(const void *a, const void *b, size_t n)
{
    const unsigned char *x = (const unsigned char *)a, *y = (const unsigned char *)b;
    while (n--) {
        if (*x != *y)
            return *x - *y;
        x++;
        y++;
    }
    return 0;
}

__attribute__((weak)) int bcmp(const void *a, const void *b, size_t n)
{
    return memcmp(a, b, n);
}

/* ---- string ------------------------------------------------------------------ */
size_t strlen(const char *s)
{
    const char *p = s;
    while (*p)
        p++;
    return (size_t)(p - s);
}

char *strcpy(char *d, const char *s)
{
    char *r = d;
    while ((*d++ = *s++))
        ;
    return r;
}

char *strncpy(char *d, const char *s, size_t n)
{
    size_t i = 0;
    for (; i < n && s[i]; i++)
        d[i] = s[i];
    for (; i < n; i++)
        d[i] = 0;
    return d;
}

char *strcat(char *d, const char *s)
{
    strcpy(d + strlen(d), s);
    return d;
}

char *strncat(char *d, const char *s, size_t n)
{
    char *e = d + strlen(d);
    while (n-- && *s)
        *e++ = *s++;
    *e = 0;
    return d;
}

int strcmp(const char *a, const char *b)
{
    while (*a && *a == *b) {
        a++;
        b++;
    }
    return (unsigned char)*a - (unsigned char)*b;
}

int strncmp(const char *a, const char *b, size_t n)
{
    while (n && *a && *a == *b) {
        a++;
        b++;
        n--;
    }
    return n ? (unsigned char)*a - (unsigned char)*b : 0;
}

char *strchr(const char *s, int c)
{
    for (;; s++) {
        if (*s == (char)c)
            return (char *)s;
        if (!*s)
            return NULL;
    }
}

char *strrchr(const char *s, int c)
{
    const char *r = NULL;
    for (;; s++) {
        if (*s == (char)c)
            r = s;
        if (!*s)
            return (char *)r;
    }
}

char *strstr(const char *h, const char *n)
{
    size_t l = strlen(n);
    if (!l)
        return (char *)h;
    for (; *h; h++)
        if (!strncmp(h, n, l))
            return (char *)h;
    return NULL;
}

char *strdup(const char *s)
{
    size_t n = strlen(s) + 1;
    char *p = malloc(n);
    if (p)
        memcpy(p, s, n);
    return p;
}

int strcasecmp(const char *a, const char *b)
{
    while (*a && tolower((unsigned char)*a) == tolower((unsigned char)*b)) {
        a++;
        b++;
    }
    return tolower((unsigned char)*a) - tolower((unsigned char)*b);
}

int strncasecmp(const char *a, const char *b, size_t n)
{
    while (n && *a && tolower((unsigned char)*a) == tolower((unsigned char)*b)) {
        a++;
        b++;
        n--;
    }
    return n ? tolower((unsigned char)*a) - tolower((unsigned char)*b) : 0;
}

size_t strcspn(const char *s, const char *r)
{
    size_t i = 0;
    while (s[i] && !strchr(r, s[i]))
        i++;
    return i;
}

char *strerror(int e)
{
    (void)e;
    return "erro";
}

/* ---- ctype -------------------------------------------------------------------- */
int isspace(int c) { return c == ' ' || (c >= 9 && c <= 13); }
int isdigit(int c) { return c >= '0' && c <= '9'; }
int isupper(int c) { return c >= 'A' && c <= 'Z'; }
int islower(int c) { return c >= 'a' && c <= 'z'; }
int isalpha(int c) { return isupper(c) || islower(c); }
int isalnum(int c) { return isalpha(c) || isdigit(c); }
int isprint(int c) { return c >= 32 && c < 127; }
int isxdigit(int c) { return isdigit(c) || (c >= 'a' && c <= 'f') || (c >= 'A' && c <= 'F'); }
int toupper(int c) { return islower(c) ? c - 32 : c; }
int tolower(int c) { return isupper(c) ? c + 32 : c; }

/* ---- stdlib ------------------------------------------------------------------- */
int abs(int v) { return v < 0 ? -v : v; }
long labs(long v) { return v < 0 ? -v : v; }

static unsigned long g_rand = 1;
int rand(void)
{
    g_rand = g_rand * 6364136223846793005UL + 1442695040888963407UL;
    return (int)((g_rand >> 33) & 0x7fff);
}
void srand(unsigned s) { g_rand = s; }

char *getenv(const char *n)
{
    (void)n;
    return NULL;
}

int system(const char *c)
{
    (void)c;
    return -1;
}

unsigned long strtoul(const char *s, char **end, int base)
{
    unsigned long v = 0;
    int any = 0;
    while (isspace((unsigned char)*s))
        s++;
    if ((base == 0 || base == 16) && s[0] == '0' && (s[1] == 'x' || s[1] == 'X')) {
        s += 2;
        base = 16;
    } else if (base == 0) {
        base = (s[0] == '0') ? 8 : 10;
    }
    for (;; s++) {
        int d;
        if (isdigit((unsigned char)*s))
            d = *s - '0';
        else if (isalpha((unsigned char)*s))
            d = tolower((unsigned char)*s) - 'a' + 10;
        else
            break;
        if (d >= base)
            break;
        v = v * (unsigned long)base + (unsigned long)d;
        any = 1;
    }
    if (end)
        *end = (char *)(any ? s : s);
    return v;
}

long strtol(const char *s, char **end, int base)
{
    int neg = 0;
    unsigned long v;
    while (isspace((unsigned char)*s))
        s++;
    if (*s == '-') {
        neg = 1;
        s++;
    } else if (*s == '+') {
        s++;
    }
    v = strtoul(s, end, base);
    return neg ? -(long)v : (long)v;
}

int atoi(const char *s) { return (int)strtol(s, NULL, 10); }
long atol(const char *s) { return strtol(s, NULL, 10); }

void qsort(void *b, size_t n, size_t sz, int (*cmp)(const void *, const void *))
{
    char *a = (char *)b;
    char tmp[64];
    size_t i, j;
    if (sz > sizeof(tmp))
        return;
    for (i = 1; i < n; i++) {
        memcpy(tmp, a + i * sz, sz);
        for (j = i; j > 0 && cmp(a + (j - 1) * sz, tmp) > 0; j--)
            memcpy(a + j * sz, a + (j - 1) * sz, sz);
        memcpy(a + j * sz, tmp, sz);
    }
}

/* ---- unistd / stat ---------------------------------------------------------- */
int usleep(unsigned us)
{
    nm_sleep_ms((us + 999) / 1000);
    return 0;
}
int access(const char *p, int m)
{
    (void)p;
    (void)m;
    return -1;
}
int isatty(int fd)
{
    (void)fd;
    return 0;
}
int mkdir(const char *p, mode_t m)
{
    (void)p;
    (void)m;
    return 0;
}

/* ---- stdio -------------------------------------------------------------------- */
static FILE g_stdin = {0, 0, 0}, g_stdout = {0, 0, 0}, g_stderr = {0, 0, 0};
FILE *stdin = &g_stdin;
FILE *stdout = &g_stdout;
FILE *stderr = &g_stderr;

static FILE g_wad = {1, 0, 0};
static int g_wad_open;

typedef struct {
    char *buf;
    size_t cap, len;
} sink;

static void sink_put(sink *s, char c)
{
    if (s->cap && s->len + 1 < s->cap)
        s->buf[s->len] = c;
    s->len++;
}

static void sink_pad(sink *s, int n, char c)
{
    while (n-- > 0)
        sink_put(s, c);
}

static void fmt_num(sink *s, unsigned long v, int neg, int base, int upper, int width, int prec, int left, int zero, const char *prefix)
{
    char tmp[32];
    int n = 0, i;
    const char *dig = upper ? "0123456789ABCDEF" : "0123456789abcdef";
    int plen = prefix ? (int)strlen(prefix) : 0;
    if (v == 0 && prec != 0)
        tmp[n++] = '0';
    while (v) {
        tmp[n++] = dig[v % (unsigned)base];
        v /= (unsigned)base;
    }
    if (prec < 0)
        prec = 1;
    {
        int zeros = prec > n ? prec - n : 0;
        int total = n + zeros + (neg ? 1 : 0) + plen;
        int pad = width > total ? width - total : 0;
        if (!left && !(zero && prec == 1))
            sink_pad(s, pad, ' ');
        if (neg)
            sink_put(s, '-');
        for (i = 0; i < plen; i++)
            sink_put(s, prefix[i]);
        if (!left && zero && prec == 1)
            sink_pad(s, pad, '0');
        sink_pad(s, zeros, '0');
        while (n)
            sink_put(s, tmp[--n]);
        if (left)
            sink_pad(s, pad, ' ');
    }
}

int vsnprintf(char *buf, size_t cap, const char *f, va_list ap)
{
    sink s;
    s.buf = buf;
    s.cap = cap;
    s.len = 0;
    for (; *f; f++) {
        int left = 0, zero = 0, plus = 0, space = 0, alt = 0;
        int width = 0, prec = -1, lng = 0, i;
        if (*f != '%') {
            sink_put(&s, *f);
            continue;
        }
        f++;
        for (;; f++) {
            if (*f == '-')
                left = 1;
            else if (*f == '0')
                zero = 1;
            else if (*f == '+')
                plus = 1;
            else if (*f == ' ')
                space = 1;
            else if (*f == '#')
                alt = 1;
            else
                break;
        }
        if (*f == '*') {
            width = va_arg(ap, int);
            if (width < 0) {
                left = 1;
                width = -width;
            }
            f++;
        } else {
            while (isdigit((unsigned char)*f))
                width = width * 10 + (*f++ - '0');
        }
        if (*f == '.') {
            f++;
            prec = 0;
            if (*f == '*') {
                prec = va_arg(ap, int);
                f++;
            } else {
                while (isdigit((unsigned char)*f))
                    prec = prec * 10 + (*f++ - '0');
            }
        }
        for (;; f++) {
            if (*f == 'l')
                lng++;
            else if (*f == 'z' || *f == 'j' || *f == 't')
                lng = 2;
            else if (*f == 'h' || *f == 'q')
                ;
            else
                break;
        }
        switch (*f) {
        case 'd':
        case 'i': {
            long v = lng ? va_arg(ap, long) : (long)va_arg(ap, int);
            int neg = v < 0;
            unsigned long u = neg ? -(unsigned long)v : (unsigned long)v;
            const char *pre = neg ? NULL : (plus ? "+" : (space ? " " : NULL));
            if (pre) {
                fmt_num(&s, u, 0, 10, 0, width, prec, left, zero, pre);
            } else {
                fmt_num(&s, u, neg, 10, 0, width, prec, left, zero, NULL);
            }
            break;
        }
        case 'u':
            fmt_num(&s, lng ? va_arg(ap, unsigned long) : (unsigned long)va_arg(ap, unsigned), 0, 10, 0, width, prec, left, zero, NULL);
            break;
        case 'x':
        case 'X': {
            unsigned long v = lng ? va_arg(ap, unsigned long) : (unsigned long)va_arg(ap, unsigned);
            fmt_num(&s, v, 0, 16, *f == 'X', width, prec, left, zero, (alt && v) ? (*f == 'X' ? "0X" : "0x") : NULL);
            break;
        }
        case 'o':
            fmt_num(&s, lng ? va_arg(ap, unsigned long) : (unsigned long)va_arg(ap, unsigned), 0, 8, 0, width, prec, left, zero, NULL);
            break;
        case 'p':
            fmt_num(&s, (unsigned long)va_arg(ap, void *), 0, 16, 0, width, prec, left, 0, "0x");
            break;
        case 'c': {
            int c = va_arg(ap, int);
            if (!left)
                sink_pad(&s, width - 1, ' ');
            sink_put(&s, (char)c);
            if (left)
                sink_pad(&s, width - 1, ' ');
            break;
        }
        case 's': {
            const char *str = va_arg(ap, const char *);
            int n = 0;
            if (!str)
                str = "(null)";
            while (str[n] && (prec < 0 || n < prec))
                n++;
            if (!left)
                sink_pad(&s, width - n, ' ');
            for (i = 0; i < n; i++)
                sink_put(&s, str[i]);
            if (left)
                sink_pad(&s, width - n, ' ');
            break;
        }
        case 'f':
        case 'g':
        case 'e': {
            /* sem ponto flutuante no kernel */
            sink_put(&s, '?');
            break;
        }
        case '%':
            sink_put(&s, '%');
            break;
        case 0:
            f--;
            break;
        default:
            sink_put(&s, '%');
            sink_put(&s, *f);
            break;
        }
    }
    if (cap)
        buf[s.len < cap ? s.len : cap - 1] = 0;
    return (int)s.len;
}

int snprintf(char *b, size_t n, const char *f, ...)
{
    va_list ap;
    int r;
    va_start(ap, f);
    r = vsnprintf(b, n, f, ap);
    va_end(ap);
    return r;
}

int sprintf(char *b, const char *f, ...)
{
    va_list ap;
    int r;
    va_start(ap, f);
    r = vsnprintf(b, (size_t)1 << 30, f, ap);
    va_end(ap);
    return r;
}

static void out_text(FILE *fp, const char *s, size_t n)
{
    if (fp == stderr) {
        size_t i;
        for (i = 0; i < n; i++) {
            if (g_err_len >= (int)sizeof(g_err) - 1) {
                memmove(g_err, g_err + 64, (size_t)(g_err_len - 64));
                g_err_len -= 64;
            }
            g_err[g_err_len++] = s[i];
        }
        g_err[g_err_len] = 0;
    }
    nm_log(s, n);
}

int vfprintf(FILE *fp, const char *f, va_list ap)
{
    char buf[512];
    int n = vsnprintf(buf, sizeof(buf), f, ap);
    if (n > (int)sizeof(buf) - 1)
        n = (int)sizeof(buf) - 1;
    if (fp && fp->kind == 0)
        out_text(fp, buf, (size_t)n);
    return n;
}

int vprintf(const char *f, va_list ap) { return vfprintf(stdout, f, ap); }

int printf(const char *f, ...)
{
    va_list ap;
    int r;
    va_start(ap, f);
    r = vfprintf(stdout, f, ap);
    va_end(ap);
    return r;
}

int fprintf(FILE *fp, const char *f, ...)
{
    va_list ap;
    int r;
    va_start(ap, f);
    r = vfprintf(fp, f, ap);
    va_end(ap);
    return r;
}

int puts(const char *s)
{
    out_text(stdout, s, strlen(s));
    out_text(stdout, "\n", 1);
    return 1;
}

int putchar(int c)
{
    char ch = (char)c;
    out_text(stdout, &ch, 1);
    return c;
}

int fputs(const char *s, FILE *fp)
{
    if (fp && fp->kind == 0)
        out_text(fp, s, strlen(s));
    return 1;
}

int fputc(int c, FILE *fp)
{
    char ch = (char)c;
    if (fp && fp->kind == 0)
        out_text(fp, &ch, 1);
    return c;
}

static int base_is(const char *p, const char *name)
{
    const char *b = strrchr(p, '/');
    b = b ? b + 1 : p;
    return strcasecmp(b, name) == 0;
}

FILE *fopen(const char *p, const char *m)
{
    /* So existe um arquivo legivel: o WAD embutido no kernel. */
    if (m[0] == 'r' && !strchr(m, '+') && base_is(p, "doom1.wad") && !g_wad_open) {
        g_wad_open = 1;
        g_wad.pos = 0;
        g_wad.eof = 0;
        return &g_wad;
    }
    errno = ENOENT;
    return NULL;
}

int fclose(FILE *fp)
{
    if (fp == &g_wad)
        g_wad_open = 0;
    return 0;
}

size_t fread(void *b, size_t sz, size_t n, FILE *fp)
{
    size_t total, avail, take;
    if (fp != &g_wad || !sz || !n)
        return 0;
    total = sz * n;
    avail = nm_wad_len() - (size_t)fp->pos;
    if ((size_t)fp->pos > nm_wad_len())
        avail = 0;
    take = total < avail ? total : avail;
    memcpy(b, nm_wad() + fp->pos, take);
    fp->pos += (long)take;
    if (take < total)
        fp->eof = 1;
    return take / sz;
}

size_t fwrite(const void *b, size_t sz, size_t n, FILE *fp)
{
    if (fp && fp->kind == 0) {
        out_text(fp, (const char *)b, sz * n);
        return n;
    }
    return 0;
}

int fseek(FILE *fp, long off, int wh)
{
    long np;
    if (fp != &g_wad)
        return -1;
    if (wh == SEEK_SET)
        np = off;
    else if (wh == SEEK_CUR)
        np = fp->pos + off;
    else
        np = (long)nm_wad_len() + off;
    if (np < 0)
        return -1;
    fp->pos = np;
    fp->eof = 0;
    return 0;
}

long ftell(FILE *fp) { return fp == &g_wad ? fp->pos : -1; }
int fflush(FILE *fp)
{
    (void)fp;
    return 0;
}
int feof(FILE *fp) { return fp ? fp->eof : 1; }
int fileno(FILE *fp)
{
    (void)fp;
    return 1;
}
int remove(const char *p)
{
    (void)p;
    return -1;
}
int rename(const char *a, const char *b)
{
    (void)a;
    (void)b;
    return -1;
}

/* sscanf minimo: literais, espacos e UM conjunto de %d %i %x %o (o que o Doom usa). */
int sscanf(const char *s, const char *f, ...)
{
    va_list ap;
    int count = 0;
    va_start(ap, f);
    for (; *f; f++) {
        if (isspace((unsigned char)*f)) {
            while (isspace((unsigned char)*s))
                s++;
        } else if (*f == '%') {
            int base = 10;
            char *end;
            long v;
            f++;
            if (*f == 'x' || *f == 'X')
                base = 16;
            else if (*f == 'o')
                base = 8;
            else if (*f == 'i')
                base = 0;
            else if (*f != 'd')
                break;
            while (isspace((unsigned char)*s))
                s++;
            v = strtol(s, &end, base);
            if (end == s)
                break;
            *va_arg(ap, int *) = (int)v;
            s = end;
            count++;
        } else {
            if (*s != *f)
                break;
            s++;
        }
    }
    va_end(ap);
    return count;
}

int fscanf(FILE *fp, const char *f, ...)
{
    (void)fp;
    (void)f;
    return EOF;
}

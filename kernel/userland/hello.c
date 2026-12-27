/*
 * hello: programa Linux mínimo, sem libc. Só usa syscalls do Linux x86_64.
 * Serve de teste básico da camada de compatibilidade do NemonOS: se ele roda,
 * o ELF carrega, a pilha (argc/argv/envp) está certa e write/uname/exit funcionam.
 */
typedef unsigned long u64;

static long sys(long n, long a, long b, long c) {
    long r;
    __asm__ volatile("syscall" : "=a"(r) : "a"(n), "D"(a), "S"(b), "d"(c) : "rcx", "r11", "memory");
    return r;
}

static u64 len(const char *s) {
    u64 n = 0;
    while (s[n]) n++;
    return n;
}

static void put(const char *s) { sys(1, 1, (long)s, (long)len(s)); }

static void put_num(long v) {
    char buf[24];
    int i = 23;
    buf[i] = 0;
    if (v == 0) buf[--i] = '0';
    while (v > 0) { buf[--i] = '0' + v % 10; v /= 10; }
    put(buf + i);
}

struct utsname { char f[6][65]; };

void cmain(long *sp) {
    long argc = sp[0];
    char **argv = (char **)(sp + 1);

    put("Olá do Linux! Este programa é um ELF x86_64 rodando no NemonOS.\n");
    struct utsname u;
    if (sys(63, (long)&u, 0, 0) == 0) {
        put("uname: ");
        put(u.f[0]); put(" "); put(u.f[2]); put(" "); put(u.f[4]); put("\n");
    }
    put("argc = "); put_num(argc); put("\n");
    for (long i = 0; i < argc; i++) {
        put("  argv["); put_num(i); put("] = "); put(argv[i]); put("\n");
    }
    sys(60, 0, 0, 0); /* exit(0) */
}

__asm__(".globl _start\n"
        "_start:\n"
        "  mov %rsp, %rdi\n"
        "  and $-16, %rsp\n"
        "  call cmain\n"
        "  hlt\n");

# Programas extras para /bin

Qualquer arquivo colocado nesta pasta é embutido no kernel e aparece em `/bin` no NemonOS.

Funcionam **executáveis Linux x86_64**, estáticos ou dinâmicos. Para os dinâmicos, o
build roda `ldd` no programa e embute junto o `ld.so` e as bibliotecas que ele usa
(`libc.so.6`, `libm.so.6`...), copiadas deste computador, nos mesmos caminhos.
Se aparecer "o ld.so dele não está embutido", o programa pede um interpretador que não
existe neste computador (por exemplo, um binário de outra distro).
Exemplos:

- BusyBox estático: copie o `busybox` para cá e rode `busybox ls /`, `busybox uname -a`,
  `busybox cat /etc/os-release`, `busybox free`, etc.
- Um programa seu em C: `gcc -static -O2 -o meuprog meuprog.c` e copie o `meuprog` para cá.

Este arquivo (`LEIA-ME.md`) é ignorado.

## BusyBox automático

Se não houver um `busybox` aqui, o build procura um no computador
(`/usr/bin/busybox`, `/bin/busybox` ou o caminho na variável `NEMONOS_BUSYBOX`) e o
embute sozinho (se for dinâmico, as bibliotecas dele vêm junto).

Com o BusyBox presente, o NemonOS cria `/bin/ls`, `/bin/cat`, `/bin/sh`... apontando para
ele (via `busybox --list`), e o Terminal passa a aceitar esses comandos direto.

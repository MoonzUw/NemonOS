# Programas extras para /bin

Qualquer arquivo colocado nesta pasta é embutido no kernel e aparece em `/bin` no NemonOS.

Por enquanto só funcionam **executáveis Linux x86_64 estáticos** (sem `ld.so`).
Exemplos:

- BusyBox estático: copie o `busybox` para cá e rode `busybox ls /`, `busybox uname -a`,
  `busybox cat /etc/os-release`, `busybox free`, etc.
- Um programa seu em C: `gcc -static -O2 -o meuprog meuprog.c` e copie o `meuprog` para cá.

Este arquivo (`LEIA-ME.md`) é ignorado.

## BusyBox automático

Se não houver um `busybox` aqui, o build procura um **estático** no computador
(`/usr/bin/busybox`, `/bin/busybox` ou o caminho na variável `NEMONOS_BUSYBOX`) e o
embute sozinho. Para conferir se o seu é estático: `file $(which busybox)` precisa dizer
"statically linked". Se for dinâmico, baixe um estático (por exemplo o
`busybox-x86_64` de https://busybox.net/downloads/binaries/) e coloque nesta pasta com o
nome `busybox`.

Com o BusyBox presente, o NemonOS cria `/bin/ls`, `/bin/cat`, `/bin/sh`... apontando para
ele (via `busybox --list`), e o Terminal passa a aceitar esses comandos direto.

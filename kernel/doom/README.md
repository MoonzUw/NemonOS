# Doom no NemonOS

Esta pasta tem tudo que o app **Doom** precisa:

| Caminho | O que é |
|---|---|
| `src/` | [doomgeneric](https://github.com/ozkl/doomgeneric) (Doom em C feito para ser portado), com 4 pequenos ajustes: sem ponto flutuante em `m_config.c`, `v_video.c` e `g_game.c` (o kernel não usa SSE) e o cabeçalho `errno.h` próprio. |
| `libc/` | libc mínima só com o que o Doom usa (`string`, `stdio` falso, `malloc`, `setjmp/longjmp`...). `fopen` só abre o WAD embutido. |
| `doom1.wad` | Doom shareware 1.9 (Episódio 1), MD5 `f0cefca49926d00903cf57551d901abe`. |
| `DOOM-LICENSE.txt` | GPL-2.0, licença do código do Doom. |

A ponte com o kernel fica em `kernel/src/doom.rs` (tempo, teclado, memória, quadro de vídeo) e a compilação do C em `kernel/build.rs`.

## Licenças

- Código do Doom / doomgeneric: **GNU GPL v2** (`DOOM-LICENSE.txt`). Quem distribuir uma imagem do NemonOS com o Doom precisa oferecer o código-fonte, o que este repositório já faz.
- `doom1.wad` é a versão **shareware**, que a id Software permite distribuir livremente, desde que sem modificação. Os WADs do jogo completo (Doom, Doom II...) são comerciais e **não** estão aqui.

## Como funciona

1. `build.rs` compila os `.c` com o compilador C do computador (`-ffreestanding -nostdinc -mno-sse -msoft-float`, código independente de posição, como o kernel).
2. O laço principal do kernel chama `doom::tick()` uma vez por volta enquanto a janela do Doom está em foco; o jogo pausa sem foco.
3. Teclado: com a janela em foco o teclado entra em "modo bruto" (scancodes com apertou/soltou), que o Doom precisa para andar e parar.
4. Quando o Doom chama `exit()` (menu Quit ou erro fatal) um `longjmp` volta ao kernel e a memória do jogo é liberada. Como o Doom guarda estado em variáveis globais, ele só roda uma vez por boot.

## Para trocar o WAD

Substitua `doom1.wad` por outro IWAD com o mesmo nome (o arquivo é embutido com `include_bytes!`, então a imagem do kernel cresce junto). O nome `doom1.wad` e o tipo do jogo (Doom 1) são detectados pelo próprio doomgeneric.

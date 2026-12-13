# NemonOS

An experimental `x86_64` operating system kernel written in Rust (`no_std`) featuring a custom framebuffer desktop environment, procedural spatial wallpaper, system monitor, setup utility, and interactive shell/menu navigation.

## Features

- **Desktop environment**: light-themed windows with title bar (minimize / maximize / close), drag to move, double-click to maximize, start menu, taskbar with open apps, real-time clock (CMOS RTC) and keyboard-layout indicator.
- **Flicker-free rendering**: the whole scene is composed in a RAM back buffer (with the procedural wallpaper cached) and copied to the framebuffer once per frame; the mouse cursor is drawn separately.
- **Apps**: Terminal, Files (browse/preview/delete, save/load from disk), Notes (text editor, `Ctrl+S` saves to disk), **Doom** (shareware, see below), About (system info) and Setup (installs NMONFS1).
- **Input**: PS/2 keyboard (ABNT2 with dead keys for accents, or US) and PS/2 mouse; PIT timer at 1000 Hz.
- **Font**: 8x16 bitmap font with lowercase and Latin-1 accents, generated from Terminus Font (SIL OFL 1.1, see `FONT-LICENSE.txt`).
- **Storage**: ATA PIO LBA28 driver and the `NMONFS1` on-disk filesystem (up to 16 files, 2 KiB each), on a separate data disk (`nemonfs.img`, primary slave) so the boot image is never overwritten. Files are loaded automatically at boot.

## Doom

The **Doom** app runs the original game inside a desktop window ([doomgeneric](https://github.com/ozkl/doomgeneric), C, ported to the kernel with a tiny freestanding libc in `kernel/doom/libc`). The shareware `doom1.wad` (Episode 1) is embedded in the kernel image. Open it from the start menu, the desktop icon, or `abrir doom` in the Terminal.

| Doom action | Keys |
|---|---|
| Move / turn | arrow keys |
| Fire | `Ctrl` |
| Open doors / use | `Space` |
| Run | `Shift` |
| Strafe | `Alt` + left/right, or `,` and `.` |
| Menu | `Esc` (quit with `F10`, then `Y`) |

The game pauses when its window loses focus or the start menu is open. `Win` key, `Alt+Tab` and `Alt+F4` keep working while playing. Limits: no sound and no mouse input yet, savegames are not supported, and the game runs once per boot (restart NemonOS to play again after quitting). A C compiler (`gcc` or `clang`) is needed to build. Doom's code is GPL-2.0 (see `kernel/doom/README.md`).

## Controls

| Action | Keys / mouse |
|---|---|
| Start menu | `Win` key, `Ctrl+Esc`, or click the **N** button |
| Open app | double-click a desktop icon, or arrows + `Enter` |
| Close window | close button or `Alt+F4` |
| Switch window | `Alt+Tab` or click it in the taskbar |
| Minimize / restore | minimize button, or click the app in the taskbar |
| Keyboard layout | click **ABNT2/US** in the taskbar, or `teclado us` / `teclado abnt2` in the Terminal |
| Terminal | `help` lists commands; `Tab` completes, arrows for history, `PgUp/PgDn` scroll |

In the QEMU window, click inside to capture the mouse (`Ctrl+Alt+G` releases it).

## Project Structure

```text
NemonOS/
├── kernel/   # x86_64 no_std kernel: gfx, window manager/apps, interrupts, rtc, fs, disk, doom bridge
│   └── doom/ # doomgeneric (C, GPL-2.0), minimal libc and the shareware WAD
└── os/       # Builds the BIOS image and launches QEMU (creates nemonfs.img on first run)
```

## Building & Running

Requires a nightly toolchain (pinned by `rust-toolchain.toml`, with `rust-src` and `llvm-tools-preview`), a C compiler (`gcc` or `clang`, for Doom) and QEMU:

```bash
cargo run -p os
```

## Status

Active early-stage OS hobby project under continuous iteration—focusing on the desktop environment and kernel subsystems.

## Support

If you enjoy following NemonOS and want to support development, you can buy me a coffee on Ko-fi:

[![ko-fi](https://ko-fi.com/img/githubbutton_sm.svg)](https://ko-fi.com/moonzuw)

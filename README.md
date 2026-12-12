# NemonOS

An experimental `x86_64` operating system kernel written in Rust (`no_std`) featuring a custom framebuffer desktop environment, procedural spatial wallpaper, system monitor, setup utility, and interactive shell/menu navigation.

## Features

- **Custom Framebuffer UI (`1280x720` BGR)**: Direct pixel-level rendering with a procedural cosmic/aurora wallpaper, desktop icons (`SETUP`, `SHELL`, `SYSINFO`), a top-level desktop scene renderer, a bottom taskbar, and an on-screen pointer cursor.
- **Interactive Modes & Navigation**: Keyboard-driven navigation across desktop icons, windows, and menus (`UP`, `DOWN`, `ENTER`, `TAB`, `ESC`), plus a shell mode.
- **System Monitor (`SYSINFO`)**: Displays architecture (`X86_64`), filesystem (`NMONFS1` on `LBA 64+`), and disk interface info (`ATA PIO LBA28`).
- **Storage & Filesystem Modules**: Includes `disk` and `fs` (`RamFs` / `NMONFS1`) modules along with `interrupts` handling for `x86_64`.
- **QEMU Ready**: Built and tested in QEMU via the `os` runner crate.

## Project Structure

```text
NemonOS/
├── kernel/   # x86_64 no_std kernel (main UI/shell loop, interrupts, fs, disk)
└── os/       # Bootloader/runner crate to build and launch the image in QEMU
```

## Building & Running

Make sure you have Rust and the `x86_64-unknown-none` target installed, along with QEMU:

```bash
rustup target add x86_64-unknown-none
cargo build --target x86_64-unknown-none -p kernel
cargo build -p os
cargo run -p os
```

## Status

Active early-stage OS hobby project under continuous iteration—focusing on UI stability, flicker-free scene redraws, and kernel subsystems.

## Support

If you enjoy following NemonOS and want to support development, you can buy me a coffee on Ko-fi:

[![ko-fi](https://ko-fi.com/img/githubbutton_sm.svg)](https://ko-fi.com/moonzuw)

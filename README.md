# NemonOS

An experimental `x86_64` operating system kernel written in Rust (`no_std`) featuring a custom framebuffer desktop environment, procedural spatial wallpaper, system monitor, setup utility, and interactive shell/menu navigation.

## Features

- **Desktop environment**: light-themed windows with title bar (minimize / maximize / close), drag to move, double-click to maximize, start menu, taskbar with open apps, real-time clock (CMOS RTC) and keyboard-layout indicator.
- **Flicker-free rendering**: the whole scene is composed in a RAM back buffer (with the procedural wallpaper cached) and copied to the framebuffer once per frame; the mouse cursor is drawn separately.
- **Apps**: Terminal, Files (browse/preview/delete, save/load from disk), Notes (text editor, `Ctrl+S` saves to disk), **Doom** (shareware, see below), About (system info) and Setup (installs NMONFS1).
- **Input**: PS/2 keyboard (ABNT2 with dead keys for accents, or US); PS/2 mouse with wheel, 200 samples/s and acceleration; absolute mouse in QEMU/VMware (vmmouse), so the cursor follows your real pointer without grabbing it; PIT timer at 1000 Hz.
- **Hardware detection**: dynamic PCI scan at every boot (all buses/functions, BAR sizing, 64-bit BARs). Drivers are modular and picked by vendor/device/class; unknown or failing hardware is listed and skipped, never a panic.
- **Network**: Intel e1000 family (82540EM, 82545, 82574L/e1000e, ... and experimental I217/I218/I219) and Realtek RTL8139, with a small IPv4 stack (ARP, ICMP ping, UDP, automatic DHCP).
- **Sound**: Intel HD Audio (any vendor's HDA controller; the codec graph is walked to find speaker/headphone/line-out paths) and AC'97 (Intel ICH-compatible), 48 kHz 16-bit stereo.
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

## Hardware commands (Terminal)

| Command | What it does |
|---|---|
| `lspci` (`lspci -r` rescans) | lists every PCI device found |
| `net` | network card, MAC, link, IP/gateway/DNS from DHCP, packet counters |
| `dhcp` | asks for an IP again |
| `ping [ip]` | 3 pings (no argument = the gateway) |
| `som` / `beep [hz] [ms]` / `som parar` / `som info` | plays a test chime or tone, stops, shows the sound card |

The **About** window also shows the network and sound cards in use.

In QEMU (`cargo run -p os`) the runner adds an e1000 NIC with user networking, an Intel HDA sound card (backend chosen automatically: PipeWire, PulseAudio, ALSA...; `NEMONOS_AUDIO=none` disables it, `NEMONOS_AUDIO=alsa` forces one) and `vmport=on` for the absolute mouse. Other cards to try: `-device rtl8139`, `-device e1000e`, `-device AC97`.

On real PCs: works with Intel NICs from the list above and with practically any onboard HD Audio. Realtek RTL8111/8168 (the most common onboard NIC), Wi-Fi and USB devices have no driver yet: they show up in `lspci`/`net` as "sem driver". Drivers poll the hardware (no IRQs), and every hardware wait has a timeout.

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
│   ├── src/pci.rs, mem.rs   # PCI scan; DMA memory and uncached MMIO mapping
│   ├── src/net/             # NetDriver trait, e1000, rtl8139, ARP/IPv4/ICMP/DHCP
│   ├── src/audio/           # AudioDriver trait, hda, ac97, tone generator
│   └── src/vmmouse.rs       # absolute mouse (QEMU/VMware)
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

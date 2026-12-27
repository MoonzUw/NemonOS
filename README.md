# NemonOS

An experimental `x86_64` operating system kernel written in Rust (`no_std`) featuring a custom framebuffer desktop environment, procedural spatial wallpaper, system monitor, setup utility, and interactive shell/menu navigation.

## Features

- **Desktop environment**: light-themed windows with title bar (minimize / maximize / close), drag to move, double-click to maximize, start menu, taskbar with open apps, real-time clock (CMOS RTC) and keyboard-layout indicator.
- **Flicker-free rendering**: the whole scene is composed in a RAM back buffer (with the procedural wallpaper cached) and copied to the framebuffer once per frame; the mouse cursor is drawn separately.
- **Linux compatibility**: runs static Linux x86_64 programs (glibc, BusyBox) — see below.
- **Apps**: Terminal, Files (browse/preview/delete, save/load from disk), Notes (text editor, `Ctrl+S` saves to disk), **Doom** (shareware, see below), About (system info) and Setup (installs NMONFS1).
- **Resolution**: 1280x720, 1920x1080 (default) and 2560x1440, switchable at runtime from the About app or with `resolucao 720p|1080p|2k`; the choice is stored on the data disk. Needs a Bochs-VBE-compatible adapter (QEMU `-vga std`, Bochs, VirtualBox VBoxVGA); otherwise the bootloader's mode is kept.
- **Input**: PS/2 keyboard (ABNT2 with dead keys for accents, or US); PS/2 mouse with wheel, 200 samples/s and acceleration; absolute mouse in QEMU/VMware (vmmouse), so the cursor follows your real pointer without grabbing it; PIT timer at 1000 Hz.
- **Hardware detection**: dynamic PCI scan at every boot (all buses/functions, BAR sizing, 64-bit BARs). Drivers are modular and picked by vendor/device/class; unknown or failing hardware is listed and skipped, never a panic.
- **Network**: Intel e1000 family (82540EM, 82545, 82574L/e1000e, ... and experimental I217/I218/I219) and Realtek RTL8139, with the smoltcp TCP/IP stack (automatic DHCP, TCP, UDP, ICMP), shared by the kernel and the Linux programs.
- **Sound**: Intel HD Audio (any vendor's HDA controller; the codec graph is walked to find speaker/headphone/line-out paths) and AC'97 (Intel ICH-compatible), 48 kHz 16-bit stereo.
- **Font**: 8x16 bitmap font with lowercase and Latin-1 accents, generated from Terminus Font (SIL OFL 1.1, see `FONT-LICENSE.txt`).
- **Storage**: ATA PIO LBA28 driver and the `NMONFS1` on-disk filesystem (up to 16 files, 2 KiB each), on a separate data disk (`nemonfs.img`, primary slave) so the boot image is never overwritten. Files are loaded automatically at boot.

## Linux compatibility layer

NemonOS can run **Linux x86_64 ELF binaries (static and dynamic)** in user mode (ring 3), translating Linux system calls to the NemonOS kernel — the same idea as WSL1 or FreeBSD's Linuxulator. This is the first step towards running real Linux software (and, one day, things like Steam).

- **Kernel side**: own GDT/TSS with user segments, `syscall`/`sysret`, SSE/AVX enabled for user code, a physical frame allocator, per-process page tables with demand paging (`mmap`, `brk`, stack), an ELF64 loader that builds the Linux initial stack (argc/argv/envp/auxv), and ~90 Linux syscalls (files, directories, memory, time, `uname`, `fork`/`execve`/`wait4`, pipes, ...).
- **Virtual filesystem** seen by programs: `/bin` (embedded programs), `/home` and `/tmp` (the NMONFS1 files, read/write), `/etc`, `/dev` (`null`, `zero`, `tty`, `urandom`) and `/proc` (`meminfo`, `cpuinfo`, `uptime`, `self/exe`, ...).
- **Threads**: real pthreads. `clone(CLONE_THREAD)`, `futex` (wait/wake/requeue/wake-op, with timeouts), `set_tid_address`/`CLONE_CHILD_CLEARTID` (so `pthread_join` works), per-thread TLS (FS base) and per-thread SSE/AVX state (XSAVE, or FXSAVE on older CPUs). A **preemptive round-robin scheduler** driven by the 1000 Hz timer switches threads every 10 ms; `nanosleep`, `futex` and `sched_yield` give the CPU to other threads, and a deadlock (every thread waiting on another, with no timeout) kills the program instead of freezing the OS. `threads` in `/bin` is the test program (mutex under contention, condition variable, sleeps, TLS, floating point across switches).
- **Signals**: `rt_sigaction` handlers (with `SA_SIGINFO`, `SA_ONSTACK`, `SA_RESTART`, `SA_NODEFER`, `SA_RESETHAND`), per-thread masks, the real Linux `rt_sigframe` (siginfo + ucontext + SSE/AVX state) and `rt_sigreturn`, `sigaltstack`, `kill`/`tgkill`, `sigsuspend`/`pause`/`sigtimedwait`, `alarm`/`setitimer`, `SIGCHLD`, `SIGPIPE`/`EPIPE`, and blocking calls interrupted with `EINTR`. CPU faults become signals a program can handle (`SIGSEGV`, `SIGILL`, `SIGFPE`, `SIGTRAP`): every exception has an assembly stub that saves all registers. The first `Ctrl+C` sends `SIGINT` (programs can catch it), a second one forces the program to stop. `sinais` in `/bin` is the test program.
- **Sockets and event loops**: Unix sockets (stream/datagram, path or abstract names, `socketpair`), TCP and UDP, raw ICMP (`ping`), `poll`/`ppoll`, `select`/`pselect6`, `epoll` (level and edge triggered, `EPOLLONESHOT`), `eventfd`, non-blocking I/O (`O_NONBLOCK`, `FIONBIO`, `MSG_DONTWAIT`, `EINPROGRESS` connects). Loopback traffic (127.0.0.0/8) never leaves the kernel. `rede` in `/bin` is the test program.
- **Real network**: the network drivers above (Intel e1000, Realtek RTL8139) plus the **smoltcp** TCP/IP stack. At boot NemonOS gets an address by **DHCP** (10.0.2.15 in QEMU), `/etc/resolv.conf` uses the DNS server it was given, and Linux programs can reach the internet: `wget http://...`, `ping`, `nslookup`, `ifconfig`, `route -n` all work (BusyBox). Servers inside NemonOS can accept connections from outside too (e.g. add `hostfwd=tcp::8080-:8080` to the `-nic` option in `os/src/main.rs` and run `httpd -f -p 8080 -h /etc`, then open http://localhost:8080/os-release on your computer). The **About** window shows the address.
- **Processes**: real multitasking. The scheduler runs the threads of *all* processes, switching address spaces between them; `fork`/`vfork`/`clone` return to the parent right away, `wait4`/`waitid` block until a child exits, orphans and zombies are handled, `SIGCHLD` arrives. Shell pipelines run at the same time (`yes | head` stops `yes` with `SIGPIPE`), background jobs work (`sleep 1 & sleep 1 & wait` takes one second) and servers run in the background (`sh -c 'httpd -p 8080 -h /etc; wget -q -O - http://localhost:8080/os-release'`). When the program started by the Terminal exits, anything it left running in the background is stopped. `processos` in `/bin` is the test program.
- **Safety**: a crash in a program (segfault, invalid instruction, division by zero) kills only that program; `Ctrl+C` interrupts it.
- **Programs in `/bin`**: `hello` (no libc, raw syscalls), `teste` (glibc static: printf, malloc, files, time) and **BusyBox** if a *static* `busybox` is found on the build machine (`/usr/bin/busybox` or `NEMONOS_BUSYBOX=...`) — then `/bin/ls`, `/bin/sh`, `/bin/grep`, ... (~300 commands) work too. Any file put in `kernel/userland/bin/` is embedded as well, together with its `ldd` libraries (see the `LEIA-ME.md` there).

In the Terminal: `programas` lists them; type a program name to run it (`hello a b`, `teste`, `uname -a`, `free`, `sh -c 'seq 1 5 | sort -r'`) or use `run <prog> [args]`. Built-in commands (`ls`, `cat`, ...) take precedence, so use `busybox ls -l /` or `sh -c 'ls -l /'` for the Linux ones.

**Dynamic binaries** work too: the loader reads `PT_INTERP`, maps the interpreter (`ld-linux`) and passes `AT_BASE`, like the real kernel. At build time `ldd` lists the libraries each embedded program needs (`ld.so`, `libc.so.6`, `libm.so.6`, ...) and the build copies them from the build machine into the kernel image, under the same paths (`/lib64`, `/usr/lib`, ...). `teste-dyn` is the dynamic version of `teste`.

Limits for now: only programs whose libraries are embedded (no way to install packages yet), the Terminal runs one command at a time (which may start any number of processes and threads), stdin is empty (no interactive programs yet), no IPv6, and no graphics for Linux programs.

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
| `ping [ip]` | 3 pings (no argument = the gateway); with a host name or options, runs the BusyBox `ping` if present |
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
├── kernel/      # x86_64 no_std kernel: gfx, window manager/apps, interrupts, rtc, fs, disk, doom bridge
│   ├── src/linux/     # Linux compatibility layer: ELF loader, syscalls, virtual filesystem
│   ├── src/pci.rs, mem.rs # PCI scan; DMA memory and uncached MMIO mapping
│   ├── src/net/       # NetDriver trait, e1000, rtl8139, smoltcp TCP/IP stack
│   ├── src/audio/     # AudioDriver trait, hda, ac97, tone generator
│   ├── src/video.rs   # screen resolution (Bochs VBE)
│   ├── src/vmmouse.rs # absolute mouse (QEMU/VMware)
│   ├── userland/      # Linux test programs embedded in /bin (+ bin/ for your own static binaries)
│   └── doom/          # doomgeneric (C, GPL-2.0), minimal libc and the shareware WAD
└── os/       # Builds the BIOS image and launches QEMU (creates nemonfs.img on first run)
```

## Building & Running

Requires a nightly toolchain (pinned by `rust-toolchain.toml`, with `rust-src` and `llvm-tools-preview`), a C compiler (`gcc` or `clang`, for Doom and the Linux test programs; the static glibc — `glibc-static` on some distros — is needed for `teste`, otherwise it is skipped) and QEMU:

```bash
cargo run -p os
cargo run -p os -- --tela-cheia   # full screen
```

At 1920x1080 or above the QEMU window may not fit your monitor: use full screen (`Ctrl+Alt+F` toggles it).

## Status

Active early-stage OS hobby project under continuous iteration—focusing on the desktop environment and kernel subsystems.

## Support

If you enjoy following NemonOS and want to support development, you can buy me a coffee on Ko-fi:

[![ko-fi](https://ko-fi.com/img/githubbutton_sm.svg)](https://ko-fi.com/moonzuw)

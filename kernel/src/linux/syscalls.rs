//! Tradução das syscalls do Linux (x86_64) para o NemonOS.
//!
//! Números e estruturas seguem o ABI do Linux x86_64 (arch/x86/entry/syscalls/syscall_64.tbl).
//! Syscalls que ainda não existem devolvem -ENOSYS e aparecem na serial, para ficar fácil
//! saber o que falta implementar para um programa novo.

use super::vfs::{self, Kind, OpenFile};
use super::sched::{self, State};
use super::{Exit, FileRef, Process, SyscallFrame, current};
use crate::memory::PAGE;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::sync::atomic::{AtomicU64, Ordering};

#[allow(dead_code)]
pub mod errno {
    pub const EPERM: i64 = 1;
    pub const ENOENT: i64 = 2;
    pub const ESRCH: i64 = 3;
    pub const EINTR: i64 = 4;
    pub const EIO: i64 = 5;
    pub const ENOEXEC: i64 = 8;
    pub const EBADF: i64 = 9;
    pub const ECHILD: i64 = 10;
    pub const EAGAIN: i64 = 11;
    pub const ENOMEM: i64 = 12;
    pub const EACCES: i64 = 13;
    pub const EFAULT: i64 = 14;
    pub const EEXIST: i64 = 17;
    pub const ENOTDIR: i64 = 20;
    pub const EISDIR: i64 = 21;
    pub const EINVAL: i64 = 22;
    pub const EMFILE: i64 = 24;
    pub const ENOTTY: i64 = 25;
    pub const EFBIG: i64 = 27;
    pub const ENOSPC: i64 = 28;
    pub const ESPIPE: i64 = 29;
    pub const EROFS: i64 = 30;
    pub const ERANGE: i64 = 34;
    pub const ENAMETOOLONG: i64 = 36;
    pub const ENOSYS: i64 = 38;
    pub const ENOTEMPTY: i64 = 39;
    pub const EPIPE: i64 = 32;
}
use errno::*;

const AT_FDCWD: i64 = -100;
const AT_EMPTY_PATH: u64 = 0x1000;
const AT_REMOVEDIR: u64 = 0x200;

type R = Result<u64, i64>;

/// Tamanho máximo do conteúdo de um pipe.
pub const PIPE_MAX: usize = 1024 * 1024;
/// Liga para ver todas as syscalls na serial (útil para descobrir o que um programa novo precisa).
const TRACE: bool = false;

/// Ponto de entrada chamado pelo assembly da syscall.
pub extern "C" fn dispatch(f: &mut SyscallFrame) {
    let nr = f.rax;
    let a = [f.rdi, f.rsi, f.rdx, f.r10, f.r8, f.r9];
    let r = match nr {
        0 => sys_read(a[0], a[1], a[2]),
        1 => sys_write(a[0], a[1], a[2]),
        7 => super::poll::sys_poll(a[0], a[1], a[2] as i32 as i64),
        23 => super::poll::sys_select(a[0], a[1], a[2], a[3], a[4]),
        41 => super::netcalls::sys_socket(a[0], a[1], a[2]),
        42 => super::netcalls::sys_connect(a[0], a[1], a[2]),
        43 => super::netcalls::sys_accept(a[0], a[1], a[2], 0),
        288 => super::netcalls::sys_accept(a[0], a[1], a[2], a[3]),
        44 => super::netcalls::sys_sendto(a[0], a[1], a[2], a[3], a[4], a[5]),
        45 => super::netcalls::sys_recvfrom(a[0], a[1], a[2], a[3], a[4], a[5]),
        46 => super::netcalls::sys_sendmsg(a[0], a[1], a[2]),
        47 => super::netcalls::sys_recvmsg(a[0], a[1], a[2]),
        48 => super::netcalls::sys_shutdown(a[0], a[1]),
        49 => super::netcalls::sys_bind(a[0], a[1], a[2]),
        50 => super::netcalls::sys_listen(a[0], a[1]),
        51 => super::netcalls::sys_getsockname(a[0], a[1], a[2]),
        52 => super::netcalls::sys_getpeername(a[0], a[1], a[2]),
        53 => super::netcalls::sys_socketpair(a[0], a[1], a[2], a[3]),
        54 => super::netcalls::sys_setsockopt(a[0], a[1], a[2], a[3], a[4]),
        55 => super::netcalls::sys_getsockopt(a[0], a[1], a[2], a[3], a[4]),
        299 => super::netcalls::sys_recvmmsg(a[0], a[1], a[2], a[3]),
        307 => super::netcalls::sys_sendmmsg(a[0], a[1], a[2], a[3]),
        98 => sys_getrusage(a[1]),
        100 => sys_times(a[0]),
        213 => super::poll::sys_epoll_create(0),
        291 => super::poll::sys_epoll_create(a[0]),
        233 => super::poll::sys_epoll_ctl(a[0], a[1], a[2], a[3]),
        232 | 281 => super::poll::sys_epoll_wait(a[0], a[1], a[2], a[3] as i32 as i64),
        441 => super::poll::sys_epoll_pwait2(a[0], a[1], a[2], a[3]),
        270 => super::poll::sys_pselect6(a[0], a[1], a[2], a[3], a[4]),
        271 => super::poll::sys_ppoll(a[0], a[1], a[2]),
        284 => super::poll::sys_eventfd(a[0], 0),
        290 => super::poll::sys_eventfd(a[0], a[1]),
        2 => sys_openat(AT_FDCWD as u64, a[0], a[1], a[2]),
        3 => sys_close(a[0]),
        4 | 6 => sys_newfstatat(AT_FDCWD as u64, a[0], a[1], 0),
        5 => sys_fstat(a[0], a[1]),
        8 => sys_lseek(a[0], a[1] as i64, a[2]),
        9 => sys_mmap(a[0], a[1], a[2], a[3], a[4], a[5]),
        10 => Ok(0), // mprotect: todas as páginas ficam leitura/escrita
        11 => sys_munmap(a[0], a[1]),
        12 => sys_brk(a[0]),
        13 => super::signal::sys_rt_sigaction(a[0], a[1], a[2], a[3]),
        14 => super::signal::sys_rt_sigprocmask(a[0], a[1], a[2], a[3]),
        15 => super::signal::sigreturn(f),
        34 => super::signal::sys_pause(f),
        36 => super::signal::sys_getitimer(a[0], a[1]),
        37 => super::signal::sys_alarm(a[0]),
        38 => super::signal::sys_setitimer(a[0], a[1], a[2]),
        127 => super::signal::sys_rt_sigpending(a[0], a[1]),
        128 => super::signal::sys_rt_sigtimedwait(f, a[0], a[1], a[2], a[3]),
        129 => super::signal::sys_kill(a[0], a[1]), // rt_sigqueueinfo
        130 => super::signal::sys_rt_sigsuspend(f, a[0], a[1]),
        16 => sys_ioctl(a[0], a[1], a[2]),
        17 => sys_pread(a[0], a[1], a[2], a[3]),
        19 => sys_readv(a[0], a[1], a[2]),
        20 => sys_writev(a[0], a[1], a[2]),
        21 => sys_faccessat(AT_FDCWD as u64, a[0]),
        24 => sys_yield(f),
        28 => Ok(0), // madvise
        32 => sys_dup(a[0], 0),
        33 => sys_dup2(a[0], a[1]),
        35 => sys_nanosleep(f, a[0]),
        40 => sys_sendfile(a[0], a[1], a[2], a[3]),
        39 => Ok(current().pid),
        186 => Ok(sched::me(current()).tid), // gettid
        56 => sys_clone(f, a[0], a[1], a[2], a[3], a[4]),
        57 => sys_clone(f, 17, 0, 0, 0, 0),                // fork
        58 => sys_clone(f, 17 | CLONE_VFORK, 0, 0, 0, 0), // vfork
        247 => sys_waitid(a[0], a[1] as i64, a[2], a[3]),
        59 => sys_execve(f, a[0], a[1], a[2]),
        60 if sched::live_threads(current()) > 1 => sched::exit_thread(), // só esta thread
        60 | 231 => {
            flush_all();
            super::exit_process(Exit::Code(a[0] as i32))
        }
        61 => {
            // rusage (4º argumento): sem contabilidade de CPU por processo ainda, zeros
            if a[3] != 0 {
                let _ = user_buf(current(), a[3], 144).map(|b| b.fill(0));
            }
            sys_wait4(a[0] as i32 as i64, a[1], a[2])
        }
        62 => super::signal::sys_kill(a[0], a[1]),
        200 => super::signal::sys_tkill(a[0], a[1]),
        234 => super::signal::sys_tkill(a[1], a[2]),
        63 => sys_uname(a[0]),
        72 => sys_fcntl(a[0], a[1], a[2]),
        74 | 75 => Ok(0), // fsync, fdatasync
        77 => Ok(0),      // ftruncate (aproximação)
        79 => sys_getcwd(a[0], a[1]),
        80 => sys_chdir(a[0]),
        83 | 258 => Err(EPERM), // mkdir
        87 => sys_unlinkat(AT_FDCWD as u64, a[0], 0),
        89 => sys_readlinkat(AT_FDCWD as u64, a[0], a[1], a[2]),
        90 | 91 | 92 | 93 | 94 | 260 | 268 => Ok(0), // chmod/fchmod/chown/...: sem permissões ainda
        95 => Ok(0o022),                             // umask
        96 => sys_gettimeofday(a[0]),
        97 => sys_getrlimit(a[0], a[1]),
        99 => sys_sysinfo(a[0]),
        102 | 104 | 107 | 108 => Ok(0), // getuid, getgid, geteuid, getegid
        109 | 112 => Ok(1),             // setpgid, setsid
        110 => Ok(current().ppid),      // getppid
        111 | 121 | 124 => Ok(1),       // getpgrp, getpgid, getsid
        105 | 106 | 113 | 114 | 117 | 119 => Ok(0), // setuid & cia
        115 => Ok(0),                   // getgroups
        118 | 120 => sys_getresid(a[0], a[1], a[2]),
        131 => super::signal::sys_sigaltstack(a[0], a[1]),
        157 => Ok(0), // prctl
        158 => sys_arch_prctl(a[0], a[1]),
        160 => Ok(0), // setrlimit
        201 => sys_time(a[0]),
        202 => sys_futex(f, a[0], a[1], a[2], a[3], a[4], a[5]),
        204 => sys_sched_getaffinity(a[1], a[2]),
        217 => sys_getdents64(a[0], a[1], a[2]),
        218 => {
            let t = sched::me(current());
            t.clear_tid = a[0];
            Ok(t.tid)
        }
        228 => sys_clock_gettime(a[0], a[1]),
        229 => sys_clock_getres(a[1]),
        230 => sys_clock_nanosleep(f, a[0], a[1], a[2]),
        257 => sys_openat(a[0], a[1], a[2], a[3]),
        262 => sys_newfstatat(a[0], a[1], a[2], a[3]),
        263 => sys_unlinkat(a[0], a[1], a[2]),
        267 => sys_readlinkat(a[0], a[1], a[2], a[3]),
        269 | 439 => sys_faccessat(a[0], a[1]),
        273 => Ok(0), // set_robust_list
        292 => sys_dup2(a[0], a[1]),
        22 => sys_pipe(a[0], 0),
        293 => sys_pipe(a[0], a[1]),
        302 => sys_prlimit(a[2], a[3]),
        318 => sys_getrandom(a[0], a[1]),
        332 => Err(ENOSYS), // statx: a libc cai para newfstatat
        334 => Err(ENOSYS), // rseq
        435 => Err(ENOSYS), // clone3
        _ => {
            crate::serial_println!("[linux] syscall não implementada: {}", nr);
            Err(ENOSYS)
        }
    };
    // Espera: a syscall já soltou tudo; agora a thread sai da CPU e roda de novo depois.
    if r == Err(super::poll::ERESTART) || r == Err(super::poll::ERESTART_CHILD) {
        let p = current();
        let t = sched::me(p);
        let (restartable, deadline) = (t.restartable, t.wait_deadline);
        if super::signal::has_deliverable(p) {
            sched::interrupt_restart(f, restartable);
        }
        if r == Err(super::poll::ERESTART_CHILD) {
            // wait4/waitid: dorme até um filho terminar (o exit dele acorda esta thread).
            sched::block_restart(f, State::WaitChild, true, None);
        }
        sched::block_restart(f, State::Sleep(crate::interrupts::ticks() + 1), restartable, deadline);
    }
    if TRACE { crate::serial_println!("[sc] {}({:#x},{:#x},{:#x},{:#x}) = {:?}", nr, a[0], a[1], a[2], a[3], r); }
    f.rax = match r {
        Ok(v) => v,
        Err(e) => (-e) as u64,
    };
    // A syscall terminou de verdade (não foi para uma espera "reinício").
    sched::end_restart(current());
    // Sinal pendente para esta thread? Entrega antes de voltar ao programa.
    super::signal::on_syscall_exit(f);
}

// ---- Acesso à memória do programa -------------------------------------------------------

fn user_buf(p: &mut Process, addr: u64, len: u64) -> Result<&'static mut [u8], i64> {
    if len == 0 {
        return Ok(&mut []);
    }
    if !p.check_range(addr, len) {
        return Err(EFAULT);
    }
    Ok(unsafe { core::slice::from_raw_parts_mut(addr as *mut u8, len as usize) })
}

fn put_u64(p: &mut Process, addr: u64, v: u64) -> Result<(), i64> {
    user_buf(p, addr, 8)?.copy_from_slice(&v.to_le_bytes());
    Ok(())
}

fn get_u64(p: &mut Process, addr: u64) -> Result<u64, i64> {
    Ok(u64::from_le_bytes(user_buf(p, addr, 8)?.try_into().unwrap()))
}

/// Lê uma string C (terminada em 0) do programa.
fn user_cstr(p: &mut Process, addr: u64) -> Result<String, i64> {
    let mut out = Vec::new();
    let mut a = addr;
    loop {
        if out.len() > 4096 {
            return Err(ENAMETOOLONG);
        }
        let b = user_buf(p, a, 1)?[0];
        if b == 0 {
            break;
        }
        out.push(b);
        a += 1;
    }
    String::from_utf8(out).map_err(|_| EINVAL)
}

fn user_path(p: &mut Process, dirfd: u64, addr: u64) -> Result<String, i64> {
    let s = user_cstr(p, addr)?;
    // dirfd é um `int` no Linux: os 32 bits de cima não contam (-100 chega como 0xffffff9c).
    let dirfd = dirfd as i32 as i64 as u64;
    let base = if s.starts_with('/') || dirfd as i64 == AT_FDCWD {
        p.cwd.clone()
    } else {
        let f = get_fd(p, dirfd)?;
        let b = f.borrow();
        if !b.is_dir() {
            return Err(ENOTDIR);
        }
        b.path.clone()
    };
    let full = vfs::normalize(&base, &s);
    if TRACE {
        crate::serial_println!("[path] pid {} cwd {} {:?} -> {}", p.pid, p.cwd, s, full);
    }
    Ok(full)
}

// ---- Descritores ---------------------------------------------------------------------

fn get_fd(p: &Process, fd: u64) -> Result<FileRef, i64> {
    p.fds.get(fd as usize).and_then(|f| f.clone()).ok_or(EBADF)
}

/// Coloca um arquivo novo no menor descritor livre.
pub fn install_fd(p: &mut Process, f: OpenFile) -> Result<u64, i64> {
    alloc_fd(p, Rc::new(RefCell::new(f)), 0)
}

fn alloc_fd(p: &mut Process, f: FileRef, min: usize) -> Result<u64, i64> {
    for i in min..p.fds.len() {
        if p.fds[i].is_none() {
            p.fds[i] = Some(f);
            return Ok(i as u64);
        }
    }
    if p.fds.len() >= 256 {
        return Err(EMFILE);
    }
    while p.fds.len() < min {
        p.fds.push(None);
    }
    p.fds.push(Some(f));
    Ok((p.fds.len() - 1) as u64)
}

fn flush_all() {
    for f in current().fds.iter().flatten() {
        let _ = f.borrow_mut().flush();
    }
}

// ---- Arquivos ------------------------------------------------------------------------------

fn sys_openat(dirfd: u64, path: u64, flags: u64, _mode: u64) -> R {
    let p = current();
    let path = user_path(p, dirfd, path)?;
    let f = vfs::open(&path, flags as u32)?;
    alloc_fd(p, Rc::new(RefCell::new(f)), 0)
}

fn sys_close(fd: u64) -> R {
    let p = current();
    let f = p.fds.get_mut(fd as usize).and_then(|f| f.take()).ok_or(EBADF)?;
    // Só grava no NMONFS1 quando o último descritor que aponta para o arquivo fecha.
    if Rc::strong_count(&f) == 1 {
        f.borrow_mut().flush().map_err(|_| EFBIG)?;
    }
    Ok(0)
}

fn read_into(f: &mut OpenFile, buf: &mut [u8], at: Option<u64>) -> R {
    let off = at.unwrap_or(f.offset);
    let n = match &f.kind {
        Kind::Tty | Kind::Dev(vfs::Dev::Tty) => 0, // ainda sem entrada de teclado: fim de arquivo
        Kind::Dev(vfs::Dev::Null) => 0,
        Kind::Dev(vfs::Dev::Zero) => {
            buf.fill(0);
            buf.len()
        }
        Kind::Dev(vfs::Dev::Random) => {
            fill_random(buf);
            buf.len()
        }
        Kind::Data { data, .. } => copy_at(data, off, buf),
        Kind::Static(d) => copy_at(d, off, buf),
        Kind::Dir { .. } => return Err(EISDIR),
        Kind::PipeRead(pipe) => {
            let mut q = pipe.borrow_mut();
            let n = q.data.len().min(buf.len());
            for (i, b) in q.data.drain(..n).enumerate() {
                buf[i] = b;
            }
            return Ok(n as u64);
        }
        Kind::PipeWrite(_) => return Err(EBADF),
        Kind::Socket(_) | Kind::EventFd(_) | Kind::Epoll(_) => return Err(EINVAL),
    };
    if at.is_none() {
        f.offset += n as u64;
    }
    Ok(n as u64)
}

fn copy_at(src: &[u8], off: u64, buf: &mut [u8]) -> usize {
    if off >= src.len() as u64 {
        return 0;
    }
    let s = &src[off as usize..];
    let n = s.len().min(buf.len());
    buf[..n].copy_from_slice(&s[..n]);
    n
}

fn write_from(p: &mut Process, f: &mut OpenFile, data: &[u8]) -> R {
    if f.flags & vfs::O_ACCMODE == 0 && !f.is_tty() && !matches!(f.kind, Kind::Dev(_) | Kind::PipeWrite(_)) {
        return Err(EBADF);
    }
    match &mut f.kind {
        Kind::Tty | Kind::Dev(vfs::Dev::Tty) => p.write_output(data),
        Kind::Dev(_) => {}
        Kind::Data { data: buf, home: Some(_), dirty } => {
            let off = if f.flags & vfs::O_APPEND != 0 { buf.len() } else { f.offset as usize };
            let end = off + data.len();
            if end > crate::fs::MAX_FILE_BYTES {
                return Err(EFBIG);
            }
            if buf.len() < end {
                buf.resize(end, 0);
            }
            buf[off..end].copy_from_slice(data);
            *dirty = true;
            f.offset = end as u64;
        }
        Kind::Dir { .. } => return Err(EISDIR),
        Kind::PipeWrite(pipe) => {
            let mut q = pipe.borrow_mut();
            if q.readers == 0 {
                // Ninguém vai ler (o leitor fechou): SIGPIPE, como no Linux.
                drop(q);
                let p = current();
                let cur = p.cur;
                super::signal::send_thread(p, cur, super::signal::SigInfo::new(super::signal::SIGPIPE, super::signal::SI_KERNEL));
                return Err(EPIPE);
            }
            q.data.extend(data.iter().copied());
        }
        _ => return Err(EBADF),
    }
    Ok(data.len() as u64)
}

/// read em qualquer tipo de arquivo, com espera para sockets, pipes e eventfd.
fn do_read(_p: &mut Process, f: &FileRef, buf: &mut [u8]) -> R {
    use super::poll;
    enum K {
        Sock(super::net::SockRef),
        Ev(Rc<RefCell<poll::EventFd>>),
        PipeEmpty,
        Plain,
    }
    let (k, nb) = {
        let b = f.borrow();
        let k = match &b.kind {
            Kind::Socket(s) => K::Sock(s.clone()),
            Kind::EventFd(e) => K::Ev(e.clone()),
            Kind::PipeRead(pipe) => {
                let q = pipe.borrow();
                if q.data.is_empty() && q.writers > 0 && !buf.is_empty() { K::PipeEmpty } else { K::Plain }
            }
            _ => K::Plain,
        };
        (k, poll::is_nonblock(&b))
    };
    match k {
        K::Sock(s) => super::netcalls::recv_common(&s, nb, buf, 0).map(|(n, _, _)| n),
        K::Ev(e) => match poll::eventfd_read(&e, buf) {
            Err(EAGAIN) => Err(poll::wait_or_eagain(nb)),
            r => r,
        },
        // Pipe vazio com alguém que ainda pode escrever: espera (ou EAGAIN).
        K::PipeEmpty => Err(poll::wait_or_eagain(nb)),
        K::Plain => read_into(&mut f.borrow_mut(), buf, None),
    }
}

/// write em qualquer tipo de arquivo, com espera para sockets, pipes cheios e eventfd.
fn do_write(p: &mut Process, f: &FileRef, data: &[u8]) -> R {
    use super::poll;
    enum K {
        Sock(super::net::SockRef),
        Ev(Rc<RefCell<poll::EventFd>>),
        PipeFull(usize),
        Plain,
    }
    let (k, nb) = {
        let b = f.borrow();
        let k = match &b.kind {
            Kind::Socket(s) => K::Sock(s.clone()),
            Kind::EventFd(e) => K::Ev(e.clone()),
            Kind::PipeWrite(pipe) => {
                let q = pipe.borrow();
                if q.readers > 0 && q.data.len() + data.len() > PIPE_MAX {
                    K::PipeFull(PIPE_MAX.saturating_sub(q.data.len()))
                } else {
                    K::Plain
                }
            }
            _ => K::Plain,
        };
        (k, poll::is_nonblock(&b))
    };
    match k {
        K::Sock(s) => super::netcalls::send_common(&s, nb, data, None, 0),
        K::Ev(e) => match poll::eventfd_write(&e, data) {
            Err(EAGAIN) => Err(poll::wait_or_eagain(nb)),
            r => r,
        },
        // Pipe cheio: escreve o que cabe, ou espera quem lê esvaziar.
        K::PipeFull(room) if room > 0 => write_from(p, &mut f.borrow_mut(), &data[..room]),
        K::PipeFull(_) => Err(poll::wait_or_eagain(nb)),
        K::Plain => write_from(p, &mut f.borrow_mut(), data),
    }
}

fn sys_read(fd: u64, buf: u64, len: u64) -> R {
    let p = current();
    let f = get_fd(p, fd)?;
    let b = user_buf(p, buf, len)?;
    do_read(p, &f, b)
}

fn sys_pread(fd: u64, buf: u64, len: u64, off: u64) -> R {
    let p = current();
    let f = get_fd(p, fd)?;
    let b = user_buf(p, buf, len)?;
    read_into(&mut f.borrow_mut(), b, Some(off))
}

fn sys_write(fd: u64, buf: u64, len: u64) -> R {
    let p = current();
    let f = get_fd(p, fd)?;
    let data = user_buf(p, buf, len)?;
    do_write(p, &f, data)
}

/// sendfile: copia de um arquivo para outro dentro do kernel (o `cat` do BusyBox usa).
fn sys_sendfile(out_fd: u64, in_fd: u64, off_ptr: u64, count: u64) -> R {
    let p = current();
    let src = get_fd(p, in_fd)?;
    let dst = get_fd(p, out_fd)?;
    let mut buf = alloc::vec![0u8; count.min(64 * 1024) as usize];
    let n = if off_ptr != 0 {
        let off = get_u64(p, off_ptr)?;
        let n = read_into(&mut src.borrow_mut(), &mut buf, Some(off))?;
        put_u64(p, off_ptr, off + n)?;
        n
    } else {
        read_into(&mut src.borrow_mut(), &mut buf, None)?
    };
    // destino pode ser socket, pipe... (o httpd do BusyBox manda arquivos assim)
    do_write(p, &dst, &buf[..n as usize])
}

fn iovecs(p: &mut Process, iov: u64, cnt: u64) -> Result<Vec<(u64, u64)>, i64> {
    if cnt > 1024 {
        return Err(EINVAL);
    }
    let mut v = Vec::new();
    for i in 0..cnt {
        v.push((get_u64(p, iov + i * 16)?, get_u64(p, iov + i * 16 + 8)?));
    }
    Ok(v)
}

fn sys_writev(fd: u64, iov: u64, cnt: u64) -> R {
    let p = current();
    let f = get_fd(p, fd)?;
    let mut total = 0;
    for (base, len) in iovecs(p, iov, cnt)? {
        let data = user_buf(p, base, len)?;
        match do_write(p, &f, data) {
            Ok(n) => {
                total += n;
                if n < len {
                    break;
                }
            }
            Err(e) if total == 0 => return Err(e),
            Err(_) => break,
        }
    }
    Ok(total)
}

fn sys_readv(fd: u64, iov: u64, cnt: u64) -> R {
    let p = current();
    let f = get_fd(p, fd)?;
    let mut total = 0;
    for (base, len) in iovecs(p, iov, cnt)? {
        let b = user_buf(p, base, len)?;
        match do_read(p, &f, b) {
            Ok(n) => {
                total += n;
                if n < len {
                    break;
                }
            }
            Err(e) if total == 0 => return Err(e),
            Err(_) => break,
        }
    }
    Ok(total)
}

fn sys_lseek(fd: u64, off: i64, whence: u64) -> R {
    let p = current();
    let f = get_fd(p, fd)?;
    let mut f = f.borrow_mut();
    if f.is_tty() || matches!(f.kind, Kind::PipeRead(_) | Kind::PipeWrite(_) | Kind::Socket(_) | Kind::Epoll(_) | Kind::EventFd(_)) {
        return Err(ESPIPE);
    }
    let base = match whence {
        0 => 0,
        1 => f.offset as i64,
        2 => f.size() as i64,
        _ => return Err(EINVAL),
    };
    let n = base.checked_add(off).filter(|v| *v >= 0).ok_or(EINVAL)?;
    f.offset = n as u64;
    Ok(n as u64)
}

/// struct stat do x86_64 (144 bytes).
fn write_stat(p: &mut Process, addr: u64, path: &str, mode: u32, size: u64) -> R {
    let b = user_buf(p, addr, 144)?;
    b.fill(0);
    let now = unix_time();
    b[0..8].copy_from_slice(&1u64.to_le_bytes()); // st_dev
    b[8..16].copy_from_slice(&vfs::inode_of(path).to_le_bytes());
    b[16..24].copy_from_slice(&1u64.to_le_bytes()); // st_nlink
    b[24..28].copy_from_slice(&mode.to_le_bytes());
    b[48..56].copy_from_slice(&size.to_le_bytes());
    b[56..64].copy_from_slice(&4096u64.to_le_bytes()); // st_blksize
    b[64..72].copy_from_slice(&size.div_ceil(512).to_le_bytes());
    for t in [72, 88, 104] {
        b[t..t + 8].copy_from_slice(&now.to_le_bytes());
    }
    Ok(0)
}

fn stat_open(f: &OpenFile) -> (u32, u64) {
    match &f.kind {
        Kind::Tty | Kind::Dev(_) => (vfs::S_IFCHR | 0o620, 0),
        Kind::Dir { .. } => (vfs::S_IFDIR | 0o755, 4096),
        Kind::Static(_) => (vfs::S_IFREG | 0o755, f.size()),
        Kind::Data { .. } => (vfs::S_IFREG | 0o644, f.size()),
        Kind::PipeRead(_) | Kind::PipeWrite(_) => (vfs::S_IFIFO | 0o600, 0),
        Kind::Socket(_) => (vfs::S_IFSOCK | 0o777, 0),
        Kind::Epoll(_) | Kind::EventFd(_) => (0o600, 0),
    }
}

fn sys_fstat(fd: u64, st: u64) -> R {
    let p = current();
    let f = get_fd(p, fd)?;
    let (mode, size, path) = {
        let b = f.borrow();
        let (m, s) = stat_open(&b);
        (m, s, b.path.clone())
    };
    write_stat(p, st, &path, mode, size)
}

fn sys_newfstatat(dirfd: u64, path: u64, st: u64, flags: u64) -> R {
    let p = current();
    if flags & AT_EMPTY_PATH != 0 && user_cstr(p, path)?.is_empty() {
        return sys_fstat(dirfd, st);
    }
    let path = user_path(p, dirfd, path)?;
    let node = vfs::lookup(&path).ok_or(ENOENT)?;
    let (mode, size) = match node {
        // stat (sem o "l") segue o link
        vfs::Node::Link(t) if flags & 0x100 == 0 => vfs::lookup(&t).map_or((0, 0), |n| vfs::stat_of(&n)),
        n => vfs::stat_of(&n),
    };
    write_stat(p, st, &path, mode, size)
}

fn sys_faccessat(dirfd: u64, path: u64) -> R {
    let p = current();
    let path = user_path(p, dirfd, path)?;
    vfs::lookup(&path).map(|_| 0).ok_or(ENOENT)
}

fn sys_getdents64(fd: u64, buf: u64, len: u64) -> R {
    let p = current();
    let f = get_fd(p, fd)?;
    let out = user_buf(p, buf, len)?;
    let mut f = f.borrow_mut();
    let dir_path = f.path.clone();
    let off = f.offset as usize;
    let Kind::Dir { entries } = &f.kind else { return Err(ENOTDIR) };
    // "." e ".." primeiro, depois as entradas de verdade.
    let mut all: Vec<(String, u8)> = Vec::new();
    all.push((String::from("."), vfs::DT_DIR));
    all.push((String::from(".."), vfs::DT_DIR));
    all.extend(entries.iter().cloned());
    let mut pos = 0usize;
    let mut idx = off;
    while idx < all.len() {
        let (name, t) = &all[idx];
        let reclen = (19 + name.len() + 1 + 7) & !7;
        if pos + reclen > out.len() {
            if pos == 0 {
                return Err(EINVAL);
            }
            break;
        }
        let e = &mut out[pos..pos + reclen];
        e.fill(0);
        let ino = vfs::inode_of(&alloc::format!("{}/{}", dir_path, name));
        e[0..8].copy_from_slice(&ino.to_le_bytes());
        e[8..16].copy_from_slice(&((idx + 1) as u64).to_le_bytes());
        e[16..18].copy_from_slice(&(reclen as u16).to_le_bytes());
        e[18] = *t;
        e[19..19 + name.len()].copy_from_slice(name.as_bytes());
        pos += reclen;
        idx += 1;
    }
    f.offset = idx as u64;
    Ok(pos as u64)
}

fn sys_readlinkat(dirfd: u64, path: u64, buf: u64, len: u64) -> R {
    let p = current();
    let path = user_path(p, dirfd, path)?;
    match vfs::lookup(&path) {
        Some(vfs::Node::Link(t)) => {
            let b = user_buf(p, buf, len)?;
            let n = t.len().min(b.len());
            b[..n].copy_from_slice(&t.as_bytes()[..n]);
            Ok(n as u64)
        }
        Some(_) => Err(EINVAL),
        None => Err(ENOENT),
    }
}

fn sys_unlinkat(dirfd: u64, path: u64, flags: u64) -> R {
    let p = current();
    let path = user_path(p, dirfd, path)?;
    if flags & AT_REMOVEDIR != 0 {
        return Err(EPERM);
    }
    match vfs::lookup(&path) {
        Some(vfs::Node::Home(name)) => crate::fs::rm(&name).map(|_| 0).map_err(|_| ENOENT),
        Some(vfs::Node::Dir(_)) => Err(EISDIR),
        Some(_) => Err(EROFS),
        None => Err(ENOENT),
    }
}

fn sys_getcwd(buf: u64, len: u64) -> R {
    let p = current();
    let cwd = p.cwd.clone();
    if (cwd.len() + 1) as u64 > len {
        return Err(ERANGE);
    }
    let b = user_buf(p, buf, cwd.len() as u64 + 1)?;
    b[..cwd.len()].copy_from_slice(cwd.as_bytes());
    b[cwd.len()] = 0;
    Ok(cwd.len() as u64 + 1)
}

fn sys_chdir(path: u64) -> R {
    let p = current();
    let path = user_path(p, AT_FDCWD as u64, path)?;
    match vfs::lookup(&path) {
        Some(vfs::Node::Dir(d)) => {
            p.cwd = d;
            Ok(0)
        }
        Some(_) => Err(ENOTDIR),
        None => Err(ENOENT),
    }
}

fn sys_dup(fd: u64, min: usize) -> R {
    let p = current();
    let f = get_fd(p, fd)?;
    alloc_fd(p, f, min)
}

fn sys_dup2(old: u64, new: u64) -> R {
    let p = current();
    let f = get_fd(p, old)?;
    if old == new {
        return Ok(new);
    }
    if new >= 256 {
        return Err(EBADF);
    }
    while p.fds.len() <= new as usize {
        p.fds.push(None);
    }
    if let Some(prev) = p.fds[new as usize].replace(f) {
        if Rc::strong_count(&prev) == 1 {
            let _ = prev.borrow_mut().flush();
        }
    }
    Ok(new)
}

fn sys_fcntl(fd: u64, cmd: u64, arg: u64) -> R {
    let p = current();
    let f = get_fd(p, fd)?;
    match cmd {
        0 | 1030 => sys_dup(fd, arg as usize), // F_DUPFD, F_DUPFD_CLOEXEC
        1 | 2 => Ok(0),                        // F_GETFD / F_SETFD
        3 => Ok(f.borrow().flags as u64), // F_GETFL
        4 => {
            // F_SETFL: só O_APPEND e O_NONBLOCK podem mudar
            let mut b = f.borrow_mut();
            let keep = b.flags & !(vfs::O_APPEND | super::poll::O_NONBLOCK);
            b.flags = keep | (arg as u32 & (vfs::O_APPEND | super::poll::O_NONBLOCK));
            Ok(0)
        }
        _ => Err(EINVAL),
    }
}

fn sys_ioctl(fd: u64, req: u64, arg: u64) -> R {
    let p = current();
    let f = get_fd(p, fd)?;
    match req {
        0x5421 => {
            // FIONBIO: liga/desliga não bloqueante
            let on = sched::get_u32(p, arg).ok_or(EFAULT)? != 0;
            let mut b = f.borrow_mut();
            if on {
                b.flags |= super::poll::O_NONBLOCK;
            } else {
                b.flags &= !super::poll::O_NONBLOCK;
            }
            return Ok(0);
        }
        0x541B => {
            // FIONREAD: quantos bytes dá para ler agora
            let n = match &f.borrow().kind {
                Kind::PipeRead(q) => q.borrow().data.len(),
                Kind::Socket(s) => s.borrow().available(),
                Kind::Data { .. } | Kind::Static(_) => f.borrow().size().saturating_sub(f.borrow().offset) as usize,
                _ => 0,
            };
            user_buf(p, arg, 4)?.copy_from_slice(&(n as u32).to_le_bytes());
            return Ok(0);
        }
        0x8912..=0x8935 if matches!(f.borrow().kind, Kind::Socket(_)) => return super::netcalls::ifreq_ioctl(req, arg),
        _ => {}
    }
    if !f.borrow().is_tty() {
        return Err(ENOTTY);
    }
    match req {
        0x5401 => {
            // TCGETS: um termios do kernel (36 bytes) "neutro"; a libc só quer saber se
            // é terminal. Cuidado: escrever mais que 36 bytes estoura a pilha do programa.
            user_buf(p, arg, 36)?.fill(0);
            Ok(0)
        }
        0x5402..=0x5404 => Ok(0), // TCSETS*
        0x5413 => {
            // TIOCGWINSZ: linhas, colunas
            let b = user_buf(p, arg, 8)?;
            b.fill(0);
            b[0..2].copy_from_slice(&25u16.to_le_bytes());
            b[2..4].copy_from_slice(&80u16.to_le_bytes());
            Ok(0)
        }
        0x540F => {
            // TIOCGPGRP
            user_buf(p, arg, 4)?.copy_from_slice(&1u32.to_le_bytes());
            Ok(0)
        }
        _ => Err(ENOTTY),
    }
}

// ---- Memória ---------------------------------------------------------------------------------

const MAP_FIXED: u64 = 0x10;
const MAP_ANONYMOUS: u64 = 0x20;
const MAP_FIXED_NOREPLACE: u64 = 0x10_0000;

fn sys_mmap(addr: u64, len: u64, _prot: u64, flags: u64, fd: u64, off: u64) -> R {
    let p = current();
    if len == 0 || off % PAGE != 0 {
        return Err(EINVAL);
    }
    let len = len.checked_add(PAGE - 1).ok_or(ENOMEM)? & !(PAGE - 1);
    let start = if flags & (MAP_FIXED | MAP_FIXED_NOREPLACE) != 0 {
        if addr % PAGE != 0 || addr < super::USER_MIN || addr.checked_add(len).is_none_or(|e| e > super::USER_END) {
            return Err(EINVAL);
        }
        if p.overlaps(addr, addr + len) {
            if flags & MAP_FIXED_NOREPLACE != 0 {
                return Err(EEXIST);
            }
            p.remove_range(addr, addr + len);
        }
        addr
    } else {
        p.find_free(len).ok_or(ENOMEM)?
    };
    p.add_vma(start, start + len);
    if flags & MAP_ANONYMOUS == 0 {
        // Arquivo: copia o conteúdo agora (cópia privada; sem MAP_SHARED de verdade).
        let f = get_fd(p, fd)?;
        let b = user_buf(p, start, len)?;
        read_into(&mut f.borrow_mut(), b, Some(off))?;
    }
    Ok(start)
}

fn sys_munmap(addr: u64, len: u64) -> R {
    let p = current();
    if addr % PAGE != 0 || len == 0 {
        return Err(EINVAL);
    }
    let end = (addr.saturating_add(len) + PAGE - 1) & !(PAGE - 1);
    p.remove_range(addr, end.min(super::USER_END));
    Ok(0)
}

fn sys_brk(new: u64) -> R {
    let p = current();
    let old_top = (p.brk + PAGE - 1) & !(PAGE - 1);
    if new < p.brk_start {
        return Ok(p.brk);
    }
    let new_top = (new + PAGE - 1) & !(PAGE - 1);
    if new_top > old_top {
        if p.overlaps(old_top, new_top) || new_top >= super::MMAP_BASE {
            return Ok(p.brk);
        }
        p.add_vma(old_top, new_top);
    } else if new_top < old_top {
        p.remove_range(new_top, old_top);
    }
    p.brk = new;
    Ok(new)
}

fn sys_arch_prctl(code: u64, addr: u64) -> R {
    use x86_64::registers::model_specific::Msr;
    match code {
        0x1002 => {
            // ARCH_SET_FS: base do TLS
            if addr >= super::USER_END {
                return Err(EPERM);
            }
            unsafe { Msr::new(super::MSR_FS_BASE).write(addr) };
            Ok(0)
        }
        0x1003 => {
            // ARCH_GET_FS
            let v = unsafe { Msr::new(super::MSR_FS_BASE).read() };
            put_u64(current(), addr, v)?;
            Ok(0)
        }
        0x1001 | 0x1004 => Ok(0), // GS: não usado
        _ => Err(EINVAL),
    }
}

/// futex: a base de mutexes, condições e pthread_join da glibc.
fn sys_futex(f: &SyscallFrame, uaddr: u64, op: u64, val: u64, timeout: u64, uaddr2: u64, val3: u64) -> R {
    let p = current();
    let cmd = op & 0x7f; // tira FUTEX_PRIVATE_FLAG (128) e FUTEX_CLOCK_REALTIME (256)
    let val = val as u32;
    match cmd {
        0 | 9 => {
            // FUTEX_WAIT / FUTEX_WAIT_BITSET
            let cur = sched::get_u32(p, uaddr).ok_or(EFAULT)?;
            if cur != val {
                return Err(EAGAIN);
            }
            let deadline = if timeout == 0 {
                None
            } else {
                let (s, ns) = (get_u64(p, timeout)?, get_u64(p, timeout + 8)?);
                let now = crate::interrupts::ticks();
                if cmd == 0 {
                    Some(now + ticks_of(s, ns)) // relativo
                } else {
                    // absoluto, no relógio pedido
                    let (cs, cns) = clock(if op & 256 != 0 { 0 } else { 1 });
                    Some(now + ticks_of(s, ns).saturating_sub(ticks_of(cs, cns)))
                }
            };
            sched::block(f, State::Futex { addr: uaddr, deadline }, 0)
        }
        1 | 10 => Ok(sched::futex_wake(p, uaddr, val as u64)), // FUTEX_WAKE(_BITSET)
        3 | 4 => {
            // FUTEX_REQUEUE / FUTEX_CMP_REQUEUE (val2 vem no lugar do timeout)
            if cmd == 4 && sched::get_u32(p, uaddr).ok_or(EFAULT)? != val3 as u32 {
                return Err(EAGAIN);
            }
            let woken = sched::futex_wake(p, uaddr, val as u64);
            let moved = sched::futex_requeue(p, uaddr, uaddr2, timeout);
            Ok(woken + if cmd == 4 { moved } else { 0 })
        }
        5 => {
            // FUTEX_WAKE_OP: opera em *uaddr2, acorda em uaddr e, se a condição valer, em uaddr2
            let old = sched::get_u32(p, uaddr2).ok_or(EFAULT)?;
            let mut opn = ((val3 >> 28) & 0xf) as u32;
            let cmp = (val3 >> 24) & 0xf;
            let sext12 = |v: u64| (((v & 0xfff) as i32) << 20) >> 20;
            let mut oparg = sext12(val3 >> 12) as u32;
            let cmparg = sext12(val3);
            if opn & 8 != 0 {
                oparg = 1u32.wrapping_shl(oparg);
                opn &= 7;
            }
            let new = match opn {
                0 => oparg,
                1 => old.wrapping_add(oparg),
                2 => old | oparg,
                3 => old & !oparg,
                4 => old ^ oparg,
                _ => return Err(ENOSYS),
            };
            user_buf(p, uaddr2, 4)?.copy_from_slice(&new.to_le_bytes());
            let o = old as i32;
            let hit = match cmp {
                0 => o == cmparg,
                1 => o != cmparg,
                2 => o < cmparg,
                3 => o <= cmparg,
                4 => o > cmparg,
                5 => o >= cmparg,
                _ => return Err(ENOSYS),
            };
            let mut n = sched::futex_wake(p, uaddr, val as u64);
            if hit {
                n += sched::futex_wake(p, uaddr2, timeout);
            }
            Ok(n)
        }
        _ => {
            crate::serial_println!("[linux] futex op não suportada: {}", op);
            Err(ENOSYS)
        }
    }
}

fn sys_yield(f: &SyscallFrame) -> R {
    let p = current();
    if sched::others_alive(p) {
        sched::block(f, State::Ready, 0);
    }
    Ok(0)
}

// ---- Tempo -------------------------------------------------------------------------------------

/// Segundos desde 1970 a partir do relógio CMOS.
pub fn unix_time() -> u64 {
    let t = crate::rtc::now();
    let (y, m, d) = (t.year as i64, t.month as i64, t.day as i64);
    // dias desde a época (algoritmo de Howard Hinnant)
    let y2 = if m <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    (days * 86400 + t.hour as i64 * 3600 + t.minute as i64 * 60 + t.second as i64).max(0) as u64
}

static BOOT_UNIX: AtomicU64 = AtomicU64::new(0);

/// (segundos, nanossegundos) do relógio pedido.
fn clock(id: u64) -> (u64, u64) {
    let ticks = crate::interrupts::ticks();
    let hz = crate::interrupts::TICK_HZ;
    let mono = (ticks / hz, (ticks % hz) * (1_000_000_000 / hz));
    match id {
        0 | 5 | 8 | 11 => {
            // REALTIME: hora do CMOS no boot + tempo desde o boot (o CMOS só tem segundos)
            let mut boot = BOOT_UNIX.load(Ordering::Relaxed);
            if boot == 0 {
                boot = unix_time().saturating_sub(mono.0);
                BOOT_UNIX.store(boot, Ordering::Relaxed);
            }
            (boot + mono.0, mono.1)
        }
        _ => mono,
    }
}

fn sys_clock_gettime(id: u64, ts: u64) -> R {
    let (s, ns) = clock(id);
    let p = current();
    put_u64(p, ts, s)?;
    put_u64(p, ts + 8, ns)?;
    Ok(0)
}

fn sys_clock_getres(ts: u64) -> R {
    if ts != 0 {
        let p = current();
        put_u64(p, ts, 0)?;
        put_u64(p, ts + 8, 1_000_000_000 / crate::interrupts::TICK_HZ)?;
    }
    Ok(0)
}

fn sys_gettimeofday(tv: u64) -> R {
    if tv != 0 {
        let (s, ns) = clock(0);
        let p = current();
        put_u64(p, tv, s)?;
        put_u64(p, tv + 8, ns / 1000)?;
    }
    Ok(0)
}

fn sys_time(t: u64) -> R {
    let (s, _) = clock(0);
    if t != 0 {
        put_u64(current(), t, s)?;
    }
    Ok(s)
}

fn ticks_of(s: u64, ns: u64) -> u64 {
    let hz = crate::interrupts::TICK_HZ;
    s.saturating_mul(hz).saturating_add(ns.div_ceil(1_000_000_000 / hz))
}

/// Dorme: a thread sai da CPU e as outras rodam (o Ctrl+C continua funcionando).
fn sleep_until(f: &SyscallFrame, until: u64) -> R {
    if until <= crate::interrupts::ticks() {
        return Ok(0);
    }
    sched::block(f, State::Sleep(until), 0)
}

fn sys_nanosleep(f: &SyscallFrame, req: u64) -> R {
    let p = current();
    let (s, ns) = (get_u64(p, req)?, get_u64(p, req + 8)?);
    sleep_until(f, crate::interrupts::ticks() + ticks_of(s, ns))
}

fn sys_clock_nanosleep(f: &SyscallFrame, id: u64, flags: u64, req: u64) -> R {
    let p = current();
    let (s, ns) = (get_u64(p, req)?, get_u64(p, req + 8)?);
    if flags & 1 != 0 {
        // TIMER_ABSTIME
        let (cs, cns) = clock(id);
        let now = ticks_of(cs, cns);
        let target = ticks_of(s, ns);
        sleep_until(f, crate::interrupts::ticks() + target.saturating_sub(now))
    } else {
        sleep_until(f, crate::interrupts::ticks() + ticks_of(s, ns))
    }
}

// ---- Sistema ------------------------------------------------------------------------------------

/// times: o NemonOS ainda não mede o tempo de CPU por processo; devolve zeros e o
/// relógio desde o boot (em ticks de 100 Hz, como o Linux).
fn sys_times(buf: u64) -> R {
    if buf != 0 {
        user_buf(current(), buf, 32)?.fill(0);
    }
    Ok(crate::interrupts::ticks() / (crate::interrupts::TICK_HZ / 100))
}

fn sys_getrusage(buf: u64) -> R {
    if buf != 0 {
        user_buf(current(), buf, 144)?.fill(0);
    }
    Ok(0)
}

fn sys_uname(buf: u64) -> R {
    let b = user_buf(current(), buf, 65 * 6)?;
    b.fill(0);
    let fields = ["Linux", "nemonos", "6.1.0-nemonos", "#1 NemonOS", "x86_64", "(none)"];
    for (i, s) in fields.iter().enumerate() {
        b[i * 65..i * 65 + s.len()].copy_from_slice(s.as_bytes());
    }
    // Mostra a versão do NemonOS no campo "version".
    let v = alloc::format!("#1 NemonOS {}", crate::VERSION);
    b[3 * 65..3 * 65 + 64].fill(0);
    b[3 * 65..3 * 65 + v.len().min(64)].copy_from_slice(&v.as_bytes()[..v.len().min(64)]);
    Ok(0)
}

fn sys_sysinfo(buf: u64) -> R {
    let b = user_buf(current(), buf, 112)?;
    b.fill(0);
    let up = crate::interrupts::ticks() / crate::interrupts::TICK_HZ;
    let (free, total) = crate::memory::stats();
    b[0..8].copy_from_slice(&up.to_le_bytes());
    b[32..40].copy_from_slice(&total.to_le_bytes());
    b[40..48].copy_from_slice(&free.to_le_bytes());
    b[80..82].copy_from_slice(&1u16.to_le_bytes());
    b[104..108].copy_from_slice(&1u32.to_le_bytes());
    Ok(0)
}

fn sys_getrlimit(res: u64, out: u64) -> R {
    let (cur, max) = match res {
        3 => (super::STACK_SIZE, super::STACK_SIZE), // RLIMIT_STACK
        7 => (256, 256),                             // RLIMIT_NOFILE
        _ => (u64::MAX, u64::MAX),
    };
    let p = current();
    put_u64(p, out, cur)?;
    put_u64(p, out + 8, max)?;
    Ok(0)
}

fn sys_prlimit(res: u64, old: u64) -> R {
    if old != 0 { sys_getrlimit(res, old) } else { Ok(0) }
}

fn sys_getresid(a: u64, b: u64, c: u64) -> R {
    let p = current();
    for x in [a, b, c] {
        if x != 0 {
            user_buf(p, x, 4)?.fill(0);
        }
    }
    Ok(0)
}

fn sys_sched_getaffinity(len: u64, mask: u64) -> R {
    if len < 8 {
        return Err(EINVAL);
    }
    let b = user_buf(current(), mask, 8)?;
    b.copy_from_slice(&1u64.to_le_bytes());
    Ok(8)
}

static RNG: AtomicU64 = AtomicU64::new(0);

pub fn fill_random(buf: &mut [u8]) {
    let mut s = RNG.load(Ordering::Relaxed);
    if s == 0 {
        s = unsafe { core::arch::x86_64::_rdtsc() } ^ 0x9E37_79B9_7F4A_7C15;
    }
    for chunk in buf.chunks_mut(8) {
        // xorshift64*
        s ^= s >> 12;
        s ^= s << 25;
        s ^= s >> 27;
        let v = s.wrapping_mul(0x2545_F491_4F6C_DD1D).to_le_bytes();
        chunk.copy_from_slice(&v[..chunk.len()]);
    }
    RNG.store(s, Ordering::Relaxed);
}

fn sys_getrandom(buf: u64, len: u64) -> R {
    let b = user_buf(current(), buf, len.min(1 << 20))?;
    fill_random(b);
    Ok(b.len() as u64)
}

// ---- Processos ----------------------------------------------------------------------

const CLONE_VM: u64 = 0x100;
const CLONE_THREAD: u64 = 0x10000;
const CLONE_VFORK: u64 = 0x4000;
use sched::{CLONE_CHILD_SETTID, CLONE_PARENT_SETTID, CLONE_SETTLS};

fn sys_clone(f: &mut SyscallFrame, flags: u64, stack: u64, ptid: u64, ctid: u64, tls: u64) -> R {
    if flags & CLONE_THREAD != 0 {
        // pthread_create: nova thread no mesmo processo.
        if flags & CLONE_VM == 0 {
            return Err(EINVAL);
        }
        return sched::spawn_thread(f, flags, stack, ptid, ctid, tls);
    }
    if flags & CLONE_VM != 0 && stack == 0 {
        return Err(EINVAL);
    }
    let pid = super::fork(f, stack).map_err(|_| ENOMEM)?;
    // O pai continua aqui; o filho já está na tabela, pronto para rodar.
    let p = current();
    let child = super::find_proc(pid).ok_or(ENOMEM)?;
    {
        let t = &mut child.threads[0];
        if flags & sched::CLONE_CHILD_CLEARTID != 0 {
            t.clear_tid = ctid;
        }
        if flags & CLONE_SETTLS != 0 {
            t.fs = tls;
        }
    }
    if flags & CLONE_CHILD_SETTID != 0 && ctid != 0 {
        super::write_u32_in(child, ctid, pid as u32);
    }
    if flags & CLONE_PARENT_SETTID != 0 && ptid != 0 {
        let _ = user_buf(p, ptid, 4).map(|b| b.copy_from_slice(&(pid as u32).to_le_bytes()));
    }
    if flags & CLONE_VFORK != 0 {
        // vfork: o pai espera o filho fazer execve ou terminar.
        sched::block(f, State::Vfork(pid), pid);
    }
    Ok(pid)
}

/// wait4: recolhe um filho que terminou; sem nenhum ainda, espera.
fn sys_wait4(pid: i64, status: u64, options: u64) -> R {
    let p = current();
    match super::reap(p.pid, pid) {
        Some((cpid, e)) => {
            if status != 0 {
                let st: u32 = match e {
                    Exit::Code(c) => ((c as u32) & 0xff) << 8,
                    Exit::Signal(s) => (s as u32) & 0x7f,
                };
                user_buf(p, status, 4)?.copy_from_slice(&st.to_le_bytes());
            }
            Ok(cpid)
        }
        None if !super::has_child(p.pid, pid) => Err(ECHILD),
        None if options & 1 != 0 => Ok(0), // WNOHANG
        None => {
            let t = sched::me(p);
            t.restartable = true;
            t.wait_deadline = None;
            Err(super::poll::ERESTART_CHILD)
        }
    }
}

/// waitid(idtype, id, siginfo, options): como o wait4, com o resultado num siginfo.
fn sys_waitid(idtype: u64, id: i64, info: u64, options: u64) -> R {
    let pid = match idtype {
        0 => -1, // P_ALL
        1 => id, // P_PID
        2 => 0,  // P_PGID: todos (um grupo só)
        _ => return Err(EINVAL),
    };
    let p = current();
    match super::reap(p.pid, pid) {
        Some((cpid, e)) => {
            if info != 0 {
                let b = user_buf(p, info, 128)?;
                b.fill(0);
                let (code, st) = match e {
                    Exit::Code(c) => (1, c), // CLD_EXITED
                    Exit::Signal(s) => (2, s), // CLD_KILLED
                };
                b[0..4].copy_from_slice(&17i32.to_le_bytes());
                b[8..12].copy_from_slice(&(code as i32).to_le_bytes());
                b[16..20].copy_from_slice(&(cpid as i32).to_le_bytes());
                b[24..28].copy_from_slice(&st.to_le_bytes());
            }
            Ok(0)
        }
        None if !super::has_child(p.pid, pid) => Err(ECHILD),
        None if options & 1 != 0 => {
            if info != 0 {
                user_buf(p, info, 128)?.fill(0);
            }
            Ok(0)
        }
        None => {
            let t = sched::me(p);
            t.restartable = true;
            t.wait_deadline = None;
            Err(super::poll::ERESTART_CHILD)
        }
    }
}

fn sys_pipe(fds: u64, flags: u64) -> R {
    let p = current();
    user_buf(p, fds, 8)?;
    let pipe: vfs::Pipe = Rc::new(RefCell::new(vfs::PipeBuf::default()));
    let fl = vfs::O_RDWR | (flags as u32 & super::poll::O_NONBLOCK);
    let mk = |kind| Rc::new(RefCell::new(OpenFile { kind, path: String::from("pipe:"), offset: 0, flags: fl }));
    let r = alloc_fd(p, mk(Kind::PipeRead(pipe.clone())), 0)?;
    pipe.borrow_mut().writers += 1;
    pipe.borrow_mut().readers += 1;
    let w = match alloc_fd(p, mk(Kind::PipeWrite(pipe)), 0) {
        Ok(w) => w,
        Err(e) => {
            p.fds[r as usize] = None;
            return Err(e);
        }
    };
    let b = user_buf(p, fds, 8)?;
    b[0..4].copy_from_slice(&(r as u32).to_le_bytes());
    b[4..8].copy_from_slice(&(w as u32).to_le_bytes());
    Ok(0)
}

// ---- execve ---------------------------------------------------------------------------------------

fn user_str_array(p: &mut Process, mut addr: u64) -> Result<Vec<String>, i64> {
    let mut v = Vec::new();
    if addr == 0 {
        return Ok(v);
    }
    loop {
        let ptr = get_u64(p, addr)?;
        if ptr == 0 {
            return Ok(v);
        }
        if v.len() > 1024 {
            return Err(EINVAL);
        }
        v.push(user_cstr(p, ptr)?);
        addr += 8;
    }
}

fn sys_execve(f: &mut SyscallFrame, path: u64, argv: u64, envp: u64) -> R {
    let p = current();
    let raw = user_cstr(p, path)?;
    // Sem caminho: procura em /bin (como o PATH=/bin).
    let full = if raw.contains('/') { vfs::normalize(&p.cwd, &raw) } else { alloc::format!("/bin/{}", raw) };
    let argv = user_str_array(p, argv)?;
    let envp = user_str_array(p, envp)?;
    let img = match vfs::lookup_follow(&full).map(|(_, n)| n) {
        Some(vfs::Node::File(d)) => d,
        Some(vfs::Node::Dir(_)) => return Err(EACCES),
        Some(_) => return Err(ENOEXEC),
        None => return Err(ENOENT),
    };
    // Tudo que pode falhar é conferido aqui, antes de desmontar a imagem atual.
    match super::elf::check(img.as_slice()) {
        Err(_) => return Err(ENOEXEC),
        Ok(Some(interp)) if !matches!(vfs::lookup_follow(&interp).map(|(_, n)| n), Some(vfs::Node::File(_))) => return Err(ENOENT),
        Ok(_) => {}
    }
    flush_all();
    p.exe = full.clone();
    // execve num processo com várias threads: só a que chamou sobrevive (com o tid = pid).
    let me_idx = p.cur;
    let mut t = p.threads.swap_remove(me_idx);
    t.tid = p.pid;
    t.clear_tid = 0;
    p.threads.clear();
    p.threads.push(t);
    p.cur = 0;
    super::signal::exec_reset(p);
    // vfork: o pai pode continuar agora.
    let (pid, ppid) = (p.pid, p.ppid);
    if let Some(parent) = super::find_proc(ppid) {
        for t in parent.threads.iter_mut() {
            if t.state == State::Vfork(pid) {
                t.state = State::Ready;
            }
        }
    }
    match super::elf::load(p, img.as_slice(), &full, &argv, &envp) {
        Ok((entry, sp)) => {
            unsafe { x86_64::registers::model_specific::Msr::new(super::MSR_FS_BASE).write(0) };
            *f = SyscallFrame {
                rax: 0,
                rdi: 0,
                rsi: 0,
                rdx: 0,
                r10: 0,
                r8: 0,
                r9: 0,
                rbx: 0,
                rbp: 0,
                r12: 0,
                r13: 0,
                r14: 0,
                r15: 0,
                r11: 0x202,
                rcx: entry,
            };
            super::set_user_rsp(sp);
            Ok(0)
        }
        Err(e) => {
            // A imagem antiga já foi desmontada: não dá para voltar.
            p.write_output(e.as_bytes());
            p.write_output(b"\n");
            super::exit_process(Exit::Code(127))
        }
    }
}

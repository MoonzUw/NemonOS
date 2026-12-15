//! Esperar por vários arquivos ao mesmo tempo: `poll`/`ppoll`, `select`/`pselect6`,
//! `epoll` e `eventfd`. É o que os laços de eventos (glib, libuv, Chromium, servidores)
//! usam para saber quando um socket, pipe ou eventfd tem algo para ler ou escrever.
//!
//! Uma espera sem nada pronto para a thread e tenta de novo a cada tick (1 ms), até
//! algo ficar pronto, o prazo vencer ou chegar um sinal (que devolve -EINTR).

use super::sched;
use super::syscalls::errno::*;
use super::vfs::{Kind, OpenFile};
use super::{FileRef, Process, current};
use alloc::rc::{Rc, Weak};
use alloc::vec::Vec;
use core::cell::RefCell;

pub const POLLIN: u32 = 0x001;
pub const POLLOUT: u32 = 0x004;
pub const POLLERR: u32 = 0x008;
pub const POLLHUP: u32 = 0x010;
pub const POLLNVAL: u32 = 0x020;
pub const POLLRDNORM: u32 = 0x040;
pub const POLLWRNORM: u32 = 0x100;
pub const POLLRDHUP: u32 = 0x2000;
const EPOLLONESHOT: u32 = 1 << 30;
const EPOLLET: u32 = 1 << 31;

pub const O_NONBLOCK: u32 = 0o4000;

/// O que um arquivo aberto tem pronto agora.
#[derive(Clone, Copy, Default)]
pub struct Ready {
    pub r: bool,
    pub w: bool,
    pub hup: bool,
    pub err: bool,
}

impl Ready {
    /// Em bits de poll (só os pedidos em `want`, mais ERR/HUP que sempre valem).
    pub fn bits(&self, want: u32) -> u32 {
        let mut b = 0;
        if self.r {
            b |= POLLIN | POLLRDNORM;
        }
        if self.w {
            b |= POLLOUT | POLLWRNORM;
        }
        if self.hup {
            b |= POLLRDHUP;
        }
        let mut out = b & want;
        if self.err {
            out |= POLLERR;
        }
        if self.hup {
            out |= POLLHUP;
        }
        out
    }
}

pub fn status(f: &OpenFile, depth: u32) -> Ready {
    let all = Ready { r: true, w: true, ..Default::default() };
    match &f.kind {
        Kind::PipeRead(p) => {
            let b = p.borrow();
            Ready { r: !b.data.is_empty() || b.writers == 0, hup: b.writers == 0, ..Default::default() }
        }
        Kind::PipeWrite(p) => {
            let b = p.borrow();
            Ready { w: b.readers > 0 && b.data.len() < super::syscalls::PIPE_MAX, err: b.readers == 0, ..Default::default() }
        }
        Kind::Socket(s) => {
            let b = s.borrow();
            Ready { r: b.readable(), w: b.writable(), hup: b.hup(), err: false }
        }
        Kind::EventFd(e) => {
            let b = e.borrow();
            Ready { r: b.count > 0, w: b.count < u64::MAX - 1, ..Default::default() }
        }
        Kind::Epoll(e) => {
            if depth > 3 {
                return Ready::default();
            }
            let ready = e.borrow().entries.iter().any(|en| !en.disabled && en.file.upgrade().is_some_and(|f| status(&f.borrow(), depth + 1).bits(en.events) != 0));
            Ready { r: ready, ..Default::default() }
        }
        _ => all,
    }
}

pub fn is_nonblock(f: &OpenFile) -> bool {
    f.flags & O_NONBLOCK != 0
}

/// Código interno (nunca chega ao programa): "espere e rode esta syscall de novo".
/// Quem espera de fato é o `dispatch`, depois que a syscall já soltou tudo o que
/// segurava (um `Rc` de socket preso numa pilha abandonada nunca seria liberado).
pub const ERESTART: i64 = 512;
/// Código interno: wait4/waitid esperando um filho.
pub const ERESTART_CHILD: i64 = 513;

/// Operação que bloquearia: EAGAIN se não bloqueante, senão espera e tenta de novo
/// (reiniciável depois de um handler com SA_RESTART).
pub fn wait_or_eagain(nonblock: bool) -> i64 {
    if nonblock {
        return EAGAIN;
    }
    let t = sched::me(current());
    t.restartable = true;
    t.wait_deadline = None;
    ERESTART
}

fn ticks() -> u64 {
    crate::interrupts::ticks()
}

/// Espera de poll/select/epoll: 0 se o prazo venceu, senão ERESTART (tenta de novo;
/// um sinal faz devolver -EINTR).
fn wait_again(p: &mut Process, fresh: Option<u64>) -> Result<u64, i64> {
    let deadline = sched::wait_deadline(p, fresh);
    if deadline.is_some_and(|d| ticks() >= d) {
        return Ok(0);
    }
    let t = sched::me(p);
    t.restartable = false;
    t.wait_deadline = deadline;
    Err(ERESTART)
}

fn ms_deadline(ms: i64) -> Option<u64> {
    if ms < 0 { None } else { Some(ticks() + (ms as u64) * crate::interrupts::TICK_HZ / 1000) }
}

fn ts_deadline(p: &mut Process, ts: u64) -> Result<Option<u64>, i64> {
    if ts == 0 {
        return Ok(None);
    }
    let b = ubuf(p, ts, 16)?;
    let s = u64::from_le_bytes(b[0..8].try_into().unwrap());
    let ns = u64::from_le_bytes(b[8..16].try_into().unwrap());
    Ok(Some(ticks() + s * crate::interrupts::TICK_HZ + ns.div_ceil(1_000_000_000 / crate::interrupts::TICK_HZ)))
}

fn ubuf(p: &mut Process, a: u64, len: u64) -> Result<&'static mut [u8], i64> {
    if len == 0 {
        return Ok(&mut []);
    }
    if !p.check_range(a, len) {
        return Err(EFAULT);
    }
    Ok(unsafe { core::slice::from_raw_parts_mut(a as *mut u8, len as usize) })
}

fn fd_file(p: &Process, fd: i64) -> Option<FileRef> {
    if fd < 0 {
        return None;
    }
    p.fds.get(fd as usize).and_then(|f| f.clone())
}

// ---- poll -----------------------------------------------------------------------------

fn do_poll(p: &mut Process, fds: u64, nfds: u64) -> Result<u64, i64> {
    if nfds > 4096 {
        return Err(EINVAL);
    }
    let b = ubuf(p, fds, nfds * 8)?;
    let mut n = 0;
    for i in 0..nfds as usize {
        let e = &mut b[i * 8..i * 8 + 8];
        let fd = i32::from_le_bytes(e[0..4].try_into().unwrap()) as i64;
        let want = u16::from_le_bytes(e[4..6].try_into().unwrap()) as u32;
        let rev = if fd < 0 {
            0
        } else {
            match fd_file(p, fd) {
                None => POLLNVAL,
                Some(f) => status(&f.borrow(), 0).bits(want),
            }
        };
        e[6..8].copy_from_slice(&(rev as u16).to_le_bytes());
        if rev != 0 {
            n += 1;
        }
    }
    Ok(n)
}

pub fn sys_poll(fds: u64, nfds: u64, timeout_ms: i64) -> Result<u64, i64> {
    let p = current();
    let n = do_poll(p, fds, nfds)?;
    if n > 0 || timeout_ms == 0 {
        return Ok(n);
    }
    wait_again(p, ms_deadline(timeout_ms))
}

pub fn sys_ppoll(fds: u64, nfds: u64, ts: u64) -> Result<u64, i64> {
    let p = current();
    let n = do_poll(p, fds, nfds)?;
    let fresh = ts_deadline(p, ts)?;
    if n > 0 || fresh.is_some_and(|d| d <= ticks()) {
        return Ok(n);
    }
    wait_again(p, fresh)
}

// ---- select ---------------------------------------------------------------------------

fn do_select(p: &mut Process, nfds: u64, r: u64, w: u64, e: u64) -> Result<u64, i64> {
    if nfds > 1024 {
        return Err(EINVAL);
    }
    let bytes = nfds.div_ceil(64) * 8;
    let mut sets: [Option<Vec<u8>>; 3] = [None, None, None];
    for (i, a) in [r, w, e].iter().enumerate() {
        if *a != 0 {
            sets[i] = Some(ubuf(p, *a, bytes)?.to_vec());
        }
    }
    let mut out: [Vec<u8>; 3] = [alloc::vec![0; bytes as usize], alloc::vec![0; bytes as usize], alloc::vec![0; bytes as usize]];
    let mut n = 0;
    for fd in 0..nfds as usize {
        let (byte, bit) = (fd / 8, 1u8 << (fd % 8));
        let asked: [bool; 3] = core::array::from_fn(|i| sets[i].as_ref().is_some_and(|s| s[byte] & bit != 0));
        if !asked.iter().any(|x| *x) {
            continue;
        }
        let Some(f) = fd_file(p, fd as i64) else { return Err(EBADF) };
        let st = status(&f.borrow(), 0);
        let got = [st.r || st.hup, st.w, st.err];
        for i in 0..3 {
            if asked[i] && got[i] {
                out[i][byte] |= bit;
                n += 1;
            }
        }
    }
    for (i, a) in [r, w, e].iter().enumerate() {
        if *a != 0 {
            ubuf(p, *a, bytes)?.copy_from_slice(&out[i]);
        }
    }
    Ok(n)
}

fn select_common(nfds: u64, r: u64, w: u64, e: u64, fresh: Option<u64>) -> Result<u64, i64> {
    let p = current();
    // Na primeira passada o programa nos deu os conjuntos; nas tentativas seguintes eles
    // já foram sobrescritos pelo resultado (vazio). Por isso guardamos uma cópia.
    let restarting = sched::me(p).restart_wait;
    if restarting {
        if let Some(saved) = sched::me(p).select_saved.clone() {
            let bytes = nfds.div_ceil(64) * 8;
            for (i, a) in [r, w, e].iter().enumerate() {
                if *a != 0 {
                    ubuf(p, *a, bytes)?.copy_from_slice(&saved[i]);
                }
            }
        }
    } else {
        let bytes = nfds.min(1024).div_ceil(64) * 8;
        let mut saved: [Vec<u8>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        for (i, a) in [r, w, e].iter().enumerate() {
            if *a != 0 {
                saved[i] = ubuf(p, *a, bytes)?.to_vec();
            }
        }
        sched::me(p).select_saved = Some(saved);
    }
    let n = do_select(p, nfds, r, w, e)?;
    if n > 0 || fresh.is_some_and(|d| d <= ticks()) {
        sched::me(p).select_saved = None;
        return Ok(n);
    }
    let r = wait_again(p, fresh);
    if r.is_ok() {
        sched::me(p).select_saved = None;
    }
    r
}

pub fn sys_select(nfds: u64, r: u64, w: u64, e: u64, tv: u64) -> Result<u64, i64> {
    let p = current();
    let fresh = if tv == 0 {
        None
    } else {
        let b = ubuf(p, tv, 16)?;
        let s = u64::from_le_bytes(b[0..8].try_into().unwrap());
        let us = u64::from_le_bytes(b[8..16].try_into().unwrap());
        Some(ticks() + s * crate::interrupts::TICK_HZ + us.div_ceil(1000))
    };
    select_common(nfds, r, w, e, fresh)
}

pub fn sys_pselect6(nfds: u64, r: u64, w: u64, e: u64, ts: u64) -> Result<u64, i64> {
    let p = current();
    let fresh = ts_deadline(p, ts)?;
    select_common(nfds, r, w, e, fresh)
}

// ---- epoll ----------------------------------------------------------------------------

pub struct EpEntry {
    pub fd: i64,
    pub file: Weak<RefCell<OpenFile>>,
    pub events: u32,
    pub data: u64,
    /// EPOLLONESHOT já disparou (até um EPOLL_CTL_MOD).
    pub disabled: bool,
    /// EPOLLET: bits que estavam prontos na última olhada (só avisa quando muda).
    pub last: u32,
}

#[derive(Default)]
pub struct Epoll {
    pub entries: Vec<EpEntry>,
}

pub fn sys_epoll_create(flags: u64) -> Result<u64, i64> {
    let p = current();
    let ep = Rc::new(RefCell::new(Epoll::default()));
    let f = OpenFile { kind: Kind::Epoll(ep), path: alloc::string::String::from("anon_inode:[eventpoll]"), offset: 0, flags: (flags as u32) & !O_NONBLOCK };
    super::syscalls::install_fd(p, f)
}

pub fn sys_epoll_ctl(epfd: u64, op: u64, fd: u64, ev: u64) -> Result<u64, i64> {
    let p = current();
    let ep = fd_file(p, epfd as i64).ok_or(EBADF)?;
    let target = fd_file(p, fd as i64).ok_or(EBADF)?;
    if Rc::ptr_eq(&ep, &target) {
        return Err(EINVAL);
    }
    let ep = match &ep.borrow().kind {
        Kind::Epoll(e) => e.clone(),
        _ => return Err(EINVAL),
    };
    if matches!(target.borrow().kind, Kind::Data { .. } | Kind::Static(_) | Kind::Dir { .. }) {
        return Err(EPERM); // arquivo comum: sempre pronto, o Linux recusa
    }
    let (events, data) = if op == 2 {
        (0, 0)
    } else {
        let b = ubuf(p, ev, 12)?;
        (u32::from_le_bytes(b[0..4].try_into().unwrap()), u64::from_le_bytes(b[4..12].try_into().unwrap()))
    };
    let mut e = ep.borrow_mut();
    e.entries.retain(|en| en.file.strong_count() > 0);
    let pos = e.entries.iter().position(|en| en.fd == fd as i64 && en.file.upgrade().is_some_and(|f| Rc::ptr_eq(&f, &target)));
    match (op, pos) {
        (1, Some(_)) => Err(EEXIST),
        (1, None) => {
            e.entries.push(EpEntry { fd: fd as i64, file: Rc::downgrade(&target), events: events | POLLERR | POLLHUP, data, disabled: false, last: 0 });
            Ok(0)
        }
        (2, Some(i)) => {
            e.entries.remove(i);
            Ok(0)
        }
        (3, Some(i)) => {
            let en = &mut e.entries[i];
            en.events = events | POLLERR | POLLHUP;
            en.data = data;
            en.disabled = false;
            en.last = 0;
            Ok(0)
        }
        (2 | 3, None) => Err(ENOENT),
        _ => Err(EINVAL),
    }
}

fn collect(ep: &Rc<RefCell<Epoll>>, max: usize) -> Vec<(u32, u64)> {
    let mut out = Vec::new();
    let mut e = ep.borrow_mut();
    e.entries.retain(|en| en.file.strong_count() > 0);
    for en in e.entries.iter_mut() {
        if out.len() >= max {
            break;
        }
        if en.disabled {
            continue;
        }
        let Some(f) = en.file.upgrade() else { continue };
        let want = en.events & !(EPOLLET | EPOLLONESHOT);
        let now = status(&f.borrow(), 1).bits(want);
        let report = if en.events & EPOLLET != 0 { now & !en.last } else { now };
        en.last = now;
        if report != 0 {
            out.push((report, en.data));
            if en.events & EPOLLONESHOT != 0 {
                en.disabled = true;
            }
        }
    }
    out
}

fn epoll_common(epfd: u64, events: u64, max: u64, fresh: Option<u64>, timeout_zero: bool) -> Result<u64, i64> {
    let p = current();
    if max == 0 || max > 65536 {
        return Err(EINVAL);
    }
    let f = fd_file(p, epfd as i64).ok_or(EBADF)?;
    let ep = match &f.borrow().kind {
        Kind::Epoll(e) => e.clone(),
        _ => return Err(EINVAL),
    };
    let out = ubuf(p, events, max * 12)?;
    let got = collect(&ep, max as usize);
    if !got.is_empty() {
        for (i, (ev, data)) in got.iter().enumerate() {
            out[i * 12..i * 12 + 4].copy_from_slice(&ev.to_le_bytes());
            out[i * 12 + 4..i * 12 + 12].copy_from_slice(&data.to_le_bytes());
        }
        return Ok(got.len() as u64);
    }
    if timeout_zero {
        return Ok(0);
    }
    drop(f);
    drop(ep);
    wait_again(p, fresh)
}

pub fn sys_epoll_wait(epfd: u64, events: u64, max: u64, timeout_ms: i64) -> Result<u64, i64> {
    epoll_common(epfd, events, max, ms_deadline(timeout_ms), timeout_ms == 0)
}

pub fn sys_epoll_pwait2(epfd: u64, events: u64, max: u64, ts: u64) -> Result<u64, i64> {
    let p = current();
    let fresh = ts_deadline(p, ts)?;
    let zero = fresh.is_some_and(|d| d <= ticks());
    epoll_common(epfd, events, max, fresh, zero)
}

// ---- eventfd --------------------------------------------------------------------------

pub struct EventFd {
    pub count: u64,
    pub semaphore: bool,
}

pub fn sys_eventfd(init: u64, flags: u64) -> Result<u64, i64> {
    let p = current();
    let e = Rc::new(RefCell::new(EventFd { count: init & 0xffff_ffff, semaphore: flags & 1 != 0 }));
    let f = OpenFile { kind: Kind::EventFd(e), path: alloc::string::String::from("anon_inode:[eventfd]"), offset: 0, flags: 2 | (flags as u32 & O_NONBLOCK) };
    super::syscalls::install_fd(p, f)
}

/// read de um eventfd: devolve o contador (ou 1, em modo semáforo). EAGAIN se zero.
pub fn eventfd_read(e: &Rc<RefCell<EventFd>>, buf: &mut [u8]) -> Result<u64, i64> {
    if buf.len() < 8 {
        return Err(EINVAL);
    }
    let mut b = e.borrow_mut();
    if b.count == 0 {
        return Err(EAGAIN);
    }
    let v = if b.semaphore { 1 } else { b.count };
    b.count -= v;
    buf[..8].copy_from_slice(&v.to_le_bytes());
    Ok(8)
}

pub fn eventfd_write(e: &Rc<RefCell<EventFd>>, data: &[u8]) -> Result<u64, i64> {
    if data.len() < 8 {
        return Err(EINVAL);
    }
    let v = u64::from_le_bytes(data[..8].try_into().unwrap());
    if v == u64::MAX {
        return Err(EINVAL);
    }
    let mut b = e.borrow_mut();
    if b.count.checked_add(v).is_none_or(|t| t > u64::MAX - 1) {
        return Err(EAGAIN);
    }
    b.count += v;
    Ok(8)
}

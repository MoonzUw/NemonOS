//! Sinais do Linux: handlers (`rt_sigaction`), máscaras por thread, entrega com o mesmo
//! quadro de pilha do kernel Linux (`rt_sigframe`: siginfo + ucontext + estado SSE/AVX),
//! `rt_sigreturn`, `sigaltstack`, `alarm`/`setitimer`, `SIGCHLD` e sinais de falha
//! (`SIGSEGV`, `SIGILL`, `SIGFPE`, `SIGTRAP`) que o programa pode tratar.
//!
//! Quando um sinal é entregue:
//! - ao sair de uma syscall, ao voltar de uma interrupção do timer ou ao trocar de thread,
//!   o kernel olha os sinais pendentes que a thread não bloqueou;
//! - com handler: monta o quadro na pilha do programa e pula para o handler; o handler
//!   volta pelo `sa_restorer` da libc, que chama `rt_sigreturn`;
//! - sem handler: a ação padrão (terminar ou ignorar).
//!
//! Uma thread parada (sleep, futex, pause, poll...) é acordada pelo sinal e a syscall
//! devolve -EINTR, como no Linux.

use super::sched::{self, State, TrapFrame};
use super::{Exit, Process, SyscallFrame, current};
use core::sync::atomic::{AtomicU64, Ordering};

pub const SIGINT: i32 = 2;
pub const SIGILL: i32 = 4;
pub const SIGTRAP: i32 = 5;
pub const SIGFPE: i32 = 8;
pub const SIGKILL: i32 = 9;
pub const SIGSEGV: i32 = 11;
pub const SIGPIPE: i32 = 13;
pub const SIGALRM: i32 = 14;
pub const SIGCHLD: i32 = 17;
pub const SIGSTOP: i32 = 19;
pub const NSIG: usize = 64;

pub const SIG_DFL: u64 = 0;
pub const SIG_IGN: u64 = 1;

const SA_SIGINFO: u64 = 4;
const SA_ONSTACK: u64 = 0x0800_0000;
const SA_RESTART: u64 = 0x1000_0000;
const SA_NODEFER: u64 = 0x4000_0000;
const SA_RESETHAND: u64 = 0x8000_0000;

const SS_ONSTACK: i32 = 1;
const SS_DISABLE: i32 = 2;
const MINSIGSTKSZ: u64 = 2048;

pub const SI_USER: i32 = 0;
pub const SI_KERNEL: i32 = 0x80;
pub const SI_TKILL: i32 = -6;
pub const CLD_EXITED: i32 = 1;
pub const CLD_KILLED: i32 = 2;

const EINTR: i64 = 4;

#[derive(Clone, Copy, Default, Debug)]
pub struct SigAction {
    pub handler: u64,
    pub flags: u64,
    pub restorer: u64,
    pub mask: u64,
}

/// O que vai no `siginfo_t` de um sinal.
#[derive(Clone, Copy, Default, Debug)]
pub struct SigInfo {
    pub signo: i32,
    pub code: i32,
    pub pid: i32,
    pub status: i32,
    pub addr: u64,
    /// Número da exceção (vai no `trapno` do sigcontext).
    pub trapno: u64,
}

impl SigInfo {
    pub fn new(signo: i32, code: i32) -> Self {
        SigInfo { signo, code, ..Default::default() }
    }
}

pub fn bit(sig: i32) -> u64 {
    1u64 << (sig - 1)
}

/// SIGKILL e SIGSTOP não podem ser bloqueados.
const UNBLOCKABLE: u64 = (1 << (SIGKILL - 1)) | (1 << (SIGSTOP - 1));

/// Pilha alternativa para handlers (sigaltstack).
#[derive(Clone, Copy, Debug)]
pub struct AltStack {
    pub sp: u64,
    pub size: u64,
    pub flags: i32,
}

impl Default for AltStack {
    fn default() -> Self {
        AltStack { sp: 0, size: 0, flags: SS_DISABLE }
    }
}

/// Ação padrão quando não há handler: ignorar ou terminar.
fn default_ignores(sig: i32) -> bool {
    // SIGCHLD, SIGCONT, SIGURG, SIGWINCH; e os de parar (sem controle de jobs ainda).
    matches!(sig, 17 | 18 | 19 | 20 | 21 | 22 | 23 | 28)
}

/// O sinal seria descartado na hora (ignorado)?
fn is_ignored(p: &Process, sig: i32) -> bool {
    if sig == SIGKILL {
        return false;
    }
    let a = p.sigactions[sig as usize];
    a.handler == SIG_IGN || (a.handler == SIG_DFL && default_ignores(sig))
}

// ---- Gerar sinais ----------------------------------------------------------------

/// Sinal para o processo inteiro (kill): qualquer thread que não o bloqueie atende.
pub fn send_process(p: &mut Process, info: SigInfo) {
    if is_ignored(p, info.signo) {
        return;
    }
    // Sinais comuns (< 32) não se acumulam; os de tempo real sim.
    if info.signo < 32 && p.sig_pending.iter().any(|s| s.signo == info.signo) {
        return;
    }
    p.sig_pending.push(info);
    let b = bit(info.signo);
    // acorda uma thread parada que possa atender
    let restart = p.sigactions[info.signo as usize].flags & SA_RESTART != 0;
    if let Some(t) = p.threads.iter_mut().find(|t| t.sigmask & b == 0 && is_waiting(t.state)) {
        interrupt_wait(t, restart);
    }
}

/// Sinal para uma thread (tkill/tgkill, falhas).
pub fn send_thread(p: &mut Process, idx: usize, info: SigInfo) {
    if is_ignored(p, info.signo) {
        return;
    }
    let restart = p.sigactions[info.signo as usize].flags & SA_RESTART != 0;
    let t = &mut p.threads[idx];
    if info.signo < 32 && t.sig_pending.iter().any(|s| s.signo == info.signo) {
        return;
    }
    t.sig_pending.push(info);
    if (t.sigmask & !UNBLOCKABLE) & bit(info.signo) == 0 && is_waiting(t.state) {
        interrupt_wait(t, restart);
    }
}

fn is_waiting(s: State) -> bool {
    matches!(s, State::Sleep(_) | State::Futex { .. } | State::Pause | State::WaitChild)
}

/// Tira a thread da espera por causa de um sinal: a syscall vai devolver -EINTR (ou,
/// se for uma espera "reinício" de read/accept com SA_RESTART, roda de novo depois).
fn interrupt_wait(t: &mut sched::Thread, _restart: bool) {
    if !t.restart_wait {
        t.ctx.rax = (-EINTR) as u64;
    }
    t.state = State::Ready;
}

// ---- Entregar sinais -----------------------------------------------------------------

/// Próximo sinal que a thread atual pode receber agora (sai da fila).
fn take_deliverable(p: &mut Process) -> Option<SigInfo> {
    let mask = sched::me(p).sigmask & !UNBLOCKABLE;
    let t = sched::me(p);
    if let Some(i) = t.sig_pending.iter().position(|s| bit(s.signo) & mask == 0) {
        return Some(t.sig_pending.remove(i));
    }
    let i = p.sig_pending.iter().position(|s| bit(s.signo) & mask == 0)?;
    Some(p.sig_pending.remove(i))
}

/// Há sinal para a thread atual?
pub fn has_deliverable(p: &mut Process) -> bool {
    let mask = sched::me(p).sigmask & !UNBLOCKABLE;
    sched::me(p).sig_pending.iter().any(|s| bit(s.signo) & mask == 0) || p.sig_pending.iter().any(|s| bit(s.signo) & mask == 0)
}

/// Termina o processo por causa de um sinal.
fn terminate(sig: i32) -> ! {
    super::exit_process(Exit::Signal(sig))
}

/// Entrega o próximo sinal pendente (se houver) mexendo em `ctx`: ou o processo morre
/// (ação padrão), ou `ctx` passa a apontar para o handler.
pub fn prepare(ctx: &mut TrapFrame) {
    let p = current();
    loop {
        let Some(info) = take_deliverable(p) else { break };
        let act = p.sigactions[info.signo as usize];
        if info.signo == SIGKILL {
            terminate(SIGKILL);
        }
        if act.handler == SIG_IGN {
            continue;
        }
        if act.handler == SIG_DFL {
            if default_ignores(info.signo) {
                continue;
            }
            terminate(info.signo);
        }
        setup_frame(p, ctx, info, act);
        return;
    }
    // sigsuspend que acordou sem handler nenhum: volta a máscara antiga
    let t = sched::me(p);
    if let Some(m) = t.saved_mask.take() {
        t.sigmask = m;
    }
}

/// Sinal de falha (SIGSEGV etc.) vindo de uma exceção: se o programa tem handler e não
/// bloqueou o sinal, o handler roda; senão o processo morre (como o Linux força).
pub fn force(info: SigInfo, mut ctx: TrapFrame) -> bool {
    let p = current();
    let act = p.sigactions[info.signo as usize];
    let blocked = sched::me(p).sigmask & bit(info.signo) != 0;
    if blocked || act.handler == SIG_DFL || act.handler == SIG_IGN {
        return false;
    }
    sched::me(p).restart_wait = false;
    setup_frame(p, &mut ctx, info, act);
    sched::resume(ctx)
}

// Layout do rt_sigframe (x86_64):
//   0    pretcode (endereço de volta = sa_restorer)
//   8    ucontext: uc_flags 0, uc_link 8, uc_stack 16 (24 bytes), uc_mcontext 40 (256), uc_sigmask 296
//   312  siginfo (128 bytes)
const UC: u64 = 8;
const UC_STACK: u64 = UC + 16;
const MCTX: u64 = UC + 40;
const UC_SIGMASK: u64 = UC + 296;
const INFO: u64 = 312;
const FRAME_SIZE: u64 = 440;

fn write_u64(a: u64, v: u64) {
    unsafe { core::ptr::write_unaligned(a as *mut u64, v) }
}
fn write_i32(a: u64, v: i32) {
    unsafe { core::ptr::write_unaligned(a as *mut i32, v) }
}
fn read_u64(a: u64) -> u64 {
    unsafe { core::ptr::read_unaligned(a as *const u64) }
}

/// Ordem dos registradores no `struct sigcontext` do x86_64.
fn mctx_regs(c: &TrapFrame) -> [u64; 18] {
    [c.r8, c.r9, c.r10, c.r11, c.r12, c.r13, c.r14, c.r15, c.rdi, c.rsi, c.rbp, c.rbx, c.rdx, c.rax, c.rcx, c.rsp, c.rip, c.rflags]
}

fn setup_frame(p: &mut Process, ctx: &mut TrapFrame, info: SigInfo, act: SigAction) {
    let sig = info.signo;
    // Espera de "reinício" (read/accept/poll) interrompida: com SA_RESTART a syscall roda
    // de novo depois do handler; sem, ela devolve -EINTR.
    {
        let t = sched::me(p);
        if t.restart_wait {
            t.restart_wait = false;
            if !(act.flags & SA_RESTART != 0 && t.restartable) {
                ctx.rip += 2;
                ctx.rax = (-EINTR) as u64;
            }
        }
        // O estado SSE/AVX atual vai junto no quadro.
        t.save_cpu();
    }

    let alt = sched::me(p).altstack;
    let on_alt = alt.flags != SS_DISABLE && alt.size > 0 && ctx.rsp > alt.sp && ctx.rsp <= alt.sp + alt.size;
    let mut sp = if act.flags & SA_ONSTACK != 0 && alt.flags != SS_DISABLE && alt.size > 0 && !on_alt {
        alt.sp + alt.size
    } else {
        ctx.rsp.wrapping_sub(128) // zona vermelha da ABI
    };
    let fpsize = sched::fpu_size();
    sp = sp.wrapping_sub(fpsize) & !63;
    let fp = sp;
    sp = (sp.wrapping_sub(FRAME_SIZE) & !15).wrapping_sub(8);
    let total = fp + fpsize - sp;
    if !p.check_range(sp, total) {
        // pilha do programa estourada: não dá para entregar
        super::write_output(b"[sinal: pilha do programa sem espaco]\n");
        terminate(SIGSEGV);
    }

    let t = sched::me(p);
    unsafe { core::ptr::write_bytes(sp as *mut u8, 0, FRAME_SIZE as usize) };
    write_u64(sp, act.restorer);
    // uc_stack
    write_u64(sp + UC_STACK, alt.sp);
    write_i32(sp + UC_STACK + 8, if on_alt { SS_ONSTACK } else { alt.flags });
    write_u64(sp + UC_STACK + 16, alt.size);
    // uc_mcontext
    for (i, v) in mctx_regs(ctx).iter().enumerate() {
        write_u64(sp + MCTX + i as u64 * 8, *v);
    }
    let segs = (crate::gdt::USER_CODE as u64) | ((crate::gdt::USER_DATA as u64) << 48);
    write_u64(sp + MCTX + 18 * 8, segs);
    write_u64(sp + MCTX + 19 * 8, 0); // err
    write_u64(sp + MCTX + 20 * 8, info.trapno);
    write_u64(sp + MCTX + 21 * 8, t.sigmask); // oldmask
    write_u64(sp + MCTX + 22 * 8, info.addr); // cr2
    write_u64(sp + MCTX + 23 * 8, fp); // fpstate
    // máscara a restaurar no sigreturn (no sigsuspend é a máscara de antes dele)
    let restore_mask = t.saved_mask.take().unwrap_or(t.sigmask);
    write_u64(sp + UC_SIGMASK, restore_mask);
    // siginfo
    let si = sp + INFO;
    write_i32(si, sig);
    write_i32(si + 8, info.code);
    if info.addr != 0 && matches!(sig, 4 | 5 | 7 | 8 | 11) {
        write_u64(si + 16, info.addr);
    } else {
        write_i32(si + 16, info.pid);
        write_i32(si + 20, 0);
        write_i32(si + 24, info.status);
    }
    // estado SSE/AVX
    unsafe { core::ptr::copy_nonoverlapping(t.fpu.0.as_ptr(), fp as *mut u8, fpsize as usize) };

    // máscara durante o handler
    let mut m = t.sigmask | act.mask;
    if act.flags & SA_NODEFER == 0 {
        m |= bit(sig);
    }
    t.sigmask = m & !UNBLOCKABLE;
    if act.flags & SA_RESETHAND != 0 && sig != SIGILL && sig != SIGTRAP {
        p.sigactions[sig as usize] = SigAction::default();
    }

    ctx.rip = act.handler;
    ctx.rsp = sp;
    ctx.rdi = sig as u64;
    // O Linux passa siginfo e ucontext mesmo sem SA_SIGINFO.
    let _ = SA_SIGINFO;
    ctx.rsi = si;
    ctx.rdx = sp + UC;
    ctx.rax = 0;
    ctx.rflags &= !(0x400 | 0x100); // DF e TF desligados no handler
    DELIVERED.fetch_add(1, Ordering::Relaxed);
}

pub static DELIVERED: AtomicU64 = AtomicU64::new(0);

/// rt_sigreturn: volta do handler para onde o programa estava.
pub fn sigreturn(f: &SyscallFrame) -> ! {
    let p = current();
    let frame = super::user_rsp().wrapping_sub(8);
    if !p.check_range(frame, FRAME_SIZE) {
        terminate(SIGSEGV);
    }
    let r = |i: u64| read_u64(frame + MCTX + i * 8);
    let mut ctx = TrapFrame {
        r8: r(0),
        r9: r(1),
        r10: r(2),
        r11: r(3),
        r12: r(4),
        r13: r(5),
        r14: r(6),
        r15: r(7),
        rdi: r(8),
        rsi: r(9),
        rbp: r(10),
        rbx: r(11),
        rdx: r(12),
        rax: r(13),
        rcx: r(14),
        rsp: r(15),
        rip: r(16),
        rflags: r(17),
        cs: 0,
        ss: 0,
    };
    let _ = f;
    let mask = read_u64(frame + UC_SIGMASK);
    let fp = r(23);
    let fpsize = sched::fpu_size();
    let t = sched::me(p);
    t.sigmask = mask & !UNBLOCKABLE;
    t.restart_wait = false;
    if fp != 0 && fp % 64 == 0 && p.check_range(fp, fpsize) {
        let t = sched::me(p);
        unsafe { core::ptr::copy_nonoverlapping(fp as *const u8, t.fpu.0.as_mut_ptr(), fpsize as usize) };
        sched::sanitize_fpu(&mut t.fpu);
        t.fpu_valid = true;
        t.load_cpu();
    }
    // Pode haver outro sinal esperando (o que estava bloqueado durante o handler).
    prepare(&mut ctx);
    sched::resume(ctx)
}

/// Ao sair de uma syscall: se há sinal para esta thread, entrega antes de voltar.
pub fn on_syscall_exit(f: &SyscallFrame) {
    let p = current();
    if !has_deliverable(p) {
        return;
    }
    let mut ctx = TrapFrame::from_syscall(f, super::user_rsp());
    prepare(&mut ctx);
    sched::resume(ctx)
}

// ---- Syscalls ----------------------------------------------------------------------------

type R = Result<u64, i64>;
use super::syscalls::errno::*;

fn valid_sig(sig: u64) -> Result<i32, i64> {
    if sig == 0 || sig > NSIG as u64 { Err(EINVAL) } else { Ok(sig as i32) }
}

fn ubuf(p: &mut Process, a: u64, len: u64) -> Result<&'static mut [u8], i64> {
    if !p.check_range(a, len) {
        return Err(EFAULT);
    }
    Ok(unsafe { core::slice::from_raw_parts_mut(a as *mut u8, len as usize) })
}

fn get(p: &mut Process, a: u64) -> Result<u64, i64> {
    Ok(u64::from_le_bytes(ubuf(p, a, 8)?.try_into().unwrap()))
}

fn put(p: &mut Process, a: u64, v: u64) -> Result<(), i64> {
    ubuf(p, a, 8)?.copy_from_slice(&v.to_le_bytes());
    Ok(())
}

pub fn sys_rt_sigaction(sig: u64, act: u64, old: u64, size: u64) -> R {
    let sig = valid_sig(sig)?;
    if size != 8 {
        return Err(EINVAL);
    }
    let p = current();
    let cur = p.sigactions[sig as usize];
    if old != 0 {
        put(p, old, cur.handler)?;
        put(p, old + 8, cur.flags)?;
        put(p, old + 16, cur.restorer)?;
        put(p, old + 24, cur.mask)?;
    }
    if act != 0 {
        if sig == SIGKILL || sig == SIGSTOP {
            return Err(EINVAL);
        }
        let a = SigAction { handler: get(p, act)?, flags: get(p, act + 8)?, restorer: get(p, act + 16)?, mask: get(p, act + 24)? & !UNBLOCKABLE };
        p.sigactions[sig as usize] = a;
        // Passou a ser ignorado: o que estava pendente some.
        if is_ignored(p, sig) {
            p.sig_pending.retain(|s| s.signo != sig);
            for t in p.threads.iter_mut() {
                t.sig_pending.retain(|s| s.signo != sig);
            }
        }
    }
    Ok(0)
}

pub fn sys_rt_sigprocmask(how: u64, set: u64, old: u64, size: u64) -> R {
    if size != 8 {
        return Err(EINVAL);
    }
    let p = current();
    let cur = sched::me(p).sigmask;
    if old != 0 {
        put(p, old, cur)?;
    }
    if set != 0 {
        let s = get(p, set)?;
        let new = match how {
            0 => cur | s,  // SIG_BLOCK
            1 => cur & !s, // SIG_UNBLOCK
            2 => s,        // SIG_SETMASK
            _ => return Err(EINVAL),
        };
        sched::me(p).sigmask = new & !UNBLOCKABLE;
    }
    Ok(0)
}

pub fn sys_rt_sigpending(set: u64, size: u64) -> R {
    if size != 8 {
        return Err(EINVAL);
    }
    let p = current();
    let mut m = 0;
    let cur = p.cur;
    for s in p.threads[cur].sig_pending.iter().chain(p.sig_pending.iter()) {
        m |= bit(s.signo);
    }
    let m = m & sched::me(p).sigmask;
    put(p, set, m)?;
    Ok(0)
}

/// rt_sigsuspend: troca a máscara e espera um sinal.
pub fn sys_rt_sigsuspend(f: &SyscallFrame, mask: u64, size: u64) -> R {
    if size != 8 {
        return Err(EINVAL);
    }
    let p = current();
    let new = get(p, mask)?;
    let t = sched::me(p);
    t.saved_mask = Some(t.sigmask);
    t.sigmask = new & !UNBLOCKABLE;
    if has_deliverable(p) {
        // já tem sinal: entrega na saída da syscall
        return Err(EINTR);
    }
    sched::block(f, State::Pause, (-EINTR) as u64)
}

pub fn sys_pause(f: &SyscallFrame) -> R {
    if has_deliverable(current()) {
        return Err(EINTR);
    }
    sched::block(f, State::Pause, (-EINTR) as u64)
}

pub fn sys_sigaltstack(ss: u64, old: u64) -> R {
    let p = current();
    let cur = sched::me(p).altstack;
    if old != 0 {
        let b = ubuf(p, old, 24)?;
        b[0..8].copy_from_slice(&cur.sp.to_le_bytes());
        b[8..12].copy_from_slice(&cur.flags.to_le_bytes());
        b[12..16].fill(0);
        b[16..24].copy_from_slice(&cur.size.to_le_bytes());
    }
    if ss != 0 {
        let b = ubuf(p, ss, 24)?;
        let sp = u64::from_le_bytes(b[0..8].try_into().unwrap());
        let flags = i32::from_le_bytes(b[8..12].try_into().unwrap());
        let size = u64::from_le_bytes(b[16..24].try_into().unwrap());
        let t = sched::me(p);
        if flags & SS_DISABLE != 0 {
            t.altstack = AltStack::default();
        } else {
            if size < MINSIGSTKSZ {
                return Err(ENOMEM);
            }
            t.altstack = AltStack { sp, size, flags: 0 };
        }
    }
    Ok(0)
}

/// kill(pid, sig): o próprio processo, ou um pai que está esperando o filho (fork).
pub fn sys_kill(pid: u64, sig: u64) -> R {
    let pid = pid as i64;
    if sig > NSIG as u64 {
        return Err(EINVAL);
    }
    let p = current();
    let me_pid = p.pid as i64;
    let mut info = SigInfo::new(sig as i32, SI_USER);
    info.pid = me_pid as i32;
    if pid == me_pid {
        if sig != 0 {
            send_process(p, info);
        }
        return Ok(0);
    }
    if pid < -1 || pid == 0 || pid == -1 {
        // grupo / todos: todos os processos desta execução
        if sig != 0 {
            for q in super::procs().iter_mut().filter(|q| q.zombie.is_none()) {
                send_process(q, info);
            }
        }
        return Ok(0);
    }
    if let Some(q) = super::find_proc(pid as u64) {
        if sig != 0 {
            send_process(q, info);
        }
        return Ok(0);
    }
    if super::is_zombie(pid as u64) {
        return Ok(0);
    }
    Err(ESRCH)
}

/// tkill/tgkill: sinal para uma thread deste processo.
pub fn sys_tkill(tid: u64, sig: u64) -> R {
    if sig > NSIG as u64 {
        return Err(EINVAL);
    }
    let p = current();
    let Some(idx) = p.threads.iter().position(|t| t.tid == tid && t.state != State::Dead) else {
        return Err(ESRCH);
    };
    if sig != 0 {
        let mut info = SigInfo::new(sig as i32, SI_TKILL);
        info.pid = p.pid as i32;
        send_thread(p, idx, info);
    }
    Ok(0)
}

// ---- alarm / setitimer (ITIMER_REAL) -------------------------------------------------

fn ticks() -> u64 {
    crate::interrupts::ticks()
}

/// Dispara o SIGALRM do processo se o prazo venceu.
pub fn check_itimer(p: &mut Process) {
    let Some((deadline, interval)) = p.itimer else { return };
    let now = ticks();
    if now < deadline {
        return;
    }
    p.itimer = if interval > 0 { Some((now + interval, interval)) } else { None };
    send_process(p, SigInfo::new(SIGALRM, SI_KERNEL));
}

pub fn sys_alarm(secs: u64) -> R {
    let p = current();
    let hz = crate::interrupts::TICK_HZ;
    let left = p.itimer.map_or(0, |(d, _)| d.saturating_sub(ticks()).div_ceil(hz));
    p.itimer = if secs == 0 { None } else { Some((ticks() + secs * hz, 0)) };
    Ok(left)
}

fn tv_ticks(s: u64, us: u64) -> u64 {
    let hz = crate::interrupts::TICK_HZ;
    s.saturating_mul(hz).saturating_add(us.div_ceil(1_000_000 / hz))
}

fn write_itimerval(p: &mut Process, a: u64) -> Result<(), i64> {
    let hz = crate::interrupts::TICK_HZ;
    let (left, iv) = p.itimer.map_or((0, 0), |(d, i)| (d.saturating_sub(ticks()), i));
    let to_tv = |t: u64| (t / hz, (t % hz) * (1_000_000 / hz));
    let (is, ius) = to_tv(iv);
    let (vs, vus) = to_tv(left);
    put(p, a, is)?;
    put(p, a + 8, ius)?;
    put(p, a + 16, vs)?;
    put(p, a + 24, vus)?;
    Ok(())
}

pub fn sys_getitimer(which: u64, cur: u64) -> R {
    if which != 0 {
        return Err(EINVAL);
    }
    write_itimerval(current(), cur)?;
    Ok(0)
}

pub fn sys_setitimer(which: u64, new: u64, old: u64) -> R {
    if which != 0 {
        // ITIMER_VIRTUAL / ITIMER_PROF ainda não
        return Err(EINVAL);
    }
    let p = current();
    if old != 0 {
        write_itimerval(p, old)?;
    }
    if new != 0 {
        let iv = tv_ticks(get(p, new)?, get(p, new + 8)?);
        let val = tv_ticks(get(p, new + 16)?, get(p, new + 24)?);
        p.itimer = if val == 0 { None } else { Some((ticks() + val, iv)) };
    }
    Ok(0)
}

/// rt_sigtimedwait: tira um sinal do conjunto da fila (espera até o prazo).
pub fn sys_rt_sigtimedwait(f: &SyscallFrame, set: u64, info: u64, timeout: u64, size: u64) -> R {
    if size != 8 {
        return Err(EINVAL);
    }
    let p = current();
    let want = get(p, set)? & !UNBLOCKABLE;
    let t = sched::me(p);
    let found = if let Some(i) = t.sig_pending.iter().position(|s| bit(s.signo) & want != 0) {
        Some(t.sig_pending.remove(i))
    } else if let Some(i) = p.sig_pending.iter().position(|s| bit(s.signo) & want != 0) {
        Some(p.sig_pending.remove(i))
    } else {
        None
    };
    if let Some(s) = found {
        if info != 0 {
            let b = ubuf(p, info, 128)?;
            b.fill(0);
            b[0..4].copy_from_slice(&s.signo.to_le_bytes());
            b[8..12].copy_from_slice(&s.code.to_le_bytes());
            b[16..20].copy_from_slice(&s.pid.to_le_bytes());
        }
        sched::me(p).restart_wait = false;
        return Ok(s.signo as u64);
    }
    let fresh = if timeout == 0 {
        None
    } else {
        let s = get(p, timeout)?;
        let ns = get(p, timeout + 8)?;
        if s == 0 && ns == 0 {
            return Err(EAGAIN);
        }
        Some(ticks() + tv_ticks(s, ns / 1000))
    };
    let deadline = sched::wait_deadline(p, fresh);
    if deadline.is_some_and(|d| ticks() >= d) {
        sched::me(p).restart_wait = false;
        return Err(EAGAIN);
    }
    // Os sinais do conjunto (bloqueados) não acordam a thread pelo caminho normal: olha
    // de novo a cada tick.
    sched::block_restart(f, State::Sleep(ticks() + 1), false, deadline)
}

/// SIGCHLD para o pai quando o filho do fork termina.
pub fn child_exited(parent: &mut Process, child_pid: u64, e: Exit) {
    let mut info = SigInfo::new(SIGCHLD, CLD_EXITED);
    info.pid = child_pid as i32;
    match e {
        Exit::Code(c) => info.status = c,
        Exit::Signal(s) => {
            info.code = CLD_KILLED;
            info.status = s;
        }
    }
    send_process(parent, info);
}

/// Novo processo (fork): herda handlers e máscara, sem sinais pendentes.
pub fn fork_actions(p: &Process) -> [SigAction; NSIG + 1] {
    p.sigactions
}

/// execve: handlers voltam ao padrão (os ignorados continuam ignorados).
pub fn exec_reset(p: &mut Process) {
    for a in p.sigactions.iter_mut() {
        if a.handler != SIG_IGN {
            *a = SigAction::default();
        }
    }
    sched::me(p).altstack = AltStack::default();
}



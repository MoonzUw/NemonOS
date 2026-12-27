//! Threads e escalonador.
//!
//! Todas as threads de um processo dividem o mesmo espaço de endereçamento; cada uma tem
//! os próprios registradores, a própria base de TLS (FS) e o próprio estado de SSE/AVX.
//!
//! - **Preempção**: o timer (1000 Hz) interrompe a thread em ring 3 e, a cada fatia de
//!   `SLICE` ms, troca para a próxima pronta (round robin). A troca é feita trocando o
//!   conteúdo do `TrapFrame` que o stub do timer empilhou: o `iretq` volta já na outra.
//! - **Bloqueio**: `futex`, `nanosleep`, `sched_yield` (e um `read` de pipe vazio)
//!   guardam o estado da thread a partir do frame da syscall e pulam para outra thread.
//! - **Ninguém pronto**: o kernel espera com `hlt` até um sleep/timeout vencer. Se todas
//!   as threads esperam umas pelas outras sem prazo, é um deadlock: o processo é morto.

use super::signal::{self, AltStack, SigInfo};
use super::{Process, SyscallFrame, current};
use alloc::vec::Vec;
use alloc::boxed::Box;
use core::arch::{asm, naked_asm};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use x86_64::registers::model_specific::Msr;

/// Fatia de tempo de cada thread, em ticks (ms).
const SLICE: u64 = 10;
pub const MAX_THREADS: usize = 128;
const ETIMEDOUT: i64 = 110;
const SIGKILL: i32 = 9;

/// Registradores de uma thread em ring 3, na ordem em que o stub do timer empilha.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct TrapFrame {
    pub r15: u64,
    pub r14: u64,
    pub r13: u64,
    pub r12: u64,
    pub r11: u64,
    pub r10: u64,
    pub r9: u64,
    pub r8: u64,
    pub rbp: u64,
    pub rdi: u64,
    pub rsi: u64,
    pub rdx: u64,
    pub rcx: u64,
    pub rbx: u64,
    pub rax: u64,
    // empilhados pela CPU
    pub rip: u64,
    pub cs: u64,
    pub rflags: u64,
    pub rsp: u64,
    pub ss: u64,
}

impl TrapFrame {
    /// Estado de uma thread parada dentro de uma syscall (volta logo depois do `syscall`).
    pub fn from_syscall(f: &SyscallFrame, rsp: u64) -> Self {
        TrapFrame {
            r15: f.r15,
            r14: f.r14,
            r13: f.r13,
            r12: f.r12,
            r11: f.r11,
            r10: f.r10,
            r9: f.r9,
            r8: f.r8,
            rbp: f.rbp,
            rdi: f.rdi,
            rsi: f.rsi,
            rdx: f.rdx,
            rcx: f.rcx,
            rbx: f.rbx,
            rax: f.rax,
            rip: f.rcx,
            cs: crate::gdt::USER_CODE as u64,
            rflags: f.r11,
            rsp,
            ss: crate::gdt::USER_DATA as u64,
        }
    }

    /// Garante que o `iretq` volta para ring 3 com interrupções ligadas.
    fn sanitize(&mut self) {
        self.cs = crate::gdt::USER_CODE as u64;
        self.ss = crate::gdt::USER_DATA as u64;
        // só flags aritméticas + DF do usuário; IF sempre ligado, IOPL 0, sem TF.
        self.rflags = (self.rflags & 0x0CD5) | 0x202;
    }
}

/// Área do XSAVE/FXSAVE (registradores x87, SSE e AVX).
#[repr(C, align(64))]
pub struct Fpu(pub [u8; 4096]);

static HAS_XSAVE: AtomicBool = AtomicBool::new(false);

/// Estatísticas (aparecem na serial quando o programa termina).
pub static PREEMPTS: AtomicU64 = AtomicU64::new(0);
pub static BLOCKS: AtomicU64 = AtomicU64::new(0);
pub static SPAWNS: AtomicU64 = AtomicU64::new(0);

/// Zera as estatísticas e devolve (threads criadas, trocas por timer, bloqueios).
pub fn take_stats() -> (u64, u64, u64) {
    (SPAWNS.swap(0, Ordering::Relaxed), PREEMPTS.swap(0, Ordering::Relaxed), BLOCKS.swap(0, Ordering::Relaxed))
}

pub fn set_has_xsave(v: bool) {
    HAS_XSAVE.store(v, Ordering::Relaxed);
}

static FPU_SIZE: AtomicU64 = AtomicU64::new(512);
static XCR0: AtomicU64 = AtomicU64::new(3);

/// Tamanho do estado SSE/AVX que vai no quadro de sinal (XSAVE do XCR0 atual ou 512).
pub fn fpu_size() -> u64 {
    FPU_SIZE.load(Ordering::Relaxed)
}

pub fn set_fpu_layout(size: u64, xcr0: u64) {
    FPU_SIZE.store(size.clamp(512, 4096), Ordering::Relaxed);
    XCR0.store(xcr0, Ordering::Relaxed);
}

/// Deixa um estado SSE/AVX vindo do programa (rt_sigreturn) seguro para o xrstor:
/// um cabeçalho inválido faria o xrstor falhar dentro do kernel.
pub fn sanitize_fpu(a: &mut Fpu) {
    // MXCSR: só os bits válidos
    let mxcsr = u32::from_le_bytes(a.0[24..28].try_into().unwrap()) & 0xFFFF;
    a.0[24..28].copy_from_slice(&mxcsr.to_le_bytes());
    a.0[28..32].copy_from_slice(&0xFFFFu32.to_le_bytes());
    if HAS_XSAVE.load(Ordering::Relaxed) {
        let bv = u64::from_le_bytes(a.0[512..520].try_into().unwrap()) & XCR0.load(Ordering::Relaxed);
        a.0[512..520].copy_from_slice(&bv.to_le_bytes());
        a.0[520..576].fill(0); // XCOMP_BV e reservados
    }
}

fn fpu_save(a: &mut Fpu) {
    let p = a.0.as_mut_ptr();
    unsafe {
        if HAS_XSAVE.load(Ordering::Relaxed) {
            asm!("xsave64 [{}]", in(reg) p, in("eax") u32::MAX, in("edx") u32::MAX, options(nostack));
        } else {
            asm!("fxsave64 [{}]", in(reg) p, options(nostack));
        }
    }
}

fn fpu_restore(a: &Fpu) {
    let p = a.0.as_ptr();
    unsafe {
        if HAS_XSAVE.load(Ordering::Relaxed) {
            asm!("xrstor64 [{}]", in(reg) p, in("eax") u32::MAX, in("edx") u32::MAX, options(nostack));
        } else {
            asm!("fxrstor64 [{}]", in(reg) p, options(nostack));
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Running,
    Ready,
    /// Dormindo até o tick indicado.
    Sleep(u64),
    /// Esperando um FUTEX_WAKE no endereço (ou o prazo vencer).
    Futex { addr: u64, deadline: Option<u64> },
    /// pause / sigsuspend: só um sinal acorda.
    Pause,
    /// wait4 esperando um filho terminar (a syscall roda de novo ao acordar).
    WaitChild,
    /// vfork: o pai espera o filho fazer execve ou terminar.
    Vfork(u64),
    Dead,
}

pub struct Thread {
    pub tid: u64,
    pub ctx: TrapFrame,
    pub fs: u64,
    pub fpu: Box<Fpu>,
    /// `fpu` tem um estado salvo de verdade (só então pode ser restaurado).
    pub fpu_valid: bool,
    pub state: State,
    /// CLONE_CHILD_CLEARTID / set_tid_address: zerado e acordado quando a thread sai
    /// (é assim que o pthread_join sabe que a thread terminou).
    pub clear_tid: u64,
    /// Sinais bloqueados (bit n-1 = sinal n).
    pub sigmask: u64,
    /// Sinais enviados a esta thread e ainda não entregues.
    pub sig_pending: Vec<SigInfo>,
    pub altstack: AltStack,
    /// rt_sigsuspend: máscara a restaurar depois do handler.
    pub saved_mask: Option<u64>,
    /// `ctx` está parado numa espera "reinício" (a syscall roda de novo ao voltar).
    pub restart_wait: bool,
    /// ... e essa syscall pode ser reiniciada depois de um handler com SA_RESTART.
    pub restartable: bool,
    /// Prazo da espera "reinício" (poll, epoll_wait, sigtimedwait...).
    pub wait_deadline: Option<u64>,
    /// select: cópia dos conjuntos pedidos (o select os sobrescreve a cada tentativa).
    pub select_saved: Option<[Vec<u8>; 3]>,
}

impl Thread {
    pub fn new(tid: u64) -> Self {
        Thread {
            tid,
            ctx: TrapFrame::default(),
            fs: 0,
            fpu: Box::new(Fpu([0; 4096])),
            fpu_valid: false,
            state: State::Running,
            clear_tid: 0,
            sigmask: 0,
            sig_pending: Vec::new(),
            altstack: AltStack::default(),
            saved_mask: None,
            restart_wait: false,
            restartable: false,
            wait_deadline: None,
            select_saved: None,
        }
    }

    /// Guarda FS e SSE/AVX da CPU nesta thread.
    pub fn save_cpu(&mut self) {
        self.fs = unsafe { Msr::new(super::MSR_FS_BASE).read() };
        fpu_save(&mut self.fpu);
        self.fpu_valid = true;
    }

    pub fn load_cpu(&self) {
        unsafe { Msr::new(super::MSR_FS_BASE).write(self.fs) };
        if self.fpu_valid {
            fpu_restore(&self.fpu);
        }
    }
}

fn ticks() -> u64 {
    crate::interrupts::ticks()
}

/// Thread que está rodando agora.
pub fn me(p: &mut Process) -> &mut Thread {
    let i = p.cur;
    &mut p.threads[i]
}

pub fn live_threads(p: &Process) -> usize {
    p.threads.iter().filter(|t| t.state != State::Dead).count()
}

/// Acorda quem dormiu o suficiente e futexes com prazo vencido.
fn wake_timers(p: &mut Process, now: u64) {
    for t in p.threads.iter_mut() {
        match t.state {
            State::Sleep(until) if now >= until => {
                t.state = State::Ready;
            }
            State::Futex { deadline: Some(d), .. } if now >= d => {
                t.state = State::Ready;
                t.ctx.rax = (-ETIMEDOUT) as u64;
            }
            _ => {}
        }
    }
}

/// Próxima thread pronta em qualquer processo, em round robin a partir da atual
/// (a atual é a última opção). Devolve (índice do processo, índice da thread).
fn pick_next() -> Option<(usize, usize)> {
    let ps = super::procs();
    let n = ps.len();
    if n == 0 {
        return None;
    }
    let cp = super::cur_index().min(n - 1);
    let ct = ps[cp].cur;
    for k in 0..=n {
        let pi = (cp + k) % n;
        let p = &ps[pi];
        let tn = p.threads.len();
        let (lo, hi) = if k == 0 {
            (ct + 1, tn)
        } else if k == n {
            (0, (ct + 1).min(tn))
        } else {
            (0, tn)
        };
        for ti in lo..hi {
            if p.threads[ti].state == State::Ready {
                return Some((pi, ti));
            }
        }
    }
    None
}

/// Existe outra thread viva (em qualquer processo) além da atual?
pub fn others_alive(_p: &Process) -> bool {
    let cur = super::cur_index();
    super::procs().iter().enumerate().any(|(pi, p)| p.threads.iter().enumerate().any(|(ti, t)| t.state != State::Dead && !(pi == cur && ti == p.cur)))
}

/// Acorda o pai que espera no wait4 (ou no vfork deste filho).
pub fn wake_waiters(parent: &mut Process, child: u64) {
    for t in parent.threads.iter_mut() {
        match t.state {
            State::WaitChild => t.state = State::Ready,
            State::Vfork(c) if c == child => t.state = State::Ready,
            _ => {}
        }
    }
}

/// Despertadores, alarm e sinais pendentes de todos os processos.
fn tick_all(now: u64) {
    for p in super::procs().iter_mut().filter(|p| p.zombie.is_none()) {
        wake_timers(p, now);
        signal::check_itimer(p);
    }
}

// ---- Troca de contexto ------------------------------------------------------------

static mut RESUME_TRAP: TrapFrame = TrapFrame {
    r15: 0,
    r14: 0,
    r13: 0,
    r12: 0,
    r11: 0,
    r10: 0,
    r9: 0,
    r8: 0,
    rbp: 0,
    rdi: 0,
    rsi: 0,
    rdx: 0,
    rcx: 0,
    rbx: 0,
    rax: 0,
    rip: 0,
    cs: 0,
    rflags: 0,
    rsp: 0,
    ss: 0,
};

/// Carrega todos os registradores de `frame` e volta para ring 3 (iretq).
#[unsafe(naked)]
unsafe extern "C" fn resume_trap_raw(frame: *const TrapFrame) -> ! {
    naked_asm!(
        "cli",
        "mov rsp, rdi",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop r11",
        "pop r10",
        "pop r9",
        "pop r8",
        "pop rbp",
        "pop rdi",
        "pop rsi",
        "pop rdx",
        "pop rcx",
        "pop rbx",
        "pop rax",
        "iretq",
    );
}

/// Volta para ring 3 no estado `ctx`. A pilha do kernel atual é abandonada.
pub fn resume(mut ctx: TrapFrame) -> ! {
    ctx.sanitize();
    // Um rip não canônico faria o próprio iretq falhar (dentro do kernel).
    if ctx.rip >= 0x8000_0000_0000 {
        super::fault_kill(signal::SIGSEGV, "salto para endereço inválido", Some(ctx.rip), ctx.rip);
    }
    unsafe {
        RESUME_TRAP = ctx;
        resume_trap_raw(core::ptr::addr_of!(RESUME_TRAP))
    }
}

fn switch_to(pi: usize, i: usize) -> ! {
    super::switch_process(pi);
    let p = current();
    p.cur = i;
    p.slice_start = ticks();
    let t = &mut p.threads[i];
    t.state = State::Running;
    t.load_cpu();
    let mut ctx = t.ctx;
    // Uma espera "reinício" (wait4, poll, read...) primeiro roda a syscall de novo: se
    // ela completar (ex.: o filho do wait4 terminou junto com o SIGCHLD), o sinal é
    // entregue na saída dela; se ainda tiver que esperar, o sinal a interrompe (EINTR).
    if !t.restart_wait {
        signal::prepare(&mut ctx);
    }
    resume(ctx)
}

/// A syscall teria que esperar, mas há um sinal para esta thread: em vez de dormir,
/// o sinal interrompe a espera (o handler roda; a syscall devolve EINTR, ou é refeita
/// depois do handler se tiver SA_RESTART e puder ser reiniciada).
pub fn interrupt_restart(f: &SyscallFrame, restartable: bool) -> ! {
    let p = current();
    let rsp = super::user_rsp();
    let t = me(p);
    let mut ctx = TrapFrame::from_syscall(f, rsp);
    ctx.rip -= 2;
    ctx.rax = f.rax;
    t.restart_wait = true;
    t.restartable = restartable;
    signal::prepare(&mut ctx);
    resume(ctx)
}

/// Escolhe a próxima thread pronta e pula para ela. Sem nenhuma pronta, espera com as
/// interrupções ligadas até um sleep ou prazo de futex vencer.
pub fn schedule() -> ! {
    loop {
        // Threads mortas saem das listas (a atual pode ser uma delas).
        for p in super::procs().iter_mut() {
            let cur_tid = p.threads.get(p.cur).map(|t| t.tid);
            p.threads.retain(|t| t.state != State::Dead);
            p.cur = cur_tid.and_then(|tid| p.threads.iter().position(|t| t.tid == tid)).unwrap_or(0);
        }
        super::drop_orphan_zombies();
        tick_all(ticks());
        crate::net::poll();
        crate::audio::poll();
        if let Some((pi, ti)) = pick_next() {
            switch_to(pi, ti);
        }
        // Pause espera um sinal (do alarm, do Ctrl+C...): não é deadlock.
        let ps = super::procs();
        let can_wake = ps.iter().any(|p| p.itimer.is_some())
            || ps.iter().any(|p| p.threads.iter().any(|t| matches!(t.state, State::Sleep(_) | State::Futex { deadline: Some(_), .. } | State::Pause)));
        if !can_wake {
            super::write_output(b"[deadlock: todos os processos esperam uns pelos outros]\n");
            super::abort_all(SIGKILL);
        }
        x86_64::instructions::interrupts::enable_and_hlt();
        x86_64::instructions::interrupts::disable();
        super::poll_ctrl_c();
    }
}

/// Para a thread atual dentro de uma syscall: ela fica em `state` e, quando voltar a
/// rodar, a syscall devolve `ret`.
pub fn block(f: &SyscallFrame, state: State, ret: u64) -> ! {
    BLOCKS.fetch_add(1, Ordering::Relaxed);
    let p = current();
    let rsp = super::user_rsp();
    let t = me(p);
    t.ctx = TrapFrame::from_syscall(f, rsp);
    t.ctx.rax = ret;
    t.save_cpu();
    t.state = state;
    schedule()
}

/// Como `block`, mas quando a thread voltar ela executa a mesma syscall de novo
/// (read de pipe/socket vazio, accept, poll, epoll_wait...). `restartable`: depois de
/// um handler com SA_RESTART ela é reiniciada (read, accept); senão devolve -EINTR
/// (poll, select, epoll_wait). `deadline` fica guardado para a próxima tentativa.
pub fn block_restart(f: &SyscallFrame, state: State, restartable: bool, deadline: Option<u64>) -> ! {
    let p = current();
    let rsp = super::user_rsp();
    let t = me(p);
    t.ctx = TrapFrame::from_syscall(f, rsp);
    t.ctx.rip -= 2; // a instrução `syscall` tem 2 bytes
    t.ctx.rax = f.rax; // número da syscall (o dispatch ainda não escreveu o resultado)
    t.restart_wait = true;
    t.restartable = restartable;
    t.wait_deadline = deadline;
    t.save_cpu();
    t.state = state;
    schedule()
}

/// Prazo de uma espera que pode ser reiniciada: na primeira vez é `fresh`; quando a
/// syscall roda de novo (depois de `block_restart`) é o prazo guardado.
pub fn wait_deadline(p: &mut Process, fresh: Option<u64>) -> Option<u64> {
    let t = me(p);
    if t.restart_wait { t.wait_deadline } else { fresh }
}

/// Thread que acabou de reexecutar uma syscall "reinício" e terminou.
pub fn end_restart(p: &mut Process) {
    me(p).restart_wait = false;
}

/// Timer interrompeu código de ring 3: Ctrl+C, despertadores, preempção e sinais.
pub fn on_timer_user(frame: &mut TrapFrame) {
    super::poll_ctrl_c();
    if !super::is_running() {
        return;
    }
    let now = ticks();
    tick_all(now);
    crate::net::poll();
    crate::audio::poll();
    preempt(frame, now);
    // Sinal para a thread que está (ou acabou de entrar) na CPU. Se ela acabou de
    // entrar parada numa espera "reinício", a syscall roda antes (veja switch_to).
    let p = current();
    if !me(p).restart_wait && signal::has_deliverable(p) {
        let mut ctx = *frame;
        signal::prepare(&mut ctx);
        ctx.sanitize();
        *frame = ctx;
    }
}

fn preempt(frame: &mut TrapFrame, now: u64) {
    let p = current();
    if now.wrapping_sub(p.slice_start) < SLICE {
        return;
    }
    p.slice_start = now;
    let Some((pi, ti)) = pick_next() else { return };
    if pi == super::cur_index() && ti == p.cur {
        return;
    }
    PREEMPTS.fetch_add(1, Ordering::Relaxed);
    let t = me(p);
    t.ctx = *frame;
    t.save_cpu();
    t.state = State::Ready;
    // Outra thread, talvez de outro processo (troca o espaço de endereços).
    super::switch_process(pi);
    let p = current();
    p.cur = ti;
    p.slice_start = now;
    let n = &mut p.threads[ti];
    n.state = State::Running;
    n.load_cpu();
    let mut ctx = n.ctx;
    ctx.sanitize();
    *frame = ctx;
}

// ---- Criar, terminar e acordar threads ---------------------------------------------

pub const CLONE_SETTLS: u64 = 0x80000;
pub const CLONE_PARENT_SETTID: u64 = 0x100000;
pub const CLONE_CHILD_CLEARTID: u64 = 0x200000;
pub const CLONE_CHILD_SETTID: u64 = 0x1000000;

fn put_u32(p: &mut Process, addr: u64, v: u32) -> bool {
    if addr == 0 || !p.check_range(addr, 4) {
        return false;
    }
    unsafe { core::ptr::write_volatile(addr as *mut u32, v) };
    true
}

pub fn get_u32(p: &mut Process, addr: u64) -> Option<u32> {
    if addr % 4 != 0 || !p.check_range(addr, 4) {
        return None;
    }
    Some(unsafe { core::ptr::read_volatile(addr as *const u32) })
}

/// clone(CLONE_VM | CLONE_THREAD ...): nova thread no mesmo processo. Ela começa
/// pronta, voltando da mesma syscall com rax = 0 e a pilha `stack`.
pub fn spawn_thread(f: &SyscallFrame, flags: u64, stack: u64, ptid: u64, ctid: u64, tls: u64) -> Result<u64, i64> {
    let p = current();
    if live_threads(p) >= MAX_THREADS {
        return Err(11); // EAGAIN
    }
    let tid = super::new_pid();
    let mut t = Thread::new(tid);
    // Herda a máscara de sinais de quem criou (como no Linux).
    t.sigmask = me(p).sigmask;
    t.ctx = TrapFrame::from_syscall(f, if stack != 0 { stack } else { super::user_rsp() });
    t.ctx.rax = 0;
    // A thread nova herda SSE/AVX de quem a criou.
    t.save_cpu();
    if flags & CLONE_SETTLS != 0 {
        t.fs = tls;
    }
    if flags & CLONE_CHILD_CLEARTID != 0 {
        t.clear_tid = ctid;
    }
    t.state = State::Ready;
    if flags & CLONE_PARENT_SETTID != 0 {
        put_u32(p, ptid, tid as u32);
    }
    if flags & CLONE_CHILD_SETTID != 0 {
        put_u32(p, ctid, tid as u32);
    }
    p.threads.push(t);
    SPAWNS.fetch_add(1, Ordering::Relaxed);
    Ok(tid)
}

/// exit() de uma thread quando ainda há outras.
pub fn exit_thread() -> ! {
    let p = current();
    let clear = me(p).clear_tid;
    if clear != 0 && put_u32(p, clear, 0) {
        futex_wake(p, clear, 1);
    }
    me(p).state = State::Dead;
    schedule()
}

/// Acorda até `n` threads esperando em `addr`. Devolve quantas acordou.
pub fn futex_wake(p: &mut Process, addr: u64, n: u64) -> u64 {
    let mut woken = 0;
    for t in p.threads.iter_mut() {
        if woken >= n {
            break;
        }
        if let State::Futex { addr: a, .. } = t.state {
            if a == addr {
                t.state = State::Ready;
                t.ctx.rax = 0;
                woken += 1;
            }
        }
    }
    woken
}

/// Move até `n` esperas de `from` para `to` (FUTEX_REQUEUE).
pub fn futex_requeue(p: &mut Process, from: u64, to: u64, n: u64) -> u64 {
    let mut moved = 0;
    for t in p.threads.iter_mut() {
        if moved >= n {
            break;
        }
        if let State::Futex { addr, deadline } = t.state {
            if addr == from {
                t.state = State::Futex { addr: to, deadline };
                moved += 1;
            }
        }
    }
    moved
}

/// Entrada do timer (IRQ0) que salva todos os registradores, para poder trocar de
/// thread no meio do código do usuário.
#[unsafe(naked)]
pub unsafe extern "C" fn timer_entry() {
    naked_asm!(
        "push rax",
        "push rbx",
        "push rcx",
        "push rdx",
        "push rsi",
        "push rdi",
        "push rbp",
        "push r8",
        "push r9",
        "push r10",
        "push r11",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        "mov rdi, rsp",
        "cld",
        "call {handler}",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop r11",
        "pop r10",
        "pop r9",
        "pop r8",
        "pop rbp",
        "pop rdi",
        "pop rsi",
        "pop rdx",
        "pop rcx",
        "pop rbx",
        "pop rax",
        "iretq",
        handler = sym crate::interrupts::timer_tick,
    );
}

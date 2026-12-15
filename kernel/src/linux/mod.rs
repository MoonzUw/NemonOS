//! Camada de compatibilidade com Linux.
//!
//! Roda binários ELF x86_64 **estáticos** feitos para Linux em ring 3, traduzindo as
//! syscalls do Linux para o NemonOS. É o mesmo caminho do WSL1 / FreeBSD Linuxulator:
//! o programa acha que está num Linux, mas quem responde é o nosso kernel.
//!
//! Modelo atual (primeira fase):
//! - um processo por vez, executado de forma síncrona a partir do Terminal;
//! - o espaço de endereçamento do usuário ocupa a entrada 0 da tabela de páginas de
//!   nível 4 (os primeiros 512 GiB), o kernel fica nas outras entradas;
//! - páginas sob demanda: `mmap`, `brk` e a pilha só ganham memória quando são tocadas;
//! - `fork` "estilo DOS": o filho roda até o fim e só então o pai continua (com o
//!   `wait4` já pronto). Isso basta para shells (fork + exec + wait) e pipes `a | b`;
//! - threads de verdade (pthreads): escalonador preemptivo e futex, veja `sched.rs`;
//! - sem entrega de sinais (por enquanto). `execve` funciona.

pub mod elf;
pub mod net;
pub mod netcalls;
pub mod poll;
pub mod sched;
pub mod signal;
pub mod syscalls;
pub mod vfs;

use crate::memory::{self, PAGE};
use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::arch::naked_asm;
use core::cell::RefCell;
use core::sync::atomic::{AtomicBool, Ordering};
use x86_64::registers::control::Cr3;
use x86_64::registers::model_specific::Msr;

// ---- Layout do espaço do usuário (tudo dentro da entrada 0 do PML4) ----------

/// Fim do espaço do usuário (512 GiB).
pub const USER_END: u64 = 0x80_0000_0000;
/// Endereço mínimo válido (a página zero nunca é mapeada: ponteiro nulo dá falha).
pub const USER_MIN: u64 = 0x1_0000;
/// Topo da pilha do programa.
pub const STACK_TOP: u64 = 0x7f_ffff_0000;
pub const STACK_SIZE: u64 = 8 * 1024 * 1024;
/// Onde começam as áreas de `mmap`.
pub const MMAP_BASE: u64 = 0x10_0000_0000;
/// Base usada para binários PIE estáticos (ET_DYN).
pub const PIE_BASE: u64 = 0x40_0000;

const PTE_P: u64 = 1;
const PTE_W: u64 = 1 << 1;
const PTE_U: u64 = 1 << 2;
const PTE_ADDR: u64 = 0x000f_ffff_ffff_f000;

/// Limite do que o programa pode escrever na tela (stdout + stderr).
const OUTPUT_MAX: usize = 256 * 1024;

#[derive(Clone, Copy, Debug)]
pub struct Vma {
    pub start: u64,
    pub end: u64,
}

pub type FileRef = Rc<RefCell<vfs::OpenFile>>;

pub struct Process {
    /// Quadro físico da tabela de nível 3 que fica na entrada 0 do PML4.
    l3: u64,
    pub vmas: Vec<Vma>,
    pub brk_start: u64,
    pub brk: u64,
    pub mmap_next: u64,
    pub fds: Vec<Option<FileRef>>,
    pub cwd: String,
    pub exe: String,
    pub pid: u64,
    pub ppid: u64,
    /// Onde retomar este processo quando o filho dele terminar (fork).
    resume: Option<(SyscallFrame, u64, u64)>,
    /// Threads do processo; `cur` é a que está na CPU.
    pub threads: Vec<sched::Thread>,
    pub cur: usize,
    /// Tick em que a thread atual começou a fatia de tempo dela.
    pub slice_start: u64,
    /// Handlers de sinal (índice = número do sinal).
    pub sigactions: [signal::SigAction; signal::NSIG + 1],
    /// Sinais enviados ao processo (qualquer thread atende).
    pub sig_pending: Vec<signal::SigInfo>,
    /// alarm/setitimer(ITIMER_REAL): (tick do disparo, intervalo em ticks).
    pub itimer: Option<(u64, u64)>,
}

/// Como o processo terminou.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exit {
    Code(i32),
    Signal(i32),
}

pub struct RunResult {
    pub output: Vec<u8>,
    pub output_cut: bool,
    pub exit: Exit,
}

pub use signal::{SIGFPE, SIGILL, SIGINT, SIGSEGV};

// O kernel é single-core e só roda um processo por vez; o processo atual fica num
// `static mut` em vez de um Mutex de propósito: se um programa for morto no meio de uma
// syscall (ou de uma falha de página), um lock preso travaria o próximo programa.
static mut CURRENT: Option<Box<Process>> = None;
/// Pais esperando o filho atual terminar (o último é o pai do processo atual).
static mut PARENTS: Vec<Box<Process>> = Vec::new();
/// Filhos que já terminaram e ainda não foram recolhidos pelo wait4: (ppid, pid, status).
static mut ZOMBIES: Vec<(u64, u64, Exit)> = Vec::new();
static mut NEXT_PID: u64 = 100;
/// Saída (stdout/stderr) de todos os processos desta execução.
static mut OUTPUT: Vec<u8> = Vec::new();
static OUTPUT_CUT: AtomicBool = AtomicBool::new(false);
static RUNNING: AtomicBool = AtomicBool::new(false);
/// Quantas vezes o Ctrl+C foi apertado nesta execução (o 1º manda SIGINT, o 2º força).
static CTRL_C: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);
static CTRL_C_SENT: AtomicBool = AtomicBool::new(false);

/// Valor salvo da entrada 0 do PML4 (mapeamentos de identidade do bootloader).
static mut SAVED_L4_0: u64 = 0;

pub fn is_running() -> bool {
    RUNNING.load(Ordering::Relaxed)
}

/// Ctrl+C no teclado (chamado pela interrupção do teclado).
pub fn request_kill() {
    if is_running() {
        let n = CTRL_C.load(Ordering::Relaxed);
        CTRL_C.store(n.saturating_add(1), Ordering::Relaxed);
    }
}

/// Trata o Ctrl+C num ponto seguro (timer em ring 3 ou espera do escalonador):
/// o primeiro manda SIGINT (o programa pode tratar), o segundo encerra tudo na marra.
#[allow(static_mut_refs)]
pub fn poll_ctrl_c() {
    let n = CTRL_C.load(Ordering::Relaxed);
    if n == 0 || !is_running() {
        return;
    }
    if n >= 2 {
        write_output(b"^C\n");
        abort_all(SIGINT);
    }
    if !CTRL_C_SENT.swap(true, Ordering::Relaxed) {
        write_output(b"^C\n");
        let info = signal::SigInfo::new(SIGINT, signal::SI_KERNEL);
        signal::send_process(current(), info);
        // Os pais (shell esperando o filho) também recebem, como num terminal de verdade.
        unsafe {
            for parent in PARENTS.iter_mut() {
                signal::send_process(parent, info);
            }
        }
    }
}

/// Processo pai (esperando um filho do fork) com esse pid.
#[allow(static_mut_refs)]
pub fn find_parent(pid: u64) -> Option<&'static mut Process> {
    unsafe { PARENTS.iter_mut().find(|p| p.pid == pid).map(|b| &mut **b) }
}

#[allow(static_mut_refs)]
pub fn is_zombie(pid: u64) -> bool {
    unsafe { ZOMBIES.iter().any(|z| z.1 == pid) }
}

#[allow(static_mut_refs)]
pub fn current() -> &'static mut Process {
    unsafe { CURRENT.as_deref_mut().expect("nenhum processo Linux ativo") }
}

// ---- CPU: syscall/sysret, SSE/AVX --------------------------------------------

const MSR_EFER: u32 = 0xC000_0080;
const MSR_STAR: u32 = 0xC000_0081;
const MSR_LSTAR: u32 = 0xC000_0082;
const MSR_SFMASK: u32 = 0xC000_0084;
pub const MSR_FS_BASE: u32 = 0xC000_0100;

/// Pilha do kernel usada pelas syscalls (a mesma do TSS: quando o programa está em
/// ring 3 ela está sempre vazia).
static mut SYSCALL_STACK_TOP: u64 = 0;
/// RSP do usuário salvo na entrada da syscall (também usado pelo `execve`).
static mut USER_RSP: u64 = 0;
/// RSP do kernel salvo em `enter_user`, para voltar quando o programa terminar.
static mut KERNEL_RSP: u64 = 0;

pub fn init() {
    unsafe {
        SYSCALL_STACK_TOP = crate::gdt::kernel_stack_top();
        // EFER.SCE liga as instruções syscall/sysret.
        let mut efer = Msr::new(MSR_EFER);
        efer.write(efer.read() | 1);
        // STAR: [47:32] = CS do kernel (SS = +8); [63:48] = base do sysret (SS = +8, CS = +16).
        Msr::new(MSR_STAR).write(((crate::gdt::KERNEL_DATA as u64) << 48) | ((crate::gdt::KERNEL_CODE as u64) << 32));
        Msr::new(MSR_LSTAR).write(syscall_entry as *const () as u64);
        // Limpa IF, DF, TF, AC e NT ao entrar: syscalls rodam com interrupções desligadas.
        Msr::new(MSR_SFMASK).write(0x4_7700);
    }
    enable_simd();
    unsafe {
        let (l4, _) = Cr3::read();
        let l4v = memory::phys_to_virt(l4.start_address().as_u64()) as *mut u64;
        SAVED_L4_0 = *l4v;
    }
}

/// Os programas do Linux usam SSE (e AVX, se a CPU tiver). O kernel é compilado sem
/// ponto flutuante, então não precisa salvar esses registradores.
fn enable_simd() {
    use core::arch::x86_64::__cpuid;
    use x86_64::registers::control::{Cr0, Cr0Flags, Cr4, Cr4Flags};
    unsafe {
        let mut cr0 = Cr0::read();
        cr0.remove(Cr0Flags::EMULATE_COPROCESSOR | Cr0Flags::TASK_SWITCHED);
        cr0.insert(Cr0Flags::MONITOR_COPROCESSOR);
        Cr0::write(cr0);
        let mut cr4 = Cr4::read();
        cr4.insert(Cr4Flags::OSFXSR | Cr4Flags::OSXMMEXCPT_ENABLE);
        #[allow(unused_unsafe)]
        let leaf1 = unsafe { __cpuid(1) };
        let has_xsave = leaf1.ecx & (1 << 26) != 0;
        let has_avx = leaf1.ecx & (1 << 28) != 0;
        if has_xsave {
            cr4.insert(Cr4Flags::OSXSAVE);
        }
        sched::set_has_xsave(has_xsave);

        Cr4::write(cr4);
        // x87/SSE sempre e, se existir, AVX (registradores YMM).
        core::arch::asm!("fninit");
        if has_xsave {
            let xcr0: u64 = 0b11 | if has_avx { 0b100 } else { 0 };
            core::arch::asm!("xsetbv", in("ecx") 0u32, in("eax") xcr0 as u32, in("edx") (xcr0 >> 32) as u32);
            // CPUID 0xD.0 EBX: tamanho do XSAVE para o que acabou de ser ligado no XCR0.
            #[allow(unused_unsafe)]
            let d = unsafe { core::arch::x86_64::__cpuid_count(0xD, 0) };
            sched::set_fpu_layout(d.ebx as u64, xcr0);
        }
        crate::serial_println!("[linux] SSE ligado, XSAVE={} AVX={}", has_xsave, has_avx);
    }
}

/// Registradores salvos na entrada da syscall (ordem igual à das instruções push).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SyscallFrame {
    pub rax: u64,
    pub rdi: u64,
    pub rsi: u64,
    pub rdx: u64,
    pub r10: u64,
    pub r8: u64,
    pub r9: u64,
    pub rbx: u64,
    pub rbp: u64,
    pub r12: u64,
    pub r13: u64,
    pub r14: u64,
    pub r15: u64,
    /// RFLAGS do usuário (o `syscall` guarda em r11).
    pub r11: u64,
    /// RIP de retorno (o `syscall` guarda em rcx).
    pub rcx: u64,
}

#[unsafe(naked)]
unsafe extern "C" fn syscall_entry() {
    naked_asm!(
        "mov qword ptr [rip + {user_rsp}], rsp",
        "mov rsp, qword ptr [rip + {kstack}]",
        "push rcx",
        "push r11",
        "push r15",
        "push r14",
        "push r13",
        "push r12",
        "push rbp",
        "push rbx",
        "push r9",
        "push r8",
        "push r10",
        "push rdx",
        "push rsi",
        "push rdi",
        "push rax",
        "mov rdi, rsp",
        "sub rsp, 8",
        "call {dispatch}",
        "add rsp, 8",
        "pop rax",
        "pop rdi",
        "pop rsi",
        "pop rdx",
        "pop r10",
        "pop r8",
        "pop r9",
        "pop rbx",
        "pop rbp",
        "pop r12",
        "pop r13",
        "pop r14",
        "pop r15",
        "pop r11",
        "pop rcx",
        "mov rsp, qword ptr [rip + {user_rsp}]",
        "sysretq",
        user_rsp = sym USER_RSP,
        kstack = sym SYSCALL_STACK_TOP,
        dispatch = sym syscalls::dispatch,
    );
}

/// Pula para ring 3 em `entry` com a pilha `sp`. Só "retorna" quando o programa
/// termina (via `exit_to_kernel`), devolvendo o código de saída codificado.
#[unsafe(naked)]
unsafe extern "C" fn enter_user(entry: u64, sp: u64) -> i64 {
    naked_asm!(
        "push rbx",
        "push rbp",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        "mov qword ptr [rip + {krsp}], rsp",
        "push {uds}",
        "push rsi",
        "push 0x202",
        "push {ucs}",
        "push rdi",
        "xor eax, eax",
        "xor ebx, ebx",
        "xor ecx, ecx",
        "xor edx, edx",
        "xor esi, esi",
        "xor edi, edi",
        "xor ebp, ebp",
        "xor r8d, r8d",
        "xor r9d, r9d",
        "xor r10d, r10d",
        "xor r11d, r11d",
        "xor r12d, r12d",
        "xor r13d, r13d",
        "xor r14d, r14d",
        "xor r15d, r15d",
        "iretq",
        krsp = sym KERNEL_RSP,
        uds = const crate::gdt::USER_DATA as u64,
        ucs = const crate::gdt::USER_CODE as u64,
    );
}

/// Abandona o programa e volta para quem chamou `enter_user`. Pode ser chamada de
/// dentro de uma syscall ou de um tratador de exceção/interrupção.
#[unsafe(naked)]
unsafe extern "C" fn exit_to_kernel_raw(code: i64) -> ! {
    naked_asm!(
        "mov rsp, qword ptr [rip + {krsp}]",
        "mov rax, rdi",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbp",
        "pop rbx",
        "ret",
        krsp = sym KERNEL_RSP,
    );
}

fn encode(e: Exit) -> i64 {
    match e {
        Exit::Code(c) => (c & 0xff) as i64,
        Exit::Signal(s) => -(s as i64),
    }
}

/// O processo atual terminou. Se ele for filho de um `fork`, o pai continua de onde
/// parou (o fork devolve o pid do filho); senão a execução toda acaba.
#[allow(static_mut_refs)]
pub fn exit_process(e: Exit) -> ! {
    unsafe {
        if let Some(mut parent) = PARENTS.pop() {
            let mut child = CURRENT.take().unwrap();
            child.destroy();
            ZOMBIES.push((child.ppid, child.pid, e));
            set_l4_0(parent.l3 | PTE_P | PTE_W | PTE_U);
            let (frame, rsp, _fs) = parent.resume.take().unwrap();
            let mut ctx = sched::TrapFrame::from_syscall(&frame, rsp);
            ctx.rax = child.pid;
            // FS e SSE/AVX da thread do pai que chamou o fork (o filho mexeu neles).
            sched::me(&mut parent).load_cpu();
            parent.slice_start = crate::interrupts::ticks();
            signal::child_exited(&mut parent, child.pid, e);
            drop(child);
            CURRENT = Some(parent);
            signal::prepare(&mut ctx);
            sched::resume(ctx)
        }
        exit_to_kernel_raw(encode(e))
    }
}

/// Ctrl+C: encerra todos os processos desta execução de uma vez.
pub fn abort_all(sig: i32) -> ! {
    unsafe { exit_to_kernel_raw(encode(Exit::Signal(sig))) }
}

/// Recolhe um filho que terminou (para o wait4).
#[allow(static_mut_refs)]
pub fn reap(ppid: u64, pid: i64) -> Option<(u64, Exit)> {
    unsafe {
        let i = ZOMBIES.iter().position(|z| z.0 == ppid && (pid <= 0 || z.1 == pid as u64))?;
        let z = ZOMBIES.remove(i);
        Some((z.1, z.2))
    }
}

/// fork(): copia o processo atual inteiro e passa a rodar a cópia (o filho).
/// `frame` é o estado do pai, retomado quando o filho terminar.
#[allow(static_mut_refs)]
pub fn fork(frame: &SyscallFrame, child_stack: u64) -> Result<u64, &'static str> {
    unsafe {
        if PARENTS.len() >= 16 {
            return Err("processos demais");
        }
        let parent = CURRENT.as_deref_mut().unwrap();
        let l3 = memory::alloc_frame().ok_or("sem memória")?;
        NEXT_PID += 1;
        let mut child = Box::new(Process {
            l3,
            vmas: parent.vmas.clone(),
            brk_start: parent.brk_start,
            brk: parent.brk,
            mmap_next: parent.mmap_next,
            fds: parent.fds.clone(),
            cwd: parent.cwd.clone(),
            exe: parent.exe.clone(),
            pid: NEXT_PID,
            ppid: parent.pid,
            resume: None,
            threads: vec![sched::Thread::new(NEXT_PID)],
            cur: 0,
            slice_start: crate::interrupts::ticks(),
            sigactions: signal::fork_actions(parent),
            sig_pending: Vec::new(),
            itimer: None,
        });
        child.threads[0].sigmask = sched::me(parent).sigmask;
        child.threads[0].altstack = sched::me(parent).altstack;
        if !parent.copy_pages_to(&mut child) {
            child.destroy();
            return Err("sem memória");
        }
        let fs = Msr::new(MSR_FS_BASE).read();
        let rsp = if child_stack != 0 { child_stack } else { USER_RSP };
        parent.resume = Some((*frame, USER_RSP, fs));
        // Só a thread que chamou o fork existe no filho (como no Linux).
        sched::me(parent).save_cpu();
        let pid = child.pid;
        PARENTS.push(CURRENT.take().unwrap());
        CURRENT = Some(child);
        set_l4_0(l3 | PTE_P | PTE_W | PTE_U);
        USER_RSP = rsp;
        Ok(pid)
    }
}

/// Grava a saída do programa (o Terminal mostra quando a execução termina).
#[allow(static_mut_refs)]
pub fn write_output(data: &[u8]) {
    crate::serial::_print(format_args!("{}", String::from_utf8_lossy(data)));
    unsafe {
        let room = OUTPUT_MAX.saturating_sub(OUTPUT.len());
        if data.len() > room {
            OUTPUT_CUT.store(true, Ordering::Relaxed);
        }
        OUTPUT.extend_from_slice(&data[..data.len().min(room)]);
    }
}

pub fn user_rsp() -> u64 {
    unsafe { USER_RSP }
}

/// Próximo pid/tid livre.
pub fn new_pid() -> u64 {
    unsafe {
        NEXT_PID += 1;
        NEXT_PID
    }
}

pub fn set_user_rsp(sp: u64) {
    unsafe { USER_RSP = sp };
}

// ---- Tabelas de páginas do usuário -----------------------------------------------

fn table(phys: u64) -> &'static mut [u64; 512] {
    unsafe { &mut *(memory::phys_to_virt(phys) as *mut [u64; 512]) }
}

impl Process {
    /// Entrada de nível 1 (PTE) para `va`, criando as tabelas intermediárias se `create`.
    fn pte(&mut self, va: u64, create: bool) -> Option<&'static mut u64> {
        if va >= USER_END {
            return None;
        }
        let idx = [(va >> 30) & 511, (va >> 21) & 511, (va >> 12) & 511];
        let mut t = self.l3;
        for level in 0..2 {
            let e = &mut table(t)[idx[level] as usize];
            if *e & PTE_P == 0 {
                if !create {
                    return None;
                }
                let f = memory::alloc_frame()?;
                *e = f | PTE_P | PTE_W | PTE_U;
            }
            t = *e & PTE_ADDR;
        }
        Some(&mut table(t)[idx[2] as usize])
    }

    /// Garante uma página zerada em `va` (se já houver, não faz nada).
    pub fn map_page(&mut self, va: u64) -> bool {
        let Some(e) = self.pte(va & !(PAGE - 1), true) else { return false };
        if *e & PTE_P != 0 {
            return true;
        }
        let Some(f) = memory::alloc_frame() else { return false };
        *e = f | PTE_P | PTE_W | PTE_U;
        true
    }

    pub fn unmap_page(&mut self, va: u64) {
        if let Some(e) = self.pte(va & !(PAGE - 1), false) {
            if *e & PTE_P != 0 {
                memory::free_frame(*e & PTE_ADDR);
                *e = 0;
                x86_64::instructions::tlb::flush(x86_64::VirtAddr::new(va & !(PAGE - 1)));
            }
        }
    }

    pub fn in_vma(&self, va: u64) -> bool {
        self.vmas.iter().any(|v| va >= v.start && va < v.end)
    }

    pub fn add_vma(&mut self, start: u64, end: u64) {
        self.vmas.push(Vma { start, end });
    }

    /// Tira [start, end) das áreas e devolve a memória.
    pub fn remove_range(&mut self, start: u64, end: u64) {
        let mut out = Vec::new();
        for v in &self.vmas {
            if v.end <= start || v.start >= end {
                out.push(*v);
                continue;
            }
            if v.start < start {
                out.push(Vma { start: v.start, end: start });
            }
            if v.end > end {
                out.push(Vma { start: end, end: v.end });
            }
        }
        self.vmas = out;
        let mut va = start;
        while va < end {
            self.unmap_page(va);
            va += PAGE;
        }
    }

    /// Algum pedaço de [start, end) já está em uso?
    pub fn overlaps(&self, start: u64, end: u64) -> bool {
        self.vmas.iter().any(|v| v.start < end && start < v.end)
    }

    /// Procura um buraco livre de `len` bytes para o mmap.
    pub fn find_free(&mut self, len: u64) -> Option<u64> {
        let mut addr = self.mmap_next;
        loop {
            if addr + len > STACK_TOP - STACK_SIZE - PAGE {
                return None;
            }
            match self.vmas.iter().find(|v| v.start < addr + len && addr < v.end) {
                Some(v) => addr = (v.end + PAGE - 1) & !(PAGE - 1),
                None => {
                    self.mmap_next = addr + len;
                    return Some(addr);
                }
            }
        }
    }

    /// Confere se [addr, addr+len) é memória válida do programa e já deixa as páginas
    /// mapeadas (assim o kernel nunca toma uma falha de página dentro de uma syscall).
    pub fn check_range(&mut self, addr: u64, len: u64) -> bool {
        if len == 0 {
            return true;
        }
        let Some(end) = addr.checked_add(len) else { return false };
        if addr < USER_MIN || end > USER_END {
            return false;
        }
        let mut va = addr & !(PAGE - 1);
        while va < end {
            if !self.in_vma(va) || !self.map_page(va) {
                return false;
            }
            va += PAGE;
        }
        true
    }

    /// Libera todas as páginas e tabelas do usuário.
    fn free_all(&mut self) {
        let l3 = table(self.l3);
        for e3 in l3.iter_mut() {
            if *e3 & PTE_P == 0 {
                continue;
            }
            let l2 = table(*e3 & PTE_ADDR);
            for e2 in l2.iter_mut() {
                if *e2 & PTE_P == 0 {
                    continue;
                }
                let l1 = table(*e2 & PTE_ADDR);
                for e1 in l1.iter_mut() {
                    if *e1 & PTE_P != 0 {
                        memory::free_frame(*e1 & PTE_ADDR);
                        *e1 = 0;
                    }
                }
                memory::free_frame(*e2 & PTE_ADDR);
                *e2 = 0;
            }
            memory::free_frame(*e3 & PTE_ADDR);
            *e3 = 0;
        }
        self.vmas.clear();
    }

    /// Troca a imagem do programa (usado no início e pelo `execve`).
    pub fn reset_image(&mut self) {
        self.free_all();
        flush_tlb();
        self.brk_start = 0;
        self.brk = 0;
        self.mmap_next = MMAP_BASE;
    }

    pub fn write_output(&mut self, data: &[u8]) {
        write_output(data);
    }

    /// Copia todas as páginas para `child` (que tem tabelas vazias).
    fn copy_pages_to(&mut self, child: &mut Process) -> bool {
        let l3 = table(self.l3);
        for (i3, e3) in l3.iter().enumerate() {
            if *e3 & PTE_P == 0 {
                continue;
            }
            let l2 = table(*e3 & PTE_ADDR);
            for (i2, e2) in l2.iter().enumerate() {
                if *e2 & PTE_P == 0 {
                    continue;
                }
                let l1 = table(*e2 & PTE_ADDR);
                for (i1, e1) in l1.iter().enumerate() {
                    if *e1 & PTE_P == 0 {
                        continue;
                    }
                    let va = ((i3 as u64) << 30) | ((i2 as u64) << 21) | ((i1 as u64) << 12);
                    let Some(dst) = child.pte(va, true) else { return false };
                    let Some(f) = memory::alloc_frame() else { return false };
                    unsafe { core::ptr::copy_nonoverlapping(memory::phys_to_virt(*e1 & PTE_ADDR), memory::phys_to_virt(f), PAGE as usize) };
                    *dst = f | PTE_P | PTE_W | PTE_U;
                }
            }
        }
        true
    }

    /// Fecha os arquivos e devolve toda a memória (inclusive a tabela de nível 3).
    fn destroy(&mut self) {
        for fd in self.fds.drain(..).flatten() {
            if Rc::strong_count(&fd) == 1 {
                fd.borrow_mut().close();
            }
        }
        self.free_all();
        memory::free_frame(self.l3);
        self.l3 = 0;
    }
}

fn flush_tlb() {
    let (f, flags) = Cr3::read();
    unsafe { Cr3::write(f, flags) };
}

fn set_l4_0(v: u64) {
    let (l4, _) = Cr3::read();
    let l4v = memory::phys_to_virt(l4.start_address().as_u64()) as *mut u64;
    unsafe { *l4v = v };
    flush_tlb();
}

// ---- Falhas de página e exceções vindas do programa --------------------------

/// Chamado pelo tratador de falha de página. Devolve `true` se a falha foi resolvida
/// (página sob demanda de `mmap`/`brk`/pilha).
pub fn handle_page_fault(addr: u64, present: bool) -> bool {
    if !is_running() || present || !(USER_MIN..USER_END).contains(&addr) {
        return false;
    }
    let p = current();
    p.in_vma(addr) && p.map_page(addr)
}

/// Uma exceção aconteceu no programa (ou ao acessar memória dele): mata o processo.
pub fn fault_kill(sig: i32, what: &str, addr: Option<u64>, rip: u64) -> ! {
    crate::serial_println!("[linux] {} addr={:?} rip={:#x}", what, addr, rip);
    let p = current();
    let msg = match addr {
        Some(a) => alloc::format!("[{} ao acessar {:#x}, instrução {:#x}]\n", what, a, rip),
        None => alloc::format!("[{} na instrução {:#x}]\n", what, rip),
    };
    p.write_output(msg.as_bytes());
    exit_process(Exit::Signal(sig))
}

// ---- Executar um programa -----------------------------------------------------------

fn std_fds() -> Vec<Option<FileRef>> {
    let tty = || Some(Rc::new(RefCell::new(vfs::OpenFile::tty())));
    vec![tty(), tty(), tty()]
}

/// Executa `/bin/...` (ou outro caminho). `argv[0]` é o nome como foi digitado.
/// Bloqueia até o programa terminar (ou Ctrl+C).
pub fn run(path: &str, argv: &[String]) -> Result<RunResult, &'static str> {
    if is_running() {
        return Err("já há um programa rodando");
    }
    let resolved = vfs::normalize("/home", path);
    let image = match vfs::lookup_follow(&resolved).map(|(_, n)| n) {
        Some(vfs::Node::File(data)) => data,
        Some(_) => return Err("não é um arquivo executável"),
        None => return Err("programa não encontrado"),
    };
    let image = image;

    let l3 = memory::alloc_frame().ok_or("sem memória")?;
    let proc = Box::new(Process {
        l3,
        vmas: Vec::new(),
        brk_start: 0,
        brk: 0,
        mmap_next: MMAP_BASE,
        fds: std_fds(),
        cwd: String::from("/home"),
        exe: resolved.clone(),
        pid: 100,
        ppid: 1,
        resume: None,
        threads: vec![sched::Thread::new(100)],
        cur: 0,
        slice_start: crate::interrupts::ticks(),
        sigactions: [signal::SigAction::default(); signal::NSIG + 1],
        sig_pending: Vec::new(),
        itimer: None,
    });
    unsafe {
        CURRENT = Some(proc);
        NEXT_PID = 100;
        OUTPUT = Vec::new();
    }
    OUTPUT_CUT.store(false, Ordering::Relaxed);
    // Liga o espaço do usuário na entrada 0 do PML4.
    set_l4_0(l3 | PTE_P | PTE_W | PTE_U);
    CTRL_C.store(0, Ordering::Relaxed);
    CTRL_C_SENT.store(false, Ordering::Relaxed);

    let env = [
        String::from("PATH=/bin"),
        String::from("HOME=/home"),
        String::from("PWD=/home"),
        String::from("USER=nemon"),
        String::from("LOGNAME=nemon"),
        String::from("SHELL=/bin/sh"),
        String::from("TERM=dumb"),
        String::from("LANG=C.UTF-8"),
        // Sem /etc/ld.so.cache: diz ao ld.so onde estão as bibliotecas embutidas.
        alloc::format!("LD_LIBRARY_PATH={}", vfs::lib_dirs()),
    ];
    let loaded = elf::load(current(), image.as_slice(), &resolved, argv, &env);
    let code = match loaded {
        Ok((entry, sp)) => {
            RUNNING.store(true, Ordering::Relaxed);
            let c = unsafe { enter_user(entry, sp) };
            RUNNING.store(false, Ordering::Relaxed);
            x86_64::instructions::interrupts::enable();
            c
        }
        Err(e) => {
            current().write_output(e.as_bytes());
            current().write_output(b"\n");
            encode(Exit::Code(126))
        }
    };

    // Desmonta o processo (e os pais, se foi um Ctrl+C no meio de um fork).
    #[allow(static_mut_refs)]
    unsafe {
        if let Some(mut p) = CURRENT.take() {
            p.destroy();
        }
        while let Some(mut p) = PARENTS.pop() {
            p.destroy();
        }
        ZOMBIES.clear();
    }
    net::reset();
    set_l4_0(unsafe { SAVED_L4_0 });
    unsafe { Msr::new(MSR_FS_BASE).write(0) };
    CTRL_C.store(0, Ordering::Relaxed);
    CTRL_C_SENT.store(false, Ordering::Relaxed);

    let (spawns, preempts, blocks) = sched::take_stats();
    crate::serial_println!(
        "[linux] memória livre depois: {} KB; threads criadas {}, trocas pelo timer {}, bloqueios {}",
        memory::stats().0 / 1024,
        spawns,
        preempts,
        blocks
    );
    let exit = if code < 0 { Exit::Signal((-code) as i32) } else { Exit::Code(code as i32) };
    #[allow(static_mut_refs)]
    let output = unsafe { core::mem::take(&mut OUTPUT) };
    Ok(RunResult { output, output_cut: OUTPUT_CUT.load(Ordering::Relaxed), exit })
}

/// Programas embutidos em /bin.
pub fn programs() -> Vec<(&'static str, usize)> {
    vfs::INITRD.iter().map(|(n, d)| (*n, d.len())).collect()
}

/// Existe /bin/<nome> (programa embutido ou comando do BusyBox)?
pub fn has_command(name: &str) -> bool {
    !name.is_empty() && vfs::lookup_follow(&alloc::format!("/bin/{}", name)).is_some_and(|(_, n)| matches!(n, vfs::Node::File(_)))
}

pub fn applet_count() -> usize {
    vfs::applets().len()
}

/// Se o BusyBox estiver em /bin, pergunta a ele quais comandos tem (`busybox --list`)
/// e cria os links /bin/ls, /bin/cat, ... como numa distro de verdade.
pub fn scan_busybox() {
    if !vfs::INITRD.iter().any(|(n, _)| *n == "busybox") {
        return;
    }
    let argv = [String::from("busybox"), String::from("--list")];
    if let Ok(r) = run("/bin/busybox", &argv) {
        if r.exit == Exit::Code(0) {
            let text = String::from_utf8_lossy(&r.output);
            let list: Vec<String> = text.lines().map(|l| String::from(l.trim())).filter(|l| !l.is_empty() && !l.contains('/')).collect();
            crate::serial_println!("[linux] busybox: {} comandos em /bin", list.len());
            vfs::set_applets(list);
        }
    }
}

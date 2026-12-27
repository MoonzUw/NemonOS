//! Exceções da CPU (divisão por zero, instrução inválida, falha de página...).
//!
//! Cada exceção tem um stub em assembly que salva **todos** os registradores. Assim,
//! quando a falha vem de um programa Linux, o kernel consegue montar o quadro de sinal
//! completo e chamar o handler do programa (`SIGSEGV`, `SIGILL`, `SIGFPE`, `SIGTRAP`),
//! como o Linux faz. Sem handler, o programa morre e só ele: o sistema continua.
//! Falhas dentro do próprio kernel continuam sendo mostradas na serial.

use crate::linux::sched::TrapFrame;
use crate::linux::signal::{SigInfo, SI_KERNEL};
use core::arch::naked_asm;

/// Registradores salvos pelo stub + o que a CPU empilha. `err` é o código de erro da
/// exceção (0 nas que não têm).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ExcFrame {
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
    pub err: u64,
    pub rip: u64,
    pub cs: u64,
    pub rflags: u64,
    pub rsp: u64,
    pub ss: u64,
}

impl ExcFrame {
    fn to_trap(&self) -> TrapFrame {
        TrapFrame {
            r15: self.r15,
            r14: self.r14,
            r13: self.r13,
            r12: self.r12,
            r11: self.r11,
            r10: self.r10,
            r9: self.r9,
            r8: self.r8,
            rbp: self.rbp,
            rdi: self.rdi,
            rsi: self.rsi,
            rdx: self.rdx,
            rcx: self.rcx,
            rbx: self.rbx,
            rax: self.rax,
            rip: self.rip,
            cs: self.cs,
            rflags: self.rflags,
            rsp: self.rsp,
            ss: self.ss,
        }
    }
}

macro_rules! stub {
    ($name:ident, $vector:expr, noerr) => {
        #[unsafe(naked)]
        pub unsafe extern "C" fn $name() {
            naked_asm!(
                "push 0",
                "push rax", "push rbx", "push rcx", "push rdx", "push rsi", "push rdi", "push rbp",
                "push r8", "push r9", "push r10", "push r11", "push r12", "push r13", "push r14", "push r15",
                "mov rdi, rsp",
                "mov esi, {v}",
                "cld",
                "sub rsp, 8",
                "call {h}",
                "add rsp, 8",
                "pop r15", "pop r14", "pop r13", "pop r12", "pop r11", "pop r10", "pop r9", "pop r8",
                "pop rbp", "pop rdi", "pop rsi", "pop rdx", "pop rcx", "pop rbx", "pop rax",
                "add rsp, 8",
                "iretq",
                v = const $vector,
                h = sym exception_handler,
            );
        }
    };
    ($name:ident, $vector:expr, err) => {
        #[unsafe(naked)]
        pub unsafe extern "C" fn $name() {
            naked_asm!(
                "push rax", "push rbx", "push rcx", "push rdx", "push rsi", "push rdi", "push rbp",
                "push r8", "push r9", "push r10", "push r11", "push r12", "push r13", "push r14", "push r15",
                "mov rdi, rsp",
                "mov esi, {v}",
                "cld",
                "sub rsp, 8",
                "call {h}",
                "add rsp, 8",
                "pop r15", "pop r14", "pop r13", "pop r12", "pop r11", "pop r10", "pop r9", "pop r8",
                "pop rbp", "pop rdi", "pop rsi", "pop rdx", "pop rcx", "pop rbx", "pop rax",
                "add rsp, 8",
                "iretq",
                v = const $vector,
                h = sym exception_handler,
            );
        }
    };
}

stub!(divide_error, 0, noerr);
stub!(breakpoint, 3, noerr);
stub!(invalid_opcode, 6, noerr);
stub!(stack_segment, 12, err);
stub!(general_protection, 13, err);
stub!(page_fault, 14, err);
stub!(x87_fp, 16, noerr);
stub!(alignment_check, 17, err);
stub!(simd_fp, 19, noerr);

fn name(vector: u64) -> &'static str {
    match vector {
        0 => "DIVIDE ERROR",
        3 => "BREAKPOINT",
        6 => "INVALID OPCODE",
        12 => "STACK SEGMENT FAULT",
        13 => "GENERAL PROTECTION FAULT",
        14 => "PAGE FAULT",
        16 => "X87 FP",
        17 => "ALIGNMENT CHECK",
        _ => "SIMD FP",
    }
}

fn halt() -> ! {
    loop {
        x86_64::instructions::hlt();
    }
}

extern "C" fn exception_handler(f: &mut ExcFrame, vector: u64) {
    let cr2 = if vector == 14 { x86_64::registers::control::Cr2::read_raw() } else { 0 };
    let user = f.cs & 3 == 3;
    let present = f.err & 1 != 0;

    // Página sob demanda (mmap/brk/pilha) de um programa: resolve e tenta de novo.
    if vector == 14 && crate::linux::handle_page_fault(cr2, present) {
        return;
    }

    if user {
        user_fault(f, vector, cr2, present);
    }

    // ---- dentro do kernel ----
    if vector == 3 {
        return; // int3 do kernel: ignorado
    }
    if vector == 14 && crate::linux::is_running() && cr2 < crate::linux::USER_END {
        // o kernel tocou memória inválida do programa numa syscall: mata o programa
        crate::linux::fault_kill(crate::linux::SIGSEGV, "falha de segmentação", Some(cr2), f.rip);
    }
    crate::serial_println!("[EXC] {} err={:#x} cr2={:#x}\n{:#x?}", name(vector), f.err, cr2, f);
    if vector == 14 {
        // Valores da pilha: ajudam a achar quem chamou (endereços de retorno).
        let sp = f.rsp as *const u64;
        for i in 0..48 {
            let v = unsafe { core::ptr::read_volatile(sp.add(i)) };
            crate::serial_println!("  [rsp+{:#x}] = {:#x}", i * 8, v);
        }
    }
    halt()
}

/// Falha num programa Linux: vira sinal. Se o programa tem handler, ele roda; senão o
/// programa morre (e só ele).
fn user_fault(f: &ExcFrame, vector: u64, cr2: u64, present: bool) -> ! {
    use crate::linux::signal::{SIGFPE, SIGILL, SIGSEGV, SIGTRAP};
    let (sig, code, addr, what) = match vector {
        0 => (SIGFPE, 1, f.rip, "divisão por zero"),         // FPE_INTDIV
        3 => (SIGTRAP, 1, f.rip, "breakpoint (int3)"),       // TRAP_BRKPT
        6 => (SIGILL, 2, f.rip, "instrução inválida"),        // ILL_ILLOPN
        14 => (SIGSEGV, if present { 2 } else { 1 }, cr2, "falha de segmentação"), // SEGV_ACCERR / MAPERR
        16 | 19 => (SIGFPE, 0, f.rip, "erro de ponto flutuante"),
        17 => (7, 1, 0, "acesso desalinhado"),                 // SIGBUS, BUS_ADRALN
        _ => (SIGSEGV, SI_KERNEL, 0, "proteção geral (GPF)"),
    };
    let mut info = SigInfo::new(sig, code);
    info.addr = addr;
    info.trapno = vector;
    crate::linux::signal::force(info, f.to_trap());
    // sem handler
    let shown = if vector == 14 { Some(cr2) } else { None };
    crate::linux::fault_kill(sig, what, shown, f.rip)
}

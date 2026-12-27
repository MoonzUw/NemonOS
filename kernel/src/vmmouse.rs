//! Mouse absoluto do VMware/QEMU ("vmmouse", porta 0x5658).
//!
//! Com ele o cursor do NemonOS acompanha exatamente o ponteiro do computador hospedeiro,
//! sem precisar "capturar" o mouse na janela do QEMU e sem travar nas bordas. Em PC real a
//! porta não existe: a detecção falha sem efeito colateral e o kernel usa o PS/2 normal.

use crate::interrupts::{self, Event};
use core::arch::asm;
use core::sync::atomic::{AtomicBool, Ordering};

const MAGIC: u32 = 0x564D_5868;
const PORT: u16 = 0x5658;
const CMD_GETVERSION: u32 = 10;
const CMD_DATA: u32 = 39;
const CMD_STATUS: u32 = 40;
const CMD_COMMAND: u32 = 41;
const ENABLE: u32 = 0x4541_4552;
const REQUEST_ABSOLUTE: u32 = 0x5342_4152;
const VERSION_ID: u32 = 0x3442_554A;

static ACTIVE: AtomicBool = AtomicBool::new(false);

/// Uma chamada só, devolvendo eax, ebx, ecx, edx.
fn call4(cmd: u32, arg: u32) -> (u32, u32, u32, u32) {
    let (a, c, d): (u32, u32, u32);
    let b: u64;
    unsafe {
        asm!(
            "xchg {tmp:r}, rbx",
            "in eax, dx",
            "xchg {tmp:r}, rbx",
            tmp = inout(reg) arg as u64 => b,
            inout("eax") MAGIC => a,
            inout("ecx") cmd => c,
            inout("edx") PORT as u32 => d,
            // o comando de dados pode devolver até 6 palavras: também em ESI e EDI
            out("esi") _,
            out("edi") _,
            options(nostack),
        );
    }
    (a, b as u32, c, d)
}

pub fn active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

/// Tenta ligar o modo absoluto. Devolve true se conseguiu.
pub fn init() -> bool {
    let (_, b, _, _) = call4(CMD_GETVERSION, !MAGIC);
    if b != MAGIC {
        return false;
    }
    call4(CMD_COMMAND, ENABLE);
    let status = call4(CMD_STATUS, 0).0;
    if status & 0xFFFF == 0 || status == 0xFFFF_0000 {
        return false;
    }
    if call4(CMD_DATA, 1).0 != VERSION_ID {
        return false;
    }
    call4(CMD_COMMAND, REQUEST_ABSOLUTE);
    ACTIVE.store(true, Ordering::Relaxed);
    interrupts::set_vmmouse(true);
    true
}

/// Lê os pacotes pendentes e coloca na fila de eventos do sistema.
pub fn poll() {
    if !active() {
        return;
    }
    for _ in 0..32 {
        let status = call4(CMD_STATUS, 0).0;
        if status == 0xFFFF_0000 {
            // erro do dispositivo: tenta religar; se não der, volta ao PS/2
            ACTIVE.store(false, Ordering::Relaxed);
            interrupts::set_vmmouse(false);
            if !init() {
                crate::serial_println!("[mouse] vmmouse parou, voltando ao PS/2");
            }
            return;
        }
        if status & 0xFFFF < 4 {
            return;
        }
        let (flags, x, y, z) = call4(CMD_DATA, 4);
        let mut buttons = 0u8;
        if flags & 0x20 != 0 {
            buttons |= 1;
        }
        if flags & 0x10 != 0 {
            buttons |= 2;
        }
        if flags & 0x08 != 0 {
            buttons |= 4;
        }
        interrupts::push_event(Event::MouseAbs { x: x as u16, y: y as u16, buttons, wheel: z as i8 });
    }
}

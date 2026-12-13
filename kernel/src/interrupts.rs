use alloc::collections::VecDeque;
use core::sync::atomic::{AtomicBool, Ordering};
use pic8259::ChainedPics;
use spin::Mutex;
use x86_64::instructions::port::Port;
use x86_64::structures::idt::{InterruptDescriptorTable, InterruptStackFrame, PageFaultErrorCode};

pub const PIC_1_OFFSET: u8 = 32;
pub const PIC_2_OFFSET: u8 = PIC_1_OFFSET + 8;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum KeyEvent {
    Char(u8),
    Backspace,
    Enter,
    Tab,
    Escape,
    Up,
    Down,
    PageUp,
    PageDown,
    ClearScreen,
}

pub static PICS: Mutex<ChainedPics> = Mutex::new(unsafe { ChainedPics::new(PIC_1_OFFSET, PIC_2_OFFSET) });
pub static KEY_QUEUE: Mutex<VecDeque<KeyEvent>> = Mutex::new(VecDeque::new());

static SHIFT_PRESSED: AtomicBool = AtomicBool::new(false);
static CTRL_PRESSED: AtomicBool = AtomicBool::new(false);
static EXTENDED_E0: AtomicBool = AtomicBool::new(false);

static IDT_READY: Mutex<bool> = Mutex::new(false);

#[derive(Debug, Clone, Copy)]
#[repr(u8)]
pub enum InterruptIndex {
    Timer = PIC_1_OFFSET,
    Keyboard = PIC_1_OFFSET + 1,
}

pub fn init() {
    let mut ready = IDT_READY.lock();
    if !*ready {
        let mut idt = alloc::boxed::Box::new(InterruptDescriptorTable::new());
        idt.breakpoint.set_handler_fn(breakpoint_handler);
        idt.general_protection_fault.set_handler_fn(gpf_handler);
        idt.page_fault.set_handler_fn(page_fault_handler);
        idt.double_fault.set_handler_fn(double_fault_handler);
        idt[InterruptIndex::Timer as u8].set_handler_fn(timer_interrupt_handler);
        idt[InterruptIndex::Keyboard as u8].set_handler_fn(keyboard_interrupt_handler);
        let static_idt: &'static InterruptDescriptorTable = alloc::boxed::Box::leak(idt);
        static_idt.load();
        *ready = true;
    }
    drop(ready);

    unsafe {
        let mut pics = PICS.lock();
        pics.initialize();
        // Somente IRQ1 (teclado) habilitada no PIC1; PIC2 totalmente mascarado.
        pics.write_masks(!0x02, 0xFF);
        let mut status_port = Port::<u8>::new(0x64);
        let mut data_port = Port::<u8>::new(0x60);
        if (status_port.read() & 0x01) != 0 {
            let _ = data_port.read();
        }
    }
    x86_64::instructions::interrupts::enable();
}

pub fn reboot() -> ! {
    unsafe {
        let mut cmd_port = Port::<u8>::new(0x64);
        cmd_port.write(0xFE);
    }
    loop {
        x86_64::instructions::hlt();
    }
}

extern "x86-interrupt" fn breakpoint_handler(_stack_frame: InterruptStackFrame) {}

extern "x86-interrupt" fn gpf_handler(stack_frame: InterruptStackFrame, error_code: u64) {
    crate::serial_println!("[EXC] GENERAL PROTECTION FAULT err={:#x}\n{:#?}", error_code, stack_frame);
    loop {
        x86_64::instructions::hlt();
    }
}

extern "x86-interrupt" fn page_fault_handler(stack_frame: InterruptStackFrame, error_code: PageFaultErrorCode) {
    crate::serial_println!("[EXC] PAGE FAULT err={:?}\n{:#?}", error_code, stack_frame);
    loop {
        x86_64::instructions::hlt();
    }
}

extern "x86-interrupt" fn double_fault_handler(stack_frame: InterruptStackFrame, error_code: u64) -> ! {
    crate::serial_println!("[EXC] DOUBLE FAULT err={:#x}\n{:#?}", error_code, stack_frame);
    loop {
        x86_64::instructions::hlt();
    }
}

extern "x86-interrupt" fn timer_interrupt_handler(_stack_frame: InterruptStackFrame) {
    unsafe {
        PICS.lock().notify_end_of_interrupt(InterruptIndex::Timer as u8);
    }
}

fn scancode_to_ascii(sc: u8, shift: bool) -> Option<u8> {
    let pick = |plain: u8, shifted: u8| Some(if shift { shifted } else { plain });
    let letter = |c: u8| Some(if shift { c.to_ascii_uppercase() } else { c });

    match sc {
        0x02..=0x0B => {
            let idx = (sc - 0x02) as usize;
            pick(b"1234567890"[idx], b"!@#$%^&*()"[idx])
        }
        0x0C => pick(b'-', b'_'),
        0x0D => pick(b'=', b'+'),
        0x10..=0x19 => letter(b"qwertyuiop"[(sc - 0x10) as usize]),
        0x1A => pick(b'[', b'{'),
        0x1B => pick(b']', b'}'),
        0x1E..=0x26 => letter(b"asdfghjkl"[(sc - 0x1E) as usize]),
        0x27 => pick(b';', b':'),
        0x28 => pick(b'\'', b'"'),
        0x29 => pick(b'`', b'~'),
        0x2B => pick(b'\\', b'|'),
        0x2C..=0x32 => letter(b"zxcvbnm"[(sc - 0x2C) as usize]),
        0x33 => pick(b',', b'<'),
        0x34 => pick(b'.', b'>'),
        0x35 => pick(b'/', b'?'),
        0x39 => Some(b' '),
        _ => None,
    }
}

fn handle_scancode(sc: u8) {
    if sc == 0xE0 {
        EXTENDED_E0.store(true, Ordering::Relaxed);
        return;
    }
    let is_e0 = EXTENDED_E0.swap(false, Ordering::Relaxed);

    let released = (sc & 0x80) != 0;
    let code = sc & 0x7F;

    // Shift esquerdo (0x2A) e direito (0x36). Com prefixo E0, 0x2A/0x36 são "fake shifts"
    // enviados junto com setas/Insert/Delete e devem ser ignorados.
    if !is_e0 && (code == 0x2A || code == 0x36) {
        SHIFT_PRESSED.store(!released, Ordering::Relaxed);
        return;
    }

    // Ctrl esquerdo (0x1D) ou direito (E0 0x1D)
    if code == 0x1D {
        CTRL_PRESSED.store(!released, Ordering::Relaxed);
        return;
    }

    if released {
        return;
    }

    let ev = if is_e0 {
        match code {
            0x48 => Some(KeyEvent::Up),
            0x50 => Some(KeyEvent::Down),
            0x49 => Some(KeyEvent::PageUp),
            0x51 => Some(KeyEvent::PageDown),
            0x1C => Some(KeyEvent::Enter), // Enter do teclado numérico
            _ => None,
        }
    } else {
        let ctrl = CTRL_PRESSED.load(Ordering::Relaxed);
        let shift = SHIFT_PRESSED.load(Ordering::Relaxed);
        if ctrl && code == 0x26 {
            Some(KeyEvent::ClearScreen) // Ctrl + L
        } else {
            match code {
                0x01 => Some(KeyEvent::Escape),
                0x0E => Some(KeyEvent::Backspace),
                0x1C => Some(KeyEvent::Enter),
                0x0F => Some(KeyEvent::Tab),
                _ => scancode_to_ascii(code, shift).map(KeyEvent::Char),
            }
        }
    };

    if let Some(event) = ev {
        KEY_QUEUE.lock().push_back(event);
    }
}

extern "x86-interrupt" fn keyboard_interrupt_handler(_stack_frame: InterruptStackFrame) {
    let sc = unsafe { Port::<u8>::new(0x60).read() };
    handle_scancode(sc);
    unsafe {
        PICS.lock().notify_end_of_interrupt(InterruptIndex::Keyboard as u8);
    }
}

pub fn pop_key() -> Option<KeyEvent> {
    x86_64::instructions::interrupts::without_interrupts(|| KEY_QUEUE.lock().pop_front())
}

/// Dorme até a próxima interrupção, sem perder uma tecla que chegue entre a
/// checagem da fila e o `hlt` (com `hlt` solto, essa tecla só seria processada
/// na interrupção seguinte).
pub fn wait_for_key() {
    x86_64::instructions::interrupts::disable();
    let empty = KEY_QUEUE.lock().is_empty();
    if empty {
        x86_64::instructions::interrupts::enable_and_hlt();
    } else {
        x86_64::instructions::interrupts::enable();
    }
}

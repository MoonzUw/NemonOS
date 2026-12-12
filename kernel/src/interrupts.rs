use alloc::collections::VecDeque;
use pic8259::ChainedPics;
use spin::Mutex;
use x86_64::instructions::port::Port;
use x86_64::structures::idt::{InterruptDescriptorTable, InterruptStackFrame, PageFaultErrorCode};

pub const PIC_1_OFFSET: u8 = 32;
pub const PIC_2_OFFSET: u8 = PIC_1_OFFSET + 8;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum KeyEvent {
    Char(u8),
    Backspace,
    Enter,
    Tab,
    Up,
    Down,
    PageUp,
    PageDown,
    ClearScreen,
}

pub static PICS: Mutex<ChainedPics> = Mutex::new(unsafe { ChainedPics::new(PIC_1_OFFSET, PIC_2_OFFSET) });
pub static KEY_QUEUE: Mutex<VecDeque<KeyEvent>> = Mutex::new(VecDeque::new());

static SHIFT_PRESSED: Mutex<bool> = Mutex::new(false);
static CTRL_PRESSED: Mutex<bool> = Mutex::new(false);
static EXTENDED_E0: Mutex<bool> = Mutex::new(false);

static IDT: Mutex<InterruptDescriptorTable> = Mutex::new(InterruptDescriptorTable::new());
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

extern "x86-interrupt" fn gpf_handler(_stack_frame: InterruptStackFrame, _error_code: u64) {
    loop {
        x86_64::instructions::hlt();
    }
}

extern "x86-interrupt" fn page_fault_handler(
    _stack_frame: InterruptStackFrame,
    _error_code: PageFaultErrorCode,
) {
    loop {
        x86_64::instructions::hlt();
    }
}

extern "x86-interrupt" fn double_fault_handler(_stack_frame: InterruptStackFrame, _error_code: u64) -> ! {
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
    match (sc, shift) {
        (0x02, false) => Some(b'1'), (0x02, true) => Some(b'!'),
(0x03, false) => Some(b'2'), (0x03, true) => Some(b'@'),
(0x04, false) => Some(b'3'), (0x04, true) => Some(b'#'),
(0x05, false) => Some(b'4'), (0x05, true) => Some(b'$'),
(0x06, false) => Some(b'5'), (0x06, true) => Some(b'%'),
(0x07, false) => Some(b'6'), (0x07, true) => Some(b'^'),
(0x08, false) => Some(b'7'), (0x08, true) => Some(b'&'),
(0x09, false) => Some(b'8'), (0x09, true) => Some(b'*'),
(0x0A, false) => Some(b'9'), (0x0A, true) => Some(b'('),
(0x0B, false) => Some(b'0'), (0x0B, true) => Some(b')'),
(0x0C, false) => Some(b'-'), (0x0C, true) => Some(b'_'),
(0x0D, false) => Some(b'='), (0x0D, true) => Some(b'+'),

(0x10, s) => Some(if s { b'Q' } else { b'q' }),
(0x11, s) => Some(if s { b'W' } else { b'w' }),
(0x12, s) => Some(if s { b'E' } else { b'e' }),
(0x13, s) => Some(if s { b'R' } else { b'r' }),
(0x14, s) => Some(if s { b'T' } else { b't' }),
(0x15, s) => Some(if s { b'Y' } else { b'y' }),
(0x16, s) => Some(if s { b'U' } else { b'u' }),
(0x17, s) => Some(if s { b'I' } else { b'i' }),
(0x18, s) => Some(if s { b'O' } else { b'o' }),
(0x19, s) => Some(if s { b'P' } else { b'p' }),

(0x1E, s) => Some(if s { b'A' } else { b'a' }),
(0x1F, s) => Some(if s { b'S' } else { b's' }),
(0x20, s) => Some(if s { b'D' } else { b'd' }),
(0x21, s) => Some(if s { b'F' } else { b'f' }),
(0x22, s) => Some(if s { b'G' } else { b'g' }),
(0x23, s) => Some(if s { b'H' } else { b'h' }),
(0x24, s) => Some(if s { b'J' } else { b'j' }),
(0x25, s) => Some(if s { b'K' } else { b'k' }),
(0x26, s) => Some(if s { b'L' } else { b'l' }),

(0x2C, s) => Some(if s { b'Z' } else { b'z' }),
(0x2D, s) => Some(if s { b'X' } else { b'x' }),
(0x2E, s) => Some(if s { b'C' } else { b'c' }),
(0x2F, s) => Some(if s { b'V' } else { b'v' }),
(0x30, s) => Some(if s { b'B' } else { b'b' }),
(0x31, s) => Some(if s { b'N' } else { b'n' }),
(0x32, s) => Some(if s { b'M' } else { b'm' }),

(0x33, false) => Some(b','), (0x33, true) => Some(b'<'),
(0x34, false) => Some(b'.'), (0x34, true) => Some(b'>'),
(0x35, false) => Some(b'/'), (0x35, true) => Some(b'?'),
(0x39, _) => Some(b' '),
_ => None,
}
}

extern "x86-interrupt" fn keyboard_interrupt_handler(_stack_frame: InterruptStackFrame) {
unsafe {
let mut port = Port::<u8>::new(0x60);
let sc = port.read();

if sc == 0xE0 {
*EXTENDED_E0.lock() = true;
PICS.lock().notify_end_of_interrupt(InterruptIndex::Keyboard as u8);
return;
}

let is_e0 = {
let mut ext = EXTENDED_E0.lock();
let v = *ext;
*ext = false;
v
};

let released = (sc & 0x80) != 0;
let code = sc & 0x7F;

// Shift esquerdo (0x2A) e direito (0x36)
if code == 0x2A || code == 0x36 {
*SHIFT_PRESSED.lock() = !released;
PICS.lock().notify_end_of_interrupt(InterruptIndex::Keyboard as u8);
return;
}

// Ctrl esquerdo (0x1D)
if code == 0x1D {
*CTRL_PRESSED.lock() = !released;
PICS.lock().notify_end_of_interrupt(InterruptIndex::Keyboard as u8);
return;
}

if !released {
let mut ev: Option<KeyEvent> = None;

if is_e0 {
ev = match code {
0x48 => Some(KeyEvent::Up),
0x50 => Some(KeyEvent::Down),
0x49 => Some(KeyEvent::PageUp),
0x51 => Some(KeyEvent::PageDown),
_ => None,
};
} else {
let ctrl = *CTRL_PRESSED.lock();
let shift = *SHIFT_PRESSED.lock();

if ctrl && code == 0x26 {
// Ctrl + L
ev = Some(KeyEvent::ClearScreen);
} else if code == 0x0E {
ev = Some(KeyEvent::Backspace);
} else if code == 0x1C {
ev = Some(KeyEvent::Enter);
} else if code == 0x0F {
ev = Some(KeyEvent::Tab);
} else if let Some(ch) = scancode_to_ascii(code, shift) {
ev = Some(KeyEvent::Char(ch));
}
}

if let Some(event) = ev {
x86_64::instructions::interrupts::without_interrupts(|| {
KEY_QUEUE.lock().push_back(event);
});
}
}

PICS.lock().notify_end_of_interrupt(InterruptIndex::Keyboard as u8);
}
}

pub fn pop_key() -> Option<KeyEvent> {
x86_64::instructions::interrupts::without_interrupts(|| KEY_QUEUE.lock().pop_front())
}

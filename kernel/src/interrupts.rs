use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use pic8259::ChainedPics;
use spin::Mutex;
use x86_64::instructions::port::Port;
use x86_64::structures::idt::{InterruptDescriptorTable, InterruptStackFrame, PageFaultErrorCode};

pub const PIC_1_OFFSET: u8 = 32;
pub const PIC_2_OFFSET: u8 = PIC_1_OFFSET + 8;

/// Frequência programada no PIT (IRQ0).
pub const TICK_HZ: u64 = 1000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum KeyEvent {
    /// Caractere em Latin-1 (inclui ç, á, ã, ...).
    Char(u8),
    Backspace,
    Enter,
    Tab,
    Escape,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Delete,
    /// Tecla Windows/Super ou Ctrl+Esc.
    Menu,
    /// Alt+F4
    CloseWindow,
    /// Alt+Tab
    SwitchWindow,
    /// Ctrl+S
    Save,
    /// Ctrl+L
    ClearScreen,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Event {
    Key(KeyEvent),
    /// Movimento relativo (y já invertido: positivo = para baixo) e botões (bit0 = esquerdo).
    Mouse { dx: i16, dy: i16, buttons: u8 },
}

// ---- Fila de eventos sem alocação -----------------------------------------
// A versão anterior usava VecDeque dentro da interrupção. Se a interrupção chegasse
// enquanto o código principal estava no meio de uma alocação, o handler tentava pegar
// o lock do alocador que já estava preso -> o sistema travava. Um anel fixo evita isso.

const QUEUE_CAP: usize = 256;

struct EventQueue {
    buf: [Event; QUEUE_CAP],
    head: usize,
    len: usize,
}

impl EventQueue {
    const fn new() -> Self {
        Self {
            buf: [Event::Key(KeyEvent::Escape); QUEUE_CAP],
            head: 0,
            len: 0,
        }
    }
    fn push(&mut self, ev: Event) {
        // Movimentos de mouse seguidos são somados para a fila não encher.
        if self.len > 0 {
            let last = (self.head + self.len - 1) % QUEUE_CAP;
            if let (Event::Mouse { dx, dy, buttons }, Event::Mouse { dx: ndx, dy: ndy, buttons: nb }) = (self.buf[last], ev) {
                if buttons == nb {
                    self.buf[last] = Event::Mouse {
                        dx: dx.saturating_add(ndx),
                        dy: dy.saturating_add(ndy),
                        buttons,
                    };
                    return;
                }
            }
        }
        if self.len == QUEUE_CAP {
            return; // cheia: descarta
        }
        self.buf[(self.head + self.len) % QUEUE_CAP] = ev;
        self.len += 1;
    }
    fn pop(&mut self) -> Option<Event> {
        if self.len == 0 {
            return None;
        }
        let ev = self.buf[self.head];
        self.head = (self.head + 1) % QUEUE_CAP;
        self.len -= 1;
        Some(ev)
    }
}

static QUEUE: Mutex<EventQueue> = Mutex::new(EventQueue::new());

// ---- Modo bruto de teclado (jogos) -------------------------------------------
// Com o modo ligado, o teclado entrega scancodes com "apertou/soltou" em vez de
// caracteres. O Doom precisa saber quando uma tecla é solta (para parar de andar).

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct RawKey {
    /// Scancode set 1 (sem o bit 7).
    pub code: u8,
    /// Veio com o prefixo E0 (setas, Ctrl direito, ...).
    pub ext: bool,
    pub pressed: bool,
}

const RAW_CAP: usize = 64;

struct RawQueue {
    buf: [RawKey; RAW_CAP],
    head: usize,
    len: usize,
}

static RAW_MODE: AtomicBool = AtomicBool::new(false);
static RAW_QUEUE: Mutex<RawQueue> = Mutex::new(RawQueue {
    buf: [RawKey { code: 0, ext: false, pressed: false }; RAW_CAP],
    head: 0,
    len: 0,
});

/// Liga/desliga o modo bruto. Ao mudar de modo a fila bruta é esvaziada.
pub fn set_raw_keys(on: bool) {
    if RAW_MODE.swap(on, Ordering::Relaxed) != on {
        x86_64::instructions::interrupts::without_interrupts(|| {
            let mut q = RAW_QUEUE.lock();
            q.head = 0;
            q.len = 0;
        });
        DEAD_KEY.store(0, Ordering::Relaxed);
    }
}

pub fn pop_raw_key() -> Option<RawKey> {
    x86_64::instructions::interrupts::without_interrupts(|| {
        let mut q = RAW_QUEUE.lock();
        if q.len == 0 {
            return None;
        }
        let k = q.buf[q.head];
        q.head = (q.head + 1) % RAW_CAP;
        q.len -= 1;
        Some(k)
    })
}

fn push_raw(k: RawKey) {
    let mut q = RAW_QUEUE.lock();
    if q.len == RAW_CAP {
        return;
    }
    let idx = (q.head + q.len) % RAW_CAP;
    q.buf[idx] = k;
    q.len += 1;
}

pub static PICS: Mutex<ChainedPics> = Mutex::new(unsafe { ChainedPics::new(PIC_1_OFFSET, PIC_2_OFFSET) });

pub static TICKS: AtomicU64 = AtomicU64::new(0);

static SHIFT: AtomicBool = AtomicBool::new(false);
static CTRL: AtomicBool = AtomicBool::new(false);
static ALT: AtomicBool = AtomicBool::new(false);
static ALTGR: AtomicBool = AtomicBool::new(false);
static CAPS: AtomicBool = AtomicBool::new(false);
static EXTENDED_E0: AtomicBool = AtomicBool::new(false);
/// Acento pendente do layout ABNT2 (0 = nenhum).
static DEAD_KEY: AtomicU8 = AtomicU8::new(0);
/// true = ABNT2 (padrão), false = US.
static LAYOUT_ABNT2: AtomicBool = AtomicBool::new(true);

static IDT_READY: Mutex<bool> = Mutex::new(false);

#[derive(Debug, Clone, Copy)]
#[repr(u8)]
pub enum InterruptIndex {
    Timer = PIC_1_OFFSET,
    Keyboard = PIC_1_OFFSET + 1,
    Mouse = PIC_2_OFFSET + 4, // IRQ12
}

pub fn set_layout_abnt2(abnt2: bool) {
    LAYOUT_ABNT2.store(abnt2, Ordering::Relaxed);
    DEAD_KEY.store(0, Ordering::Relaxed);
}

pub fn layout_is_abnt2() -> bool {
    LAYOUT_ABNT2.load(Ordering::Relaxed)
}

pub fn ticks() -> u64 {
    TICKS.load(Ordering::Relaxed)
}

pub fn init() {
    let mut ready = IDT_READY.lock();
    if !*ready {
        let mut idt = alloc::boxed::Box::new(InterruptDescriptorTable::new());
        idt.breakpoint.set_handler_fn(breakpoint_handler);
        idt.general_protection_fault.set_handler_fn(gpf_handler);
        idt.page_fault.set_handler_fn(page_fault_handler);
        unsafe {
            idt.double_fault.set_handler_fn(double_fault_handler).set_stack_index(crate::gdt::DOUBLE_FAULT_IST);
        }
        idt.divide_error.set_handler_fn(divide_error_handler);
        idt.invalid_opcode.set_handler_fn(invalid_opcode_handler);
        idt.x87_floating_point.set_handler_fn(x87_handler);
        idt.simd_floating_point.set_handler_fn(simd_handler);
        // O timer tem um stub próprio que salva todos os registradores: é ele que troca
        // de thread nos programas Linux (veja linux/sched.rs).
        unsafe {
            idt[InterruptIndex::Timer as u8].set_handler_addr(x86_64::VirtAddr::new(crate::linux::sched::timer_entry as *const () as u64));
        }
        idt[InterruptIndex::Keyboard as u8].set_handler_fn(keyboard_interrupt_handler);
        idt[InterruptIndex::Mouse as u8].set_handler_fn(mouse_interrupt_handler);
        let static_idt: &'static InterruptDescriptorTable = alloc::boxed::Box::leak(idt);
        static_idt.load();
        *ready = true;
    }
    drop(ready);

    unsafe {
        let mut pics = PICS.lock();
        pics.initialize();
        // PIC1: IRQ0 (timer), IRQ1 (teclado), IRQ2 (cascata). PIC2: IRQ12 (mouse).
        pics.write_masks(!0x07, !0x10);
    }
    init_pit();
    init_mouse();
    unsafe {
        // Descarta bytes pendentes do controlador.
        let mut status = Port::<u8>::new(0x64);
        let mut data = Port::<u8>::new(0x60);
        for _ in 0..16 {
            if status.read() & 0x01 == 0 {
                break;
            }
            let _ = data.read();
        }
    }
    x86_64::instructions::interrupts::enable();
}

fn init_pit() {
    let divisor = (1_193_182 / TICK_HZ) as u16;
    unsafe {
        Port::<u8>::new(0x43).write(0x36);
        let mut ch0 = Port::<u8>::new(0x40);
        ch0.write((divisor & 0xFF) as u8);
        ch0.write((divisor >> 8) as u8);
    }
}

// ---- Controlador PS/2 / mouse ---------------------------------------------

fn ps2_wait_write() {
    let mut status = Port::<u8>::new(0x64);
    for _ in 0..100_000 {
        if unsafe { status.read() } & 0x02 == 0 {
            return;
        }
        core::hint::spin_loop();
    }
}

fn ps2_wait_read() -> bool {
    let mut status = Port::<u8>::new(0x64);
    for _ in 0..100_000 {
        if unsafe { status.read() } & 0x01 != 0 {
            return true;
        }
        core::hint::spin_loop();
    }
    false
}

fn ps2_cmd(cmd: u8) {
    ps2_wait_write();
    unsafe { Port::<u8>::new(0x64).write(cmd) };
}

fn ps2_write_data(v: u8) {
    ps2_wait_write();
    unsafe { Port::<u8>::new(0x60).write(v) };
}

fn ps2_read_data() -> Option<u8> {
    if ps2_wait_read() { Some(unsafe { Port::<u8>::new(0x60).read() }) } else { None }
}

fn ps2_flush() {
    let mut status = Port::<u8>::new(0x64);
    let mut data = Port::<u8>::new(0x60);
    for _ in 0..64 {
        if unsafe { status.read() } & 0x01 == 0 {
            break;
        }
        let _ = unsafe { data.read() };
    }
}

/// Manda um byte ao mouse e espera o ACK (0xFA), descartando qualquer outro byte
/// (tecla ou movimento que chegou no meio).
fn mouse_write(v: u8) -> bool {
    ps2_cmd(0xD4);
    ps2_write_data(v);
    for _ in 0..8 {
        match ps2_read_data() {
            Some(0xFA) => return true,
            Some(_) => continue,
            None => return false,
        }
    }
    false
}

/// Inicializa o controlador PS/2 (teclado + mouse).
///
/// Antes o byte de configuração era lido sem desligar as portas: se uma tecla ou
/// movimento do mouse chegasse durante o boot, esse byte era lido no lugar da
/// configuração e gravado de volta, desligando as interrupções -> teclado e mouse
/// mortos até reiniciar.
fn init_mouse() {
    ps2_cmd(0xAD); // desliga teclado
    ps2_cmd(0xA7); // desliga mouse
    ps2_flush();

    ps2_cmd(0x20);
    let cfg = ps2_read_data().unwrap_or(0x47);
    // IRQ1 + IRQ12 ligadas, clocks ligados, tradução para set 1 ligada.
    let cfg = (cfg | 0x01 | 0x02 | 0x40) & !(0x10 | 0x20);
    ps2_cmd(0x60);
    ps2_write_data(cfg);

    ps2_cmd(0xAE); // liga teclado
    ps2_cmd(0xA8); // liga mouse
    if !mouse_write(0xF6) || !mouse_write(0xF4) {
        crate::serial_println!("[ps2] mouse não respondeu");
    }
    ps2_flush();
    *MOUSE_PACKET.lock() = ([0; 3], 0);
}

static MOUSE_PACKET: Mutex<([u8; 3], usize)> = Mutex::new(([0; 3], 0));

extern "x86-interrupt" fn mouse_interrupt_handler(_stack_frame: InterruptStackFrame) {
    let byte = unsafe { Port::<u8>::new(0x60).read() };
    {
        let mut st = MOUSE_PACKET.lock();
        let (ref mut pkt, ref mut idx) = *st;
        // O primeiro byte sempre tem o bit 3 ligado; se não tiver, ressincroniza.
        // 0xFA é um ACK atrasado do comando de inicialização (também tem o bit 3 ligado,
        // e antes desalinhava o primeiro pacote, fazendo o cursor "perder" movimento).
        if *idx == 0 && (byte & 0x08 == 0 || byte == 0xFA) {
            // ignora
        } else {
            pkt[*idx] = byte;
            *idx += 1;
            if *idx == 3 {
                *idx = 0;
                let b0 = pkt[0];
                if b0 & 0xC0 == 0 {
                    let mut dx = pkt[1] as i16;
                    let mut dy = pkt[2] as i16;
                    if b0 & 0x10 != 0 {
                        dx -= 256;
                    }
                    if b0 & 0x20 != 0 {
                        dy -= 256;
                    }
                    QUEUE.lock().push(Event::Mouse { dx, dy: -dy, buttons: b0 & 0x07 });
                }
            }
        }
    }
    unsafe {
        PICS.lock().notify_end_of_interrupt(InterruptIndex::Mouse as u8);
    }
}

// ---- Exceções ---------------------------------------------------------------

pub fn reboot() -> ! {
    crate::serial_println!("[sys] reiniciando");
    unsafe {
        Port::<u8>::new(0x64).write(0xFE);
    }
    loop {
        x86_64::instructions::hlt();
    }
}

/// Desliga a máquina (QEMU/Bochs). Se não funcionar, só para a CPU.
pub fn shutdown() -> ! {
    crate::serial_println!("[sys] desligando");
    unsafe {
        Port::<u16>::new(0x604).write(0x2000); // QEMU (q35/piix com ACPI)
        Port::<u16>::new(0xB004).write(0x2000); // QEMU antigo / Bochs
    }
    x86_64::instructions::interrupts::disable();
    loop {
        x86_64::instructions::hlt();
    }
}

/// A exceção veio de um programa Linux rodando em ring 3?
fn from_user(f: &InterruptStackFrame) -> bool {
    f.code_segment.0 & 3 == 3
}

/// Exceção no programa do usuário: mata só o programa, não o sistema.
fn user_fault(f: &InterruptStackFrame, sig: i32, what: &str) {
    if from_user(f) {
        crate::linux::fault_kill(sig, what, None, f.instruction_pointer.as_u64());
    }
}

extern "x86-interrupt" fn breakpoint_handler(stack_frame: InterruptStackFrame) {
    user_fault(&stack_frame, crate::linux::SIGTRAP, "breakpoint (int3)");
}

extern "x86-interrupt" fn divide_error_handler(stack_frame: InterruptStackFrame) {
    user_fault(&stack_frame, crate::linux::SIGFPE, "divisão por zero");
    crate::serial_println!("[EXC] DIVIDE ERROR\n{:#?}", stack_frame);
    loop {
        x86_64::instructions::hlt();
    }
}

extern "x86-interrupt" fn invalid_opcode_handler(stack_frame: InterruptStackFrame) {
    user_fault(&stack_frame, crate::linux::SIGILL, "instrução inválida");
    crate::serial_println!("[EXC] INVALID OPCODE\n{:#?}", stack_frame);
    loop {
        x86_64::instructions::hlt();
    }
}

extern "x86-interrupt" fn x87_handler(stack_frame: InterruptStackFrame) {
    user_fault(&stack_frame, crate::linux::SIGFPE, "erro de ponto flutuante (x87)");
}

extern "x86-interrupt" fn simd_handler(stack_frame: InterruptStackFrame) {
    user_fault(&stack_frame, crate::linux::SIGFPE, "erro de ponto flutuante (SSE)");
    loop {
        x86_64::instructions::hlt();
    }
}

extern "x86-interrupt" fn gpf_handler(stack_frame: InterruptStackFrame, error_code: u64) {
    user_fault(&stack_frame, crate::linux::SIGSEGV, "proteção geral (GPF)");
    crate::serial_println!("[EXC] GENERAL PROTECTION FAULT err={:#x}\n{:#?}", error_code, stack_frame);
    loop {
        x86_64::instructions::hlt();
    }
}

extern "x86-interrupt" fn page_fault_handler(stack_frame: InterruptStackFrame, error_code: PageFaultErrorCode) {
    let cr2 = x86_64::registers::control::Cr2::read_raw();
    // Programa Linux: página sob demanda (mmap/brk/pilha) ou acesso inválido.
    let present = error_code.contains(PageFaultErrorCode::PROTECTION_VIOLATION);
    if crate::linux::handle_page_fault(cr2, present) {
        return;
    }
    if from_user(&stack_frame) || (crate::linux::is_running() && cr2 < crate::linux::USER_END) {
        crate::linux::fault_kill(crate::linux::SIGSEGV, "falha de segmentação", Some(cr2), stack_frame.instruction_pointer.as_u64());
    }
    crate::serial_println!("[EXC] PAGE FAULT err={:?} cr2={:#x} rip={:#x}", error_code, cr2, stack_frame.instruction_pointer.as_u64());
    // Valores da pilha: ajudam a achar quem chamou (endereços de retorno).
    let sp = stack_frame.stack_pointer.as_u64() as *const u64;
    for i in 0..48 {
        let v = unsafe { core::ptr::read_volatile(sp.add(i)) };
        crate::serial_println!("  [rsp+{:#x}] = {:#x}", i * 8, v);
    }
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

/// Chamado pelo stub `timer_entry` com todos os registradores salvos em `frame`.
pub extern "C" fn timer_tick(frame: &mut crate::linux::sched::TrapFrame) {
    TICKS.fetch_add(1, Ordering::Relaxed);
    unsafe {
        PICS.lock().notify_end_of_interrupt(InterruptIndex::Timer as u8);
    }
    // Programa Linux em ring 3: Ctrl+C, sleeps vencidos e troca de thread.
    if frame.cs & 3 == 3 {
        crate::linux::sched::on_timer_user(frame);
    }
}

// ---- Teclado ------------------------------------------------------------------

const DEAD_ACUTE: u8 = 1;
const DEAD_GRAVE: u8 = 2;
const DEAD_TILDE: u8 = 3;
const DEAD_CIRC: u8 = 4;
const DEAD_DIAER: u8 = 5;

enum Key {
    Ch(u8),
    Dead(u8),
}

fn dead_spacing(kind: u8) -> u8 {
    match kind {
        DEAD_ACUTE => 0xB4, // ´
        DEAD_GRAVE => b'`',
        DEAD_TILDE => b'~',
        DEAD_CIRC => b'^',
        _ => 0xA8, // ¨
    }
}

/// Compõe acento + letra em Latin-1 (á, ã, ê, ü, ...).
fn compose(kind: u8, c: u8) -> Option<u8> {
    let (lower, upper): (&[u8], &[u8]) = match kind {
        DEAD_ACUTE => (b"aeiouy", &[0xE1, 0xE9, 0xED, 0xF3, 0xFA, 0xFD]),
        DEAD_GRAVE => (b"aeiou", &[0xE0, 0xE8, 0xEC, 0xF2, 0xF9]),
        DEAD_CIRC => (b"aeiou", &[0xE2, 0xEA, 0xEE, 0xF4, 0xFB]),
        DEAD_TILDE => (b"aon", &[0xE3, 0xF5, 0xF1]),
        _ => (b"aeiouy", &[0xE4, 0xEB, 0xEF, 0xF6, 0xFC, 0xFF]),
    };
    let lc = c.to_ascii_lowercase();
    let pos = lower.iter().position(|&x| x == lc)?;
    let out = upper[pos];
    if c.is_ascii_uppercase() {
        // Em Latin-1 a maiúscula fica 0x20 abaixo (exceto ÿ, que não tem maiúscula aqui).
        if out == 0xFF { None } else { Some(out - 0x20) }
    } else {
        Some(out)
    }
}

fn letter(c: u8, shift: bool) -> Option<Key> {
    let upper = shift ^ CAPS.load(Ordering::Relaxed);
    Some(Key::Ch(if upper { c.to_ascii_uppercase() } else { c }))
}

fn map_us(sc: u8, shift: bool) -> Option<Key> {
    let pick = |plain: u8, shifted: u8| Some(Key::Ch(if shift { shifted } else { plain }));
    match sc {
        0x02..=0x0B => {
            let i = (sc - 0x02) as usize;
            pick(b"1234567890"[i], b"!@#$%^&*()"[i])
        }
        0x0C => pick(b'-', b'_'),
        0x0D => pick(b'=', b'+'),
        0x10..=0x19 => letter(b"qwertyuiop"[(sc - 0x10) as usize], shift),
        0x1A => pick(b'[', b'{'),
        0x1B => pick(b']', b'}'),
        0x1E..=0x26 => letter(b"asdfghjkl"[(sc - 0x1E) as usize], shift),
        0x27 => pick(b';', b':'),
        0x28 => pick(b'\'', b'"'),
        0x29 => pick(b'`', b'~'),
        0x2B => pick(b'\\', b'|'),
        0x2C..=0x32 => letter(b"zxcvbnm"[(sc - 0x2C) as usize], shift),
        0x33 => pick(b',', b'<'),
        0x34 => pick(b'.', b'>'),
        0x35 => pick(b'/', b'?'),
        0x39 => Some(Key::Ch(b' ')),
        _ => None,
    }
}

fn map_abnt2(sc: u8, shift: bool) -> Option<Key> {
    let pick = |plain: u8, shifted: u8| Some(Key::Ch(if shift { shifted } else { plain }));
    if ALTGR.load(Ordering::Relaxed) {
        return match sc {
            0x10 => Some(Key::Ch(b'/')),
            0x11 => Some(Key::Ch(b'?')),
            _ => None,
        };
    }
    match sc {
        0x07 if shift => Some(Key::Dead(DEAD_DIAER)),
        0x02..=0x0B => {
            let i = (sc - 0x02) as usize;
            pick(b"1234567890"[i], b"!@#$%^&*()"[i])
        }
        0x0C => pick(b'-', b'_'),
        0x0D => pick(b'=', b'+'),
        0x10..=0x19 => letter(b"qwertyuiop"[(sc - 0x10) as usize], shift),
        0x1A => Some(Key::Dead(if shift { DEAD_GRAVE } else { DEAD_ACUTE })),
        0x1B => pick(b'[', b'{'),
        0x1E..=0x26 => letter(b"asdfghjkl"[(sc - 0x1E) as usize], shift),
        0x27 => {
            let upper = shift ^ CAPS.load(Ordering::Relaxed);
            Some(Key::Ch(if upper { 0xC7 } else { 0xE7 })) // Ç / ç
        }
        0x28 => Some(Key::Dead(if shift { DEAD_CIRC } else { DEAD_TILDE })),
        0x29 => pick(b'\'', b'"'),
        0x2B => pick(b']', b'}'),
        0x2C..=0x32 => letter(b"zxcvbnm"[(sc - 0x2C) as usize], shift),
        0x33 => pick(b',', b'<'),
        0x34 => pick(b'.', b'>'),
        0x35 => pick(b';', b':'),
        0x39 => Some(Key::Ch(b' ')),
        0x56 => pick(b'\\', b'|'),
        0x73 => pick(b'/', b'?'),
        _ => None,
    }
}

fn push_key(ev: KeyEvent) {
    QUEUE.lock().push(Event::Key(ev));
}

fn emit_char(c: u8) {
    let pending = DEAD_KEY.swap(0, Ordering::Relaxed);
    if pending != 0 {
        if let Some(composed) = compose(pending, c) {
            push_key(KeyEvent::Char(composed));
            return;
        }
        push_key(KeyEvent::Char(dead_spacing(pending)));
        if c == b' ' {
            return; // acento + espaço = só o acento
        }
    }
    push_key(KeyEvent::Char(c));
}

fn handle_scancode(sc: u8) {
    if sc == 0xE0 {
        EXTENDED_E0.store(true, Ordering::Relaxed);
        return;
    }
    let is_e0 = EXTENDED_E0.swap(false, Ordering::Relaxed);
    let released = (sc & 0x80) != 0;
    let code = sc & 0x7F;

    if RAW_MODE.load(Ordering::Relaxed) {
        // Os modificadores continuam sendo acompanhados para não ficarem "presos"
        // quando o modo bruto for desligado.
        match (is_e0, code) {
            (false, 0x2A) | (false, 0x36) => SHIFT.store(!released, Ordering::Relaxed),
            (_, 0x1D) => CTRL.store(!released, Ordering::Relaxed),
            (false, 0x38) => ALT.store(!released, Ordering::Relaxed),
            (true, 0x38) => ALTGR.store(!released, Ordering::Relaxed),
            _ => {}
        }
        if is_e0 && (code == 0x2A || code == 0x36) {
            return; // "fake shift" do Print Screen/Insert etc.
        }
        // Atalhos do sistema que continuam valendo dentro do jogo:
        // Alt+F4 fecha a janela, Alt+Tab troca de janela, tecla Windows abre o menu.
        if !released && !is_e0 && code == 0x3E && ALT.load(Ordering::Relaxed) {
            push_key(KeyEvent::CloseWindow);
            return;
        }
        if !released && !is_e0 && code == 0x0F && ALT.load(Ordering::Relaxed) {
            push_key(KeyEvent::SwitchWindow);
            return;
        }
        if !released && is_e0 && (code == 0x5B || code == 0x5C) {
            push_key(KeyEvent::Menu);
            return;
        }
        push_raw(RawKey { code, ext: is_e0, pressed: !released });
        return;
    }

    // Shift esquerdo/direito. Com E0 são "fake shifts" e são ignorados.
    if !is_e0 && (code == 0x2A || code == 0x36) {
        SHIFT.store(!released, Ordering::Relaxed);
        return;
    }
    if code == 0x1D {
        CTRL.store(!released, Ordering::Relaxed);
        return;
    }
    if code == 0x38 {
        if is_e0 {
            ALTGR.store(!released, Ordering::Relaxed);
        } else {
            ALT.store(!released, Ordering::Relaxed);
        }
        return;
    }
    if released {
        return;
    }
    if !is_e0 && code == 0x3A {
        CAPS.fetch_xor(true, Ordering::Relaxed);
        return;
    }

    let ctrl = CTRL.load(Ordering::Relaxed);
    let alt = ALT.load(Ordering::Relaxed);
    let shift = SHIFT.load(Ordering::Relaxed);

    if is_e0 {
        let ev = match code {
            0x48 => Some(KeyEvent::Up),
            0x50 => Some(KeyEvent::Down),
            0x4B => Some(KeyEvent::Left),
            0x4D => Some(KeyEvent::Right),
            0x47 => Some(KeyEvent::Home),
            0x4F => Some(KeyEvent::End),
            0x49 => Some(KeyEvent::PageUp),
            0x51 => Some(KeyEvent::PageDown),
            0x53 => Some(KeyEvent::Delete),
            0x1C => Some(KeyEvent::Enter),
            0x5B | 0x5C => Some(KeyEvent::Menu),
            0x35 => {
                emit_char(b'/');
                None
            }
            _ => None,
        };
        if let Some(ev) = ev {
            push_key(ev);
        }
        return;
    }

    let special = match code {
        0x01 if ctrl => Some(KeyEvent::Menu),
        0x01 => Some(KeyEvent::Escape),
        0x0E => Some(KeyEvent::Backspace),
        0x1C => Some(KeyEvent::Enter),
        0x0F if alt => Some(KeyEvent::SwitchWindow),
        0x0F => Some(KeyEvent::Tab),
        0x3E if alt => Some(KeyEvent::CloseWindow),
        0x1F if ctrl => Some(KeyEvent::Save),
        0x26 if ctrl => Some(KeyEvent::ClearScreen),
        _ => None,
    };
    if let Some(ev) = special {
        DEAD_KEY.store(0, Ordering::Relaxed);
        push_key(ev);
        return;
    }
    if ctrl && !is_e0 && code == 0x2E {
        // Ctrl+C: interrompe o programa Linux em execução
        crate::linux::request_kill();
        return;
    }
    if ctrl || alt {
        return;
    }

    // Teclado numérico (com Num Lock ligado, que é o padrão do QEMU/BIOS).
    let keypad = match code {
        0x47 => Some(b'7'),
        0x48 => Some(b'8'),
        0x49 => Some(b'9'),
        0x4A => Some(b'-'),
        0x4B => Some(b'4'),
        0x4C => Some(b'5'),
        0x4D => Some(b'6'),
        0x4E => Some(b'+'),
        0x4F => Some(b'1'),
        0x50 => Some(b'2'),
        0x51 => Some(b'3'),
        0x52 => Some(b'0'),
        0x53 => Some(if LAYOUT_ABNT2.load(Ordering::Relaxed) { b',' } else { b'.' }),
        0x37 => Some(b'*'),
        0x7E => Some(b'.'), // ponto extra do teclado numérico ABNT2
        _ => None,
    };
    if let Some(c) = keypad {
        emit_char(c);
        return;
    }

    let key = if LAYOUT_ABNT2.load(Ordering::Relaxed) { map_abnt2(code, shift) } else { map_us(code, shift) };
    match key {
        Some(Key::Ch(c)) => emit_char(c),
        Some(Key::Dead(kind)) => {
            let prev = DEAD_KEY.swap(kind, Ordering::Relaxed);
            if prev != 0 {
                // dois acentos seguidos: o primeiro sai sozinho
                push_key(KeyEvent::Char(dead_spacing(prev)));
                if prev == kind {
                    DEAD_KEY.store(0, Ordering::Relaxed);
                    push_key(KeyEvent::Char(dead_spacing(kind)));
                }
            }
        }
        None => {}
    }
}

extern "x86-interrupt" fn keyboard_interrupt_handler(_stack_frame: InterruptStackFrame) {
    let sc = unsafe { Port::<u8>::new(0x60).read() };
    handle_scancode(sc);
    unsafe {
        PICS.lock().notify_end_of_interrupt(InterruptIndex::Keyboard as u8);
    }
}

pub fn pop_event() -> Option<Event> {
    x86_64::instructions::interrupts::without_interrupts(|| QUEUE.lock().pop())
}

/// Dorme até a próxima interrupção (tecla, mouse ou timer) sem perder um evento que
/// chegue entre a checagem da fila e o `hlt`.
pub fn wait_for_event() {
    x86_64::instructions::interrupts::disable();
    let empty = QUEUE.lock().len == 0;
    if empty {
        x86_64::instructions::interrupts::enable_and_hlt();
    } else {
        x86_64::instructions::interrupts::enable();
    }
}

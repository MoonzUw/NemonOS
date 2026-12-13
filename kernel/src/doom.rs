//! Doom dentro do NemonOS.
//!
//! O jogo é o doomgeneric (C, GPL-2) compilado pelo `build.rs` junto com uma libc mínima
//! (`kernel/doom/libc`). Este módulo é a "cola": entrega ao jogo memória, tempo, teclado e o
//! WAD embutido, e deixa o resto do sistema pegar o quadro pronto para desenhar na janela.
//!
//! Regras importantes:
//! - O Doom roda em uma única "thread": o laço principal do kernel chama `tick()` uma vez por
//!   quadro enquanto a janela do Doom está em foco. Sem foco ele fica pausado (e o relógio do
//!   jogo também, para não acumular tempo).
//! - Quando o jogo chama `exit()` (menu Quit, erro fatal) voltamos para cá por um longjmp e a
//!   memória do jogo é liberada. O Doom guarda estado em variáveis globais, então ele só roda
//!   uma vez por boot.

use crate::interrupts;
use alloc::alloc::{Layout, alloc, dealloc};
use alloc::string::String;
use alloc::vec::Vec;
use core::ffi::{c_char, c_int};
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use spin::Mutex;

/// Resolução interna do Doom.
pub const W: usize = 320;
pub const H: usize = 200;

/// doom1.wad (shareware 1.9, distribuição livre) embutido no kernel.
static WAD: &[u8] = include_bytes!("../doom/doom1.wad");

// ---- Funções em C (kernel/doom) -------------------------------------------------

unsafe extern "C" {
    static DG_ScreenBuffer: *const u32;
    fn nm_doom_create(argc: c_int, argv: *const *const c_char) -> c_int;
    fn nm_doom_tick() -> c_int;
    fn nm_free_all();
    fn nm_doom_error() -> *const c_char;
}

// ---- Estado ------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    /// Ainda não foi aberto.
    Off,
    /// Janela aberta, esperando a primeira tela para começar a carregar.
    Loading,
    Running,
    /// O jogo saiu (código de saída do `exit`).
    Exited(i32),
}

const S_OFF: u8 = 0;
const S_LOADING: u8 = 1;
const S_RUNNING: u8 = 2;
const S_EXITED: u8 = 3;

static STATE: AtomicU8 = AtomicU8::new(S_OFF);
static EXIT_CODE: AtomicU32 = AtomicU32::new(0);
static FRAME_READY: AtomicBool = AtomicBool::new(false);
static ACTIVE: AtomicBool = AtomicBool::new(false);
/// Milissegundos em que o jogo ficou pausado (descontados do relógio dele).
static PAUSED_MS: AtomicU64 = AtomicU64::new(0);
static PAUSE_STARTED: AtomicU64 = AtomicU64::new(0);
static ERROR_TEXT: Mutex<String> = Mutex::new(String::new());

pub fn state() -> State {
    match STATE.load(Ordering::Relaxed) {
        S_OFF => State::Off,
        S_LOADING => State::Loading,
        S_RUNNING => State::Running,
        _ => State::Exited(EXIT_CODE.load(Ordering::Relaxed) as i32),
    }
}

pub fn is_loading() -> bool {
    STATE.load(Ordering::Relaxed) == S_LOADING
}

pub fn is_running() -> bool {
    STATE.load(Ordering::Relaxed) == S_RUNNING
}

/// Mensagem de erro do jogo (a última coisa escrita em stderr).
pub fn error_text() -> String {
    ERROR_TEXT.lock().clone()
}

/// Marca que a janela abriu. O carregamento de verdade começa em `start()`.
pub fn begin_loading() {
    if STATE.load(Ordering::Relaxed) == S_OFF {
        STATE.store(S_LOADING, Ordering::Relaxed);
    }
}

fn real_ms() -> u64 {
    interrupts::ticks() * 1000 / interrupts::TICK_HZ
}

/// Carrega o jogo (leva alguns segundos). Bloqueia até a primeira tela estar pronta.
pub fn start() {
    if STATE.load(Ordering::Relaxed) != S_LOADING {
        return;
    }
    crate::serial_println!("[doom] iniciando ({} bytes de WAD)", WAD.len());
    PAUSED_MS.store(0, Ordering::Relaxed);
    PAUSE_STARTED.store(0, Ordering::Relaxed);
    ACTIVE.store(true, Ordering::Relaxed);
    interrupts::set_raw_keys(true);

    // argumentos de linha de comando do Doom (strings C terminadas em NUL)
    let args: [&[u8]; 6] = [b"doom\0", b"-iwad\0", b"doom1.wad\0", b"-mb\0", b"8\0", b"-nosound\0"];
    // O Doom guarda o ponteiro do argv para sempre: o vetor precisa continuar vivo.
    let argv: &'static [*const c_char] = alloc::boxed::Box::leak(
        args.iter().map(|a| a.as_ptr() as *const c_char).collect::<Vec<_>>().into_boxed_slice(),
    );
    STATE.store(S_RUNNING, Ordering::Relaxed);
    let r = unsafe { nm_doom_create(argv.len() as c_int, argv.as_ptr()) };
    if r != 0 {
        finish(r - 2);
    } else {
        crate::serial_println!("[doom] pronto");
    }
}

/// Roda um quadro do jogo. Devolve true se há um quadro novo para mostrar.
pub fn tick() -> bool {
    if !is_running() {
        return false;
    }
    FRAME_READY.store(false, Ordering::Relaxed);
    let r = unsafe { nm_doom_tick() };
    if r != 0 {
        finish(r - 2);
        return true;
    }
    FRAME_READY.swap(false, Ordering::Relaxed)
}

/// Conta quadros e escreve na serial a cada ~10 s (útil para medir o desempenho).
fn count_fps() {
    static FRAMES: AtomicU32 = AtomicU32::new(0);
    static SINCE: AtomicU64 = AtomicU64::new(0);
    let n = FRAMES.fetch_add(1, Ordering::Relaxed) + 1;
    let now = real_ms();
    let since = SINCE.load(Ordering::Relaxed);
    if since == 0 {
        SINCE.store(now.max(1), Ordering::Relaxed);
    } else if now - since >= 10_000 {
        crate::serial_println!("[doom] {} quadros em {} ms", n, now - since);
        FRAMES.store(0, Ordering::Relaxed);
        SINCE.store(now, Ordering::Relaxed);
    }
}

fn finish(code: i32) {
    let msg = unsafe {
        let p = nm_doom_error();
        if p.is_null() {
            String::new()
        } else {
            let mut v = Vec::new();
            let mut i = 0;
            while *p.add(i) != 0 && i < 255 {
                v.push(*p.add(i) as u8);
                i += 1;
            }
            String::from_utf8_lossy(&v).into_owned()
        }
    };
    // pega só a última linha escrita
    let last = msg.trim_end().lines().last().unwrap_or("").trim();
    *ERROR_TEXT.lock() = String::from(if code == 0 { "" } else { last });
    crate::serial_println!("[doom] saiu com codigo {} {}", code, last);
    interrupts::set_raw_keys(false);
    ACTIVE.store(false, Ordering::Relaxed);
    unsafe { nm_free_all() };
    EXIT_CODE.store(code as u32, Ordering::Relaxed);
    STATE.store(S_EXITED, Ordering::Relaxed);
}

/// Quadro atual (320x200, 0x00RRGGBB), se houver.
pub fn frame() -> Option<&'static [u32]> {
    if !is_running() {
        return None;
    }
    let p = unsafe { DG_ScreenBuffer };
    if p.is_null() {
        return None;
    }
    Some(unsafe { core::slice::from_raw_parts(p, W * H) })
}

/// Chamado todo laço: `active` = janela do Doom em foco. Cuida da pausa e do teclado.
pub fn set_active(active: bool) {
    if !is_running() {
        return;
    }
    let was = ACTIVE.swap(active, Ordering::Relaxed);
    if was == active {
        return;
    }
    let now = real_ms();
    if active {
        let p = PAUSE_STARTED.swap(0, Ordering::Relaxed);
        if p != 0 {
            PAUSED_MS.fetch_add(now.saturating_sub(p), Ordering::Relaxed);
        }
        interrupts::set_raw_keys(true);
    } else {
        PAUSE_STARTED.store(now.max(1), Ordering::Relaxed);
        interrupts::set_raw_keys(false);
        release_all_keys();
    }
}

// ---- Teclado -------------------------------------------------------------------------

static HELD: Mutex<[bool; 256]> = Mutex::new([false; 256]);
static PENDING_UP: Mutex<Vec<u8>> = Mutex::new(Vec::new());

fn release_all_keys() {
    let mut held = HELD.lock();
    let mut pend = PENDING_UP.lock();
    for (k, h) in held.iter_mut().enumerate() {
        if *h {
            pend.push(k as u8);
            *h = false;
        }
    }
}

const K_RIGHT: u8 = 0xae;
const K_LEFT: u8 = 0xac;
const K_UP: u8 = 0xad;
const K_DOWN: u8 = 0xaf;
const K_STRAFE_L: u8 = 0xa0;
const K_STRAFE_R: u8 = 0xa1;
const K_USE: u8 = 0xa2;
const K_FIRE: u8 = 0xa3;
const K_ESC: u8 = 27;
const K_ENTER: u8 = 13;
const K_TAB: u8 = 9;
const K_BACKSPACE: u8 = 0x7f;
const K_RSHIFT: u8 = 0x80 + 0x36;
const K_RALT: u8 = 0x80 + 0x38;

/// Scancode (set 1) -> código de tecla do Doom (0 = ignorar).
fn doom_key(code: u8, ext: bool) -> u8 {
    if ext {
        return match code {
            0x48 => K_UP,
            0x50 => K_DOWN,
            0x4B => K_LEFT,
            0x4D => K_RIGHT,
            0x1D => K_FIRE,   // Ctrl direito
            0x38 => K_RALT,   // AltGr
            0x1C => K_ENTER,  // Enter do teclado numérico
            0x35 => b'/',
            0x47 => 0x80 + 0x47, // Home
            0x4F => 0x80 + 0x4F, // End
            0x49 => 0x80 + 0x49, // PageUp
            0x51 => 0x80 + 0x51, // PageDown
            0x53 => 0x80 + 0x53, // Delete
            _ => 0,
        };
    }
    match code {
        0x01 => K_ESC,
        0x02..=0x0A => b'1' + (code - 0x02),
        0x0B => b'0',
        0x0C => b'-',
        0x0D => b'=',
        0x0E => K_BACKSPACE,
        0x0F => K_TAB,
        0x10 => b'q',
        0x11 => b'w',
        0x12 => b'e',
        0x13 => b'r',
        0x14 => b't',
        0x15 => b'y',
        0x16 => b'u',
        0x17 => b'i',
        0x18 => b'o',
        0x19 => b'p',
        0x1A => b'[',
        0x1B => b']',
        0x1C => K_ENTER,
        0x1D => K_FIRE,
        0x1E => b'a',
        0x1F => b's',
        0x20 => b'd',
        0x21 => b'f',
        0x22 => b'g',
        0x23 => b'h',
        0x24 => b'j',
        0x25 => b'k',
        0x26 => b'l',
        0x27 => b';',
        0x28 => b'\'',
        0x29 => b'`',
        0x2A | 0x36 => K_RSHIFT,
        0x2B => b'\\',
        0x2C => b'z',
        0x2D => b'x',
        0x2E => b'c',
        0x2F => b'v',
        0x30 => b'b',
        0x31 => b'n',
        0x32 => b'm',
        0x33 => K_STRAFE_L, // ,
        0x34 => K_STRAFE_R, // .
        0x35 => b'/',
        0x38 => K_RALT,
        0x39 => K_USE, // espaço
        0x3A => 0x80 + 0x3A,
        0x3B..=0x44 => 0x80 + code, // F1..F10
        0x57 => 0x80 + 0x57,        // F11
        0x58 => 0x80 + 0x58,        // F12
        // teclado numérico
        0x47 => K_UP,
        0x48 => K_UP,
        0x49 => 0x80 + 0x49,
        0x4A => b'-',
        0x4B => K_LEFT,
        0x4C => b'5',
        0x4D => K_RIGHT,
        0x4E => b'=',
        0x4F => 0x80 + 0x4F,
        0x50 => K_DOWN,
        0x51 => 0x80 + 0x51,
        0x52 => 0,
        _ => 0,
    }
}

// ---- Funções que o doomgeneric exige (DG_*) --------------------------------------------

#[unsafe(no_mangle)]
pub extern "C" fn DG_Init() {}

#[unsafe(no_mangle)]
pub extern "C" fn DG_DrawFrame() {
    FRAME_READY.store(true, Ordering::Relaxed);
    count_fps();
}

#[unsafe(no_mangle)]
pub extern "C" fn DG_SleepMs(ms: u32) {
    sleep_ms(ms);
}

#[unsafe(no_mangle)]
pub extern "C" fn DG_GetTicksMs() -> u32 {
    let paused_now = {
        let p = PAUSE_STARTED.load(Ordering::Relaxed);
        if p != 0 { real_ms().saturating_sub(p) } else { 0 }
    };
    real_ms().wrapping_sub(PAUSED_MS.load(Ordering::Relaxed)).wrapping_sub(paused_now) as u32
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn DG_GetKey(pressed: *mut c_int, key: *mut u8) -> c_int {
    loop {
        // primeiro as "soltadas" sintéticas (perdeu o foco com teclas apertadas)
        let synthetic = PENDING_UP.lock().pop();
        let (k, down) = if let Some(k) = synthetic {
            (k, false)
        } else if let Some(ev) = interrupts::pop_raw_key() {
            (doom_key(ev.code, ev.ext), ev.pressed)
        } else {
            return 0;
        };
        if k == 0 {
            continue;
        }
        HELD.lock()[k as usize] = down;
        unsafe {
            *pressed = down as c_int;
            *key = k;
        }
        return 1;
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn DG_SetWindowTitle(_title: *const c_char) {}

// ---- Ganchos da libc (kernel/doom/libc/libc.c) --------------------------------------------

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nm_log(s: *const u8, n: usize) {
    let bytes = unsafe { core::slice::from_raw_parts(s, n) };
    let mut port = crate::serial::COM1.lock();
    for &b in bytes {
        if b == b'\n' {
            port.send_byte(b'\r');
        }
        port.send_byte(b);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nm_alloc(n: usize) -> *mut u8 {
    match Layout::from_size_align(n.max(1), 16) {
        Ok(l) => unsafe { alloc(l) },
        Err(_) => core::ptr::null_mut(),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nm_dealloc(p: *mut u8, n: usize) {
    if let Ok(l) = Layout::from_size_align(n.max(1), 16) {
        unsafe { dealloc(p, l) };
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nm_wad() -> *const u8 {
    WAD.as_ptr()
}

#[unsafe(no_mangle)]
pub extern "C" fn nm_wad_len() -> usize {
    WAD.len()
}

#[unsafe(no_mangle)]
pub extern "C" fn nm_sleep_ms(ms: u32) {
    sleep_ms(ms);
}

fn sleep_ms(ms: u32) {
    let deadline = real_ms() + ms as u64;
    while real_ms() < deadline {
        x86_64::instructions::interrupts::enable_and_hlt();
    }
}

#![feature(abi_x86_interrupt)]
#![no_std]
#![no_main]

extern crate alloc;

mod allocator;
mod audio;
mod disk;
mod doom;
mod exceptions;
mod font_data;
mod fs;
mod gdt;
mod gfx;
mod interrupts;
mod linux;
mod mem;
mod memory;
mod net;
mod pci;
mod rtc;
mod serial;
mod video;
mod vmmouse;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use bootloader_api::BootInfo;
use bootloader_api::config::{BootloaderConfig, Mapping};
use core::cell::Cell;
use core::panic::PanicInfo;
use gfx::{CHAR_H, CHAR_W, Canvas, Color, Rect, rgb};
use interrupts::{Event, KeyEvent};

pub static BOOTLOADER_CONFIG: BootloaderConfig = {
    let mut config = BootloaderConfig::new_default();
    // O Doom (C) usa bem mais pilha que o resto do kernel.
    config.kernel_stack_size = 1024 * 1024;
    // Toda a memória física mapeada no kernel: necessário para montar as tabelas de
    // páginas dos programas Linux e para o DMA dos drivers.
    config.mappings.physical_memory = Some(Mapping::Dynamic);
    config
};

bootloader_api::entry_point!(kernel_main, config = &BOOTLOADER_CONFIG);

const VERSION: &str = "0.5.0";

// ---------------------------------------------------------------------------
// Tema
// ---------------------------------------------------------------------------

const ACCENT: Color = rgb(0x7c, 0x5c, 0xff);
const WIN_BG: Color = rgb(0xfb, 0xfb, 0xfd);
const TITLE_FOCUS: Color = rgb(0xec, 0xee, 0xf4);
const TITLE_BLUR: Color = rgb(0xf6, 0xf7, 0xfa);
const TEXT: Color = rgb(0x1f, 0x23, 0x28);
const MUTED: Color = rgb(0x6e, 0x77, 0x81);
const BORDER: Color = rgb(0xd8, 0xdc, 0xe4);
const PANEL: Color = rgb(0xf3, 0xf4, 0xf8);

const T_OK: Color = rgb(0x1a, 0x7f, 0x37);
const T_ERR: Color = rgb(0xcf, 0x22, 0x2e);
const T_WARN: Color = rgb(0x9a, 0x67, 0x00);
const T_INFO: Color = rgb(0x09, 0x69, 0xda);

const TASKBAR_H: i32 = 48;
const TITLE_H: i32 = 36;
const WIN_RAD: i32 = 10;

// ---------------------------------------------------------------------------
// Apps e janelas
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum App {
    Terminal,
    Files,
    Notes,
    About,
    Setup,
    Doom,
}

const APPS: [App; 6] = [App::Terminal, App::Files, App::Notes, App::Doom, App::About, App::Setup];

impl App {
    fn name(self) -> &'static str {
        match self {
            App::Terminal => "Terminal",
            App::Files => "Arquivos",
            App::Notes => "Notas",
            App::About => "Sobre",
            App::Setup => "Instalar",
            App::Doom => "Doom",
        }
    }
    fn subtitle(self) -> &'static str {
        match self {
            App::Terminal => "Linha de comando",
            App::Files => "Seus arquivos (NMONFS1)",
            App::Notes => "Editor de texto",
            App::About => "Informações do sistema",
            App::Setup => "Instalar no disco",
            App::Doom => "Jogo clássico (shareware)",
        }
    }
    fn size(self) -> (i32, i32) {
        match self {
            App::Terminal => (720, 440),
            App::Files => (680, 420),
            App::Notes => (600, 420),
            App::About => (480, 552),
            App::Setup => (540, 380),
            // 640x480 de jogo (4:3) + borda e barra de título
            App::Doom => (642, TITLE_H + 481),
        }
    }
    fn from_name(s: &str) -> Option<App> {
        match s {
            "terminal" | "shell" => Some(App::Terminal),
            "arquivos" | "files" => Some(App::Files),
            "notas" | "notes" => Some(App::Notes),
            "sobre" | "about" | "sysinfo" => Some(App::About),
            "instalar" | "setup" => Some(App::Setup),
            "doom" | "jogo" => Some(App::Doom),
            _ => None,
        }
    }
}

struct Window {
    id: u32,
    app: App,
    rect: Rect,
    minimized: bool,
    /// Retângulo antes de maximizar.
    saved: Option<Rect>,
}

struct LogEntry {
    text: String,
    color: Color,
}

const MAX_LOGS: usize = 300;
const MAX_HISTORY: usize = 32;
const MAX_LINE: usize = 512;
const MAX_NOTE: usize = 2048;

#[derive(Clone, Copy, PartialEq, Eq)]
enum MenuItem {
    App(App),
    Reboot,
    Shutdown,
}

const MENU_ITEMS: [MenuItem; 8] = [
    MenuItem::App(App::Terminal),
    MenuItem::App(App::Files),
    MenuItem::App(App::Notes),
    MenuItem::App(App::Doom),
    MenuItem::App(App::About),
    MenuItem::App(App::Setup),
    MenuItem::Reboot,
    MenuItem::Shutdown,
];

struct Os {
    w: i32,
    h: i32,
    wins: Vec<Window>, // ordem de abertura (barra de tarefas)
    z: Vec<u32>,       // ids, de baixo para cima
    next_id: u32,

    start_open: bool,
    start_sel: usize,
    icon_sel: Option<usize>,

    mouse_x: i32,
    mouse_y: i32,
    buttons: u8,
    drag: Option<(u32, i32, i32)>,
    last_click: (u64, i32, i32),

    // Terminal
    term_line: String,
    term_logs: Vec<LogEntry>,
    history: Vec<String>,
    hist_idx: Option<usize>,
    scroll: usize,
    /// Rolagem máxima calculada no último desenho (para PgUp não "passar do topo").
    term_max_scroll: Cell<usize>,

    // Arquivos
    file_sel: usize,
    files_msg: String,

    // Notas
    note_name: String,
    note_text: String,
    note_dirty: bool,
    note_msg: String,
    note_scroll: usize,
    note_max_scroll: Cell<usize>,

    // Instalador
    setup_step: u8,
    setup_status: String,

    clock: rtc::DateTime,

    /// A placa de vídeo deixa trocar a resolução?
    can_switch: bool,
    /// Resolução pedida pelo usuário (índice em `video::MODES`), aplicada no laço principal.
    want_mode: Option<usize>,
}

// ---------------------------------------------------------------------------
// Utilidades
// ---------------------------------------------------------------------------

fn text_w(s: &str) -> i32 {
    s.chars().count() as i32 * CHAR_W
}

/// Corta o texto para caber em `max_px`, terminando com "...".
fn ellipsize(s: &str, max_px: i32) -> String {
    let max = (max_px / CHAR_W).max(0) as usize;
    let n = s.chars().count();
    if n <= max {
        return String::from(s);
    }
    if max <= 3 {
        return s.chars().take(max).collect();
    }
    let mut out: String = s.chars().take(max - 3).collect();
    out.push_str("...");
    out
}

/// Quebra o texto em linhas de até `cols` caracteres (respeitando '\n' e espaços).
fn wrap(text: &str, cols: usize) -> Vec<String> {
    let cols = cols.max(1);
    let mut out = Vec::new();
    for para in text.split('\n') {
        let chars: Vec<char> = para.chars().collect();
        if chars.is_empty() {
            out.push(String::new());
            continue;
        }
        let mut i = 0;
        while i < chars.len() {
            let end = (i + cols).min(chars.len());
            let mut cut = end;
            if end < chars.len() {
                if let Some(p) = chars[i..end].iter().rposition(|&c| c == ' ') {
                    if p > 0 {
                        cut = i + p + 1;
                    }
                }
            }
            out.push(chars[i..cut].iter().collect());
            i = cut;
        }
    }
    out
}

fn split_first_arg(rest: &str) -> (&str, &str) {
    let trimmed = rest.trim_start();
    match trimmed.find(' ') {
        Some(idx) => (&trimmed[..idx], trimmed[idx + 1..].trim_start()),
        None => (trimmed, ""),
    }
}

fn parse_u32_dec(s: &str) -> Option<u32> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    let mut acc: u32 = 0;
    for b in t.bytes() {
        if !b.is_ascii_digit() {
            return None;
        }
        acc = acc.checked_mul(10)?.checked_add((b - b'0') as u32)?;
    }
    Some(acc)
}

fn fmt_size(n: usize) -> String {
    if n < 1024 { format!("{} B", n) } else { format!("{}.{} KB", n / 1024, (n % 1024) * 10 / 1024) }
}

/// Instalação compartilhada entre o app Instalar e o comando `install`.
fn install_system() -> Result<usize, &'static str> {
    fs::write("versao.txt", "NemonOS 0.3.0 x86_64")?;
    fs::write("leia-me.txt", "Bem-vindo ao NemonOS!\nUse o Notas para editar arquivos e Ctrl+S para salvar no disco.")?;
    disk::write_sector_ascii(63, "NEMONOS_INSTALLED_V1")?;
    fs::save_to_disk()
}

// ---------------------------------------------------------------------------
// Ícones
// ---------------------------------------------------------------------------

fn draw_logo(cv: &mut Canvas, x: i32, y: i32, s: i32) {
    cv.round_vgradient(Rect::new(x, y, s, s), s / 4, rgb(0x9b, 0x6b, 0xff), rgb(0x3b, 0x82, 0xf6));
    let scale = (s / 18).max(1);
    let gx = x + (s - 8 * scale) / 2;
    let gy = y + (s - 16 * scale) / 2 + scale;
    cv.char_scaled(gx, gy, 'N', 0xffffff, scale);
}

fn draw_icon(cv: &mut Canvas, app: App, x: i32, y: i32, s: i32) {
    let rad = s / 4;
    match app {
        App::Terminal => {
            cv.round_vgradient(Rect::new(x, y, s, s), rad, rgb(0x4a, 0x50, 0x72), rgb(0x23, 0x26, 0x3a));
            if s >= 40 {
                cv.text_scaled(x + (s - 32) / 2, y + (s - 32) / 2 + 1, ">_", rgb(0x7e, 0xe7, 0x87), 2);
            } else {
                cv.text_ex(x + (s - 16) / 2, y + (s - 16) / 2 + 1, ">_", rgb(0x7e, 0xe7, 0x87), true);
            }
        }
        App::Files => {
            cv.round_rect(Rect::new(x + s / 12, y + s * 3 / 16, s * 5 / 12, s / 4), s / 12, rgb(0xe0, 0x9a, 0x14));
            cv.round_vgradient(Rect::new(x + s / 12, y + s * 5 / 16, s * 10 / 12, s * 9 / 16), s / 10, rgb(0xff, 0xd9, 0x66), rgb(0xf3, 0xae, 0x2f));
            cv.blend(Rect::new(x + s / 12 + 2, y + s * 5 / 16 + 1, s * 10 / 12 - 4, 1), 0xffffff, 120);
        }
        App::Notes => {
            let paper = Rect::new(x + s / 8, y + s / 16, s * 3 / 4, s * 7 / 8);
            cv.round_rect(paper, s / 10, 0xffffff);
            cv.round_outline(paper, s / 10, 0x000000, 50);
            let band_h = s / 5;
            cv.set_clip(Rect::new(paper.x, paper.y, paper.w, band_h));
            cv.round_rect(paper, s / 10, rgb(0xff, 0xc8, 0x3d));
            cv.reset_clip();
            let lh = (s / 24).max(1);
            for i in 0..3 {
                cv.fill(Rect::new(x + s / 4, y + s * 6 / 16 + i * s * 3 / 16, s / 2, lh), rgb(0xb0, 0xb7, 0xc3));
            }
        }
        App::About => {
            let r = s / 2 - 1;
            cv.circle(x + s / 2, y + s / 2, r, rgb(0x3b, 0x82, 0xf6));
            cv.circle(x + s / 2, y + s / 2 - r / 3, r * 2 / 3, rgb(0x5a, 0x98, 0xf8));
            cv.circle(x + s / 2, y + s / 2 + r / 6, r * 3 / 4, rgb(0x3b, 0x82, 0xf6));
            let scale = if s >= 40 { 2 } else { 1 };
            cv.char_scaled(x + (s - 8 * scale) / 2, y + (s - 16 * scale) / 2 + scale, 'i', 0xffffff, scale);
        }
        App::Doom => {
            cv.round_vgradient(Rect::new(x, y, s, s), rad, rgb(0xd9, 0x48, 0x2b), rgb(0x4a, 0x0d, 0x0a));
            let scale = if s >= 40 { 3 } else { (s / 16).max(1) };
            cv.char_scaled(x + (s - 8 * scale) / 2, y + (s - 16 * scale) / 2 + scale, 'D', rgb(0xff, 0xd2, 0x6a), scale);
        }
        App::Setup => {
            cv.round_vgradient(Rect::new(x, y, s, s), rad, rgb(0x34, 0xd3, 0x99), rgb(0x05, 0x96, 0x69));
            let cx = x + s / 2;
            let bw = (s / 8).max(2);
            cv.fill(Rect::new(cx - bw / 2, y + s / 5, bw, s * 3 / 10), 0xffffff);
            let th = (s / 5).max(3);
            let ty = y + s / 2;
            for row in 0..th {
                let half = th - row;
                cv.fill(Rect::new(cx - half, ty + row, half * 2, 1), 0xffffff);
            }
            cv.fill(Rect::new(x + s / 4, y + s * 3 / 4, s / 2, (s / 12).max(2)), 0xffffff);
        }
    }
}

// ---------------------------------------------------------------------------
// Layout (compartilhado entre desenho e cliques)
// ---------------------------------------------------------------------------

const ICON_CELL_W: i32 = 96;
const ICON_CELL_H: i32 = 90;

fn desktop_icon_rect(i: usize) -> Rect {
    Rect::new(20, 20 + i as i32 * (ICON_CELL_H + 8), ICON_CELL_W, ICON_CELL_H)
}

fn title_buttons(r: Rect) -> [Rect; 3] {
    // [minimizar, maximizar, fechar]
    let cy = r.y + TITLE_H / 2;
    [
        Rect::new(r.x + r.w - 72, cy - 10, 20, 20),
        Rect::new(r.x + r.w - 48, cy - 10, 20, 20),
        Rect::new(r.x + r.w - 24, cy - 10, 20, 20),
    ]
}

fn content_rect(r: Rect) -> Rect {
    Rect::new(r.x + 1, r.y + TITLE_H, r.w - 2, r.h - TITLE_H - 1)
}

impl Os {
    /// O botão da barra de tarefas `i` cabe antes do indicador de teclado?
    fn pill_visible(&self, i: usize) -> bool {
        let p = self.pill_rect(i);
        p.x + p.w <= self.layout_rect().x - 8
    }
    fn taskbar_rect(&self) -> Rect {
        Rect::new(0, self.h - TASKBAR_H, self.w, TASKBAR_H)
    }
    fn start_button_rect(&self) -> Rect {
        Rect::new(8, self.h - TASKBAR_H + 6, 36, 36)
    }
    fn pill_rect(&self, i: usize) -> Rect {
        Rect::new(56 + i as i32 * 168, self.h - TASKBAR_H + 6, 160, 36)
    }
    fn layout_rect(&self) -> Rect {
        Rect::new(self.w - 150, self.h - TASKBAR_H + 12, 52, 24)
    }
    fn start_menu_rect(&self) -> Rect {
        let h = 72 + MENU_ITEMS.len() as i32 * 42 + 14;
        Rect::new(8, self.h - TASKBAR_H - 8 - h, 320, h)
    }
    fn menu_item_rect(&self, i: usize) -> Rect {
        let m = self.start_menu_rect();
        let extra = if i >= 6 { 10 } else { 0 };
        Rect::new(m.x + 8, m.y + 72 + i as i32 * 42 + extra, m.w - 16, 40)
    }
    fn setup_button_rect(&self, r: Rect) -> Rect {
        let c = content_rect(r);
        Rect::new(c.x + c.w - 150, c.y + c.h - 54, 130, 36)
    }
    /// Botões de resolução do app Sobre.
    fn mode_button_rect(&self, r: Rect, i: usize) -> Rect {
        let c = content_rect(r);
        let w = (c.w - 48 - 16) / 3;
        Rect::new(c.x + 24 + i as i32 * (w + 8), c.y + 464, w, 32)
    }
    fn files_row_rect(&self, r: Rect, i: usize) -> Rect {
        let c = content_rect(r);
        Rect::new(c.x + 8, c.y + 40 + i as i32 * 30, c.w * 45 / 100 - 8, 28)
    }
}

// ---------------------------------------------------------------------------
// Estado e janelas
// ---------------------------------------------------------------------------

impl Os {
    fn new(w: i32, h: i32) -> Self {
        let mut os = Os {
            w,
            h,
            wins: Vec::new(),
            z: Vec::new(),
            next_id: 1,
            start_open: false,
            start_sel: 0,
            icon_sel: None,
            mouse_x: w / 2,
            mouse_y: h / 2,
            buttons: 0,
            drag: None,
            last_click: (0, -100, -100),
            term_line: String::new(),
            term_logs: Vec::new(),
            history: Vec::new(),
            hist_idx: None,
            scroll: 0,
            term_max_scroll: Cell::new(0),
            file_sel: 0,
            files_msg: String::new(),
            note_name: String::from("notas.txt"),
            note_text: String::new(),
            note_dirty: false,
            note_msg: String::new(),
            note_scroll: 0,
            note_max_scroll: Cell::new(0),
            setup_step: 0,
            setup_status: String::from("Pronto para instalar no disco ATA (primary slave)."),
            clock: rtc::now(),
            can_switch: false,
            want_mode: None,
        };
        os.log(format!("NemonOS {} - kernel Rust x86_64", VERSION), T_INFO);
        os.log(String::from("Digite 'help' para ver os comandos."), MUTED);
        os
    }

    fn log(&mut self, text: String, color: Color) {
        self.term_logs.push(LogEntry { text, color });
        if self.term_logs.len() > MAX_LOGS {
            let excess = self.term_logs.len() - MAX_LOGS;
            self.term_logs.drain(..excess);
        }
    }

    fn win_index(&self, id: u32) -> Option<usize> {
        self.wins.iter().position(|w| w.id == id)
    }

    /// Janela com foco: a mais alta que não está minimizada.
    fn focused(&self) -> Option<usize> {
        self.z.iter().rev().filter_map(|&id| self.win_index(id)).find(|&i| !self.wins[i].minimized)
    }

    fn focus(&mut self, id: u32) {
        self.z.retain(|&z| z != id);
        self.z.push(id);
        if let Some(i) = self.win_index(id) {
            self.wins[i].minimized = false;
        }
    }

    fn open(&mut self, app: App) {
        self.start_open = false;
        if let Some(i) = self.wins.iter().position(|w| w.app == app) {
            let id = self.wins[i].id;
            self.focus(id);
            return;
        }
        let (mut ww, mut wh) = app.size();
        if matches!(app, App::Terminal | App::Files | App::Notes) {
            // 100% em 720 linhas, 125% em 1080, 150% em 1440
            let pct = 100 + (self.h - 720).max(0) * 50 / 720;
            ww = ww * pct / 100;
            wh = wh * pct / 100;
        }
        ww = ww.min(self.w - 40);
        wh = wh.min(self.h - TASKBAR_H - 40);
        let n = self.wins.len() as i32;
        let x = ((self.w - ww) / 2 + n * 28 - 40).clamp(0, (self.w - ww).max(0));
        let y = ((self.h - TASKBAR_H - wh) / 2 + n * 28 - 30).clamp(0, (self.h - TASKBAR_H - wh).max(0));
        let id = self.next_id;
        self.next_id += 1;
        self.wins.push(Window {
            id,
            app,
            rect: Rect::new(x, y, ww, wh),
            minimized: false,
            saved: None,
        });
        self.z.push(id);
        if app == App::Files {
            self.file_sel = 0;
        }
        if app == App::Doom {
            doom::begin_loading();
        }
        serial_println!("[ui] abriu {}", app.name());
    }

    fn close(&mut self, id: u32) {
        self.wins.retain(|w| w.id != id);
        self.z.retain(|&z| z != id);
        if self.drag.map(|d| d.0) == Some(id) {
            self.drag = None;
        }
    }

    fn toggle_maximize(&mut self, i: usize) {
        let full = Rect::new(0, 0, self.w, self.h - TASKBAR_H);
        let win = &mut self.wins[i];
        match win.saved.take() {
            Some(prev) => win.rect = prev,
            None => {
                win.saved = Some(win.rect);
                win.rect = full;
            }
        }
    }

    /// Adapta o estado a uma nova resolução: nenhuma janela pode ficar fora da tela.
    fn resize_screen(&mut self, w: i32, h: i32) {
        let (old_w, old_h) = (self.w, self.h);
        self.w = w;
        self.h = h;
        self.mouse_x = (self.mouse_x * w / old_w).clamp(0, w - 1);
        self.mouse_y = (self.mouse_y * h / old_h).clamp(0, h - 1);
        self.drag = None;
        let area_h = h - TASKBAR_H;
        let old_area_h = old_h - TASKBAR_H;
        // mantém a janela na mesma posição relativa
        let fit = |r: Rect| {
            let (rw, rh) = (r.w.min(w), r.h.min(area_h));
            let x = if old_w > r.w { r.x * (w - rw) / (old_w - r.w) } else { 0 };
            let y = if old_area_h > r.h { r.y * (area_h - rh) / (old_area_h - r.h) } else { 0 };
            Rect::new(x.clamp(0, w - rw), y.clamp(0, area_h - rh), rw, rh)
        };
        for win in &mut self.wins {
            match win.saved {
                Some(prev) => {
                    win.saved = Some(fit(prev));
                    win.rect = Rect::new(0, 0, w, area_h);
                }
                None => win.rect = fit(win.rect),
            }
        }
    }

    fn cycle_windows(&mut self) {
        let visible: Vec<u32> = self.z.iter().copied().filter(|&id| self.win_index(id).is_some()).collect();
        if let Some(&bottom) = visible.first() {
            self.focus(bottom);
        }
    }
}

// ---------------------------------------------------------------------------
// Desenho
// ---------------------------------------------------------------------------

impl Os {
    fn render(&self, cv: &mut Canvas, wall: &Canvas) {
        cv.copy_from(wall);
        self.draw_desktop_icons(cv);
        let focused = self.focused();
        for &id in &self.z {
            if let Some(i) = self.win_index(id) {
                if !self.wins[i].minimized {
                    self.draw_window(cv, i, Some(i) == focused);
                }
            }
        }
        self.draw_taskbar(cv, focused);
        if self.start_open {
            self.draw_start_menu(cv);
        }
    }

    fn draw_desktop_icons(&self, cv: &mut Canvas) {
        for (i, &app) in APPS.iter().enumerate() {
            let r = desktop_icon_rect(i);
            if self.icon_sel == Some(i) {
                cv.round_rect_blend(r, 10, 0xffffff, 55);
                cv.round_outline(r, 10, 0xffffff, 90);
            }
            draw_icon(cv, app, r.x + (r.w - 48) / 2, r.y + 10, 48);
            let label = app.name();
            cv.text_shadow(r.x + (r.w - text_w(label)) / 2, r.y + 64, label, 0xffffff);
        }
    }

    fn draw_window(&self, cv: &mut Canvas, i: usize, focused: bool) {
        let win = &self.wins[i];
        let r = win.rect;
        let rad = if win.saved.is_some() { 0 } else { WIN_RAD };
        cv.shadow(r, rad, if focused { 16 } else { 8 });
        let corner_l = cv.save_rect(Rect::new(r.x, r.y + r.h - rad, rad, rad));
        let corner_r = cv.save_rect(Rect::new(r.x + r.w - rad, r.y + r.h - rad, rad, rad));
        cv.round_rect(r, rad, WIN_BG);

        // barra de título
        cv.set_clip(Rect::new(r.x, r.y, r.w, TITLE_H));
        cv.round_rect(r, rad, if focused { TITLE_FOCUS } else { TITLE_BLUR });
        cv.reset_clip();
        cv.hline(r.x, r.y + TITLE_H - 1, r.w, BORDER);
        draw_icon(cv, win.app, r.x + 10, r.y + 9, 18);
        let title = if win.app == App::Notes {
            format!("Notas - {}{}", self.note_name, if self.note_dirty { " *" } else { "" })
        } else {
            String::from(win.app.name())
        };
        let title = ellipsize(&title, r.w - 120);
        cv.text_bold(r.x + 36, r.y + (TITLE_H - CHAR_H) / 2, &title, if focused { TEXT } else { MUTED });

        let [bmin, bmax, bclose] = title_buttons(r);
        let (cmin, cmax, cclose) = if focused {
            (rgb(0xfe, 0xbc, 0x2e), rgb(0x28, 0xc8, 0x40), rgb(0xff, 0x5f, 0x57))
        } else {
            (rgb(0xd0, 0xd3, 0xd9), rgb(0xd0, 0xd3, 0xd9), rgb(0xd0, 0xd3, 0xd9))
        };
        let center = |b: Rect| (b.x + b.w / 2, b.y + b.h / 2);
        let (x, y) = center(bmin);
        cv.circle(x, y, 7, cmin);
        cv.hline(x - 3, y, 7, rgb(0x8a, 0x5a, 0x10));
        let (x, y) = center(bmax);
        cv.circle(x, y, 7, cmax);
        cv.round_outline(Rect::new(x - 3, y - 3, 7, 7), 1, rgb(0x0b, 0x5b, 0x1f), 255);
        let (x, y) = center(bclose);
        cv.circle(x, y, 7, cclose);
        for d in -3..=3 {
            cv.put(x + d, y + d, rgb(0x8c, 0x1a, 0x14));
            cv.put(x + d, y - d, rgb(0x8c, 0x1a, 0x14));
        }

        let c = content_rect(r);
        cv.set_clip(c);
        match win.app {
            App::Terminal => self.draw_terminal(cv, c, focused),
            App::Files => self.draw_files(cv, r),
            App::Notes => self.draw_notes(cv, c, focused),
            App::About => self.draw_about(cv, r),
            App::Setup => self.draw_setup(cv, r),
            App::Doom => self.draw_doom(cv, c, focused),
        }
        cv.reset_clip();
        if rad > 0 {
            cv.restore_bottom_corners(r, rad, &corner_l, &corner_r);
        }
        cv.round_outline(r, rad.max(1), 0x000000, if focused { 60 } else { 35 });
    }

    /// Área onde o quadro do Doom aparece dentro do conteúdo da janela (mantém 4:3).
    fn doom_dest(c: Rect) -> Rect {
        let mut w = c.w;
        let mut h = c.w * 3 / 4;
        if h > c.h {
            h = c.h;
            w = h * 4 / 3;
        }
        Rect::new(c.x + (c.w - w) / 2, c.y + (c.h - h) / 2, w, h)
    }

    /// Conteúdo da janela do Doom, se ela é a janela em foco (para o desenho rápido).
    fn doom_focus_content(&self) -> Option<Rect> {
        let i = self.focused()?;
        (self.wins[i].app == App::Doom).then(|| content_rect(self.wins[i].rect))
    }

    fn draw_doom(&self, cv: &mut Canvas, c: Rect, focused: bool) {
        cv.fill(c, 0x000000);
        let cx = |t: &str| c.x + (c.w - text_w(t)) / 2;
        match doom::state() {
            doom::State::Off | doom::State::Loading => {
                cv.text_bold(cx("Carregando Doom..."), c.y + c.h / 2 - 30, "Carregando Doom...", 0xffd26a);
                let t = "Isso leva alguns segundos.";
                cv.text(cx(t), c.y + c.h / 2 - 4, t, 0xb0b0b0);
            }
            doom::State::Running => {
                if let Some(fr) = doom::frame() {
                    let dst = Self::doom_dest(c);
                    cv.blit_scaled(dst, fr, doom::W, doom::H);
                    if !focused {
                        cv.blend(dst, 0x000000, 120);
                        let t = "Pausado - clique na janela para continuar";
                        cv.text_shadow(cx(t), c.y + c.h / 2 - 8, t, 0xffffff);
                    }
                }
            }
            doom::State::Exited(code) => {
                let t = if code == 0 { "O jogo foi encerrado." } else { "O Doom parou com um erro." };
                cv.text_bold(cx(t), c.y + c.h / 2 - 40, t, 0xffd26a);
                let err = doom::error_text();
                if !err.is_empty() {
                    let e = ellipsize(&err, c.w - 40);
                    cv.text(c.x + (c.w - text_w(&e)) / 2, c.y + c.h / 2 - 12, &e, 0xff8a80);
                }
                let t2 = "O Doom só roda uma vez por boot: reinicie o NemonOS para jogar de novo.";
                let t2 = ellipsize(t2, c.w - 20);
                cv.text(c.x + (c.w - text_w(&t2)) / 2, c.y + c.h / 2 + 16, &t2, 0xb0b0b0);
                let t3 = "Pressione Esc para fechar esta janela.";
                cv.text(cx(t3), c.y + c.h / 2 + 40, t3, 0xb0b0b0);
            }
        }
    }

    fn draw_terminal(&self, cv: &mut Canvas, c: Rect, focused: bool) {
        cv.fill(c, 0xffffff);
        let pad = 12;
        let line_h = CHAR_H + 2;
        let cols = ((c.w - pad * 2) / CHAR_W).max(1) as usize;

        let mut lines: Vec<(String, Color)> = Vec::new();
        for e in &self.term_logs {
            for l in wrap(&e.text, cols) {
                lines.push((l, e.color));
            }
        }
        let prompt = "nemon@nemonos:~$ ";
        let input = format!("{}{}", prompt, self.term_line);
        let input_lines = wrap(&input, cols);

        let rows = ((c.h - pad * 2) / line_h).max(1) as usize;
        let out_rows = rows.saturating_sub(input_lines.len()).max(1);
        let max_off = lines.len().saturating_sub(out_rows);
        self.term_max_scroll.set(max_off);
        let off = self.scroll.min(max_off);
        let end = lines.len() - off;
        let start = end.saturating_sub(out_rows);
        let mut y = c.y + pad;
        for (l, col) in &lines[start..end] {
            cv.text(c.x + pad, y, l, *col);
            y += line_h;
        }
        // linha de comando: "nemon@nemonos" verde, ":~" azul, resto escuro
        for (n, l) in input_lines.iter().enumerate() {
            let x = c.x + pad;
            if n == 0 && l.starts_with(prompt) {
                let mut cx = x;
                cx += cv.text_bold(cx, y, "nemon@nemonos", T_OK);
                cx += cv.text(cx, y, ":", TEXT);
                cx += cv.text_bold(cx, y, "~", T_INFO);
                cx += cv.text(cx, y, "$ ", TEXT);
                cv.text(cx, y, &l[prompt.len()..], TEXT);
            } else {
                cv.text(x, y, l, TEXT);
            }
            if n + 1 == input_lines.len() && focused {
                let cx = x + text_w(l);
                cv.fill(Rect::new(cx, y + 1, CHAR_W, CHAR_H - 2), ACCENT);
            }
            y += line_h;
        }
        if off > 0 {
            let t = format!("rolagem: -{}", off);
            cv.text(c.x + c.w - pad - text_w(&t), c.y + 6, &t, MUTED);
        }
    }

    fn draw_files(&self, cv: &mut Canvas, r: Rect) {
        let c = content_rect(r);
        cv.fill(c, WIN_BG);
        let files = fs::list();
        let list_w = c.w * 45 / 100;
        // cabeçalho
        cv.text_bold(c.x + 16, c.y + 12, "Nome", MUTED);
        cv.text_bold(c.x + list_w - 70, c.y + 12, "Tamanho", MUTED);
        cv.hline(c.x + 8, c.y + 34, list_w - 8, BORDER);
        if files.is_empty() {
            cv.text(c.x + 16, c.y + 48, "Nenhum arquivo ainda.", MUTED);
            cv.text(c.x + 16, c.y + 68, "Crie um no Notas.", MUTED);
        }
        let sel = self.file_sel.min(files.len().saturating_sub(1));
        let max_rows = ((c.h - 40 - 40) / 30).max(1) as usize;
        let first = if sel >= max_rows { sel + 1 - max_rows } else { 0 };
        for (vis, (i, (name, size))) in files.iter().enumerate().skip(first).take(max_rows).enumerate() {
            let row = self.files_row_rect(r, vis);
            if i == sel {
                cv.round_rect_blend(row, 6, ACCENT, 45);
            }
            // ícone de documento
            let ix = row.x + 8;
            let iy = row.y + 5;
            cv.round_rect(Rect::new(ix, iy, 14, 18), 2, 0xffffff);
            cv.round_outline(Rect::new(ix, iy, 14, 18), 2, MUTED, 160);
            cv.hline(ix + 3, iy + 6, 8, BORDER);
            cv.hline(ix + 3, iy + 9, 8, BORDER);
            cv.hline(ix + 3, iy + 12, 6, BORDER);
            let size_s = fmt_size(*size);
            cv.text(row.x + 30, row.y + 6, &ellipsize(name, row.w - 40 - text_w(&size_s)), TEXT);
            cv.text(row.x + row.w - 8 - text_w(&size_s), row.y + 6, &size_s, MUTED);
        }

        // pré-visualização
        let pv = Rect::new(c.x + list_w + 8, c.y + 8, c.w - list_w - 16, c.h - 56);
        cv.round_rect(pv, 8, PANEL);
        if let Some((name, _)) = files.get(sel) {
            cv.text_bold(pv.x + 12, pv.y + 10, &ellipsize(name, pv.w - 24), TEXT);
            let content = fs::cat(name).unwrap_or_default();
            let cols = ((pv.w - 24) / CHAR_W).max(1) as usize;
            let rows = ((pv.h - 44) / (CHAR_H + 2)).max(0) as usize;
            for (n, l) in wrap(&content, cols).iter().take(rows).enumerate() {
                cv.text(pv.x + 12, pv.y + 36 + n as i32 * (CHAR_H + 2), l, rgb(0x40, 0x46, 0x50));
            }
        } else {
            cv.text(pv.x + 12, pv.y + 10, "Pré-visualização", MUTED);
        }

        // rodapé
        let fy = c.y + c.h - 40;
        cv.hline(c.x, fy, c.w, BORDER);
        let hint = if self.files_msg.is_empty() {
            "Enter: abrir no Notas  Del: apagar  S: salvar no disco  L: carregar"
        } else {
            &self.files_msg
        };
        cv.text(c.x + 14, fy + 12, &ellipsize(hint, c.w - 28), MUTED);
    }

    fn draw_notes(&self, cv: &mut Canvas, c: Rect, focused: bool) {
        cv.fill(c, 0xffffff);
        let bar = Rect::new(c.x, c.y, c.w, 34);
        cv.fill(bar, PANEL);
        cv.hline(c.x, c.y + 34, c.w, BORDER);
        let status = if !self.note_msg.is_empty() {
            self.note_msg.clone()
        } else if self.note_dirty {
            String::from("não salvo")
        } else {
            String::from("salvo")
        };
        let mut x = c.x + 12;
        x += cv.text_bold(x, c.y + 9, &self.note_name, TEXT);
        let st_color = if self.note_msg.starts_with("não salvo") {
            T_ERR
        } else if self.note_dirty {
            T_WARN
        } else {
            MUTED
        };
        cv.text(x + 12, c.y + 9, &ellipsize(&status, c.w - (x - c.x) - 12 - 260), st_color);
        let hint = "Ctrl+S salvar  PgUp/PgDn rolar";
        cv.text(c.x + c.w - 12 - text_w(hint), c.y + 9, hint, MUTED);

        let pad = 14;
        let line_h = CHAR_H + 3;
        let area = Rect::new(c.x + pad, c.y + 34 + pad, c.w - pad * 2, c.h - 34 - pad * 2);
        let cols = (area.w / CHAR_W).max(1) as usize;
        let lines = wrap(&self.note_text, cols);
        let rows = (area.h / line_h).max(1) as usize;
        let max_off = lines.len().saturating_sub(rows);
        self.note_max_scroll.set(max_off);
        let off = self.note_scroll.min(max_off);
        let end = lines.len() - off;
        let start = end.saturating_sub(rows);
        let mut y = area.y;
        for l in &lines[start..end] {
            cv.text(area.x, y, l, TEXT);
            y += line_h;
        }
        if off > 0 {
            let t = format!("rolado {} linhas - PgDn volta", off);
            let t = ellipsize(&t, c.w - 24);
            cv.text(c.x + c.w - 12 - text_w(&t), c.y + c.h - 22, &t, MUTED);
        }
        if self.note_text.is_empty() {
            cv.text(area.x, area.y, "Comece a digitar...", rgb(0xb0, 0xb6, 0xbf));
        }
        if focused && off == 0 {
            let last = lines.last().map(|s| s.as_str()).unwrap_or("");
            let cx = if self.note_text.is_empty() { area.x } else { area.x + text_w(last) };
            let cy = area.y + (lines.len().saturating_sub(start).max(1) as i32 - 1) * line_h;
            cv.fill(Rect::new(cx, cy, 2, CHAR_H), ACCENT);
        }
    }

    fn draw_about(&self, cv: &mut Canvas, r: Rect) {
        let c = content_rect(r);
        cv.fill(c, WIN_BG);
        let cx = c.x + c.w / 2;
        draw_logo(cv, cx - 32, c.y + 22, 64);
        cv.text_scaled(cx - text_w("NemonOS"), c.y + 96, "NemonOS", TEXT, 2);
        let v = format!("Versão {}", VERSION);
        cv.text(cx - text_w(&v) / 2, c.y + 134, &v, MUTED);

        let up = interrupts::ticks() / interrupts::TICK_HZ;
        let t = self.clock;
        let rows = [
            ("Kernel", String::from("Rust no_std, x86_64")),
            ("Linux", format!("ABI x86_64, {} programa(s) em /bin", linux::programs().len())),
            ("Tela", format!("{} x {}", self.w, self.h)),
            ("Memória", format!("{} KB de {} MB em uso", allocator::used() / 1024, allocator::HEAP_SIZE / (1024 * 1024))),
            ("Ligado há", format!("{:02}:{:02}:{:02}", up / 3600, (up / 60) % 60, up % 60)),
            ("Data", format!("{:02}/{:02}/{} {:02}:{:02}", t.day, t.month, t.year, t.hour, t.minute)),
            ("Teclado", String::from(if interrupts::layout_is_abnt2() { "ABNT2 (Brasil)" } else { "US" })),
            ("Disco", String::from("NMONFS1 em ATA primary slave")),
            ("Rede", net::summary()),
            ("Som", audio::summary()),
        ];
        let box_r = Rect::new(c.x + 24, c.y + 164, c.w - 48, rows.len() as i32 * 26 + 16);
        cv.round_rect(box_r, 8, PANEL);
        for (n, (k, val)) in rows.iter().enumerate() {
            let y = box_r.y + 10 + n as i32 * 26;
            cv.text(box_r.x + 14, y, k, MUTED);
            cv.text(box_r.x + 120, y, &ellipsize(val, box_r.w - 134), TEXT);
        }

        cv.text(c.x + 24, c.y + 446, if self.can_switch { "Resolução" } else { "Resolução fixa nesta placa de vídeo" }, MUTED);
        if self.can_switch {
            for (i, (name, w, h)) in video::MODES.iter().enumerate() {
                let b = self.mode_button_rect(r, i);
                let on = self.w == *w as i32 && self.h == *h as i32;
                cv.round_rect(b, 8, if on { ACCENT } else { PANEL });
                cv.text_bold(b.x + (b.w - text_w(name)) / 2, b.y + 8, name, if on { 0xffffff } else { TEXT });
            }
        }
    }

    fn draw_setup(&self, cv: &mut Canvas, r: Rect) {
        let c = content_rect(r);
        cv.fill(c, WIN_BG);
        draw_icon(cv, App::Setup, c.x + 24, c.y + 22, 48);
        cv.text_bold(c.x + 88, c.y + 26, "Instalar o NemonOS", TEXT);
        cv.text(c.x + 88, c.y + 48, "Grava o sistema de arquivos NMONFS1 no disco.", MUTED);

        let steps = ["Preparar arquivos do sistema", "Gravar LBA 63 e a tabela NMONFS1", "Concluir"];
        let done = match self.setup_step {
            0 => 0,
            1 => 1,
            _ => 3,
        };
        for (n, s) in steps.iter().enumerate() {
            let y = c.y + 96 + n as i32 * 30;
            let (cx, cy) = (c.x + 36, y + 8);
            if n < done {
                cv.circle(cx, cy, 8, T_OK);
                // marca de "ok"
                for d in 0..3 {
                    cv.put(cx - 4 + d, cy + d - 1, 0xffffff);
                    cv.put(cx - 4 + d, cy + d, 0xffffff);
                }
                for d in 0..5 {
                    cv.put(cx - 1 + d, cy + 1 - d, 0xffffff);
                    cv.put(cx - 1 + d, cy + 2 - d, 0xffffff);
                }
            } else {
                cv.circle(cx, cy, 8, BORDER);
                cv.circle(cx, cy, 6, WIN_BG);
            }
            cv.text(c.x + 56, y, s, if n < done { TEXT } else { MUTED });
        }

        let pct = match self.setup_step {
            0 => 0,
            1 => 50,
            _ => 100,
        };
        let bar = Rect::new(c.x + 24, c.y + 196, c.w - 48, 10);
        cv.round_rect(bar, 5, rgb(0xe3, 0xe6, 0xec));
        let fw = (bar.w * pct / 100).max(if pct > 0 { 10 } else { 0 });
        if fw > 0 {
            cv.round_rect(Rect::new(bar.x, bar.y, fw, bar.h), 5, ACCENT);
        }
        let failed = self.setup_status.starts_with("Erro");
        cv.text(c.x + 24, c.y + 216, &ellipsize(&self.setup_status, c.w - 48), if failed { T_ERR } else { MUTED });

        let b = self.setup_button_rect(r);
        cv.round_rect(b, 8, ACCENT);
        let label = if self.setup_step >= 2 { "Concluir" } else if failed { "Tentar de novo" } else { "Instalar" };
        let label = ellipsize(label, b.w - 12);
        cv.text_bold(b.x + (b.w - text_w(&label)) / 2, b.y + (b.h - CHAR_H) / 2, &label, 0xffffff);
    }

    fn draw_taskbar(&self, cv: &mut Canvas, focused: Option<usize>) {
        let tb = self.taskbar_rect();
        cv.blend(tb, rgb(0x14, 0x12, 0x22), 200);
        cv.blend(Rect::new(tb.x, tb.y, tb.w, 1), 0xffffff, 30);

        let sb = self.start_button_rect();
        if self.start_open {
            cv.round_rect_blend(sb.clone_grow(2), 8, 0xffffff, 40);
        }
        draw_logo(cv, sb.x + 4, sb.y + 4, 28);

        for (i, win) in self.wins.iter().enumerate() {
            let p = self.pill_rect(i);
            if !self.pill_visible(i) {
                break;
            }
            let is_focus = Some(i) == focused;
            if is_focus {
                cv.round_rect_blend(p, 8, 0xffffff, 38);
            } else {
                cv.round_rect_blend(p, 8, 0xffffff, 14);
            }
            draw_icon(cv, win.app, p.x + 8, p.y + 8, 20);
            let col = if win.minimized { rgb(0xb8, 0xb4, 0xcc) } else { 0xffffff };
            cv.text(p.x + 36, p.y + 10, &ellipsize(win.app.name(), p.w - 44), col);
            let (uw, uc) = if is_focus { (28, ACCENT) } else { (10, rgb(0x9a, 0x96, 0xb0)) };
            cv.round_rect(Rect::new(p.x + (p.w - uw) / 2, p.y + p.h - 4, uw, 3), 1, uc);
        }

        // indicador de teclado (clique para alternar)
        let lr = self.layout_rect();
        cv.round_rect_blend(lr, 6, 0xffffff, 24);
        let lt = if interrupts::layout_is_abnt2() { "ABNT2" } else { " US" };
        cv.text(lr.x + (lr.w - text_w(lt)) / 2, lr.y + 4, lt, 0xffffff);

        // relógio
        let t = self.clock;
        let time = format!("{:02}:{:02}", t.hour, t.minute);
        let date = format!("{:02}/{:02}/{}", t.day, t.month, t.year);
        let rx = self.w - 14;
        cv.text_bold(rx - text_w(&time), tb.y + 6, &time, 0xffffff);
        cv.text(rx - text_w(&date), tb.y + 25, &date, rgb(0xd0, 0xcc, 0xe0));
    }

    fn draw_start_menu(&self, cv: &mut Canvas) {
        let m = self.start_menu_rect();
        cv.shadow(m, 12, 18);
        cv.round_rect(m, 12, rgb(0xf8, 0xf8, 0xfc));
        cv.round_outline(m, 12, 0x000000, 40);
        draw_logo(cv, m.x + 16, m.y + 16, 40);
        cv.text_bold(m.x + 68, m.y + 18, "NemonOS", TEXT);
        cv.text(m.x + 68, m.y + 38, "Kernel Rust x86_64", MUTED);
        cv.hline(m.x + 12, m.y + 66, m.w - 24, BORDER);

        for (i, item) in MENU_ITEMS.iter().enumerate() {
            let r = self.menu_item_rect(i);
            if i == 6 {
                cv.hline(m.x + 12, r.y - 6, m.w - 24, BORDER);
            }
            if i == self.start_sel {
                cv.round_rect_blend(r, 8, ACCENT, 40);
            }
            match item {
                MenuItem::App(app) => {
                    draw_icon(cv, *app, r.x + 8, r.y + 6, 28);
                    cv.text_bold(r.x + 46, r.y + 3, app.name(), TEXT);
                    cv.text(r.x + 46, r.y + 20, app.subtitle(), MUTED);
                }
                MenuItem::Reboot => {
                    cv.circle(r.x + 22, r.y + 20, 13, rgb(0xe9, 0xeb, 0xf0));
                    cv.text_bold(r.x + 18, r.y + 12, "R", MUTED);
                    cv.text(r.x + 46, r.y + 12, "Reiniciar", TEXT);
                }
                MenuItem::Shutdown => {
                    cv.circle(r.x + 22, r.y + 20, 13, rgb(0xfd, 0xe2, 0xe1));
                    cv.circle(r.x + 22, r.y + 21, 7, T_ERR);
                    cv.circle(r.x + 22, r.y + 21, 5, rgb(0xfd, 0xe2, 0xe1));
                    cv.fill(Rect::new(r.x + 21, r.y + 12, 3, 8), T_ERR);
                    cv.text(r.x + 46, r.y + 12, "Desligar", TEXT);
                }
            }
        }
    }
}

trait Grow {
    fn clone_grow(&self, n: i32) -> Rect;
}
impl Grow for Rect {
    fn clone_grow(&self, n: i32) -> Rect {
        Rect::new(self.x - n, self.y - n, self.w + n * 2, self.h + n * 2)
    }
}

// ---------------------------------------------------------------------------
// Terminal: comandos
// ---------------------------------------------------------------------------

enum ShellAction {
    None,
    Clear,
    Open(App),
}

impl Os {
    fn report(&mut self, res: Result<(), &'static str>, ok: &str) {
        match res {
            Ok(()) => self.log(String::from(ok), T_OK),
            Err(e) => self.log(format!("erro: {}", e), T_ERR),
        }
    }

    fn run_command(&mut self, cmd: &str) -> ShellAction {
        let (name, rest) = split_first_arg(cmd);
        let lname = name.to_ascii_lowercase();
        match lname.as_str() {
            "help" | "ajuda" => {
                self.log(String::from("Arquivos: ls  cat <arq>  touch <arq>  write <arq> <texto>  rm <arq>"), TEXT);
                self.log(String::from("Disco:    save  load  install  diskread <lba>  hexdump <lba> [off]  diskwrite <lba> <txt>"), TEXT);
                self.log(String::from("Sistema:  abrir <app>  data  teclado [abnt2|us]  info  echo  clear  reboot  desligar"), TEXT);
                self.log(String::from("Tela:     resolucao [720p|1080p|2k]"), TEXT);
                self.log(String::from("Linux:    programas  run <prog> [args]  (ou só o nome do programa; Ctrl+C interrompe)"), TEXT);
                self.log(String::from("Hardware: lspci  net  dhcp  ping [ip]  som  beep [hz] [ms]  som parar"), TEXT);
                self.log(String::from("Apps:     terminal  arquivos  notas  doom  sobre  instalar"), MUTED);
            }
            "clear" | "limpar" => return ShellAction::Clear,
            "lspci" => {
                if rest.trim() == "-r" {
                    pci::scan();
                }
                let devs = pci::devices();
                self.log(format!("{} dispositivo(s) PCI:", devs.len()), T_INFO);
                for d in devs {
                    let vendor = pci::vendor_name(d.vendor);
                    let line = format!(
                        "{}  {:04x}:{:04x}  {}{}{}",
                        d.location(),
                        d.vendor,
                        d.device,
                        pci::class_name(d.class, d.subclass),
                        if vendor.is_empty() { "" } else { " - " },
                        vendor
                    );
                    self.log(line, TEXT);
                }
            }
            // Com BusyBox em /bin, `ifconfig` e `ping` com nome ou opções são os do Linux.
            "ifconfig" if linux::has_command("ifconfig") => self.run_linux(&split_args(cmd)),
            "ping" if !rest.trim().is_empty() && net::parse_ip(rest.trim()).is_none() && linux::has_command("ping") => {
                self.run_linux(&split_args(cmd))
            }
            "net" | "ifconfig" => {
                for l in net::status() {
                    self.log(l, TEXT);
                }
            }
            "dhcp" => {
                if net::dhcp_restart() {
                    self.log(String::from("DHCP reiniciado; veja o resultado com 'net' em alguns segundos."), T_INFO);
                } else {
                    self.log(String::from("Nenhuma placa de rede."), T_ERR);
                }
            }
            "ping" => {
                let target = if rest.trim().is_empty() { net::gateway() } else { net::parse_ip(rest.trim()) };
                match target {
                    None if !net::has_device() => self.log(String::from("ping: nenhuma placa de rede com driver (veja 'lspci')"), T_ERR),
                    None => self.log(String::from("uso: ping <a.b.c.d> (sem argumento: o gateway, depois do DHCP)"), T_ERR),
                    Some(ip) => {
                        for seq in 1..=3u16 {
                            match net::ping(ip, seq) {
                                Ok(ms) => self.log(format!("resposta de {}: seq={} tempo={} ms", net::fmt_ip(&ip), seq, ms), T_OK),
                                Err(e) => self.log(format!("{}: {}", net::fmt_ip(&ip), e), T_ERR),
                            }
                        }
                    }
                }
            }
            "som" | "audio" | "beep" => {
                let mut args = rest.split_whitespace();
                let first = args.next();
                if lname != "beep" && first == Some("parar") {
                    audio::stop();
                    self.log(String::from("som parado"), MUTED);
                } else if lname != "beep" && first == Some("info") {
                    for l in audio::status() {
                        self.log(l, TEXT);
                    }
                } else {
                    let pcm = if lname == "beep" {
                        let hz = first.and_then(|v| v.parse().ok()).unwrap_or(880);
                        let ms = args.next().and_then(|v| v.parse().ok()).unwrap_or(300);
                        audio::tone(hz, ms)
                    } else {
                        audio::chime()
                    };
                    if !audio::has_device() {
                        self.log(String::from("som: nenhuma placa de som com driver (veja 'lspci')"), T_ERR);
                        return ShellAction::None;
                    }
                    match audio::play(&pcm) {
                        Ok(ms) => self.log(format!("tocando ({} ms) em {}", ms, audio::summary()), T_OK),
                        Err(e) => self.log(format!("som: {}", e), T_ERR),
                    }
                }
            }
            "info" => self.log(format!("NemonOS {} - x86_64, {}x{}, NMONFS1", VERSION, self.w, self.h), T_INFO),
            "echo" => self.log(String::from(rest), TEXT),
            "reboot" | "reiniciar" => interrupts::reboot(),
            "desligar" | "shutdown" | "poweroff" => interrupts::shutdown(),
            "data" | "date" => {
                let t = rtc::now();
                self.log(format!("{:02}/{:02}/{} {:02}:{:02}:{:02}", t.day, t.month, t.year, t.hour, t.minute, t.second), TEXT);
            }
            "teclado" | "layout" => {
                let (arg, _) = split_first_arg(rest);
                match arg.to_ascii_lowercase().as_str() {
                    "abnt2" | "br" => interrupts::set_layout_abnt2(true),
                    "us" => interrupts::set_layout_abnt2(false),
                    "" => {}
                    _ => {
                        self.log(String::from("uso: teclado [abnt2|us]"), T_WARN);
                        return ShellAction::None;
                    }
                }
                let cur = if interrupts::layout_is_abnt2() { "ABNT2" } else { "US" };
                self.log(format!("teclado: {}", cur), T_OK);
            }
            "resolucao" | "resolução" | "tela" => {
                let (arg, _) = split_first_arg(rest);
                if arg.is_empty() {
                    self.log(format!("tela: {}x{}", self.w, self.h), T_INFO);
                } else if let Some(i) = video::parse_mode(&arg.to_ascii_lowercase()) {
                    self.want_mode = Some(i);
                } else {
                    self.log(String::from("uso: resolucao [720p|1080p|2k]"), T_WARN);
                }
            }
            "abrir" | "open" => {
                let (arg, _) = split_first_arg(rest);
                match App::from_name(&arg.to_ascii_lowercase()) {
                    Some(app) => return ShellAction::Open(app),
                    None => self.log(String::from("uso: abrir terminal|arquivos|notas|sobre|instalar"), T_WARN),
                }
            }
            "setup" | "instalar" => return ShellAction::Open(App::Setup),
            "ls" => {
                let files = fs::list();
                if files.is_empty() {
                    self.log(String::from("(vazio)"), MUTED);
                }
                for (n, s) in files {
                    self.log(format!("{:<24} {}", n, fmt_size(s)), TEXT);
                }
            }
            "touch" => {
                let (file, _) = split_first_arg(rest);
                let r = fs::touch(file);
                self.report(r, "criado");
            }
            "write" => {
                let (file, data) = split_first_arg(rest);
                let r = fs::write(file, data).map(|_| ());
                self.report(r, "gravado");
            }
            "cat" => {
                let (file, _) = split_first_arg(rest);
                match fs::cat(file) {
                    Ok(content) => {
                        for l in content.split('\n') {
                            self.log(String::from(l), TEXT);
                        }
                    }
                    Err(e) => self.log(format!("erro: {}", e), T_ERR),
                }
            }
            "rm" => {
                let (file, _) = split_first_arg(rest);
                let r = fs::rm(file);
                self.report(r, "removido");
            }
            "diskread" => match parse_u32_dec(split_first_arg(rest).0) {
                Some(lba) => match disk::sector_preview_line(lba) {
                    Ok(line) => self.log(line, T_OK),
                    Err(e) => self.log(format!("erro: {}", e), T_ERR),
                },
                None => self.log(String::from("uso: diskread <lba>"), T_WARN),
            },
            "hexdump" => {
                let (lba_s, tail) = split_first_arg(rest);
                let off = if tail.is_empty() { Some(0) } else { parse_u32_dec(split_first_arg(tail).0) };
                match (parse_u32_dec(lba_s), off) {
                    (Some(lba), Some(off)) => match disk::hexdump_line(lba, off as usize) {
                        Ok(line) => self.log(line, T_OK),
                        Err(e) => self.log(format!("erro: {}", e), T_ERR),
                    },
                    _ => self.log(String::from("uso: hexdump <lba> [offset]"), T_WARN),
                }
            }
            "diskwrite" => {
                let (lba_s, text) = split_first_arg(rest);
                match parse_u32_dec(lba_s) {
                    Some(lba) => {
                        let r = disk::write_sector_ascii(lba, text);
                        self.report(r, "setor gravado");
                    }
                    None => self.log(String::from("uso: diskwrite <lba> <texto>"), T_WARN),
                }
            }
            "save" | "salvar" => match fs::save_to_disk() {
                Ok(n) => self.log(format!("{} arquivo(s) salvos no disco", n), T_OK),
                Err(e) => self.log(format!("erro: {}", e), T_ERR),
            },
            "load" | "carregar" => match fs::load_from_disk() {
                Ok(n) => self.log(format!("{} arquivo(s) carregados do disco", n), T_OK),
                Err(e) => self.log(format!("erro: {}", e), T_ERR),
            },
            "install" => match install_system() {
                Ok(n) => {
                    self.setup_step = 2;
                    self.log(format!("instalado ({} arquivos)", n), T_OK);
                }
                Err(e) => self.log(format!("erro: {}", e), T_ERR),
            },
            "programas" | "bin" => {
                let progs = linux::programs();
                if progs.is_empty() {
                    self.log(String::from("(nenhum programa em /bin)"), MUTED);
                }
                for (n, s) in progs {
                    self.log(format!("/bin/{:<20} {}", n, fmt_size(s)), TEXT);
                }
                let applets = linux::applet_count();
                if applets > 0 {
                    self.log(format!("+ {} comandos do BusyBox em /bin (ex.: uname -a, free, sh -c '...')", applets), T_INFO);
                }
                self.log(String::from("Programas Linux (ELF x86_64 estático). Ex.: hello, run hello a b"), MUTED);
            }
            "run" | "executar" => {
                let words = split_args(rest);
                if words.is_empty() {
                    self.log(String::from("uso: run <programa> [argumentos]"), T_WARN);
                } else {
                    self.run_linux(&words);
                }
            }
            _ => {
                // Nome de um programa em /bin (ou um caminho como ./prog, /home/prog)?
                let is_path = name.contains('/');
                if is_path || linux::has_command(name) {
                    self.run_linux(&split_args(cmd));
                } else {
                    self.log(format!("comando desconhecido: {} (digite help)", name), T_ERR);
                }
            }
        }
        ShellAction::None
    }

    /// Executa um programa Linux e mostra a saída no Terminal.
    fn run_linux(&mut self, words: &[String]) {
        let prog = &words[0];
        let path = if prog.contains('/') { prog.clone() } else { format!("/bin/{}", prog) };
        let started = interrupts::ticks();
        match linux::run(&path, words) {
            Ok(r) => {
                let text = clean_output(&r.output);
                let mut lines: Vec<&str> = text.split('\n').collect();
                if lines.last() == Some(&"") {
                    lines.pop();
                }
                for l in lines {
                    self.log(String::from(l), TEXT);
                }
                if r.output_cut {
                    self.log(String::from("[saída cortada: passou de 256 KB]"), T_WARN);
                }
                let ms = interrupts::ticks().wrapping_sub(started) * 1000 / interrupts::TICK_HZ;
                match r.exit {
                    linux::Exit::Code(0) => {}
                    linux::Exit::Code(c) => self.log(format!("[saiu com código {}]", c), T_WARN),
                    linux::Exit::Signal(sig) => {
                        let what = match sig {
                            linux::SIGINT => "interrompido (Ctrl+C)",
                            linux::SIGSEGV => "falha de segmentação",
                            linux::SIGILL => "instrução inválida",
                            linux::SIGFPE => "erro aritmético",
                            _ => "morto por sinal",
                        };
                        self.log(format!("[{} - sinal {}]", what, sig), T_ERR);
                    }
                }
                serial_println!("[linux] {} terminou: {:?} em {} ms", path, r.exit, ms);
            }
            Err(e) => self.log(format!("{}: {}", prog, e), T_ERR),
        }
    }
}

/// Separa argumentos por espaço, respeitando "aspas" e 'aspas simples'.
fn split_args(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut has = false;
    for c in s.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => cur.push(c),
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                has = true;
            }
            None if c == ' ' || c == '\t' => {
                if has {
                    out.push(core::mem::take(&mut cur));
                    has = false;
                }
            }
            None => {
                cur.push(c);
                has = true;
            }
        }
    }
    if has {
        out.push(cur);
    }
    out
}

/// Saída de terminal -> texto para o log: tira cores ANSI, \r e expande tabs.
fn clean_output(raw: &[u8]) -> String {
    let text = String::from_utf8_lossy(raw);
    let mut out = String::new();
    let mut col = 0;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\x1b' => {
                // ESC [ ... letra
                if chars.peek() == Some(&'[') {
                    chars.next();
                    while let Some(&n) = chars.peek() {
                        chars.next();
                        if n.is_ascii_alphabetic() {
                            break;
                        }
                    }
                }
            }
            '\r' => {}
            '\t' => {
                let n = 8 - col % 8;
                for _ in 0..n {
                    out.push(' ');
                }
                col += n;
            }
            '\n' => {
                out.push('\n');
                col = 0;
            }
            c if (c as u32) < 0x20 => {}
            c => {
                out.push(c);
                col += 1;
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Entrada
// ---------------------------------------------------------------------------

impl Os {
    fn activate_menu_item(&mut self, i: usize) {
        self.start_open = false;
        match MENU_ITEMS[i] {
            MenuItem::App(app) => self.open(app),
            MenuItem::Reboot => interrupts::reboot(),
            MenuItem::Shutdown => interrupts::shutdown(),
        }
    }

    fn do_setup(&mut self) {
        if self.setup_step >= 2 {
            if let Some(i) = self.wins.iter().position(|w| w.app == App::Setup) {
                let id = self.wins[i].id;
                self.close(id);
            }
            return;
        }
        self.setup_step = 1;
        match install_system() {
            Ok(n) => {
                self.setup_step = 2;
                self.setup_status = format!("Instalado com sucesso ({} arquivos).", n);
            }
            Err(e) => {
                self.setup_step = 0;
                self.setup_status = format!("Erro: {}", e);
            }
        }
    }

    fn open_selected_file(&mut self) {
        let files = fs::list();
        if let Some((name, _)) = files.get(self.file_sel.min(files.len().saturating_sub(1))) {
            self.note_text = fs::cat(name).unwrap_or_default();
            self.note_name = name.clone();
            self.note_dirty = false;
            self.note_msg.clear();
            self.note_scroll = 0;
            self.open(App::Notes);
        }
    }

    fn save_note(&mut self) {
        let name = self.note_name.clone();
        if let Err(e) = fs::write(&name, &self.note_text.clone()) {
            // não gravou nem na RAM: continua marcado como não salvo
            self.note_msg = format!("não salvo: {}", e);
            return;
        }
        self.note_dirty = false;
        self.note_msg = match fs::save_to_disk() {
            Ok(_) => String::from("salvo no disco"),
            Err(e) => format!("salvo só na RAM ({})", e),
        };
    }

    /// Trata uma tecla. Devolve true se a tela precisa ser redesenhada.
    fn on_key(&mut self, ev: KeyEvent) -> bool {
        match ev {
            KeyEvent::Menu => {
                self.start_open = !self.start_open;
                self.start_sel = 0;
                return true;
            }
            KeyEvent::CloseWindow => {
                if let Some(i) = self.focused() {
                    let id = self.wins[i].id;
                    self.close(id);
                }
                return true;
            }
            KeyEvent::SwitchWindow => {
                self.cycle_windows();
                return true;
            }
            _ => {}
        }

        if self.start_open {
            match ev {
                KeyEvent::Up => self.start_sel = (self.start_sel + MENU_ITEMS.len() - 1) % MENU_ITEMS.len(),
                KeyEvent::Down | KeyEvent::Tab => self.start_sel = (self.start_sel + 1) % MENU_ITEMS.len(),
                KeyEvent::Enter => self.activate_menu_item(self.start_sel),
                KeyEvent::Escape => self.start_open = false,
                _ => {}
            }
            return true;
        }

        let Some(fi) = self.focused() else {
            // área de trabalho
            let n = APPS.len();
            match ev {
                KeyEvent::Up => self.icon_sel = Some(self.icon_sel.map_or(n - 1, |s| (s + n - 1) % n)),
                KeyEvent::Down | KeyEvent::Tab => self.icon_sel = Some(self.icon_sel.map_or(0, |s| (s + 1) % n)),
                KeyEvent::Enter => {
                    if let Some(s) = self.icon_sel {
                        self.open(APPS[s]);
                    }
                }
                KeyEvent::Escape => self.icon_sel = None,
                _ => return false,
            }
            return true;
        };

        let app = self.wins[fi].app;
        let id = self.wins[fi].id;
        match app {
            App::Terminal => self.terminal_key(ev),
            App::Notes => match ev {
                KeyEvent::PageUp => self.note_scroll = (self.note_scroll + 5).min(self.note_max_scroll.get()),
                KeyEvent::PageDown => self.note_scroll = self.note_scroll.saturating_sub(5),
                KeyEvent::Char(_) | KeyEvent::Enter | KeyEvent::Tab => {
                    let add: String = match ev {
                        KeyEvent::Char(c) => String::from(c as char),
                        KeyEvent::Enter => String::from("\n"),
                        _ => String::from("    "),
                    };
                    self.note_scroll = 0;
                    // limite em BYTES (o NMONFS1 guarda até 2048 bytes; "ç" ocupa 2)
                    if self.note_text.len() + add.len() <= MAX_NOTE {
                        self.note_text.push_str(&add);
                        self.note_dirty = true;
                        self.note_msg.clear();
                    } else {
                        self.note_msg = String::from("limite de 2048 bytes atingido");
                    }
                }
                KeyEvent::Backspace => {
                    self.note_scroll = 0;
                    self.note_text.pop();
                    self.note_dirty = true;
                    self.note_msg.clear();
                }
                KeyEvent::Save => self.save_note(),
                _ => return false,
            },
            App::Files => {
                let count = fs::list().len();
                self.files_msg.clear();
                match ev {
                    KeyEvent::Up => self.file_sel = self.file_sel.saturating_sub(1),
                    KeyEvent::Down => self.file_sel = (self.file_sel + 1).min(count.saturating_sub(1)),
                    KeyEvent::Enter => self.open_selected_file(),
                    KeyEvent::Delete => {
                        let files = fs::list();
                        if let Some((name, _)) = files.get(self.file_sel) {
                            let _ = fs::rm(name);
                            self.files_msg = format!("{} apagado (S para gravar no disco)", name);
                            self.file_sel = self.file_sel.min(files.len().saturating_sub(2));
                        }
                    }
                    KeyEvent::Char(b's') | KeyEvent::Char(b'S') | KeyEvent::Save => {
                        self.files_msg = match fs::save_to_disk() {
                            Ok(n) => format!("{} arquivo(s) salvos no disco", n),
                            Err(e) => format!("erro: {}", e),
                        }
                    }
                    KeyEvent::Char(b'l') | KeyEvent::Char(b'L') => {
                        self.files_msg = match fs::load_from_disk() {
                            Ok(n) => format!("{} arquivo(s) carregados do disco", n),
                            Err(e) => format!("erro: {}", e),
                        };
                        self.file_sel = 0;
                    }
                    KeyEvent::Escape => self.close(id),
                    _ => return false,
                }
            }
            App::About => match ev {
                KeyEvent::Escape | KeyEvent::Enter => self.close(id),
                _ => return false,
            },
            App::Setup => match ev {
                KeyEvent::Enter => self.do_setup(),
                KeyEvent::Escape => self.close(id),
                _ => return false,
            },
            // Com o jogo rodando o teclado vai direto para ele (modo bruto); aqui só
            // chegam teclas quando o jogo não está ativo.
            App::Doom => match ev {
                KeyEvent::Escape if !doom::is_running() => self.close(id),
                _ => return false,
            },
        }
        true
    }

    fn terminal_key(&mut self, ev: KeyEvent) {
        match ev {
            KeyEvent::PageUp => self.scroll = (self.scroll + 5).min(self.term_max_scroll.get()),
            KeyEvent::PageDown => self.scroll = self.scroll.saturating_sub(5),
            KeyEvent::ClearScreen => {
                self.term_logs.clear();
                self.scroll = 0;
            }
            KeyEvent::Up => {
                if !self.history.is_empty() {
                    let idx = match self.hist_idx {
                        None => self.history.len() - 1,
                        Some(i) => i.saturating_sub(1),
                    };
                    self.hist_idx = Some(idx);
                    self.term_line = self.history[idx].clone();
                }
            }
            KeyEvent::Down => {
                if let Some(i) = self.hist_idx {
                    if i + 1 < self.history.len() {
                        self.hist_idx = Some(i + 1);
                        self.term_line = self.history[i + 1].clone();
                    } else {
                        self.hist_idx = None;
                        self.term_line.clear();
                    }
                }
            }
            KeyEvent::Tab => {
                // autocompletar o nome do comando
                const CMDS: &[&str] = &[
                    "help", "clear", "info", "echo", "reboot", "desligar", "data", "teclado", "abrir", "ls", "touch", "write",
                    "cat", "rm", "diskread", "hexdump", "diskwrite", "save", "load", "install", "setup", "programas", "run", "resolucao",
                    "lspci", "net", "dhcp", "ping", "som", "beep",
                ];
                let cur = self.term_line.trim_start();
                if !cur.is_empty() && !cur.contains(' ') {
                    let progs = linux::programs();
                    let m = CMDS.iter().copied().find(|c| c.starts_with(cur)).or_else(|| progs.iter().map(|(n, _)| *n).find(|n| n.starts_with(cur)));
                    if let Some(m) = m {
                        self.term_line = format!("{} ", m);
                    }
                }
            }
            KeyEvent::Char(c) => {
                if self.term_line.chars().count() < MAX_LINE {
                    self.term_line.push(c as char);
                }
            }
            KeyEvent::Backspace => {
                self.term_line.pop();
            }
            KeyEvent::Enter => {
                let cmd = String::from(self.term_line.trim());
                self.term_line.clear();
                self.hist_idx = None;
                self.scroll = 0;
                self.log(format!("$ {}", cmd), MUTED);
                if !cmd.is_empty() {
                    if self.history.len() >= MAX_HISTORY {
                        self.history.remove(0);
                    }
                    self.history.push(cmd.clone());
                    match self.run_command(&cmd) {
                        ShellAction::None => {}
                        ShellAction::Clear => self.term_logs.clear(),
                        ShellAction::Open(app) => self.open(app),
                    }
                }
            }
            _ => {}
        }
    }

    /// Janela visível mais alta sob o ponto.
    fn window_at(&self, x: i32, y: i32) -> Option<usize> {
        self.z
            .iter()
            .rev()
            .filter_map(|&id| self.win_index(id))
            .find(|&i| !self.wins[i].minimized && self.wins[i].rect.contains(x, y))
    }

    fn on_click(&mut self, x: i32, y: i32, double: bool) {
        // menu Iniciar
        if self.start_open {
            if self.start_menu_rect().contains(x, y) {
                for i in 0..MENU_ITEMS.len() {
                    if self.menu_item_rect(i).contains(x, y) {
                        self.activate_menu_item(i);
                        return;
                    }
                }
                return;
            }
            self.start_open = false;
            if self.start_button_rect().contains(x, y) {
                return;
            }
        }

        // barra de tarefas
        if self.taskbar_rect().contains(x, y) {
            if self.start_button_rect().contains(x, y) {
                self.start_open = true;
                self.start_sel = 0;
                return;
            }
            if self.layout_rect().contains(x, y) {
                interrupts::set_layout_abnt2(!interrupts::layout_is_abnt2());
                return;
            }
            for i in 0..self.wins.len() {
                if self.pill_visible(i) && self.pill_rect(i).contains(x, y) {
                    let id = self.wins[i].id;
                    if self.focused() == Some(i) {
                        self.wins[i].minimized = true;
                    } else {
                        self.focus(id);
                    }
                    return;
                }
            }
            return;
        }

        // janelas
        if let Some(i) = self.window_at(x, y) {
            let id = self.wins[i].id;
            self.focus(id);
            let r = self.wins[i].rect;
            let [bmin, bmax, bclose] = title_buttons(r);
            if bclose.contains(x, y) {
                self.close(id);
                return;
            }
            if bmin.contains(x, y) {
                self.wins[i].minimized = true;
                return;
            }
            if bmax.contains(x, y) {
                self.toggle_maximize(i);
                return;
            }
            if y < r.y + TITLE_H {
                if double {
                    self.toggle_maximize(i);
                } else if self.wins[i].saved.is_none() {
                    self.drag = Some((id, x - r.x, y - r.y));
                }
                return;
            }
            match self.wins[i].app {
                App::Setup => {
                    if self.setup_button_rect(r).contains(x, y) {
                        self.do_setup();
                    }
                }
                App::About if self.can_switch => {
                    self.want_mode = (0..video::MODES.len()).find(|&m| self.mode_button_rect(r, m).contains(x, y));
                }
                App::Files => {
                    let count = fs::list().len();
                    let c = content_rect(r);
                    let max_rows = ((c.h - 80) / 30).max(1) as usize;
                    let first = if self.file_sel >= max_rows { self.file_sel + 1 - max_rows } else { 0 };
                    for vis in 0..max_rows {
                        if self.files_row_rect(r, vis).contains(x, y) && first + vis < count {
                            self.file_sel = first + vis;
                            self.files_msg.clear();
                            if double {
                                self.open_selected_file();
                            }
                        }
                    }
                }
                _ => {}
            }
            return;
        }

        // ícones da área de trabalho
        self.icon_sel = None;
        for i in 0..APPS.len() {
            if desktop_icon_rect(i).contains(x, y) {
                self.icon_sel = Some(i);
                if double {
                    self.open(APPS[i]);
                }
            }
        }
    }

    /// Trata um pacote do mouse. Devolve (redesenhar_tudo, só_moveu_o_cursor).
    fn on_mouse(&mut self, dx: i16, dy: i16, buttons: u8, wheel: i8) -> (bool, bool) {
        let mut wheel_redraw = false;
        if wheel != 0 {
            if let Some(i) = self.window_at(self.mouse_x, self.mouse_y) {
                let w = wheel as i32 * 3;
                match self.wins[i].app {
                    App::Terminal => {
                        self.scroll = (self.scroll as i32 - w).clamp(0, self.term_max_scroll.get() as i32) as usize;
                        wheel_redraw = true;
                    }
                    App::Notes => {
                        self.note_scroll = (self.note_scroll as i32 - w).clamp(0, self.note_max_scroll.get() as i32) as usize;
                        wheel_redraw = true;
                    }
                    App::Files => {
                        let count = fs::list().len();
                        self.file_sel = (self.file_sel as i32 + wheel as i32).clamp(0, count.saturating_sub(1) as i32) as usize;
                        wheel_redraw = true;
                    }
                    _ => {}
                }
            }
        }
        let ox = self.mouse_x;
        let oy = self.mouse_y;
        self.mouse_x = (self.mouse_x + dx as i32).clamp(0, self.w - 1);
        self.mouse_y = (self.mouse_y + dy as i32).clamp(0, self.h - 1);
        let moved = ox != self.mouse_x || oy != self.mouse_y;
        let pressed = buttons & 1 != 0 && self.buttons & 1 == 0;
        let released = buttons & 1 == 0 && self.buttons & 1 != 0;
        self.buttons = buttons;
        let mut redraw = false;

        if let Some((id, offx, offy)) = self.drag {
            if released {
                self.drag = None;
            } else if moved {
                if let Some(i) = self.win_index(id) {
                    let r = &mut self.wins[i].rect;
                    r.x = (self.mouse_x - offx).clamp(80 - r.w, self.w - 80);
                    r.y = (self.mouse_y - offy).clamp(0, self.h - TASKBAR_H - TITLE_H);
                    redraw = true;
                }
            }
        }

        if pressed {
            let now = interrupts::ticks();
            let (t, lx, ly) = self.last_click;
            let double = now.saturating_sub(t) < interrupts::TICK_HZ / 2 && (lx - self.mouse_x).abs() < 6 && (ly - self.mouse_y).abs() < 6;
            self.last_click = if double { (0, -100, -100) } else { (now, self.mouse_x, self.mouse_y) };
            self.on_click(self.mouse_x, self.mouse_y, double);
            redraw = true;
        }

        // destaque no menu Iniciar segue o mouse
        if self.start_open && moved {
            for i in 0..MENU_ITEMS.len() {
                if self.menu_item_rect(i).contains(self.mouse_x, self.mouse_y) && self.start_sel != i {
                    self.start_sel = i;
                    redraw = true;
                }
            }
        }
        (redraw || wheel_redraw, moved)
    }

    /// Mouse absoluto (vmmouse): 0..65535 nos dois eixos.
    fn on_mouse_abs(&mut self, x: u16, y: u16, buttons: u8, wheel: i8) -> (bool, bool) {
        let nx = (x as i64 * (self.w as i64 - 1) / 0xFFFF) as i32;
        let ny = (y as i64 * (self.h as i64 - 1) / 0xFFFF) as i32;
        let dx = (nx - self.mouse_x).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
        let dy = (ny - self.mouse_y).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
        self.on_mouse(dx, dy, buttons, wheel)
    }
}

/// Aceleração do mouse relativo (PS/2): movimentos lentos ficam precisos e os rápidos
/// atravessam a tela sem precisar arrastar o mouse várias vezes.
fn accel(d: i16) -> i16 {
    let a = d.unsigned_abs() as i32;
    let v = if a <= 2 { a } else if a <= 6 { a * 3 / 2 } else if a <= 15 { a * 2 } else { a * 5 / 2 };
    (v.min(2000) as i16) * d.signum()
}

// ---------------------------------------------------------------------------
// Ponto de entrada
// ---------------------------------------------------------------------------

fn halt_loop() -> ! {
    loop {
        x86_64::instructions::hlt();
    }
}

fn kernel_main(boot_info: &'static mut BootInfo) -> ! {
    allocator::init_heap();
    serial::init();
    gdt::init();
    match boot_info.physical_memory_offset.into_option() {
        Some(off) => {
            memory::init(off, &boot_info.memory_regions);
            let (free, _) = memory::stats();
            serial_println!("[mem] {} MB livres para programas", free / (1024 * 1024));
        }
        None => serial_println!("[mem] bootloader nao mapeou a memoria fisica"),
    }

    let phys_offset = boot_info.physical_memory_offset.into_option();
    let Some(framebuffer) = boot_info.framebuffer.as_mut() else {
        serial_println!("[NemonOS] bootloader nao forneceu framebuffer");
        halt_loop();
    };
    let info = framebuffer.info();
    let mut video = video::Video::new(framebuffer.buffer_mut(), info, phys_offset);
    if video.can_switch() {
        if let Err(e) = video.set_mode(video::saved_mode()) {
            serial_println!("[video] {}", e);
        }
    }
    let info = video.info;
    serial_println!("[NemonOS] {} iniciando ({}x{}, {:?})", VERSION, info.width, info.height, info.pixel_format);

    let mut wall = Canvas::with_capacity(info.width, info.height, video::MAX_PIXELS);
    gfx::render_wallpaper(&mut wall);
    let mut cv = Canvas::with_capacity(info.width, info.height, video::MAX_PIXELS);

    interrupts::init();

    // Drivers: varredura PCI e as placas encontradas.
    let n = pci::scan();
    serial_println!("[pci] {} dispositivo(s)", n);
    let devs = pci::devices();
    net::init(&devs);
    audio::init(&devs);
    if vmmouse::init() {
        serial_println!("[mouse] vmmouse (absoluto) ativo");
    }
    linux::init();
    linux::scan_busybox();
    // Se houver um NMONFS1 no disco, carrega os arquivos salvos.
    match fs::load_from_disk() {
        Ok(n) => serial_println!("[fs] {} arquivo(s) carregados", n),
        Err(e) => serial_println!("[fs] sem dados no disco: {}", e),
    }

    let mut os = Os::new(info.width as i32, info.height as i32);
    os.can_switch = video.can_switch();
    if let Ok(t) = fs::cat("notas.txt") {
        os.note_text = t;
    }

    os.render(&mut cv, &wall);
    cv.present(video.fb, &video.info);
    let mut cursor = (os.mouse_x, os.mouse_y);
    gfx::draw_cursor(video.fb, &video.info, cursor.0, cursor.1);
    let mut last_sec_tick = interrupts::ticks();

    loop {
        let mut redraw = false;
        let mut cursor_moved = false;
        let mut got_event = false;
        vmmouse::poll();
        net::poll(); // pacotes que chegaram, DHCP, temporizadores do TCP
        audio::poll();
        while let Some(ev) = interrupts::pop_event() {
            got_event = true;
            match ev {
                Event::Key(k) => redraw |= os.on_key(k),
                Event::Mouse { dx, dy, buttons, wheel } => {
                    let (r, m) = os.on_mouse(accel(dx), accel(dy), buttons, wheel);
                    redraw |= r;
                    cursor_moved |= m;
                }
                Event::MouseAbs { x, y, buttons, wheel } => {
                    let (r, m) = os.on_mouse_abs(x, y, buttons, wheel);
                    redraw |= r;
                    cursor_moved |= m;
                }
            }
        }

        if let Some(m) = os.want_mode.take() {
            match video.set_mode(m) {
                Ok(()) => {
                    let (w, h) = (video.info.width, video.info.height);
                    cv.resize(w, h);
                    wall.resize(w, h);
                    gfx::render_wallpaper(&mut wall);
                    os.resize_screen(w as i32, h as i32);
                    serial_println!("[video] {}x{}", w, h);
                    match video::save_mode(m) {
                        Ok(()) => os.log(format!("tela: {}x{}", w, h), T_OK),
                        Err(e) => os.log(format!("tela: {}x{} (não salvo: {})", w, h, e), T_WARN),
                    }
                }
                Err(e) => os.log(format!("erro: {}", e), T_ERR),
            }
            redraw = true;
        }

        // uma vez por segundo: relógio (e o "ligado há" do Sobre)
        let now = interrupts::ticks();
        if now.wrapping_sub(last_sec_tick) >= interrupts::TICK_HZ {
            last_sec_tick = now;
            let t = rtc::now();
            let about_open = os.wins.iter().any(|w| w.app == App::About && !w.minimized);
            if t.minute != os.clock.minute || t.hour != os.clock.hour || about_open {
                redraw = true;
            }
            os.clock = t;
        }

        // Doom: um quadro por volta do laço enquanto a janela dele está em foco.
        // Sem foco o jogo fica pausado.
        let doom_rect = os.doom_focus_content();
        // Com o menu Iniciar aberto o jogo pausa e o teclado volta para o sistema.
        let doom_on = doom_rect.is_some() && doom::is_running() && !os.start_open;
        doom::set_active(doom_on);
        let mut doom_frame = false;
        if doom_on {
            doom_frame = doom::tick();
            if !doom::is_running() {
                redraw = true; // o jogo saiu: mostra a mensagem
            }
        }

        let mut start_doom = false;
        if redraw {
            os.render(&mut cv, &wall);
            cv.present(video.fb, &video.info);
            cursor = (os.mouse_x, os.mouse_y);
            gfx::draw_cursor(video.fb, &video.info, cursor.0, cursor.1);
            // a tela "Carregando..." já está visível: pode começar a carregar de verdade
            start_doom = doom::is_loading() && os.doom_focus_content().is_some();
        } else if doom_frame {
            if let Some(c) = doom_rect {
                if cursor_moved {
                    cv.present_rect(video.fb, &video.info, Rect::new(cursor.0, cursor.1, gfx::CURSOR_W, gfx::CURSOR_H));
                }
                if let Some(fr) = doom::frame() {
                    cv.set_clip(c);
                    cv.blit_scaled(Os::doom_dest(c), fr, doom::W, doom::H);
                    cv.reset_clip();
                    cv.present_rect(video.fb, &video.info, c);
                    gfx::draw_cursor(video.fb, &video.info, os.mouse_x, os.mouse_y);
                    cursor = (os.mouse_x, os.mouse_y);
                }
            }
        } else if cursor_moved {
            // só o mouse andou: apaga o cursor antigo copiando a cena e desenha no lugar novo
            cv.present_rect(video.fb, &video.info, Rect::new(cursor.0, cursor.1, gfx::CURSOR_W, gfx::CURSOR_H));
            cursor = (os.mouse_x, os.mouse_y);
            gfx::draw_cursor(video.fb, &video.info, cursor.0, cursor.1);
        }

        if start_doom {
            doom::start(); // leva alguns segundos
            last_sec_tick = interrupts::ticks();
            os.render(&mut cv, &wall);
            cv.present(video.fb, &video.info);
            cursor = (os.mouse_x, os.mouse_y);
            gfx::draw_cursor(video.fb, &video.info, cursor.0, cursor.1);
        }

        if !got_event && !doom_on {
            interrupts::wait_for_event();
        }
    }
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    serial_println!("[PANIC] {}", info);
    halt_loop();
}

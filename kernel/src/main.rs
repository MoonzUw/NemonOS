#![feature(abi_x86_interrupt)]
#![no_std]
#![no_main]

extern crate alloc;

mod allocator;
mod disk;
mod fs;
mod interrupts;
mod serial;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use bootloader_api::BootInfo;
use bootloader_api::config::BootloaderConfig;
use bootloader_api::info::{FrameBufferInfo, PixelFormat};
use core::panic::PanicInfo;
use interrupts::KeyEvent;

pub static BOOTLOADER_CONFIG: BootloaderConfig = BootloaderConfig::new_default();

bootloader_api::entry_point!(kernel_main, config = &BOOTLOADER_CONFIG);

fn put_pixel(buf: &mut [u8], info: FrameBufferInfo, x: usize, y: usize, rgb: [u8; 3]) {
    if x >= info.width || y >= info.height {
        return;
    }
    let offset = (y * info.stride + x) * info.bytes_per_pixel;
    if offset + 3 <= buf.len() {
        match info.pixel_format {
            PixelFormat::Rgb => {
                buf[offset] = rgb[0];
                buf[offset + 1] = rgb[1];
                buf[offset + 2] = rgb[2];
            }
            PixelFormat::Bgr => {
                buf[offset] = rgb[2];
                buf[offset + 1] = rgb[1];
                buf[offset + 2] = rgb[0];
            }
            _ => {}
        }
    }
}

fn fill_rect(buf: &mut [u8], info: FrameBufferInfo, x0: usize, y0: usize, w: usize, h: usize, rgb: [u8; 3]) {
    for y in y0..y0.saturating_add(h) {
        for x in x0..x0.saturating_add(w) {
            put_pixel(buf, info, x, y, rgb);
        }
    }
}

fn glyph_8x8(c: u8) -> [u8; 8] {
    match c {
        b' ' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
b'A' | b'a' => [0x18, 0x3C, 0x66, 0x66, 0x7E, 0x66, 0x66, 0x00],
b'B' | b'b' => [0x7C, 0x66, 0x66, 0x7C, 0x66, 0x66, 0x7C, 0x00],
b'C' | b'c' => [0x3C, 0x66, 0x60, 0x60, 0x60, 0x66, 0x3C, 0x00],
b'D' | b'd' => [0x78, 0x6C, 0x66, 0x66, 0x66, 0x6C, 0x78, 0x00],
b'E' | b'e' => [0x7E, 0x60, 0x60, 0x78, 0x60, 0x60, 0x7E, 0x00],
b'F' | b'f' => [0x7E, 0x60, 0x60, 0x78, 0x60, 0x60, 0x60, 0x00],
b'G' | b'g' => [0x3C, 0x66, 0x60, 0x6E, 0x66, 0x66, 0x3E, 0x00],
b'H' | b'h' => [0x66, 0x66, 0x66, 0x7E, 0x66, 0x66, 0x66, 0x00],
b'I' | b'i' => [0x3C, 0x18, 0x18, 0x18, 0x18, 0x18, 0x3C, 0x00],
b'J' | b'j' => [0x1E, 0x0C, 0x0C, 0x0C, 0x6C, 0x6C, 0x38, 0x00],
b'K' | b'k' => [0x66, 0x6C, 0x78, 0x70, 0x78, 0x6C, 0x66, 0x00],
b'L' | b'l' => [0x60, 0x60, 0x60, 0x60, 0x60, 0x60, 0x7E, 0x00],
b'M' | b'm' => [0x63, 0x77, 0x7F, 0x6B, 0x63, 0x63, 0x63, 0x00],
b'N' | b'n' => [0x66, 0x76, 0x7E, 0x7E, 0x6E, 0x66, 0x66, 0x00],
b'O' | b'o' => [0x3C, 0x66, 0x66, 0x66, 0x66, 0x66, 0x3C, 0x00],
b'P' | b'p' => [0x7C, 0x66, 0x66, 0x7C, 0x60, 0x60, 0x60, 0x00],
b'Q' | b'q' => [0x3C, 0x66, 0x66, 0x66, 0x6A, 0x6C, 0x36, 0x00],
b'R' | b'r' => [0x7C, 0x66, 0x66, 0x7C, 0x6C, 0x66, 0x66, 0x00],
b'S' | b's' => [0x3C, 0x66, 0x60, 0x3C, 0x06, 0x66, 0x3C, 0x00],
b'T' | b't' => [0x7E, 0x18, 0x18, 0x18, 0x18, 0x18, 0x18, 0x00],
b'U' | b'u' => [0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x3C, 0x00],
b'V' | b'v' => [0x66, 0x66, 0x66, 0x66, 0x66, 0x3C, 0x18, 0x00],
b'W' | b'w' => [0x63, 0x63, 0x63, 0x6B, 0x7F, 0x77, 0x63, 0x00],
b'X' | b'x' => [0x66, 0x66, 0x3C, 0x18, 0x3C, 0x66, 0x66, 0x00],
b'Y' | b'y' => [0x66, 0x66, 0x66, 0x3C, 0x18, 0x18, 0x18, 0x00],
b'Z' | b'z' => [0x7E, 0x06, 0x0C, 0x18, 0x30, 0x60, 0x7E, 0x00],
b'0' => [0x3C, 0x66, 0x6E, 0x76, 0x66, 0x66, 0x3C, 0x00],
b'1' => [0x18, 0x38, 0x18, 0x18, 0x18, 0x18, 0x7E, 0x00],
b'2' => [0x3C, 0x66, 0x06, 0x1C, 0x30, 0x60, 0x7E, 0x00],
b'3' => [0x3C, 0x66, 0x06, 0x1C, 0x06, 0x66, 0x3C, 0x00],
b'4' => [0x0C, 0x1C, 0x3C, 0x6C, 0x7E, 0x0C, 0x0C, 0x00],
b'5' => [0x7E, 0x60, 0x7C, 0x06, 0x06, 0x66, 0x3C, 0x00],
b'6' => [0x3C, 0x60, 0x7C, 0x66, 0x66, 0x66, 0x3C, 0x00],
b'7' => [0x7E, 0x06, 0x0C, 0x18, 0x30, 0x30, 0x30, 0x00],
b'8' => [0x3C, 0x66, 0x66, 0x3C, 0x66, 0x66, 0x3C, 0x00],
b'9' => [0x3C, 0x66, 0x66, 0x3E, 0x06, 0x0C, 0x38, 0x00],
b'>' => [0x40, 0x20, 0x10, 0x08, 0x10, 0x20, 0x40, 0x00],
b'-' => [0x00, 0x00, 0x00, 0x7E, 0x00, 0x00, 0x00, 0x00],
b'_' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x7E, 0x00],
b'/' => [0x00, 0x06, 0x0C, 0x18, 0x30, 0x60, 0x00, 0x00],
b'.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x18, 0x18, 0x00],
b',' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x18, 0x30, 0x00],
b'!' => [0x18, 0x18, 0x18, 0x18, 0x18, 0x00, 0x18, 0x00],
b'?' => [0x3C, 0x66, 0x06, 0x1C, 0x18, 0x00, 0x18, 0x00],
b':' => [0x00, 0x18, 0x18, 0x00, 0x18, 0x18, 0x00, 0x00],
b'+' => [0x00, 0x18, 0x18, 0x7E, 0x18, 0x18, 0x00, 0x00],
b'=' => [0x00, 0x00, 0x7E, 0x00, 0x7E, 0x00, 0x00, 0x00],
b'[' => [0x3C, 0x30, 0x30, 0x30, 0x30, 0x30, 0x3C, 0x00],
b']' => [0x3C, 0x0C, 0x0C, 0x0C, 0x0C, 0x0C, 0x3C, 0x00],
b'(' => [0x0C, 0x18, 0x30, 0x30, 0x30, 0x18, 0x0C, 0x00],
b')' => [0x30, 0x18, 0x0C, 0x0C, 0x0C, 0x18, 0x30, 0x00],
b'<' => [0x08, 0x10, 0x20, 0x40, 0x20, 0x10, 0x08, 0x00],
b';' => [0x00, 0x18, 0x18, 0x00, 0x18, 0x18, 0x30, 0x00],
b'\'' => [0x18, 0x18, 0x30, 0x00, 0x00, 0x00, 0x00, 0x00],
b'"' => [0x66, 0x66, 0x22, 0x00, 0x00, 0x00, 0x00, 0x00],
b'*' => [0x00, 0x66, 0x3C, 0xFF, 0x3C, 0x66, 0x00, 0x00],
b'\\' => [0x00, 0x60, 0x30, 0x18, 0x0C, 0x06, 0x00, 0x00],
b'|' => [0x18, 0x18, 0x18, 0x18, 0x18, 0x18, 0x18, 0x00],
b'#' => [0x36, 0x36, 0x7F, 0x36, 0x7F, 0x36, 0x36, 0x00],
b'%' => [0x62, 0x66, 0x0C, 0x18, 0x30, 0x66, 0x46, 0x00],
b'&' => [0x38, 0x6C, 0x38, 0x76, 0xDC, 0xCC, 0x76, 0x00],
b'@' => [0x3C, 0x66, 0x6E, 0x6E, 0x60, 0x62, 0x3C, 0x00],
b'$' => [0x18, 0x3E, 0x60, 0x3C, 0x06, 0x7C, 0x18, 0x00],
b'^' => [0x18, 0x3C, 0x66, 0x00, 0x00, 0x00, 0x00, 0x00],
b'~' => [0x00, 0x00, 0x32, 0x4C, 0x00, 0x00, 0x00, 0x00],
b'`' => [0x30, 0x18, 0x0C, 0x00, 0x00, 0x00, 0x00, 0x00],
// Caractere desconhecido: caixa vazia (antes parecia a letra "B").
_ => [0x7E, 0x42, 0x42, 0x42, 0x42, 0x42, 0x7E, 0x00],
}
}

fn draw_char_scaled(buf: &mut [u8], info: FrameBufferInfo, ch: u8, x0: usize, y0: usize, scale: usize, fg: [u8; 3]) {
    let glyph = glyph_8x8(ch);
    for row in 0..8 {
        let bits = glyph[row];
        for col in 0..8 {
            if (bits & (0x80 >> col)) != 0 {
                for dy in 0..scale {
                    for dx in 0..scale {
                        put_pixel(buf, info, x0 + col * scale + dx, y0 + row * scale + dy, fg);
                    }
                }
            }
        }
    }
}

fn draw_bytes_scaled(buf: &mut [u8], info: FrameBufferInfo, text: &[u8], x0: usize, y0: usize, scale: usize, fg: [u8; 3]) {
    for (idx, &ch) in text.iter().enumerate() {
        draw_char_scaled(buf, info, ch, x0 + idx * 8 * scale, y0, scale, fg);
    }
}

fn draw_text_scaled(buf: &mut [u8], info: FrameBufferInfo, text: &str, x0: usize, y0: usize, scale: usize, fg: [u8; 3]) {
    draw_bytes_scaled(buf, info, text.as_bytes(), x0, y0, scale, fg);
}

fn draw_nemonos_wallpaper(buf: &mut [u8], info: FrameBufferInfo) {
    let w = info.width;
    let h = info.height;
    if w == 0 || h == 0 { return; }
    let bpp = info.bytes_per_pixel;
    let stride = info.stride;
    let is_bgr = matches!(info.pixel_format, PixelFormat::Bgr);

    let c1x = ((w * 64) / 100) as i64;
    let c1y = ((h * 37) / 100) as i64;
    let c2x = ((w * 74) / 100) as i64;
    let c2y = ((h * 21) / 100) as i64;
    let c3x = ((w * 43) / 100) as i64;
    let c3y = ((h * 44) / 100) as i64;

    for y in 0..h {
        let ty = ((y * 256) / h) as u64;
        let row_off = y * stride * bpp;

        for x in 0..w {
            let tx = ((x * 256) / w) as u64;

            // Base lilás/roxo/azul suave parecido com o wallpaper do CachyOS
            let mut r: u64 = 78 + (ty * 46) / 256 + ((256 - tx) * 18) / 256;
            let mut g: u64 = 66 + (ty * 34) / 256 + ((256 - tx) * 14) / 256;
            let mut b: u64 = 128 + ((256 - ty) * 28) / 256 + (tx * 22) / 256;

            // Faixa âmbar/dourada suave no canto inferior esquerdo
            if y > (h * 68) / 100 && x < (w * 54) / 100 {
                let dy_b = ((y - (h * 68) / 100) * 256) / ((h * 32) / 100).max(1);
                let dx_b = (((w * 54) / 100).saturating_sub(x) * 256) / ((w * 54) / 100).max(1);
                let amt = (dy_b as u64 * dx_b as u64) / 256;
                r = r + (amt * 125) / 256;
                g = g + (amt * 72) / 256;
                b = b.saturating_sub((amt * 48) / 256);
            }

            // Estrela principal brilhante com raios e halo
            let dx1 = x as i64 - c1x;
            let dy1 = y as i64 - c1y;
            let d1_2 = (dx1 * dx1 + dy1 * dy1) as u64;
            if d1_2 < 16000 {
                let g1 = ((16000 - d1_2) * 85) / 16000;
                r = r.saturating_add(g1);
                g = g.saturating_add(g1);
                b = b.saturating_add(g1);
            }
            if (dx1.abs() < 2 && dy1.abs() < 85) || (dy1.abs() < 2 && dx1.abs() < 160) {
                let rx = dx1.unsigned_abs() * 100 / 160;
                let ry = dy1.unsigned_abs() * 100 / 85;
                let m = rx.max(ry).min(100);
                let ray = ((100 - m) * 150) / 100;
                r = r.saturating_add(ray);
                g = g.saturating_add(ray);
                b = b.saturating_add(ray);
            }
            if d1_2 < 180 {
                r = 250; g = 252; b = 255;
            }

            // Segunda estrela secundária mais suave
            let dx2 = x as i64 - c2x;
            let dy2 = y as i64 - c2y;
            let d2_2 = (dx2 * dx2 + dy2 * dy2) as u64;
            if d2_2 < 5200 {
                let g2 = ((5200 - d2_2) * 55) / 5200;
                r = r.saturating_add(g2);
                g = g.saturating_add(g2);
                b = b.saturating_add(g2);
            }

            // Terceira estrela suave à esquerda
            let dx3 = x as i64 - c3x;
            let dy3 = y as i64 - c3y;
            let d3_2 = (dx3 * dx3 + dy3 * dy3) as u64;
            if d3_2 < 7500 {
                let g3 = ((7500 - d3_2) * 48) / 7500;
                r = r.saturating_add(g3);
                g = g.saturating_add(g3);
                b = b.saturating_add(g3);
            }

            let idx = row_off + x * bpp;
            if idx + 2 < buf.len() {
                let rb = r.min(255) as u8;
                let gb = g.min(255) as u8;
                let bb = b.min(255) as u8;
                if is_bgr {
                    buf[idx] = bb;
                    buf[idx + 1] = gb;
                    buf[idx + 2] = rb;
                } else {
                    buf[idx] = rb;
                    buf[idx + 1] = gb;
                    buf[idx + 2] = bb;
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Shell
// ---------------------------------------------------------------------------

const COL_TEXT: [u8; 3] = [0xf8, 0xf9, 0xfa];
const COL_OK: [u8; 3] = [0x34, 0xa8, 0x53];
const COL_ERR: [u8; 3] = [0xea, 0x43, 0x35];
const COL_WARN: [u8; 3] = [0xfb, 0xbc, 0x05];
const COL_INFO: [u8; 3] = [0x4c, 0x8b, 0xf5];

/// Limites para o heap de 256 KiB não esgotar com o uso do shell.
const MAX_LOGS: usize = 200;
const MAX_HISTORY: usize = 32;
const MAX_LINE: usize = 96;

struct LogEntry {
    text: String,
    color: [u8; 3],
}

fn push_log(logs: &mut Vec<LogEntry>, text: String, color: [u8; 3]) {
    logs.push(LogEntry { text, color });
    if logs.len() > MAX_LOGS {
        let excess = logs.len() - MAX_LOGS;
        logs.drain(..excess);
    }
}

fn report(logs: &mut Vec<LogEntry>, res: Result<(), &'static str>, ok_msg: &str, ok_color: [u8; 3]) {
    match res {
        Ok(()) => push_log(logs, String::from(ok_msg), ok_color),
        Err(e) => push_log(logs, String::from(e), COL_ERR),
    }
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

#[allow(dead_code)]
const COMMANDS: &[&str] = &[
    "help", "clear", "info", "echo", "reboot", "ls", "touch", "write", "cat", "rm", "diskread", "setup",
    "install", "hexdump", "diskwrite", "save", "load", "menu", "icons",
];

#[allow(dead_code)]
fn autocomplete_command(current: &str) -> Option<&'static str> {
    let trimmed = current.trim_start();
    if trimmed.is_empty() || trimmed.contains(' ') {
        return None;
    }
    COMMANDS.iter().copied().find(|cmd| cmd.starts_with(trimmed))
}

enum ShellAction {
    None,
    ClearLogs,
    OpenSetup,
    ToggleMenu,
    GoDesktop,
}

/// Instalação compartilhada entre o assistente (SETUP) e o comando `install`.
fn install_system() -> Result<usize, &'static str> {
    fs::write("version", "0.2.0-x86_64")?;
    fs::write("motd", "INSTALLED NEMONOS READY")?;
    disk::write_sector_ascii(63, "NEMONOS_INSTALLED_V1")?;
    fs::save_to_disk()
}

fn run_command(cmd: &str, logs: &mut Vec<LogEntry>) -> ShellAction {
    let (name, rest) = split_first_arg(cmd);
    let lname = name.to_ascii_lowercase();
    match lname.as_str() {
        "help" => push_log(
            logs,
            String::from("HELP CLEAR INFO ECHO REBOOT LS TOUCH WRITE CAT RM DISKREAD HEXDUMP DISKWRITE SAVE LOAD INSTALL SETUP MENU ICONS"),
            COL_TEXT,
        ),
        "clear" => return ShellAction::ClearLogs,
        "info" => push_log(logs, String::from("NEMONOS X86_64 DESKTOP + NMONFS1"), COL_INFO),
        "echo" => push_log(logs, String::from(rest), COL_OK),
        "reboot" => interrupts::reboot(),
        "ls" => push_log(logs, fs::ls_summary(), COL_TEXT),
        "touch" => {
            let (file, _) = split_first_arg(rest);
            report(logs, fs::touch(file), "CREATED", COL_OK);
        }
        "write" => {
            let (file, data) = split_first_arg(rest);
            report(logs, fs::write(file, data).map(|_| ()), "WRITTEN", COL_OK);
        }
        "cat" => {
            let (file, _) = split_first_arg(rest);
            match fs::cat(file) {
                Ok(content) => {
                    let clean: String = content.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
                    push_log(logs, clean, COL_TEXT);
                }
                Err(e) => push_log(logs, String::from(e), COL_ERR),
            }
        }
        "rm" => {
            let (file, _) = split_first_arg(rest);
            report(logs, fs::rm(file), "REMOVED", COL_WARN);
        }
        "diskread" => {
            let (lba_str, _) = split_first_arg(rest);
            match parse_u32_dec(lba_str) {
                Some(lba) => match disk::sector_preview_line(lba) {
                    Ok(line) => push_log(logs, line, COL_OK),
                    Err(e) => push_log(logs, String::from(e), COL_ERR),
                },
                None => push_log(logs, String::from("USAGE: DISKREAD <LBA>"), COL_WARN),
            }
        }
        "hexdump" => {
            let (lba_str, tail) = split_first_arg(rest);
            let offset = if tail.is_empty() { Some(0) } else { parse_u32_dec(split_first_arg(tail).0) };
            match (parse_u32_dec(lba_str), offset) {
                (Some(lba), Some(off)) => match disk::hexdump_line(lba, off as usize) {
                    Ok(line) => push_log(logs, line, COL_OK),
                    Err(e) => push_log(logs, String::from(e), COL_ERR),
                },
                _ => push_log(logs, String::from("USAGE: HEXDUMP <LBA> [OFFSET]"), COL_WARN),
            }
        }
        "diskwrite" => {
            let (lba_str, text) = split_first_arg(rest);
            match parse_u32_dec(lba_str) {
                Some(lba) => report(logs, disk::write_sector_ascii(lba, text), "DISK WRITTEN", COL_OK),
                None => push_log(logs, String::from("USAGE: DISKWRITE <LBA> <TXT>"), COL_WARN),
            }
        }
        "save" => match fs::save_to_disk() {
            Ok(n) => push_log(logs, format!("SAVED {} FILES", n), COL_OK),
            Err(e) => push_log(logs, String::from(e), COL_ERR),
        },
        "load" => match fs::load_from_disk() {
            Ok(n) => push_log(logs, format!("LOADED {} FILES", n), COL_OK),
            Err(e) => push_log(logs, String::from(e), COL_ERR),
        },
        "install" => match install_system() {
            Ok(n) => push_log(logs, format!("INSTALLED ({} FILES) OK", n), COL_OK),
            Err(e) => push_log(logs, String::from(e), COL_ERR),
        },
        "setup" => return ShellAction::OpenSetup,
        "menu" => return ShellAction::ToggleMenu,
        "icons" => return ShellAction::GoDesktop,
        _ => push_log(logs, format!("UNKNOWN COMMAND: {}", name), COL_ERR),
    }
    ShellAction::None
}

// ---------------------------------------------------------------------------
// Desenho da interface
// ---------------------------------------------------------------------------

fn draw_rect_outline(buf: &mut [u8], info: FrameBufferInfo, x0: usize, y0: usize, w: usize, h: usize, rgb: [u8; 3]) {
    if w == 0 || h == 0 {
        return;
    }
    fill_rect(buf, info, x0, y0, w, 2, rgb);
    fill_rect(buf, info, x0, y0 + h.saturating_sub(2), w, 2, rgb);
    fill_rect(buf, info, x0, y0, 2, h, rgb);
    fill_rect(buf, info, x0 + w.saturating_sub(2), y0, 2, h, rgb);
}

fn draw_windows_installer(buf: &mut [u8], info: FrameBufferInfo, step: u8, progress_pct: usize, status_msg: &str) {
    let bg = [0x0f, 0x25, 0x44];
    let win_bg = [0x1e, 0x22, 0x2b];
    let border = [0x8c, 0x9e, 0xb5];
    let title_bar = [0x00, 0x67, 0xc0];
    let bar_track = [0x12, 0x15, 0x1c];
    let bar_fill = [0x2e, 0xcc, 0x71];

    fill_rect(buf, info, 0, 0, info.width, info.height, bg);

    let win_w = info.width.saturating_mul(76) / 100;
    let win_h = info.height.saturating_mul(68) / 100;
    let win_x = info.width.saturating_sub(win_w) / 2;
    let win_y = info.height.saturating_sub(win_h) / 2;
    let scale = if info.height >= 900 { 3 } else { 2 };
    let pad = 24;

    fill_rect(buf, info, win_x, win_y, win_w, win_h, win_bg);
    draw_rect_outline(buf, info, win_x, win_y, win_w, win_h, border);

    let title_h = 8 * scale + 20;
    fill_rect(buf, info, win_x + 2, win_y + 2, win_w.saturating_sub(4), title_h, title_bar);
    draw_text_scaled(buf, info, "NEMONOS SETUP WIZARD", win_x + pad, win_y + 12, scale, [0xff, 0xff, 0xff]);
    if win_w > pad + 40 {
        draw_text_scaled(buf, info, "[X]", win_x + win_w.saturating_sub(pad + 24), win_y + 12, scale, [0xff, 0xff, 0xff]);
    }

    let body_y = win_y + title_h + 28;
    let step_label = match step {
        0 => "STEP 1/3: PREPARE SYSTEM FILES",
        1 => "STEP 2/3: WRITE LBA63 + NMONFS1",
        _ => "STEP 3/3: INSTALLATION COMPLETE",
    };
    draw_text_scaled(buf, info, step_label, win_x + pad, body_y, scale, [0x4c, 0x8b, 0xf5]);
    draw_text_scaled(buf, info, status_msg, win_x + pad, body_y + 8 * scale + 16, scale, [0xf8, 0xf9, 0xfa]);

    let bar_x = win_x + pad;
    let bar_y = win_y + win_h.saturating_sub(8 * scale + 96);
    let bar_w = win_w.saturating_sub(pad * 2);
    let bar_h = 28;
    fill_rect(buf, info, bar_x, bar_y, bar_w, bar_h, bar_track);
    draw_rect_outline(buf, info, bar_x, bar_y, bar_w, bar_h, border);

    let clamped = progress_pct.min(100);
    let inner_w = bar_w.saturating_sub(4);
    let fill_w = inner_w.saturating_mul(clamped) / 100;
    if fill_w > 0 {
        fill_rect(buf, info, bar_x + 2, bar_y + 2, fill_w, bar_h.saturating_sub(4), bar_fill);
    }

    let hint = if step >= 2 { "ENTER: RETURN TO SHELL" } else { "ENTER: INSTALL NMONFS1" };
    // Antes o texto ficava em coordenada fixa (36, 360), fora da janela em várias resoluções.
    draw_text_scaled(buf, info, hint, win_x + pad, bar_y + bar_h + 16, 2, [0xfb, 0xbc, 0x05]);
}

fn draw_taskbar(buf: &mut [u8], info: FrameBufferInfo, active_app: &str, ticks: u64) {
    let scale = 2;
    let bar_h = 8 * scale + 16;
    let y0 = info.height.saturating_sub(bar_h);
    let bar_bg = [0x18, 0x1c, 0x24];
    let top_line = [0x3a, 0x45, 0x56];
    let start_bg = [0x00, 0x67, 0xc0];
    let pill_bg = [0x26, 0x2d, 0x3a];

    fill_rect(buf, info, 0, y0, info.width, bar_h, bar_bg);
    fill_rect(buf, info, 0, y0, info.width, 2, top_line);

    let btn_w = 10 * 8 * scale + 16;
    fill_rect(buf, info, 8, y0 + 4, btn_w, bar_h.saturating_sub(8), start_bg);
    draw_text_scaled(buf, info, "NEMONOS", 16, y0 + 8, scale, [0xff, 0xff, 0xff]);

    let app_x = 16 + btn_w + 12;
    let app_w = 18 * 8 * scale + 16;
    fill_rect(buf, info, app_x, y0 + 4, app_w, bar_h.saturating_sub(8), pill_bg);
    draw_text_scaled(buf, info, active_app, app_x + 8, y0 + 8, scale, [0x4c, 0x8b, 0xf5]);

    // Antes o laço que gera os dígitos estava dentro do `if ticks == 0`,
    // então o contador nunca passava de "T:".
    let clk = format!("T:{}", ticks);
    let right_x = info.width.saturating_sub(clk.len() * 8 * scale + 16);
    draw_text_scaled(buf, info, &clk, right_x, y0 + 8, scale, [0x34, 0xa8, 0x53]);
}

fn draw_sys_window(buf: &mut [u8], info: FrameBufferInfo, ticks: u64) {
    let win_bg = [0x1c, 0x22, 0x2d];
    let border = [0x6c, 0x82, 0x9e];
    let title_bar = [0x24, 0x58, 0x99];
    let bar_h = 40;
    let usable_h = info.height.saturating_sub(bar_h);
    draw_nemonos_wallpaper(buf, info);

    let win_w = info.width.saturating_mul(72) / 100;
    let win_h = usable_h.saturating_mul(72) / 100;
    let win_x = info.width.saturating_sub(win_w) / 2;
    let win_y = usable_h.saturating_sub(win_h) / 2;
    let scale = if info.height >= 900 { 3 } else { 2 };
    let pad = 24;

    fill_rect(buf, info, win_x, win_y, win_w, win_h, win_bg);
    draw_rect_outline(buf, info, win_x, win_y, win_w, win_h, border);
    let title_h = 8 * scale + 18;
    fill_rect(buf, info, win_x + 2, win_y + 2, win_w.saturating_sub(4), title_h, title_bar);
    draw_text_scaled(buf, info, "NEMONOS SYSTEM MONITOR", win_x + pad, win_y + 10, scale, [0xff, 0xff, 0xff]);

    let y1 = win_y + title_h + 24;
    let row = 8 * scale + 14;
    draw_text_scaled(buf, info, "ARCH: X86_64   FS: NMONFS1 (LBA 64+)", win_x + pad, y1, scale, [0x4c, 0x8b, 0xf5]);
    draw_text_scaled(buf, info, "DISK: ATA PIO LBA28 (0x1F0..0x1F7)", win_x + pad, y1 + row, scale, [0x34, 0xa8, 0x53]);
    // A janela antigamente anunciava F1/F2/F3, que não são tratadas em lugar nenhum.
    draw_text_scaled(buf, info, "ESC: DESKTOP   TAB: MENU", win_x + pad, y1 + row * 2, scale, [0xfb, 0xbc, 0x05]);
    let _ = ticks;
}

fn draw_shell_window(buf: &mut [u8], info: FrameBufferInfo, bar_h: usize, line: &str, logs: &[LogEntry], scroll_offset: usize) {
    let win_bg = [0x0c, 0x10, 0x18];
    let border = [0x6c, 0x82, 0x9e];
    let title_bar = [0x1f, 0x7a, 0x3f];
    let scale = 2;
    let cw = 8 * scale; // largura de uma célula de caractere
    let line_h = 8 * scale + 6;
    let pad = 12;

    let usable_h = info.height.saturating_sub(bar_h);
    let win_x = 40;
    let win_y = 24;
    let win_w = info.width.saturating_sub(win_x * 2);
    let win_h = usable_h.saturating_sub(win_y + 16);
    if win_w < cw * 8 || win_h < line_h * 6 {
        return;
    }

    fill_rect(buf, info, win_x, win_y, win_w, win_h, win_bg);
    draw_rect_outline(buf, info, win_x, win_y, win_w, win_h, border);
    let title_h = 8 * scale + 14;
    fill_rect(buf, info, win_x + 2, win_y + 2, win_w - 4, title_h, title_bar);
    draw_text_scaled(buf, info, "NEMONOS SHELL  ESC:DESKTOP TAB:MENU PGUP/PGDN:SCROLL", win_x + pad, win_y + 9, scale, [0xff, 0xff, 0xff]);

    let inner_x = win_x + pad;
    let max_cols = ((win_w - pad * 2) / cw).max(1);
    let body_top = win_y + title_h + 12;
    let prompt_y = win_y + win_h - line_h - 10;
    fill_rect(buf, info, win_x + 2, prompt_y - 6, win_w - 4, 2, border);

    // Quebra cada entrada em linhas visuais de até `max_cols` caracteres.
    let mut vlines: Vec<(&[u8], [u8; 3])> = Vec::new();
    for entry in logs {
        let bytes = entry.text.as_bytes();
        if bytes.is_empty() {
            vlines.push((bytes, entry.color));
        } else {
            for chunk in bytes.chunks(max_cols) {
                vlines.push((chunk, entry.color));
            }
        }
    }

    let out_h = prompt_y.saturating_sub(8 + body_top);
    let visible = (out_h / line_h).max(1);
    let total = vlines.len();
    let max_offset = total.saturating_sub(visible);
    let eff_offset = scroll_offset.min(max_offset);
    let end_idx = total - eff_offset;
    let start_idx = end_idx.saturating_sub(visible);
    for (row_idx, (bytes, color)) in vlines[start_idx..end_idx].iter().enumerate() {
        draw_bytes_scaled(buf, info, bytes, inner_x, body_top + row_idx * line_h, scale, *color);
    }

    let mut prompt = String::from("> ");
    prompt.push_str(line);
    prompt.push('_');
    let pb = prompt.as_bytes();
    let skip = pb.len().saturating_sub(max_cols);
    draw_bytes_scaled(buf, info, &pb[skip..], inner_x, prompt_y, scale, COL_WARN);
}

fn draw_desktop_icons(buf: &mut [u8], info: FrameBufferInfo, selected: usize, bar_h: usize) {
    let usable_h = info.height.saturating_sub(bar_h);
    draw_nemonos_wallpaper(buf, info);

    let cx2 = (info.width * 74) / 100;
    let cy2 = (usable_h * 22) / 100;
    draw_rect_outline(buf, info, cx2.saturating_sub(36), cy2.saturating_sub(36), 72, 72, [0x88, 0x98, 0xe8]);
    let cx3 = (info.width * 42) / 100;
    let cy3 = (usable_h * 45) / 100;
    draw_rect_outline(buf, info, cx3.saturating_sub(48), cy3.saturating_sub(48), 96, 96, [0x7c, 0x8c, 0xd8]);

    let labels = ["SETUP", "SHELL", "SYSINFO"];
    let accents = [[0x00, 0x67, 0xc0], [0x34, 0xa8, 0x53], [0xfb, 0xbc, 0x05]];

    for (idx, &lbl) in labels.iter().enumerate() {
        let (x0, y0) = icon_origin(idx);
        let is_sel = idx == selected;
        let card_bg = if is_sel { [0x26, 0x35, 0x4d] } else { [0x17, 0x22, 0x33] };
        let border_c = if is_sel { [0x4c, 0x8b, 0xf5] } else { [0x3a, 0x4b, 0x63] };
        fill_rect(buf, info, x0, y0, ICON_W, ICON_H, card_bg);
        draw_rect_outline(buf, info, x0, y0, ICON_W, ICON_H, border_c);
        fill_rect(buf, info, x0 + 6, y0 + 6, 12, ICON_H.saturating_sub(12), accents[idx]);
        draw_text_scaled(buf, info, lbl, x0 + 24, y0 + (ICON_H.saturating_sub(8 * ICON_SCALE)) / 2, ICON_SCALE, [0xf8, 0xf9, 0xfa]);
    }
}

const ICON_SCALE: usize = 2;
const ICON_W: usize = 12 * 8 * ICON_SCALE + 16;
const ICON_H: usize = 8 * ICON_SCALE + 28;

fn icon_origin(idx: usize) -> (usize, usize) {
    (28, 28 + idx * (ICON_H + 16))
}

fn draw_start_menu(buf: &mut [u8], info: FrameBufferInfo, selected_item: usize, bar_h: usize) {
    let scale = 2;
    let menu_w = 24 * 8 * scale + 24;
    let items = ["OPEN SETUP", "OPEN SHELL", "OPEN SYSINFO", "REBOOT SYSTEM"];
    let row_h = 8 * scale + 14;
    let menu_h = items.len() * row_h + 24;
    let x0 = 8;
    let y0 = info.height.saturating_sub(bar_h + menu_h + 6);

    fill_rect(buf, info, x0, y0, menu_w, menu_h, [0x1b, 0x20, 0x2c]);
    draw_rect_outline(buf, info, x0, y0, menu_w, menu_h, [0x4c, 0x8b, 0xf5]);
    draw_text_scaled(buf, info, "NEMONOS MENU", x0 + 12, y0 + 8, scale, [0xfb, 0xbc, 0x05]);

    for (idx, &label) in items.iter().enumerate() {
        let iy = y0 + 26 + idx * row_h;
        if idx == selected_item {
            fill_rect(buf, info, x0 + 6, iy - 3, menu_w.saturating_sub(12), row_h - 2, [0x00, 0x67, 0xc0]);
        }
        let fg = if idx == selected_item { [0xff, 0xff, 0xff] } else { [0xe2, 0xe8, 0xf0] };
        draw_text_scaled(buf, info, label, x0 + 14, iy, scale, fg);
    }
}

fn draw_cursor(buf: &mut [u8], info: FrameBufferInfo, cx: usize, cy: usize) {
    for row in 0..11usize {
        let span = (row / 2) + 1;
        for col in 0..span {
            let px = cx + col;
            let py = cy + row;
            if px < info.width && py < info.height {
                let color = if col == 0 || col + 1 == span || row == 10 {
                    [0x18, 0x18, 0x24]
                } else {
                    [0xff, 0xff, 0xff]
                };
                put_pixel(buf, info, px, py, color);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_desktop_scene(
    buf: &mut [u8],
    info: FrameBufferInfo,
    bar_h: usize,
    icon_selected: usize,
    active_win: &str,
    installer_step: u8,
    installer_pct: usize,
    installer_status: &str,
    start_menu_open: bool,
    menu_selected: usize,
    ui_ticks: u64,
    shell_line: &str,
    logs: &[LogEntry],
    scroll_offset: usize,
) {
    // Cada tela desenha o próprio fundo; antes os ícones eram desenhados e logo
    // apagados por um segundo desenho do wallpaper nas janelas.
    match active_win {
        "SETUP" => draw_windows_installer(buf, info, installer_step, installer_pct, installer_status),
        "SYSINFO" => draw_sys_window(buf, info, ui_ticks),
        "SHELL" => {
            draw_nemonos_wallpaper(buf, info);
            draw_shell_window(buf, info, bar_h, shell_line, logs, scroll_offset);
        }
        _ => draw_desktop_icons(buf, info, icon_selected, bar_h),
    }
    if start_menu_open {
        draw_start_menu(buf, info, menu_selected, bar_h);
    }
    draw_taskbar(buf, info, active_win, ui_ticks);
    if active_win == "DESKTOP" && !start_menu_open {
        // Ponteiro acompanha exatamente o ícone selecionado.
        let (ix, iy) = icon_origin(icon_selected);
        draw_cursor(buf, info, ix + ICON_W - 40, iy + ICON_H / 2);
    }
}

fn halt_loop() -> ! {
    loop {
        x86_64::instructions::hlt();
    }
}

fn kernel_main(boot_info: &'static mut BootInfo) -> ! {
    // Heap, serial e interrupções são inicializados antes de qualquer coisa que possa
    // falhar, inclusive o caso sem framebuffer (antes ficava mudo, sem log algum).
    allocator::init_heap();
    serial::init();
    interrupts::init();

    let Some(framebuffer) = boot_info.framebuffer.as_mut() else {
        serial_println!("[NemonOS] bootloader nao forneceu framebuffer");
        halt_loop();
    };
    let info = framebuffer.info();
    let buffer = framebuffer.buffer_mut();

    serial_println!("[NemonOS] Booting x86_64 ({}x{})", info.width, info.height);

    let mut line = String::new();
    let mut history: Vec<String> = Vec::new();
    let mut hist_idx: Option<usize> = None;
    let mut logs: Vec<LogEntry> = Vec::new();
    let mut scroll_offset: usize = 0;
    let mut ui_ticks: u64 = 0;
    let mut start_menu_open = false;
    let mut menu_selected: usize = 0;
    let mut icon_selected: usize = 0;
    let mut active_win: &str = "DESKTOP";
    let bar_h: usize = 32;
    let mut installer_step: u8 = 0;
    let mut installer_pct: usize = 15;
    let mut installer_status = String::from("READY TO INSTALL ON ATA DISK");

    // Redesenha a cena inteira com o estado atual.
    macro_rules! redraw {
        () => {
            render_desktop_scene(
                buffer,
                info,
                bar_h,
                icon_selected,
                active_win,
                installer_step,
                installer_pct,
                &installer_status,
                start_menu_open,
                menu_selected,
                ui_ticks,
                &line,
                &logs,
                scroll_offset,
            )
        };
    }

    while interrupts::pop_key().is_some() {}
    redraw!();

    loop {
        let ev = match interrupts::pop_key() {
            Some(ev) => ev,
            None => {
                interrupts::wait_for_key();
                continue;
            }
        };
        ui_ticks = ui_ticks.wrapping_add(1);
        serial_println!(
            "[KEY] ev={:?} win={} menu={} icon={} sel={}",
            ev,
            active_win,
            start_menu_open,
            icon_selected,
            menu_selected
        );

        if ev == KeyEvent::Escape {
            if start_menu_open {
                start_menu_open = false;
            } else if active_win != "DESKTOP" {
                active_win = "DESKTOP";
            }
            redraw!();
            continue;
        }

        if start_menu_open {
            match ev {
                KeyEvent::Up => menu_selected = (menu_selected + 3) % 4,
                KeyEvent::Down => menu_selected = (menu_selected + 1) % 4,
                KeyEvent::Tab => start_menu_open = false,
                KeyEvent::Enter => {
                    start_menu_open = false;
                    match menu_selected {
                        0 => active_win = "SETUP",
                        1 => active_win = "SHELL",
                        2 => active_win = "SYSINFO",
                        _ => {
                            serial_println!("[NEMONOS] Reboot from Start Menu");
                            interrupts::reboot();
                        }
                    }
                }
                _ => {}
            }
            redraw!();
            continue;
        }

        match active_win {
            "SETUP" => {
                match ev {
                    KeyEvent::Tab => start_menu_open = true,
                    KeyEvent::Enter => {
                        if installer_step < 2 {
                            installer_step = 1;
                            installer_pct = 50;
                            installer_status = String::from("WRITING LBA63 + NMONFS1...");
                            redraw!();
                            match install_system() {
                                Ok(n) => {
                                    installer_step = 2;
                                    installer_pct = 100;
                                    installer_status = format!("INSTALLED ({} FILES) OK", n);
                                }
                                Err(e) => {
                                    // Em caso de erro a barra não vai a 100%; ENTER tenta de novo.
                                    installer_status = format!("ERROR: {} (ENTER TO RETRY)", e);
                                }
                            }
                        } else {
                            active_win = "SHELL";
                        }
                    }
                    _ => {}
                }
                redraw!();
            }
            "DESKTOP" => {
                match ev {
                    KeyEvent::Up => icon_selected = (icon_selected + 2) % 3,
                    KeyEvent::Down => icon_selected = (icon_selected + 1) % 3,
                    KeyEvent::Tab => start_menu_open = true,
                    KeyEvent::Enter => {
                        active_win = match icon_selected {
                            0 => "SETUP",
                            1 => "SHELL",
                            _ => "SYSINFO",
                        };
                    }
                    _ => {}
                }
                redraw!();
            }
            "SYSINFO" => {
                if ev == KeyEvent::Tab {
                    start_menu_open = true;
                }
                redraw!();
            }
            _ => {
                // SHELL
                match ev {
                    KeyEvent::Tab => start_menu_open = true,
                    KeyEvent::PageUp => scroll_offset = (scroll_offset + 5).min(MAX_LOGS * 4),
                    KeyEvent::PageDown => scroll_offset = scroll_offset.saturating_sub(5),
                    KeyEvent::ClearScreen => {
                        logs.clear();
                        scroll_offset = 0;
                    }
                    KeyEvent::Up => {
                        if !history.is_empty() {
                            let idx = match hist_idx {
                                None => history.len() - 1,
                                Some(i) => i.saturating_sub(1),
                            };
                            hist_idx = Some(idx);
                            line = history[idx].clone();
                        }
                    }
                    KeyEvent::Down => {
                        if let Some(i) = hist_idx {
                            if i + 1 < history.len() {
                                hist_idx = Some(i + 1);
                                line = history[i + 1].clone();
                            } else {
                                hist_idx = None;
                                line.clear();
                            }
                        }
                    }
                    KeyEvent::Char(c) => {
                        if line.len() < MAX_LINE {
                            line.push(c as char);
                        }
                    }
                    KeyEvent::Backspace => {
                        line.pop();
                    }
                    KeyEvent::Enter => {
                        let cmd = String::from(line.trim());
                        line.clear();
                        hist_idx = None;
                        scroll_offset = 0;
                        if !cmd.is_empty() {
                            if history.len() >= MAX_HISTORY {
                                history.remove(0);
                            }
                            history.push(cmd.clone());
                            push_log(&mut logs, format!("> {}", cmd), COL_INFO);
                            match run_command(&cmd, &mut logs) {
                                ShellAction::None => {}
                                ShellAction::ClearLogs => logs.clear(),
                                ShellAction::OpenSetup => active_win = "SETUP",
                                ShellAction::ToggleMenu => start_menu_open = !start_menu_open,
                                ShellAction::GoDesktop => active_win = "DESKTOP",
                            }
                        }
                    }
                    _ => {}
                }
                redraw!();
            }
        }
    }
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    serial_println!("[PANIC] {}", info);
    halt_loop();
}

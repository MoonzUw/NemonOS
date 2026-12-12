#![feature(abi_x86_interrupt)]
#![no_std]
#![no_main]

extern crate alloc;

mod allocator;
mod disk;
mod fs;
mod interrupts;
mod serial;

use alloc::string::String;
use alloc::vec::Vec;
use bootloader_api::BootInfo;
use bootloader_api::config::BootloaderConfig;
use bootloader_api::info::{FrameBufferInfo, PixelFormat};
use core::panic::PanicInfo;
use interrupts::KeyEvent;

pub static BOOTLOADER_CONFIG: BootloaderConfig = BootloaderConfig::new_default();

bootloader_api::entry_point!(kernel_main, config = &BOOTLOADER_CONFIG);

const COMMANDS: &[&str] = &[
    "help",
    "clear",
    "info",
    "echo",
    "reboot",
    "ls",
    "touch",
    "write",
    "cat",
    "rm",
    "diskread",
    "setup",
    "install",
    "hexdump",
    "diskwrite",
    "save",
    "load",
];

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
_ => [0x7E, 0x66, 0x66, 0x7E, 0x66, 0x66, 0x7E, 0x00],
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

fn draw_text_scaled(buf: &mut [u8], info: FrameBufferInfo, text: &str, x0: usize, y0: usize, scale: usize, fg: [u8; 3]) {
for (idx, ch) in text.bytes().enumerate() {
draw_char_scaled(buf, info, ch, x0 + idx * 8 * scale, y0, scale, fg);
}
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

fn draw_header(buf: &mut [u8], info: FrameBufferInfo, _margin_x: usize, _title_y: usize, _title_scale: usize) {
    draw_nemonos_wallpaper(buf, info);

}

fn render_prompt_line(buf: &mut [u8], info: FrameBufferInfo, margin_x: usize, y: usize, scale: usize, input: &str) {
let step = 8 * scale;



}

struct LogEntry {
text: String,
color: [u8; 3],
}

fn render_scrollback(
buf: &mut [u8],
info: FrameBufferInfo,
margin_x: usize,
top_y: usize,
out_scale: usize,
logs: &[LogEntry],
scroll_offset: usize,
) {
let line_h = 8 * out_scale + 8;
let avail_h = info.height.saturating_sub(top_y + 64);
let visible_lines = (avail_h / line_h).max(1);



let total = logs.len();
let max_offset = total.saturating_sub(visible_lines);
let eff_offset = scroll_offset.min(max_offset);
let end_idx = total.saturating_sub(eff_offset);
let start_idx = end_idx.saturating_sub(visible_lines);

for (row_idx, entry) in logs[start_idx..end_idx].iter().enumerate() {
let y = top_y + row_idx * line_h;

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

fn autocomplete_command(current: &str) -> Option<&'static str> {
let trimmed = current.trim_start();
if trimmed.is_empty() || trimmed.contains(' ') {
return None;
}
for &cmd in COMMANDS {
if cmd.starts_with(trimmed) {
return Some(cmd);
}
}
None
}


fn draw_rect_outline(buf: &mut [u8], info: FrameBufferInfo, x0: usize, y0: usize, w: usize, h: usize, rgb: [u8; 3]) {
    if w == 0 || h == 0 { return; }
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

    let hint = if step >= 2 {
        "ENTER: RETURN TO SHELL"
    } else {
        "ENTER: INSTALL NMONFS1"
    };
    draw_text_scaled(buf, info, hint, 36, 360, 2, [0xfb, 0xbc, 0x05]);
}


fn draw_taskbar(buf: &mut [u8], info: FrameBufferInfo, active_app: &str, ticks: u64) {
    let scale = if info.height >= 900 { 2 } else { 2 };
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

    let right_x = info.width.saturating_sub(14 * 8 * scale);
    let mut clk = String::from("T:");
    let mut v = ticks;
    if v == 0 {
        clk.push('0');
        let mut buf_d = [0u8; 20];
        let mut i = buf_d.len();
        while v > 0 {
            i -= 1;
            buf_d[i] = b'0' + (v % 10) as u8;
            v /= 10;
        }
        for &b in &buf_d[i..] {
            clk.push(b as char);
        }
    }
    draw_text_scaled(buf, info, &clk, right_x, y0 + 8, scale, [0x34, 0xa8, 0x53]);
}


fn draw_sys_window(buf: &mut [u8], info: FrameBufferInfo, ticks: u64) {
    let bg = [0x10, 0x18, 0x26];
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
    draw_text_scaled(buf, info, "ARCH: X86_64   FS: NMONFS1 (LBA 64+)", win_x + pad, y1, scale, [0x4c, 0x8b, 0xf5]);
    draw_text_scaled(buf, info, "DISK: ATA PIO LBA28 (0x1F0..0x1F7)", win_x + pad, y1 + 8 * scale + 14, scale, [0x34, 0xa8, 0x53]);
    draw_text_scaled(buf, info, "F1: SETUP   F2: SHELL   F3: SYSINFO", win_x + pad, y1 + (8 * scale + 14) * 2, scale, [0xfb, 0xbc, 0x05]);
    let _ = ticks;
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

    let scale = if info.height >= 900 { 2 } else { 2 };
    let icon_w = 12 * 8 * scale + 16;
    let icon_h = 8 * scale + 28;
    let x0 = 28;
    let mut y0 = 28;
    let labels = ["SETUP", "SHELL", "SYSINFO"];
    let accents = [[0x00, 0x67, 0xc0], [0x34, 0xa8, 0x53], [0xfb, 0xbc, 0x05]];

    for (idx, &lbl) in labels.iter().enumerate() {
        let is_sel = idx == selected;
        let card_bg = if is_sel { [0x26, 0x35, 0x4d] } else { [0x17, 0x22, 0x33] };
        let border_c = if is_sel { [0x4c, 0x8b, 0xf5] } else { [0x3a, 0x4b, 0x63] };
        fill_rect(buf, info, x0, y0, icon_w, icon_h, card_bg);
        draw_rect_outline(buf, info, x0, y0, icon_w, icon_h, border_c);
        fill_rect(buf, info, x0 + 6, y0 + 6, 12, icon_h.saturating_sub(12), accents[idx]);
        draw_text_scaled(buf, info, lbl, x0 + 24, y0 + (icon_h.saturating_sub(8 * scale)) / 2, scale, [0xf8, 0xf9, 0xfa]);
        y0 = y0.saturating_add(icon_h + 16);
    }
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
                fill_rect(buf, info, px, py, 1, 1, color);
            }
        }
    }
}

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
) {
    draw_desktop_icons(buf, info, icon_selected, bar_h);
    if active_win == "SETUP" {
        draw_windows_installer(buf, info, installer_step, installer_pct, installer_status);
    } else if active_win == "SYSINFO" {
        draw_sys_window(buf, info, ui_ticks);
    }
    if start_menu_open {
        draw_start_menu(buf, info, menu_selected, bar_h);
    }
    draw_taskbar(buf, info, active_win, ui_ticks);
    let cur_x = 24 + (icon_selected % 3) * 18;
    let cur_y = 64 + icon_selected * 44;
    draw_cursor(buf, info, cur_x, cur_y);
}

fn kernel_main(boot_info: &'static mut BootInfo) -> ! {
if let Some(framebuffer) = boot_info.framebuffer.as_mut() {
let info = framebuffer.info();
let buffer = framebuffer.buffer_mut();

draw_nemonos_wallpaper(buffer, info);
let is_fhd = info.width >= 1600 && info.height >= 900;
let margin_x = if is_fhd { 48 } else { 24 };
let title_y = if is_fhd { 64 } else { 40 };
let title_scale = if is_fhd { 4 } else { 3 };
let scale = if is_fhd { 4 } else { 3 };
let step = 8 * scale;
let prompt_y = title_y + 8 * title_scale + (if is_fhd { 28 } else { 16 });
let output_y = prompt_y + step + (if is_fhd { 24 } else { 12 });
let out_scale = if is_fhd { 3 } else { 2 };

allocator::init_heap();
serial::init();
interrupts::init();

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
    while interrupts::pop_key().is_some() {}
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
    );

    loop {
        if let Some(ev) = interrupts::pop_key() {
            let ev_name = match ev {
                KeyEvent::Up => "UP",
                KeyEvent::Down => "DOWN",
                KeyEvent::Enter => "ENTER",
                KeyEvent::Tab => "TAB",
                KeyEvent::Backspace => "BKSP",
                KeyEvent::Char(c) => if c == 27 { "ESC" } else { "CHAR" },
                KeyEvent::PageUp => "PGUP",
                KeyEvent::PageDown => "PGDN",
                KeyEvent::ClearScreen => "CLS",
            };
            serial_println!("[KEY] ev={} win={} menu={} icon={} sel={}", ev_name, active_win, start_menu_open, icon_selected, menu_selected);
            ui_ticks = ui_ticks.wrapping_add(1);

            if let KeyEvent::Char(27) = ev {
                if start_menu_open {
                    start_menu_open = false;
                } else if active_win != "DESKTOP" {
                    active_win = "DESKTOP";
                }
                render_desktop_scene(buffer, info, bar_h, icon_selected, active_win, installer_step, installer_pct, &installer_status, start_menu_open, menu_selected, ui_ticks);
                continue;
            }

            if start_menu_open {
                match ev {
                    KeyEvent::Up => menu_selected = (menu_selected + 3) % 4,
                    KeyEvent::Down => menu_selected = (menu_selected + 1) % 4,
                    KeyEvent::Tab => { start_menu_open = false; }
                    KeyEvent::Enter => {
                        start_menu_open = false;
                        match menu_selected {
                            0 => active_win = "SETUP",
                            1 => {
                                active_win = "SHELL";
                                render_desktop_scene(buffer, info, bar_h, icon_selected, active_win, installer_step, installer_pct, &installer_status, start_menu_open, menu_selected, ui_ticks);
                                
                                render_desktop_scene(buffer, info, bar_h, icon_selected, active_win, installer_step, installer_pct, &installer_status, start_menu_open, menu_selected, ui_ticks);
                                draw_taskbar(buffer, info, "SHELL", ui_ticks);
                            }
                            2 => active_win = "SYSINFO",
                            _ => {
                                serial_println!("[NEMONOS] Reboot from Start Menu");
                                { unsafe { x86_64::instructions::port::Port::<u8>::new(0x64).write(0xFE); } loop { x86_64::instructions::hlt(); } }
                            }
                        }
                    }
                    _ => {}
                }
                if active_win == "SHELL" && !start_menu_open {
                    render_desktop_scene(buffer, info, bar_h, icon_selected, active_win, installer_step, installer_pct, &installer_status, start_menu_open, menu_selected, ui_ticks);
                    
                    render_desktop_scene(buffer, info, bar_h, icon_selected, active_win, installer_step, installer_pct, &installer_status, start_menu_open, menu_selected, ui_ticks);
                    draw_taskbar(buffer, info, "SHELL", ui_ticks);
                } else {
                    render_desktop_scene(buffer, info, bar_h, icon_selected, active_win, installer_step, installer_pct, &installer_status, start_menu_open, menu_selected, ui_ticks);
                }
                continue;
            }

            if active_win == "SETUP" {
                match ev {
                    KeyEvent::Tab => {
                        start_menu_open = true;
                        render_desktop_scene(buffer, info, bar_h, icon_selected, active_win, installer_step, installer_pct, &installer_status, start_menu_open, menu_selected, ui_ticks);
                    }
                    KeyEvent::Enter => {
                        if installer_step < 2 {
                            installer_step = 1;
                            installer_pct = 50;
                            installer_status = String::from("WRITING LBA63 + NMONFS1...");
                            render_desktop_scene(buffer, info, bar_h, icon_selected, active_win, installer_step, installer_pct, &installer_status, start_menu_open, menu_selected, ui_ticks);
                            let _ = fs::touch("version");
                            let _ = fs::write("version", "0.2.0-x86_64");
                            let _ = fs::touch("motd");
                            let _ = fs::write("motd", "INSTALLED NEMONOS READY");
                            match disk::write_sector_ascii(63, "NEMONOS_INSTALLED_V1") {
                                Ok(()) => match fs::save_to_disk() {
                                    Ok(n) => {
                                        installer_step = 2;
                                        installer_pct = 100;
                                        let mut done = String::from("INSTALLED (");
                                        done.push((b'0' + (n % 10) as u8) as char);
                                        done.push_str(" FILES) OK");
                                        installer_status = done;
                                    }
                                    Err(e) => {
                                        installer_pct = 100;
                                        installer_status = String::from(e);
                                    }
                                },
                                Err(e) => {
                                    installer_pct = 100;
                                    installer_status = String::from(e);
                                }
                            }
                            render_desktop_scene(buffer, info, bar_h, icon_selected, active_win, installer_step, installer_pct, &installer_status, start_menu_open, menu_selected, ui_ticks);
                        } else {
                            active_win = "SHELL";
                            render_desktop_scene(buffer, info, bar_h, icon_selected, active_win, installer_step, installer_pct, &installer_status, start_menu_open, menu_selected, ui_ticks);
                            
                            render_desktop_scene(buffer, info, bar_h, icon_selected, active_win, installer_step, installer_pct, &installer_status, start_menu_open, menu_selected, ui_ticks);
                            draw_taskbar(buffer, info, "SHELL", ui_ticks);
                        }
                    }
                    _ => {}
                }
                continue;
            }

            if active_win == "DESKTOP" {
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
                        if active_win == "SHELL" {
                            render_desktop_scene(buffer, info, bar_h, icon_selected, active_win, installer_step, installer_pct, &installer_status, start_menu_open, menu_selected, ui_ticks);
                            
                            render_desktop_scene(buffer, info, bar_h, icon_selected, active_win, installer_step, installer_pct, &installer_status, start_menu_open, menu_selected, ui_ticks);
                            draw_taskbar(buffer, info, "SHELL", ui_ticks);
                            continue;
                        }
                    }
                    _ => {}
                }
                render_desktop_scene(buffer, info, bar_h, icon_selected, active_win, installer_step, installer_pct, &installer_status, start_menu_open, menu_selected, ui_ticks);
                continue;
            }

            if active_win == "SYSINFO" {
                if let KeyEvent::Tab = ev {
                    start_menu_open = true;
                }
                render_desktop_scene(buffer, info, bar_h, icon_selected, active_win, installer_step, installer_pct, &installer_status, start_menu_open, menu_selected, ui_ticks);
                continue;
            }

            match ev {
                KeyEvent::Tab => {
                    start_menu_open = true;
                    render_desktop_scene(buffer, info, bar_h, icon_selected, active_win, installer_step, installer_pct, &installer_status, start_menu_open, menu_selected, ui_ticks);
                }
                KeyEvent::Char(c) => {
                    if line.len() < 96 {
                        line.push(c as char);
                        render_desktop_scene(buffer, info, bar_h, icon_selected, active_win, installer_step, installer_pct, &installer_status, start_menu_open, menu_selected, ui_ticks);
                    }
                }
                KeyEvent::Backspace => {
                    line.pop();
                    render_desktop_scene(buffer, info, bar_h, icon_selected, active_win, installer_step, installer_pct, &installer_status, start_menu_open, menu_selected, ui_ticks);
                }
                KeyEvent::Enter => {
                    let cmd = line.trim();
                    if !cmd.is_empty() {
                        history.push(String::from(cmd));
                        hist_idx = None;
                        if cmd == "clear" {
                            logs.clear();
                            scroll_offset = 0;
                        } else if cmd == "help" {
                            logs.push(LogEntry { text: String::from("HELP CLEAR INFO ECHO REBOOT LS TOUCH WRITE CAT RM DISKREAD HEXDUMP DISKWRITE SAVE LOAD INSTALL SETUP MENU ICONS"), color: [0xf8, 0xf9, 0xfa] });
                        } else if cmd == "info" {
                            logs.push(LogEntry { text: String::from("NEMONOS X86_64 DESKTOP + NMONFS1"), color: [0x4c, 0x8b, 0xf5] });
                        } else if let Some(rest) = cmd.strip_prefix("echo ") {
                            logs.push(LogEntry { text: String::from(rest), color: [0x34, 0xa8, 0x53] });
                        } else if cmd == "reboot" {
                            { unsafe { x86_64::instructions::port::Port::<u8>::new(0x64).write(0xFE); } loop { x86_64::instructions::hlt(); } }
                        } else if cmd == "ls" {
                            logs.push(LogEntry { text: fs::ls_summary(), color: [0xf8, 0xf9, 0xfa] });
                        } else if let Some(rest) = cmd.strip_prefix("touch ") {
                            let (name, _) = split_first_arg(rest);
                            match fs::touch(name) {
                                Ok(()) => logs.push(LogEntry { text: String::from("CREATED"), color: [0x34, 0xa8, 0x53] }),
                                Err(e) => logs.push(LogEntry { text: String::from(e), color: [0xea, 0x43, 0x35] }),
                            }
                        } else if let Some(rest) = cmd.strip_prefix("write ") {
                            let (name, data) = split_first_arg(rest);
                            match fs::write(name, data) {
                                Ok(_) => logs.push(LogEntry { text: String::from("WRITTEN"), color: [0x34, 0xa8, 0x53] }),
                                Err(e) => logs.push(LogEntry { text: String::from(e), color: [0xea, 0x43, 0x35] }),
                            }
                        } else if let Some(rest) = cmd.strip_prefix("cat ") {
                            let (name, _) = split_first_arg(rest);
                            match fs::cat(name) {
                                Ok(content) => logs.push(LogEntry { text: content, color: [0xf8, 0xf9, 0xfa] }),
                                Err(e) => logs.push(LogEntry { text: String::from(e), color: [0xea, 0x43, 0x35] }),
                            }
                        } else if let Some(rest) = cmd.strip_prefix("rm ") {
                            let (name, _) = split_first_arg(rest);
                            match fs::rm(name) {
                                Ok(()) => logs.push(LogEntry { text: String::from("REMOVED"), color: [0xfb, 0xbc, 0x05] }),
                                Err(e) => logs.push(LogEntry { text: String::from(e), color: [0xea, 0x43, 0x35] }),
                            }
                        } else if let Some(rest) = cmd.strip_prefix("hexdump ") {
                            let (lba_str, _) = split_first_arg(rest);
                            match parse_u32_dec(lba_str) {
                                Some(lba) => match disk::hexdump_line(lba, 0) {
                                    Ok(h0) => logs.push(LogEntry { text: h0, color: [0x34, 0xa8, 0x53] }),
                                    Err(e) => logs.push(LogEntry { text: String::from(e), color: [0xea, 0x43, 0x35] }),
                                },
                                None => logs.push(LogEntry { text: String::from("USAGE: HEXDUMP <LBA>"), color: [0xfb, 0xbc, 0x05] }),
                            }
                        } else if let Some(rest) = cmd.strip_prefix("diskwrite ") {
                            let (lba_str, text) = split_first_arg(rest);
                            match parse_u32_dec(lba_str) {
                                Some(lba) => match disk::write_sector_ascii(lba, text) {
                                    Ok(()) => logs.push(LogEntry { text: String::from("DISK WRITTEN"), color: [0x34, 0xa8, 0x53] }),
                                    Err(e) => logs.push(LogEntry { text: String::from(e), color: [0xea, 0x43, 0x35] }),
                                },
                                None => logs.push(LogEntry { text: String::from("USAGE: DISKWRITE <LBA> <TXT>"), color: [0xfb, 0xbc, 0x05] }),
                            }
                        } else if cmd == "save" {
                            match fs::save_to_disk() {
                                Ok(n) => {
                                    let mut msg = String::from("SAVED ");
                                    msg.push((b'0' + (n % 10) as u8) as char);
                                    msg.push_str(" FILES");
                                    logs.push(LogEntry { text: msg, color: [0x34, 0xa8, 0x53] });
                                }
                                Err(e) => logs.push(LogEntry { text: String::from(e), color: [0xea, 0x43, 0x35] }),
                            }
                        } else if cmd == "load" {
                            match fs::load_from_disk() {
                                Ok(n) => {
                                    let mut msg = String::from("LOADED ");
                                    msg.push((b'0' + (n % 10) as u8) as char);
                                    msg.push_str(" FILES");
                                    logs.push(LogEntry { text: msg, color: [0x34, 0xa8, 0x53] });
                                }
                                Err(e) => logs.push(LogEntry { text: String::from(e), color: [0xea, 0x43, 0x35] }),
                            }
                        } else if cmd == "install" {
                            let _ = fs::touch("version");
                            let _ = fs::write("version", "0.2.0-x86_64");
                            let _ = fs::touch("motd");
                            let _ = fs::write("motd", "INSTALLED NEMONOS READY");
                            match disk::write_sector_ascii(63, "NEMONOS_INSTALLED_V1") {
                                Ok(()) => match fs::save_to_disk() {
                                    Ok(n) => {
                                        let mut msg = String::from("INSTALLED (");
                                        msg.push((b'0' + (n % 10) as u8) as char);
                                        msg.push_str(" FILES) OK");
                                        logs.push(LogEntry { text: msg, color: [0x34, 0xa8, 0x53] });
                                    }
                                    Err(e) => logs.push(LogEntry { text: String::from(e), color: [0xea, 0x43, 0x35] }),
                                },
                                Err(e) => logs.push(LogEntry { text: String::from(e), color: [0xea, 0x43, 0x35] }),
                            }
                        } else if cmd == "setup" {
                            active_win = "SETUP";
                            line.clear();
                            render_desktop_scene(buffer, info, bar_h, icon_selected, active_win, installer_step, installer_pct, &installer_status, start_menu_open, menu_selected, ui_ticks);
                            continue;
                        } else if cmd == "menu" {
                            start_menu_open = !start_menu_open;
                            line.clear();
                            render_desktop_scene(buffer, info, bar_h, icon_selected, active_win, installer_step, installer_pct, &installer_status, start_menu_open, menu_selected, ui_ticks);
                            continue;
                        } else if cmd == "icons" {
                            active_win = "DESKTOP";
                            line.clear();
                            render_desktop_scene(buffer, info, bar_h, icon_selected, active_win, installer_step, installer_pct, &installer_status, start_menu_open, menu_selected, ui_ticks);
                            continue;
}
                    }
                    line.clear();
                    render_desktop_scene(buffer, info, bar_h, icon_selected, active_win, installer_step, installer_pct, &installer_status, start_menu_open, menu_selected, ui_ticks);
                    
                    render_desktop_scene(buffer, info, bar_h, icon_selected, active_win, installer_step, installer_pct, &installer_status, start_menu_open, menu_selected, ui_ticks);
                    draw_taskbar(buffer, info, "SHELL", ui_ticks);
                }
                _ => {}
            }
        }
        x86_64::instructions::hlt();
    }
}
        loop {
            x86_64::instructions::hlt();
        }
    }

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    serial_println!("[PANIC] {}", info);
    loop {
        x86_64::instructions::hlt();
    }
}

//! Gráficos: um "back buffer" em RAM (`Canvas`) onde a cena inteira é montada e só
//! depois copiada para o framebuffer de uma vez. Antes, cada tecla redesenhava tudo
//! pixel a pixel direto na tela, e dava para ver o desenho acontecendo (flicker).

use crate::font_data;
use alloc::vec::Vec;
use bootloader_api::info::{FrameBufferInfo, PixelFormat};

/// Cor no formato 0x00RRGGBB.
pub type Color = u32;

pub const fn rgb(r: u8, g: u8, b: u8) -> Color {
    ((r as u32) << 16) | ((g as u32) << 8) | (b as u32)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }
    pub fn contains(&self, px: i32, py: i32) -> bool {
        px >= self.x && py >= self.y && px < self.x + self.w && py < self.y + self.h
    }
    fn intersect(&self, o: &Rect) -> Rect {
        let x0 = self.x.max(o.x);
        let y0 = self.y.max(o.y);
        let x1 = (self.x + self.w).min(o.x + o.w);
        let y1 = (self.y + self.h).min(o.y + o.h);
        if x1 <= x0 || y1 <= y0 {
            // Vazio. Antes devolvia largura 0 mas com x/y fora da tela, e o fatiamento
            // `px[start..start]` estourava (panic ao arrastar janela para a borda direita).
            return Rect::new(0, 0, 0, 0);
        }
        Rect::new(x0, y0, x1 - x0, y1 - y0)
    }
}

#[inline]
fn mix(dst: Color, src: Color, a: u32) -> Color {
    let ia = 255 - a;
    let r = (((src >> 16) & 0xFF) * a + ((dst >> 16) & 0xFF) * ia) / 255;
    let g = (((src >> 8) & 0xFF) * a + ((dst >> 8) & 0xFF) * ia) / 255;
    let b = ((src & 0xFF) * a + (dst & 0xFF) * ia) / 255;
    (r << 16) | (g << 8) | b
}

pub const CHAR_W: i32 = 8;
pub const CHAR_H: i32 = 16;

fn glyph(c: char) -> &'static [u8; 16] {
    glyph_of(c, false)
}

fn glyph_of(c: char, bold: bool) -> &'static [u8; 16] {
    let table = if bold { &font_data::BOLD } else { &font_data::REGULAR };
    let cp = c as u32;
    let idx = match cp {
        0x20..=0x7E => (cp - 0x20) as usize,
        0xA0..=0xFF => 95 + (cp - 0xA0) as usize,
        _ => (b'?' - 0x20) as usize,
    };
    &table[idx]
}

pub struct Canvas {
    pub w: i32,
    pub h: i32,
    pub px: Vec<Color>,
    clip: Rect,
}

impl Canvas {
    /// Canvas com espaço já reservado para `max_px` pixels, para `resize` não realocar.
    pub fn with_capacity(w: usize, h: usize, max_px: usize) -> Self {
        let mut cv = Self { w: 0, h: 0, px: Vec::with_capacity(max_px.max(w * h)), clip: Rect::new(0, 0, 0, 0) };
        cv.resize(w, h);
        cv
    }

    pub fn resize(&mut self, w: usize, h: usize) {
        self.w = w as i32;
        self.h = h as i32;
        self.px.resize(w * h, 0);
        self.reset_clip();
    }

    pub fn copy_from(&mut self, other: &Canvas) {
        self.px.copy_from_slice(&other.px);
    }

    /// Restringe o desenho a `r` (por exemplo, a área interna de uma janela).
    pub fn set_clip(&mut self, r: Rect) {
        self.clip = r.intersect(&Rect::new(0, 0, self.w, self.h));
    }

    pub fn reset_clip(&mut self) {
        self.clip = Rect::new(0, 0, self.w, self.h);
    }

    #[inline]
    pub fn put(&mut self, x: i32, y: i32, c: Color) {
        if self.clip.contains(x, y) {
            self.px[(y * self.w + x) as usize] = c;
        }
    }

    #[inline]
    pub fn put_blend(&mut self, x: i32, y: i32, c: Color, a: u32) {
        if self.clip.contains(x, y) {
            let i = (y * self.w + x) as usize;
            self.px[i] = mix(self.px[i], c, a);
        }
    }

    pub fn fill(&mut self, r: Rect, c: Color) {
        let r = r.intersect(&self.clip);
        for y in r.y..r.y + r.h {
            let start = (y * self.w + r.x) as usize;
            self.px[start..start + r.w as usize].fill(c);
        }
    }

    pub fn blend(&mut self, r: Rect, c: Color, a: u32) {
        let r = r.intersect(&self.clip);
        for y in r.y..r.y + r.h {
            let start = (y * self.w + r.x) as usize;
            for p in &mut self.px[start..start + r.w as usize] {
                *p = mix(*p, c, a);
            }
        }
    }

    /// Recuo horizontal da linha `row` de um canto arredondado de raio `rad`.
    fn corner_inset(row: i32, rad: i32) -> i32 {
        if row >= rad {
            return 0;
        }
        let dy = rad - row;
        let mut dx = rad;
        while dx > 0 && dx * dx + dy * dy > rad * rad + rad {
            dx -= 1;
        }
        rad - dx
    }

    pub fn round_rect(&mut self, r: Rect, rad: i32, c: Color) {
        self.round_rect_blend(r, rad, c, 255);
    }

    pub fn round_rect_blend(&mut self, r: Rect, rad: i32, c: Color, a: u32) {
        let rad = rad.min(r.h / 2).min(r.w / 2).max(0);
        for row in 0..r.h {
            let inset = Self::corner_inset(row.min(r.h - 1 - row), rad);
            let line = Rect::new(r.x + inset, r.y + row, r.w - inset * 2, 1);
            if a >= 255 {
                self.fill(line, c);
            } else {
                self.blend(line, c, a);
            }
        }
    }

    /// Contorno de 1 px de um retângulo arredondado: o "anel" entre a forma
    /// externa e a mesma forma recuada 1 px.
    pub fn round_outline(&mut self, r: Rect, rad: i32, c: Color, a: u32) {
        let rad = rad.min(r.h / 2).min(r.w / 2).max(1);
        for row in 0..r.h {
            let y = r.y + row;
            let outer = Self::corner_inset(row.min(r.h - 1 - row), rad);
            if row == 0 || row == r.h - 1 {
                self.blend(Rect::new(r.x + outer, y, r.w - outer * 2, 1), c, a);
                continue;
            }
            let irow = (row - 1).min(r.h - 2 - row);
            let inner = 1 + Self::corner_inset(irow, rad - 1);
            let seg = (inner - outer).max(1);
            self.blend(Rect::new(r.x + outer, y, seg, 1), c, a);
            self.blend(Rect::new(r.x + r.w - outer - seg, y, seg, 1), c, a);
        }
    }

    /// Sombra suave em volta de um retângulo arredondado.
    ///
    /// Só a faixa em volta é calculada: o interior vai ser coberto pela janela. A versão
    /// anterior misturava `size` retângulos do tamanho da janela inteira (milhões de
    /// pixels por janela) e era a parte mais lenta do redesenho.
    pub fn shadow(&mut self, r: Rect, rad: i32, size: i32) {
        const MAX_A: i32 = 72;
        let size = size.clamp(1, 32);
        let rad = rad.clamp(0, 12);
        let oy = size / 3; // sombra levemente para baixo
        let reach = size + rad;
        let reach2 = reach * reach;
        // alpha por distância ao quadrado (até 44^2 < 2048)
        let mut table = [0u8; 2048];
        let mut d = 0;
        for (d2, slot) in table.iter_mut().enumerate().take(reach2 as usize) {
            while (d + 1) * (d + 1) <= d2 as i32 {
                d += 1;
            }
            let edge = d - rad;
            let a = if edge <= 0 { MAX_A } else { MAX_A * (size - edge) * (size - edge) / (size * size) };
            *slot = a.max(0) as u8;
        }

        let (cx0, cx1) = (r.x + rad, r.x + r.w - 1 - rad);
        let (cy0, cy1) = (r.y + oy + rad, r.y + r.h - 1 + oy - rad);
        let ys = (r.y + oy - size).max(self.clip.y);
        let ye = (r.y + r.h + oy + size).min(self.clip.y + self.clip.h);
        let xs = (r.x - size).max(self.clip.x);
        let xe = (r.x + r.w + size).min(self.clip.x + self.clip.w);
        let (skip0, skip1) = (r.x + rad, r.x + r.w - rad);
        for y in ys..ye {
            let inner_row = y >= r.y + rad && y < r.y + r.h - rad;
            let dy = (cy0 - y).max(y - cy1).max(0);
            let mut x = xs;
            while x < xe {
                if inner_row && x >= skip0 && x < skip1 {
                    x = skip1;
                    continue;
                }
                let dx = (cx0 - x).max(x - cx1).max(0);
                let d2 = dx * dx + dy * dy;
                if d2 < reach2 {
                    let a = table[d2 as usize] as u32;
                    if a > 0 {
                        let i = (y * self.w + x) as usize;
                        self.px[i] = mix(self.px[i], 0, a);
                    }
                }
                x += 1;
            }
        }
    }

    pub fn circle(&mut self, cx: i32, cy: i32, rad: i32, c: Color) {
        for dy in -rad..=rad {
            let mut dx = rad;
            while dx > 0 && dx * dx + dy * dy > rad * rad + rad / 2 {
                dx -= 1;
            }
            self.fill(Rect::new(cx - dx, cy + dy, dx * 2 + 1, 1), c);
        }
    }

    /// Copia os pixels de uma região (para restaurar depois).
    pub fn save_rect(&self, r: Rect) -> Vec<Color> {
        let mut out = Vec::with_capacity((r.w.max(0) * r.h.max(0)) as usize);
        for y in r.y..r.y + r.h {
            for x in r.x..r.x + r.w {
                let inside = x >= 0 && y >= 0 && x < self.w && y < self.h;
                out.push(if inside { self.px[(y * self.w + x) as usize] } else { 0 });
            }
        }
        out
    }

    /// Restaura os pixels que ficam fora dos cantos inferiores arredondados de `r`
    /// (o conteúdo das janelas é retangular e pintaria por cima do arredondado).
    pub fn restore_bottom_corners(&mut self, r: Rect, rad: i32, left: &[Color], right: &[Color]) {
        for row in 0..rad {
            let y = r.y + r.h - rad + row;
            let inset = Self::corner_inset(rad - 1 - row, rad);
            for col in 0..inset {
                let i = (row * rad + col) as usize;
                self.put(r.x + col, y, left[i]);
                let rc = rad - 1 - col;
                self.put(r.x + r.w - rad + rc, y, right[(row * rad + rc) as usize]);
            }
        }
    }

    pub fn hline(&mut self, x: i32, y: i32, w: i32, c: Color) {
        self.fill(Rect::new(x, y, w, 1), c);
    }

    pub fn round_vgradient(&mut self, r: Rect, rad: i32, top: Color, bottom: Color) {
        let rad = rad.min(r.h / 2).min(r.w / 2).max(0);
        for row in 0..r.h {
            let inset = Self::corner_inset(row.min(r.h - 1 - row), rad);
            let a = if r.h > 1 { (row * 255 / (r.h - 1)) as u32 } else { 0 };
            self.fill(Rect::new(r.x + inset, r.y + row, r.w - inset * 2, 1), mix(top, bottom, a));
        }
    }

    pub fn char(&mut self, x: i32, y: i32, ch: char, c: Color, bold: bool) {
        let g = glyph_of(ch, bold);
        for (row, bits) in g.iter().enumerate() {
            if *bits == 0 {
                continue;
            }
            for col in 0..8 {
                if bits & (0x80 >> col) != 0 {
                    self.put(x + col, y + row as i32, c);
                }
            }
        }
    }

    /// Caractere ampliado `scale` vezes (títulos grandes).
    pub fn char_scaled(&mut self, x: i32, y: i32, ch: char, c: Color, scale: i32) {
        let g = glyph_of(ch, true);
        for (row, bits) in g.iter().enumerate() {
            for col in 0..8 {
                if bits & (0x80 >> col) != 0 {
                    self.fill(Rect::new(x + col * scale, y + row as i32 * scale, scale, scale), c);
                }
            }
        }
    }

    /// Desenha `s` e devolve a largura em pixels.
    pub fn text(&mut self, x: i32, y: i32, s: &str, c: Color) -> i32 {
        self.text_ex(x, y, s, c, false)
    }

    pub fn text_bold(&mut self, x: i32, y: i32, s: &str, c: Color) -> i32 {
        self.text_ex(x, y, s, c, true)
    }

    pub fn text_ex(&mut self, x: i32, y: i32, s: &str, c: Color, bold: bool) -> i32 {
        let mut cx = x;
        for ch in s.chars() {
            if ch != ' ' {
                self.char(cx, y, ch, c, bold);
            }
            cx += CHAR_W;
        }
        cx - x
    }

    pub fn text_scaled(&mut self, x: i32, y: i32, s: &str, c: Color, scale: i32) -> i32 {
        let mut cx = x;
        for ch in s.chars() {
            if ch != ' ' {
                self.char_scaled(cx, y, ch, c, scale);
            }
            cx += CHAR_W * scale;
        }
        cx - x
    }

    /// Texto com sombra (para rótulos sobre o papel de parede).
    pub fn text_shadow(&mut self, x: i32, y: i32, s: &str, c: Color) {
        let mut cx = x;
        for ch in s.chars() {
            let g = glyph(ch);
            for (row, bits) in g.iter().enumerate() {
                for col in 0..8 {
                    if bits & (0x80 >> col) != 0 {
                        self.put_blend(cx + col + 1, y + row as i32 + 1, 0, 150);
                    }
                }
            }
            cx += CHAR_W;
        }
        self.text(x, y, s, c);
    }

    /// Copia a cena para o framebuffer real.
    pub fn present(&self, fb: &mut [u8], info: &FrameBufferInfo) {
        self.present_rect(fb, info, Rect::new(0, 0, self.w, self.h));
    }

    /// Copia só uma região (usado para apagar o cursor do mouse sem redesenhar tudo).
    /// Copia `src` (sw x sh pixels 0x00RRGGBB) esticando para `dst` (vizinho mais próximo).
    pub fn blit_scaled(&mut self, dst: Rect, src: &[Color], sw: usize, sh: usize) {
        if dst.w <= 0 || dst.h <= 0 || sw == 0 || sh == 0 || src.len() < sw * sh {
            return;
        }
        let vis = dst.intersect(&self.clip).intersect(&Rect::new(0, 0, self.w, self.h));
        if vis.w <= 0 || vis.h <= 0 {
            return;
        }
        // mapa de colunas calculado uma vez
        let mut xmap: Vec<usize> = Vec::with_capacity(vis.w as usize);
        for x in vis.x..vis.x + vis.w {
            xmap.push(((x - dst.x) as usize * sw / dst.w as usize).min(sw - 1));
        }
        for y in vis.y..vis.y + vis.h {
            let sy = ((y - dst.y) as usize * sh / dst.h as usize).min(sh - 1);
            let row = &src[sy * sw..sy * sw + sw];
            let base = (y * self.w + vis.x) as usize;
            let out = &mut self.px[base..base + vis.w as usize];
            for (o, &sx) in out.iter_mut().zip(xmap.iter()) {
                *o = row[sx] & 0x00ff_ffff;
            }
        }
    }

    pub fn present_rect(&self, fb: &mut [u8], info: &FrameBufferInfo, r: Rect) {
        let r = r.intersect(&Rect::new(0, 0, self.w.min(info.width as i32), self.h.min(info.height as i32)));
        let bpp = info.bytes_per_pixel;
        let stride = info.stride;
        for y in r.y..r.y + r.h {
            let src = &self.px[(y * self.w + r.x) as usize..(y * self.w + r.x + r.w) as usize];
            let off = (y as usize * stride + r.x as usize) * bpp;
            let end = off + r.w as usize * bpp;
            if end > fb.len() {
                return;
            }
            let dst = &mut fb[off..end];
            write_row(dst, src, bpp, info.pixel_format);
        }
    }
}

fn write_row(dst: &mut [u8], src: &[Color], bpp: usize, fmt: PixelFormat) {
    match (fmt, bpp) {
        (PixelFormat::Bgr, 4) => {
            // 0x00RRGGBB em little-endian já é B,G,R,0: cópia direta.
            for (d, s) in dst.chunks_exact_mut(4).zip(src) {
                d.copy_from_slice(&s.to_le_bytes());
            }
        }
        (PixelFormat::Rgb, 4) => {
            for (d, s) in dst.chunks_exact_mut(4).zip(src) {
                d.copy_from_slice(&[(s >> 16) as u8, (s >> 8) as u8, *s as u8, 0]);
            }
        }
        (PixelFormat::Bgr, _) => {
            for (d, s) in dst.chunks_exact_mut(bpp).zip(src) {
                d[0] = *s as u8;
                d[1] = (s >> 8) as u8;
                d[2] = (s >> 16) as u8;
            }
        }
        (PixelFormat::Rgb, _) => {
            for (d, s) in dst.chunks_exact_mut(bpp).zip(src) {
                d[0] = (s >> 16) as u8;
                d[1] = (s >> 8) as u8;
                d[2] = *s as u8;
            }
        }
        (PixelFormat::U8, _) => {
            for (d, s) in dst.chunks_exact_mut(bpp).zip(src) {
                let l = (((s >> 16) & 0xFF) * 3 + ((s >> 8) & 0xFF) * 6 + (s & 0xFF)) / 10;
                d[0] = l as u8;
            }
        }
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// Cursor do mouse (desenhado direto no framebuffer, por cima da cena)
// ---------------------------------------------------------------------------

const CURSOR: [&[u8]; 19] = [
    b"X",
    b"XX",
    b"X.X",
    b"X..X",
    b"X...X",
    b"X....X",
    b"X.....X",
    b"X......X",
    b"X.......X",
    b"X........X",
    b"X.........X",
    b"X..........X",
    b"X......XXXXX",
    b"X...X..X",
    b"X..XX..X",
    b"X.X  X..X",
    b"XX   X..X",
    b"      X..X",
    b"      XXX",
];
pub const CURSOR_W: i32 = 12;
pub const CURSOR_H: i32 = 19;

pub fn draw_cursor(fb: &mut [u8], info: &FrameBufferInfo, x: i32, y: i32) {
    for (row, line) in CURSOR.iter().enumerate() {
        for (col, &ch) in line.iter().enumerate() {
            let c = match ch {
                b'X' => 0x101018,
                b'.' => 0xFFFFFF,
                _ => continue,
            };
            let px = x + col as i32;
            let py = y + row as i32;
            if px < 0 || py < 0 || px >= info.width as i32 || py >= info.height as i32 {
                continue;
            }
            let off = (py as usize * info.stride + px as usize) * info.bytes_per_pixel;
            if off + info.bytes_per_pixel <= fb.len() {
                write_row(&mut fb[off..off + info.bytes_per_pixel], &[c], info.bytes_per_pixel, info.pixel_format);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Papel de parede (gerado uma vez no boot e reaproveitado em todo quadro)
// ---------------------------------------------------------------------------

pub fn render_wallpaper(cv: &mut Canvas) {
    let w = cv.w as usize;
    let h = cv.h as usize;
    if w == 0 || h == 0 {
        return;
    }
    let c1x = ((w * 64) / 100) as i64;
    let c1y = ((h * 37) / 100) as i64;
    let c2x = ((w * 74) / 100) as i64;
    let c2y = ((h * 21) / 100) as i64;
    let c3x = ((w * 43) / 100) as i64;
    let c3y = ((h * 44) / 100) as i64;

    // Os brilhos foram desenhados para 720 linhas; em telas maiores crescem na mesma proporção.
    let unit = |d: i64| d * 720 / h as i64;

    for y in 0..h {
        let ty = ((y * 256) / h) as u64;
        for x in 0..w {
            let tx = ((x * 256) / w) as u64;
            let mut r: u64 = 78 + (ty * 46) / 256 + ((256 - tx) * 18) / 256;
            let mut g: u64 = 66 + (ty * 34) / 256 + ((256 - tx) * 14) / 256;
            let mut b: u64 = 128 + ((256 - ty) * 28) / 256 + (tx * 22) / 256;

            if y > (h * 68) / 100 && x < (w * 54) / 100 {
                let dy_b = ((y - (h * 68) / 100) * 256) / ((h * 32) / 100).max(1);
                let dx_b = (((w * 54) / 100).saturating_sub(x) * 256) / ((w * 54) / 100).max(1);
                let amt = (dy_b as u64 * dx_b as u64) / 256;
                r += (amt * 125) / 256;
                g += (amt * 72) / 256;
                b = b.saturating_sub((amt * 48) / 256);
            }

            let dx1 = unit(x as i64 - c1x);
            let dy1 = unit(y as i64 - c1y);
            let d1 = (dx1 * dx1 + dy1 * dy1) as u64;
            if d1 < 16000 {
                let g1 = ((16000 - d1) * 85) / 16000;
                r += g1;
                g += g1;
                b += g1;
            }
            if (dx1.abs() < 2 && dy1.abs() < 85) || (dy1.abs() < 2 && dx1.abs() < 160) {
                let rx = dx1.unsigned_abs() * 100 / 160;
                let ry = dy1.unsigned_abs() * 100 / 85;
                let ray = ((100 - rx.max(ry).min(100)) * 150) / 100;
                r += ray;
                g += ray;
                b += ray;
            }
            if d1 < 180 {
                r = 250;
                g = 252;
                b = 255;
            }
            let dx2 = unit(x as i64 - c2x);
            let dy2 = unit(y as i64 - c2y);
            let d2 = (dx2 * dx2 + dy2 * dy2) as u64;
            if d2 < 5200 {
                let g2 = ((5200 - d2) * 55) / 5200;
                r += g2;
                g += g2;
                b += g2;
            }
            let dx3 = unit(x as i64 - c3x);
            let dy3 = unit(y as i64 - c3y);
            let d3 = (dx3 * dx3 + dy3 * dy3) as u64;
            if d3 < 7500 {
                let g3 = ((7500 - d3) * 48) / 7500;
                r += g3;
                g += g3;
                b += g3;
            }
            cv.px[y * w + x] = rgb(r.min(255) as u8, g.min(255) as u8, b.min(255) as u8);
        }
    }
}

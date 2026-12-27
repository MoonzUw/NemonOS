//! Modo de vídeo. O bootloader (BIOS) nunca passa de 1280x720, então é o kernel que troca
//! a resolução, pela interface Bochs VBE (BGA) da placa de vídeo padrão do QEMU, do Bochs
//! e do VirtualBox. Em outra placa, continua valendo o modo que o bootloader deixou.

use crate::disk;
use bootloader_api::info::{FrameBufferInfo, PixelFormat};
use x86_64::instructions::port::Port;

/// (nome, largura, altura)
pub const MODES: [(&str, u16, u16); 3] = [("HD", 1280, 720), ("Full HD", 1920, 1080), ("2K", 2560, 1440)];
const DEFAULT_MODE: usize = 1; // Full HD
/// Pixels do maior modo (para reservar os canvases uma vez só).
pub const MAX_PIXELS: usize = 2560 * 1440;

/// Setor do disco de dados que guarda a resolução (63 é do instalador, 64+ do NMONFS1).
const CONFIG_LBA: u32 = 62;
const CONFIG_MAGIC: &[u8] = b"NEMON_VIDEO=";

const VBE_INDEX: u16 = 0x1CE;
const VBE_DATA: u16 = 0x1CF;
const VBE_ID: u16 = 0;
const VBE_XRES: u16 = 1;
const VBE_YRES: u16 = 2;
const VBE_BPP: u16 = 3;
const VBE_ENABLE: u16 = 4;
const VBE_VIRT_WIDTH: u16 = 6;
const VBE_X_OFFSET: u16 = 8;
const VBE_Y_OFFSET: u16 = 9;
const VBE_MEMORY_64K: u16 = 10;
const ENABLED_LFB: u16 = 0x01 | 0x40;

fn vbe_read(reg: u16) -> u16 {
    unsafe {
        Port::<u16>::new(VBE_INDEX).write(reg);
        Port::<u16>::new(VBE_DATA).read()
    }
}

fn vbe_write(reg: u16, val: u16) {
    unsafe {
        Port::<u16>::new(VBE_INDEX).write(reg);
        Port::<u16>::new(VBE_DATA).write(val);
    }
}

fn pci_read(dev: u32, func: u32, off: u32) -> u32 {
    unsafe {
        Port::<u32>::new(0xCF8).write(0x8000_0000 | (dev << 11) | (func << 8) | off);
        Port::<u32>::new(0xCFC).read()
    }
}

/// Endereço físico da memória de vídeo de uma placa compatível com BGA.
fn find_bga() -> Option<u64> {
    for dev in 0..32 {
        for func in 0..8 {
            let id = pci_read(dev, func, 0);
            // 1234:1111 = QEMU/Bochs, 80EE:BEEF = VirtualBox (VBoxVGA)
            if id != 0x1111_1234 && id != 0xBEEF_80EE {
                continue;
            }
            let bar0 = pci_read(dev, func, 0x10);
            let is_mem32 = bar0 & 0b111 == 0;
            let base = (bar0 & 0xFFFF_FFF0) as u64;
            if is_mem32 && base != 0 && (0xB0C0..=0xB0CF).contains(&vbe_read(VBE_ID)) {
                return Some(base);
            }
        }
    }
    None
}

pub struct Video {
    pub fb: &'static mut [u8],
    pub info: FrameBufferInfo,
    /// Endereço virtual da memória de vídeo, se a placa deixa trocar de modo.
    vram: Option<*mut u8>,
}

impl Video {
    /// `phys_offset`: onde o bootloader mapeou a memória física (cobre os primeiros 4 GiB).
    pub fn new(fb: &'static mut [u8], info: FrameBufferInfo, phys_offset: Option<u64>) -> Self {
        let vram = match (phys_offset, find_bga()) {
            (Some(off), Some(phys)) => Some((off + phys) as *mut u8),
            _ => None,
        };
        Self { fb, info, vram }
    }

    pub fn can_switch(&self) -> bool {
        self.vram.is_some()
    }

    pub fn set_mode(&mut self, idx: usize) -> Result<(), &'static str> {
        let (_, w, h) = *MODES.get(idx).ok_or("resolução desconhecida")?;
        let vram = self.vram.ok_or("esta placa de vídeo não permite trocar a resolução")?;
        let len = w as usize * h as usize * 4;
        if len > vbe_read(VBE_MEMORY_64K) as usize * 64 * 1024 {
            return Err("memória de vídeo insuficiente");
        }
        let old = [VBE_XRES, VBE_YRES, VBE_BPP, VBE_VIRT_WIDTH, VBE_ENABLE].map(|r| (r, vbe_read(r)));
        vbe_write(VBE_ENABLE, 0);
        vbe_write(VBE_XRES, w);
        vbe_write(VBE_YRES, h);
        vbe_write(VBE_BPP, 32);
        vbe_write(VBE_ENABLE, ENABLED_LFB);
        vbe_write(VBE_VIRT_WIDTH, w);
        vbe_write(VBE_X_OFFSET, 0);
        vbe_write(VBE_Y_OFFSET, 0);
        if vbe_read(VBE_XRES) != w || vbe_read(VBE_YRES) != h || vbe_read(VBE_BPP) != 32 {
            // a placa recusou: volta para o modo anterior
            vbe_write(VBE_ENABLE, 0);
            for (reg, val) in old {
                vbe_write(reg, val);
            }
            return Err("a placa de vídeo recusou esta resolução");
        }
        self.info.width = w as usize;
        self.info.height = h as usize;
        self.info.stride = vbe_read(VBE_VIRT_WIDTH) as usize;
        self.info.bytes_per_pixel = 4;
        self.info.pixel_format = PixelFormat::Bgr;
        self.info.byte_len = self.info.stride * h as usize * 4;
        // O fb anterior aponta para a mesma memória e deixa de ser usado aqui.
        self.fb = unsafe { core::slice::from_raw_parts_mut(vram, self.info.byte_len) };
        Ok(())
    }
}

/// Aceita "1080p", "fullhd", "2k", "1920x1080"...
pub fn parse_mode(s: &str) -> Option<usize> {
    match s {
        "720p" | "720" | "hd" | "1280x720" => Some(0),
        "1080p" | "1080" | "fullhd" | "fhd" | "1920x1080" => Some(1),
        "1440p" | "1440" | "2k" | "qhd" | "2560x1440" => Some(2),
        _ => None,
    }
}

/// Resolução salva no disco de dados, ou Full HD se não houver nenhuma.
pub fn saved_mode() -> usize {
    let mut sec = [0u8; 512];
    if disk::read_sector_lba28(CONFIG_LBA, &mut sec).is_ok() && sec.starts_with(CONFIG_MAGIC) {
        let idx = sec[CONFIG_MAGIC.len()].wrapping_sub(b'0') as usize;
        if idx < MODES.len() {
            return idx;
        }
    }
    DEFAULT_MODE
}

pub fn save_mode(idx: usize) -> Result<(), &'static str> {
    let mut sec = [0u8; 512];
    sec[..CONFIG_MAGIC.len()].copy_from_slice(CONFIG_MAGIC);
    sec[CONFIG_MAGIC.len()] = b'0' + idx as u8;
    disk::write_sector_lba28(CONFIG_LBA, &sec)
}

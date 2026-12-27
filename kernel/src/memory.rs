//! Memória física: alocador de quadros (páginas de 4 KiB) a partir do mapa de memória
//! do bootloader. O bootloader mapeia toda a memória física a partir de um deslocamento
//! (`physical_memory_offset`), então qualquer quadro pode ser acessado por
//! `PHYS_OFFSET + endereço físico`.

use alloc::vec::Vec;
use bootloader_api::info::{MemoryRegionKind, MemoryRegions};
use core::sync::atomic::{AtomicU64, Ordering};
use spin::Mutex;

pub const PAGE: u64 = 4096;

static PHYS_OFFSET: AtomicU64 = AtomicU64::new(0);

struct FrameAlloc {
    /// Regiões livres [início, fim), já alinhadas em 4 KiB.
    regions: Vec<(u64, u64)>,
    idx: usize,
    next: u64,
    /// Quadros devolvidos (reaproveitados antes de avançar nas regiões).
    free: Vec<u64>,
    total: u64,
    in_use: u64,
}

static FRAMES: Mutex<Option<FrameAlloc>> = Mutex::new(None);

pub fn init(phys_offset: u64, regions: &MemoryRegions) {
    PHYS_OFFSET.store(phys_offset, Ordering::Relaxed);
    let mut list = Vec::new();
    let mut total = 0;
    for r in regions.iter() {
        if r.kind != MemoryRegionKind::Usable {
            continue;
        }
        // Abaixo de 1 MiB fica a BIOS/memória de vídeo antiga: melhor não mexer.
        let start = ((r.start.max(0x10_0000)) + PAGE - 1) & !(PAGE - 1);
        let end = r.end & !(PAGE - 1);
        if end > start {
            total += end - start;
            list.push((start, end));
        }
    }
    let next = list.first().map_or(0, |r| r.0);
    *FRAMES.lock() = Some(FrameAlloc { regions: list, idx: 0, next, free: Vec::new(), total, in_use: 0 });
}

pub fn phys_offset() -> u64 {
    PHYS_OFFSET.load(Ordering::Relaxed)
}

/// Ponteiro (no espaço do kernel) para um endereço físico.
pub fn phys_to_virt(p: u64) -> *mut u8 {
    (phys_offset() + p) as *mut u8
}

/// Aloca um quadro de 4 KiB zerado. Devolve o endereço físico.
pub fn alloc_frame() -> Option<u64> {
    let frame = {
        let mut g = FRAMES.lock();
        let fa = g.as_mut()?;
        let f = if let Some(f) = fa.free.pop() {
            f
        } else {
            loop {
                let (_, end) = *fa.regions.get(fa.idx)?;
                if fa.next + PAGE <= end {
                    let f = fa.next;
                    fa.next += PAGE;
                    break f;
                }
                fa.idx += 1;
                fa.next = fa.regions.get(fa.idx).map_or(0, |r| r.0);
            }
        };
        fa.in_use += PAGE;
        f
    };
    unsafe { core::ptr::write_bytes(phys_to_virt(frame), 0, PAGE as usize) };
    Some(frame)
}

/// Reserva `size` bytes físicos contíguos, alinhados e abaixo de 4 GiB (muitas placas só
/// endereçam 32 bits). Para o DMA dos drivers; não é devolvido. Conteúdo não zerado.
pub fn alloc_contiguous(size: u64, align: u64) -> Option<u64> {
    const LIMIT: u64 = 0x1_0000_0000;
    let align = align.max(PAGE);
    let size = (size.max(1) + PAGE - 1) & !(PAGE - 1);
    let mut g = FRAMES.lock();
    let fa = g.as_mut()?;
    for i in fa.idx..fa.regions.len() {
        let (region_start, end) = fa.regions[i];
        let start = if i == fa.idx { fa.next } else { region_start };
        let a = (start + align - 1) & !(align - 1);
        if a + size > end.min(LIMIT) {
            continue;
        }
        // o pedaço pulado pelo alinhamento continua disponível
        let mut f = start;
        while f < a {
            fa.free.push(f);
            f += PAGE;
        }
        if i == fa.idx {
            fa.next = a + size;
        } else {
            fa.regions[i].0 = a + size;
        }
        fa.in_use += size;
        return Some(a);
    }
    None
}

pub fn free_frame(f: u64) {
    let mut g = FRAMES.lock();
    if let Some(fa) = g.as_mut() {
        fa.in_use = fa.in_use.saturating_sub(PAGE);
        fa.free.push(f);
    }
}

/// (bytes livres, bytes totais) da memória para programas.
pub fn stats() -> (u64, u64) {
    let g = FRAMES.lock();
    match g.as_ref() {
        Some(fa) => (fa.total - fa.in_use, fa.total),
        None => (0, 0),
    }
}

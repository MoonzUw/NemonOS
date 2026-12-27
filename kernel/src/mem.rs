//! Memória física para os drivers:
//! - quadros contíguos abaixo de 4 GiB (para DMA: placas de rede e de som leem/escrevem
//!   direto na RAM e precisam do endereço FÍSICO);
//! - mapeamento de MMIO (registradores das placas) sem cache.
//!
//! Nada aqui entra em pânico: se faltar memória ou o mapeamento falhar, a função devolve
//! `None` e o driver simplesmente não é ativado.

use bootloader_api::info::{MemoryRegionKind, MemoryRegions};
use core::sync::atomic::{AtomicU64, Ordering};
use spin::Mutex;
use x86_64::registers::control::Cr3;
use x86_64::structures::paging::{
    FrameAllocator, Mapper, OffsetPageTable, Page, PageTable, PageTableFlags, PhysFrame, Size4KiB, Translate,
};
use x86_64::{PhysAddr, VirtAddr};

static PHYS_OFFSET: AtomicU64 = AtomicU64::new(0);

const MAX_RANGES: usize = 32;
const LOW_LIMIT: u64 = 0x10_0000; // abaixo de 1 MiB fica a BIOS etc.
const HIGH_LIMIT: u64 = 0x1_0000_0000; // 4 GiB: muitas placas só endereçam 32 bits

struct Ranges {
    r: [(u64, u64); MAX_RANGES],
    n: usize,
}

static FREE: Mutex<Ranges> = Mutex::new(Ranges { r: [(0, 0); MAX_RANGES], n: 0 });

/// Próximo endereço virtual livre para MMIO (0 = ainda não escolhido).
static MMIO_NEXT: Mutex<(u64, u64)> = Mutex::new((0, 0));

pub fn init(phys_offset: u64, regions: &MemoryRegions) {
    PHYS_OFFSET.store(phys_offset, Ordering::Relaxed);
    let mut free = FREE.lock();
    free.n = 0;
    let mut total = 0;
    for reg in regions.iter() {
        if reg.kind != MemoryRegionKind::Usable {
            continue;
        }
        let start = align_up(reg.start.max(LOW_LIMIT), 4096);
        let end = reg.end.min(HIGH_LIMIT) & !0xFFF;
        if end <= start || free.n == MAX_RANGES {
            continue;
        }
        let i = free.n;
        free.r[i] = (start, end);
        free.n += 1;
        total += end - start;
    }
    crate::serial_println!("[mem] {} KiB livres para DMA (<4 GiB)", total / 1024);
}

fn align_up(v: u64, a: u64) -> u64 {
    (v + a - 1) & !(a - 1)
}

pub fn phys_offset() -> u64 {
    PHYS_OFFSET.load(Ordering::Relaxed)
}

/// Reserva `size` bytes físicos contíguos alinhados a `align` (potência de 2, >= 4096).
fn alloc_phys(size: u64, align: u64) -> Option<u64> {
    let align = align.max(4096);
    let size = align_up(size.max(1), 4096);
    let mut free = FREE.lock();
    for i in 0..free.n {
        let (s, e) = free.r[i];
        let a = align_up(s, align);
        if a + size <= e {
            // o pedaço antes do alinhamento é perdido (só acontece com alinhamentos grandes)
            free.r[i].0 = a + size;
            return Some(a);
        }
    }
    None
}

/// Memória para DMA: endereço virtual (para o kernel) + físico (para a placa). Zerada.
#[derive(Clone, Copy)]
pub struct Dma {
    pub virt: *mut u8,
    pub phys: u64,
    pub size: usize,
}

// Ponteiro para memória física exclusiva do driver; o kernel tem uma única "thread".
unsafe impl Send for Dma {}

impl Dma {
    pub fn read<T: Copy>(&self, off: usize) -> T {
        debug_assert!(off + core::mem::size_of::<T>() <= self.size);
        unsafe { core::ptr::read_volatile(self.virt.add(off) as *const T) }
    }
    pub fn write<T: Copy>(&self, off: usize, v: T) {
        debug_assert!(off + core::mem::size_of::<T>() <= self.size);
        unsafe { core::ptr::write_volatile(self.virt.add(off) as *mut T, v) }
    }
    pub fn slice(&self) -> &mut [u8] {
        unsafe { core::slice::from_raw_parts_mut(self.virt, self.size) }
    }
}

pub fn dma_alloc(size: usize, align: usize) -> Option<Dma> {
    if phys_offset() == 0 {
        return None;
    }
    let phys = alloc_phys(size as u64, align as u64)?;
    let virt = (phys + phys_offset()) as *mut u8;
    unsafe { core::ptr::write_bytes(virt, 0, size) };
    Some(Dma { virt, phys, size })
}

struct Frames;

unsafe impl FrameAllocator<Size4KiB> for Frames {
    fn allocate_frame(&mut self) -> Option<PhysFrame<Size4KiB>> {
        let p = alloc_phys(4096, 4096)?;
        unsafe { core::ptr::write_bytes((p + phys_offset()) as *mut u8, 0, 4096) };
        Some(PhysFrame::containing_address(PhysAddr::new(p)))
    }
}

fn page_table() -> OffsetPageTable<'static> {
    let (l4, _) = Cr3::read();
    let virt = VirtAddr::new(l4.start_address().as_u64() + phys_offset());
    let table = unsafe { &mut *(virt.as_mut_ptr::<PageTable>()) };
    unsafe { OffsetPageTable::new(table, VirtAddr::new(phys_offset())) }
}

/// Endereço físico de um endereço virtual do kernel (None se não mapeado).
#[allow(dead_code)]
pub fn virt_to_phys(v: u64) -> Option<u64> {
    if phys_offset() == 0 {
        return None;
    }
    page_table().translate_addr(VirtAddr::new(v)).map(|p| p.as_u64())
}

/// Mapeia os registradores de uma placa (MMIO) sem cache. Devolve o endereço virtual.
pub fn map_mmio(phys: u64, size: u64) -> Option<u64> {
    if phys_offset() == 0 || phys == 0 || size == 0 || size > 64 * 1024 * 1024 {
        return None;
    }
    let mut pt = page_table();
    let mut next = MMIO_NEXT.lock();
    if next.0 == 0 {
        // escolhe uma entrada livre da tabela de nível 4 (512 GiB só para MMIO)
        let l4 = pt.level_4_table();
        let idx = (16..256).rev().find(|&i| l4[i].is_unused())?;
        let base = (idx as u64) << 39;
        *next = (base, base + (1u64 << 39));
    }
    let first = phys & !0xFFF;
    let last = (phys + size - 1) & !0xFFF;
    let pages = (last - first) / 4096 + 1;
    let virt_base = next.0;
    if virt_base + pages * 4096 > next.1 {
        return None;
    }
    let flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::NO_CACHE | PageTableFlags::WRITE_THROUGH;
    for i in 0..pages {
        let page = Page::<Size4KiB>::containing_address(VirtAddr::new(virt_base + i * 4096));
        let frame = PhysFrame::<Size4KiB>::containing_address(PhysAddr::new(first + i * 4096));
        match unsafe { pt.map_to(page, frame, flags, &mut Frames) } {
            Ok(f) => f.flush(),
            Err(_) => return None,
        }
    }
    next.0 = virt_base + pages * 4096 + 4096; // uma página de guarda entre mapeamentos
    Some(virt_base + (phys & 0xFFF))
}

/// Registradores MMIO de 32 bits.
#[derive(Clone, Copy)]
pub struct Mmio(pub u64);

impl Mmio {
    pub fn r32(&self, off: u32) -> u32 {
        unsafe { core::ptr::read_volatile((self.0 + off as u64) as *const u32) }
    }
    pub fn w32(&self, off: u32, v: u32) {
        unsafe { core::ptr::write_volatile((self.0 + off as u64) as *mut u32, v) }
    }
    pub fn r16(&self, off: u32) -> u16 {
        unsafe { core::ptr::read_volatile((self.0 + off as u64) as *const u16) }
    }
    pub fn w16(&self, off: u32, v: u16) {
        unsafe { core::ptr::write_volatile((self.0 + off as u64) as *mut u16, v) }
    }
    pub fn r8(&self, off: u32) -> u8 {
        unsafe { core::ptr::read_volatile((self.0 + off as u64) as *const u8) }
    }
    pub fn w8(&self, off: u32, v: u8) {
        unsafe { core::ptr::write_volatile((self.0 + off as u64) as *mut u8, v) }
    }
}

/// Espera ativa com limite de tempo (ms). Devolve true se `cond` ficou verdadeira.
pub fn wait_until(ms: u64, mut cond: impl FnMut() -> bool) -> bool {
    let start = crate::interrupts::ticks();
    let limit = ms * crate::interrupts::TICK_HZ / 1000 + 1;
    loop {
        if cond() {
            return true;
        }
        if crate::interrupts::ticks().wrapping_sub(start) > limit {
            return cond();
        }
        core::hint::spin_loop();
    }
}

/// Pausa curta (ms) sem depender de interrupções estarem ligadas... mas usando o PIT.
pub fn sleep_ms(ms: u64) {
    let start = crate::interrupts::ticks();
    let limit = ms * crate::interrupts::TICK_HZ / 1000 + 1;
    while crate::interrupts::ticks().wrapping_sub(start) < limit {
        core::hint::spin_loop();
    }
}

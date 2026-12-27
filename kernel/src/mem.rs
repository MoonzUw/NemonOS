//! Memória física para os drivers:
//! - quadros contíguos abaixo de 4 GiB (para DMA: placas de rede e de som leem/escrevem
//!   direto na RAM e precisam do endereço FÍSICO);
//! - mapeamento de MMIO (registradores das placas) sem cache.
//!
//! Os quadros vêm do mesmo alocador dos programas Linux (`memory.rs`).
//!
//! Nada aqui entra em pânico: se faltar memória ou o mapeamento falhar, a função devolve
//! `None` e o driver simplesmente não é ativado.

use crate::memory::{alloc_contiguous as alloc_phys, phys_offset};
use spin::Mutex;
use x86_64::registers::control::Cr3;
use x86_64::structures::paging::{
    FrameAllocator, Mapper, OffsetPageTable, Page, PageTable, PageTableFlags, PhysFrame, Size4KiB, Translate,
};
use x86_64::{PhysAddr, VirtAddr};

/// Próximo endereço virtual livre para MMIO (0 = ainda não escolhido).
static MMIO_NEXT: Mutex<(u64, u64)> = Mutex::new((0, 0));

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

/// Tempo passado, com ou sem interrupções. Nas syscalls do Linux elas ficam desligadas e o
/// contador do timer não anda: aí conta os ciclos da CPU (supondo no máximo ~5 GHz, ou
/// seja, a espera pode ser um pouco mais longa, mas nunca infinita).
struct Timeout {
    tick: u64,
    ticks: u64,
    tsc: u64,
    cycles: u64,
}

impl Timeout {
    fn new(ms: u64) -> Self {
        Self {
            tick: crate::interrupts::ticks(),
            ticks: ms * crate::interrupts::TICK_HZ / 1000 + 1,
            tsc: unsafe { core::arch::x86_64::_rdtsc() },
            cycles: (ms + 1) * 5_000_000,
        }
    }
    fn expired(&self) -> bool {
        if x86_64::instructions::interrupts::are_enabled() {
            crate::interrupts::ticks().wrapping_sub(self.tick) > self.ticks
        } else {
            unsafe { core::arch::x86_64::_rdtsc() }.wrapping_sub(self.tsc) > self.cycles
        }
    }
}

/// Espera ativa com limite de tempo (ms). Devolve true se `cond` ficou verdadeira.
pub fn wait_until(ms: u64, mut cond: impl FnMut() -> bool) -> bool {
    let t = Timeout::new(ms);
    loop {
        if cond() {
            return true;
        }
        if t.expired() {
            return cond();
        }
        core::hint::spin_loop();
    }
}

/// Pausa curta (ms).
pub fn sleep_ms(ms: u64) {
    let t = Timeout::new(ms);
    while !t.expired() {
        core::hint::spin_loop();
    }
}

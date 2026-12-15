//! Driver da placa de rede Intel e1000 (82540EM), a placa padrão do QEMU e do VirtualBox.
//!
//! A placa lê e escreve pacotes direto na memória (DMA) por dois anéis de descritores:
//! um de recepção (RX) e um de envio (TX). O kernel só olha os descritores (sem
//! interrupções): `receive` vê se chegou pacote, `transmit` põe um pacote na fila.

use crate::memory;
use alloc::vec::Vec;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{Ordering, compiler_fence};
use smoltcp::phy::{self, Device, DeviceCapabilities, Medium};
use smoltcp::time::Instant;
use x86_64::instructions::port::Port;

const N_RX: usize = 64;
const N_TX: usize = 64;
const BUF: usize = 2048;

const CTRL: u32 = 0x0000;
const STATUS: u32 = 0x0008;
const EERD: u32 = 0x0014;
const IMC: u32 = 0x00D8;
const RCTL: u32 = 0x0100;
const TCTL: u32 = 0x0400;
const TIPG: u32 = 0x0410;
const RDBAL: u32 = 0x2800;
const RDBAH: u32 = 0x2804;
const RDLEN: u32 = 0x2808;
const RDH: u32 = 0x2810;
const RDT: u32 = 0x2818;
const TDBAL: u32 = 0x3800;
const TDBAH: u32 = 0x3804;
const TDLEN: u32 = 0x3808;
const TDH: u32 = 0x3810;
const TDT: u32 = 0x3818;
const MTA: u32 = 0x5200;
const RAL0: u32 = 0x5400;
const RAH0: u32 = 0x5404;

// ---- PCI ---------------------------------------------------------------------------

fn pci_read(bus: u8, dev: u8, func: u8, off: u8) -> u32 {
    let addr = 0x8000_0000u32 | (bus as u32) << 16 | (dev as u32) << 11 | (func as u32) << 8 | (off as u32 & 0xFC);
    unsafe {
        Port::<u32>::new(0xCF8).write(addr);
        Port::<u32>::new(0xCFC).read()
    }
}

fn pci_write(bus: u8, dev: u8, func: u8, off: u8, v: u32) {
    let addr = 0x8000_0000u32 | (bus as u32) << 16 | (dev as u32) << 11 | (func as u32) << 8 | (off as u32 & 0xFC);
    unsafe {
        Port::<u32>::new(0xCF8).write(addr);
        Port::<u32>::new(0xCFC).write(v);
    }
}

/// Procura uma e1000 nos barramentos PCI. Devolve (endereço físico dos registradores, id).
fn find() -> Option<(u64, u16)> {
    // 82540EM (QEMU), 82545EM, 82574L e 82543GC usam o mesmo conjunto básico de registradores
    const IDS: [u16; 5] = [0x100E, 0x100F, 0x10D3, 0x1004, 0x1015];
    for bus in 0..=255u8 {
        for dev in 0..32u8 {
            let id = pci_read(bus, dev, 0, 0);
            if id & 0xFFFF == 0xFFFF {
                continue;
            }
            if id & 0xFFFF == 0x8086 && IDS.contains(&((id >> 16) as u16)) {
                let bar0 = pci_read(bus, dev, 0, 0x10);
                if bar0 & 1 != 0 {
                    continue; // BAR de porta de I/O: não suportado
                }
                let mut base = (bar0 & !0xF) as u64;
                if (bar0 >> 1) & 3 == 2 {
                    base |= (pci_read(bus, dev, 0, 0x14) as u64) << 32; // BAR de 64 bits
                }
                // liga o acesso à memória e o bus mastering (DMA)
                let cmd = pci_read(bus, dev, 0, 0x04);
                pci_write(bus, dev, 0, 0x04, cmd | 0x6);
                return Some((base, (id >> 16) as u16));
            }
        }
    }
    None
}

// ---- Placa ---------------------------------------------------------------------------

pub struct E1000 {
    regs: u64,
    rx_ring: u64,
    tx_ring: u64,
    rx_bufs: Vec<u64>,
    tx_bufs: Vec<u64>,
    rx_cur: usize,
    tx_cur: usize,
    pub mac: [u8; 6],
    pub model: u16,
    pub rx_packets: u64,
    pub tx_packets: u64,
}

impl E1000 {
    fn r(&self, reg: u32) -> u32 {
        unsafe { read_volatile((self.regs + reg as u64) as *const u32) }
    }
    fn w(&self, reg: u32, v: u32) {
        unsafe { write_volatile((self.regs + reg as u64) as *mut u32, v) }
    }

    fn desc(&self, ring: u64, i: usize) -> *mut u8 {
        memory::phys_to_virt(ring + (i * 16) as u64)
    }

    pub fn init() -> Option<Self> {
        let (phys, model) = find()?;
        // Os registradores ficam numa faixa de memória física (MMIO), acessível pelo
        // mapeamento de toda a memória física que o bootloader montou.
        let regs = memory::phys_to_virt(phys) as u64;
        let mut d = E1000 {
            regs,
            rx_ring: 0,
            tx_ring: 0,
            rx_bufs: Vec::new(),
            tx_bufs: Vec::new(),
            rx_cur: 0,
            tx_cur: 0,
            mac: [0; 6],
            model,
            rx_packets: 0,
            tx_packets: 0,
        };
        // reset
        d.w(IMC, 0xFFFF_FFFF);
        d.w(CTRL, d.r(CTRL) | (1 << 26));
        for _ in 0..100_000 {
            if d.r(CTRL) & (1 << 26) == 0 {
                break;
            }
            core::hint::spin_loop();
        }
        d.w(IMC, 0xFFFF_FFFF); // sem interrupções: o kernel consulta os anéis
        // link ligado (SLU) com velocidade automática (ASDE)
        d.w(CTRL, (d.r(CTRL) | (1 << 6) | (1 << 5)) & !(1 << 3) & !(1 << 31));
        // endereço MAC: o QEMU já deixa em RAL/RAH; senão lê da EEPROM
        let (ral, rah) = (d.r(RAL0), d.r(RAH0));
        if ral != 0 {
            d.mac = [ral as u8, (ral >> 8) as u8, (ral >> 16) as u8, (ral >> 24) as u8, rah as u8, (rah >> 8) as u8];
        } else {
            for i in 0..3u32 {
                d.w(EERD, (i << 8) | 1);
                let mut v = 0;
                for _ in 0..100_000 {
                    v = d.r(EERD);
                    if v & (1 << 4) != 0 {
                        break;
                    }
                }
                let word = (v >> 16) as u16;
                d.mac[i as usize * 2] = word as u8;
                d.mac[i as usize * 2 + 1] = (word >> 8) as u8;
            }
            let m = d.mac;
            d.w(RAL0, u32::from_le_bytes([m[0], m[1], m[2], m[3]]));
            d.w(RAH0, u16::from_le_bytes([m[4], m[5]]) as u32 | (1 << 31));
        }
        for i in 0..128 {
            d.w(MTA + i * 4, 0);
        }

        // anel de recepção
        d.rx_ring = memory::alloc_frame()?;
        for i in 0..N_RX {
            let b = memory::alloc_frame()?;
            d.rx_bufs.push(b);
            let p = d.desc(d.rx_ring, i);
            unsafe {
                write_volatile(p as *mut u64, b);
                write_volatile(p.add(12), 0); // status
            }
        }
        d.w(RDBAL, d.rx_ring as u32);
        d.w(RDBAH, (d.rx_ring >> 32) as u32);
        d.w(RDLEN, (N_RX * 16) as u32);
        d.w(RDH, 0);
        d.w(RDT, (N_RX - 1) as u32);
        // EN | BAM (broadcast) | buffer de 2048 | SECRC (tira o CRC)
        d.w(RCTL, (1 << 1) | (1 << 15) | (1 << 26));

        // anel de envio (todos os descritores começam "livres": DD ligado)
        d.tx_ring = memory::alloc_frame()?;
        for i in 0..N_TX {
            let b = memory::alloc_frame()?;
            d.tx_bufs.push(b);
            let p = d.desc(d.tx_ring, i);
            unsafe {
                write_volatile(p as *mut u64, b);
                write_volatile(p.add(12), 1);
            }
        }
        d.w(TDBAL, d.tx_ring as u32);
        d.w(TDBAH, (d.tx_ring >> 32) as u32);
        d.w(TDLEN, (N_TX * 16) as u32);
        d.w(TDH, 0);
        d.w(TDT, 0);
        // EN | PSP | CT=0x0F | COLD=0x40
        d.w(TCTL, (1 << 1) | (1 << 3) | (0x0F << 4) | (0x40 << 12));
        d.w(TIPG, 10 | (8 << 10) | (6 << 20));
        Some(d)
    }

    pub fn link_up(&self) -> bool {
        self.r(STATUS) & 2 != 0
    }

    /// Tira um pacote do anel de recepção (cópia), se tiver chegado algum.
    fn take_rx(&mut self) -> Option<Vec<u8>> {
        let p = self.desc(self.rx_ring, self.rx_cur);
        let status = unsafe { read_volatile(p.add(12)) };
        if status & 1 == 0 {
            return None;
        }
        compiler_fence(Ordering::SeqCst);
        let len = unsafe { read_volatile(p.add(8) as *const u16) } as usize;
        let errors = unsafe { read_volatile(p.add(13)) };
        let data = if errors == 0 && len <= BUF {
            let src = memory::phys_to_virt(self.rx_bufs[self.rx_cur]);
            Some(unsafe { core::slice::from_raw_parts(src, len) }.to_vec())
        } else {
            None
        };
        // devolve o descritor para a placa
        unsafe { write_volatile(p.add(12), 0) };
        compiler_fence(Ordering::SeqCst);
        self.w(RDT, self.rx_cur as u32);
        self.rx_cur = (self.rx_cur + 1) % N_RX;
        self.rx_packets += data.is_some() as u64;
        data.or_else(|| self.take_rx())
    }

    fn tx_free(&self) -> bool {
        let p = self.desc(self.tx_ring, self.tx_cur);
        unsafe { read_volatile(p.add(12)) & 1 != 0 }
    }

    fn send(&mut self, len: usize, fill: impl FnOnce(&mut [u8])) {
        let len = len.min(BUF);
        let buf = unsafe { core::slice::from_raw_parts_mut(memory::phys_to_virt(self.tx_bufs[self.tx_cur]), len) };
        fill(buf);
        let p = self.desc(self.tx_ring, self.tx_cur);
        unsafe {
            write_volatile(p.add(8) as *mut u16, len as u16);
            write_volatile(p.add(10), 0); // cso
            write_volatile(p.add(11), 0x01 | 0x02 | 0x08); // EOP | IFCS | RS
            write_volatile(p.add(12), 0); // status
        }
        compiler_fence(Ordering::SeqCst);
        self.tx_cur = (self.tx_cur + 1) % N_TX;
        self.w(TDT, self.tx_cur as u32);
        self.tx_packets += 1;
    }
}

// ---- smoltcp -------------------------------------------------------------------------

pub struct RxTok(Vec<u8>);
pub struct TxTok<'a>(&'a mut E1000);

impl phy::RxToken for RxTok {
    fn consume<R, F>(self, f: F) -> R
    where
        F: FnOnce(&[u8]) -> R,
    {
        f(&self.0)
    }
}

impl phy::TxToken for TxTok<'_> {
    fn consume<R, F>(self, len: usize, f: F) -> R
    where
        F: FnOnce(&mut [u8]) -> R,
    {
        let mut out = None;
        self.0.send(len, |b| out = Some(f(b)));
        out.unwrap()
    }
}

impl Device for E1000 {
    type RxToken<'a> = RxTok;
    type TxToken<'a> = TxTok<'a>;

    fn receive(&mut self, _t: Instant) -> Option<(RxTok, TxTok<'_>)> {
        if !self.tx_free() {
            return None;
        }
        let data = self.take_rx()?;
        Some((RxTok(data), TxTok(self)))
    }

    fn transmit(&mut self, _t: Instant) -> Option<TxTok<'_>> {
        if self.tx_free() { Some(TxTok(self)) } else { None }
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut c = DeviceCapabilities::default();
        c.max_transmission_unit = 1514;
        c.max_burst_size = Some(N_TX / 2);
        c.medium = Medium::Ethernet;
        c
    }
}


//! Realtek RTL8139 (QEMU `-device rtl8139` e placas antigas). Usa portas de I/O.

use super::NetDriver;
use crate::mem::{self, Dma};
use crate::pci::Device;
use alloc::boxed::Box;
use x86_64::instructions::port::Port;

const RX_LEN: usize = 8192;
const RX_ALLOC: usize = RX_LEN + 16 + 1536 + 4096; // WRAP: o pacote pode passar do fim

const IDS: &[(u16, u16, &str)] = &[
    (0x10EC, 0x8139, "Realtek RTL8139"),
    (0x10EC, 0x8138, "Realtek RTL8139B"),
    (0x1113, 0x1211, "Accton EN1207D (RTL8139)"),
    (0x1186, 0x1300, "D-Link DFE-538TX (RTL8139)"),
    (0x1186, 0x1340, "D-Link DFE-690TXD (RTL8139)"),
    (0x13D1, 0xAB06, "Abocom FE2000VX (RTL8139)"),
    (0x1259, 0xA117, "Allied Telesyn (RTL8139)"),
    (0x14EA, 0xAB06, "Planex FNW-3603-TX (RTL8139)"),
    (0x018A, 0x0106, "LevelOne FPC-0106TX (RTL8139)"),
];

pub struct Rtl8139 {
    io: u16,
    name: &'static str,
    mac: [u8; 6],
    rx: Dma,
    tx: Dma,
    rx_off: usize,
    tx_cur: usize,
}

fn outb(p: u16, v: u8) {
    unsafe { Port::<u8>::new(p).write(v) }
}
fn inb(p: u16) -> u8 {
    unsafe { Port::<u8>::new(p).read() }
}
fn outw(p: u16, v: u16) {
    unsafe { Port::<u16>::new(p).write(v) }
}
fn outl(p: u16, v: u32) {
    unsafe { Port::<u32>::new(p).write(v) }
}
fn inl(p: u16) -> u32 {
    unsafe { Port::<u32>::new(p).read() }
}

pub fn probe(dev: &Device) -> Result<Option<Box<dyn NetDriver>>, &'static str> {
    let Some(&(_, _, name)) = IDS.iter().find(|(v, d, _)| *v == dev.vendor && *d == dev.device) else {
        return Ok(None);
    };
    let io = dev.bar_io(0).ok_or("BAR0 de I/O ausente")?;
    dev.enable(true, false, true);

    outb(io + 0x52, 0x00); // CONFIG1: liga
    outb(io + 0x37, 0x10); // reset
    if !mem::wait_until(100, || inb(io + 0x37) & 0x10 == 0) {
        return Err("reset não terminou");
    }

    let mut mac = [0u8; 6];
    for (i, m) in mac.iter_mut().enumerate() {
        *m = inb(io + i as u16);
    }
    if mac.iter().all(|&b| b == 0) || mac.iter().all(|&b| b == 0xFF) {
        return Err("endereço MAC inválido");
    }

    let rx = mem::dma_alloc(RX_ALLOC, 4096).ok_or("sem memória para DMA")?;
    let tx = mem::dma_alloc(4 * 2048, 4096).ok_or("sem memória para DMA")?;
    if rx.phys + RX_ALLOC as u64 > 0xFFFF_FFFF || tx.phys > 0xFFFF_FFFF {
        return Err("memória de DMA acima de 4 GiB");
    }

    outl(io + 0x30, rx.phys as u32); // RBSTART
    outw(io + 0x3C, 0x0000); // IMR: sem interrupções (polling)
    outw(io + 0x3E, 0xFFFF); // limpa ISR
    // RCR: APM (meu MAC) | AM (multicast) | AB (broadcast) | WRAP; buffer de 8 KiB
    outl(io + 0x44, (1 << 1) | (1 << 2) | (1 << 3) | (1 << 7));
    // TCR: IFG padrão, DMA de 1024 bytes
    outl(io + 0x40, (0x03 << 24) | (0x06 << 8));
    outb(io + 0x37, 0x0C); // RE | TE
    for i in 0..4u16 {
        outl(io + 0x20 + i * 4, (tx.phys + i as u64 * 2048) as u32);
    }

    Ok(Some(Box::new(Rtl8139 { io, name, mac, rx, tx, rx_off: 0, tx_cur: 0 })))
}

impl NetDriver for Rtl8139 {
    fn name(&self) -> &'static str {
        self.name
    }
    fn mac(&self) -> [u8; 6] {
        self.mac
    }
    fn link_up(&self) -> bool {
        // MSR bit 2 = LINKB (0 = link OK)
        inb(self.io + 0x58) & 0x04 == 0
    }
    fn tx_ready(&self) -> bool {
        let v = inl(self.io + 0x10 + (self.tx_cur as u16) * 4);
        v & (1 << 13) != 0 || v == 0
    }
    fn burst(&self) -> usize {
        4 // 4 slots de envio e só 8 KiB de recepção
    }
    fn send(&mut self, frame: &[u8]) -> Result<(), &'static str> {
        if frame.len() > 1514 {
            return Err("quadro grande demais");
        }
        let i = self.tx_cur;
        let tsd = self.io + 0x10 + (i as u16) * 4;
        // OWN (bit 13) = 1 quando a placa já copiou o quadro anterior deste slot
        if !mem::wait_until(20, || {
            let v = inl(tsd);
            v & (1 << 13) != 0 || v == 0
        }) {
            return Err("fila de envio cheia");
        }
        let buf = &mut self.tx.slice()[i * 2048..i * 2048 + 2048];
        buf[..frame.len()].copy_from_slice(frame);
        let len = frame.len().max(60);
        if len > frame.len() {
            buf[frame.len()..len].fill(0);
        }
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        outl(tsd, len as u32); // escrever o tamanho com OWN=0 começa o envio
        self.tx_cur = (i + 1) % 4;
        Ok(())
    }
    fn recv(&mut self, out: &mut [u8]) -> Option<usize> {
        // CR bit 0 = BUFE (buffer vazio)
        if inb(self.io + 0x37) & 0x01 != 0 {
            return None;
        }
        let buf = self.rx.slice();
        let off = self.rx_off;
        let status = u16::from_le_bytes([buf[off], buf[off + 1]]);
        let len = u16::from_le_bytes([buf[off + 2], buf[off + 3]]) as usize;
        if status & 0x01 == 0 || !(64..=1792).contains(&len) {
            // pacote ruim ou dessincronizado: reinicia a recepção
            outb(self.io + 0x37, 0x04);
            outb(self.io + 0x37, 0x0C);
            outl(self.io + 0x44, (1 << 1) | (1 << 2) | (1 << 3) | (1 << 7));
            self.rx_off = 0;
            outw(self.io + 0x38, 0u16.wrapping_sub(16));
            outw(self.io + 0x3E, 0xFFFF);
            return Some(0);
        }
        let data_len = len - 4; // sem CRC
        let n = data_len.min(out.len());
        out[..n].copy_from_slice(&buf[off + 4..off + 4 + n]);
        self.rx_off = (off + len + 4 + 3) & !3;
        self.rx_off %= RX_LEN;
        outw(self.io + 0x38, (self.rx_off as u16).wrapping_sub(16)); // CAPR
        outw(self.io + 0x3E, 0x0001 | 0x0010); // ROK | RXOVW
        Some(n)
    }
}

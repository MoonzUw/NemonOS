//! Intel 8254x/8257x "e1000" (QEMU `-device e1000` e `-device e1000e`, e muitas placas reais).
//! Usa descritores "legacy", que todas essas placas aceitam. Sem interrupções: o kernel
//! consulta os anéis a cada volta do laço principal.

use super::NetDriver;
use crate::mem::{self, Dma, Mmio};
use crate::pci::Device;
use alloc::boxed::Box;

const CTRL: u32 = 0x0000;
const STATUS: u32 = 0x0008;
const EERD: u32 = 0x0014;
const ICR: u32 = 0x00C0;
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

const N_RX: usize = 64;
const N_TX: usize = 64;
const BUF: usize = 2048;

/// IDs conhecidos (Intel). Os "PCH" (I217/I218/I219) são marcados como experimentais.
const IDS: &[(u16, &str, bool)] = &[
    (0x100E, "Intel 82540EM (e1000)", false),
    (0x100F, "Intel 82545EM", false),
    (0x1004, "Intel 82543GC", false),
    (0x100C, "Intel 82544GC", false),
    (0x1010, "Intel 82546EB", false),
    (0x1011, "Intel 82545EM", false),
    (0x1015, "Intel 82540EM (LOM)", false),
    (0x1016, "Intel 82540EP", false),
    (0x1017, "Intel 82540EP", false),
    (0x101E, "Intel 82540EP", false),
    (0x1026, "Intel 82545GM", false),
    (0x1076, "Intel 82541GI", false),
    (0x1079, "Intel 82546GB", false),
    (0x107C, "Intel 82541PI", false),
    (0x105E, "Intel 82571EB", false),
    (0x107D, "Intel 82572EI", false),
    (0x108B, "Intel 82573V", false),
    (0x108C, "Intel 82573E", false),
    (0x109A, "Intel 82573L", false),
    (0x10B9, "Intel 82572EI", false),
    (0x10D3, "Intel 82574L (e1000e)", false),
    (0x10F6, "Intel 82574L", false),
    (0x150C, "Intel 82583V", false),
    (0x10EA, "Intel 82577LM", true),
    (0x10EB, "Intel 82577LC", true),
    (0x10EF, "Intel 82578DM", true),
    (0x10F0, "Intel 82578DC", true),
    (0x1502, "Intel 82579LM", true),
    (0x1503, "Intel 82579V", true),
    (0x153A, "Intel I217-LM", true),
    (0x153B, "Intel I217-V", true),
    (0x155A, "Intel I218-LM", true),
    (0x1559, "Intel I218-V", true),
    (0x15A0, "Intel I218-LM", true),
    (0x15A1, "Intel I218-V", true),
    (0x15A2, "Intel I218-LM", true),
    (0x15A3, "Intel I218-V", true),
    (0x156F, "Intel I219-LM", true),
    (0x1570, "Intel I219-V", true),
    (0x15B7, "Intel I219-LM", true),
    (0x15B8, "Intel I219-V", true),
    (0x15BB, "Intel I219-LM", true),
    (0x15BC, "Intel I219-V", true),
    (0x15BD, "Intel I219-LM", true),
    (0x15BE, "Intel I219-V", true),
    (0x15D7, "Intel I219-LM", true),
    (0x15D8, "Intel I219-V", true),
    (0x15E3, "Intel I219-LM", true),
    (0x15D6, "Intel I219-V", true),
    (0x0D4C, "Intel I219-LM", true),
    (0x0D4D, "Intel I219-V", true),
    (0x0D4E, "Intel I219-LM", true),
    (0x0D4F, "Intel I219-V", true),
    (0x15FA, "Intel I219-V", true),
    (0x15F9, "Intel I219-LM", true),
    (0x1A1E, "Intel I219-LM", true),
    (0x1A1F, "Intel I219-V", true),
];

pub struct E1000 {
    regs: Mmio,
    name: &'static str,
    mac: [u8; 6],
    rx_ring: Dma,
    tx_ring: Dma,
    rx_bufs: Dma,
    tx_bufs: Dma,
    rx_cur: usize,
    tx_cur: usize,
}

pub fn probe(dev: &Device) -> Result<Option<Box<dyn NetDriver>>, &'static str> {
    if dev.vendor != 0x8086 {
        return Ok(None);
    }
    let Some(&(_, name, experimental)) = IDS.iter().find(|(id, _, _)| *id == dev.device) else {
        return Ok(None);
    };
    if experimental {
        crate::serial_println!("[e1000] {}: suporte experimental", name);
    }
    let (bar, size) = dev.bar_mem(0).ok_or("BAR0 de memória ausente")?;
    dev.enable(false, true, true);
    let base = mem::map_mmio(bar, size.clamp(0x2_0000, 0x10_0000)).ok_or("não foi possível mapear os registradores")?;
    let regs = Mmio(base);
    if regs.r32(STATUS) == 0xFFFF_FFFF {
        return Err("placa não responde (registradores 0xFFFFFFFF)");
    }

    // reset da placa
    regs.w32(IMC, 0xFFFF_FFFF);
    regs.w32(RCTL, 0);
    regs.w32(TCTL, 0);
    mem::sleep_ms(10);
    regs.w32(CTRL, regs.r32(CTRL) | (1 << 26));
    mem::sleep_ms(5);
    if !mem::wait_until(200, || regs.r32(CTRL) & (1 << 26) == 0) {
        return Err("reset não terminou");
    }
    mem::sleep_ms(10);
    regs.w32(IMC, 0xFFFF_FFFF);
    let _ = regs.r32(ICR);

    // link: Set Link Up + autodetecção de velocidade; tira reset do PHY e VLAN
    let ctrl = regs.r32(CTRL);
    regs.w32(CTRL, (ctrl | (1 << 6) | (1 << 5)) & !((1 << 3) | (1 << 31) | (1 << 7) | (1 << 30)));

    let mac = read_mac(&regs).ok_or("endereço MAC inválido")?;
    regs.w32(RAL0, u32::from_le_bytes([mac[0], mac[1], mac[2], mac[3]]));
    regs.w32(RAH0, u16::from_le_bytes([mac[4], mac[5]]) as u32 | (1 << 31));
    for i in 0..128 {
        regs.w32(MTA + i * 4, 0);
    }

    let rx_ring = mem::dma_alloc(N_RX * 16, 4096).ok_or("sem memória para DMA")?;
    let tx_ring = mem::dma_alloc(N_TX * 16, 4096).ok_or("sem memória para DMA")?;
    let rx_bufs = mem::dma_alloc(N_RX * BUF, 4096).ok_or("sem memória para DMA")?;
    let tx_bufs = mem::dma_alloc(N_TX * BUF, 4096).ok_or("sem memória para DMA")?;

    for i in 0..N_RX {
        rx_ring.write::<u64>(i * 16, rx_bufs.phys + (i * BUF) as u64);
    }
    for i in 0..N_TX {
        tx_ring.write::<u64>(i * 16, tx_bufs.phys + (i * BUF) as u64);
        tx_ring.write::<u8>(i * 16 + 12, 1); // DD: livre
    }

    regs.w32(RDBAL, rx_ring.phys as u32);
    regs.w32(RDBAH, (rx_ring.phys >> 32) as u32);
    regs.w32(RDLEN, (N_RX * 16) as u32);
    regs.w32(RDH, 0);
    regs.w32(RDT, (N_RX - 1) as u32);
    // EN | BAM (broadcast) | SECRC (tira o CRC) | buffers de 2048
    regs.w32(RCTL, (1 << 1) | (1 << 15) | (1 << 26));

    regs.w32(TDBAL, tx_ring.phys as u32);
    regs.w32(TDBAH, (tx_ring.phys >> 32) as u32);
    regs.w32(TDLEN, (N_TX * 16) as u32);
    regs.w32(TDH, 0);
    regs.w32(TDT, 0);
    regs.w32(TIPG, 0x0060_200A);
    // EN | PSP | CT=0x0F | COLD=0x40 (full duplex)
    regs.w32(TCTL, (1 << 1) | (1 << 3) | (0x0F << 4) | (0x40 << 12));

    Ok(Some(Box::new(E1000 { regs, name, mac, rx_ring, tx_ring, rx_bufs, tx_bufs, rx_cur: 0, tx_cur: 0 })))
}

fn valid_mac(m: &[u8; 6]) -> bool {
    m.iter().any(|&b| b != 0) && m.iter().any(|&b| b != 0xFF) && m[0] & 1 == 0
}

fn read_mac(regs: &Mmio) -> Option<[u8; 6]> {
    // 1) o firmware/BIOS normalmente já deixou o MAC no registrador RAL/RAH
    let lo = regs.r32(RAL0).to_le_bytes();
    let hi = regs.r32(RAH0).to_le_bytes();
    let m = [lo[0], lo[1], lo[2], lo[3], hi[0], hi[1]];
    if valid_mac(&m) {
        return Some(m);
    }
    // 2) EEPROM: dois formatos de EERD (8254x usa bit 4 = pronto; 8257x usa bit 1)
    for &(shift, done) in &[(8u32, 1u32 << 4), (2u32, 1u32 << 1)] {
        let mut m = [0u8; 6];
        let mut ok = true;
        for w in 0..3u32 {
            regs.w32(EERD, 1 | (w << shift));
            let mut val = 0;
            if !mem::wait_until(10, || {
                val = regs.r32(EERD);
                val & done != 0
            }) {
                ok = false;
                break;
            }
            let word = (val >> 16) as u16;
            m[w as usize * 2] = word as u8;
            m[w as usize * 2 + 1] = (word >> 8) as u8;
        }
        if ok && valid_mac(&m) {
            return Some(m);
        }
    }
    None
}

impl NetDriver for E1000 {
    fn name(&self) -> &'static str {
        self.name
    }
    fn mac(&self) -> [u8; 6] {
        self.mac
    }
    fn link_up(&self) -> bool {
        self.regs.r32(STATUS) & 0x2 != 0
    }
    fn tx_ready(&self) -> bool {
        self.tx_ring.read::<u8>(self.tx_cur * 16 + 12) & 1 != 0
    }
    fn burst(&self) -> usize {
        N_TX / 2
    }
    fn send(&mut self, frame: &[u8]) -> Result<(), &'static str> {
        if frame.len() > 1514 {
            return Err("quadro grande demais");
        }
        let i = self.tx_cur;
        let d = i * 16;
        // espera o descritor ficar livre (DD)
        let ring = self.tx_ring;
        if !mem::wait_until(20, || ring.read::<u8>(d + 12) & 1 != 0) {
            return Err("fila de envio cheia");
        }
        let buf = &mut self.tx_bufs.slice()[i * BUF..i * BUF + BUF];
        buf[..frame.len()].copy_from_slice(frame);
        let len = frame.len().max(60);
        if len > frame.len() {
            buf[frame.len()..len].fill(0);
        }
        ring.write::<u16>(d + 8, len as u16);
        ring.write::<u8>(d + 10, 0);
        ring.write::<u8>(d + 11, 0x01 | 0x02 | 0x08); // EOP | IFCS | RS
        ring.write::<u8>(d + 12, 0);
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        self.tx_cur = (i + 1) % N_TX;
        self.regs.w32(TDT, self.tx_cur as u32);
        Ok(())
    }
    fn recv(&mut self, out: &mut [u8]) -> Option<usize> {
        let i = self.rx_cur;
        let d = i * 16;
        let status = self.rx_ring.read::<u8>(d + 12);
        if status & 1 == 0 {
            return None;
        }
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        let len = self.rx_ring.read::<u16>(d + 8) as usize;
        let errors = self.rx_ring.read::<u8>(d + 13);
        let ok = status & 0x02 != 0 && errors == 0 && len <= BUF && len <= out.len();
        if ok {
            out[..len].copy_from_slice(&self.rx_bufs.slice()[i * BUF..i * BUF + len]);
        }
        self.rx_ring.write::<u8>(d + 12, 0);
        self.regs.w32(RDT, i as u32);
        self.rx_cur = (i + 1) % N_RX;
        if ok { Some(len) } else { Some(0) }
    }
}

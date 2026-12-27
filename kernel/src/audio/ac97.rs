//! AC'97 (Intel ICH e compatíveis; QEMU `-device AC97`). Usa portas de I/O:
//! BAR0 = mixer (NAM), BAR1 = bus master (NABM). Saída PCM a 48 kHz, 16 bits, estéreo.

use super::AudioDriver;
use crate::mem::{self, Dma};
use crate::pci::Device;
use alloc::boxed::Box;
use alloc::string::String;
use x86_64::instructions::port::Port;

/// Só controladores com o conjunto de registradores da Intel ICH (outros, como VIA, são diferentes).
const IDS: &[(u16, u16)] = &[
    (0x8086, 0x2415),
    (0x8086, 0x2425),
    (0x8086, 0x2445),
    (0x8086, 0x2485),
    (0x8086, 0x24C5),
    (0x8086, 0x24D5),
    (0x8086, 0x25A6),
    (0x8086, 0x266E),
    (0x8086, 0x27DE),
    (0x8086, 0x7195),
    (0x1022, 0x7445),
    (0x1022, 0x746D),
    (0x10DE, 0x01B1),
    (0x10DE, 0x006A),
    (0x10DE, 0x00DA),
    (0x10DE, 0x00EA),
    (0x10DE, 0x008A),
    (0x10DE, 0x0059),
    (0x1039, 0x7012),
];

const BUF_SIZE: usize = 1024 * 1024;
const ENTRY_SAMPLES: usize = 0x8000; // amostras de 16 bits por entrada da BDL
const PO: u16 = 0x10; // caixa "PCM out" no NABM

pub struct Ac97 {
    nam: u16,
    nabm: u16,
    bdl: Dma,
    buf: Dma,
    playing: bool,
}

fn inw(p: u16) -> u16 {
    unsafe { Port::<u16>::new(p).read() }
}
fn outw(p: u16, v: u16) {
    unsafe { Port::<u16>::new(p).write(v) }
}
fn inb(p: u16) -> u8 {
    unsafe { Port::<u8>::new(p).read() }
}
fn outb(p: u16, v: u8) {
    unsafe { Port::<u8>::new(p).write(v) }
}
fn inl(p: u16) -> u32 {
    unsafe { Port::<u32>::new(p).read() }
}
fn outl(p: u16, v: u32) {
    unsafe { Port::<u32>::new(p).write(v) }
}

pub fn probe(dev: &Device) -> Result<Option<Box<dyn AudioDriver>>, &'static str> {
    if !IDS.iter().any(|&(v, d)| v == dev.vendor && d == dev.device) {
        return Ok(None);
    }
    let nam = dev.bar_io(0).ok_or("BAR0 (mixer) ausente")?;
    let nabm = dev.bar_io(1).ok_or("BAR1 (bus master) ausente")?;
    dev.enable(true, false, true);

    // tira o codec do reset "frio" e espera ficar pronto
    outl(nabm + 0x2C, 0x0000_0002);
    mem::sleep_ms(20);
    if !mem::wait_until(500, || inl(nabm + 0x30) & (1 << 8) != 0) {
        return Err("codec não ficou pronto");
    }
    outw(nam + 0x00, 0); // reset do mixer
    mem::sleep_ms(5);
    outw(nam + 0x02, 0x0000); // volume master: máximo, sem mudo
    outw(nam + 0x04, 0x0000); // fone
    outw(nam + 0x18, 0x0808); // PCM out: 0 dB
    // taxa variável, se houver; senão o codec já trabalha a 48 kHz
    if inw(nam + 0x28) & 1 != 0 {
        outw(nam + 0x2A, inw(nam + 0x2A) | 1);
        outw(nam + 0x2C, 48000);
    }

    let bdl = mem::dma_alloc(32 * 8, 4096).ok_or("sem memória para DMA")?;
    let buf = mem::dma_alloc(BUF_SIZE, 4096).ok_or("sem memória para DMA")?;
    if buf.phys + BUF_SIZE as u64 > 0xFFFF_FFFF {
        return Err("memória de DMA acima de 4 GiB");
    }
    Ok(Some(Box::new(Ac97 { nam, nabm, bdl, buf, playing: false })))
}

impl Ac97 {
    fn reset_box(&self) {
        outb(self.nabm + PO + 0x0B, 0x00);
        outb(self.nabm + PO + 0x0B, 0x02);
        mem::wait_until(20, || inb(self.nabm + PO + 0x0B) & 0x02 == 0);
        outw(self.nabm + PO + 0x06, 0x1C); // limpa status
    }
}

impl AudioDriver for Ac97 {
    fn name(&self) -> &'static str {
        "AC'97"
    }
    fn outputs(&self) -> String {
        String::from("saída de linha")
    }
    fn play(&mut self, pcm: &[i16]) -> Result<u64, &'static str> {
        self.reset_box();
        let samples = pcm.len().min(BUF_SIZE / 2) & !1;
        if samples == 0 {
            return Ok(0);
        }
        let dst = self.buf.slice();
        for (i, s) in pcm.iter().take(samples).enumerate() {
            dst[i * 2..i * 2 + 2].copy_from_slice(&s.to_le_bytes());
        }
        let entries = samples.div_ceil(ENTRY_SAMPLES).min(32);
        for e in 0..entries {
            let start = e * ENTRY_SAMPLES;
            let n = (samples - start).min(ENTRY_SAMPLES);
            let off = e * 8;
            self.bdl.write::<u32>(off, (self.buf.phys + (start * 2) as u64) as u32);
            self.bdl.write::<u16>(off + 4, n as u16);
            // BUP no último: depois do fim toca silêncio em vez de repetir
            self.bdl.write::<u16>(off + 6, if e == entries - 1 { 0x4000 } else { 0 });
        }
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        outl(self.nabm + PO, self.bdl.phys as u32);
        outb(self.nabm + PO + 0x05, (entries - 1) as u8); // LVI
        outb(self.nabm + PO + 0x0B, 0x01); // RUN
        self.playing = true;
        let _ = self.nam;
        Ok((samples as u64) * 1000 / (48000 * 2))
    }
    fn stop(&mut self) {
        outb(self.nabm + PO + 0x0B, 0x00);
        self.playing = false;
    }
    fn poll(&mut self) {
        // DCH (DMA parado) depois da última entrada
        if self.playing && inw(self.nabm + PO + 0x06) & 0x01 != 0 {
            self.stop();
        }
    }
    fn playing(&self) -> bool {
        self.playing
    }
    fn position(&self) -> Option<u32> {
        Some(inb(self.nabm + PO + 0x04) as u32)
    }
}

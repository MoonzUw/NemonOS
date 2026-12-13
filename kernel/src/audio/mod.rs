//! Som: drivers modulares (Intel HDA e AC'97) + gerador de tons.
//!
//! Cada driver implementa `AudioDriver`; para adicionar outro, crie o módulo e ponha o
//! `probe` em `PROBES`. O formato é sempre PCM 48 kHz, 16 bits, estéreo intercalado.

mod ac97;
mod hda;

use crate::pci::Device;
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use spin::Mutex;

pub trait AudioDriver: Send {
    fn name(&self) -> &'static str;
    /// Saídas ligadas (ex.: "alto-falante + fone").
    fn outputs(&self) -> String;
    /// Começa a tocar e devolve a duração em ms. Não bloqueia.
    fn play(&mut self, pcm: &[i16]) -> Result<u64, &'static str>;
    fn stop(&mut self);
    /// Chamado pelo laço principal (para parar no fim, por exemplo).
    fn poll(&mut self);
    fn playing(&self) -> bool;
    #[allow(dead_code)]
    fn position(&self) -> Option<u32>;
}

type Probe = fn(&Device) -> Result<Option<Box<dyn AudioDriver>>, &'static str>;
const PROBES: &[Probe] = &[hda::probe, ac97::probe];

pub const RATE: u32 = 48000;

static DRIVER: Mutex<Option<(Box<dyn AudioDriver>, String)>> = Mutex::new(None);
static OTHERS: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub fn init(devices: &[Device]) {
    let mut chosen = None;
    let mut others = Vec::new();
    for dev in devices.iter().filter(|d| d.class == 0x04) {
        if chosen.is_some() {
            others.push(format!("{:04x}:{:04x} ({}): não usado (já há uma placa ativa)", dev.vendor, dev.device, dev.location()));
            continue;
        }
        let mut handled = false;
        for probe in PROBES {
            match probe(dev) {
                Ok(Some(drv)) => {
                    crate::serial_println!("[audio] {} em {}: {}", drv.name(), dev.location(), drv.outputs());
                    chosen = Some((drv, dev.location()));
                    handled = true;
                    break;
                }
                Ok(None) => {}
                Err(e) => {
                    crate::serial_println!("[audio] {:04x}:{:04x} em {}: {}", dev.vendor, dev.device, dev.location(), e);
                    others.push(format!("{:04x}:{:04x} ({}): {}", dev.vendor, dev.device, dev.location(), e));
                    handled = true;
                    break;
                }
            }
        }
        if !handled {
            others.push(format!("{:04x}:{:04x} {} ({}): sem driver", dev.vendor, dev.device, crate::pci::vendor_name(dev.vendor), dev.location()));
        }
    }
    *DRIVER.lock() = chosen;
    *OTHERS.lock() = others;
}

pub fn has_device() -> bool {
    DRIVER.lock().is_some()
}

pub fn summary() -> String {
    match DRIVER.lock().as_ref() {
        Some((d, _)) => format!("{} ({})", d.name(), d.outputs()),
        None => String::from("nenhuma placa compatível"),
    }
}

pub fn status() -> Vec<String> {
    let mut out = Vec::new();
    match DRIVER.lock().as_ref() {
        Some((d, loc)) => {
            out.push(format!("{} (PCI {})", d.name(), loc));
            out.push(format!("  saídas: {}", d.outputs()));
            out.push(format!("  formato: {} Hz, 16 bits, estéreo{}", RATE, if d.playing() { " - tocando" } else { "" }));
        }
        None => out.push(String::from("Nenhuma placa de som com driver.")),
    }
    for o in OTHERS.lock().iter() {
        out.push(format!("  outra: {}", o));
    }
    out
}

pub fn poll() {
    if let Some(mut g) = DRIVER.try_lock() {
        if let Some((d, _)) = g.as_mut() {
            d.poll();
        }
    }
}

pub fn play(pcm: &[i16]) -> Result<u64, &'static str> {
    match DRIVER.lock().as_mut() {
        Some((d, _)) => d.play(pcm),
        None => Err("nenhuma placa de som"),
    }
}

pub fn stop() {
    if let Some((d, _)) = DRIVER.lock().as_mut() {
        d.stop();
    }
}

// ---- Gerador de sons (sem ponto flutuante) -------------------------------------------------

/// Seno aproximado (Bhaskara I). `phase` em 0..65536 = uma volta. Saída em -32767..32767.
fn sine(phase: u32) -> i32 {
    let p = (phase & 0xFFFF) as i64;
    let half = p & 0x7FFF; // 0..32768 = 0..pi
    let x = half; // escala: pi = 32768
    let pi = 32768i64;
    let num = 16 * x * (pi - x);
    let den = 5 * pi * pi - 4 * x * (pi - x);
    let v = (num * 32767 / den.max(1)) as i32;
    if p & 0x8000 != 0 { -v } else { v }
}

/// Acrescenta uma nota (Hz, ms, volume 0..100) com ataque e decaimento suaves.
fn note(out: &mut Vec<i16>, hz: u32, ms: u32, vol: i32) {
    let n = (RATE * ms / 1000) as usize;
    let step = ((hz as u64) << 16) / RATE as u64;
    let attack = (RATE / 200) as usize; // 5 ms
    let mut phase: u64 = 0;
    for i in 0..n {
        let env = if i < attack { (i * 1000 / attack) as i32 } else { ((n - i) * 1000 / (n - attack).max(1)) as i32 };
        let s = if hz == 0 { 0 } else { sine(phase as u32) * vol / 100 * env / 1000 / 3 };
        let s = s.clamp(-32767, 32767) as i16;
        out.push(s);
        out.push(s);
        phase += step;
    }
}

/// Som de teste / "boas-vindas": arpejo dó-mi-sol-dó.
pub fn chime() -> Vec<i16> {
    let mut v = Vec::new();
    for &(hz, ms) in &[(523, 140), (659, 140), (784, 140), (1047, 420)] {
        note(&mut v, hz, ms, 80);
    }
    v
}

pub fn tone(hz: u32, ms: u32) -> Vec<i16> {
    let mut v = Vec::new();
    note(&mut v, hz.clamp(20, 20000), ms.clamp(10, 5000), 80);
    v
}

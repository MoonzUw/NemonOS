//! Intel High Definition Audio (HDA): controladores de qualquer fabricante seguem o mesmo
//! padrão (Intel, AMD, NVIDIA...). O codec é descoberto na hora: o driver percorre o grafo
//! de widgets procurando caminhos pino de saída -> DAC (alto-falante, fone, line-out) e liga
//! todos. Comandos ao codec via CORB/RIRB; se isso falhar, usa a interface imediata.

use super::AudioDriver;
use crate::interrupts;
use crate::mem::{self, Dma, Mmio};
use crate::pci::Device;
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const GCAP: u32 = 0x00;
const GCTL: u32 = 0x08;
const STATESTS: u32 = 0x0E;
const CORBLBASE: u32 = 0x40;
const CORBUBASE: u32 = 0x44;
const CORBWP: u32 = 0x48;
const CORBRP: u32 = 0x4A;
const CORBCTL: u32 = 0x4C;
const CORBSIZE: u32 = 0x4E;
const RIRBLBASE: u32 = 0x50;
const RIRBUBASE: u32 = 0x54;
const RIRBWP: u32 = 0x58;
const RINTCNT: u32 = 0x5A;
const RIRBCTL: u32 = 0x5C;
const RIRBSTS: u32 = 0x5D;
const RIRBSIZE: u32 = 0x5E;
const ICOI: u32 = 0x60;
const ICII: u32 = 0x64;
const ICIS: u32 = 0x68;

/// 48 kHz, 16 bits, 2 canais.
const FORMAT: u16 = 0x0011;
const STREAM_TAG: u32 = 1;
const BUF_SIZE: usize = 1024 * 1024;

pub struct Hda {
    regs: Mmio,
    corb: Dma,
    rirb: Dma,
    corb_n: u16,
    rirb_n: u16,
    rirb_rp: u16,
    immediate: bool,
    sd: u32,
    bdl: Dma,
    buf: Dma,
    outputs: String,
    until: u64,
}

pub fn probe(dev: &Device) -> Result<Option<Box<dyn AudioDriver>>, &'static str> {
    if dev.class != 0x04 || dev.subclass != 0x03 {
        return Ok(None);
    }
    let (bar, size) = dev.bar_mem(0).ok_or("BAR0 de memória ausente")?;
    dev.enable(false, true, true);
    let regs = Mmio(mem::map_mmio(bar, size.clamp(0x4000, 0x10000)).ok_or("não foi possível mapear os registradores")?);
    if regs.r32(GCAP) == 0xFFFF_FFFF {
        return Err("controlador não responde");
    }

    // reset do controlador
    regs.w32(GCTL, regs.r32(GCTL) & !1);
    if !mem::wait_until(100, || regs.r32(GCTL) & 1 == 0) {
        return Err("reset (entrada) não terminou");
    }
    mem::sleep_ms(1);
    regs.w32(GCTL, regs.r32(GCTL) | 1);
    if !mem::wait_until(100, || regs.r32(GCTL) & 1 == 1) {
        return Err("reset (saída) não terminou");
    }
    mem::sleep_ms(2); // codecs se apresentam em até 521 us
    let codecs = regs.r16(STATESTS) & 0x7FFF;
    if codecs == 0 {
        return Err("nenhum codec encontrado");
    }

    let gcap = regs.r16(GCAP);
    let iss = ((gcap >> 8) & 0xF) as u32;
    let oss = ((gcap >> 12) & 0xF) as u32;
    if oss == 0 {
        return Err("controlador sem streams de saída");
    }

    let corb = mem::dma_alloc(4096, 4096).ok_or("sem memória para DMA")?;
    let rirb = mem::dma_alloc(4096, 4096).ok_or("sem memória para DMA")?;
    let bdl = mem::dma_alloc(4096, 4096).ok_or("sem memória para DMA")?;
    let buf = mem::dma_alloc(BUF_SIZE, 4096).ok_or("sem memória para DMA")?;

    let mut hda = Hda {
        regs,
        corb,
        rirb,
        corb_n: 0,
        rirb_n: 0,
        rirb_rp: 0,
        immediate: false,
        sd: 0x80 + iss * 0x20,
        bdl,
        buf,
        outputs: String::new(),
        until: 0,
    };
    if !hda.setup_corb() {
        crate::serial_println!("[hda] CORB/RIRB não funcionou, usando comandos imediatos");
        hda.immediate = true;
    }

    // procura, em cada codec, um caminho de saída
    crate::serial_println!("[hda] codecs={:#x} iss={} oss={} imediato={}", codecs, iss, oss, hda.immediate);
    let mut found = Vec::new();
    for codec in 0..15u8 {
        if codecs & (1 << codec) == 0 {
            continue;
        }
        let Some(vendor) = hda.param(codec, 0, 0x00) else {
            crate::serial_println!("[hda] codec {} não respondeu", codec);
            continue;
        };
        crate::serial_println!("[hda] codec {} = {:04x}:{:04x}", codec, vendor >> 16, vendor & 0xFFFF);
        found.extend(hda.setup_codec(codec));
    }
    if found.is_empty() {
        return Err("nenhuma saída analógica (só HDMI?)");
    }
    hda.outputs = found.join(" + ");
    Ok(Some(Box::new(hda)))
}

impl Hda {
    fn setup_corb(&mut self) -> bool {
        let r = self.regs;
        r.w8(CORBCTL, 0);
        r.w8(RIRBCTL, 0);
        if !mem::wait_until(50, || r.r8(CORBCTL) & 2 == 0 && r.r8(RIRBCTL) & 2 == 0) {
            return false;
        }
        let pick = |cap: u8| -> (u8, u16) {
            if cap & 0x40 != 0 {
                (2, 256)
            } else if cap & 0x20 != 0 {
                (1, 16)
            } else {
                (0, 2)
            }
        };
        let (csel, cn) = pick(r.r8(CORBSIZE));
        let (rsel, rn) = pick(r.r8(RIRBSIZE));
        self.corb_n = cn;
        self.rirb_n = rn;
        r.w32(CORBLBASE, self.corb.phys as u32);
        r.w32(CORBUBASE, (self.corb.phys >> 32) as u32);
        r.w32(RIRBLBASE, self.rirb.phys as u32);
        r.w32(RIRBUBASE, (self.rirb.phys >> 32) as u32);
        r.w8(CORBSIZE, (r.r8(CORBSIZE) & !3) | csel);
        r.w8(RIRBSIZE, (r.r8(RIRBSIZE) & !3) | rsel);
        // reset do ponteiro de leitura do CORB (alguns controladores não mostram o bit)
        r.w16(CORBRP, 0x8000);
        mem::wait_until(10, || r.r16(CORBRP) & 0x8000 != 0);
        r.w16(CORBRP, 0);
        mem::wait_until(10, || r.r16(CORBRP) & 0x8000 == 0);
        r.w16(CORBWP, 0);
        r.w16(RIRBWP, 0x8000);
        r.w16(RINTCNT, 0xFF);
        r.w8(RIRBSTS, 0x05);
        self.rirb_rp = 0;
        r.w8(CORBCTL, 2);
        r.w8(RIRBCTL, 2);
        mem::sleep_ms(1);
        // teste: lê o ID do codec 0..14 até um responder
        let codecs = r.r16(STATESTS) & 0x7FFF;
        let first = (0..15u8).find(|c| codecs & (1 << c) != 0).unwrap_or(0);
        self.corb_cmd(((first as u32) << 28) | 0xF0000).is_some()
    }

    fn corb_cmd(&mut self, verb: u32) -> Option<u32> {
        let r = self.regs;
        let wp = ((r.r16(CORBWP) & 0xFF) + 1) % self.corb_n;
        self.corb.write::<u32>(wp as usize * 4, verb);
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        r.w16(CORBWP, wp);
        let next = (self.rirb_rp + 1) % self.rirb_n;
        let rp = self.rirb_rp;
        if !mem::wait_until(20, || (r.r16(RIRBWP) & 0xFF) != rp) {
            return None;
        }
        self.rirb_rp = next;
        // limpa o status: alguns controladores (e o QEMU) param após RINTCNT respostas
        r.w8(RIRBSTS, 0x05);
        Some(self.rirb.read::<u32>(next as usize * 8))
    }

    fn imm_cmd(&mut self, verb: u32) -> Option<u32> {
        let r = self.regs;
        if !mem::wait_until(20, || r.r16(ICIS) & 1 == 0) {
            return None;
        }
        r.w16(ICIS, 2); // limpa "resposta válida"
        r.w32(ICOI, verb);
        r.w16(ICIS, 1);
        if !mem::wait_until(20, || r.r16(ICIS) & 3 == 2) {
            return None;
        }
        Some(r.r32(ICII))
    }

    fn cmd(&mut self, codec: u8, nid: u8, verb: u32) -> Option<u32> {
        let v = ((codec as u32) << 28) | ((nid as u32) << 20) | (verb & 0xF_FFFF);
        if self.immediate { self.imm_cmd(v) } else { self.corb_cmd(v) }
    }

    fn param(&mut self, codec: u8, nid: u8, p: u8) -> Option<u32> {
        self.cmd(codec, nid, 0xF0000 | p as u32)
    }

    fn connections(&mut self, codec: u8, nid: u8) -> Vec<u8> {
        let mut out = Vec::new();
        let Some(len) = self.param(codec, nid, 0x0E) else { return out };
        let long = len & 0x80 != 0;
        let n = (len & 0x7F) as usize;
        let per = if long { 2 } else { 4 };
        let mut prev = 0u8;
        let mut i = 0;
        while i < n.min(32) {
            let Some(v) = self.cmd(codec, nid, 0xF0200 | i as u32) else { break };
            for k in 0..per {
                if i + k >= n {
                    break;
                }
                let (entry, range) = if long {
                    let e = (v >> (16 * k)) & 0xFFFF;
                    ((e & 0x7FFF) as u8, e & 0x8000 != 0)
                } else {
                    let e = (v >> (8 * k)) & 0xFF;
                    ((e & 0x7F) as u8, e & 0x80 != 0)
                };
                if range && prev != 0 && entry > prev {
                    for x in prev + 1..=entry {
                        out.push(x);
                    }
                } else {
                    out.push(entry);
                }
                prev = entry;
            }
            i += per;
        }
        out
    }

    fn widget_type(&mut self, codec: u8, nid: u8) -> u32 {
        self.param(codec, nid, 0x09).map(|c| (c >> 20) & 0xF).unwrap_or(0xF)
    }

    /// Procura um DAC a partir de `nid`. Devolve o caminho [(nó, índice da conexão escolhida)].
    fn find_dac(&mut self, codec: u8, nid: u8, depth: u32, path: &mut Vec<(u8, usize)>) -> bool {
        if depth > 6 {
            return false;
        }
        let conns = self.connections(codec, nid);
        for (idx, &c) in conns.iter().enumerate() {
            if path.iter().any(|&(n, _)| n == c) {
                continue;
            }
            let t = self.widget_type(codec, c);
            path.push((nid, idx));
            if t == 0 {
                path.push((c, 0));
                return true;
            }
            if (t == 2 || t == 3) && self.find_dac(codec, c, depth + 1, path) {
                return true;
            }
            path.pop();
        }
        false
    }

    fn unmute(&mut self, codec: u8, nid: u8, afg_amp: u32, input_idx: Option<usize>) {
        let caps = self.param(codec, nid, 0x09).unwrap_or(0);
        // amplificador de saída
        if caps & (1 << 2) != 0 {
            let amp = if caps & (1 << 3) != 0 { self.param(codec, nid, 0x12).unwrap_or(0) } else { afg_amp };
            let steps = (amp >> 8) & 0x7F;
            let offset = amp & 0x7F;
            let gain = (offset + (steps.saturating_sub(offset)) / 2).min(steps.max(offset));
            self.cmd(codec, nid, 0x3B000 | gain);
        }
        // amplificador de entrada (mixers)
        if caps & (1 << 1) != 0 {
            if let Some(i) = input_idx {
                let amp = if caps & (1 << 3) != 0 { self.param(codec, nid, 0x0D).unwrap_or(0) } else { afg_amp };
                let gain = amp & 0x7F;
                self.cmd(codec, nid, 0x37000 | ((i as u32 & 0xF) << 8) | gain);
            }
        }
    }

    /// Configura todas as saídas analógicas do codec. Devolve os nomes das saídas ligadas.
    fn setup_codec(&mut self, codec: u8) -> Vec<String> {
        let mut names = Vec::new();
        let Some(sub) = self.param(codec, 0, 0x04) else { return names };
        let (start, count) = (((sub >> 16) & 0xFF) as u8, (sub & 0xFF) as u8);
        crate::serial_println!("[hda] codec {}: grupos {}..+{}", codec, start, count);
        for fg in start..start.saturating_add(count) {
            let Some(t) = self.param(codec, fg, 0x05) else { continue };
            if t & 0xFF != 1 {
                continue; // só o grupo de função de áudio (AFG)
            }
            self.cmd(codec, fg, 0x70500); // D0
            mem::sleep_ms(1);
            let afg_amp = self.param(codec, fg, 0x12).unwrap_or(0);
            let Some(ws) = self.param(codec, fg, 0x04) else { continue };
            let (wstart, wcount) = (((ws >> 16) & 0xFF) as u8, (ws & 0xFF) as u8);
            crate::serial_println!("[hda] AFG {}: widgets {}..+{}", fg, wstart, wcount);
            for nid in wstart..wstart.saturating_add(wcount) {
                let caps = self.param(codec, nid, 0x09).unwrap_or(0);
                let cfg = self.cmd(codec, nid, 0xF1C00).unwrap_or(0);
                let pc = self.param(codec, nid, 0x0C).unwrap_or(0);
                let conns = self.connections(codec, nid);
                crate::serial_println!("[hda]   nid {} tipo {} caps {:#x} pincap {:#x} cfg {:#x} conns {:?}", nid, (caps >> 20) & 0xF, caps, pc, cfg, conns);
            }

            // pinos de saída candidatos: (prioridade, nid, tipo)
            let mut pins: Vec<(u8, u8, u32)> = Vec::new();
            let mut fallback: Vec<(u8, u8, u32)> = Vec::new();
            for nid in wstart..wstart.saturating_add(wcount) {
                if self.widget_type(codec, nid) != 4 {
                    continue;
                }
                let pincap = self.param(codec, nid, 0x0C).unwrap_or(0);
                if pincap & (1 << 4) == 0 {
                    continue; // não sabe sair som
                }
                let cfg = self.cmd(codec, nid, 0xF1C00).unwrap_or(0);
                let conn = cfg >> 30;
                let devtype = (cfg >> 20) & 0xF;
                let prio = match devtype {
                    1 => 0, // alto-falante
                    2 => 1, // fone
                    0 => 2, // line out
                    _ => 9,
                };
                if conn == 1 || prio == 9 {
                    fallback.push((9, nid, devtype));
                } else {
                    pins.push((prio, nid, devtype));
                }
            }
            if pins.is_empty() {
                // codec sem configuração padrão (comum em emuladores): tenta qualquer pino
                pins = fallback.into_iter().filter(|p| p.2 != 5 && p.2 != 6).collect();
            }
            pins.sort();
            for (_, pin, devtype) in pins {
                let mut path = Vec::new();
                if !self.find_dac(codec, pin, 0, &mut path) {
                    continue;
                }
                for &(n, idx) in &path {
                    self.cmd(codec, n, 0x70500); // D0
                    let t = self.widget_type(codec, n);
                    if t == 4 || t == 3 {
                        self.cmd(codec, n, 0x70100 | idx as u32); // seleciona a conexão
                    }
                    self.unmute(codec, n, afg_amp, if t == 2 { Some(idx) } else { None });
                }
                let pincap = self.param(codec, pin, 0x0C).unwrap_or(0);
                let mut ctl = 0x40; // saída ligada
                if devtype == 2 && pincap & (1 << 3) != 0 {
                    ctl |= 0x80; // amplificador de fone
                }
                self.cmd(codec, pin, 0x70700 | ctl);
                if pincap & (1 << 16) != 0 {
                    self.cmd(codec, pin, 0x70C02); // EAPD (liga o amplificador externo)
                }
                if let Some(&(dac, _)) = path.last() {
                    self.cmd(codec, dac, 0x70600 | (STREAM_TAG << 4));
                    self.cmd(codec, dac, 0x20000 | FORMAT as u32);
                }
                let name = match devtype {
                    1 => "alto-falante",
                    2 => "fone",
                    0 => "saída de linha",
                    _ => "saída",
                };
                crate::serial_println!("[hda] codec {}: {} (pino {}) -> DAC {}", codec, name, pin, path.last().map(|p| p.0).unwrap_or(0));
                if !names.iter().any(|n: &String| n == name) {
                    names.push(String::from(name));
                }
            }
        }
        names
    }

    fn sd_ctl(&self) -> u32 {
        self.regs.r32(self.sd) & 0x00FF_FFFF
    }

    fn set_sd_ctl(&self, v: u32) {
        self.regs.w32(self.sd, v & 0x00FF_FFFF);
    }

    fn stream_reset(&self) -> bool {
        self.set_sd_ctl(self.sd_ctl() & !0x2);
        mem::wait_until(20, || self.sd_ctl() & 0x2 == 0);
        self.set_sd_ctl(self.sd_ctl() | 1);
        if !mem::wait_until(50, || self.sd_ctl() & 1 == 1) {
            return false;
        }
        self.set_sd_ctl(self.sd_ctl() & !1);
        mem::wait_until(50, || self.sd_ctl() & 1 == 0)
    }
}

impl AudioDriver for Hda {
    fn name(&self) -> &'static str {
        "Intel HD Audio"
    }
    fn outputs(&self) -> String {
        self.outputs.clone()
    }
    fn play(&mut self, pcm: &[i16]) -> Result<u64, &'static str> {
        self.stop();
        if !self.stream_reset() {
            return Err("reset do stream falhou");
        }
        let bytes = (pcm.len() * 2).min(BUF_SIZE - 48000);
        // + 100 ms de silêncio no fim: o stream é circular e é parado pelo tempo
        let total = ((bytes + 48000 * 4 / 10 + 255) & !255).min(BUF_SIZE);
        let dst = self.buf.slice();
        for (i, s) in pcm.iter().take(bytes / 2).enumerate() {
            dst[i * 2..i * 2 + 2].copy_from_slice(&s.to_le_bytes());
        }
        dst[bytes..total].fill(0);
        let half = (total / 2) as u64;
        for k in 0..2u64 {
            let off = (k * 16) as usize;
            self.bdl.write::<u64>(off, self.buf.phys + k * half);
            self.bdl.write::<u32>(off + 8, half as u32);
            self.bdl.write::<u32>(off + 12, 0);
        }
        let r = self.regs;
        self.set_sd_ctl((self.sd_ctl() & !(0xF << 20)) | (STREAM_TAG << 20));
        r.w32(self.sd + 0x08, total as u32); // CBL
        r.w16(self.sd + 0x0C, 1); // LVI: 2 entradas
        r.w16(self.sd + 0x12, FORMAT);
        r.w32(self.sd + 0x18, self.bdl.phys as u32);
        r.w32(self.sd + 0x1C, (self.bdl.phys >> 32) as u32);
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        self.set_sd_ctl(self.sd_ctl() | 0x2); // RUN
        let ms = (bytes as u64) * 1000 / (48000 * 4);
        self.until = interrupts::ticks() + (ms + 30) * interrupts::TICK_HZ / 1000;
        Ok(ms)
    }
    fn stop(&mut self) {
        self.set_sd_ctl(self.sd_ctl() & !0x2);
        self.until = 0;
    }
    fn poll(&mut self) {
        if self.until != 0 && interrupts::ticks() >= self.until {
            self.stop();
        }
    }
    fn playing(&self) -> bool {
        self.until != 0
    }
    fn position(&self) -> Option<u32> {
        Some(self.regs.r32(self.sd + 0x04))
    }
}

#[allow(dead_code)]
fn describe(dev: &Device) -> String {
    format!("{:04x}:{:04x}", dev.vendor, dev.device)
}

//! Barramento PCI: varredura dinâmica de todos os barramentos/dispositivos/funções pelo
//! mecanismo de configuração #1 (portas 0xCF8/0xCFC), que existe em QEMU e em PCs reais.
//!
//! Nada é fixo: o kernel descobre o que há na máquina a cada boot e cada driver escolhe
//! os dispositivos que sabe usar. Dispositivo desconhecido só aparece no `lspci`.

use alloc::string::String;
use alloc::vec::Vec;
use alloc::format;
use spin::Mutex;
use x86_64::instructions::port::Port;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bar {
    None,
    Io { port: u16, size: u32 },
    Mem { addr: u64, size: u64, prefetch: bool },
}

#[derive(Clone, Copy, Debug)]
#[allow(dead_code)]
pub struct Device {
    pub bus: u8,
    pub dev: u8,
    pub func: u8,
    pub vendor: u16,
    pub device: u16,
    pub class: u8,
    pub subclass: u8,
    pub prog_if: u8,
    pub revision: u8,
    pub irq_line: u8,
    pub bars: [Bar; 6],
}

static DEVICES: Mutex<Vec<Device>> = Mutex::new(Vec::new());

fn addr(bus: u8, dev: u8, func: u8, off: u8) -> u32 {
    0x8000_0000 | (bus as u32) << 16 | (dev as u32) << 11 | (func as u32) << 8 | (off as u32 & 0xFC)
}

pub fn read32(bus: u8, dev: u8, func: u8, off: u8) -> u32 {
    x86_64::instructions::interrupts::without_interrupts(|| unsafe {
        Port::<u32>::new(0xCF8).write(addr(bus, dev, func, off));
        Port::<u32>::new(0xCFC).read()
    })
}

pub fn write32(bus: u8, dev: u8, func: u8, off: u8, v: u32) {
    x86_64::instructions::interrupts::without_interrupts(|| unsafe {
        Port::<u32>::new(0xCF8).write(addr(bus, dev, func, off));
        Port::<u32>::new(0xCFC).write(v);
    })
}

#[allow(dead_code)]
pub fn read16(bus: u8, dev: u8, func: u8, off: u8) -> u16 {
    (read32(bus, dev, func, off) >> ((off as u32 & 2) * 8)) as u16
}

impl Device {
    pub fn read32(&self, off: u8) -> u32 {
        read32(self.bus, self.dev, self.func, off)
    }
    pub fn write32(&self, off: u8, v: u32) {
        write32(self.bus, self.dev, self.func, off, v)
    }

    /// Liga decodificação de I/O e/ou memória e o "bus master" (necessário para DMA).
    pub fn enable(&self, io: bool, mem: bool, bus_master: bool) {
        let mut cmd = self.read32(0x04) & 0xFFFF;
        if io {
            cmd |= 1;
        }
        if mem {
            cmd |= 2;
        }
        if bus_master {
            cmd |= 4;
        }
        // usamos "polling": desliga as interrupções INTx da placa (bit 10)
        cmd |= 1 << 10;
        // os bits altos (status) são "escreva 1 para limpar": escreve só o comando
        self.write32(0x04, cmd);
    }

    pub fn bar_mem(&self, i: usize) -> Option<(u64, u64)> {
        match self.bars.get(i)? {
            Bar::Mem { addr, size, .. } if *addr != 0 => Some((*addr, *size)),
            _ => None,
        }
    }

    pub fn bar_io(&self, i: usize) -> Option<u16> {
        match self.bars.get(i)? {
            Bar::Io { port, .. } if *port != 0 => Some(*port),
            _ => None,
        }
    }

    pub fn location(&self) -> String {
        format!("{:02x}:{:02x}.{}", self.bus, self.dev, self.func)
    }
}

/// Lê os 6 BARs medindo o tamanho de cada um (escreve 1s e lê de volta).
fn read_bars(bus: u8, dev: u8, func: u8) -> [Bar; 6] {
    let mut bars = [Bar::None; 6];
    let cmd = read32(bus, dev, func, 0x04);
    // desliga a decodificação durante a medição (em hardware real evita conflitos)
    write32(bus, dev, func, 0x04, cmd & !0x3 & 0xFFFF);
    let mut i = 0;
    while i < 6 {
        let off = 0x10 + (i as u8) * 4;
        let orig = read32(bus, dev, func, off);
        write32(bus, dev, func, off, 0xFFFF_FFFF);
        let probe = read32(bus, dev, func, off);
        write32(bus, dev, func, off, orig);
        if orig & 1 == 1 {
            let mask = probe & !0x3;
            let size = (!mask).wrapping_add(1) & 0xFFFF;
            if mask != 0 && orig & !0x3 != 0 {
                bars[i] = Bar::Io { port: (orig & 0xFFFC) as u16, size };
            }
            i += 1;
        } else {
            let kind = (orig >> 1) & 0x3;
            let prefetch = orig & 0x8 != 0;
            if kind == 0x2 && i < 5 {
                // BAR de 64 bits: usa este e o próximo
                let off_hi = off + 4;
                let orig_hi = read32(bus, dev, func, off_hi);
                write32(bus, dev, func, off_hi, 0xFFFF_FFFF);
                let probe_hi = read32(bus, dev, func, off_hi);
                write32(bus, dev, func, off_hi, orig_hi);
                let addr = ((orig_hi as u64) << 32) | (orig & !0xF) as u64;
                let mask = ((probe_hi as u64) << 32) | (probe & !0xF) as u64;
                let size = (!mask).wrapping_add(1);
                if mask != 0 && addr != 0 {
                    bars[i] = Bar::Mem { addr, size, prefetch };
                }
                i += 2;
            } else {
                let addr = (orig & !0xF) as u64;
                let mask = probe & !0xF;
                let size = (!mask).wrapping_add(1) as u64;
                if mask != 0 && addr != 0 {
                    bars[i] = Bar::Mem { addr, size, prefetch };
                }
                i += 1;
            }
        }
    }
    write32(bus, dev, func, 0x04, cmd & 0xFFFF);
    bars
}

fn probe(bus: u8, dev: u8, func: u8) -> Option<Device> {
    let id = read32(bus, dev, func, 0x00);
    let vendor = id as u16;
    if vendor == 0xFFFF || vendor == 0x0000 {
        return None;
    }
    let class = read32(bus, dev, func, 0x08);
    let header = (read32(bus, dev, func, 0x0C) >> 16) as u8 & 0x7F;
    let bars = if header == 0 { read_bars(bus, dev, func) } else { [Bar::None; 6] };
    Some(Device {
        bus,
        dev,
        func,
        vendor,
        device: (id >> 16) as u16,
        class: (class >> 24) as u8,
        subclass: (class >> 16) as u8,
        prog_if: (class >> 8) as u8,
        revision: class as u8,
        irq_line: read32(bus, dev, func, 0x3C) as u8,
        bars,
    })
}

/// Varre tudo e guarda a lista. Pode ser chamada de novo (por exemplo pelo `lspci -r`).
pub fn scan() -> usize {
    let mut found = Vec::new();
    for bus in 0..=255u8 {
        for dev in 0..32u8 {
            if read32(bus, dev, 0, 0) as u16 == 0xFFFF {
                continue;
            }
            let multi = (read32(bus, dev, 0, 0x0C) >> 16) & 0x80 != 0;
            let funcs = if multi { 8 } else { 1 };
            for func in 0..funcs {
                if let Some(d) = probe(bus, dev, func) {
                    found.push(d);
                }
            }
        }
    }
    let n = found.len();
    *DEVICES.lock() = found;
    n
}

pub fn devices() -> Vec<Device> {
    DEVICES.lock().clone()
}

pub fn vendor_name(v: u16) -> &'static str {
    match v {
        0x8086 => "Intel",
        0x10EC => "Realtek",
        0x1022 => "AMD",
        0x1002 => "AMD/ATI",
        0x10DE => "NVIDIA",
        0x14E4 => "Broadcom",
        0x168C => "Qualcomm Atheros",
        0x1969 => "Qualcomm Atheros",
        0x1234 => "QEMU",
        0x1AF4 | 0x1B36 => "Red Hat (virtio)",
        0x15AD => "VMware",
        0x80EE => "VirtualBox",
        0x1106 => "VIA",
        0x1039 => "SiS",
        0x1B21 => "ASMedia",
        0x144D => "Samsung",
        0x1987 => "Phison",
        0x15B7 => "SanDisk/WD",
        0x1D6A => "Aquantia",
        0x1414 => "Microsoft",
        _ => "",
    }
}

pub fn class_name(class: u8, sub: u8) -> &'static str {
    match (class, sub) {
        (0x00, _) => "Dispositivo antigo",
        (0x01, 0x01) => "Controlador IDE",
        (0x01, 0x06) => "Controlador SATA",
        (0x01, 0x08) => "Controlador NVMe",
        (0x01, _) => "Armazenamento",
        (0x02, 0x00) => "Ethernet",
        (0x02, 0x80) => "Rede (Wi-Fi/outro)",
        (0x02, _) => "Rede",
        (0x03, 0x00) => "Vídeo VGA",
        (0x03, _) => "Vídeo",
        (0x04, 0x01) => "Áudio AC'97",
        (0x04, 0x03) => "Áudio HD (HDA)",
        (0x04, _) => "Multimídia",
        (0x05, _) => "Memória",
        (0x06, 0x00) => "Ponte host",
        (0x06, 0x01) => "Ponte ISA",
        (0x06, 0x04) => "Ponte PCI-PCI",
        (0x06, _) => "Ponte",
        (0x07, _) => "Comunicação (serial)",
        (0x08, _) => "Periférico do sistema",
        (0x09, _) => "Entrada",
        (0x0C, 0x03) => "Controlador USB",
        (0x0C, 0x05) => "SMBus",
        (0x0C, _) => "Barramento serial",
        (0x0D, _) => "Sem fio",
        (0x10, _) => "Criptografia",
        (0x11, _) => "Processamento de sinais",
        _ => "Outro",
    }
}

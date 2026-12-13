use alloc::format;
use alloc::string::String;
use x86_64::instructions::port::{PortReadOnly, PortWriteOnly};

const ATA_DATA: u16 = 0x1F0;
const ATA_SECTOR_CNT: u16 = 0x1F2;
const ATA_LBA_LO: u16 = 0x1F3;
const ATA_LBA_MID: u16 = 0x1F4;
const ATA_LBA_HI: u16 = 0x1F5;
const ATA_DRIVE_HEAD: u16 = 0x1F6;
const ATA_CMD_STATUS: u16 = 0x1F7;

/// Drive usado pelo NMONFS1: primary **slave** (LBA mode, bit 4 = slave).
/// O runner (`os`) anexa `nemonfs.img` nesse slot. O primary master é a imagem de boot,
/// e escrever nela poderia corromper o bootloader/kernel.
const DRIVE_SELECT: u8 = 0xF0;

const STATUS_ERR: u8 = 0x01;
const STATUS_DRQ: u8 = 0x08;
const STATUS_DF: u8 = 0x20;
const STATUS_BSY: u8 = 0x80;

const CMD_READ_SECTORS: u8 = 0x20;
const CMD_WRITE_SECTORS: u8 = 0x30;
const CMD_CACHE_FLUSH: u8 = 0xE7;

const POLL_LIMIT: u32 = 500_000;

fn wait_not_busy(status: &mut PortReadOnly<u8>) -> Result<(), &'static str> {
    for _ in 0..POLL_LIMIT {
        let s = unsafe { status.read() };
        if (s & STATUS_BSY) == 0 {
            return Ok(());
        }
        core::hint::spin_loop();
    }
    Err("disco não respondeu (BSY)")
}

fn wait_drq_or_err(status: &mut PortReadOnly<u8>) -> Result<(), &'static str> {
    for _ in 0..POLL_LIMIT {
        let s = unsafe { status.read() };
        // ERR/DF só são válidos com BSY limpo.
        if (s & STATUS_BSY) == 0 {
            if (s & (STATUS_ERR | STATUS_DF)) != 0 {
                return Err("erro do disco (setor fora do disco?)");
            }
            if (s & STATUS_DRQ) != 0 {
                return Ok(());
            }
        }
        core::hint::spin_loop();
    }
    Err("disco não respondeu (DRQ)")
}

/// Seleciona o drive, programa o LBA e envia o comando (READ/WRITE SECTORS, 1 setor).
fn issue_command(lba: u32, cmd: u8, status: &mut PortReadOnly<u8>) -> Result<(), &'static str> {
    if (lba & 0x0FFF_FFFF) != lba {
        return Err("LBA fora do limite");
    }
    let mut cnt_port = PortWriteOnly::<u8>::new(ATA_SECTOR_CNT);
    let mut lba_lo = PortWriteOnly::<u8>::new(ATA_LBA_LO);
    let mut lba_mid = PortWriteOnly::<u8>::new(ATA_LBA_MID);
    let mut lba_hi = PortWriteOnly::<u8>::new(ATA_LBA_HI);
    let mut drive_head = PortWriteOnly::<u8>::new(ATA_DRIVE_HEAD);
    let mut cmd_port = PortWriteOnly::<u8>::new(ATA_CMD_STATUS);

    // 0xFF = barramento flutuante: não há drive nesse slot.
    if unsafe { status.read() } == 0xFF {
        return Err("nenhum disco de dados conectado");
    }
    wait_not_busy(status)?;
    unsafe {
        drive_head.write(DRIVE_SELECT | (((lba >> 24) & 0x0F) as u8));
        // ~400ns de espera após trocar de drive: 4 leituras do status.
        for _ in 0..4 {
            let _ = status.read();
        }
    }
    wait_not_busy(status)?;
    unsafe {
        cnt_port.write(1);
        lba_lo.write((lba & 0xFF) as u8);
        lba_mid.write(((lba >> 8) & 0xFF) as u8);
        lba_hi.write(((lba >> 16) & 0xFF) as u8);
        cmd_port.write(cmd);
    }
    Ok(())
}

pub fn read_sector_lba28(lba: u32, out: &mut [u8; 512]) -> Result<(), &'static str> {
    let mut data_port = PortReadOnly::<u16>::new(ATA_DATA);
    let mut status = PortReadOnly::<u8>::new(ATA_CMD_STATUS);
    issue_command(lba, CMD_READ_SECTORS, &mut status)?;
    wait_drq_or_err(&mut status)?;
    for i in 0..256 {
        let word = unsafe { data_port.read() };
        out[i * 2] = (word & 0x00FF) as u8;
        out[i * 2 + 1] = ((word >> 8) & 0x00FF) as u8;
    }
    Ok(())
}

pub fn write_sector_lba28(lba: u32, data: &[u8; 512]) -> Result<(), &'static str> {
    let mut data_port = PortWriteOnly::<u16>::new(ATA_DATA);
    let mut cmd_port = PortWriteOnly::<u8>::new(ATA_CMD_STATUS);
    let mut status = PortReadOnly::<u8>::new(ATA_CMD_STATUS);
    issue_command(lba, CMD_WRITE_SECTORS, &mut status)?;
    wait_drq_or_err(&mut status)?;
    for i in 0..256 {
        let word = (data[i * 2] as u16) | ((data[i * 2 + 1] as u16) << 8);
        unsafe {
            data_port.write(word);
        }
    }
    unsafe {
        cmd_port.write(CMD_CACHE_FLUSH);
    }
    wait_not_busy(&mut status)?;
    // Confere se o flush terminou com erro.
    let s = unsafe { status.read() };
    if (s & (STATUS_ERR | STATUS_DF)) != 0 {
        return Err("erro do disco (setor fora do disco?)");
    }
    Ok(())
}

pub fn write_sector_ascii(lba: u32, text: &str) -> Result<(), &'static str> {
    let mut sector = [0u8; 512];
    let bytes = text.as_bytes();
    let copy_len = bytes.len().min(512);
    sector[..copy_len].copy_from_slice(&bytes[..copy_len]);
    write_sector_lba28(lba, &sector)
}

pub fn sector_preview_line(lba: u32) -> Result<String, &'static str> {
    let mut sector = [0u8; 512];
    read_sector_lba28(lba, &mut sector)?;
    let mut s = format!("LBA {}: ", lba);
    for &b in sector.iter().take(24) {
        if (0x20..=0x7E).contains(&b) {
            s.push(b as char);
        } else {
            s.push('.');
        }
    }
    if sector[510] == 0x55 && sector[511] == 0xAA {
        s.push_str(" [55AA]");
    }
    Ok(s)
}

pub fn hexdump_line(lba: u32, offset: usize) -> Result<String, &'static str> {
    let mut sector = [0u8; 512];
    read_sector_lba28(lba, &mut sector)?;
    if offset > sector.len() - 16 {
        return Err("offset fora do setor (0..496)");
    }
    let mut line = format!("{:04X}: ", offset);
    for &b in &sector[offset..offset + 16] {
        line.push_str(&format!("{:02X} ", b));
    }
    line.push_str("| ");
    for &b in &sector[offset..offset + 16] {
        if (0x20..=0x7E).contains(&b) {
            line.push(b as char);
        } else {
            line.push('.');
        }
    }
    Ok(line)
}

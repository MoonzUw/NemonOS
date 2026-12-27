use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use spin::Mutex;

pub struct RamFs {
    files: BTreeMap<String, Vec<u8>>,
}

impl RamFs {
    pub const fn new() -> Self {
        Self {
            files: BTreeMap::new(),
        }
    }

    /// Confere se `name` pode ser criado/gravado com `len` bytes, respeitando os limites
    /// do NMONFS1. Antes isso só era checado no `save`: dava para criar 17 arquivos ou um
    /// nome gigante, e daí em diante todo salvamento (inclusive o Ctrl+S do Notas) falhava.
    fn check(&self, name: &str, len: usize) -> Result<(), &'static str> {
        if name.is_empty() {
            return Err("nome vazio");
        }
        if name.len() > FS_NAME_MAX {
            return Err("nome muito longo (máx. 32)");
        }
        if name.contains('/') || name.chars().any(|c| c.is_control()) {
            return Err("nome inválido");
        }
        if len > FS_MAX_FILE_BYTES {
            return Err("arquivo grande demais (máx. 2048 bytes)");
        }
        if !self.files.contains_key(name) && self.files.len() >= FS_MAX_FILES {
            return Err("limite de 16 arquivos atingido");
        }
        Ok(())
    }

    pub fn touch(&mut self, name: &str) -> Result<(), &'static str> {
        let len = self.files.get(name).map_or(0, |v| v.len());
        self.check(name, len)?;
        self.files.entry(String::from(name)).or_default();
        Ok(())
    }

    pub fn write(&mut self, name: &str, data: &str) -> Result<usize, &'static str> {
        self.write_bytes(name, data.as_bytes())
    }

    pub fn write_bytes(&mut self, name: &str, data: &[u8]) -> Result<usize, &'static str> {
        self.check(name, data.len())?;
        self.files.insert(String::from(name), data.to_vec());
        Ok(data.len())
    }

    #[allow(dead_code)]
    pub fn append(&mut self, name: &str, data: &str) -> Result<usize, &'static str> {
        let cur = self.files.get(name).map_or(0, |v| v.len());
        self.check(name, cur + data.len())?;
        let entry = self.files.entry(String::from(name)).or_default();
        entry.extend_from_slice(data.as_bytes());
        Ok(entry.len())
    }

    pub fn read(&self, name: &str) -> Option<&[u8]> {
        self.files.get(name).map(|v| v.as_slice())
    }

    pub fn remove(&mut self, name: &str) -> bool {
        self.files.remove(name).is_some()
    }

    pub fn list(&self) -> Vec<(String, usize)> {
        self.files.iter().map(|(k, v)| (k.clone(), v.len())).collect()
    }
}

pub static RAMFS: Mutex<RamFs> = Mutex::new(RamFs::new());

pub fn touch(name: &str) -> Result<(), &'static str> {
    RAMFS.lock().touch(name)
}

pub fn write(name: &str, data: &str) -> Result<usize, &'static str> {
    RAMFS.lock().write(name, data)
}

#[allow(dead_code)]
pub fn append(name: &str, data: &str) -> Result<usize, &'static str> {
    RAMFS.lock().append(name, data)
}

/// Grava bytes quaisquer (usado pelos programas Linux via /home).
pub fn write_bytes(name: &str, data: &[u8]) -> Result<usize, &'static str> {
    RAMFS.lock().write_bytes(name, data)
}

/// Cópia do conteúdo de um arquivo.
pub fn read_bytes(name: &str) -> Option<Vec<u8>> {
    RAMFS.lock().read(name).map(|d| d.to_vec())
}

pub fn list() -> Vec<(String, usize)> {
    RAMFS.lock().list()
}

pub fn cat(name: &str) -> Result<String, &'static str> {
    let guard = RAMFS.lock();
    match guard.read(name) {
        Some(bytes) => Ok(String::from_utf8_lossy(bytes).into_owned()),
        None => Err("arquivo não encontrado"),
    }
}

pub fn rm(name: &str) -> Result<(), &'static str> {
    if RAMFS.lock().remove(name) {
        Ok(())
    } else {
        Err("arquivo não encontrado")
    }
}

// ---- Layout em disco (NMONFS1) -------------------------------------------
// LBA 64: superbloco | LBA 65..72: tabela (64 B por entrada) | LBA 73+: dados

const FS_MAGIC: &[u8; 8] = b"NMONFS1\0";
const FS_SUPER_LBA: u32 = 64;
const FS_TABLE_LBA: u32 = 65;
const FS_TABLE_SECTORS: usize = 8;
const FS_DATA_START_LBA: u32 = 73;
const FS_MAX_FILES: usize = 16;
const FS_MAX_SECTORS_PER_FILE: u32 = 4;
const FS_MAX_FILE_BYTES: usize = (FS_MAX_SECTORS_PER_FILE as usize) * 512;
pub const MAX_FILE_BYTES: usize = FS_MAX_FILE_BYTES;
const FS_NAME_MAX: usize = 32;

pub fn save_to_disk() -> Result<usize, &'static str> {
    let snapshot: Vec<(String, Vec<u8>)> = {
        let guard = RAMFS.lock();
        guard.files.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    };

    // Valida tudo antes de escrever qualquer setor; antes, arquivos extras,
    // nomes longos e dados além de 2 KiB eram descartados/cortados em silêncio.
    if snapshot.len() > FS_MAX_FILES {
        return Err("limite de 16 arquivos atingido");
    }
    for (name, data) in &snapshot {
        if name.len() > FS_NAME_MAX {
            return Err("nome muito longo (máx. 32)");
        }
        if data.len() > FS_MAX_FILE_BYTES {
            return Err("arquivo grande demais (máx. 2048 bytes)");
        }
    }

    let mut table_sectors = [[0u8; 512]; FS_TABLE_SECTORS];
    let mut next_lba = FS_DATA_START_LBA;
    let mut saved_count: u32 = 0;
    for (name, data) in &snapshot {
        let len = data.len();
        let sectors_needed = if len == 0 { 1 } else { ((len + 511) / 512) as u32 };
        for s_idx in 0..sectors_needed {
            let mut sec = [0u8; 512];
            let start = (s_idx as usize) * 512;
            if start < len {
                let end = (start + 512).min(len);
                sec[..(end - start)].copy_from_slice(&data[start..end]);
            }
            crate::disk::write_sector_lba28(next_lba + s_idx, &sec)?;
        }
        let entry_idx = saved_count as usize;
        let sec_idx = entry_idx / 8;
        let off = (entry_idx % 8) * 64;
        let name_bytes = name.as_bytes();
        table_sectors[sec_idx][off..off + name_bytes.len()].copy_from_slice(name_bytes);
        table_sectors[sec_idx][off + 32..off + 36].copy_from_slice(&(len as u32).to_le_bytes());
        table_sectors[sec_idx][off + 36..off + 40].copy_from_slice(&next_lba.to_le_bytes());
        table_sectors[sec_idx][off + 40..off + 44].copy_from_slice(&sectors_needed.to_le_bytes());
        next_lba += sectors_needed;
        saved_count += 1;
    }
    for (i, sec) in table_sectors.iter().enumerate() {
        crate::disk::write_sector_lba28(FS_TABLE_LBA + i as u32, sec)?;
    }
    let mut super_sec = [0u8; 512];
    super_sec[..8].copy_from_slice(FS_MAGIC);
    super_sec[8..12].copy_from_slice(&saved_count.to_le_bytes());
    crate::disk::write_sector_lba28(FS_SUPER_LBA, &super_sec)?;
    Ok(saved_count as usize)
}

pub fn load_from_disk() -> Result<usize, &'static str> {
    let mut super_sec = [0u8; 512];
    crate::disk::read_sector_lba28(FS_SUPER_LBA, &mut super_sec)?;
    if &super_sec[..8] != FS_MAGIC {
        return Err("disco sem NMONFS1");
    }
    let count = u32::from_le_bytes([super_sec[8], super_sec[9], super_sec[10], super_sec[11]]) as usize;
    if count > FS_MAX_FILES {
        return Err("tabela NMONFS1 corrompida");
    }
    let mut table_sectors = [[0u8; 512]; FS_TABLE_SECTORS];
    for (i, sec) in table_sectors.iter_mut().enumerate() {
        crate::disk::read_sector_lba28(FS_TABLE_LBA + i as u32, sec)?;
    }
    let mut loaded: Vec<(String, Vec<u8>)> = Vec::new();
    for entry_idx in 0..count {
        let sec_idx = entry_idx / 8;
        let off = (entry_idx % 8) * 64;
        let entry = &table_sectors[sec_idx][off..off + 64];
        let raw_name = &entry[..FS_NAME_MAX];
        let name_end = raw_name.iter().position(|&b| b == 0).unwrap_or(FS_NAME_MAX);
        if name_end == 0 {
            continue;
        }
        let name = String::from_utf8_lossy(&raw_name[..name_end]).into_owned();
        let size = u32::from_le_bytes([entry[32], entry[33], entry[34], entry[35]]) as usize;
        let start_lba = u32::from_le_bytes([entry[36], entry[37], entry[38], entry[39]]);
        let sec_cnt = u32::from_le_bytes([entry[40], entry[41], entry[42], entry[43]]);

        // Valores vindos do disco não são confiáveis: um setor corrompido podia
        // pedir uma alocação gigante (Vec::with_capacity) ou milhões de leituras.
        if size > FS_MAX_FILE_BYTES
            || sec_cnt == 0
            || sec_cnt > FS_MAX_SECTORS_PER_FILE
            || size > (sec_cnt as usize) * 512
            || start_lba < FS_DATA_START_LBA
        {
            return Err("tabela NMONFS1 corrompida");
        }

        let mut data = Vec::with_capacity(size);
        for s_idx in 0..sec_cnt {
            let lba = start_lba.checked_add(s_idx).ok_or("tabela NMONFS1 corrompida")?;
            let mut sec = [0u8; 512];
            crate::disk::read_sector_lba28(lba, &mut sec)?;
            let remaining = size.saturating_sub(data.len());
            data.extend_from_slice(&sec[..remaining.min(512)]);
        }
        loaded.push((name, data));
    }
    {
        let mut guard = RAMFS.lock();
        guard.files.clear();
        for (name, data) in loaded {
            guard.files.insert(name, data);
        }
    }
    Ok(count)
}

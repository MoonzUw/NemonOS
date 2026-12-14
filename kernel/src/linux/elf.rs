//! Carregador de ELF64 (x86_64) e montagem da pilha inicial no formato do Linux
//! (argc, argv, envp e o vetor auxiliar que a libc lê na inicialização).

use super::{PIE_BASE, Process, STACK_SIZE, STACK_TOP};
use crate::memory::PAGE;
use alloc::string::String;
use alloc::vec::Vec;

const PT_LOAD: u32 = 1;
const PT_INTERP: u32 = 3;
const PT_PHDR: u32 = 6;

const AT_NULL: u64 = 0;
const AT_PHDR: u64 = 3;
const AT_PHENT: u64 = 4;
const AT_PHNUM: u64 = 5;
const AT_PAGESZ: u64 = 6;
const AT_BASE: u64 = 7;
const AT_FLAGS: u64 = 8;
const AT_ENTRY: u64 = 9;
const AT_UID: u64 = 11;
const AT_EUID: u64 = 12;
const AT_GID: u64 = 13;
const AT_EGID: u64 = 14;
const AT_PLATFORM: u64 = 15;
const AT_HWCAP: u64 = 16;
const AT_CLKTCK: u64 = 17;
const AT_SECURE: u64 = 23;
const AT_RANDOM: u64 = 25;
const AT_HWCAP2: u64 = 26;
const AT_EXECFN: u64 = 31;

fn u16_at(b: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(o..o + 2)?.try_into().ok()?))
}
fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?))
}
fn u64_at(b: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(o..o + 8)?.try_into().ok()?))
}

struct Phdr {
    kind: u32,
    offset: u64,
    vaddr: u64,
    filesz: u64,
    memsz: u64,
}

fn write_user(addr: u64, data: &[u8]) {
    unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), addr as *mut u8, data.len()) };
}

/// Onde o interpretador (ld.so) é carregado.
const INTERP_BASE: u64 = 0x70_0000_0000;

struct Image {
    entry: u64,
    top: u64,
    phdr_addr: u64,
    phnum: usize,
}

/// Confere o cabeçalho sem mapear nada. Devolve o PT_INTERP, se houver.
pub fn check(img: &[u8]) -> Result<Option<String>, &'static str> {
    if img.len() < 64 || &img[..4] != b"\x7fELF" {
        return Err("não é um executável ELF");
    }
    if img[4] != 2 || img[5] != 1 || u16_at(img, 18) != Some(62) {
        return Err("ELF não é x86_64 de 64 bits");
    }
    if !matches!(u16_at(img, 16), Some(2 | 3)) {
        return Err("tipo de ELF não suportado");
    }
    let phoff = u64_at(img, 32).ok_or("ELF inválido")? as usize;
    let phentsize = u16_at(img, 54).ok_or("ELF inválido")? as usize;
    let phnum = u16_at(img, 56).ok_or("ELF inválido")? as usize;
    if phentsize < 56 || phnum == 0 || phnum > 64 {
        return Err("ELF inválido");
    }
    for i in 0..phnum {
        let o = phoff + i * phentsize;
        if u32_at(img, o).ok_or("ELF cortado")? == PT_INTERP {
            let off = u64_at(img, o + 8).ok_or("ELF cortado")? as usize;
            let sz = u64_at(img, o + 32).ok_or("ELF cortado")? as usize;
            let b = img.get(off..off.checked_add(sz).ok_or("ELF inválido")?).ok_or("ELF cortado")?;
            let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
            return Ok(Some(String::from_utf8_lossy(&b[..end]).into_owned()));
        }
    }
    Ok(None)
}

/// Mapeia os segmentos PT_LOAD de um ELF em `base` (0 para ET_EXEC).
fn map_image(p: &mut Process, img: &[u8], base_for_dyn: u64) -> Result<Image, &'static str> {
    if img.len() < 64 || &img[..4] != b"\x7fELF" {
        return Err("não é um executável ELF");
    }
    if img[4] != 2 || img[5] != 1 || u16_at(img, 18) != Some(62) {
        return Err("ELF não é x86_64 de 64 bits");
    }
    let e_type = u16_at(img, 16).ok_or("ELF inválido")?;
    let base = match e_type {
        2 => 0,
        3 => base_for_dyn,
        _ => return Err("tipo de ELF não suportado"),
    };
    let entry = u64_at(img, 24).ok_or("ELF inválido")? + base;
    let phoff = u64_at(img, 32).ok_or("ELF inválido")? as usize;
    let phentsize = u16_at(img, 54).ok_or("ELF inválido")? as usize;
    let phnum = u16_at(img, 56).ok_or("ELF inválido")? as usize;
    if phentsize < 56 || phnum == 0 || phnum > 64 {
        return Err("ELF inválido");
    }
    let mut phdrs = Vec::new();
    for i in 0..phnum {
        let o = phoff + i * phentsize;
        phdrs.push(Phdr {
            kind: u32_at(img, o).ok_or("ELF cortado")?,
            offset: u64_at(img, o + 8).ok_or("ELF cortado")?,
            vaddr: u64_at(img, o + 16).ok_or("ELF cortado")?,
            filesz: u64_at(img, o + 32).ok_or("ELF cortado")?,
            memsz: u64_at(img, o + 40).ok_or("ELF cortado")?,
        });
    }
    let mut top = 0u64;
    let mut phdr_addr = 0u64;
    for h in &phdrs {
        if h.kind == PT_PHDR {
            phdr_addr = h.vaddr + base;
        }
        if h.kind != PT_LOAD || h.memsz == 0 {
            continue;
        }
        let va = h.vaddr + base;
        let end = va.checked_add(h.memsz).ok_or("ELF inválido")?;
        if va < super::USER_MIN || end > STACK_TOP - STACK_SIZE || h.filesz > h.memsz {
            return Err("ELF quer memória fora da área do usuário");
        }
        let start = va & !(PAGE - 1);
        let stop = (end + PAGE - 1) & !(PAGE - 1);
        p.add_vma(start, stop);
        let mut a = start;
        while a < stop {
            if !p.map_page(a) {
                return Err("sem memória para carregar o programa");
            }
            a += PAGE;
        }
        let off = h.offset as usize;
        let data = img.get(off..off + h.filesz as usize).ok_or("ELF cortado")?;
        write_user(va, data);
        if h.offset == 0 && phdr_addr == 0 {
            phdr_addr = va + phoff as u64;
        }
        top = top.max(stop);
    }
    if top == 0 {
        return Err("ELF sem segmentos para carregar");
    }
    Ok(Image { entry, top, phdr_addr, phnum })
}

/// Carrega o ELF (e o interpretador ld.so, se for dinâmico) no processo e monta a
/// pilha. Devolve (ponto de entrada, rsp inicial).
pub fn load(p: &mut Process, img: &[u8], path: &str, argv: &[String], envp: &[String]) -> Result<(u64, u64), &'static str> {
    // Valida tudo ANTES de desmontar a imagem atual: um execve que falha (arquivo que
    // não é ELF, ld.so faltando) devolve erro ao programa em vez de matá-lo.
    let interp_img = match check(img)? {
        None => None,
        Some(ip) => match super::vfs::lookup_follow(&ip).map(|(_, n)| n) {
            Some(super::vfs::Node::File(d)) => {
                if check(d.as_slice())?.is_some() {
                    return Err("o interpretador (ld.so) também é dinâmico");
                }
                Some(d)
            }
            _ => return Err("programa dinâmico, mas o ld.so dele não está embutido (veja kernel/userland/bin/LEIA-ME.md)"),
        },
    };

    p.reset_image();
    let main = map_image(p, img, PIE_BASE)?;
    p.brk_start = main.top;
    p.brk = main.top;
    let (run_entry, at_base) = match interp_img {
        None => (main.entry, 0),
        Some(d) => {
            let il = map_image(p, d.as_slice(), INTERP_BASE)?;
            (il.entry, INTERP_BASE)
        }
    };
    let (entry, phdr_addr, phnum) = (main.entry, main.phdr_addr, main.phnum);

    // ---- Pilha -----------------------------------------------------------------
    let stack_bottom = STACK_TOP - STACK_SIZE;
    p.add_vma(stack_bottom, STACK_TOP);

    let mut sp = STACK_TOP;
    let mut push_bytes = |p: &mut Process, data: &[u8]| -> u64 {
        sp -= data.len() as u64;
        p.check_range(sp, data.len() as u64);
        write_user(sp, data);
        sp
    };
    let mut cstr = |p: &mut Process, s: &str| -> u64 {
        let mut v = Vec::from(s.as_bytes());
        v.push(0);
        push_bytes(p, &v)
    };
    let execfn = cstr(p, path);
    let platform = cstr(p, "x86_64");
    let argv_ptrs: Vec<u64> = argv.iter().map(|a| cstr(p, a)).collect();
    let env_ptrs: Vec<u64> = envp.iter().map(|e| cstr(p, e)).collect();
    let mut rnd = [0u8; 16];
    super::syscalls::fill_random(&mut rnd);
    let random = push_bytes(p, &rnd);

    #[allow(unused_unsafe)]
    let hwcap = unsafe { core::arch::x86_64::__cpuid(1).edx } as u64;
    let auxv: [(u64, u64); 17] = [
        (AT_PHDR, phdr_addr),
        (AT_PHENT, 56),
        (AT_PHNUM, phnum as u64),
        (AT_PAGESZ, PAGE),
        (AT_BASE, at_base),
        (AT_FLAGS, 0),
        (AT_ENTRY, entry),
        (AT_UID, 0),
        (AT_EUID, 0),
        (AT_GID, 0),
        (AT_EGID, 0),
        (AT_PLATFORM, platform),
        (AT_HWCAP, hwcap),
        (AT_CLKTCK, 100),
        (AT_SECURE, 0),
        (AT_RANDOM, random),
        (AT_HWCAP2, 0),
    ];

    // argc, argv[], NULL, envp[], NULL, auxv..., (AT_EXECFN), AT_NULL
    let mut words: Vec<u64> = Vec::new();
    words.push(argv_ptrs.len() as u64);
    words.extend(&argv_ptrs);
    words.push(0);
    words.extend(&env_ptrs);
    words.push(0);
    for (k, v) in auxv {
        words.push(k);
        words.push(v);
    }
    words.push(AT_EXECFN);
    words.push(execfn);
    words.push(AT_NULL);
    words.push(0);

    // O rsp inicial precisa ficar alinhado em 16 bytes apontando para argc.
    let bytes = words.len() as u64 * 8;
    let start = (sp - bytes) & !0xF;
    p.check_range(start, bytes);
    for (i, w) in words.iter().enumerate() {
        unsafe { *((start + i as u64 * 8) as *mut u64) = *w };
    }
    Ok((run_entry, start))
}

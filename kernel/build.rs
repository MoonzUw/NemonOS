//! Compila o Doom (doomgeneric, em C) e a libc mínima que ele usa.
//! Precisa de um compilador C no computador (gcc ou clang; no Linux normalmente já existe).

use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    build_doom();
    build_userland();
}

/// Compilador C do computador (o mesmo que o crate `cc` usaria).
fn c_compiler() -> String {
    std::env::var("CC").unwrap_or_else(|_| String::from("cc"))
}

/// Programas Linux que vão para /bin dentro do NemonOS.
///
/// - `hello`: sem libc, só syscalls (sempre compila se houver gcc/clang).
/// - `teste`: com a glibc estática (`gcc -static`). Se a libc estática não estiver
///   instalada (pacote glibc-static em algumas distros), ele é pulado com um aviso.
/// - tudo o que estiver em `userland/bin/` é copiado como está.
fn build_userland() {
    let dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("userland");
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let cc = c_compiler();
    let mut files: Vec<(String, PathBuf)> = Vec::new();

    let hello = out.join("hello");
    let ok = Command::new(&cc)
        .args(["-static", "-nostdlib", "-fno-pie", "-no-pie", "-O2", "-fno-stack-protector", "-fno-builtin", "-o"])
        .arg(&hello)
        .arg(dir.join("hello.c"))
        .status()
        .is_ok_and(|s| s.success());
    if ok {
        files.push((String::from("hello"), hello));
    } else {
        println!("cargo:warning=userland: não consegui compilar hello.c (falta gcc/clang?)");
    }

    let teste = out.join("teste");
    let ok = Command::new(&cc)
        .args(["-static", "-O2", "-o"])
        .arg(&teste)
        .arg(dir.join("teste.c"))
        .arg("-lm")
        .output()
        .is_ok_and(|o| o.status.success());
    if ok {
        files.push((String::from("teste"), teste));
    } else {
        println!("cargo:warning=userland: 'teste' pulado (gcc -static falhou: instale a libc estática, ex. glibc-static)");
    }

    // BusyBox: se o computador tiver um busybox *estático*, ele entra em /bin
    // automaticamente (e com ele ~300 comandos: ls, cat, grep, sh...).
    let has_bb = dir.join("bin/busybox").is_file();
    if !has_bb {
        let cands = match std::env::var("NEMONOS_BUSYBOX") {
            Ok(p) => vec![PathBuf::from(p)],
            Err(_) => vec![PathBuf::from("/usr/bin/busybox"), PathBuf::from("/bin/busybox"), PathBuf::from("/usr/lib/busybox/busybox-static")],
        };
        match cands.iter().find(|p| p.is_file()) {
            Some(p) => files.push((String::from("busybox"), p.clone())),
            None => {}
        }
    }
    println!("cargo:rerun-if-env-changed=NEMONOS_BUSYBOX");

    // Teste de threads (pthreads), dinâmico: não depende da libc estática.
    let threads = out.join("threads");
    let ok = Command::new(&cc)
        .args(["-O2", "-pthread", "-o"])
        .arg(&threads)
        .arg(dir.join("threads.c"))
        .output()
        .is_ok_and(|o| o.status.success());
    if ok {
        files.push((String::from("threads"), threads));
    } else {
        println!("cargo:warning=userland: não consegui compilar threads.c");
    }

    // Teste de sinais, dinâmico.
    let sinais = out.join("sinais");
    let ok = Command::new(&cc)
        .args(["-O1", "-pthread", "-o"])
        .arg(&sinais)
        .arg(dir.join("sinais.c"))
        .output()
        .is_ok_and(|o| o.status.success());
    if ok {
        files.push((String::from("sinais"), sinais));
    } else {
        println!("cargo:warning=userland: não consegui compilar sinais.c");
    }

    // Teste de rede (sockets, poll, epoll), dinâmico.
    let rede = out.join("rede");
    let ok = Command::new(&cc)
        .args(["-O1", "-pthread", "-o"])
        .arg(&rede)
        .arg(dir.join("rede.c"))
        .output()
        .is_ok_and(|o| o.status.success());
    if ok {
        files.push((String::from("rede"), rede));
    } else {
        println!("cargo:warning=userland: não consegui compilar rede.c");
    }

    // Teste de processos rodando ao mesmo tempo, dinâmico.
    let processos = out.join("processos");
    let ok = Command::new(&cc)
        .args(["-O1", "-o"])
        .arg(&processos)
        .arg(dir.join("processos.c"))
        .output()
        .is_ok_and(|o| o.status.success());
    if ok {
        files.push((String::from("processos"), processos));
    } else {
        println!("cargo:warning=userland: não consegui compilar processos.c");
    }

    // Mesmo programa, mas dinâmico (usa ld.so + libc.so + libm.so do computador).
    let teste_dyn = out.join("teste-dyn");
    let ok = Command::new(&cc)
        .args(["-O2", "-o"])
        .arg(&teste_dyn)
        .arg(dir.join("teste.c"))
        .arg("-lm")
        .output()
        .is_ok_and(|o| o.status.success());
    if ok {
        files.push((String::from("teste-dyn"), teste_dyn));
    }

    if let Ok(rd) = fs::read_dir(dir.join("bin")) {
        let mut extra: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.is_file()).collect();
        extra.sort();
        for p in extra {
            let name = p.file_name().unwrap().to_string_lossy().into_owned();
            if name.ends_with(".md") || name.starts_with('.') {
                continue;
            }
            files.push((name, p));
        }
    }

    let mut code = String::from("/// Programas embutidos (gerado pelo build.rs).\npub static INITRD: &[(&str, &[u8])] = &[\n");
    for (name, path) in &files {
        code.push_str(&format!("    ({:?}, include_bytes!({:?})),\n", name, path.display().to_string()));
    }
    code.push_str("];\n");
    // Bibliotecas que os programas dinâmicos pedem (ld.so, libc.so, libm.so...), nos
    // mesmos caminhos que o `ldd` mostra neste computador.
    let mut libs: Vec<(String, PathBuf)> = Vec::new();
    let add_lib = |libs: &mut Vec<(String, PathBuf)>, guest: &str, host: &str| {
        if guest.starts_with('/') && PathBuf::from(host).is_file() && !libs.iter().any(|(p, _)| p == guest) {
            libs.push((guest.to_string(), PathBuf::from(host)));
        }
    };
    for (name, path) in &files {
        let Some(interp) = elf_interp(path) else { continue };
        // O caminho que o programa pede no PT_INTERP (ex.: /lib64/ld-linux-x86-64.so.2).
        // No Arch/CachyOS ele é um link para /usr/lib/...; o include_bytes segue o link.
        add_lib(&mut libs, &interp, &interp);
        let Ok(o) = Command::new("ldd").arg(path).output() else {
            println!("cargo:warning=userland: sem `ldd`; {} é dinâmico e ficou sem bibliotecas", name);
            continue;
        };
        for line in String::from_utf8_lossy(&o.stdout).lines() {
            // "libc.so.6 => /usr/lib/libc.so.6 (0x...)", "/lib64/ld-linux-x86-64.so.2 (0x...)"
            // ou (Arch) "/usr/lib64/ld-linux-x86-64.so.2 => /usr/lib/ld-linux-x86-64.so.2 (0x...)".
            let l = line.trim();
            // (o lado esquerdo do "=>" pode não existir no computador; o ld.so pedido pelo
            // programa já entrou acima pelo PT_INTERP.)
            let right = match l.split_once("=>") {
                Some((_, b)) => b.trim(),
                None => l,
            };
            let right = right.split_whitespace().next().unwrap_or("");
            add_lib(&mut libs, right, right);
        }
    }
    code.push_str("/// Bibliotecas dos programas dinâmicos (gerado pelo build.rs).\npub static LIBS: &[(&str, &[u8])] = &[\n");
    for (name, path) in &libs {
        code.push_str(&format!("    ({:?}, include_bytes!({:?})),\n", name, path.display().to_string()));
    }
    code.push_str("];\n");
    fs::write(out.join("initrd.rs"), code).unwrap();

    println!("cargo:rerun-if-changed=userland");
    println!("cargo:rerun-if-changed=userland/bin");
    println!("cargo:rerun-if-env-changed=CC");
}

/// Caminho do interpretador (PT_INTERP) de um ELF dinâmico.
fn elf_interp(p: &std::path::Path) -> Option<String> {
    let b = fs::read(p).ok()?;
    if b.len() < 64 || &b[..4] != b"\x7fELF" {
        return None;
    }
    let phoff = u64::from_le_bytes(b[32..40].try_into().ok()?) as usize;
    let phentsize = u16::from_le_bytes([b[54], b[55]]) as usize;
    let phnum = u16::from_le_bytes([b[56], b[57]]) as usize;
    for i in 0..phnum {
        let o = phoff + i * phentsize;
        if u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?) == 3 {
            let off = u64::from_le_bytes(b.get(o + 8..o + 16)?.try_into().ok()?) as usize;
            let sz = u64::from_le_bytes(b.get(o + 32..o + 40)?.try_into().ok()?) as usize;
            let raw = b.get(off..off + sz)?;
            let end = raw.iter().position(|&c| c == 0).unwrap_or(raw.len());
            return Some(String::from_utf8_lossy(&raw[..end]).into_owned());
        }
    }
    None
}

fn build_doom() {
    let dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("doom");
    let mut files: Vec<PathBuf> = fs::read_dir(dir.join("src"))
        .expect("pasta kernel/doom/src não encontrada")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "c"))
        .collect();
    files.sort();
    files.push(dir.join("libc/libc.c"));

    let mut b = cc::Build::new();
    b.files(&files)
        .include(dir.join("libc/include"))
        .include(dir.join("src"))
        .opt_level(2)
        .debug(false)
        .pic(true)
        .cargo_warnings(false)
        .warnings(false)
        .flag("-nostdinc")
        .flag("-ffreestanding")
        .flag("-fvisibility=hidden")
        .flag("-mno-red-zone")
        .flag("-mno-sse")
        .flag("-mno-mmx")
        .flag("-msoft-float")
        .flag("-fno-stack-protector")
        .flag("-fno-builtin-printf")
        .flag("-fno-builtin-sprintf")
        .define("NORMALUNIX", None)
        .define("DOOMGENERIC_RESX", "320")
        .define("DOOMGENERIC_RESY", "200");
    b.compile("doomc");

    println!("cargo:rerun-if-changed=doom/src");
    println!("cargo:rerun-if-changed=doom/libc");
    println!("cargo:rerun-if-changed=build.rs");
}

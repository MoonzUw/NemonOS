//! Compila o Doom (doomgeneric, em C) e a libc mínima que ele usa.
//! Precisa de um compilador C no computador (gcc ou clang; no Linux normalmente já existe).

use std::fs;
use std::path::PathBuf;

fn main() {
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

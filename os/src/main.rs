use std::process::Command;

fn main() {
    let bios_img = env!("BIOS_IMAGE");

    let status = Command::new("qemu-system-x86_64")
        .args([
            "-vga", "std",
            "-serial", "stdio",
            "-drive", &format!("format=raw,file={bios_img}"),
        ])
        .status()
        .expect("Falha ao executar qemu-system-x86_64");

    std::process::exit(status.code().unwrap_or(1));
}

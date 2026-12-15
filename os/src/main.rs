use std::fs::OpenOptions;
use std::path::Path;
use std::process::Command;

/// Disco de dados do NMONFS1 (primary slave). Fica separado da imagem de boot para
/// que SAVE/INSTALL/DISKWRITE não sobrescrevam o bootloader/kernel.
const DATA_DISK: &str = "nemonfs.img";
const DATA_DISK_SIZE: u64 = 4 * 1024 * 1024; // 4 MiB

fn ensure_data_disk(path: &Path) {
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .expect("Falha ao criar nemonfs.img");
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    if len < DATA_DISK_SIZE {
        file.set_len(DATA_DISK_SIZE).expect("Falha ao dimensionar nemonfs.img");
    }
}

fn main() {
    let bios_img = env!("BIOS_IMAGE");
    let data_disk = Path::new(DATA_DISK);
    ensure_data_disk(data_disk);

    let status = Command::new("qemu-system-x86_64")
        .args([
            "-cpu",
            "max",
            "-vga",
            "std",
            "-m",
            "256M",
            // relógio do NemonOS = hora local do seu computador
            "-rtc",
            "base=localtime",
            // usa KVM se existir (bem mais rápido); senão cai para emulação
            "-machine",
            "accel=kvm:tcg",
            "-serial",
            "stdio",
            // placa de rede e1000 com a rede "user" do QEMU (DHCP, DNS e saída para a
            // internet pelo computador; sem precisar de root)
            "-nic",
            "user,model=e1000",
            "-drive",
            &format!("format=raw,file={bios_img},if=ide,index=0,media=disk"),
            "-drive",
            &format!("format=raw,file={},if=ide,index=1,media=disk", data_disk.display()),
        ])
        .status()
        .expect("Falha ao executar qemu-system-x86_64");

    std::process::exit(status.code().unwrap_or(1));
}

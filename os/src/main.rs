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

/// Escolhe um "backend" de áudio que o QEMU deste computador tenha.
/// `NEMONOS_AUDIO=none` desliga o som; `NEMONOS_AUDIO=alsa` (por exemplo) força um.
fn audio_backend() -> Option<String> {
    if let Ok(v) = std::env::var("NEMONOS_AUDIO") {
        return if v.is_empty() || v == "none" { None } else { Some(v) };
    }
    let out = Command::new("qemu-system-x86_64").args(["-audiodev", "help"]).output().ok()?;
    let list = String::from_utf8_lossy(&out.stdout).to_string();
    let have: Vec<&str> = list.lines().map(|l| l.trim()).collect();
    ["pipewire", "pa", "coreaudio", "dsound", "alsa", "sdl"]
        .iter()
        .find(|b| have.contains(b))
        .map(|b| b.to_string())
}

fn main() {
    let bios_img = env!("BIOS_IMAGE");
    let data_disk = Path::new(DATA_DISK);
    ensure_data_disk(data_disk);

    let mut extra: Vec<String> = Vec::new();
    // cargo run -p os -- --tela-cheia
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--tela-cheia" | "--fullscreen" => extra.push("-full-screen".into()),
            other => eprintln!("opção ignorada: {other} (use --tela-cheia)"),
        }
    }
    match audio_backend() {
        Some(b) => {
            println!("[runner] som: Intel HDA via {b} (NEMONOS_AUDIO=none para desligar)");
            extra.extend([
                "-audiodev".into(),
                format!("{b},id=snd0"),
                "-device".into(),
                "intel-hda".into(),
                "-device".into(),
                "hda-duplex,audiodev=snd0".into(),
            ]);
        }
        None => println!("[runner] som desligado"),
    }

    let status = Command::new("qemu-system-x86_64")
        .args([
            "-cpu",
            "max",
            // placa com o BGA, que o kernel usa para trocar a resolução (até 2560x1440)
            "-vga",
            "std",
            "-m",
            "512M",
            // relógio do NemonOS = hora local do seu computador
            "-rtc",
            "base=localtime",
            // usa KVM se existir (bem mais rápido); senão cai para emulação
            "-machine",
            // vmport: mouse absoluto (o cursor segue o ponteiro sem capturar)
            "accel=kvm:tcg,vmport=on",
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
        .args(&extra)
        .status()
        .expect("Falha ao executar qemu-system-x86_64");

    std::process::exit(status.code().unwrap_or(1));
}

//! Sistema de arquivos virtual que os programas do Linux enxergam.
//!
//! ```text
//! /bin        programas embutidos no kernel (kernel/userland)
//! /dev        null, zero, tty, random, urandom
//! /etc        os-release, hostname, passwd, group
//! /home       os arquivos do NemonOS (NMONFS1), leitura e escrita
//! /proc/self/exe
//! /tmp        mesmo lugar que /home
//! ```

use alloc::string::String;
use alloc::vec::Vec;
use alloc::{format, vec};

include!(concat!(env!("OUT_DIR"), "/initrd.rs"));

/// Filhos diretos de `dir` nas bibliotecas embutidas (LIBS): (nome, tipo).
fn lib_children(dir: &str) -> Vec<(String, u8)> {
    let prefix = if dir == "/" { String::from("/") } else { format!("{}/", dir) };
    let mut out: Vec<(String, u8)> = Vec::new();
    for (path, _) in LIBS {
        if let Some(rest) = path.strip_prefix(prefix.as_str()) {
            let (name, t) = match rest.split_once('/') {
                Some((first, _)) => (first, DT_DIR),
                None => (rest, DT_REG),
            };
            if !out.iter().any(|(n, _)| n == name) {
                out.push((String::from(name), t));
            }
        }
    }
    out
}

/// Pastas das bibliotecas embutidas, separadas por ':' (para o LD_LIBRARY_PATH).
pub fn lib_dirs() -> String {
    let mut dirs: Vec<&str> = Vec::new();
    for (path, _) in LIBS {
        if let Some((d, _)) = path.rsplit_once('/') {
            if !d.is_empty() && !dirs.contains(&d) {
                dirs.push(d);
            }
        }
    }
    dirs.join(":")
}

fn lib_dir_exists(dir: &str) -> bool {
    let prefix = format!("{}/", dir);
    LIBS.iter().any(|(p, _)| p.starts_with(prefix.as_str()))
}

/// Comandos do BusyBox (se ele estiver em /bin): cada um vira um link /bin/<nome>.
static mut APPLETS: Vec<String> = Vec::new();

#[allow(static_mut_refs)]
pub fn set_applets(list: Vec<String>) {
    unsafe { APPLETS = list };
}

#[allow(static_mut_refs)]
pub fn applets() -> &'static [String] {
    unsafe { APPLETS.as_slice() }
}

#[derive(Clone)]
pub enum FileData {
    Static(&'static [u8]),
    Owned(Vec<u8>),
}

impl FileData {
    pub fn as_slice(&self) -> &[u8] {
        match self {
            FileData::Static(s) => s,
            FileData::Owned(v) => v,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dev {
    Null,
    Zero,
    Tty,
    Random,
}

pub enum Node {
    Dir(String),
    File(FileData),
    /// Arquivo do NMONFS1 (mostrado em /home).
    Home(String),
    Dev(Dev),
    Link(String),
}

pub const S_IFDIR: u32 = 0o040000;
pub const S_IFREG: u32 = 0o100000;
pub const S_IFCHR: u32 = 0o020000;
pub const S_IFLNK: u32 = 0o120000;
pub const S_IFSOCK: u32 = 0o140000;

pub const DT_CHR: u8 = 2;
pub const DT_DIR: u8 = 4;
pub const DT_REG: u8 = 8;
pub const DT_LNK: u8 = 10;

/// Junta `path` com `cwd` e resolve `.`/`..`/barras repetidas.
pub fn normalize(cwd: &str, path: &str) -> String {
    let full = if path.starts_with('/') { String::from(path) } else { format!("{}/{}", cwd, path) };
    let mut parts: Vec<&str> = Vec::new();
    for p in full.split('/') {
        match p {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            x => parts.push(x),
        }
    }
    let mut out = String::new();
    for p in parts {
        out.push('/');
        out.push_str(p);
    }
    if out.is_empty() {
        out.push('/');
    }
    out
}

fn etc_file(name: &str) -> Option<String> {
    Some(match name {
        "os-release" => format!(
            "NAME=\"NemonOS\"\nID=nemonos\nPRETTY_NAME=\"NemonOS {}\"\nVERSION=\"{}\"\nHOME_URL=\"https://github.com/MoonzUw/NemonOS\"\n",
            crate::VERSION,
            crate::VERSION
        ),
        "hostname" => String::from("nemonos\n"),
        "passwd" => String::from("root:x:0:0:root:/home:/bin/sh\nnemon:x:0:0:NemonOS:/home:/bin/sh\n"),
        "group" => String::from("root:x:0:\n"),
        "issue" => format!("NemonOS {}\n", crate::VERSION),
        "hosts" => String::from("127.0.0.1\tlocalhost nemonos\n::1\tlocalhost ip6-localhost\n"),
        "nsswitch.conf" => String::from("passwd: files\ngroup: files\nhosts: files dns\nservices: files\nprotocols: files\n"),
        "resolv.conf" => {
            // DNS que o DHCP informou (no QEMU: 10.0.2.3)
            let mut t = String::new();
            if let Some(i) = crate::net::info() {
                for d in &i.dns {
                    t.push_str(&format!("nameserver {}.{}.{}.{}\n", d[0], d[1], d[2], d[3]));
                }
            }
            if t.is_empty() {
                t.push_str("nameserver 127.0.0.1\n");
            }
            t.push_str("options timeout:2 attempts:2\n");
            t
        }
        "services" => String::from("echo 7/tcp\nftp 21/tcp\nssh 22/tcp\ntelnet 23/tcp\nsmtp 25/tcp\ndomain 53/tcp\ndomain 53/udp\nhttp 80/tcp www\nhttps 443/tcp\n"),
        "protocols" => String::from("ip 0 IP\nicmp 1 ICMP\ntcp 6 TCP\nudp 17 UDP\n"),
        _ => return None,
    })
}

const ETC_FILES: [&str; 10] = ["group", "hostname", "hosts", "issue", "nsswitch.conf", "os-release", "passwd", "protocols", "resolv.conf", "services"];

/// Arquivos do /proc, gerados na hora.
fn proc_file(name: &str) -> Option<String> {
    let ticks = crate::interrupts::ticks();
    let hz = crate::interrupts::TICK_HZ;
    Some(match name {
        "meminfo" => {
            let (free, total) = crate::memory::stats();
            format!(
                "MemTotal:       {:8} kB\nMemFree:        {:8} kB\nMemAvailable:   {:8} kB\nBuffers:               0 kB\nCached:                0 kB\nSwapTotal:             0 kB\nSwapFree:              0 kB\n",
                total / 1024,
                free / 1024,
                free / 1024
            )
        }
        "uptime" => format!("{}.{:02} 0.00\n", ticks / hz, (ticks % hz) * 100 / hz),
        "version" => format!("Linux version 6.1.0-nemonos (NemonOS {}, kernel em Rust)\n", crate::VERSION),
        "loadavg" => String::from("0.00 0.00 0.00 1/1 1\n"),
        "mounts" => String::from("nemonfs / nemonfs rw 0 0\n"),
        "net/dev" => {
            let mut t = String::from("Inter-|   Receive                                                |  Transmit\n face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed\n");
            t.push_str("    lo:       0       0    0    0    0     0          0         0        0       0    0    0    0     0       0          0\n");
            if let Some(i) = crate::net::info() {
                t.push_str(&format!("  eth0:       0 {:7}    0    0    0     0          0         0        0 {:7}    0    0    0     0       0          0\n", i.rx, i.tx));
            }
            t
        }
        "net/route" => {
            let mut t = String::from("Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n");
            if let Some(i) = crate::net::info() {
                if let Some((ip, plen)) = i.ip {
                    let mask: u32 = if plen == 0 { 0 } else { u32::MAX << (32 - plen as u32) };
                    let net = u32::from_be_bytes(ip) & mask;
                    let le = |v: u32| v.swap_bytes();
                    if let Some(g) = i.gateway {
                        t.push_str(&format!("eth0\t00000000\t{:08X}\t0003\t0\t0\t0\t00000000\t0\t0\t0\n", le(u32::from_be_bytes(g))));
                    }
                    t.push_str(&format!("eth0\t{:08X}\t00000000\t0001\t0\t0\t0\t{:08X}\t0\t0\t0\n", le(net), le(mask)));
                }
            }
            t
        }
        "cpuinfo" => {
            let mut brand = [0u8; 48];
            for (i, leaf) in [0x8000_0002u32, 0x8000_0003, 0x8000_0004].iter().enumerate() {
                #[allow(unused_unsafe)]
                let r = unsafe { core::arch::x86_64::__cpuid(*leaf) };
                for (j, v) in [r.eax, r.ebx, r.ecx, r.edx].iter().enumerate() {
                    brand[i * 16 + j * 4..i * 16 + j * 4 + 4].copy_from_slice(&v.to_le_bytes());
                }
            }
            let end = brand.iter().position(|&b| b == 0).unwrap_or(48);
            let model = String::from_utf8_lossy(&brand[..end]);
            format!("processor\t: 0\nvendor_id\t: x86_64\nmodel name\t: {}\ncpu cores\t: 1\n\n", model.trim())
        }
        _ => return None,
    })
}

const PROC_FILES: [&str; 7] = ["cpuinfo", "loadavg", "meminfo", "mounts", "net", "uptime", "version"];

/// Nome de um arquivo do /home (ou /tmp), se o caminho for de lá.
fn home_name(path: &str) -> Option<&str> {
    let rest = path.strip_prefix("/home/").or_else(|| path.strip_prefix("/tmp/"))?;
    if rest.is_empty() || rest.contains('/') { None } else { Some(rest) }
}

/// Como `lookup`, mas segue links (até 8 níveis).
pub fn lookup_follow(path: &str) -> Option<(String, Node)> {
    let mut p = String::from(path);
    for _ in 0..8 {
        match lookup(&p)? {
            Node::Link(t) => p = t,
            n => return Some((p, n)),
        }
    }
    None
}

pub fn lookup(path: &str) -> Option<Node> {
    match path {
        "/" | "/bin" | "/dev" | "/etc" | "/home" | "/tmp" | "/proc" | "/proc/self" | "/proc/net" => return Some(Node::Dir(String::from(path))),
        "/dev/null" => return Some(Node::Dev(Dev::Null)),
        "/dev/zero" => return Some(Node::Dev(Dev::Zero)),
        "/dev/tty" | "/dev/console" | "/dev/stdout" | "/dev/stderr" | "/dev/stdin" => return Some(Node::Dev(Dev::Tty)),
        "/dev/random" | "/dev/urandom" => return Some(Node::Dev(Dev::Random)),
        "/proc/self/exe" => return Some(Node::Link(super::current().exe.clone())),
        "/bin/sh" if INITRD.iter().any(|(n, _)| *n == "busybox") => return Some(Node::Link(String::from("/bin/busybox"))),
        _ => {}
    }
    if let Some((_, d)) = LIBS.iter().find(|(p, _)| *p == path) {
        return Some(Node::File(FileData::Static(d)));
    }
    if lib_dir_exists(path) {
        return Some(Node::Dir(String::from(path)));
    }
    if let Some(name) = path.strip_prefix("/bin/") {
        if let Some((_, d)) = INITRD.iter().find(|(n, _)| *n == name) {
            return Some(Node::File(FileData::Static(d)));
        }
        return applets().iter().any(|a| a == name).then(|| Node::Link(String::from("/bin/busybox")));
    }
    if let Some(name) = path.strip_prefix("/proc/") {
        return proc_file(name).map(|s| Node::File(FileData::Owned(s.into_bytes())));
    }
    if let Some(name) = path.strip_prefix("/etc/") {
        return etc_file(name).map(|s| Node::File(FileData::Owned(s.into_bytes())));
    }
    if let Some(name) = home_name(path) {
        return crate::fs::read_bytes(name).map(|_| Node::Home(String::from(name)));
    }
    None
}

/// Entradas de um diretório: (nome, tipo).
pub fn list_dir(path: &str) -> Vec<(String, u8)> {
    let s = |n: &str, t: u8| (String::from(n), t);
    match path {
        "/" => {
            let mut v = vec![s("bin", DT_DIR), s("dev", DT_DIR), s("etc", DT_DIR), s("home", DT_DIR), s("proc", DT_DIR), s("tmp", DT_DIR)];
            for c in lib_children("/") {
                if !v.iter().any(|(n, _)| *n == c.0) {
                    v.push(c);
                }
            }
            v
        }
        "/bin" => {
            let mut v: Vec<(String, u8)> = INITRD.iter().map(|(n, _)| s(n, DT_REG)).collect();
            v.extend(applets().iter().filter(|a| !INITRD.iter().any(|(n, _)| n == a)).map(|a| s(a, DT_LNK)));
            v
        }
        "/dev" => ["console", "null", "random", "tty", "urandom", "zero"].iter().map(|n| s(n, DT_CHR)).collect(),
        "/etc" => ETC_FILES.iter().map(|n| s(n, DT_REG)).collect(),
        "/home" | "/tmp" => crate::fs::list().into_iter().map(|(n, _)| (n, DT_REG)).collect(),
        "/proc" => {
            let mut v = vec![s("self", DT_DIR)];
            v.extend(PROC_FILES.iter().filter(|n| **n != "net").map(|n| s(n, DT_REG)));
            v.push(s("net", DT_DIR));
            v
        }
        "/proc/self" => vec![s("exe", DT_LNK)],
        "/proc/net" => vec![s("dev", DT_REG), s("route", DT_REG)],
        _ => lib_children(path),
    }
}

/// Modo (tipo + permissões) e tamanho de um nó, para stat().
pub fn stat_of(node: &Node) -> (u32, u64) {
    match node {
        Node::Dir(_) => (S_IFDIR | 0o755, 4096),
        Node::File(FileData::Static(d)) => (S_IFREG | 0o755, d.len() as u64),
        Node::File(d) => (S_IFREG | 0o644, d.as_slice().len() as u64),
        Node::Home(n) => (S_IFREG | 0o644, crate::fs::read_bytes(n).map_or(0, |d| d.len() as u64)),
        Node::Dev(_) => (S_IFCHR | 0o666, 0),
        Node::Link(t) => (S_IFLNK | 0o777, t.len() as u64),
    }
}

/// Número de inode estável a partir do caminho (os programas comparam inodes às vezes).
pub fn inode_of(path: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in path.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    (h & 0x7fff_ffff) | 1
}

// ---- Arquivos abertos -------------------------------------------------------------

pub enum Kind {
    Tty,
    Dev(Dev),
    /// Conteúdo em memória. `home` = nome no NMONFS1 se for para gravar de volta.
    Data { data: Vec<u8>, home: Option<String>, dirty: bool },
    Static(&'static [u8]),
    Dir { entries: Vec<(String, u8)> },
    /// Pontas de um pipe. Como o filho do fork roda até o fim antes do pai continuar,
    /// quem escreve sempre termina antes de quem lê: o buffer pode ser simples.
    PipeRead(Pipe),
    PipeWrite(Pipe),
    Socket(super::net::SockRef),
    Epoll(alloc::rc::Rc<core::cell::RefCell<super::poll::Epoll>>),
    EventFd(alloc::rc::Rc<core::cell::RefCell<super::poll::EventFd>>),
}

#[derive(Default)]
pub struct PipeBuf {
    pub data: alloc::collections::VecDeque<u8>,
    /// Pontas de escrita ainda abertas (com zero, ler um pipe vazio é fim de arquivo).
    pub writers: usize,
    /// Pontas de leitura ainda abertas (com zero, escrever dá SIGPIPE / EPIPE).
    pub readers: usize,
}

pub type Pipe = alloc::rc::Rc<core::cell::RefCell<PipeBuf>>;

pub const S_IFIFO: u32 = 0o010000;

pub struct OpenFile {
    pub kind: Kind,
    pub path: String,
    pub offset: u64,
    pub flags: u32,
}

pub const O_ACCMODE: u32 = 3;
pub const O_WRONLY: u32 = 1;
pub const O_RDWR: u32 = 2;
pub const O_CREAT: u32 = 0o100;
pub const O_EXCL: u32 = 0o200;
pub const O_TRUNC: u32 = 0o1000;
pub const O_APPEND: u32 = 0o2000;
pub const O_DIRECTORY: u32 = 0o200000;

impl Drop for OpenFile {
    fn drop(&mut self) {
        match &self.kind {
            Kind::PipeWrite(p) => {
                let mut b = p.borrow_mut();
                b.writers = b.writers.saturating_sub(1);
            }
            Kind::PipeRead(p) => {
                let mut b = p.borrow_mut();
                b.readers = b.readers.saturating_sub(1);
            }
            _ => {}
        }
    }
}

impl OpenFile {
    pub fn tty() -> Self {
        OpenFile { kind: Kind::Tty, path: String::from("/dev/tty"), offset: 0, flags: O_RDWR }
    }

    pub fn is_dir(&self) -> bool {
        matches!(self.kind, Kind::Dir { .. })
    }

    pub fn is_tty(&self) -> bool {
        matches!(self.kind, Kind::Tty | Kind::Dev(Dev::Tty))
    }

    pub fn size(&self) -> u64 {
        match &self.kind {
            Kind::Data { data, .. } => data.len() as u64,
            Kind::Static(d) => d.len() as u64,
            _ => 0,
        }
    }

    /// Grava de volta no NMONFS1, se mudou.
    pub fn flush(&mut self) -> Result<(), &'static str> {
        if let Kind::Data { data, home: Some(name), dirty } = &mut self.kind {
            if *dirty {
                *dirty = false;
                return crate::fs::write_bytes(name, data).map(|_| ());
            }
        }
        Ok(())
    }

    pub fn close(&mut self) {
        let _ = self.flush();
    }
}

pub fn open(path: &str, flags: u32) -> Result<OpenFile, i64> {
    use super::syscalls::errno::*;
    let acc = flags & O_ACCMODE;
    let writing = acc == O_WRONLY || acc == O_RDWR;
    let node = lookup(path);
    let kind = match node {
        None => {
            if flags & O_CREAT == 0 {
                return Err(ENOENT);
            }
            let Some(name) = home_name(path) else { return Err(EACCES) };
            crate::fs::write_bytes(name, &[]).map_err(|_| ENOSPC)?;
            Kind::Data { data: Vec::new(), home: Some(String::from(name)), dirty: false }
        }
        Some(_) if flags & O_CREAT != 0 && flags & O_EXCL != 0 => return Err(EEXIST),
        Some(Node::Dir(p)) => {
            if writing {
                return Err(EISDIR);
            }
            Kind::Dir { entries: list_dir(&p) }
        }
        Some(_) if flags & O_DIRECTORY != 0 => return Err(ENOTDIR),
        Some(Node::Dev(Dev::Tty)) => Kind::Dev(Dev::Tty),
        Some(Node::Dev(d)) => Kind::Dev(d),
        Some(Node::Link(t)) => {
            // /proc/self/exe: segue o link
            return open(&t, flags);
        }
        Some(Node::File(d)) => {
            if writing {
                return Err(EACCES);
            }
            match d {
                FileData::Static(s) => Kind::Static(s),
                FileData::Owned(v) => Kind::Data { data: v, home: None, dirty: false },
            }
        }
        Some(Node::Home(name)) => {
            let mut data = crate::fs::read_bytes(&name).unwrap_or_default();
            let mut dirty = false;
            if writing && flags & O_TRUNC != 0 {
                data.clear();
                dirty = true;
            }
            Kind::Data { data, home: if writing { Some(name) } else { None }, dirty }
        }
    };
    Ok(OpenFile { kind, path: String::from(path), offset: 0, flags })
}

//! Rede de verdade: drivers modulares + pilha TCP/IP (smoltcp).
//!
//! - Cada driver só implementa `NetDriver` (enviar/receber quadros, sem interrupções).
//!   Para adicionar uma placa: crie o módulo e ponha a função `probe` em `PROBES`.
//! - No boot o kernel usa a primeira placa de rede com driver e pede um endereço por DHCP (no QEMU com
//!   `-nic user` vem 10.0.2.15, roteador 10.0.2.2, DNS 10.0.2.3).
//! - `poll()` é chamado o tempo todo (laço do desktop, escalonador, timer em ring 3):
//!   processa pacotes que chegaram, retransmissões e temporizadores do TCP.
//! - A camada Linux (`linux/net.rs`) usa as funções daqui para sockets TCP, UDP e ICMP
//!   que saem do computador. O loopback (127.0.0.1) continua sendo resolvido lá mesmo.

mod e1000;
mod rtl8139;

use crate::pci;
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use smoltcp::phy::{self, DeviceCapabilities, Medium};
use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::socket::{dhcpv4, icmp, tcp, udp};
use smoltcp::time::Instant;
use smoltcp::wire::{EthernetAddress, HardwareAddress, IpAddress, IpCidr, IpEndpoint, IpListenEndpoint, Ipv4Address};

const TCP_BUF: usize = 128 * 1024;
const UDP_PACKETS: usize = 64;
const UDP_BUF: usize = 64 * 1024;

pub trait NetDriver: Send {
    fn name(&self) -> &'static str;
    fn mac(&self) -> [u8; 6];
    fn link_up(&self) -> bool;
    /// Há espaço na fila de envio agora?
    fn tx_ready(&self) -> bool;
    /// Quantos pacotes seguidos a placa aguenta receber.
    fn burst(&self) -> usize;
    fn send(&mut self, frame: &[u8]) -> Result<(), &'static str>;
    /// `None` = nada para ler; `Some(0)` = quadro descartado; `Some(n)` = quadro em `out[..n]`.
    fn recv(&mut self, out: &mut [u8]) -> Option<usize>;
}

type Probe = fn(&pci::Device) -> Result<Option<Box<dyn NetDriver>>, &'static str>;
const PROBES: &[Probe] = &[e1000::probe, rtl8139::probe];

/// Liga um `NetDriver` à pilha smoltcp.
struct Phy {
    drv: Box<dyn NetDriver>,
    rx_packets: u64,
    tx_packets: u64,
}

struct RxTok(Vec<u8>);
struct TxTok<'a>(&'a mut Phy);

impl phy::RxToken for RxTok {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.0)
    }
}

impl phy::TxToken for TxTok<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let mut buf = [0u8; 1536];
        let frame = &mut buf[..len];
        let r = f(frame);
        if self.0.drv.send(frame).is_ok() {
            self.0.tx_packets += 1;
        }
        r
    }
}

impl phy::Device for Phy {
    type RxToken<'a> = RxTok;
    type TxToken<'a> = TxTok<'a>;

    fn receive(&mut self, _t: Instant) -> Option<(RxTok, TxTok<'_>)> {
        if !self.drv.tx_ready() {
            return None;
        }
        let mut buf = [0u8; 2048];
        loop {
            match self.drv.recv(&mut buf)? {
                0 => continue,
                n => {
                    self.rx_packets += 1;
                    return Some((RxTok(buf[..n].to_vec()), TxTok(self)));
                }
            }
        }
    }

    fn transmit(&mut self, _t: Instant) -> Option<TxTok<'_>> {
        if self.drv.tx_ready() { Some(TxTok(self)) } else { None }
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut c = DeviceCapabilities::default();
        c.max_transmission_unit = 1514;
        c.max_burst_size = Some(self.drv.burst());
        c.medium = Medium::Ethernet;
        c
    }
}

struct Net {
    dev: Phy,
    pci: String,
    iface: Interface,
    sockets: SocketSet<'static>,
    dhcp: SocketHandle,
    ip: Option<([u8; 4], u8)>,
    gateway: Option<[u8; 4]>,
    dns: Vec<[u8; 4]>,
    /// Conexões TCP fechadas pelo programa, esperando o FIN terminar: (handle, prazo).
    closing: Vec<(SocketHandle, u64)>,
}

static mut NET: Option<Net> = None;
/// Placas de rede que não estão em uso (sem driver, com erro ou extras), para o `net`.
static OTHERS: spin::Mutex<Vec<String>> = spin::Mutex::new(Vec::new());

#[allow(static_mut_refs)]
fn net() -> Option<&'static mut Net> {
    unsafe { NET.as_mut() }
}

fn now() -> Instant {
    Instant::from_millis((crate::interrupts::ticks() * 1000 / crate::interrupts::TICK_HZ) as i64)
}

fn ms() -> u64 {
    crate::interrupts::ticks() * 1000 / crate::interrupts::TICK_HZ
}

/// Escolhe a placa e começa o DHCP. Sem placa, a rede fica só no loopback.
pub fn init(devices: &[pci::Device]) {
    let mut chosen: Option<(Box<dyn NetDriver>, String)> = None;
    let mut others = Vec::new();
    for d in devices.iter().filter(|d| d.class == 0x02) {
        let id = format!("{:04x}:{:04x} {} ({})", d.vendor, d.device, pci::vendor_name(d.vendor), d.location());
        if chosen.is_some() {
            others.push(format!("{}: não usada (já há uma placa ativa)", id));
            continue;
        }
        let mut result = Ok(None);
        for probe in PROBES {
            result = probe(d);
            if !matches!(result, Ok(None)) {
                break;
            }
        }
        match result {
            Ok(Some(drv)) => chosen = Some((drv, d.location())),
            Ok(None) => others.push(format!("{}: sem driver", id)),
            Err(e) => {
                crate::serial_println!("[net] {}: {}", id, e);
                others.push(format!("{}: erro: {}", id, e));
            }
        }
    }
    *OTHERS.lock() = others;
    let Some((drv, pci)) = chosen else {
        crate::serial_println!("[net] nenhuma placa de rede com driver (só loopback)");
        return;
    };
    let mac = drv.mac();
    crate::serial_println!("[net] {} em {} MAC {}, link {}", drv.name(), pci, fmt_mac(&mac), if drv.link_up() { "ok" } else { "desligado" });
    let mut dev = Phy { drv, rx_packets: 0, tx_packets: 0 };
    let mut cfg = Config::new(HardwareAddress::Ethernet(EthernetAddress(mac)));
    cfg.random_seed = unsafe { core::arch::x86_64::_rdtsc() };
    let iface = Interface::new(cfg, &mut dev, now());
    let mut sockets = SocketSet::new(Vec::new());
    let dhcp = sockets.add(dhcpv4::Socket::new());
    unsafe {
        NET = Some(Net { dev, pci, iface, sockets, dhcp, ip: None, gateway: None, dns: Vec::new(), closing: Vec::new() });
    }
}

/// Processa a rede (pacotes, DHCP, temporizadores do TCP).
pub fn poll() {
    let Some(n) = net() else { return };
    n.iface.poll(now(), &mut n.dev, &mut n.sockets);
    let ev = n.sockets.get_mut::<dhcpv4::Socket>(n.dhcp).poll();
    match ev {
        Some(dhcpv4::Event::Configured(c)) => {
            let a = c.address.address().octets();
            let plen = c.address.prefix_len();
            n.iface.update_ip_addrs(|addrs| {
                addrs.clear();
                let _ = addrs.push(IpCidr::Ipv4(c.address));
            });
            n.gateway = c.router.map(|r| r.octets());
            if let Some(r) = c.router {
                let _ = n.iface.routes_mut().add_default_ipv4_route(r);
            } else {
                n.iface.routes_mut().remove_default_ipv4_route();
            }
            n.dns = c.dns_servers.iter().map(|d| d.octets()).collect();
            n.ip = Some((a, plen));
            crate::serial_println!("[net] DHCP: {}.{}.{}.{}/{} roteador {:?} DNS {:?}", a[0], a[1], a[2], a[3], plen, n.gateway, n.dns);
        }
        Some(dhcpv4::Event::Deconfigured) => {
            n.iface.update_ip_addrs(|a| a.clear());
            n.iface.routes_mut().remove_default_ipv4_route();
            if n.ip.take().is_some() {
                crate::serial_println!("[net] DHCP: endereço perdido");
            }
        }
        None => {}
    }
    // Conexões já fechadas pelo programa: somem quando o TCP terminar (ou depois de 60 s).
    let t = ms();
    let socks = &mut n.sockets;
    n.closing.retain(|(h, deadline)| {
        let st = socks.get::<tcp::Socket>(*h).state();
        let done = matches!(st, tcp::State::Closed | tcp::State::TimeWait) || t > *deadline;
        if done {
            socks.remove(*h);
        }
        !done
    });
}

// ---- Informações (para /etc/resolv.conf, /proc/net, ifconfig, Sobre) ----------------

pub struct Info {
    pub mac: [u8; 6],
    pub ip: Option<([u8; 4], u8)>,
    pub gateway: Option<[u8; 4]>,
    pub dns: Vec<[u8; 4]>,
    pub link: bool,
    pub rx: u64,
    pub tx: u64,
}

pub fn info() -> Option<Info> {
    let n = net()?;
    Some(Info { mac: n.dev.drv.mac(), ip: n.ip, gateway: n.gateway, dns: n.dns.clone(), link: n.dev.drv.link_up(), rx: n.dev.rx_packets, tx: n.dev.tx_packets })
}

pub fn has_device() -> bool {
    net().is_some()
}

pub fn fmt_mac(m: &[u8; 6]) -> String {
    format!("{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}", m[0], m[1], m[2], m[3], m[4], m[5])
}

pub fn fmt_ip(ip: &[u8; 4]) -> String {
    format!("{}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3])
}

pub fn parse_ip(s: &str) -> Option<[u8; 4]> {
    s.parse::<Ipv4Address>().ok().map(|a| a.octets())
}

/// Resumo curto para o "Sobre".
pub fn summary() -> String {
    match net() {
        None => String::from("sem placa (só loopback)"),
        Some(n) => match n.ip {
            Some((ip, _)) => format!("{} - {}", fmt_ip(&ip), n.dev.drv.name()),
            None => format!("sem IP - {}", n.dev.drv.name()),
        },
    }
}

/// Linhas para o comando `net`.
pub fn status() -> Vec<String> {
    let mut out = Vec::new();
    match net() {
        None => out.push(String::from("Nenhuma placa de rede com driver (só loopback).")),
        Some(n) => {
            let d = &n.dev;
            out.push(format!("eth0: {} (PCI {})", d.drv.name(), n.pci));
            out.push(format!("  MAC {}   link {}", fmt_mac(&d.drv.mac()), if d.drv.link_up() { "conectado" } else { "desconectado" }));
            match n.ip {
                None => out.push(String::from("  DHCP: procurando servidor")),
                Some((ip, plen)) => {
                    let gw = n.gateway.map_or(String::from("nenhum"), |g| fmt_ip(&g));
                    let dns: Vec<String> = n.dns.iter().map(fmt_ip).collect();
                    out.push(format!("  IP {}/{}  gateway {}  DNS {}", fmt_ip(&ip), plen, gw, dns.join(" ")));
                }
            }
            out.push(format!("  pacotes: {} recebidos, {} enviados", d.rx_packets, d.tx_packets));
        }
    }
    for o in OTHERS.lock().iter() {
        out.push(format!("  outra placa: {}", o));
    }
    out
}

/// Pede um endereço por DHCP de novo.
pub fn dhcp_restart() -> bool {
    let Some(n) = net() else { return false };
    n.sockets.get_mut::<dhcpv4::Socket>(n.dhcp).reset();
    poll();
    true
}

/// Gateway atual (para `ping` sem argumento).
pub fn gateway() -> Option<[u8; 4]> {
    net()?.gateway
}

/// Comando `ping` do Terminal: envia um eco e espera a resposta. Devolve o tempo em ms.
pub fn ping(ip: [u8; 4], seq: u16) -> Result<u64, &'static str> {
    if !is_up() {
        return Err("ainda sem IP (DHCP)");
    }
    let h = icmp_open().ok_or("sem placa de rede")?;
    let mut pkt = vec![8u8, 0, 0, 0, 0x4E, 0x4D];
    pkt.extend_from_slice(&seq.to_be_bytes());
    pkt.extend_from_slice(b"NemonOS ping 0123456789abcdef");
    let start = ms();
    let result = match icmp_send(h, &pkt, ip) {
        Err(_) => Err("não foi possível enviar"),
        Ok(_) => loop {
            poll();
            let mut buf = [0u8; 128];
            if let Some((n, from)) = icmp_recv(h, &mut buf) {
                if n >= 8 && buf[0] == 0 && from == ip && buf[6..8] == seq.to_be_bytes() {
                    break Ok(ms() - start);
                }
            }
            if ms() - start > 2000 {
                break Err("tempo esgotado");
            }
            x86_64::instructions::interrupts::enable_and_hlt();
        },
    };
    release(h);
    result
}

/// Endereço IP desta máquina (depois do DHCP).
pub fn our_ip() -> Option<[u8; 4]> {
    net()?.ip.map(|(a, _)| a)
}

/// Dá para mandar pacotes para fora?
pub fn is_up() -> bool {
    our_ip().is_some()
}

fn ep(ip: [u8; 4], port: u16) -> IpEndpoint {
    IpEndpoint::new(IpAddress::Ipv4(Ipv4Address::from(ip)), port)
}

fn ip4(a: IpAddress) -> [u8; 4] {
    match a {
        IpAddress::Ipv4(v) => v.octets(),
    }
}

// ---- TCP -----------------------------------------------------------------------------

pub type Handle = SocketHandle;

fn new_tcp() -> tcp::Socket<'static> {
    let mut s = tcp::Socket::new(tcp::SocketBuffer::new(vec![0; TCP_BUF]), tcp::SocketBuffer::new(vec![0; TCP_BUF]));
    s.set_nagle_enabled(false);
    s
}

/// Começa uma conexão TCP para fora. A conexão termina em segundo plano (`tcp_status`).
pub fn tcp_connect(ip: [u8; 4], port: u16, local_port: u16) -> Result<Handle, i64> {
    let n = net().ok_or(101)?; // ENETUNREACH
    if n.ip.is_none() {
        return Err(101);
    }
    let mut s = new_tcp();
    s.connect(n.iface.context(), ep(ip, port), local_port).map_err(|_| 22)?;
    let h = n.sockets.add(s);
    poll();
    Ok(h)
}

/// Socket TCP esperando conexões de fora na porta.
pub fn tcp_listen(port: u16) -> Option<Handle> {
    let n = net()?;
    let mut s = new_tcp();
    s.listen(IpListenEndpoint { addr: None, port }).ok()?;
    Some(n.sockets.add(s))
}

#[derive(Clone, Copy, Debug)]
pub struct TcpStatus {
    pub state: tcp::State,
    pub can_send: bool,
    pub can_recv: bool,
    pub may_send: bool,
    pub may_recv: bool,
    pub recv_queue: usize,
}

pub fn tcp_status(h: Handle) -> TcpStatus {
    let Some(n) = net() else {
        return TcpStatus { state: tcp::State::Closed, can_send: false, can_recv: false, may_send: false, may_recv: false, recv_queue: 0 };
    };
    let s = n.sockets.get::<tcp::Socket>(h);
    TcpStatus { state: s.state(), can_send: s.can_send(), can_recv: s.can_recv(), may_send: s.may_send(), may_recv: s.may_recv(), recv_queue: s.recv_queue() }
}

pub fn tcp_endpoints(h: Handle) -> (Option<([u8; 4], u16)>, Option<([u8; 4], u16)>) {
    let Some(n) = net() else { return (None, None) };
    let s = n.sockets.get::<tcp::Socket>(h);
    let f = |e: Option<IpEndpoint>| e.map(|e| (ip4(e.addr), e.port));
    (f(s.local_endpoint()), f(s.remote_endpoint()))
}

/// Envia o que couber no buffer do TCP.
pub fn tcp_send(h: Handle, data: &[u8]) -> usize {
    let Some(n) = net() else { return 0 };
    let r = n.sockets.get_mut::<tcp::Socket>(h).send_slice(data).unwrap_or(0);
    poll();
    r
}

pub fn tcp_recv(h: Handle, buf: &mut [u8], peek: bool) -> usize {
    let Some(n) = net() else { return 0 };
    let s = n.sockets.get_mut::<tcp::Socket>(h);
    let r = if peek { s.peek_slice(buf).unwrap_or(0) } else { s.recv_slice(buf).unwrap_or(0) };
    if !peek {
        poll(); // a janela abriu: avisa o outro lado
    }
    r
}

/// shutdown(SHUT_WR): manda FIN.
pub fn tcp_shutdown_write(h: Handle) {
    if let Some(n) = net() {
        n.sockets.get_mut::<tcp::Socket>(h).close();
    }
}

/// O programa fechou o socket: fecha com calma (FIN) e libera depois.
pub fn tcp_release(h: Handle) {
    let Some(n) = net() else { return };
    let s = n.sockets.get_mut::<tcp::Socket>(h);
    if s.state() == tcp::State::Listen {
        n.sockets.remove(h);
        return;
    }
    s.close();
    n.closing.push((h, ms() + 60_000));
}

// ---- UDP -----------------------------------------------------------------------------

pub fn udp_open(port: u16) -> Option<Handle> {
    let n = net()?;
    let rx = udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; UDP_PACKETS], vec![0; UDP_BUF]);
    let tx = udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; UDP_PACKETS], vec![0; UDP_BUF]);
    let mut s = udp::Socket::new(rx, tx);
    s.bind(port).ok()?;
    Some(n.sockets.add(s))
}

pub fn udp_send(h: Handle, data: &[u8], ip: [u8; 4], port: u16) -> Result<usize, i64> {
    let n = net().ok_or(101)?;
    let s = n.sockets.get_mut::<udp::Socket>(h);
    match s.send_slice(data, ep(ip, port)) {
        Ok(()) => {
            poll();
            Ok(data.len())
        }
        Err(udp::SendError::BufferFull) => Err(11), // EAGAIN
        Err(_) => Err(101),
    }
}

pub fn udp_can_recv(h: Handle) -> bool {
    net().is_some_and(|n| n.sockets.get::<udp::Socket>(h).can_recv())
}

/// Próximo datagrama: (bytes copiados, tamanho real, origem).
pub fn udp_recv(h: Handle, buf: &mut [u8]) -> Option<(usize, usize, [u8; 4], u16)> {
    let n = net()?;
    let s = n.sockets.get_mut::<udp::Socket>(h);
    let (data, meta) = s.recv().ok()?;
    let k = data.len().min(buf.len());
    buf[..k].copy_from_slice(&data[..k]);
    Some((k, data.len(), ip4(meta.endpoint.addr), meta.endpoint.port))
}

// ---- ICMP (ping) ---------------------------------------------------------------------

pub fn icmp_open() -> Option<Handle> {
    let n = net()?;
    let rx = icmp::PacketBuffer::new(vec![icmp::PacketMetadata::EMPTY; 32], vec![0; 16 * 1024]);
    let tx = icmp::PacketBuffer::new(vec![icmp::PacketMetadata::EMPTY; 32], vec![0; 16 * 1024]);
    Some(n.sockets.add(icmp::Socket::new(rx, tx)))
}

/// Envia um pacote ICMP pronto (cabeçalho + dados). O socket passa a receber as
/// respostas com o mesmo identificador.
pub fn icmp_send(h: Handle, data: &[u8], ip: [u8; 4]) -> Result<usize, i64> {
    let n = net().ok_or(101)?;
    if n.ip.is_none() {
        return Err(101);
    }
    let s = n.sockets.get_mut::<icmp::Socket>(h);
    if !s.is_open() && data.len() >= 8 {
        let ident = u16::from_be_bytes([data[4], data[5]]);
        let _ = s.bind(icmp::Endpoint::Ident(ident));
    }
    s.send_slice(data, IpAddress::Ipv4(Ipv4Address::from(ip))).map_err(|_| 11)?;
    poll();
    Ok(data.len())
}

pub fn icmp_can_recv(h: Handle) -> bool {
    net().is_some_and(|n| n.sockets.get::<icmp::Socket>(h).can_recv())
}

pub fn icmp_recv(h: Handle, buf: &mut [u8]) -> Option<(usize, [u8; 4])> {
    let n = net()?;
    let (k, from) = n.sockets.get_mut::<icmp::Socket>(h).recv_slice(buf).ok()?;
    Some((k, ip4(from)))
}

/// UDP/ICMP fechado pelo programa.
pub fn release(h: Handle) {
    if let Some(n) = net() {
        n.sockets.remove(h);
    }
}

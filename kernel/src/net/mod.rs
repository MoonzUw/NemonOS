//! Rede de verdade: driver da placa e1000 + pilha TCP/IP (smoltcp).
//!
//! - No boot o kernel procura a placa no PCI e pede um endereço por DHCP (no QEMU com
//!   `-nic user` vem 10.0.2.15, roteador 10.0.2.2, DNS 10.0.2.3).
//! - `poll()` é chamado o tempo todo (laço do desktop, escalonador, timer em ring 3):
//!   processa pacotes que chegaram, retransmissões e temporizadores do TCP.
//! - A camada Linux (`linux/net.rs`) usa as funções daqui para sockets TCP, UDP e ICMP
//!   que saem do computador. O loopback (127.0.0.1) continua sendo resolvido lá mesmo.

mod e1000;

use alloc::vec;
use alloc::vec::Vec;
use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::socket::{dhcpv4, icmp, tcp, udp};
use smoltcp::time::Instant;
use smoltcp::wire::{EthernetAddress, HardwareAddress, IpAddress, IpCidr, IpEndpoint, IpListenEndpoint, Ipv4Address};

const TCP_BUF: usize = 128 * 1024;
const UDP_PACKETS: usize = 64;
const UDP_BUF: usize = 64 * 1024;

struct Net {
    dev: e1000::E1000,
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

/// Procura a placa e começa o DHCP. Sem placa, a rede fica só no loopback.
pub fn init() {
    let Some(mut dev) = e1000::E1000::init() else {
        crate::serial_println!("[net] nenhuma placa e1000 encontrada (só loopback)");
        return;
    };
    let mac = dev.mac;
    crate::serial_println!(
        "[net] e1000 (8086:{:04x}) MAC {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}, link {}",
        dev.model,
        mac[0],
        mac[1],
        mac[2],
        mac[3],
        mac[4],
        mac[5],
        if dev.link_up() { "ok" } else { "desligado" }
    );
    let mut cfg = Config::new(HardwareAddress::Ethernet(EthernetAddress(mac)));
    cfg.random_seed = unsafe { core::arch::x86_64::_rdtsc() };
    let iface = Interface::new(cfg, &mut dev, now());
    let mut sockets = SocketSet::new(Vec::new());
    let dhcp = sockets.add(dhcpv4::Socket::new());
    unsafe {
        NET = Some(Net { dev, iface, sockets, dhcp, ip: None, gateway: None, dns: Vec::new(), closing: Vec::new() });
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
    Some(Info { mac: n.dev.mac, ip: n.ip, gateway: n.gateway, dns: n.dns.clone(), link: n.dev.link_up(), rx: n.dev.rx_packets, tx: n.dev.tx_packets })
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

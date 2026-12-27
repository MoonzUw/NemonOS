//! Rede: drivers modulares + uma pilha mínima (Ethernet, ARP, IPv4, ICMP, UDP/DHCP).
//!
//! Cada driver só implementa `NetDriver` (enviar/receber quadros). Para adicionar uma
//! placa nova basta criar o módulo e colocar a função `probe` na lista `PROBES`.
//! Tudo funciona por "polling": `poll()` é chamado a cada volta do laço do kernel.

mod e1000;
mod rtl8139;

use crate::interrupts;
use crate::pci::Device;
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use spin::Mutex;

pub trait NetDriver: Send {
    fn name(&self) -> &'static str;
    fn mac(&self) -> [u8; 6];
    fn link_up(&self) -> bool;
    fn send(&mut self, frame: &[u8]) -> Result<(), &'static str>;
    /// `None` = nada para ler; `Some(0)` = quadro descartado; `Some(n)` = quadro em `out[..n]`.
    fn recv(&mut self, out: &mut [u8]) -> Option<usize>;
}

type Probe = fn(&Device) -> Result<Option<Box<dyn NetDriver>>, &'static str>;
const PROBES: &[Probe] = &[e1000::probe, rtl8139::probe];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Dhcp {
    Off,
    Discover { xid: u32, sent: u64, tries: u8 },
    Request { xid: u32, sent: u64, tries: u8, offer: [u8; 4], server: [u8; 4] },
    Bound,
    Failed,
}

struct Iface {
    drv: Box<dyn NetDriver>,
    pci: String,
    mac: [u8; 6],
    ip: [u8; 4],
    mask: [u8; 4],
    gw: [u8; 4],
    dns: [u8; 4],
    dhcp: Dhcp,
    arp: Vec<([u8; 4], [u8; 6])>,
    /// (sequência, resposta recebida em ticks)
    ping_reply: Option<(u16, u64)>,
    rx: u64,
    tx: u64,
    ip_id: u16,
}

static IFACES: Mutex<Vec<Iface>> = Mutex::new(Vec::new());
/// Placas de rede encontradas mas sem driver (ou que falharam), para o `net`.
static UNSUPPORTED: Mutex<Vec<String>> = Mutex::new(Vec::new());

const BROADCAST: [u8; 6] = [0xFF; 6];

/// Procura placas de rede entre os dispositivos PCI e ativa as que têm driver.
pub fn init(devices: &[Device]) {
    let mut ifaces = Vec::new();
    let mut unsupported = Vec::new();
    for dev in devices.iter().filter(|d| d.class == 0x02) {
        let mut done = false;
        for probe in PROBES {
            match probe(dev) {
                Ok(Some(drv)) => {
                    let mac = drv.mac();
                    crate::serial_println!("[net] {} em {} MAC {}", drv.name(), dev.location(), fmt_mac(&mac));
                    ifaces.push(Iface {
                        drv,
                        pci: dev.location(),
                        mac,
                        ip: [0; 4],
                        mask: [0; 4],
                        gw: [0; 4],
                        dns: [0; 4],
                        dhcp: Dhcp::Off,
                        arp: Vec::new(),
                        ping_reply: None,
                        rx: 0,
                        tx: 0,
                        ip_id: 1,
                    });
                    done = true;
                    break;
                }
                Ok(None) => {}
                Err(e) => {
                    crate::serial_println!("[net] {:04x}:{:04x} em {}: {}", dev.vendor, dev.device, dev.location(), e);
                    unsupported.push(format!("{:04x}:{:04x} ({}): erro: {}", dev.vendor, dev.device, dev.location(), e));
                    done = true;
                    break;
                }
            }
        }
        if !done {
            unsupported.push(format!("{:04x}:{:04x} {} ({}): sem driver", dev.vendor, dev.device, crate::pci::vendor_name(dev.vendor), dev.location()));
        }
    }
    for i in ifaces.iter_mut() {
        start_dhcp(i);
    }
    *IFACES.lock() = ifaces;
    *UNSUPPORTED.lock() = unsupported;
}

pub fn has_device() -> bool {
    !IFACES.lock().is_empty()
}

pub fn fmt_mac(m: &[u8; 6]) -> String {
    format!("{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}", m[0], m[1], m[2], m[3], m[4], m[5])
}

pub fn fmt_ip(ip: &[u8; 4]) -> String {
    format!("{}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3])
}

pub fn parse_ip(s: &str) -> Option<[u8; 4]> {
    let mut out = [0u8; 4];
    let mut n = 0;
    for part in s.split('.') {
        if n == 4 {
            return None;
        }
        out[n] = part.parse().ok()?;
        n += 1;
    }
    (n == 4).then_some(out)
}

/// Resumo curto para o "Sobre" e a barra de tarefas.
pub fn summary() -> String {
    let ifaces = IFACES.lock();
    match ifaces.first() {
        None => String::from("nenhuma placa compatível"),
        Some(i) => {
            let ip = if i.dhcp == Dhcp::Bound { fmt_ip(&i.ip) } else { String::from("sem IP") };
            format!("{} - {}", i.drv.name(), ip)
        }
    }
}

/// Linhas para o comando `net`.
pub fn status() -> Vec<String> {
    let mut out = Vec::new();
    let ifaces = IFACES.lock();
    for (n, i) in ifaces.iter().enumerate() {
        out.push(format!("net{}: {} (PCI {})", n, i.drv.name(), i.pci));
        out.push(format!("  MAC {}   link {}", fmt_mac(&i.mac), if i.drv.link_up() { "conectado" } else { "desconectado" }));
        let st = match i.dhcp {
            Dhcp::Off => String::from("DHCP desligado"),
            Dhcp::Discover { tries, .. } => format!("DHCP: procurando servidor (tentativa {})", tries),
            Dhcp::Request { .. } => String::from("DHCP: pedindo endereço"),
            Dhcp::Bound => format!("IP {}  máscara {}  gateway {}  DNS {}", fmt_ip(&i.ip), fmt_ip(&i.mask), fmt_ip(&i.gw), fmt_ip(&i.dns)),
            Dhcp::Failed => String::from("DHCP: nenhum servidor respondeu (use 'dhcp' para tentar de novo)"),
        };
        out.push(format!("  {}", st));
        out.push(format!("  pacotes: {} recebidos, {} enviados", i.rx, i.tx));
    }
    if ifaces.is_empty() {
        out.push(String::from("Nenhuma placa de rede com driver."));
    }
    for u in UNSUPPORTED.lock().iter() {
        out.push(format!("  outra placa: {}", u));
    }
    out
}

// ---- Montagem de pacotes ------------------------------------------------------------

fn checksum(data: &[u8]) -> u16 {
    let mut sum: u32 = 0;
    let mut i = 0;
    while i + 1 < data.len() {
        sum += u16::from_be_bytes([data[i], data[i + 1]]) as u32;
        i += 2;
    }
    if i < data.len() {
        sum += (data[i] as u32) << 8;
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    !(sum as u16)
}

fn eth(dst: [u8; 6], src: [u8; 6], ethertype: u16, payload: &[u8]) -> Vec<u8> {
    let mut f = Vec::with_capacity(14 + payload.len());
    f.extend_from_slice(&dst);
    f.extend_from_slice(&src);
    f.extend_from_slice(&ethertype.to_be_bytes());
    f.extend_from_slice(payload);
    f
}

fn ipv4(i: &mut Iface, src: [u8; 4], dst: [u8; 4], proto: u8, payload: &[u8]) -> Vec<u8> {
    let total = 20 + payload.len();
    let mut p = Vec::with_capacity(total);
    p.extend_from_slice(&[0x45, 0]);
    p.extend_from_slice(&(total as u16).to_be_bytes());
    p.extend_from_slice(&i.ip_id.to_be_bytes());
    i.ip_id = i.ip_id.wrapping_add(1);
    p.extend_from_slice(&[0x40, 0, 64, proto, 0, 0]);
    p.extend_from_slice(&src);
    p.extend_from_slice(&dst);
    let c = checksum(&p[..20]);
    p[10..12].copy_from_slice(&c.to_be_bytes());
    p.extend_from_slice(payload);
    p
}

fn udp(sport: u16, dport: u16, payload: &[u8]) -> Vec<u8> {
    let mut u = Vec::with_capacity(8 + payload.len());
    u.extend_from_slice(&sport.to_be_bytes());
    u.extend_from_slice(&dport.to_be_bytes());
    u.extend_from_slice(&((8 + payload.len()) as u16).to_be_bytes());
    u.extend_from_slice(&[0, 0]); // checksum opcional no IPv4
    u.extend_from_slice(payload);
    u
}

fn send(i: &mut Iface, frame: &[u8]) {
    if i.drv.send(frame).is_ok() {
        i.tx += 1;
    }
}

fn arp_packet(op: u16, sha: [u8; 6], spa: [u8; 4], tha: [u8; 6], tpa: [u8; 4]) -> Vec<u8> {
    let mut a = Vec::with_capacity(28);
    a.extend_from_slice(&[0, 1, 0x08, 0x00, 6, 4]);
    a.extend_from_slice(&op.to_be_bytes());
    a.extend_from_slice(&sha);
    a.extend_from_slice(&spa);
    a.extend_from_slice(&tha);
    a.extend_from_slice(&tpa);
    a
}

fn same_subnet(i: &Iface, ip: [u8; 4]) -> bool {
    (0..4).all(|k| ip[k] & i.mask[k] == i.ip[k] & i.mask[k])
}

// ---- DHCP --------------------------------------------------------------------------------

fn start_dhcp(i: &mut Iface) {
    let xid = 0x4E4D_0000 | (interrupts::ticks() as u32 & 0xFFFF) ^ u32::from_be_bytes([i.mac[2], i.mac[3], i.mac[4], i.mac[5]]);
    i.dhcp = Dhcp::Discover { xid, sent: 0, tries: 0 };
    i.ip = [0; 4];
}

fn dhcp_packet(i: &Iface, xid: u32, msg: u8, req: Option<([u8; 4], [u8; 4])>) -> Vec<u8> {
    let mut d = alloc::vec![0u8; 240];
    d[0] = 1; // BOOTREQUEST
    d[1] = 1;
    d[2] = 6;
    d[4..8].copy_from_slice(&xid.to_be_bytes());
    d[10] = 0x80; // flag broadcast: o servidor responde em broadcast (ainda não temos IP)
    d[28..34].copy_from_slice(&i.mac);
    d[236..240].copy_from_slice(&[99, 130, 83, 99]);
    d.extend_from_slice(&[53, 1, msg]);
    d.extend_from_slice(&[61, 7, 1]);
    d.extend_from_slice(&i.mac);
    if let Some((ip, server)) = req {
        d.extend_from_slice(&[50, 4]);
        d.extend_from_slice(&ip);
        d.extend_from_slice(&[54, 4]);
        d.extend_from_slice(&server);
    }
    d.extend_from_slice(&[12, 7]);
    d.extend_from_slice(b"nemonos");
    d.extend_from_slice(&[55, 3, 1, 3, 6, 255]);
    d
}

fn dhcp_send(i: &mut Iface, xid: u32, msg: u8, req: Option<([u8; 4], [u8; 4])>) {
    let payload = dhcp_packet(i, xid, msg, req);
    let u = udp(68, 67, &payload);
    let p = ipv4(i, [0; 4], [255; 4], 17, &u);
    let f = eth(BROADCAST, i.mac, 0x0800, &p);
    send(i, &f);
}

fn dhcp_timers(i: &mut Iface) {
    // Em placa real o link leva alguns segundos para subir: espera sem gastar tentativas.
    if matches!(i.dhcp, Dhcp::Discover { .. }) && !i.drv.link_up() {
        return;
    }
    let now = interrupts::ticks();
    let retry = 2 * interrupts::TICK_HZ;
    match i.dhcp {
        Dhcp::Discover { xid, sent, tries } if sent == 0 || now.wrapping_sub(sent) > retry => {
            if tries >= 5 {
                i.dhcp = Dhcp::Failed;
                crate::serial_println!("[net] DHCP: sem resposta");
                return;
            }
            dhcp_send(i, xid, 1, None);
            i.dhcp = Dhcp::Discover { xid, sent: now.max(1), tries: tries + 1 };
        }
        Dhcp::Request { xid, sent, tries, offer, server } if now.wrapping_sub(sent) > retry => {
            if tries >= 3 {
                start_dhcp(i);
                return;
            }
            dhcp_send(i, xid, 3, Some((offer, server)));
            i.dhcp = Dhcp::Request { xid, sent: now.max(1), tries: tries + 1, offer, server };
        }
        _ => {}
    }
}

fn dhcp_input(i: &mut Iface, d: &[u8]) {
    if d.len() < 240 || d[0] != 2 || d[236..240] != [99, 130, 83, 99] {
        return;
    }
    let xid = u32::from_be_bytes([d[4], d[5], d[6], d[7]]);
    let yiaddr = [d[16], d[17], d[18], d[19]];
    let (mut msg, mut server, mut mask, mut router, mut dns) = (0u8, [0u8; 4], [255, 255, 255, 0], [0u8; 4], [0u8; 4]);
    let mut k = 240;
    while k < d.len() {
        let opt = d[k];
        if opt == 255 {
            break;
        }
        if opt == 0 {
            k += 1;
            continue;
        }
        if k + 1 >= d.len() {
            break;
        }
        let len = d[k + 1] as usize;
        let v = &d[(k + 2).min(d.len())..(k + 2 + len).min(d.len())];
        match (opt, v.len()) {
            (53, 1..) => msg = v[0],
            (54, 4..) => server.copy_from_slice(&v[..4]),
            (1, 4..) => mask.copy_from_slice(&v[..4]),
            (3, 4..) => router.copy_from_slice(&v[..4]),
            (6, 4..) => dns.copy_from_slice(&v[..4]),
            _ => {}
        }
        k += 2 + len;
    }
    match i.dhcp {
        Dhcp::Discover { xid: x, .. } if x == xid && msg == 2 => {
            let now = interrupts::ticks();
            i.dhcp = Dhcp::Request { xid, sent: now.max(1), tries: 1, offer: yiaddr, server };
            dhcp_send(i, xid, 3, Some((yiaddr, server)));
        }
        Dhcp::Request { xid: x, .. } if x == xid && msg == 5 => {
            i.ip = yiaddr;
            i.mask = mask;
            i.gw = router;
            i.dns = dns;
            i.dhcp = Dhcp::Bound;
            crate::serial_println!("[net] DHCP: IP {} gateway {}", fmt_ip(&i.ip), fmt_ip(&i.gw));
            // anuncia o novo IP (ARP gratuito)
            let a = arp_packet(1, i.mac, i.ip, [0; 6], i.ip);
            let f = eth(BROADCAST, i.mac, 0x0806, &a);
            send(i, &f);
        }
        Dhcp::Request { xid: x, .. } if x == xid && msg == 6 => start_dhcp(i),
        _ => {}
    }
}

// ---- Recepção ----------------------------------------------------------------------------

fn input(i: &mut Iface, f: &[u8]) {
    if f.len() < 14 {
        return;
    }
    let ethertype = u16::from_be_bytes([f[12], f[13]]);
    let src_mac = [f[6], f[7], f[8], f[9], f[10], f[11]];
    let p = &f[14..];
    match ethertype {
        0x0806 if p.len() >= 28 => {
            let op = u16::from_be_bytes([p[6], p[7]]);
            let sha = [p[8], p[9], p[10], p[11], p[12], p[13]];
            let spa = [p[14], p[15], p[16], p[17]];
            let tpa = [p[24], p[25], p[26], p[27]];
            if spa != [0; 4] {
                if let Some(e) = i.arp.iter_mut().find(|e| e.0 == spa) {
                    e.1 = sha;
                } else if tpa == i.ip || op == 2 {
                    if i.arp.len() >= 32 {
                        i.arp.remove(0);
                    }
                    i.arp.push((spa, sha));
                }
            }
            if op == 1 && i.ip != [0; 4] && tpa == i.ip {
                let a = arp_packet(2, i.mac, i.ip, sha, spa);
                let r = eth(sha, i.mac, 0x0806, &a);
                send(i, &r);
            }
        }
        0x0800 if p.len() >= 20 => {
            let ihl = (p[0] & 0x0F) as usize * 4;
            let total = (u16::from_be_bytes([p[2], p[3]]) as usize).min(p.len());
            if p[0] >> 4 != 4 || ihl < 20 || total < ihl {
                return;
            }
            let proto = p[9];
            let src = [p[12], p[13], p[14], p[15]];
            let dst = [p[16], p[17], p[18], p[19]];
            let body = &p[ihl..total];
            let for_me = dst == i.ip || dst == [255; 4] || i.ip == [0; 4];
            if !for_me {
                return;
            }
            match proto {
                1 if body.len() >= 8 && i.ip != [0; 4] => {
                    if body[0] == 8 {
                        // pedido de eco (alguém pingando o NemonOS): responde
                        let mut r = body.to_vec();
                        r[0] = 0;
                        r[2] = 0;
                        r[3] = 0;
                        let c = checksum(&r);
                        r[2..4].copy_from_slice(&c.to_be_bytes());
                        let ip = ipv4(i, i.ip, src, 1, &r);
                        let fr = eth(src_mac, i.mac, 0x0800, &ip);
                        send(i, &fr);
                    } else if body[0] == 0 && body[4..6] == [0x4E, 0x4D] {
                        let seq = u16::from_be_bytes([body[6], body[7]]);
                        i.ping_reply = Some((seq, interrupts::ticks()));
                    }
                }
                17 if body.len() >= 8 => {
                    let dport = u16::from_be_bytes([body[2], body[3]]);
                    if dport == 68 {
                        dhcp_input(i, &body[8..]);
                    }
                }
                _ => {}
            }
        }
        _ => {}
    }
}

/// Processa os quadros recebidos e os temporizadores. Chamado sempre pelo laço principal.
pub fn poll() {
    let Some(mut ifaces) = IFACES.try_lock() else { return };
    let mut buf = [0u8; 2048];
    for i in ifaces.iter_mut() {
        for _ in 0..64 {
            match i.drv.recv(&mut buf) {
                None => break,
                Some(0) => continue,
                Some(n) => {
                    i.rx += 1;
                    input(i, &buf[..n]);
                }
            }
        }
        dhcp_timers(i);
    }
}

/// Reinicia o DHCP na primeira placa.
pub fn dhcp_restart() -> bool {
    let mut ifaces = IFACES.lock();
    match ifaces.first_mut() {
        Some(i) => {
            start_dhcp(i);
            true
        }
        None => false,
    }
}

fn resolve(target: [u8; 4], timeout_ms: u64) -> Result<[u8; 6], &'static str> {
    let start = interrupts::ticks();
    let mut last_req = 0u64;
    loop {
        {
            let mut ifaces = IFACES.lock();
            let i = ifaces.first_mut().ok_or("sem placa de rede")?;
            let hop = if same_subnet(i, target) { target } else { i.gw };
            if let Some(e) = i.arp.iter().find(|e| e.0 == hop) {
                return Ok(e.1);
            }
            let now = interrupts::ticks();
            if last_req == 0 || now - last_req > interrupts::TICK_HZ / 2 {
                last_req = now.max(1);
                let a = arp_packet(1, i.mac, i.ip, [0; 6], hop);
                let f = eth(BROADCAST, i.mac, 0x0806, &a);
                send(i, &f);
            }
        }
        poll();
        if interrupts::ticks() - start > timeout_ms * interrupts::TICK_HZ / 1000 {
            return Err("sem resposta de ARP");
        }
        x86_64::instructions::interrupts::enable_and_hlt();
    }
}

/// Envia um ping e espera a resposta. Devolve o tempo em ms.
pub fn ping(target: [u8; 4], seq: u16) -> Result<u64, &'static str> {
    {
        let ifaces = IFACES.lock();
        let i = ifaces.first().ok_or("sem placa de rede")?;
        if i.dhcp != Dhcp::Bound {
            return Err("ainda sem IP (DHCP)");
        }
    }
    let mac = resolve(target, 1000)?;
    let sent;
    {
        let mut ifaces = IFACES.lock();
        let i = ifaces.first_mut().ok_or("sem placa de rede")?;
        i.ping_reply = None;
        let mut icmp = alloc::vec![8u8, 0, 0, 0, 0x4E, 0x4D];
        icmp.extend_from_slice(&seq.to_be_bytes());
        icmp.extend_from_slice(b"NemonOS ping 0123456789abcdef");
        let c = checksum(&icmp);
        icmp[2..4].copy_from_slice(&c.to_be_bytes());
        let ip = ipv4(i, i.ip, target, 1, &icmp);
        let f = eth(mac, i.mac, 0x0800, &ip);
        sent = interrupts::ticks();
        send(i, &f);
    }
    loop {
        poll();
        if let Some(i) = IFACES.lock().first() {
            if let Some((s, t)) = i.ping_reply {
                if s == seq {
                    return Ok((t - sent) * 1000 / interrupts::TICK_HZ);
                }
            }
        }
        if interrupts::ticks() - sent > interrupts::TICK_HZ * 2 {
            return Err("tempo esgotado");
        }
        x86_64::instructions::interrupts::enable_and_hlt();
    }
}

/// Gateway atual (para `ping` sem argumento).
pub fn gateway() -> Option<[u8; 4]> {
    let ifaces = IFACES.lock();
    let i = ifaces.first()?;
    (i.dhcp == Dhcp::Bound && i.gw != [0; 4]).then_some(i.gw)
}

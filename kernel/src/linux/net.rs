//! Sockets: Unix (stream e datagrama, por caminho ou nome abstrato), `socketpair`,
//! TCP/UDP e ICMP (ping).
//!
//! - Loopback (127.0.0.0/8 e o próprio IP da máquina): resolvido aqui mesmo; um
//!   `connect` para uma porta com `listen` cria na hora o par de sockets ligados.
//! - Para fora: vai pela pilha TCP/IP de verdade (`crate::net`, smoltcp + placa e1000).
//!   Sem placa ou sem DHCP, dá ENETUNREACH.

use super::syscalls::errno::*;
use alloc::collections::VecDeque;
use alloc::rc::{Rc, Weak};
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

pub const AF_UNIX: u16 = 1;
pub const AF_INET: u16 = 2;
pub const SOCK_STREAM: u32 = 1;
pub const SOCK_DGRAM: u32 = 2;

pub const EADDRINUSE: i64 = 98;
pub const ENETUNREACH: i64 = 101;
pub const ENOTCONN: i64 = 107;
pub const ECONNREFUSED: i64 = 111;
pub const EISCONN: i64 = 106;
pub const EDESTADDRREQ: i64 = 89;
pub const ENOTSOCK: i64 = 88;
pub const EAFNOSUPPORT: i64 = 97;
pub const EOPNOTSUPP: i64 = 95;
pub const ESOCKTNOSUPPORT: i64 = 94;
pub const EPROTONOSUPPORT: i64 = 93;
pub const EINPROGRESS: i64 = 115;
pub const EALREADY: i64 = 114;
pub const SOCK_RAW: u32 = 3;

/// Socket ligado à pilha de rede de verdade (para fora da máquina).
#[derive(Clone, Copy, Debug)]
pub enum Ext {
    Tcp(crate::net::Handle),
    Udp(crate::net::Handle),
    Icmp(crate::net::Handle),
}

/// Limite do que fica esperando para ser lido num socket stream / datagramas na fila.
pub const STREAM_BUF: usize = 1024 * 1024;
const DGRAM_QUEUE: usize = 512;

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Addr {
    /// Caminho (ou nome abstrato, que começa com 0).
    Unix(Vec<u8>),
    Inet { ip: [u8; 4], port: u16 },
}

pub type SockRef = Rc<RefCell<Socket>>;

pub struct Socket {
    pub domain: u16,
    pub ty: u32,
    pub local: Option<Addr>,
    pub peer_addr: Option<Addr>,
    pub listening: bool,
    pub backlog: VecDeque<SockRef>,
    pub backlog_max: usize,
    /// Socket do outro lado (stream conectado, ou datagrama de socketpair).
    pub peer: Option<Weak<RefCell<Socket>>>,
    pub connected: bool,
    pub rx: VecDeque<u8>,
    pub dgrams: VecDeque<(Vec<u8>, Option<Addr>)>,
    pub shut_rd: bool,
    pub shut_wr: bool,
    /// Conexão/porta na rede de verdade.
    pub ext: Option<Ext>,
    /// listen numa porta aberta para fora: socket do smoltcp esperando a próxima conexão.
    pub ext_listen: Option<crate::net::Handle>,
    /// A conexão TCP para fora chegou a ser estabelecida (para o SO_ERROR).
    pub ext_ok: bool,
    /// Socket ICMP: Some(true) = SOCK_RAW (leitura com cabeçalho IP), Some(false) = ping.
    pub icmp: Option<bool>,
}

impl Drop for Socket {
    fn drop(&mut self) {
        match self.ext {
            Some(Ext::Tcp(h)) => crate::net::tcp_release(h),
            Some(Ext::Udp(h)) | Some(Ext::Icmp(h)) => crate::net::release(h),
            None => {}
        }
        if let Some(h) = self.ext_listen {
            crate::net::tcp_release(h);
        }
    }
}

impl Socket {
    pub fn new(domain: u16, ty: u32) -> Self {
        Socket {
            domain,
            ty,
            local: None,
            peer_addr: None,
            listening: false,
            backlog: VecDeque::new(),
            backlog_max: 128,
            peer: None,
            connected: false,
            rx: VecDeque::new(),
            dgrams: VecDeque::new(),
            shut_rd: false,
            shut_wr: false,
            ext: None,
            ext_listen: None,
            ext_ok: false,
            icmp: None,
        }
    }

    fn ext_tcp(&self) -> Option<crate::net::TcpStatus> {
        match self.ext {
            Some(Ext::Tcp(h)) => Some(crate::net::tcp_status(h)),
            _ => None,
        }
    }

    /// Erro pendente (SO_ERROR): conexão para fora recusada.
    pub fn error(&self) -> i32 {
        match self.ext_tcp() {
            Some(st) if !self.ext_ok && st.state == smoltcp::socket::tcp::State::Closed => ECONNREFUSED as i32,
            _ => 0,
        }
    }

    fn peer(&self) -> Option<SockRef> {
        self.peer.as_ref().and_then(|w| w.upgrade())
    }

    /// Fim de arquivo na leitura (stream): o outro lado fechou ou parou de escrever.
    pub fn eof(&self) -> bool {
        if self.shut_rd {
            return true;
        }
        match self.peer() {
            Some(p) => p.borrow().shut_wr,
            None => self.connected, // estava conectado e o outro lado sumiu
        }
    }

    pub fn readable(&self) -> bool {
        use smoltcp::socket::tcp::State;
        if self.listening {
            let ext = self.ext_listen.is_some_and(|h| matches!(crate::net::tcp_status(h).state, State::Established | State::CloseWait));
            return !self.backlog.is_empty() || ext;
        }
        if let Some(Ext::Icmp(h)) = self.ext {
            return crate::net::icmp_can_recv(h);
        }
        if self.ty == SOCK_DGRAM {
            let ext = matches!(self.ext, Some(Ext::Udp(h)) if crate::net::udp_can_recv(h));
            return !self.dgrams.is_empty() || ext;
        }
        if let Some(st) = self.ext_tcp() {
            return st.can_recv || (!st.may_recv && !matches!(st.state, State::SynSent | State::SynReceived));
        }
        !self.rx.is_empty() || self.eof()
    }

    pub fn writable(&self) -> bool {
        if self.ty == SOCK_DGRAM || self.ty == SOCK_RAW {
            return true;
        }
        if let Some(st) = self.ext_tcp() {
            use smoltcp::socket::tcp::State;
            return st.can_send || (!st.may_send && !matches!(st.state, State::SynSent | State::SynReceived));
        }
        if !self.connected || self.shut_wr {
            return self.connected; // escrever num fechado dá erro na hora (não bloqueia)
        }
        match self.peer() {
            Some(p) => p.borrow().rx.len() < STREAM_BUF,
            None => true, // vai dar EPIPE na hora
        }
    }

    pub fn hup(&self) -> bool {
        if let Some(st) = self.ext_tcp() {
            return self.ext_ok && !st.may_recv && !st.may_send;
        }
        self.connected && self.ty == SOCK_STREAM && self.peer().is_none()
    }

    pub fn available(&self) -> usize {
        if let Some(st) = self.ext_tcp() {
            return st.recv_queue;
        }
        if self.ty == SOCK_DGRAM { self.dgrams.front().map_or(0, |d| d.0.len()) } else { self.rx.len() }
    }
}

// ---- Endereços ocupados -------------------------------------------------------------

static mut BOUND: Vec<(Addr, u32, Weak<RefCell<Socket>>)> = Vec::new();
static mut NEXT_PORT: u16 = 40000;

#[allow(static_mut_refs)]
fn bound() -> &'static mut Vec<(Addr, u32, Weak<RefCell<Socket>>)> {
    unsafe {
        BOUND.retain(|(_, _, w)| w.strong_count() > 0);
        &mut BOUND
    }
}

/// Esquece todos os endereços (fim da execução).
#[allow(static_mut_refs)]
pub fn reset() {
    unsafe {
        BOUND.clear();
        NEXT_PORT = 40000;
    }
}

fn same_place(a: &Addr, b: &Addr) -> bool {
    match (a, b) {
        (Addr::Inet { port: p1, .. }, Addr::Inet { port: p2, .. }) => p1 == p2,
        _ => a == b,
    }
}

fn find_bound(addr: &Addr, ty: u32) -> Option<SockRef> {
    bound().iter().find(|(a, t, _)| *t == ty && same_place(a, addr)).and_then(|(_, _, w)| w.upgrade())
}

/// Endereço desta máquina (loopback, 0.0.0.0 ou o IP do DHCP)?
fn is_loopback(ip: [u8; 4]) -> bool {
    ip[0] == 127 || ip == [0, 0, 0, 0] || crate::net::our_ip() == Some(ip)
}

/// Aceita conexões de fora (bind em 0.0.0.0 ou no IP da máquina)?
fn wants_external(a: &Addr) -> bool {
    matches!(a, Addr::Inet { ip, .. } if *ip == [0, 0, 0, 0] || crate::net::our_ip() == Some(*ip)) && crate::net::is_up()
}

fn ephemeral(ty: u32) -> u16 {
    loop {
        let p = unsafe {
            NEXT_PORT = if NEXT_PORT >= 60999 { 40000 } else { NEXT_PORT + 1 };
            NEXT_PORT
        };
        if find_bound(&Addr::Inet { ip: [0; 4], port: p }, ty).is_none() {
            return p;
        }
    }
}

/// Lê um sockaddr do programa.
pub fn parse_addr(raw: &[u8], cwd: &str) -> Result<Addr, i64> {
    if raw.len() < 2 {
        return Err(EINVAL);
    }
    let fam = u16::from_le_bytes([raw[0], raw[1]]);
    match fam {
        AF_UNIX => {
            let path = &raw[2..];
            if path.is_empty() {
                return Err(EINVAL);
            }
            if path[0] == 0 {
                // nome abstrato: todos os bytes contam
                return Ok(Addr::Unix(path.to_vec()));
            }
            let end = path.iter().position(|&b| b == 0).unwrap_or(path.len());
            let s = String::from_utf8_lossy(&path[..end]);
            Ok(Addr::Unix(super::vfs::normalize(cwd, &s).into_bytes()))
        }
        AF_INET => {
            if raw.len() < 8 {
                return Err(EINVAL);
            }
            let port = u16::from_be_bytes([raw[2], raw[3]]);
            Ok(Addr::Inet { ip: [raw[4], raw[5], raw[6], raw[7]], port })
        }
        10 => Err(EAFNOSUPPORT), // AF_INET6
        _ => Err(EAFNOSUPPORT),
    }
}

/// sockaddr no formato do Linux.
pub fn encode_addr(a: Option<&Addr>, domain: u16) -> Vec<u8> {
    match a {
        Some(Addr::Unix(p)) => {
            let mut v = Vec::from(AF_UNIX.to_le_bytes());
            v.extend_from_slice(p);
            if p.first() != Some(&0) {
                v.push(0);
            }
            v
        }
        Some(Addr::Inet { ip, port }) => {
            let mut v = Vec::from(AF_INET.to_le_bytes());
            v.extend_from_slice(&port.to_be_bytes());
            v.extend_from_slice(ip);
            v.extend_from_slice(&[0; 8]);
            v
        }
        None if domain == AF_INET => encode_addr(Some(&Addr::Inet { ip: [0; 4], port: 0 }), domain),
        None => Vec::from(domain.to_le_bytes()),
    }
}

// ---- Operações ----------------------------------------------------------------------

pub fn socket(domain: u16, ty: u32, proto: u32) -> Result<Socket, i64> {
    match domain {
        AF_UNIX | AF_INET => {}
        _ => return Err(EAFNOSUPPORT),
    }
    // ICMP: SOCK_RAW (o ping do BusyBox, como root) ou SOCK_DGRAM ("ping socket")
    if domain == AF_INET && proto == 1 && (ty == SOCK_RAW || ty == SOCK_DGRAM) {
        let mut s = Socket::new(domain, ty);
        s.icmp = Some(ty == SOCK_RAW);
        return Ok(s);
    }
    match ty {
        SOCK_STREAM | SOCK_DGRAM => {}
        5 => return Err(ESOCKTNOSUPPORT), // SOCK_SEQPACKET (ainda não)
        SOCK_RAW => return Err(EPROTONOSUPPORT),
        _ => return Err(ESOCKTNOSUPPORT),
    }
    let ok_proto = match (domain, ty) {
        (AF_INET, SOCK_STREAM) => proto == 0 || proto == 6,
        (AF_INET, SOCK_DGRAM) => proto == 0 || proto == 17,
        _ => proto == 0,
    };
    if !ok_proto {
        return Err(EPROTONOSUPPORT);
    }
    Ok(Socket::new(domain, ty))
}

pub fn socketpair(ty: u32) -> Result<(SockRef, SockRef), i64> {
    let a = Rc::new(RefCell::new(socket(AF_UNIX, ty, 0)?));
    let b = Rc::new(RefCell::new(socket(AF_UNIX, ty, 0)?));
    for (x, y) in [(&a, &b), (&b, &a)] {
        let mut s = x.borrow_mut();
        s.peer = Some(Rc::downgrade(y));
        s.connected = true;
    }
    Ok((a, b))
}

pub fn bind(s: &SockRef, addr: Addr) -> Result<(), i64> {
    let ty = s.borrow().ty;
    if s.borrow().local.is_some() {
        return Err(EINVAL);
    }
    let addr = match addr {
        Addr::Inet { ip, port } => {
            if !is_loopback(ip) {
                return Err(99); // EADDRNOTAVAIL: só existe o loopback
            }
            Addr::Inet { ip, port: if port == 0 { ephemeral(ty) } else { port } }
        }
        a => a,
    };
    if find_bound(&addr, ty).is_some() {
        return Err(EADDRINUSE);
    }
    bound().push((addr.clone(), ty, Rc::downgrade(s)));
    // UDP em 0.0.0.0 / IP da máquina: também recebe da rede de verdade.
    if ty == SOCK_DGRAM && wants_external(&addr) {
        if let Addr::Inet { port, .. } = addr {
            if let Some(h) = crate::net::udp_open(port) {
                s.borrow_mut().ext = Some(Ext::Udp(h));
            }
        }
    }
    s.borrow_mut().local = Some(addr);
    Ok(())
}

fn autobind(s: &SockRef) {
    let (dom, has, ty) = {
        let b = s.borrow();
        (b.domain, b.local.is_some(), b.ty)
    };
    if dom == AF_INET && !has {
        let _ = bind(s, Addr::Inet { ip: [127, 0, 0, 1], port: 0 });
        let _ = ty;
    }
}

pub fn listen(s: &SockRef, backlog: i32) -> Result<(), i64> {
    autobind(s);
    let mut b = s.borrow_mut();
    if b.ty != SOCK_STREAM {
        return Err(EOPNOTSUPP);
    }
    if b.local.is_none() || b.connected {
        return Err(EINVAL);
    }
    b.listening = true;
    b.backlog_max = backlog.clamp(1, 4096) as usize;
    // Porta aberta para fora: conexões de outras máquinas também chegam.
    if b.ext_listen.is_none() {
        if let Some(a @ Addr::Inet { port, .. }) = b.local.clone() {
            if wants_external(&a) {
                b.ext_listen = crate::net::tcp_listen(port);
            }
        }
    }
    Ok(())
}

/// connect para fora da máquina (TCP pela rede de verdade).
fn connect_external(s: &SockRef, ip: [u8; 4], port: u16, nonblock: bool) -> Result<(), i64> {
    use smoltcp::socket::tcp::State;
    let existing = s.borrow().ext_tcp();
    if let Some(st) = existing {
        // connect de novo (depois de EINPROGRESS, ou reiniciado pelo kernel)
        return match st.state {
            State::Established | State::CloseWait => {
                let mut b = s.borrow_mut();
                b.connected = true;
                b.ext_ok = true;
                Ok(())
            }
            State::SynSent | State::SynReceived => {
                if nonblock {
                    Err(EALREADY)
                } else {
                    Err(super::poll::wait_or_eagain(false))
                }
            }
            _ if s.borrow().ext_ok => Err(EISCONN),
            _ => Err(ECONNREFUSED),
        };
    }
    if !crate::net::is_up() {
        return Err(ENETUNREACH);
    }
    let me = crate::net::our_ip().unwrap_or([0; 4]);
    if s.borrow().local.is_none() {
        bind(s, Addr::Inet { ip: me, port: 0 })?;
    }
    let lport = match s.borrow().local {
        Some(Addr::Inet { port, .. }) => port,
        _ => return Err(EINVAL),
    };
    let h = crate::net::tcp_connect(ip, port, lport)?;
    {
        let mut b = s.borrow_mut();
        b.ext = Some(Ext::Tcp(h));
        b.peer_addr = Some(Addr::Inet { ip, port });
        b.local = Some(Addr::Inet { ip: me, port: lport });
    }
    if nonblock { Err(EINPROGRESS) } else { Err(super::poll::wait_or_eagain(false)) }
}

pub fn connect(s: &SockRef, addr: Addr, nonblock: bool) -> Result<(), i64> {
    if let Addr::Inet { ip, port } = &addr {
        if !is_loopback(*ip) {
            let ty = s.borrow().ty;
            if ty == SOCK_STREAM {
                return connect_external(s, *ip, *port, nonblock);
            }
            if !crate::net::is_up() {
                return Err(ENETUNREACH);
            }
            // UDP/ICMP: só guarda o destino padrão
            s.borrow_mut().peer_addr = Some(addr);
            return Ok(());
        }
    }
    let ty = s.borrow().ty;
    if ty == SOCK_DGRAM {
        if s.borrow().domain == AF_UNIX && find_bound(&addr, ty).is_none() {
            return Err(ECONNREFUSED);
        }
        autobind(s);
        s.borrow_mut().peer_addr = Some(addr);
        return Ok(());
    }
    if s.borrow().connected {
        return Err(EISCONN);
    }
    let listener = find_bound(&addr, SOCK_STREAM).filter(|l| l.borrow().listening).ok_or(ECONNREFUSED)?;
    autobind(s);
    let (dom, my_addr) = {
        let b = s.borrow();
        (b.domain, b.local.clone())
    };
    let mut server = Socket::new(dom, SOCK_STREAM);
    server.local = listener.borrow().local.clone();
    server.peer_addr = my_addr;
    server.connected = true;
    server.peer = Some(Rc::downgrade(s));
    let server = Rc::new(RefCell::new(server));
    {
        let mut l = listener.borrow_mut();
        if l.backlog.len() >= l.backlog_max {
            return Err(ECONNREFUSED);
        }
        l.backlog.push_back(server.clone());
    }
    let mut b = s.borrow_mut();
    b.peer = Some(Rc::downgrade(&server));
    b.peer_addr = listener.borrow().local.clone();
    b.connected = true;
    Ok(())
}

/// Tira uma conexão da fila do listen. None = fila vazia.
pub fn accept(s: &SockRef) -> Result<Option<SockRef>, i64> {
    use smoltcp::socket::tcp::State;
    let mut b = s.borrow_mut();
    if !b.listening {
        return Err(EINVAL);
    }
    if let Some(c) = b.backlog.pop_front() {
        return Ok(Some(c));
    }
    // Conexão vinda de fora: o socket do smoltcp que estava em listen vira a conexão, e
    // um novo passa a esperar a próxima.
    if let Some(h) = b.ext_listen {
        if matches!(crate::net::tcp_status(h).state, State::Established | State::CloseWait) {
            let (local, remote) = crate::net::tcp_endpoints(h);
            let port = match b.local {
                Some(Addr::Inet { port, .. }) => port,
                _ => 0,
            };
            b.ext_listen = crate::net::tcp_listen(port);
            let mut c = Socket::new(AF_INET, SOCK_STREAM);
            c.ext = Some(Ext::Tcp(h));
            c.ext_ok = true;
            c.connected = true;
            c.local = local.map(|(ip, port)| Addr::Inet { ip, port });
            c.peer_addr = remote.map(|(ip, port)| Addr::Inet { ip, port });
            return Ok(Some(Rc::new(RefCell::new(c))));
        }
    }
    Ok(None)
}

/// Resultado de um envio.
pub enum Sent {
    Ok(usize),
    /// Sem espaço agora (o outro lado precisa ler).
    WouldBlock,
    /// Outro lado fechado: EPIPE + SIGPIPE.
    Pipe,
}

/// Garante um socket UDP do smoltcp para este socket (na porta local dele).
fn ensure_ext_udp(s: &SockRef) -> Result<crate::net::Handle, i64> {
    if let Some(Ext::Udp(h)) = s.borrow().ext {
        return Ok(h);
    }
    if !crate::net::is_up() {
        return Err(ENETUNREACH);
    }
    if s.borrow().local.is_none() {
        let me = crate::net::our_ip().unwrap_or([0; 4]);
        bind(s, Addr::Inet { ip: me, port: 0 })?;
        if let Some(Ext::Udp(h)) = s.borrow().ext {
            return Ok(h);
        }
    }
    let port = match s.borrow().local {
        Some(Addr::Inet { port, .. }) => port,
        _ => return Err(EINVAL),
    };
    let h = crate::net::udp_open(port).ok_or(ENETUNREACH)?;
    s.borrow_mut().ext = Some(Ext::Udp(h));
    Ok(h)
}

pub fn send(s: &SockRef, data: &[u8], to: Option<Addr>) -> Result<Sent, i64> {
    let ty = s.borrow().ty;
    // ICMP (ping): o programa manda o pacote ICMP pronto.
    if s.borrow().icmp.is_some() {
        let dest = to.or_else(|| s.borrow().peer_addr.clone()).ok_or(EDESTADDRREQ)?;
        let Addr::Inet { ip, .. } = dest else { return Err(EINVAL) };
        let h = match s.borrow().ext {
            Some(Ext::Icmp(h)) => Some(h),
            _ => None,
        };
        let h = match h {
            Some(h) => h,
            None => {
                let h = crate::net::icmp_open().ok_or(ENETUNREACH)?;
                s.borrow_mut().ext = Some(Ext::Icmp(h));
                h
            }
        };
        return match crate::net::icmp_send(h, data, ip) {
            Ok(n) => Ok(Sent::Ok(n)),
            Err(11) => Ok(Sent::WouldBlock),
            Err(e) => Err(e),
        };
    }
    // TCP para fora
    if let Some(Ext::Tcp(h)) = s.borrow().ext {
        let st = crate::net::tcp_status(h);
        if !st.may_send {
            use smoltcp::socket::tcp::State;
            if matches!(st.state, State::SynSent | State::SynReceived) {
                return Ok(Sent::WouldBlock);
            }
            return Ok(Sent::Pipe);
        }
        if !st.can_send {
            return Ok(Sent::WouldBlock);
        }
        let n = crate::net::tcp_send(h, data);
        return Ok(if n == 0 && !data.is_empty() { Sent::WouldBlock } else { Sent::Ok(n) });
    }
    if ty == SOCK_DGRAM {
        // UDP para fora da máquina
        let dest = to.clone().or_else(|| s.borrow().peer_addr.clone());
        if let Some(Addr::Inet { ip, port }) = dest {
            if !is_loopback(ip) {
                let h = ensure_ext_udp(s)?;
                return match crate::net::udp_send(h, data, ip, port) {
                    Ok(n) => Ok(Sent::Ok(n)),
                    Err(11) => Ok(Sent::WouldBlock),
                    Err(e) => Err(e),
                };
            }
        }
        autobind(s);
        let (dest, from, direct) = {
            let b = s.borrow();
            (to.or_else(|| b.peer_addr.clone()), b.local.clone(), b.peer())
        };
        let target = match (&dest, direct) {
            (Some(d), _) => {
                if let Addr::Inet { ip, .. } = d {
                    if !is_loopback(*ip) {
                        return Err(ENETUNREACH);
                    }
                }
                match find_bound(d, SOCK_DGRAM) {
                    Some(t) => t,
                    None if matches!(d, Addr::Inet { .. }) => return Ok(Sent::Ok(data.len())), // UDP: ninguém escutando, some
                    None => return Err(ECONNREFUSED),
                }
            }
            (None, Some(p)) => p, // socketpair de datagrama
            (None, None) => return Err(EDESTADDRREQ),
        };
        let mut t = target.borrow_mut();
        if t.dgrams.len() >= DGRAM_QUEUE {
            return Ok(Sent::WouldBlock);
        }
        t.dgrams.push_back((data.to_vec(), from));
        return Ok(Sent::Ok(data.len()));
    }
    let b = s.borrow();
    if !b.connected {
        return Err(ENOTCONN);
    }
    if b.shut_wr {
        return Ok(Sent::Pipe);
    }
    let Some(peer) = b.peer() else { return Ok(Sent::Pipe) };
    drop(b);
    let mut p = peer.borrow_mut();
    if p.shut_rd {
        return Ok(Sent::Pipe);
    }
    let room = STREAM_BUF.saturating_sub(p.rx.len());
    if room == 0 {
        return Ok(Sent::WouldBlock);
    }
    let n = room.min(data.len());
    p.rx.extend(data[..n].iter().copied());
    Ok(Sent::Ok(n))
}

/// Resultado de uma leitura.
pub enum Recv {
    /// (bytes copiados, tamanho real do datagrama, quem mandou)
    Ok(usize, usize, Option<Addr>),
    WouldBlock,
}

/// Cabeçalho IPv4 que um socket SOCK_RAW devolve antes do pacote ICMP.
fn ipv4_header(src: [u8; 4], dst: [u8; 4], payload: usize) -> [u8; 20] {
    let mut h = [0u8; 20];
    h[0] = 0x45;
    h[2..4].copy_from_slice(&((20 + payload) as u16).to_be_bytes());
    h[8] = 64; // TTL
    h[9] = 1; // ICMP
    h[12..16].copy_from_slice(&src);
    h[16..20].copy_from_slice(&dst);
    let mut sum: u32 = 0;
    for i in (0..20).step_by(2) {
        sum += u16::from_be_bytes([h[i], h[i + 1]]) as u32;
    }
    while sum > 0xffff {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    h[10..12].copy_from_slice(&(!(sum as u16)).to_be_bytes());
    h
}

pub fn recv(s: &SockRef, buf: &mut [u8], peek: bool) -> Result<Recv, i64> {
    let mut b = s.borrow_mut();
    if b.listening {
        return Err(ENOTCONN);
    }
    // ICMP (ping)
    if let Some(raw) = b.icmp {
        let Some(Ext::Icmp(h)) = b.ext else { return Ok(Recv::WouldBlock) };
        let mut tmp = [0u8; 2048];
        let Some((n, from)) = crate::net::icmp_recv(h, &mut tmp) else { return Ok(Recv::WouldBlock) };
        let mut pkt = Vec::new();
        if raw {
            pkt.extend_from_slice(&ipv4_header(from, crate::net::our_ip().unwrap_or([0; 4]), n));
        }
        pkt.extend_from_slice(&tmp[..n]);
        let k = pkt.len().min(buf.len());
        buf[..k].copy_from_slice(&pkt[..k]);
        return Ok(Recv::Ok(k, pkt.len(), Some(Addr::Inet { ip: from, port: 0 })));
    }
    // TCP de fora
    if let Some(Ext::Tcp(h)) = b.ext {
        use smoltcp::socket::tcp::State;
        let st = crate::net::tcp_status(h);
        if st.can_recv {
            let n = crate::net::tcp_recv(h, buf, peek);
            let from = b.peer_addr.clone();
            return Ok(Recv::Ok(n, n, from));
        }
        if b.shut_rd || (!st.may_recv && !matches!(st.state, State::SynSent | State::SynReceived)) {
            return Ok(Recv::Ok(0, 0, None));
        }
        return Ok(Recv::WouldBlock);
    }
    if b.ty == SOCK_DGRAM {
        let local = if peek { b.dgrams.front().cloned() } else { b.dgrams.pop_front() };
        let Some((d, from)) = local else {
            // UDP vindo da rede de verdade
            if let Some(Ext::Udp(h)) = b.ext {
                if let Some((n, real, ip, port)) = crate::net::udp_recv(h, buf) {
                    return Ok(Recv::Ok(n, real, Some(Addr::Inet { ip, port })));
                }
            }
            return Ok(Recv::WouldBlock);
        };
        let n = d.len().min(buf.len());
        buf[..n].copy_from_slice(&d[..n]);
        return Ok(Recv::Ok(n, d.len(), from));
    }
    if !b.rx.is_empty() {
        let n = b.rx.len().min(buf.len());
        for (i, x) in b.rx.iter().take(n).enumerate() {
            buf[i] = *x;
        }
        if !peek {
            b.rx.drain(..n);
        }
        let from = b.peer_addr.clone();
        return Ok(Recv::Ok(n, n, from));
    }
    if !b.connected {
        return Err(ENOTCONN);
    }
    if b.eof() {
        return Ok(Recv::Ok(0, 0, None));
    }
    Ok(Recv::WouldBlock)
}

pub fn shutdown(s: &SockRef, how: u64) -> Result<(), i64> {
    let mut b = s.borrow_mut();
    if let Some(Ext::Tcp(h)) = b.ext {
        if how >= 1 {
            crate::net::tcp_shutdown_write(h);
        }
        if how != 1 {
            b.shut_rd = true;
        }
        return Ok(());
    }
    if !b.connected && b.ty == SOCK_STREAM {
        return Err(ENOTCONN);
    }
    match how {
        0 => b.shut_rd = true,
        1 => b.shut_wr = true,
        2 => {
            b.shut_rd = true;
            b.shut_wr = true;
        }
        _ => return Err(EINVAL),
    }
    Ok(())
}

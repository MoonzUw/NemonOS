//! Sockets: Unix (stream e datagrama, por caminho ou nome abstrato), `socketpair` e
//! TCP/UDP no loopback (127.0.0.0/8). Tudo acontece dentro do kernel: um `connect` para
//! uma porta com `listen` cria na hora o par de sockets ligados, como o Linux faz no
//! loopback. Ainda não há placa de rede: endereços fora do loopback dão ENETUNREACH.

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
        if self.listening {
            return !self.backlog.is_empty();
        }
        if self.ty == SOCK_DGRAM {
            return !self.dgrams.is_empty();
        }
        !self.rx.is_empty() || self.eof()
    }

    pub fn writable(&self) -> bool {
        if self.ty == SOCK_DGRAM {
            return true;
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
        self.connected && self.ty == SOCK_STREAM && self.peer().is_none()
    }

    pub fn available(&self) -> usize {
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

fn is_loopback(ip: [u8; 4]) -> bool {
    ip[0] == 127 || ip == [0, 0, 0, 0]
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
    match ty {
        SOCK_STREAM | SOCK_DGRAM => {}
        5 => return Err(ESOCKTNOSUPPORT), // SOCK_SEQPACKET (ainda não)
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
    Ok(())
}

pub fn connect(s: &SockRef, addr: Addr) -> Result<(), i64> {
    if let Addr::Inet { ip, .. } = &addr {
        if !is_loopback(*ip) {
            return Err(ENETUNREACH);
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
    let mut b = s.borrow_mut();
    if !b.listening {
        return Err(EINVAL);
    }
    Ok(b.backlog.pop_front())
}

/// Resultado de um envio.
pub enum Sent {
    Ok(usize),
    /// Sem espaço agora (o outro lado precisa ler).
    WouldBlock,
    /// Outro lado fechado: EPIPE + SIGPIPE.
    Pipe,
}

pub fn send(s: &SockRef, data: &[u8], to: Option<Addr>) -> Result<Sent, i64> {
    let ty = s.borrow().ty;
    if ty == SOCK_DGRAM {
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

pub fn recv(s: &SockRef, buf: &mut [u8], peek: bool) -> Result<Recv, i64> {
    let mut b = s.borrow_mut();
    if b.listening {
        return Err(ENOTCONN);
    }
    if b.ty == SOCK_DGRAM {
        let Some((d, from)) = (if peek { b.dgrams.front().cloned() } else { b.dgrams.pop_front() }) else {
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

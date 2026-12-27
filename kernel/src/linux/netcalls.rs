//! Syscalls de socket: socket, socketpair, bind, listen, accept4, connect, send/recv
//! (to/from/msg), shutdown, getsockname/getpeername, setsockopt/getsockopt.

use super::net::{self, Addr, Recv, Sent, SockRef};
use super::poll::{self, O_NONBLOCK};
use super::syscalls::errno::*;
use super::vfs::{Kind, OpenFile};
use super::{Process, current};
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

type R = Result<u64, i64>;

const SOCK_NONBLOCK: u64 = 0o4000;
const SOCK_CLOEXEC: u64 = 0o2000000;
const MSG_PEEK: u64 = 0x2;
const MSG_TRUNC: u64 = 0x20;
const MSG_DONTWAIT: u64 = 0x40;
const MSG_NOSIGNAL: u64 = 0x4000;

fn ubuf(p: &mut Process, a: u64, len: u64) -> Result<&'static mut [u8], i64> {
    if len == 0 {
        return Ok(&mut []);
    }
    if !p.check_range(a, len) {
        return Err(EFAULT);
    }
    Ok(unsafe { core::slice::from_raw_parts_mut(a as *mut u8, len as usize) })
}

fn get_u64(p: &mut Process, a: u64) -> Result<u64, i64> {
    Ok(u64::from_le_bytes(ubuf(p, a, 8)?.try_into().unwrap()))
}

/// O socket por trás de um descritor, e se ele é não bloqueante.
fn sock(p: &Process, fd: u64) -> Result<(SockRef, bool), i64> {
    let f = p.fds.get(fd as usize).and_then(|f| f.clone()).ok_or(EBADF)?;
    let b = f.borrow();
    match &b.kind {
        Kind::Socket(s) => Ok((s.clone(), b.flags & O_NONBLOCK != 0)),
        _ => Err(net::ENOTSOCK),
    }
}

fn new_fd(p: &mut Process, s: SockRef, flags: u64) -> R {
    let path = String::from("socket:");
    let f = OpenFile { kind: Kind::Socket(s), path, offset: 0, flags: 2 | if flags & SOCK_NONBLOCK != 0 { O_NONBLOCK } else { 0 } };
    super::syscalls::install_fd(p, f)
}

fn read_addr(p: &mut Process, a: u64, len: u64) -> Result<Addr, i64> {
    if len > 128 {
        return Err(EINVAL);
    }
    let raw = ubuf(p, a, len)?.to_vec();
    let cwd = p.cwd.clone();
    net::parse_addr(&raw, &cwd)
}

/// Escreve um sockaddr no programa (`*len` entra com o espaço e sai com o tamanho real).
fn write_addr(p: &mut Process, a: u64, lenp: u64, addr: Option<&Addr>, domain: u16) -> Result<(), i64> {
    if a == 0 || lenp == 0 {
        return Ok(());
    }
    let room = u32::from_le_bytes(ubuf(p, lenp, 4)?.try_into().unwrap()) as usize;
    let enc = net::encode_addr(addr, domain);
    let n = enc.len().min(room);
    ubuf(p, a, n as u64)?.copy_from_slice(&enc[..n]);
    ubuf(p, lenp, 4)?.copy_from_slice(&(enc.len() as u32).to_le_bytes());
    Ok(())
}

pub fn sys_socket(domain: u64, ty: u64, proto: u64) -> R {
    let p = current();
    let s = net::socket(domain as u16, (ty & 0xf) as u32, proto as u32)?;
    new_fd(p, Rc::new(RefCell::new(s)), ty)
}

pub fn sys_socketpair(domain: u64, ty: u64, _proto: u64, sv: u64) -> R {
    if domain != net::AF_UNIX as u64 {
        return Err(net::EOPNOTSUPP);
    }
    let p = current();
    ubuf(p, sv, 8)?;
    let (a, b) = net::socketpair((ty & 0xf) as u32)?;
    let fa = new_fd(p, a, ty)?;
    let fb = match new_fd(p, b, ty) {
        Ok(f) => f,
        Err(e) => {
            p.fds[fa as usize] = None;
            return Err(e);
        }
    };
    let out = ubuf(p, sv, 8)?;
    out[0..4].copy_from_slice(&(fa as u32).to_le_bytes());
    out[4..8].copy_from_slice(&(fb as u32).to_le_bytes());
    Ok(0)
}

pub fn sys_bind(fd: u64, a: u64, len: u64) -> R {
    let p = current();
    let (s, _) = sock(p, fd)?;
    let addr = read_addr(p, a, len)?;
    net::bind(&s, addr)?;
    Ok(0)
}

pub fn sys_listen(fd: u64, backlog: u64) -> R {
    let p = current();
    let (s, _) = sock(p, fd)?;
    net::listen(&s, backlog as i32)?;
    Ok(0)
}

pub fn sys_connect(fd: u64, a: u64, len: u64) -> R {
    let p = current();
    let (s, nonblock) = sock(p, fd)?;
    let addr = read_addr(p, a, len)?;
    net::connect(&s, addr, nonblock)?;
    Ok(0)
}

pub fn sys_accept(fd: u64, a: u64, lenp: u64, flags: u64) -> R {
    let p = current();
    let (s, nonblock) = sock(p, fd)?;
    match net::accept(&s)? {
        Some(c) => {
            let (peer, dom) = {
                let b = c.borrow();
                (b.peer_addr.clone(), b.domain)
            };
            let nfd = new_fd(p, c, flags & (SOCK_NONBLOCK | SOCK_CLOEXEC))?;
            write_addr(p, a, lenp, peer.as_ref(), dom)?;
            Ok(nfd)
        }
        None => Err(poll::wait_or_eagain(nonblock)),
    }
}

/// Envio comum a send/sendto/sendmsg/write.
pub fn send_common(s: &SockRef, nonblock: bool, data: &[u8], to: Option<Addr>, flags: u64) -> R {
    match net::send(s, data, to)? {
        Sent::Ok(n) => Ok(n as u64),
        Sent::WouldBlock => Err(poll::wait_or_eagain(nonblock || flags & MSG_DONTWAIT != 0)),
        Sent::Pipe => {
            if flags & MSG_NOSIGNAL == 0 {
                let p = current();
                let cur = p.cur;
                super::signal::send_thread(p, cur, super::signal::SigInfo::new(super::signal::SIGPIPE, super::signal::SI_KERNEL));
            }
            Err(EPIPE)
        }
    }
}

/// Leitura comum a recv/recvfrom/recvmsg/read. Devolve (bytes, tamanho real, origem).
pub fn recv_common(s: &SockRef, nonblock: bool, buf: &mut [u8], flags: u64) -> Result<(u64, u64, Option<Addr>), i64> {
    match net::recv(s, buf, flags & MSG_PEEK != 0)? {
        Recv::Ok(n, real, from) => Ok((n as u64, real as u64, from)),
        Recv::WouldBlock => Err(poll::wait_or_eagain(nonblock || flags & MSG_DONTWAIT != 0)),
    }
}

pub fn sys_sendto(fd: u64, buf: u64, len: u64, flags: u64, a: u64, alen: u64) -> R {
    let p = current();
    let (s, nb) = sock(p, fd)?;
    let to = if a != 0 { Some(read_addr(p, a, alen)?) } else { None };
    let data = ubuf(p, buf, len)?;
    send_common(&s, nb, data, to, flags)
}

pub fn sys_recvfrom(fd: u64, buf: u64, len: u64, flags: u64, a: u64, alenp: u64) -> R {
    let p = current();
    let (s, nb) = sock(p, fd)?;
    let out = ubuf(p, buf, len)?;
    let (n, real, from) = recv_common(&s, nb, out, flags)?;
    let dom = s.borrow().domain;
    write_addr(p, a, alenp, from.as_ref(), dom)?;
    Ok(if flags & MSG_TRUNC != 0 { real } else { n })
}

/// struct msghdr: name, namelen, iov, iovlen, control, controllen, flags.
struct MsgHdr {
    name: u64,
    namelen: u64,
    iov: Vec<(u64, u64)>,
    controllen: u64,
}

fn read_msghdr(p: &mut Process, m: u64) -> Result<MsgHdr, i64> {
    let name = get_u64(p, m)?;
    let namelen = get_u64(p, m + 8)? & 0xffff_ffff;
    let iov = get_u64(p, m + 16)?;
    let iovlen = get_u64(p, m + 24)?;
    let controllen = get_u64(p, m + 40)?;
    if iovlen > 1024 {
        return Err(EINVAL);
    }
    let mut v = Vec::new();
    for i in 0..iovlen {
        v.push((get_u64(p, iov + i * 16)?, get_u64(p, iov + i * 16 + 8)?));
    }
    Ok(MsgHdr { name, namelen, iov: v, controllen })
}

pub fn sys_sendmsg(fd: u64, m: u64, flags: u64) -> R {
    let p = current();
    let (s, nb) = sock(p, fd)?;
    let h = read_msghdr(p, m)?;
    if h.controllen > 0 {
        // Passar descritores (SCM_RIGHTS) entre processos ainda não existe.
        let ctl = get_u64(p, m + 32)?;
        let ty = u32::from_le_bytes(ubuf(p, ctl + 12, 4)?.try_into().unwrap());
        if ty == 1 {
            return Err(net::EOPNOTSUPP);
        }
    }
    let to = if h.name != 0 && h.namelen > 0 { Some(read_addr(p, h.name, h.namelen)?) } else { None };
    let mut data = Vec::new();
    for (b, l) in &h.iov {
        data.extend_from_slice(ubuf(p, *b, *l)?);
    }
    send_common(&s, nb, &data, to, flags)
}

pub fn sys_recvmsg(fd: u64, m: u64, flags: u64) -> R {
    let p = current();
    let (s, nb) = sock(p, fd)?;
    let h = read_msghdr(p, m)?;
    let total: u64 = h.iov.iter().map(|(_, l)| *l).sum();
    let mut tmp = alloc::vec![0u8; total.min(16 * 1024 * 1024) as usize];
    let (n, real, from) = recv_common(&s, nb, &mut tmp, flags)?;
    let mut off = 0usize;
    for (b, l) in &h.iov {
        if off >= n as usize {
            break;
        }
        let k = (*l as usize).min(n as usize - off);
        ubuf(p, *b, k as u64)?.copy_from_slice(&tmp[off..off + k]);
        off += k;
    }
    // nome de quem mandou
    if h.name != 0 {
        let dom = s.borrow().domain;
        let enc = net::encode_addr(from.as_ref(), dom);
        let k = enc.len().min(h.namelen as usize);
        ubuf(p, h.name, k as u64)?.copy_from_slice(&enc[..k]);
        ubuf(p, m + 8, 4)?.copy_from_slice(&(enc.len() as u32).to_le_bytes());
    }
    // sem mensagens de controle; MSG_TRUNC se o datagrama não coube
    ubuf(p, m + 40, 8)?.fill(0);
    let mflags: u32 = if real > n { MSG_TRUNC as u32 } else { 0 };
    ubuf(p, m + 48, 4)?.copy_from_slice(&mflags.to_le_bytes());
    Ok(if flags & MSG_TRUNC != 0 { real } else { n })
}

pub fn sys_shutdown(fd: u64, how: u64) -> R {
    let p = current();
    let (s, _) = sock(p, fd)?;
    net::shutdown(&s, how)?;
    Ok(0)
}

pub fn sys_getsockname(fd: u64, a: u64, lenp: u64) -> R {
    let p = current();
    let (s, _) = sock(p, fd)?;
    let (addr, dom) = {
        let b = s.borrow();
        (b.local.clone(), b.domain)
    };
    write_addr(p, a, lenp, addr.as_ref(), dom)?;
    Ok(0)
}

pub fn sys_getpeername(fd: u64, a: u64, lenp: u64) -> R {
    let p = current();
    let (s, _) = sock(p, fd)?;
    let (addr, dom, conn) = {
        let b = s.borrow();
        (b.peer_addr.clone(), b.domain, b.connected)
    };
    if !conn && addr.is_none() {
        return Err(net::ENOTCONN);
    }
    write_addr(p, a, lenp, addr.as_ref(), dom)?;
    Ok(0)
}

pub fn sys_setsockopt(fd: u64, _level: u64, _name: u64, _val: u64, _len: u64) -> R {
    // SO_REUSEADDR, TCP_NODELAY, SO_KEEPALIVE, buffers...: aceitos (ainda sem efeito).
    let p = current();
    sock(p, fd)?;
    Ok(0)
}

pub fn sys_getsockopt(fd: u64, level: u64, name: u64, val: u64, lenp: u64) -> R {
    let p = current();
    let (s, _) = sock(p, fd)?;
    let (ty, dom, listening) = {
        let b = s.borrow();
        (b.ty, b.domain, b.listening)
    };
    let int = |v: i32| Vec::from(v.to_le_bytes());
    let out: Vec<u8> = if level == 1 {
        match name {
            3 => int(ty as i32),                 // SO_TYPE
            4 => int(s.borrow().error()),        // SO_ERROR
            7 | 8 => int(212992),                // SO_SNDBUF / SO_RCVBUF
            30 => int(listening as i32),         // SO_ACCEPTCONN
            39 => int(dom as i32),               // SO_DOMAIN
            17 => {
                // SO_PEERCRED: pid, uid, gid
                let mut v = Vec::from((p.pid as i32).to_le_bytes());
                v.extend_from_slice(&[0; 8]);
                v
            }
            _ => int(0),
        }
    } else {
        int(0)
    };
    if lenp != 0 {
        let room = u32::from_le_bytes(ubuf(p, lenp, 4)?.try_into().unwrap()) as usize;
        let n = out.len().min(room);
        ubuf(p, val, n as u64)?.copy_from_slice(&out[..n]);
        ubuf(p, lenp, 4)?.copy_from_slice(&(n as u32).to_le_bytes());
    }
    Ok(0)
}

/// sendmmsg: várias mensagens de uma vez (o resolvedor de nomes da glibc manda as
/// perguntas A e AAAA juntas). struct mmsghdr = msghdr (56 bytes) + msg_len + folga.
pub fn sys_sendmmsg(fd: u64, vec: u64, n: u64, flags: u64) -> R {
    let mut sent = 0;
    for i in 0..n.min(1024) {
        let m = vec + i * 64;
        match sys_sendmsg(fd, m, flags) {
            Ok(len) => {
                let p = current();
                ubuf(p, m + 56, 4)?.copy_from_slice(&(len as u32).to_le_bytes());
                sent += 1;
            }
            Err(e) if sent == 0 => return Err(e),
            Err(_) => break,
        }
    }
    Ok(sent)
}

/// recvmmsg: recebe até `n` mensagens; espera só pela primeira.
pub fn sys_recvmmsg(fd: u64, vec: u64, n: u64, flags: u64) -> R {
    let mut got = 0;
    for i in 0..n.min(1024) {
        let m = vec + i * 64;
        let fl = if got > 0 { flags | MSG_DONTWAIT } else { flags };
        match sys_recvmsg(fd, m, fl) {
            Ok(len) => {
                let p = current();
                ubuf(p, m + 56, 4)?.copy_from_slice(&(len as u32).to_le_bytes());
                got += 1;
            }
            Err(e) if got == 0 => return Err(e),
            Err(_) => break,
        }
    }
    Ok(got)
}

/// ioctls de interface de rede (o `ifconfig` e o `ip` usam): lista de interfaces,
/// endereço, máscara, flags, MAC, MTU e índice de `lo` e `eth0`.
pub fn ifreq_ioctl(req: u64, arg: u64) -> R {
    let p = current();
    let info = crate::net::info();
    let sockaddr = |ip: [u8; 4]| {
        let mut v = [0u8; 16];
        v[0..2].copy_from_slice(&net::AF_INET.to_le_bytes());
        v[4..8].copy_from_slice(&ip);
        v
    };
    if req == 0x8912 {
        // SIOCGIFCONF: struct ifconf { int len; char *buf }, cada ifreq tem 40 bytes
        let len = u32::from_le_bytes(ubuf(p, arg, 4)?.try_into().unwrap()) as usize;
        let buf = get_u64(p, arg + 8)?;
        let mut list: Vec<(&str, [u8; 4])> = alloc::vec![("lo", [127, 0, 0, 1])];
        if let Some((ip, _)) = info.as_ref().and_then(|i| i.ip) {
            list.push(("eth0", ip));
        }
        let mut used = 0;
        for (name, ip) in list {
            if used + 40 > len {
                break;
            }
            let e = ubuf(p, buf + used as u64, 40)?;
            e.fill(0);
            e[..name.len()].copy_from_slice(name.as_bytes());
            e[16..32].copy_from_slice(&sockaddr(ip));
            used += 40;
        }
        ubuf(p, arg, 4)?.copy_from_slice(&(used as u32).to_le_bytes());
        return Ok(0);
    }
    let r = ubuf(p, arg, 40)?;
    let end = r[..16].iter().position(|&b| b == 0).unwrap_or(16);
    let name = String::from_utf8_lossy(&r[..end]).into_owned();
    let (ip, plen, mac, up, index, mtu, lo) = match name.as_str() {
        "lo" => ([127, 0, 0, 1], 8u8, [0u8; 6], true, 1, 65536, true),
        "eth0" => match &info {
            Some(i) => {
                let (ip, pl) = i.ip.unwrap_or(([0; 4], 0));
                (ip, pl, i.mac, i.link, 2, 1500, false)
            }
            None => return Err(19), // ENODEV
        },
        _ => return Err(19),
    };
    let mask: u32 = if plen == 0 { 0 } else { u32::MAX << (32 - plen as u32) };
    let out = &mut r[16..40];
    out.fill(0);
    match req {
        0x8913 => {
            // SIOCGIFFLAGS: UP | RUNNING (+ LOOPBACK ou BROADCAST|MULTICAST)
            let mut fl: u16 = if up { 0x1 | 0x40 } else { 0 };
            fl |= if lo { 0x8 } else { 0x2 | 0x1000 };
            out[0..2].copy_from_slice(&fl.to_le_bytes());
        }
        0x8915 => out[..16].copy_from_slice(&sockaddr(ip)), // SIOCGIFADDR
        0x891b => out[..16].copy_from_slice(&sockaddr(mask.to_be_bytes())), // SIOCGIFNETMASK
        0x8919 => {
            // SIOCGIFBRDADDR
            let b = (u32::from_be_bytes(ip) | !mask).to_be_bytes();
            out[..16].copy_from_slice(&sockaddr(if lo { [0; 4] } else { b }));
        }
        0x8927 => {
            // SIOCGIFHWADDR
            out[0..2].copy_from_slice(&(if lo { 772u16 } else { 1u16 }).to_le_bytes());
            out[2..8].copy_from_slice(&mac);
        }
        0x8921 => out[0..4].copy_from_slice(&(mtu as u32).to_le_bytes()), // SIOCGIFMTU
        0x8933 => out[0..4].copy_from_slice(&(index as u32).to_le_bytes()), // SIOCGIFINDEX
        0x8917 | 0x8925 => out[..16].copy_from_slice(&sockaddr([0; 4])), // DSTADDR / MAP
        0x8942 => out[0..4].copy_from_slice(&1000u32.to_le_bytes()),       // SIOCGIFTXQLEN
        _ => return Err(net::EOPNOTSUPP),
    }
    Ok(0)
}

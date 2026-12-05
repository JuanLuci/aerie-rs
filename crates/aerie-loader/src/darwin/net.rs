//! Sockets: addresses, options, message headers, name lookup, and kqueue
//! (built on epoll).
//!
//! What differs from the host:
//! - `sockaddr` starts with a length byte and a family byte (the host has a
//!   16-bit family), AF_INET6 is 30 (host 10), and `sockaddr_un` holds 104
//!   path bytes (host 108).
//! - `msghdr` uses 32-bit lengths (48 bytes; host 56), and `cmsghdr` is 12
//!   bytes aligned to 4 (host 16, aligned to 8).
//! - `addrinfo` keeps `ai_canonname` before `ai_addr`; AI_*, NI_* and EAI_*
//!   numbers differ.
//! - Socket levels, option names and MSG_* flags differ.
//! - Darwin has kqueue where the host has epoll.

use std::collections::{HashMap, VecDeque};
use std::ffi::{c_char, c_int, c_void};
use std::sync::Mutex;

use libc as h;

use super::errno;

const D_AF_UNIX: u8 = 1;
const D_AF_INET: u8 = 2;
const D_AF_INET6: u8 = 30;

fn family_to_host(f: c_int) -> c_int {
    match f as u8 {
        D_AF_INET6 => h::AF_INET6,
        _ => f,
    }
}

fn family_to_darwin(f: c_int) -> c_int {
    if f == h::AF_INET6 {
        D_AF_INET6 as c_int
    } else {
        f
    }
}

/// A Darwin address as the host's: the bytes and their length. None for a
/// family this does not know.
pub unsafe fn addr_to_host(p: *const u8, len: u32) -> Option<(h::sockaddr_storage, h::socklen_t)> {
    if p.is_null() || len < 2 {
        return None;
    }
    let d = unsafe { std::slice::from_raw_parts(p, len as usize) };
    let mut s: h::sockaddr_storage = unsafe { std::mem::zeroed() };
    let out =
        unsafe { std::slice::from_raw_parts_mut(&mut s as *mut _ as *mut u8, size_of_val(&s)) };
    let n = match d[1] {
        D_AF_INET => {
            let n = 16.min(d.len());
            out[..n].copy_from_slice(&d[..n]);
            out[..2].copy_from_slice(&(h::AF_INET as u16).to_ne_bytes());
            16
        }
        D_AF_INET6 => {
            let n = 28.min(d.len());
            out[..n].copy_from_slice(&d[..n]);
            out[..2].copy_from_slice(&(h::AF_INET6 as u16).to_ne_bytes());
            28
        }
        D_AF_UNIX => {
            let path = &d[2..];
            let path = &path[..path.len().min(107)];
            out[2..2 + path.len()].copy_from_slice(path);
            out[..2].copy_from_slice(&(h::AF_UNIX as u16).to_ne_bytes());
            2 + path.len()
        }
        0 => {
            out[..2].copy_from_slice(&0u16.to_ne_bytes());
            16
        }
        _ => return None,
    };
    Some((s, n as h::socklen_t))
}

/// Writes host address `s` (`len` bytes) in Darwin form to `out`, which
/// has room for `*cap` bytes; `*cap` becomes the full length.
pub unsafe fn addr_to_darwin(s: *const u8, len: h::socklen_t, out: *mut u8, cap: *mut u32) {
    if out.is_null() || cap.is_null() || len < 2 {
        return;
    }
    let src = unsafe { std::slice::from_raw_parts(s, len as usize) };
    let fam = u16::from_ne_bytes([src[0], src[1]]) as c_int;
    let mut d = src.to_vec();
    match fam {
        h::AF_INET => {
            d.resize(16, 0);
            d[1] = D_AF_INET;
        }
        h::AF_INET6 => {
            d.resize(28, 0);
            d[1] = D_AF_INET6;
        }
        h::AF_UNIX => {
            d[1] = D_AF_UNIX;
            d.truncate(106);
        }
        _ => d[1] = fam as u8,
    }
    d[0] = d.len() as u8;
    let room = unsafe { *cap } as usize;
    let n = room.min(d.len());
    unsafe {
        std::ptr::copy_nonoverlapping(d.as_ptr(), out, n);
        *cap = d.len() as u32;
    }
}

// ---- options --------------------------------------------------------------

const D_SOL_SOCKET: c_int = 0xffff;
const D_SO_NOSIGPIPE: c_int = 0x1022;
const D_SO_NREAD: c_int = 0x1020;
const D_IP_DONTFRAG: c_int = 28;

/// (Darwin level, Darwin name) → host (level, name).
fn option_to_host(level: c_int, name: c_int) -> Option<(c_int, c_int)> {
    Some(match level {
        D_SOL_SOCKET => (
            h::SOL_SOCKET,
            match name {
                0x1 => h::SO_DEBUG,
                0x2 => h::SO_ACCEPTCONN,
                0x4 => h::SO_REUSEADDR,
                0x8 => h::SO_KEEPALIVE,
                0x10 => h::SO_DONTROUTE,
                0x20 => h::SO_BROADCAST,
                0x80 | 0x1080 => h::SO_LINGER,
                0x100 => h::SO_OOBINLINE,
                0x200 => h::SO_REUSEPORT,
                0x1001 => h::SO_SNDBUF,
                0x1002 => h::SO_RCVBUF,
                0x1003 => h::SO_SNDLOWAT,
                0x1004 => h::SO_RCVLOWAT,
                0x1005 => h::SO_SNDTIMEO,
                0x1006 => h::SO_RCVTIMEO,
                0x1007 => h::SO_ERROR,
                0x1008 => h::SO_TYPE,
                _ => return None,
            },
        ),
        h::IPPROTO_TCP => (
            level,
            match name {
                0x1 => h::TCP_NODELAY,
                0x2 => h::TCP_MAXSEG,
                0x10 => h::TCP_KEEPIDLE,
                0x101 => h::TCP_KEEPINTVL,
                0x102 => h::TCP_KEEPCNT,
                0x105 => h::TCP_FASTOPEN,
                _ => return None,
            },
        ),
        h::IPPROTO_IP => (
            level,
            match name {
                1 => h::IP_OPTIONS,
                2 => h::IP_HDRINCL,
                3 => h::IP_TOS,
                4 => h::IP_TTL,
                9 => h::IP_MULTICAST_IF,
                10 => h::IP_MULTICAST_TTL,
                11 => h::IP_MULTICAST_LOOP,
                12 => h::IP_ADD_MEMBERSHIP,
                13 => h::IP_DROP_MEMBERSHIP,
                26 => h::IP_PKTINFO,
                _ => return None,
            },
        ),
        h::IPPROTO_IPV6 => (
            level,
            match name {
                4 => h::IPV6_UNICAST_HOPS,
                9 => h::IPV6_MULTICAST_IF,
                10 => h::IPV6_MULTICAST_HOPS,
                11 => h::IPV6_MULTICAST_LOOP,
                12 => h::IPV6_ADD_MEMBERSHIP,
                13 => h::IPV6_DROP_MEMBERSHIP,
                27 => h::IPV6_V6ONLY,
                36 => h::IPV6_TCLASS,
                46 => h::IPV6_PKTINFO,
                61 => h::IPV6_RECVPKTINFO,
                62 => h::IPV6_DONTFRAG,
                _ => return None,
            },
        ),
        _ => return None,
    })
}

/// Host (level, name) of a control message → Darwin's.
fn cmsg_to_darwin(level: c_int, ty: c_int) -> (c_int, c_int) {
    match (level, ty) {
        (h::SOL_SOCKET, t) => (D_SOL_SOCKET, t),
        (h::IPPROTO_IP, h::IP_PKTINFO) => (level, 26),
        (h::IPPROTO_IP, h::IP_TOS) => (level, 3),
        (h::IPPROTO_IP, h::IP_TTL) => (level, 4),
        (h::IPPROTO_IPV6, h::IPV6_PKTINFO) => (level, 46),
        (h::IPPROTO_IPV6, h::IPV6_TCLASS) => (level, 36),
        (h::IPPROTO_IPV6, h::IPV6_HOPLIMIT) => (level, 47),
        other => other,
    }
}

fn cmsg_to_host(level: c_int, ty: c_int) -> (c_int, c_int) {
    if level == D_SOL_SOCKET {
        return (h::SOL_SOCKET, ty);
    }
    option_to_host(level, ty).unwrap_or((level, ty))
}

extern "C" fn setsockopt(fd: c_int, level: c_int, name: c_int, v: *const c_void, n: u32) -> c_int {
    if level == D_SOL_SOCKET && name == D_SO_NOSIGPIPE {
        // Every send here passes MSG_NOSIGNAL instead.
        return 0;
    }
    if level == h::IPPROTO_IP && name == D_IP_DONTFRAG {
        let on = !v.is_null() && n >= 4 && unsafe { *(v as *const c_int) } != 0;
        let mode: c_int = if on {
            h::IP_PMTUDISC_DO
        } else {
            h::IP_PMTUDISC_DONT
        };
        return checked(unsafe {
            h::setsockopt(
                fd,
                h::IPPROTO_IP,
                h::IP_MTU_DISCOVER,
                &mode as *const _ as *const c_void,
                4,
            )
        });
    }
    let Some((l, o)) = option_to_host(level, name) else {
        trace_option("setsockopt", level, name);
        return errno::fail(42); // ENOPROTOOPT
    };
    checked(unsafe { h::setsockopt(fd, l, o, v, n) })
}

extern "C" fn getsockopt(
    fd: c_int,
    level: c_int,
    name: c_int,
    v: *mut c_void,
    n: *mut u32,
) -> c_int {
    if level == D_SOL_SOCKET && (name == D_SO_NOSIGPIPE || name == D_SO_NREAD) {
        let value: c_int = if name == D_SO_NOSIGPIPE {
            1
        } else {
            let mut avail: c_int = 0;
            if unsafe { h::ioctl(fd, h::FIONREAD, &mut avail) } < 0 {
                errno::sync();
                return -1;
            }
            avail
        };
        unsafe {
            *(v as *mut c_int) = value;
            *n = 4;
        }
        return 0;
    }
    let Some((l, o)) = option_to_host(level, name) else {
        trace_option("getsockopt", level, name);
        return errno::fail(42);
    };
    let r = checked(unsafe { h::getsockopt(fd, l, o, v, n) });
    if r == 0 && l == h::SOL_SOCKET && o == h::SO_ERROR && !v.is_null() {
        unsafe {
            let e = v as *mut c_int;
            *e = errno::to_darwin(*e);
        }
    }
    r
}

fn trace_option(what: &str, level: c_int, name: c_int) {
    if std::env::var_os("AERIE_TRACE").is_some() {
        eprintln!("aerie-loader: {what} level {level:#x} option {name:#x} has no host equivalent");
    }
}

fn checked(r: c_int) -> c_int {
    if r < 0 {
        errno::sync();
    }
    r
}

fn checked_size(r: isize) -> isize {
    if r < 0 {
        errno::sync();
    }
    r
}

// ---- MSG_* flags ----------------------------------------------------------

const MSG_FLAGS: [(c_int, c_int); 8] = [
    (0x1, h::MSG_OOB),
    (0x2, h::MSG_PEEK),
    (0x4, h::MSG_DONTROUTE),
    (0x8, h::MSG_EOR),
    (0x10, h::MSG_TRUNC),
    (0x20, h::MSG_CTRUNC),
    (0x40, h::MSG_WAITALL),
    (0x80, h::MSG_DONTWAIT),
];

fn msg_flags_to_host(d: c_int) -> c_int {
    MSG_FLAGS
        .iter()
        .filter(|(dv, _)| d & dv != 0)
        .fold(0, |a, (_, hv)| a | hv)
}

fn msg_flags_to_darwin(hf: c_int) -> c_int {
    MSG_FLAGS
        .iter()
        .filter(|(_, hv)| hf & hv != 0)
        .fold(0, |a, (dv, _)| a | dv)
}

// ---- calls ----------------------------------------------------------------

/// `AERIE_NET=1`: one line for each socket made, bound, connected and for
/// the first sends of each socket (where the client's networking stops).
fn trace() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("AERIE_NET").is_some_and(|v| v != "0"))
}

fn show(a: *const u8, n: u32) -> String {
    match unsafe { addr_to_host(a, n) } {
        Some((s, _)) => match s.ss_family as i32 {
            h::AF_INET => {
                let v = unsafe { &*(&s as *const _ as *const h::sockaddr_in) };
                let ip = std::net::Ipv4Addr::from(u32::from_be(v.sin_addr.s_addr));
                format!("{ip}:{}", u16::from_be(v.sin_port))
            }
            h::AF_INET6 => {
                let v = unsafe { &*(&s as *const _ as *const h::sockaddr_in6) };
                let ip = std::net::Ipv6Addr::from(v.sin6_addr.s6_addr);
                format!("[{ip}]:{}", u16::from_be(v.sin6_port))
            }
            f => format!("family {f}"),
        },
        None => "?".into(),
    }
}

extern "C" fn socket(domain: c_int, ty: c_int, proto: c_int) -> c_int {
    let r = checked(unsafe { h::socket(family_to_host(domain), ty, proto) });
    if trace() {
        eprintln!("aerie-net: socket(domain {domain}, type {ty}, proto {proto}) = {r}");
    }
    r
}

extern "C" fn bind(fd: c_int, a: *const u8, n: u32) -> c_int {
    let r = match unsafe { addr_to_host(a, n) } {
        Some((s, l)) => checked(unsafe { h::bind(fd, &s as *const _ as *const h::sockaddr, l) }),
        None => errno::fail(47), // EAFNOSUPPORT
    };
    if trace() {
        eprintln!("aerie-net: bind({fd}, {}) = {r}", show(a, n));
    }
    r
}

extern "C" fn connect(fd: c_int, a: *const u8, n: u32) -> c_int {
    let r = match unsafe { addr_to_host(a, n) } {
        Some((s, l)) => checked(unsafe { h::connect(fd, &s as *const _ as *const h::sockaddr, l) }),
        None => errno::fail(47),
    };
    if trace() {
        eprintln!("aerie-net: connect({fd}, {}) = {r} errno {}", show(a, n), unsafe { *errno::host() });
    }
    r
}

extern "C" fn listen(fd: c_int, backlog: c_int) -> c_int {
    checked(unsafe { h::listen(fd, backlog) })
}

extern "C" fn accept(fd: c_int, a: *mut u8, n: *mut u32) -> c_int {
    let mut s: h::sockaddr_storage = unsafe { std::mem::zeroed() };
    let mut l = size_of_val(&s) as h::socklen_t;
    let r = checked(unsafe { h::accept(fd, &mut s as *mut _ as *mut h::sockaddr, &mut l) });
    if r >= 0 {
        unsafe { addr_to_darwin(&s as *const _ as *const u8, l, a, n) };
    }
    r
}

type NameFn = unsafe extern "C" fn(c_int, *mut h::sockaddr, *mut h::socklen_t) -> c_int;

fn name_of(f: NameFn, fd: c_int, a: *mut u8, n: *mut u32) -> c_int {
    let mut s: h::sockaddr_storage = unsafe { std::mem::zeroed() };
    let mut l = size_of_val(&s) as h::socklen_t;
    let r = checked(unsafe { f(fd, &mut s as *mut _ as *mut h::sockaddr, &mut l) });
    if r == 0 {
        unsafe { addr_to_darwin(&s as *const _ as *const u8, l, a, n) };
    }
    r
}

extern "C" fn getsockname(fd: c_int, a: *mut u8, n: *mut u32) -> c_int {
    name_of(h::getsockname, fd, a, n)
}

extern "C" fn getpeername(fd: c_int, a: *mut u8, n: *mut u32) -> c_int {
    name_of(h::getpeername, fd, a, n)
}

extern "C" fn send(fd: c_int, b: *const c_void, n: usize, flags: c_int) -> isize {
    checked_size(unsafe { h::send(fd, b, n, msg_flags_to_host(flags) | h::MSG_NOSIGNAL) })
}

extern "C" fn recv(fd: c_int, b: *mut c_void, n: usize, flags: c_int) -> isize {
    checked_size(unsafe { h::recv(fd, b, n, msg_flags_to_host(flags)) })
}

extern "C" fn sendto(
    fd: c_int,
    b: *const c_void,
    n: usize,
    flags: c_int,
    a: *const u8,
    an: u32,
) -> isize {
    let f = msg_flags_to_host(flags) | h::MSG_NOSIGNAL;
    if trace() && !a.is_null() {
        eprintln!("aerie-net: sendto({fd}, {n} bytes, {})", show(a, an));
    }
    if a.is_null() {
        return checked_size(unsafe { h::sendto(fd, b, n, f, std::ptr::null(), 0) });
    }
    match unsafe { addr_to_host(a, an) } {
        Some((s, l)) => {
            checked_size(unsafe { h::sendto(fd, b, n, f, &s as *const _ as *const h::sockaddr, l) })
        }
        None => errno::fail(47) as isize,
    }
}

extern "C" fn recvfrom(
    fd: c_int,
    b: *mut c_void,
    n: usize,
    flags: c_int,
    a: *mut u8,
    an: *mut u32,
) -> isize {
    let mut s: h::sockaddr_storage = unsafe { std::mem::zeroed() };
    let mut l = size_of_val(&s) as h::socklen_t;
    let r = checked_size(unsafe {
        h::recvfrom(
            fd,
            b,
            n,
            msg_flags_to_host(flags),
            &mut s as *mut _ as *mut h::sockaddr,
            &mut l,
        )
    });
    if r >= 0 && !a.is_null() {
        unsafe { addr_to_darwin(&s as *const _ as *const u8, l, a, an) };
    }
    r
}

/// Darwin's `msghdr`.
#[repr(C)]
struct DarwinMsg {
    name: *mut u8,
    namelen: u32,
    iov: *mut h::iovec,
    iovlen: c_int,
    control: *mut u8,
    controllen: u32,
    flags: c_int,
}

const D_CMSG_HEADER: usize = 12;

fn d_align(n: usize) -> usize {
    (n + 3) & !3
}

/// Darwin control messages → host ones.
unsafe fn control_to_host(p: *const u8, n: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut at = 0;
    while at + D_CMSG_HEADER <= n {
        let rd = |o: usize| unsafe { (p.add(at + o) as *const u32).read_unaligned() };
        let len = rd(0) as usize;
        if len < D_CMSG_HEADER || at + len > n {
            break;
        }
        let (level, ty) = cmsg_to_host(rd(4) as c_int, rd(8) as c_int);
        let data =
            unsafe { std::slice::from_raw_parts(p.add(at + D_CMSG_HEADER), len - D_CMSG_HEADER) };
        let hlen = unsafe { h::CMSG_LEN(data.len() as u32) } as usize;
        let space = unsafe { h::CMSG_SPACE(data.len() as u32) } as usize;
        let start = out.len();
        out.resize(start + space, 0);
        out[start..start + 8].copy_from_slice(&(hlen as u64).to_ne_bytes());
        out[start + 8..start + 12].copy_from_slice(&level.to_ne_bytes());
        out[start + 12..start + 16].copy_from_slice(&ty.to_ne_bytes());
        out[start + 16..start + 16 + data.len()].copy_from_slice(data);
        at += d_align(len);
    }
    out
}

/// Host control messages → Darwin ones, into `out` (room `cap`); the
/// length written, and whether some did not fit.
unsafe fn control_to_darwin(src: &[u8], out: *mut u8, cap: usize) -> (usize, bool) {
    let mut at = 0;
    let mut wrote = 0;
    let mut cut = false;
    while at + 16 <= src.len() {
        let len = u64::from_ne_bytes(src[at..at + 8].try_into().unwrap()) as usize;
        if len < 16 || at + len > src.len() {
            break;
        }
        let level = c_int::from_ne_bytes(src[at + 8..at + 12].try_into().unwrap());
        let ty = c_int::from_ne_bytes(src[at + 12..at + 16].try_into().unwrap());
        let data = &src[at + 16..at + len];
        let dlen = D_CMSG_HEADER + data.len();
        if wrote + dlen > cap {
            cut = true;
            break;
        }
        let (dl, dt) = cmsg_to_darwin(level, ty);
        unsafe {
            let o = out.add(wrote);
            (o as *mut u32).write_unaligned(dlen as u32);
            (o.add(4) as *mut i32).write_unaligned(dl);
            (o.add(8) as *mut i32).write_unaligned(dt);
            std::ptr::copy_nonoverlapping(data.as_ptr(), o.add(D_CMSG_HEADER), data.len());
        }
        wrote += d_align(dlen).min(cap - wrote);
        at += unsafe { h::CMSG_SPACE(data.len() as u32) } as usize;
    }
    (wrote, cut)
}

extern "C" fn sendmsg(fd: c_int, m: *const DarwinMsg, flags: c_int) -> isize {
    let m = unsafe { &*m };
    let mut addr: Option<(h::sockaddr_storage, h::socklen_t)> = None;
    if !m.name.is_null() && m.namelen > 0 {
        match unsafe { addr_to_host(m.name, m.namelen) } {
            Some(a) => addr = Some(a),
            None => return errno::fail(47) as isize,
        }
    }
    let mut control = if m.control.is_null() || m.controllen == 0 {
        Vec::new()
    } else {
        unsafe { control_to_host(m.control, m.controllen as usize) }
    };
    let mut hm: h::msghdr = unsafe { std::mem::zeroed() };
    if let Some((s, l)) = addr.as_mut() {
        hm.msg_name = s as *mut _ as *mut c_void;
        hm.msg_namelen = *l;
    }
    hm.msg_iov = m.iov;
    hm.msg_iovlen = m.iovlen.max(0) as _;
    if !control.is_empty() {
        hm.msg_control = control.as_mut_ptr() as *mut c_void;
        hm.msg_controllen = control.len() as _;
    }
    let r = checked_size(unsafe { h::sendmsg(fd, &hm, msg_flags_to_host(flags) | h::MSG_NOSIGNAL) });
    if trace() {
        let to = if m.name.is_null() { "-".into() } else { show(m.name, m.namelen) };
        eprintln!("aerie-net: sendmsg({fd}, to {to}) = {r}");
    }
    r
}

extern "C" fn recvmsg(fd: c_int, m: *mut DarwinMsg, flags: c_int) -> isize {
    let m = unsafe { &mut *m };
    let mut s: h::sockaddr_storage = unsafe { std::mem::zeroed() };
    // Host control messages are bigger; give them twice the room.
    let mut control = vec![
        0u8;
        if m.control.is_null() {
            0
        } else {
            m.controllen as usize * 2 + 64
        }
    ];
    let mut hm: h::msghdr = unsafe { std::mem::zeroed() };
    if !m.name.is_null() {
        hm.msg_name = &mut s as *mut _ as *mut c_void;
        hm.msg_namelen = size_of_val(&s) as _;
    }
    hm.msg_iov = m.iov;
    hm.msg_iovlen = m.iovlen.max(0) as _;
    if !control.is_empty() {
        hm.msg_control = control.as_mut_ptr() as *mut c_void;
        hm.msg_controllen = control.len() as _;
    }
    let r = checked_size(unsafe { h::recvmsg(fd, &mut hm, msg_flags_to_host(flags)) });
    if r < 0 {
        return r;
    }
    if !m.name.is_null() {
        let room = m.namelen;
        let mut cap = room;
        unsafe {
            addr_to_darwin(
                &s as *const _ as *const u8,
                hm.msg_namelen,
                m.name,
                &mut cap,
            )
        };
        m.namelen = cap.min(room);
    }
    let mut out_flags = msg_flags_to_darwin(hm.msg_flags);
    if !m.control.is_null() {
        let (n, cut) = unsafe {
            control_to_darwin(
                &control[..hm.msg_controllen as usize],
                m.control,
                m.controllen as usize,
            )
        };
        m.controllen = n as u32;
        if cut {
            out_flags |= 0x20; // MSG_CTRUNC
        }
    }
    m.flags = out_flags;
    r
}

/// `connectx`: a connect that may carry the first data. The data is sent
/// once the connection is up; while it is still being made, none is.
#[repr(C)]
struct Endpoints {
    srcif: u32,
    srcaddr: *const u8,
    srcaddrlen: u32,
    dstaddr: *const u8,
    dstaddrlen: u32,
}

#[allow(clippy::too_many_arguments)]
extern "C" fn connectx(
    fd: c_int,
    ep: *const Endpoints,
    _assoc: u32,
    _flags: u32,
    iov: *const h::iovec,
    iovcnt: u32,
    len: *mut usize,
    _connid: *mut u32,
) -> c_int {
    let ep = unsafe { &*ep };
    if !ep.srcaddr.is_null() && bind(fd, ep.srcaddr, ep.srcaddrlen) < 0 {
        return -1;
    }
    if !len.is_null() {
        unsafe { *len = 0 };
    }
    let r = connect(fd, ep.dstaddr, ep.dstaddrlen);
    if r < 0 || iov.is_null() || iovcnt == 0 {
        return r;
    }
    let mut hm: h::msghdr = unsafe { std::mem::zeroed() };
    hm.msg_iov = iov as *mut h::iovec;
    hm.msg_iovlen = iovcnt as _;
    let sent = checked_size(unsafe { h::sendmsg(fd, &hm, h::MSG_NOSIGNAL) });
    if sent < 0 {
        return -1;
    }
    if !len.is_null() {
        unsafe { *len = sent as usize };
    }
    0
}

extern "C" fn disconnectx(fd: c_int, _assoc: u32, _connid: u32) -> c_int {
    // Connecting to AF_UNSPEC dissolves the association on the host.
    let mut s: h::sockaddr = unsafe { std::mem::zeroed() };
    s.sa_family = h::AF_UNSPEC as h::sa_family_t;
    checked(unsafe { h::connect(fd, &s, size_of::<h::sockaddr>() as h::socklen_t) })
}

// ---- name lookup ----------------------------------------------------------

const AI_FLAGS: [(c_int, c_int); 7] = [
    (0x1, h::AI_PASSIVE),
    (0x2, h::AI_CANONNAME),
    (0x4, h::AI_NUMERICHOST),
    (0x100, h::AI_ALL),
    (0x400, h::AI_ADDRCONFIG),
    (0x800, h::AI_V4MAPPED),
    (0x1000, h::AI_NUMERICSERV),
];

const NI_FLAGS: [(c_int, c_int); 5] = [
    (0x1, h::NI_NOFQDN),
    (0x2, h::NI_NUMERICHOST),
    (0x4, h::NI_NAMEREQD),
    (0x8, h::NI_NUMERICSERV),
    (0x10, h::NI_DGRAM),
];

fn flags(table: &[(c_int, c_int)], d: c_int) -> c_int {
    table
        .iter()
        .filter(|(dv, _)| d & dv != 0)
        .fold(0, |a, (_, hv)| a | hv)
}

/// (Darwin, host) EAI_* codes.
const EAI: [(c_int, c_int); 11] = [
    (2, h::EAI_AGAIN),
    (3, h::EAI_BADFLAGS),
    (4, h::EAI_FAIL),
    (5, h::EAI_FAMILY),
    (6, h::EAI_MEMORY),
    (7, h::EAI_NODATA),
    (8, h::EAI_NONAME),
    (9, h::EAI_SERVICE),
    (10, h::EAI_SOCKTYPE),
    (11, h::EAI_SYSTEM),
    (14, h::EAI_OVERFLOW),
];

fn eai_to_darwin(e: c_int) -> c_int {
    if e == h::EAI_SYSTEM {
        errno::sync();
    }
    EAI.iter()
        .find(|(_, hv)| *hv == e)
        .map_or(if e == 0 { 0 } else { 4 }, |(d, _)| *d)
}

/// Darwin's `addrinfo`.
#[repr(C)]
struct DarwinAddrinfo {
    flags: c_int,
    family: c_int,
    socktype: c_int,
    protocol: c_int,
    addrlen: u32,
    canonname: *mut c_char,
    addr: *mut u8,
    next: *mut DarwinAddrinfo,
}

extern "C" fn getaddrinfo(
    node: *const c_char,
    service: *const c_char,
    hints: *const DarwinAddrinfo,
    res: *mut *mut DarwinAddrinfo,
) -> c_int {
    let mut hh: h::addrinfo = unsafe { std::mem::zeroed() };
    let hp = if hints.is_null() {
        std::ptr::null()
    } else {
        let d = unsafe { &*hints };
        hh.ai_flags = flags(&AI_FLAGS, d.flags);
        hh.ai_family = family_to_host(d.family);
        hh.ai_socktype = d.socktype;
        hh.ai_protocol = d.protocol;
        &hh as *const h::addrinfo
    };
    let mut list: *mut h::addrinfo = std::ptr::null_mut();
    let r = unsafe { h::getaddrinfo(node, service, hp, &mut list) };
    if r != 0 {
        return eai_to_darwin(r);
    }
    // Each Darwin node is one malloc block: the node, its address, then
    // its canonical name.
    let mut head: *mut DarwinAddrinfo = std::ptr::null_mut();
    let mut tail: *mut *mut DarwinAddrinfo = &mut head;
    let mut at = list;
    while !at.is_null() {
        let a = unsafe { &*at };
        let canon = if a.ai_canonname.is_null() {
            None
        } else {
            Some(
                unsafe { std::ffi::CStr::from_ptr(a.ai_canonname) }
                    .to_bytes_with_nul()
                    .to_vec(),
            )
        };
        let node_size = size_of::<DarwinAddrinfo>();
        let size = node_size + 128 + canon.as_ref().map_or(0, |c| c.len());
        let block = unsafe { h::calloc(1, size) } as *mut u8;
        if block.is_null() {
            unsafe { h::freeaddrinfo(list) };
            freeaddrinfo(head);
            return 6;
        }
        let d = block as *mut DarwinAddrinfo;
        let addr = unsafe { block.add(node_size) };
        let mut cap = 128u32;
        if !a.ai_addr.is_null() {
            unsafe { addr_to_darwin(a.ai_addr as *const u8, a.ai_addrlen, addr, &mut cap) };
        } else {
            cap = 0;
        }
        unsafe {
            (*d).flags = a.ai_flags;
            (*d).family = family_to_darwin(a.ai_family);
            (*d).socktype = a.ai_socktype;
            (*d).protocol = a.ai_protocol;
            (*d).addrlen = cap;
            (*d).addr = if cap == 0 { std::ptr::null_mut() } else { addr };
            if let Some(c) = &canon {
                let p = block.add(node_size + 128);
                std::ptr::copy_nonoverlapping(c.as_ptr(), p, c.len());
                (*d).canonname = p as *mut c_char;
            }
            *tail = d;
            tail = &mut (*d).next;
        }
        at = a.ai_next;
    }
    unsafe {
        h::freeaddrinfo(list);
        *res = head;
    }
    0
}

extern "C" fn freeaddrinfo(mut a: *mut DarwinAddrinfo) {
    while !a.is_null() {
        let next = unsafe { (*a).next };
        unsafe { h::free(a as *mut c_void) };
        a = next;
    }
}

extern "C" fn gai_strerror(e: c_int) -> *const c_char {
    let hv = EAI
        .iter()
        .find(|(d, _)| *d == e)
        .map_or(h::EAI_FAIL, |(_, hv)| *hv);
    unsafe { h::gai_strerror(hv) }
}

extern "C" fn getnameinfo(
    a: *const u8,
    n: u32,
    host: *mut c_char,
    hostlen: u32,
    serv: *mut c_char,
    servlen: u32,
    fl: c_int,
) -> c_int {
    let Some((s, l)) = (unsafe { addr_to_host(a, n) }) else {
        return 5; // EAI_FAMILY
    };
    let r = unsafe {
        h::getnameinfo(
            &s as *const _ as *const h::sockaddr,
            l,
            host,
            hostlen as _,
            serv,
            servlen as _,
            flags(&NI_FLAGS, fl),
        )
    };
    eai_to_darwin(r)
}

// ---- kqueue ---------------------------------------------------------------

/// Darwin's `struct kevent`.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct Kevent {
    pub ident: u64,
    pub filter: i16,
    pub flags: u16,
    pub fflags: u32,
    pub data: i64,
    pub udata: u64,
}

const EVFILT_READ: i16 = -1;
const EVFILT_WRITE: i16 = -2;
const EV_ADD: u16 = 0x1;
const EV_DELETE: u16 = 0x2;
const EV_ENABLE: u16 = 0x4;
const EV_DISABLE: u16 = 0x8;
const EV_ONESHOT: u16 = 0x10;
const EV_CLEAR: u16 = 0x20;
const EV_RECEIPT: u16 = 0x40;
const EV_ERROR: u16 = 0x4000;
const EV_EOF: u16 = 0x8000;

#[derive(Clone, Copy)]
struct Filter {
    udata: u64,
    flags: u16,
    enabled: bool,
}

#[derive(Default)]
struct Queue {
    /// Per descriptor: its read and write filters.
    fds: HashMap<c_int, [Option<Filter>; 2]>,
    /// Events that did not fit in the caller's list last time.
    pending: VecDeque<Kevent>,
}

static QUEUES: Mutex<Option<HashMap<c_int, Queue>>> = Mutex::new(None);

fn with_queue<R>(kq: c_int, f: impl FnOnce(&mut Queue) -> R) -> R {
    let mut g = QUEUES.lock().unwrap();
    f(g.get_or_insert_with(HashMap::new).entry(kq).or_default())
}

extern "C" fn kqueue() -> c_int {
    let kq = checked(unsafe { h::epoll_create1(h::EPOLL_CLOEXEC) });
    if kq >= 0 {
        // A new queue on a reused number starts empty.
        QUEUES
            .lock()
            .unwrap()
            .get_or_insert_with(HashMap::new)
            .insert(kq, Queue::default());
    }
    kq
}

/// The epoll registration descriptor `fd` needs for its filters (None:
/// none at all).
fn interest(filters: &[Option<Filter>; 2]) -> Option<u32> {
    let mut ev = 0u32;
    let mut any = false;
    for (i, f) in filters.iter().enumerate() {
        if let Some(f) = f.filter(|f| f.enabled) {
            any = true;
            ev |= if i == 0 {
                (h::EPOLLIN | h::EPOLLRDHUP) as u32
            } else {
                h::EPOLLOUT as u32
            };
            if f.flags & EV_CLEAR != 0 {
                ev |= h::EPOLLET as u32;
            }
            if f.flags & EV_ONESHOT != 0 {
                ev |= h::EPOLLONESHOT as u32;
            }
        }
    }
    any.then_some(ev)
}

fn apply(kq: c_int, fd: c_int, want: Option<u32>, had: bool) -> c_int {
    let mut ev = h::epoll_event {
        events: want.unwrap_or(0),
        u64: fd as u64,
    };
    let r = unsafe {
        match (want.is_some(), had) {
            (true, true) => {
                let r = h::epoll_ctl(kq, h::EPOLL_CTL_MOD, fd, &mut ev);
                // The descriptor was closed and its number reused.
                if r < 0 && *errno::host() == h::ENOENT {
                    h::epoll_ctl(kq, h::EPOLL_CTL_ADD, fd, &mut ev)
                } else {
                    r
                }
            }
            (true, false) => {
                let r = h::epoll_ctl(kq, h::EPOLL_CTL_ADD, fd, &mut ev);
                if r < 0 && *errno::host() == h::EEXIST {
                    h::epoll_ctl(kq, h::EPOLL_CTL_MOD, fd, &mut ev)
                } else {
                    r
                }
            }
            (false, true) => {
                let r = h::epoll_ctl(kq, h::EPOLL_CTL_DEL, fd, &mut ev);
                if r < 0 && *errno::host() == h::ENOENT {
                    0
                } else {
                    r
                }
            }
            (false, false) => 0,
        }
    };
    if r < 0 {
        unsafe { errno::to_darwin(*errno::host()) }
    } else {
        0
    }
}

/// One change; 0 or a Darwin errno.
fn change(kq: c_int, c: &Kevent) -> c_int {
    let slot = match c.filter {
        EVFILT_READ => 0,
        EVFILT_WRITE => 1,
        _ => return 22, // EINVAL: only sockets are watched here
    };
    let fd = c.ident as c_int;
    with_queue(kq, |q| {
        let filters = q.fds.entry(fd).or_insert([None, None]);
        let had = interest(filters).is_some();
        if c.flags & EV_DELETE != 0 {
            if filters[slot].take().is_none() {
                return 2; // ENOENT
            }
        } else if c.flags & EV_ADD != 0 {
            filters[slot] = Some(Filter {
                udata: c.udata,
                flags: c.flags,
                enabled: c.flags & EV_DISABLE == 0,
            });
        } else if c.flags & (EV_ENABLE | EV_DISABLE) != 0 {
            match filters[slot].as_mut() {
                Some(f) => f.enabled = c.flags & EV_ENABLE != 0,
                None => return 2,
            }
        }
        let want = interest(filters);
        if filters.iter().all(Option::is_none) {
            q.fds.remove(&fd);
        }
        apply(kq, fd, want, had)
    })
}

extern "C" fn kevent(
    kq: c_int,
    changes: *const Kevent,
    nchanges: c_int,
    events: *mut Kevent,
    nevents: c_int,
    timeout: *const h::timespec,
) -> c_int {
    let nevents = nevents.max(0) as usize;
    let mut out: Vec<Kevent> = Vec::new();
    for i in 0..nchanges.max(0) as usize {
        let c = unsafe { *changes.add(i) };
        let e = change(kq, &c);
        if e != 0 || c.flags & EV_RECEIPT != 0 {
            if out.len() < nevents {
                out.push(Kevent {
                    flags: EV_ERROR,
                    data: e as i64,
                    ..c
                });
            } else if e != 0 {
                return errno::fail(e);
            }
        }
    }
    if !out.is_empty() || nevents == 0 {
        unsafe { std::ptr::copy_nonoverlapping(out.as_ptr(), events, out.len()) };
        return out.len() as c_int;
    }
    // Leftovers from last time first, without waiting.
    let mut ready: Vec<Kevent> = with_queue(kq, |q| {
        let n = q.pending.len().min(nevents);
        q.pending.drain(..n).collect()
    });
    if ready.is_empty() {
        let ms = if timeout.is_null() {
            -1
        } else {
            let t = unsafe { &*timeout };
            (t.tv_sec as i64 * 1000 + (t.tv_nsec as i64 + 999_999) / 1_000_000).min(i32::MAX as i64)
                as c_int
        };
        let mut evs = vec![h::epoll_event { events: 0, u64: 0 }; nevents.max(1)];
        let n = unsafe { h::epoll_wait(kq, evs.as_mut_ptr(), evs.len() as c_int, ms) };
        if n < 0 {
            errno::sync();
            return -1;
        }
        with_queue(kq, |q| {
            for e in &evs[..n as usize] {
                let fd = e.u64 as c_int;
                let Some(filters) = q.fds.get(&fd) else {
                    continue;
                };
                let bits = e.events as c_int;
                let hup = bits & (h::EPOLLHUP | h::EPOLLERR) != 0;
                for (slot, filter, fires) in [
                    (
                        0,
                        EVFILT_READ,
                        bits & (h::EPOLLIN | h::EPOLLRDHUP | h::EPOLLHUP | h::EPOLLERR) != 0,
                    ),
                    (
                        1,
                        EVFILT_WRITE,
                        bits & (h::EPOLLOUT | h::EPOLLHUP | h::EPOLLERR) != 0,
                    ),
                ] {
                    let Some(f) = filters[slot].filter(|f| f.enabled) else {
                        continue;
                    };
                    if !fires {
                        continue;
                    }
                    let eof = hup || (slot == 0 && bits & h::EPOLLRDHUP != 0);
                    let k = Kevent {
                        ident: fd as u64,
                        filter,
                        flags: f.flags & (EV_CLEAR | EV_ONESHOT) | if eof { EV_EOF } else { 0 },
                        fflags: 0,
                        data: 0,
                        udata: f.udata,
                    };
                    if ready.len() < nevents {
                        ready.push(k);
                    } else {
                        q.pending.push_back(k);
                    }
                }
            }
        });
    }
    unsafe { std::ptr::copy_nonoverlapping(ready.as_ptr(), events, ready.len()) };
    ready.len() as c_int
}

pub fn resolve(name: &str) -> Option<u64> {
    match super::host_name(name) {
        "socket" => crate::addr!(socket),
        "bind" => crate::addr!(bind),
        "connect" => crate::addr!(connect),
        "listen" => crate::addr!(listen),
        "accept" => crate::addr!(accept),
        "connectx" => crate::addr!(connectx),
        "disconnectx" => crate::addr!(disconnectx),
        "getsockname" => crate::addr!(getsockname),
        "getpeername" => crate::addr!(getpeername),
        "setsockopt" => crate::addr!(setsockopt),
        "getsockopt" => crate::addr!(getsockopt),
        "send" => crate::addr!(send),
        "recv" => crate::addr!(recv),
        "sendto" => crate::addr!(sendto),
        "recvfrom" => crate::addr!(recvfrom),
        "sendmsg" => crate::addr!(sendmsg),
        "recvmsg" => crate::addr!(recvmsg),
        "getaddrinfo" => crate::addr!(getaddrinfo),
        "freeaddrinfo" => crate::addr!(freeaddrinfo),
        "gai_strerror" => crate::addr!(gai_strerror),
        "getnameinfo" => crate::addr!(getnameinfo),
        "kqueue" => crate::addr!(kqueue),
        "kevent" => crate::addr!(kevent),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layouts_match_darwin() {
        assert_eq!(size_of::<DarwinMsg>(), 48);
        assert_eq!(size_of::<DarwinAddrinfo>(), 48);
        assert_eq!(std::mem::offset_of!(DarwinAddrinfo, canonname), 24);
        assert_eq!(size_of::<Kevent>(), 32);
        assert_eq!(std::mem::offset_of!(Endpoints, dstaddr), 24);
    }

    fn d_inet(port: u16, ip: [u8; 4]) -> [u8; 16] {
        let mut a = [0u8; 16];
        a[0] = 16;
        a[1] = D_AF_INET;
        a[2..4].copy_from_slice(&port.to_be_bytes());
        a[4..8].copy_from_slice(&ip);
        a
    }

    #[test]
    fn tcp_over_loopback_with_kqueue() {
        unsafe {
            // A listener on an ephemeral port, through the shims.
            let l = socket(D_AF_INET as c_int, h::SOCK_STREAM, 0);
            assert!(l >= 0);
            let a = d_inet(0, [127, 0, 0, 1]);
            assert_eq!(bind(l, a.as_ptr(), 16), 0);
            assert_eq!(listen(l, 4), 0);
            let mut got = [0u8; 16];
            let mut n = 16u32;
            assert_eq!(getsockname(l, got.as_mut_ptr(), &mut n), 0);
            assert_eq!((got[0], got[1], n), (16, D_AF_INET, 16));
            let c = socket(D_AF_INET as c_int, h::SOCK_STREAM, 0);
            assert_eq!(connect(c, got.as_ptr(), 16), 0);
            let s = accept(l, std::ptr::null_mut(), std::ptr::null_mut());
            assert!(s >= 0);
            // Watch the server side for reading, edge-triggered.
            let kq = kqueue();
            let ch = Kevent {
                ident: s as u64,
                filter: EVFILT_READ,
                flags: EV_ADD | EV_CLEAR,
                udata: 0x1234,
                ..Default::default()
            };
            assert_eq!(
                kevent(kq, &ch, 1, std::ptr::null_mut(), 0, std::ptr::null()),
                0
            );
            assert_eq!(send(c, b"hi".as_ptr() as *const c_void, 2, 0), 2);
            let mut evs = [Kevent::default(); 4];
            let t = h::timespec {
                tv_sec: 2,
                tv_nsec: 0,
            };
            let n = kevent(kq, std::ptr::null(), 0, evs.as_mut_ptr(), 4, &t);
            assert_eq!(n, 1);
            assert_eq!(
                (evs[0].ident, evs[0].filter, evs[0].udata),
                (s as u64, EVFILT_READ, 0x1234)
            );
            // recvmsg with a peer address.
            let mut buf = [0u8; 8];
            let mut iov = h::iovec {
                iov_base: buf.as_mut_ptr() as *mut c_void,
                iov_len: 8,
            };
            let mut peer = [0u8; 32];
            let mut m = DarwinMsg {
                name: peer.as_mut_ptr(),
                namelen: 32,
                iov: &mut iov,
                iovlen: 1,
                control: std::ptr::null_mut(),
                controllen: 0,
                flags: 0,
            };
            assert_eq!(recvmsg(s, &mut m, 0), 2);
            assert_eq!(&buf[..2], b"hi");
            for fd in [c, s, l, kq] {
                h::close(fd);
            }
        }
    }

    #[test]
    fn looks_up_numeric_addresses() {
        let mut res: *mut DarwinAddrinfo = std::ptr::null_mut();
        let hints = DarwinAddrinfo {
            flags: 0x4 | 0x1000,
            family: D_AF_INET6 as c_int,
            socktype: h::SOCK_STREAM,
            protocol: 0,
            addrlen: 0,
            canonname: std::ptr::null_mut(),
            addr: std::ptr::null_mut(),
            next: std::ptr::null_mut(),
        };
        let r = getaddrinfo(c"::1".as_ptr(), c"80".as_ptr(), &hints, &mut res);
        assert_eq!(r, 0);
        let a = unsafe { &*res };
        assert_eq!(a.family, D_AF_INET6 as c_int);
        assert_eq!(a.addrlen, 28);
        let addr = unsafe { std::slice::from_raw_parts(a.addr, 28) };
        assert_eq!((addr[0], addr[1], addr[3]), (28, D_AF_INET6, 80));
        freeaddrinfo(res);
        assert_eq!(
            getaddrinfo(
                c"not an address".as_ptr(),
                std::ptr::null(),
                &DarwinAddrinfo {
                    flags: 0x4,
                    ..hints
                },
                &mut res
            ),
            8
        );
    }
}

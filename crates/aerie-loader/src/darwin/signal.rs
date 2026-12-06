//! Signals. Darwin numbers several signals its own way and lays out
//! `struct sigaction`, `stack_t`, `siginfo_t` and the machine context
//! differently. The client's handlers are kept here; the host calls a
//! bridge, which builds the Darwin `siginfo_t` and `ucontext_t` (with its
//! arm64 machine context), calls the client's handler and copies the
//! registers back, so a handler that redirects the program (as the .NET
//! runtime does for a null reference) works.

use std::ffi::{c_int, c_void};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use libc as h;

use super::errno;

/// Darwin signal `d` as the host numbers it (0: no such signal here).
pub fn to_host(d: c_int) -> c_int {
    match d {
        1..=6 | 8 | 9 | 11 | 13..=15 | 21 | 22 | 24..=28 => d,
        10 => h::SIGBUS,
        12 => h::SIGSYS,
        16 => h::SIGURG,
        17 => h::SIGSTOP,
        18 => h::SIGTSTP,
        19 => h::SIGCONT,
        20 => h::SIGCHLD,
        23 => h::SIGIO,
        30 => h::SIGUSR1,
        31 => h::SIGUSR2,
        _ => 0,
    }
}

/// Host signal `s` as Darwin numbers it (0: none).
pub fn to_darwin(s: c_int) -> c_int {
    (1..32).find(|d| to_host(*d) == s).unwrap_or(0)
}

/// Darwin's `struct sigaction`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DarwinSigaction {
    handler: u64,
    mask: u32,
    flags: c_int,
}

const D_SA_ONSTACK: c_int = 0x1;
const D_SA_RESTART: c_int = 0x2;
const D_SA_RESETHAND: c_int = 0x4;
const D_SA_NOCLDSTOP: c_int = 0x8;
const D_SA_NODEFER: c_int = 0x10;
const D_SA_SIGINFO: c_int = 0x40;

/// The client's handler, mask and flags, by Darwin signal number.
static HANDLERS: [AtomicU64; 32] = [const { AtomicU64::new(0) }; 32];
static MASKS: [AtomicU32; 32] = [const { AtomicU32::new(0) }; 32];
static FLAGS: [AtomicU32; 32] = [const { AtomicU32::new(0) }; 32];

fn host_set(mask: u32) -> h::sigset_t {
    unsafe {
        let mut s: h::sigset_t = std::mem::zeroed();
        h::sigemptyset(&mut s);
        for d in 1..32 {
            let hs = to_host(d);
            if mask & (1 << (d - 1)) != 0 && hs != 0 {
                h::sigaddset(&mut s, hs);
            }
        }
        s
    }
}

fn darwin_set(s: &h::sigset_t) -> u32 {
    (1..32)
        .filter(|d| {
            let hs = to_host(*d);
            hs != 0 && unsafe { h::sigismember(s, hs) } == 1
        })
        .fold(0, |m, d| m | 1 << (d - 1))
}

/// Darwin's arm64 machine context (`__darwin_mcontext64`).
#[repr(C, align(16))]
struct DarwinMcontext {
    // exception state
    far: u64,
    esr: u32,
    exception: u32,
    // thread state
    x: [u64; 29],
    fp: u64,
    lr: u64,
    sp: u64,
    pc: u64,
    cpsr: u32,
    pad: u32,
    // neon state
    v: [u128; 32],
    fpsr: u32,
    fpcr: u32,
}

/// Darwin's `ucontext_t`.
#[repr(C)]
struct DarwinUcontext {
    onstack: c_int,
    sigmask: u32,
    ss_sp: u64,
    ss_size: u64,
    ss_flags: c_int,
    link: *mut DarwinUcontext,
    mcsize: u64,
    mcontext: *mut DarwinMcontext,
}

/// Darwin's `siginfo_t`.
#[repr(C)]
struct DarwinSiginfo {
    signo: c_int,
    errno: c_int,
    code: c_int,
    pid: c_int,
    uid: u32,
    status: c_int,
    addr: u64,
    value: u64,
    band: i64,
    pad: [u64; 7],
}

/// The kernel's extra records after the general registers in the host
/// machine context: (floating point record, esr) where present.
unsafe fn records(mc: *mut h::mcontext_t) -> (*mut u8, u64) {
    // fault_address, regs[31], sp, pc, pstate: then the 16-aligned area.
    let mut p = unsafe { (mc as *mut u8).add(288) };
    let end = unsafe { p.add(4096) };
    let (mut fp, mut esr) = (std::ptr::null_mut(), 0);
    while p < end {
        let magic = unsafe { (p as *const u32).read() };
        let size = unsafe { (p as *const u32).add(1).read() } as usize;
        if magic == 0 || size == 0 {
            break;
        }
        match magic {
            0x4650_8001 => fp = p,
            0x4553_5201 => esr = unsafe { (p.add(8) as *const u64).read() },
            _ => {}
        }
        p = unsafe { p.add(size) };
    }
    (fp, esr)
}

extern "C" fn bridge(hsig: c_int, info: *mut h::siginfo_t, uc: *mut c_void) {
    let d = to_darwin(hsig);
    let handler = HANDLERS
        .get(d as usize)
        .map_or(0, |a| a.load(Ordering::Acquire));
    if d == 0 || handler <= 1 {
        return;
    }
    let flags = FLAGS[d as usize].load(Ordering::Relaxed) as c_int;
    // A fault (SIGILL, SIGBUS, SIGSEGV) is always described: if the client's
    // handler does not take it, the process ends and this is the only trace.
    let fault = matches!(d, 4 | 10 | 11);
    if fault || std::env::var_os("AERIE_TRACE").is_some() || std::env::var_os("AERIE_SIGNALS").is_some() {
        let huc = unsafe { &*(uc as *const h::ucontext_t) };
        let mc = &huc.uc_mcontext;
        eprintln!(
            "  signal {d} at pc {} (fault address {:#x}, lr {})",
            super::sys::describe(mc.pc),
            mc.fault_address,
            super::sys::describe(mc.regs[30])
        );
        // The frame-pointer chain, for a fault (not GC's thread signals).
        if d == 10 || d == 11 || d == 4 {
            let mut fp = mc.regs[29];
            for _ in 0..16 {
                if fp == 0 || fp % 8 != 0 {
                    break;
                }
                let (next, ret) = unsafe { (*(fp as *const u64), *((fp + 8) as *const u64)) };
                eprintln!("    <- {}", super::sys::describe(ret));
                if next <= fp {
                    break;
                }
                fp = next;
            }
        }
    }
    if flags & D_SA_SIGINFO == 0 {
        let f: extern "C" fn(c_int) = unsafe { std::mem::transmute(handler as usize) };
        f(d);
        return;
    }
    unsafe {
        let huc = &mut *(uc as *mut h::ucontext_t);
        let mc = &mut huc.uc_mcontext;
        let (fp, esr) = records(mc);
        let mut m: DarwinMcontext = std::mem::zeroed();
        m.far = mc.fault_address;
        m.esr = esr as u32;
        m.exception = if hsig == h::SIGSEGV || hsig == h::SIGBUS {
            1
        } else {
            0
        };
        m.x.copy_from_slice(&mc.regs[..29]);
        m.fp = mc.regs[29];
        m.lr = mc.regs[30];
        m.sp = mc.sp;
        m.pc = mc.pc;
        m.cpsr = mc.pstate as u32;
        if !fp.is_null() {
            m.fpsr = (fp.add(8) as *const u32).read();
            m.fpcr = (fp.add(12) as *const u32).read();
            std::ptr::copy_nonoverlapping(fp.add(16) as *const u128, m.v.as_mut_ptr(), 32);
        }
        let mut duc = DarwinUcontext {
            onstack: 0,
            sigmask: darwin_set(&huc.uc_sigmask),
            ss_sp: huc.uc_stack.ss_sp as u64,
            ss_size: huc.uc_stack.ss_size as u64,
            ss_flags: 0,
            link: std::ptr::null_mut(),
            mcsize: std::mem::size_of::<DarwinMcontext>() as u64,
            mcontext: &mut m,
        };
        let hi = &*info;
        let mut di = DarwinSiginfo {
            signo: d,
            errno: hi.si_errno,
            code: hi.si_code,
            pid: 0,
            uid: 0,
            status: 0,
            addr: hi.si_addr() as u64,
            value: 0,
            band: 0,
            pad: [0; 7],
        };
        let f: extern "C" fn(c_int, *mut DarwinSiginfo, *mut DarwinUcontext) =
            std::mem::transmute(handler as usize);
        f(d, &mut di, &mut duc);
        // The handler may have moved the program elsewhere.
        mc.regs[..29].copy_from_slice(&m.x);
        mc.regs[29] = m.fp;
        mc.regs[30] = m.lr;
        mc.sp = m.sp;
        mc.pc = m.pc;
        mc.pstate = (mc.pstate & !0xffff_ffff) | m.cpsr as u64;
        if !fp.is_null() {
            (fp.add(8) as *mut u32).write(m.fpsr);
            (fp.add(12) as *mut u32).write(m.fpcr);
            std::ptr::copy_nonoverlapping(m.v.as_ptr(), fp.add(16) as *mut u128, 32);
        }
    }
}

extern "C" fn sigaction(d: c_int, act: *const DarwinSigaction, old: *mut DarwinSigaction) -> c_int {
    let hs = to_host(d);
    if hs == 0 || d as usize >= 32 {
        // Signals the host does not have (SIGEMT, SIGINFO): accepted, unused.
        if !old.is_null() {
            unsafe {
                *old = DarwinSigaction {
                    handler: 0,
                    mask: 0,
                    flags: 0,
                }
            };
        }
        return if (1..32).contains(&d) {
            0
        } else {
            errno::fail(22)
        };
    }
    let i = d as usize;
    if !old.is_null() {
        unsafe {
            *old = DarwinSigaction {
                handler: HANDLERS[i].load(Ordering::Acquire),
                mask: MASKS[i].load(Ordering::Relaxed),
                flags: FLAGS[i].load(Ordering::Relaxed) as c_int,
            };
        }
    }
    if act.is_null() {
        return 0;
    }
    let a = unsafe { *act };
    let mut ha: h::sigaction = unsafe { std::mem::zeroed() };
    ha.sa_mask = host_set(a.mask);
    let mut flags = 0;
    for (df, hf) in [
        (D_SA_ONSTACK, h::SA_ONSTACK),
        (D_SA_RESTART, h::SA_RESTART),
        (D_SA_RESETHAND, h::SA_RESETHAND),
        (D_SA_NOCLDSTOP, h::SA_NOCLDSTOP),
        (D_SA_NODEFER, h::SA_NODEFER),
    ] {
        if a.flags & df != 0 {
            flags |= hf;
        }
    }
    if a.handler <= 1 {
        // SIG_DFL and SIG_IGN are the same values.
        ha.sa_sigaction = a.handler as usize;
    } else {
        ha.sa_sigaction = bridge as *const () as usize;
        flags |= h::SA_SIGINFO;
    }
    ha.sa_flags = flags;
    HANDLERS[i].store(a.handler, Ordering::Release);
    MASKS[i].store(a.mask, Ordering::Relaxed);
    FLAGS[i].store(a.flags as u32, Ordering::Relaxed);
    let r = unsafe { h::sigaction(hs, &ha, std::ptr::null_mut()) };
    if r < 0 {
        errno::sync();
    }
    r
}

extern "C" fn signal(d: c_int, handler: u64) -> u64 {
    let act = DarwinSigaction {
        handler,
        mask: 0,
        flags: D_SA_RESTART,
    };
    let mut old = DarwinSigaction {
        handler: 0,
        mask: 0,
        flags: 0,
    };
    if sigaction(d, &act, &mut old) < 0 {
        return u64::MAX; // SIG_ERR
    }
    old.handler
}

/// Darwin's `stack_t`: sp, size, flags (the host has sp, flags, size).
#[repr(C)]
struct DarwinStack {
    sp: u64,
    size: u64,
    flags: c_int,
}

extern "C" fn sigaltstack(new: *const DarwinStack, old: *mut DarwinStack) -> c_int {
    unsafe {
        let mut hn: h::stack_t = std::mem::zeroed();
        let mut ho: h::stack_t = std::mem::zeroed();
        if !new.is_null() {
            let n = &*new;
            hn.ss_sp = n.sp as *mut c_void;
            hn.ss_size = n.size as usize;
            hn.ss_flags = if n.flags & 4 != 0 { h::SS_DISABLE } else { 0 };
        }
        let r = h::sigaltstack(if new.is_null() { std::ptr::null() } else { &hn }, &mut ho);
        if r < 0 {
            errno::sync();
            return r;
        }
        if !old.is_null() {
            *old = DarwinStack {
                sp: ho.ss_sp as u64,
                size: ho.ss_size as u64,
                flags: (if ho.ss_flags & h::SS_DISABLE != 0 {
                    4
                } else {
                    0
                }) | (if ho.ss_flags & h::SS_ONSTACK != 0 {
                    1
                } else {
                    0
                }),
            };
        }
        0
    }
}

extern "C" fn pthread_sigmask(how: c_int, set: *const u32, old: *mut u32) -> c_int {
    let hhow = match how {
        1 => h::SIG_BLOCK,
        2 => h::SIG_UNBLOCK,
        3 => h::SIG_SETMASK,
        _ => return 22,
    };
    unsafe {
        let hs = if set.is_null() {
            None
        } else {
            Some(host_set(*set))
        };
        let mut ho: h::sigset_t = std::mem::zeroed();
        let r = h::pthread_sigmask(
            hhow,
            hs.as_ref().map_or(std::ptr::null(), |s| s as *const _),
            &mut ho,
        );
        if r == 0 && !old.is_null() {
            *old = darwin_set(&ho);
        }
        if r == 0 { 0 } else { errno::to_darwin(r) }
    }
}

extern "C" fn kill(pid: c_int, d: c_int) -> c_int {
    let hs = if d == 0 { 0 } else { to_host(d) };
    if d != 0 && hs == 0 {
        return errno::fail(22);
    }
    let r = unsafe { h::kill(pid, hs) };
    if r < 0 {
        errno::sync();
    }
    r
}

extern "C" fn raise(d: c_int) -> c_int {
    let hs = to_host(d);
    if hs == 0 {
        return errno::fail(22);
    }
    unsafe { h::raise(hs) }
}

extern "C" fn pthread_kill(t: h::pthread_t, d: c_int) -> c_int {
    let hs = if d == 0 { 0 } else { to_host(d) };
    if d != 0 && hs == 0 {
        return 22;
    }
    errno::to_darwin(unsafe { h::pthread_kill(t, hs) })
}

pub fn resolve(name: &str) -> Option<u64> {
    match super::host_name(name) {
        "sigaction" => crate::addr!(sigaction),
        "signal" => crate::addr!(signal),
        "sigaltstack" => crate::addr!(sigaltstack),
        "pthread_sigmask" => crate::addr!(pthread_sigmask),
        "kill" => crate::addr!(kill),
        "raise" => crate::addr!(raise),
        "pthread_kill" => crate::addr!(pthread_kill),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signal_numbers_and_layouts() {
        assert_eq!(to_host(30), h::SIGUSR1);
        assert_eq!(to_darwin(h::SIGBUS), 10);
        assert_eq!(to_darwin(h::SIGSEGV), 11);
        assert_eq!(std::mem::size_of::<DarwinSigaction>(), 16);
        assert_eq!(std::mem::size_of::<DarwinSiginfo>(), 104);
        assert_eq!(std::mem::size_of::<DarwinUcontext>(), 56);
        assert_eq!(std::mem::offset_of!(DarwinMcontext, x), 16);
        assert_eq!(std::mem::offset_of!(DarwinMcontext, v), 288);
        assert_eq!(std::mem::size_of::<DarwinMcontext>(), 816);
        let m = 1 << 29 | 1 << 10; // USR1, BUS
        assert_eq!(darwin_set(&host_set(m)), m);
    }

    #[test]
    fn a_fault_reaches_the_client_handler_which_moves_on() {
        // A Darwin-style handler that skips the faulting instruction.
        extern "C" fn skip(_: c_int, info: *mut DarwinSiginfo, uc: *mut DarwinUcontext) {
            unsafe {
                assert_eq!((*info).addr, 8);
                (*(*uc).mcontext).pc += 4;
            }
        }
        let act = DarwinSigaction {
            handler: skip as *const () as u64,
            mask: 0,
            flags: D_SA_SIGINFO,
        };
        assert_eq!(sigaction(11, &act, std::ptr::null_mut()), 0);
        unsafe {
            let p = std::hint::black_box(8usize) as *const u64;
            std::hint::black_box(std::ptr::read_volatile(p));
        }
        let dfl = DarwinSigaction {
            handler: 0,
            mask: 0,
            flags: 0,
        };
        sigaction(11, &dfl, std::ptr::null_mut());
    }
}

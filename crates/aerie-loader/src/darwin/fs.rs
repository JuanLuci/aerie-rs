//! Files: open flags, `fcntl` commands, `ioctl` requests, `mmap` flags and
//! the `stat`, `statfs` and `dirent` structures, translated to Darwin's
//! numbering and layouts.

use std::cell::RefCell;
use std::ffi::{c_char, c_int, c_void};

use libc as h;

use super::errno;

/// (Darwin, host) open flags past the access mode.
const OPEN_FLAGS: &[(i32, i32)] = &[
    (0x4, h::O_NONBLOCK),
    (0x8, h::O_APPEND),
    (0x80, h::O_SYNC),
    (0x100, h::O_NOFOLLOW),
    (0x200, h::O_CREAT),
    (0x400, h::O_TRUNC),
    (0x800, h::O_EXCL),
    (0x2_0000, h::O_NOCTTY),
    (0x10_0000, h::O_DIRECTORY),
    (0x40_0000, h::O_DSYNC),
    (0x100_0000, h::O_CLOEXEC),
];

pub fn open_flags_to_host(d: i32) -> i32 {
    OPEN_FLAGS
        .iter()
        .filter(|(df, _)| d & df != 0)
        .fold(d & 3, |acc, (_, hf)| acc | hf)
}

pub fn open_flags_to_darwin(hf: i32) -> i32 {
    OPEN_FLAGS
        .iter()
        .filter(|(_, x)| hf & x == *x)
        .fold(hf & 3, |acc, (df, _)| acc | df)
}

fn ret(r: c_int) -> c_int {
    if r < 0 {
        errno::sync();
    }
    r
}

pub fn open(path: *const c_char, flags: c_int, mode: h::mode_t) -> c_int {
    ret(unsafe { h::open(path, open_flags_to_host(flags), mode as libc::c_uint) })
}

/// Darwin `struct flock`: start, len, pid, type, whence.
#[repr(C)]
struct DarwinFlock {
    start: i64,
    len: i64,
    pid: i32,
    kind: i16,
    whence: i16,
}

fn lock_kind(d: i16) -> i16 {
    match d {
        1 => h::F_RDLCK as i16,
        3 => h::F_WRLCK as i16,
        _ => h::F_UNLCK as i16,
    }
}

fn lock_kind_back(hk: i16) -> i16 {
    match hk as i32 {
        h::F_RDLCK => 1,
        h::F_WRLCK => 3,
        _ => 2,
    }
}

pub fn fcntl(fd: c_int, cmd: c_int, arg: u64) -> c_int {
    unsafe {
        match cmd {
            0 => ret(h::fcntl(fd, h::F_DUPFD, arg as c_int)),
            67 => ret(h::fcntl(fd, h::F_DUPFD_CLOEXEC, arg as c_int)),
            1 => ret(h::fcntl(fd, h::F_GETFD)),
            2 => ret(h::fcntl(fd, h::F_SETFD, arg as c_int)),
            3 => {
                let r = ret(h::fcntl(fd, h::F_GETFL));
                if r < 0 { r } else { open_flags_to_darwin(r) }
            }
            4 => ret(h::fcntl(fd, h::F_SETFL, open_flags_to_host(arg as c_int))),
            7..=9 => {
                let d = &mut *(arg as *mut DarwinFlock);
                let mut l: h::flock = std::mem::zeroed();
                l.l_type = lock_kind(d.kind);
                l.l_whence = d.whence;
                l.l_start = d.start;
                l.l_len = d.len;
                l.l_pid = d.pid;
                let c = match cmd {
                    7 => h::F_GETLK,
                    8 => h::F_SETLK,
                    _ => h::F_SETLKW,
                };
                let r = ret(h::fcntl(fd, c, &mut l));
                if r >= 0 && cmd == 7 {
                    d.kind = lock_kind_back(l.l_type);
                    d.whence = l.l_whence;
                    d.start = l.l_start;
                    d.len = l.l_len;
                    d.pid = l.l_pid;
                }
                r
            }
            // F_FULLFSYNC: flush to the device.
            51 => ret(h::fsync(fd)),
            // F_NOCACHE, F_RDAHEAD, F_PREALLOCATE and other hints.
            41 | 42 | 44 | 45 | 48 => 0,
            _ => errno::fail(22),
        }
    }
}

pub fn ioctl(fd: c_int, req: u64, arg: u64) -> c_int {
    let host = match req {
        0x4004_667f => h::FIONREAD as u64,
        0x8004_667e => h::FIONBIO as u64,
        0x2000_6601 => h::FIOCLEX as u64,
        0x2000_6602 => h::FIONCLEX as u64,
        0x4008_7468 => h::TIOCGWINSZ as u64,
        _ => return errno::fail(25), // ENOTTY
    };
    ret(unsafe { h::ioctl(fd, host as _, arg) })
}

/// Darwin's 64-bit-inode `struct stat`.
#[repr(C)]
#[derive(Default)]
pub struct DarwinStat {
    dev: i32,
    mode: u16,
    nlink: u16,
    ino: u64,
    uid: u32,
    gid: u32,
    rdev: i32,
    atime: [i64; 2],
    mtime: [i64; 2],
    ctime: [i64; 2],
    birthtime: [i64; 2],
    size: i64,
    blocks: i64,
    blksize: i32,
    flags: u32,
    generation: u32,
    lspare: i32,
    qspare: [i64; 2],
}

fn to_darwin_stat(s: &h::stat, out: &mut DarwinStat) {
    *out = DarwinStat {
        dev: s.st_dev as i32,
        mode: s.st_mode as u16,
        nlink: s.st_nlink as u16,
        ino: s.st_ino,
        uid: s.st_uid,
        gid: s.st_gid,
        rdev: s.st_rdev as i32,
        atime: [s.st_atime, s.st_atime_nsec],
        mtime: [s.st_mtime, s.st_mtime_nsec],
        ctime: [s.st_ctime, s.st_ctime_nsec],
        birthtime: [s.st_ctime, s.st_ctime_nsec],
        size: s.st_size,
        blocks: s.st_blocks,
        blksize: s.st_blksize as i32,
        ..Default::default()
    };
}

extern "C" fn stat(p: *const c_char, out: *mut DarwinStat) -> c_int {
    unsafe {
        let mut s: h::stat = std::mem::zeroed();
        let r = ret(h::stat(p, &mut s));
        if r == 0 {
            to_darwin_stat(&s, &mut *out);
        }
        r
    }
}
extern "C" fn lstat(p: *const c_char, out: *mut DarwinStat) -> c_int {
    unsafe {
        let mut s: h::stat = std::mem::zeroed();
        let r = ret(h::lstat(p, &mut s));
        if r == 0 {
            to_darwin_stat(&s, &mut *out);
        }
        r
    }
}
extern "C" fn fstat(fd: c_int, out: *mut DarwinStat) -> c_int {
    unsafe {
        let mut s: h::stat = std::mem::zeroed();
        let r = ret(h::fstat(fd, &mut s));
        if r == 0 {
            to_darwin_stat(&s, &mut *out);
        }
        r
    }
}

/// Darwin's 64-bit `struct statfs` (2168 bytes): the fields read here.
fn to_darwin_statfs(s: &h::statfs, out: *mut u8) {
    unsafe {
        std::ptr::write_bytes(out, 0, 2168);
        let w32 = |o: usize, v: u32| (out.add(o) as *mut u32).write_unaligned(v);
        let w64 = |o: usize, v: u64| (out.add(o) as *mut u64).write_unaligned(v);
        w32(0, s.f_bsize as u32);
        w32(4, s.f_bsize as u32);
        w64(8, s.f_blocks);
        w64(16, s.f_bfree);
        w64(24, s.f_bavail);
        w64(32, s.f_files);
        w64(40, s.f_ffree);
        w32(60, s.f_type as u32);
        // The type name the client may look at: what most Android data
        // partitions are.
        let name = if s.f_type as i64 == 0xf2f5_2010 {
            b"f2fs\0"
        } else {
            b"ext4\0"
        };
        std::ptr::copy_nonoverlapping(name.as_ptr(), out.add(72), 5);
        std::ptr::copy_nonoverlapping(b"/\0".as_ptr(), out.add(88), 2);
    }
}
extern "C" fn statfs(p: *const c_char, out: *mut u8) -> c_int {
    unsafe {
        let mut s: h::statfs = std::mem::zeroed();
        let r = ret(h::statfs(p, &mut s));
        if r == 0 {
            to_darwin_statfs(&s, out);
        }
        r
    }
}
extern "C" fn fstatfs(fd: c_int, out: *mut u8) -> c_int {
    unsafe {
        let mut s: h::statfs = std::mem::zeroed();
        let r = ret(h::fstatfs(fd, &mut s));
        if r == 0 {
            to_darwin_statfs(&s, out);
        }
        r
    }
}

/// No mounted-volume list: the client gets none.
extern "C" fn getfsstat(_buf: *mut c_void, _size: c_int, _mode: c_int) -> c_int {
    0
}

/// Darwin's `struct dirent`: ino, seekoff, reclen, namlen, type, name[1024].
#[repr(C)]
struct DarwinDirent {
    ino: u64,
    seekoff: u64,
    reclen: u16,
    namlen: u16,
    kind: u8,
    name: [u8; 1024],
}

thread_local! {
    static DIRENT: RefCell<Box<DarwinDirent>> = RefCell::new(Box::new(DarwinDirent {
        ino: 0, seekoff: 0, reclen: 0, namlen: 0, kind: 0, name: [0; 1024],
    }));
}

extern "C" fn readdir(d: *mut h::DIR) -> *mut DarwinDirent {
    unsafe {
        let e = h::readdir(d);
        if e.is_null() {
            errno::sync();
            return std::ptr::null_mut();
        }
        let e = &*e;
        let name = std::ffi::CStr::from_ptr(e.d_name.as_ptr()).to_bytes();
        DIRENT.with(|b| {
            let mut b = b.borrow_mut();
            let n = name.len().min(1023);
            b.ino = e.d_ino;
            b.seekoff = e.d_off as u64;
            b.namlen = n as u16;
            b.reclen = (21 + n + 1) as u16;
            b.kind = e.d_type;
            b.name[..n].copy_from_slice(&name[..n]);
            b.name[n] = 0;
            &mut **b as *mut DarwinDirent
        })
    }
}

extern "C" fn opendir(p: *const c_char) -> *mut h::DIR {
    let d = unsafe { h::opendir(p) };
    if d.is_null() {
        errno::sync();
    }
    d
}

/// `mmap` with Darwin's flags (`MAP_ANON` 0x1000, `MAP_JIT` 0x800 and
/// others) as the host's.
extern "C" fn mmap(
    addr: *mut c_void,
    len: usize,
    prot: c_int,
    flags: c_int,
    fd: c_int,
    off: i64,
) -> *mut c_void {
    let mut f = 0;
    if flags & 1 != 0 {
        f |= h::MAP_SHARED;
    }
    if flags & 2 != 0 {
        f |= h::MAP_PRIVATE;
    }
    if flags & 0x10 != 0 {
        f |= h::MAP_FIXED;
    }
    if flags & 0x40 != 0 {
        f |= h::MAP_NORESERVE;
    }
    if flags & 0x1000 != 0 {
        f |= h::MAP_ANONYMOUS;
    }
    // Anonymous mappings the caller lets the system place come back aligned
    // to the 16 KiB page the client is told about.
    let p = if addr.is_null() && f & h::MAP_ANONYMOUS != 0 && f & h::MAP_FIXED == 0 {
        super::sys::map_aligned(len, prot, f)
    } else {
        unsafe { h::mmap(addr, len, prot, f, fd, off) }
    };
    if p == h::MAP_FAILED {
        if std::env::var_os("AERIE_TRACE").is_some() {
            eprintln!(
                "  mmap({addr:?}, {len:#x}, prot {prot:#x}, flags {flags:#x}, fd {fd}) failed: {}",
                std::io::Error::last_os_error()
            );
        }
        errno::sync();
    }
    p
}

/// `fcopyfile`: the data only (no metadata to carry on Android).
extern "C" fn fcopyfile(from: c_int, to: c_int, _state: *mut c_void, _flags: u32) -> c_int {
    let mut buf = vec![0u8; 1 << 16];
    unsafe {
        if h::lseek(from, 0, h::SEEK_SET) < 0 {
            return ret(-1);
        }
        loop {
            let n = h::read(from, buf.as_mut_ptr() as *mut c_void, buf.len());
            if n < 0 {
                return ret(-1);
            }
            if n == 0 {
                return 0;
            }
            let mut done = 0;
            while done < n as usize {
                let w = h::write(
                    to,
                    buf.as_ptr().add(done) as *const c_void,
                    n as usize - done,
                );
                if w < 0 {
                    return ret(-1);
                }
                done += w as usize;
            }
        }
    }
}

/// `clonefile` and kin: copy-on-write clones are an APFS feature; "not
/// supported" (Darwin's ENOTSUP) sends the caller (.NET's File.Copy) to a
/// plain copy.
extern "C" fn clonefile(_from: *const c_char, _to: *const c_char, _flags: u32) -> c_int {
    super::errno::set(45);
    -1
}
extern "C" fn clonefileat(_a: c_int, _f: *const c_char, _b: c_int, _t: *const c_char, _fl: u32) -> c_int {
    super::errno::set(45);
    -1
}
extern "C" fn fclonefileat(_fd: c_int, _b: c_int, _t: *const c_char, _fl: u32) -> c_int {
    super::errno::set(45);
    -1
}

/// The Darwin advice as the host's, `None` when the host should not be
/// told (its nearest advice would destroy contents Darwin keeps).
fn host_advice(advice: c_int) -> Option<c_int> {
    match advice {
        // NORMAL, RANDOM, SEQUENTIAL, WILLNEED: the same numbers.
        0..=3 => Some(advice),
        // FREE, FREE_REUSABLE: the contents may go, as Linux's MADV_FREE.
        5 | 7 => Some(h::MADV_FREE),
        // DONTNEED keeps the contents on Darwin (Linux's zeroes them);
        // FREE_REUSE (8, Linux's MADV_FREE!), CAN_REUSE, ZERO_WIRED, PAGEOUT:
        // nothing to do here.
        _ => None,
    }
}

/// `madvise` with Darwin's advice numbers (the .NET GC's decommit and reuse
/// of its heap).
extern "C" fn madvise(addr: *mut c_void, len: usize, advice: c_int) -> c_int {
    match host_advice(advice) {
        Some(a) => ret(unsafe { h::madvise(addr, len, a) }),
        None => 0,
    }
}

/// `msync` with Darwin's flags (MS_SYNC is 0x10 there, 4 here).
extern "C" fn msync(addr: *mut c_void, len: usize, flags: c_int) -> c_int {
    let mut f = flags & (h::MS_ASYNC | h::MS_INVALIDATE);
    if flags & 0x10 != 0 {
        f |= h::MS_SYNC;
    }
    ret(unsafe { h::msync(addr, len, f) })
}

pub fn resolve(name: &str) -> Option<u64> {
    match super::host_name(name) {
        "madvise" => crate::addr!(madvise),
        "msync" => crate::addr!(msync),
        "clonefile" => crate::addr!(clonefile),
        "clonefileat" => crate::addr!(clonefileat),
        "fclonefileat" => crate::addr!(fclonefileat),
        "stat" => crate::addr!(stat),
        "lstat" => crate::addr!(lstat),
        "fstat" => crate::addr!(fstat),
        "statfs" => crate::addr!(statfs),
        "fstatfs" => crate::addr!(fstatfs),
        "getfsstat" => crate::addr!(getfsstat),
        "readdir" => crate::addr!(readdir),
        "opendir" => crate::addr!(opendir),
        "mmap" => crate::addr!(mmap),
        "fcopyfile" => crate::addr!(fcopyfile),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn darwin_advice_never_frees_what_darwin_keeps() {
        assert_eq!(host_advice(3), Some(h::MADV_WILLNEED));
        assert_eq!(host_advice(5), Some(h::MADV_FREE));
        assert_eq!(host_advice(4), None); // DONTNEED
        assert_eq!(host_advice(8), None); // FREE_REUSE
    }

    #[test]
    fn layouts_match_darwin() {
        assert_eq!(std::mem::size_of::<DarwinStat>(), 144);
        assert_eq!(std::mem::offset_of!(DarwinStat, atime), 32);
        assert_eq!(std::mem::offset_of!(DarwinStat, size), 96);
        assert_eq!(std::mem::offset_of!(DarwinDirent, name), 21);
        assert_eq!(std::mem::size_of::<DarwinFlock>(), 24);
    }

    #[test]
    fn open_flags_round_trip() {
        let d = 0x2 | 0x200 | 0x400 | 0x100_0000;
        let hf = open_flags_to_host(d);
        assert_eq!(hf, h::O_RDWR | h::O_CREAT | h::O_TRUNC | h::O_CLOEXEC);
        assert_eq!(open_flags_to_darwin(hf), d);
    }
}

//! Variadic functions. Apple's arm64 ABI passes every variadic argument on
//! the stack, one 8-byte slot each, and a `va_list` is a plain pointer to
//! them; the standard ABI passes them in registers first. A small entry
//! hands the shim the stack pointer, and the shim either reads the slots
//! itself or gives the host's `v*` function a standard `va_list` whose
//! register areas are empty, so every argument is read from those slots.

use std::ffi::{c_char, c_int, c_void};

use super::errno;
use super::fs;

/// The standard arm64 `va_list` (AAPCS64 §10.1.5).
#[repr(C)]
pub struct VaList {
    stack: *const u64,
    gr_top: *const c_void,
    vr_top: *const c_void,
    gr_offs: c_int,
    vr_offs: c_int,
}

/// A host `va_list` reading the Darwin argument slots at `slots`.
pub fn from_slots(slots: *const u64) -> VaList {
    VaList {
        stack: slots,
        gr_top: std::ptr::null(),
        vr_top: std::ptr::null(),
        gr_offs: 0,
        vr_offs: 0,
    }
}

// A `va_list` is a 32-byte structure: passed by reference.
unsafe extern "C" {
    fn vprintf(fmt: *const c_char, ap: *mut VaList) -> c_int;
    fn vfprintf(f: *mut c_void, fmt: *const c_char, ap: *mut VaList) -> c_int;
    fn vsnprintf(buf: *mut c_char, n: usize, fmt: *const c_char, ap: *mut VaList) -> c_int;
    fn vasprintf(out: *mut *mut c_char, fmt: *const c_char, ap: *mut VaList) -> c_int;
    fn vsscanf(s: *const c_char, fmt: *const c_char, ap: *mut VaList) -> c_int;
}

/// Entries: `$fixed` fixed arguments in registers, then the stack pointer
/// (the first variadic slot) as one more argument.
macro_rules! entry {
    ($name:ident, $fixed:literal, $imp:ident) => {
        std::arch::global_asm!(
            concat!(".global ", stringify!($name)),
            concat!(".p2align 2"),
            concat!(stringify!($name), ":"),
            concat!("mov x", $fixed, ", sp"),
            "b {imp}",
            imp = sym $imp,
        );
    };
}

entry!(aerie_printf, 1, printf_slots);
entry!(aerie_fprintf, 2, fprintf_slots);
entry!(aerie_snprintf, 3, snprintf_slots);
entry!(aerie_asprintf, 2, asprintf_slots);
entry!(aerie_sscanf, 2, sscanf_slots);
entry!(aerie_syslog, 2, syslog_slots);
entry!(aerie_open, 2, open_slots);
entry!(aerie_fcntl, 2, fcntl_slots);
entry!(aerie_ioctl, 2, ioctl_slots);

unsafe extern "C" {
    fn aerie_printf();
    fn aerie_fprintf();
    fn aerie_snprintf();
    fn aerie_asprintf();
    fn aerie_sscanf();
    fn aerie_syslog();
    fn aerie_open();
    fn aerie_fcntl();
    fn aerie_ioctl();
}

extern "C" fn printf_slots(fmt: *const c_char, s: *const u64) -> c_int {
    unsafe { vprintf(fmt, &mut from_slots(s)) }
}
extern "C" fn fprintf_slots(f: *mut c_void, fmt: *const c_char, s: *const u64) -> c_int {
    unsafe { vfprintf(f, fmt, &mut from_slots(s)) }
}
extern "C" fn snprintf_slots(b: *mut c_char, n: usize, fmt: *const c_char, s: *const u64) -> c_int {
    unsafe { vsnprintf(b, n, fmt, &mut from_slots(s)) }
}
extern "C" fn asprintf_slots(o: *mut *mut c_char, fmt: *const c_char, s: *const u64) -> c_int {
    unsafe { vasprintf(o, fmt, &mut from_slots(s)) }
}
extern "C" fn sscanf_slots(st: *const c_char, fmt: *const c_char, s: *const u64) -> c_int {
    unsafe { vsscanf(st, fmt, &mut from_slots(s)) }
}
extern "C" fn syslog_slots(_prio: c_int, fmt: *const c_char, s: *const u64) {
    let mut buf = [0 as c_char; 1024];
    unsafe {
        vsnprintf(buf.as_mut_ptr(), buf.len(), fmt, &mut from_slots(s));
        let msg = std::ffi::CStr::from_ptr(buf.as_ptr());
        eprintln!("[client syslog] {}", msg.to_string_lossy());
    }
}
extern "C" fn open_slots(path: *const c_char, flags: c_int, s: *const u64) -> c_int {
    let mode = unsafe { *s } as libc::mode_t;
    fs::open(path, flags, mode)
}
extern "C" fn fcntl_slots(fd: c_int, cmd: c_int, s: *const u64) -> c_int {
    fs::fcntl(fd, cmd, unsafe { *s })
}
extern "C" fn ioctl_slots(fd: c_int, req: u64, s: *const u64) -> c_int {
    fs::ioctl(fd, req, unsafe { *s })
}

// The `v*` forms: the Darwin `va_list` is the slot pointer itself.
extern "C" fn vfprintf_darwin(f: *mut c_void, fmt: *const c_char, ap: *const u64) -> c_int {
    unsafe { vfprintf(f, fmt, &mut from_slots(ap)) }
}
extern "C" fn vsnprintf_darwin(
    b: *mut c_char,
    n: usize,
    fmt: *const c_char,
    ap: *const u64,
) -> c_int {
    unsafe { vsnprintf(b, n, fmt, &mut from_slots(ap)) }
}
extern "C" fn vsnprintf_l_darwin(
    b: *mut c_char,
    n: usize,
    _locale: *mut c_void,
    fmt: *const c_char,
    ap: *const u64,
) -> c_int {
    unsafe { vsnprintf(b, n, fmt, &mut from_slots(ap)) }
}

pub fn resolve(name: &str) -> Option<u64> {
    let _ = errno::sync;
    match super::host_name(name) {
        "printf" => crate::addr!(aerie_printf),
        "fprintf" => crate::addr!(aerie_fprintf),
        "snprintf" => crate::addr!(aerie_snprintf),
        "asprintf" => crate::addr!(aerie_asprintf),
        "sscanf" => crate::addr!(aerie_sscanf),
        "syslog" => crate::addr!(aerie_syslog),
        "open" => crate::addr!(aerie_open),
        "fcntl" => crate::addr!(aerie_fcntl),
        "ioctl" => crate::addr!(aerie_ioctl),
        "vfprintf" => crate::addr!(vfprintf_darwin),
        "vsnprintf" => crate::addr!(vsnprintf_darwin),
        "vsnprintf_l" => crate::addr!(vsnprintf_l_darwin),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_from_stack_slots() {
        // What a Darwin caller of snprintf(buf, n, "%d %s %.1f", 42, "x", 2.5)
        // leaves on the stack.
        let x = c"x";
        let slots: [u64; 3] = [42, x.as_ptr() as u64, 2.5f64.to_bits()];
        let mut buf = [0 as c_char; 32];
        let n = snprintf_slots(buf.as_mut_ptr(), 32, c"%d %s %.1f".as_ptr(), slots.as_ptr());
        let s = unsafe { std::ffi::CStr::from_ptr(buf.as_ptr()) };
        assert_eq!(s.to_str().unwrap(), "42 x 2.5");
        assert_eq!(n, 8);
    }
}

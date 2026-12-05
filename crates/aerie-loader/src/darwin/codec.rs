//! Open-source image codecs, answered from their native builds. These are
//! permissively licensed libraries the client's bundled copies were built
//! against on macOS; on the host we replace each with a native `.so` (the
//! same approach as SDL), so the client's `libpng`/`SDL_image` calls — the
//! avatar-preview save reaches the write side, `IMG_Load` the read side —
//! run against real code rather than trapping on an unimplemented import.

use std::ffi::CString;
use std::sync::OnceLock;

/// `name` from the native `libpng16.so`, loaded once (global). The loader's
/// own build emits `libpng16.so`; a distro package carries the versioned
/// soname, so try both.
fn host_png(name: &str) -> Option<u64> {
    static PNG: OnceLock<usize> = OnceLock::new();
    let h = *PNG.get_or_init(|| unsafe {
        let flags = libc::RTLD_NOW | libc::RTLD_GLOBAL;
        let mut h = libc::dlopen(c"libpng16.so".as_ptr(), flags);
        if h.is_null() {
            h = libc::dlopen(c"libpng16.so.16".as_ptr(), flags);
        }
        h as usize
    });
    if h == 0 {
        return None;
    }
    let c = CString::new(name).ok()?;
    let p = unsafe { libc::dlsym(h as *mut libc::c_void, c.as_ptr()) };
    (!p.is_null()).then_some(p as u64)
}

/// A libpng (etc.) entry point, from the native build, or `None` to leave it
/// to the rest of the resolver.
pub fn resolve(name: &str) -> Option<u64> {
    let host = super::host_name(name);
    if host.starts_with("png_") {
        return host_png(host);
    }
    None
}

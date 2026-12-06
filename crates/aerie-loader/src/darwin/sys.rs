//! The rest of libSystem the client reaches: the loaded images (dyld,
//! `dladdr`, `getsectiondata`, `dlopen`/`dlsym`), system information
//! (`sysctl`, `sysconf`, limits, `uname`), checked string functions, Mach
//! and virtual memory calls, `dispatch_once`, and the data imports.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::sync::{Mutex, OnceLock, RwLock};
use std::sync::atomic::{AtomicBool, Ordering};

use libc as h;

use super::errno;

// ---- images ---------------------------------------------------------------

/// A mapped image, for dyld's questions about it.
pub struct Loaded {
    pub path: CString,
    /// Where its Mach-O header is.
    pub header: u64,
    pub slide: u64,
    pub span: u64,
    /// (segment, section, address, size), addresses as mapped.
    pub sections: Vec<(String, String, u64, u64)>,
    /// Exported names (with their underscore) and addresses as mapped.
    pub exports: std::collections::HashMap<String, u64>,
}

static IMAGES: RwLock<Vec<Loaded>> = RwLock::new(Vec::new());
static ADD_IMAGE: Mutex<Vec<u64>> = Mutex::new(Vec::new());

/// `addr` as `image+offset` when a loaded image holds it.
pub fn describe(addr: u64) -> String {
    for i in IMAGES.read().unwrap().iter() {
        let base = i.header;
        if addr >= base && addr < base + i.span {
            let path = i.path.to_string_lossy();
            let leaf = path.rsplit('/').next().unwrap_or(&path).to_owned();
            return format!("{leaf}+{:#x}", addr - base);
        }
    }
    // A host library's code.
    let mut info: h::Dl_info = unsafe { std::mem::zeroed() };
    if unsafe { h::dladdr(addr as *const c_void, &mut info) } != 0 && !info.dli_fname.is_null() {
        let lib = unsafe { CStr::from_ptr(info.dli_fname) }.to_string_lossy();
        let leaf = lib.rsplit('/').next().unwrap_or(&lib).to_owned();
        let sym = if info.dli_sname.is_null() {
            String::new()
        } else {
            format!(
                " ({}+{:#x})",
                unsafe { CStr::from_ptr(info.dli_sname) }.to_string_lossy(),
                addr - info.dli_saddr as u64
            )
        };
        return format!("{leaf}+{:#x}{sym}", addr - info.dli_fbase as u64);
    }
    format!("{addr:#x}")
}

pub fn register(img: Loaded) {
    IMAGES.write().unwrap().push(img);
}

/// The executable's path as the client should see it.
static EXE: OnceLock<CString> = OnceLock::new();

pub fn set_executable(path: &str) {
    let _ = EXE.set(CString::new(path).unwrap_or_default());
}

extern "C" fn dyld_add_image(cb: u64) {
    ADD_IMAGE.lock().unwrap().push(cb);
    let f: extern "C" fn(u64, u64) = unsafe { std::mem::transmute(cb as usize) };
    let list: Vec<(u64, u64)> = IMAGES
        .read()
        .unwrap()
        .iter()
        .map(|i| (i.header, i.slide))
        .collect();
    for (header, slide) in list {
        f(header, slide);
    }
}

extern "C" fn dyld_remove_image(_cb: u64) {}

extern "C" fn getsectiondata(
    mh: u64,
    seg: *const c_char,
    sect: *const c_char,
    size: *mut u64,
) -> u64 {
    let (seg, sect) = unsafe {
        (
            CStr::from_ptr(seg).to_string_lossy(),
            CStr::from_ptr(sect).to_string_lossy(),
        )
    };
    let images = IMAGES.read().unwrap();
    let found = images
        .iter()
        .filter(|i| i.header == mh)
        .flat_map(|i| i.sections.iter())
        .find(|(sg, sc, _, _)| *sg == seg && *sc == sect)
        .map(|(_, _, a, sz)| (*a, *sz));
    if std::env::var_os("AERIE_TRACE").is_some() {
        eprintln!("  getsectiondata({mh:#x}, {seg}, {sect}) -> {found:x?}");
    }
    match found {
        Some((a, sz)) => {
            unsafe { *size = sz };
            a
        }
        None => 0,
    }
}

#[repr(C)]
struct DlInfo {
    fname: *const c_char,
    fbase: u64,
    sname: *const c_char,
    saddr: u64,
}

extern "C" fn dladdr(addr: u64, info: *mut DlInfo) -> c_int {
    let images = IMAGES.read().unwrap();
    if let Some(i) = images
        .iter()
        .find(|i| addr >= i.header && addr < i.header + i.span)
    {
        unsafe {
            *info = DlInfo {
                fname: i.path.as_ptr(),
                fbase: i.header,
                sname: std::ptr::null(),
                saddr: 0,
            };
        }
        return 1;
    }
    drop(images);
    unsafe {
        let mut hi: h::Dl_info = std::mem::zeroed();
        if h::dladdr(addr as *const c_void, &mut hi) == 0 {
            return 0;
        }
        *info = DlInfo {
            fname: hi.dli_fname,
            fbase: hi.dli_fbase as u64,
            sname: hi.dli_sname,
            saddr: hi.dli_saddr as u64,
        };
    }
    1
}

/// The handle `dlopen(NULL)` gives: the client itself.
const SELF_HANDLE: u64 = 0xa11e_0001;
/// The handle a system library's path gives: answered by this layer.
const SYSTEM_HANDLE: u64 = 0xa11e_0002;

extern "C" fn dlopen(path: *const c_char, mode: c_int) -> u64 {
    if path.is_null() {
        return SELF_HANDLE;
    }
    let p = unsafe { CStr::from_ptr(path).to_string_lossy().into_owned() };
    if std::env::var_os("AERIE_NET").is_some() {
        eprintln!("aerie-net: dlopen {p}");
    }
    if p.starts_with("/usr/lib/") || p.starts_with("/System/Library/") {
        return SYSTEM_HANDLE;
    }
    let leaf = p.rsplit('/').next().unwrap_or(&p);
    // libc by its short names (.NET's P/Invokes ask for "libc"): Darwin's C
    // library is this layer, not the host's (whose structs and errno differ).
    if matches!(leaf, "libc" | "libc.dylib" | "libSystem" | "libSystem.dylib" | "libSystem.B.dylib") {
        return SYSTEM_HANDLE;
    }
    // A bundled library: the host's native build of the same library.
    let host = match leaf.strip_suffix(".dylib") {
        Some(stem) => format!("{}.so", stem.split('.').next().unwrap_or(stem)),
        None => leaf.to_owned(),
    };
    let mut hmode = if mode & 1 != 0 {
        h::RTLD_LAZY
    } else {
        h::RTLD_NOW
    };
    if mode & 8 != 0 {
        hmode |= h::RTLD_GLOBAL;
    }
    let c = CString::new(host.clone()).unwrap_or_default();
    let handle = unsafe { h::dlopen(c.as_ptr(), hmode) };
    if !handle.is_null() {
        return handle as u64;
    }
    if host.starts_with("lib") {
        let why = unsafe { h::dlerror() };
        if !why.is_null() {
            eprintln!(
                "aerie-loader: native {host} did not load: {}",
                unsafe { CStr::from_ptr(why) }.to_string_lossy()
            );
        }
        // dlerror() consumed the message the client's runtime reads after a
        // failed dlopen (a null there throws); fail again to set it back.
        unsafe { h::dlopen(c.as_ptr(), hmode) };
    }
    // No native build: the bundled Mach-O itself, loaded here (once).
    if p.ends_with(".dylib") && std::path::Path::new(&p).is_file() {
        if let Some(i) = IMAGES
            .read()
            .unwrap()
            .iter()
            .find(|i| i.path.to_bytes() == p.as_bytes())
        {
            return i.header;
        }
        if let Some(h) = super::image::open_library(&p) {
            return h;
        }
    }
    eprintln!("aerie-loader: the client asked for {p}; no {host} here");
    0
}

extern "C" fn dlsym(handle: u64, name: *const c_char) -> u64 {
    let n = unsafe { CStr::from_ptr(name).to_string_lossy().into_owned() };
    let darwin = format!("_{n}");
    // Darwin's pseudo handles: RTLD_NEXT -1, RTLD_DEFAULT -2, RTLD_SELF -3,
    // RTLD_MAIN_ONLY -5.
    let pseudo = handle == SELF_HANDLE
        || handle == SYSTEM_HANDLE
        || (handle as i64) < 0 && (handle as i64) >= -5;
    // A Mach-O image this loader mapped: its own exports.
    if let Some(found) = IMAGES
        .read()
        .unwrap()
        .iter()
        .find(|i| i.header == handle)
        .map(|i| i.exports.get(&darwin).copied())
    {
        return found.unwrap_or(0);
    }
    if pseudo {
        if let Some(a) = IMAGES
            .read()
            .unwrap()
            .iter()
            .find_map(|i| i.exports.get(&darwin).copied())
        {
            return a;
        }
        if let Some(a) = super::resolve(&darwin) {
            return a;
        }
        // OpenGL.framework: the host's GL entry points.
        if n.starts_with("gl") || n.starts_with("CGL") {
            if let Some(a) = super::image::gl_symbol(&darwin) {
                return a;
            }
        }
        return 0;
    }
    let a = unsafe { h::dlsym(handle as *mut c_void, name) as u64 };
    if let Some(w) = super::gl::sdl_hook(&n, a) {
        return w;
    }
    // Test-only: let an offline run get past identity/session token checks.
    // The client (NSec over libsodium) verifies the tokens' Ed25519
    // signatures against keys from the session service; offline we have no
    // real login, so `$AERIE_SKIP_SIG` forces the verify to pass. Never set
    // on a device: a phone validates with real launcher tokens.
    if a != 0
        && (n == "crypto_sign_ed25519_verify_detached" || n == "crypto_sign_verify_detached")
        && std::env::var_os("AERIE_SKIP_SIG").is_some()
    {
        return sig_verify_ok as *const () as u64;
    }
    // Always hooked: the frame-time log is the one measure of a device run.
    if n == "SDL_GL_SwapWindow" && a != 0 {
        let _ = REAL_SWAP.set(a);
        return swap_and_shoot as *const () as u64;
    }
    // Logged: on a phone a started text input raises the on-screen
    // keyboard, so when the client starts and stops it matters.
    if n == "SDL_StartTextInput" && a != 0 {
        let _ = REAL_START_TEXT.set(a);
        return start_text as *const () as u64;
    }
    if n == "SDL_StopTextInput" && a != 0 {
        let _ = REAL_STOP_TEXT.set(a);
        return stop_text as *const () as u64;
    }
    if let Some(w) = super::input::hook(&n, a) {
        return w;
    }
    a
}

static REAL_START_TEXT: OnceLock<u64> = OnceLock::new();
static REAL_STOP_TEXT: OnceLock<u64> = OnceLock::new();

extern "C" fn start_text(window: *mut c_void) -> bool {
    eprintln!("aerie-loader: SDL_StartTextInput");
    // The client starts text input as soon as its main menu is up and
    // keeps it on there, as on a desktop; on a phone that raises the
    // on-screen keyboard over the menu. Until the client first stops text
    // input (on its way into a world) it is started without the keyboard;
    // after that each start, such as opening the chat, shows it.
    let quiet = cfg!(target_os = "android") && !TEXT_STOPPED.load(Ordering::Relaxed);
    if quiet {
        sdl_set_hint(c"SDL_ENABLE_SCREEN_KEYBOARD", Some(c"0"));
    }
    let f: extern "C" fn(*mut c_void) -> bool =
        unsafe { std::mem::transmute(*REAL_START_TEXT.get().unwrap() as usize) };
    let r = f(window);
    if quiet {
        sdl_set_hint(c"SDL_ENABLE_SCREEN_KEYBOARD", None);
    }
    r
}

static TEXT_STOPPED: AtomicBool = AtomicBool::new(false);

/// `SDL_SetHint` from the SDL the app loaded (None clears the hint).
fn sdl_set_hint(name: &std::ffi::CStr, value: Option<&std::ffi::CStr>) {
    static SET: OnceLock<u64> = OnceLock::new();
    let f = *SET.get_or_init(|| unsafe {
        let lib = h::dlopen(c"libSDL3.so".as_ptr(), h::RTLD_NOW | h::RTLD_NOLOAD);
        if lib.is_null() {
            return 0;
        }
        h::dlsym(lib, c"SDL_SetHint".as_ptr()) as u64
    });
    if f == 0 {
        return;
    }
    let f: extern "C" fn(*const std::ffi::c_char, *const std::ffi::c_char) -> bool =
        unsafe { std::mem::transmute(f as usize) };
    f(name.as_ptr(), value.map_or(std::ptr::null(), |v| v.as_ptr()));
}

extern "C" fn stop_text(window: *mut c_void) -> bool {
    eprintln!("aerie-loader: SDL_StopTextInput");
    TEXT_STOPPED.store(true, Ordering::Relaxed);
    let f: extern "C" fn(*mut c_void) -> bool =
        unsafe { std::mem::transmute(*REAL_STOP_TEXT.get().unwrap() as usize) };
    f(window)
}

/// `crypto_sign_ed25519_verify_detached` forced to report a valid signature
/// (0) under `$AERIE_SKIP_SIG`, so an offline test run gets past the token
/// checks without a real login. Logged once.
extern "C" fn sig_verify_ok(
    _sig: *const c_void,
    _m: *const c_void,
    _mlen: u64,
    _pk: *const c_void,
) -> c_int {
    static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !SAID.swap(true, std::sync::atomic::Ordering::Relaxed) {
        eprintln!("aerie-loader: AERIE_SKIP_SIG — Ed25519 token signatures forced to pass");
    }
    0
}

static REAL_SWAP: OnceLock<u64> = OnceLock::new();

/// `$AERIE_SHOT` (a directory): every 30th frame is saved there as a PPM
/// before it is presented, to see what the client draws with no screen.
extern "C" fn swap_and_shoot(window: *mut c_void) -> bool {
    // Record the window for scripted input (its id tags injected events).
    // Only a real window — a later swap with a null window must not clobber
    // the one we captured.
    if !window.is_null() {
        super::input::WINDOW.store(window as u64, std::sync::atomic::Ordering::Relaxed);
    }
    if std::env::var_os("AERIE_INPUT_DEBUG").is_some() {
        static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !SAID.swap(true, std::sync::atomic::Ordering::Relaxed) {
            eprintln!("aerie-loader: first SDL_GL_SwapWindow window = {:#x}", window as u64);
        }
    }
    // Back FBO 0 with a pbuffer on this (the render/present) thread, since
    // eglMakeCurrent is per-thread; doing it where the context was created
    // leaves the drawing thread surfaceless and every read-back black.
    // Dev runs only: on a device FBO 0 is the window's surface.
    if super::gl::es() && !cfg!(target_os = "android") {
        super::gl::back_default_fbo();
    }
    frame_times();
    static FRAME: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let f = FRAME.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    if super::gl::es() {
        super::gl::frame_end(f);
    }
    // The client swaps few times offscreen (the menu renders on demand, not
    // in a tight loop), so capture every one of the first frames — not every
    // 30th — or the only frame saved is the blank first swap during start-up.
    // With input but no shot directory, nothing is written.
    if std::env::var_os("AERIE_SHOT").is_some() && (f < 60 || f % 30 == 0) {
        shoot(f);
    }
    let real: extern "C" fn(*mut c_void) -> bool =
        unsafe { std::mem::transmute(*REAL_SWAP.get().unwrap() as usize) };
    real(window)
}

/// Every 5 s: frames per second, and the mean and worst time between two
/// presented frames, to the loader's log.
/// Frames presented in the last second, for the touch controls' counter.
pub static FPS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn frame_times() {
    use std::time::Instant;
    struct Win {
        start: Instant,
        last: Instant,
        frames: u32,
        worst: f64,
    }
    static WIN: Mutex<Option<Win>> = Mutex::new(None);
    let now = Instant::now();
    let mut g = WIN.lock().unwrap();
    let w = g.get_or_insert(Win { start: now, last: now, frames: 0, worst: 0.0 });
    let dt = now.duration_since(w.last).as_secs_f64() * 1000.0;
    w.last = now;
    w.frames += 1;
    w.worst = w.worst.max(dt);
    let span = now.duration_since(w.start).as_secs_f64();
    // The on-screen counter: frames over the last second.
    static SHOWN: Mutex<Option<(Instant, u32)>> = Mutex::new(None);
    {
        let mut s = SHOWN.lock().unwrap();
        let (t0, n) = s.get_or_insert((now, 0));
        *n += 1;
        let d = now.duration_since(*t0).as_secs_f64();
        if d >= 1.0 {
            FPS.store((*n as f64 / d).round() as u32, Ordering::Relaxed);
            *s = Some((now, 0));
        }
    }
    if span >= 5.0 {
        eprintln!(
            "aerie-loader: fps {:.1}, frame mean {:.1} ms, worst {:.1} ms",
            w.frames as f64 / span,
            span * 1000.0 / w.frames as f64,
            w.worst
        );
        *w = Win { start: now, last: now, frames: 0, worst: 0.0 };
    }
}

fn shoot(frame: u64) {
    type GetIv = extern "C" fn(u32, *mut i32);
    type Read = extern "C" fn(i32, i32, i32, i32, u32, u32, *mut c_void);
    type Bind = extern "C" fn(u32, u32);
    let (Some(get), Some(read), Some(bind)) = (
        super::image::gl_symbol("_glGetIntegerv"),
        super::image::gl_symbol("_glReadPixels"),
        super::image::gl_symbol("_glBindFramebuffer"),
    ) else {
        return;
    };
    let get: GetIv = unsafe { std::mem::transmute(get as usize) };
    let read: Read = unsafe { std::mem::transmute(read as usize) };
    let bind: Bind = unsafe { std::mem::transmute(bind as usize) };
    let mut vp = [0i32; 4];
    let mut fb = 0i32;
    get(0x0BA2, vp.as_mut_ptr()); // GL_VIEWPORT
    get(0x8CA6, &mut fb); // GL_DRAW_FRAMEBUFFER_BINDING
    let (w, hgt) = (vp[2].max(1), vp[3].max(1));
    // GLES glReadPixels only guarantees GL_RGBA/UNSIGNED_BYTE; GL_RGB is
    // rejected (GL_INVALID_OPERATION) and leaves the buffer untouched — which
    // is why every captured frame came back black. Read RGBA, drop alpha.
    let mut px = vec![0u8; (w * hgt * 4) as usize];
    bind(0x8CA8, 0); // GL_READ_FRAMEBUFFER: the default one
    if let Some(ps) = super::image::gl_symbol("_glPixelStorei") {
        let ps: Bind = unsafe { std::mem::transmute(ps as usize) };
        ps(0x0D05, 1); // GL_PACK_ALIGNMENT
    }
    read(0, 0, w, hgt, 0x1908, 0x1401, px.as_mut_ptr() as *mut c_void); // RGBA, UNSIGNED_BYTE
    bind(0x8CA8, fb as u32);
    let nonzero = px.iter().filter(|&&b| b != 0).count();
    eprintln!(
        "aerie-loader: shot frame {frame} {w}x{hgt} (draw-fbo {fb}) nonzero {nonzero}/{}",
        px.len()
    );
    let dir = std::env::var("AERIE_SHOT").unwrap_or_default();
    let (w, hgt) = (w as usize, hgt as usize);
    let mut out = format!("P6\n{w} {hgt}\n255\n").into_bytes();
    for row in (0..hgt).rev() {
        for col in 0..w {
            let p = (row * w + col) * 4;
            out.extend_from_slice(&px[p..p + 3]); // RGB, skip alpha
        }
    }
    let _ = std::fs::write(format!("{dir}/frame-{frame:05}.ppm"), out);
}

/// Handles this layer made up, and images it mapped, stay loaded.
extern "C" fn dlclose(handle: u64) -> c_int {
    let ours = handle == SELF_HANDLE
        || handle == SYSTEM_HANDLE
        || IMAGES.read().unwrap().iter().any(|i| i.header == handle);
    if ours {
        return 0;
    }
    unsafe { h::dlclose(handle as *mut c_void) }
}

extern "C" fn nsget_executable_path(buf: *mut c_char, size: *mut u32) -> c_int {
    let exe = EXE.get().cloned().unwrap_or_default();
    let b = exe.as_bytes_with_nul();
    if std::env::var_os("AERIE_TRACE").is_some() {
        eprintln!(
            "  _NSGetExecutablePath(buf {buf:?}, room {}) -> {exe:?}",
            unsafe { *size }
        );
    }
    unsafe {
        if (*size as usize) < b.len() {
            *size = b.len() as u32;
            return -1;
        }
        std::ptr::copy_nonoverlapping(b.as_ptr() as *const c_char, buf, b.len());
    }
    0
}

// ---- checked string functions --------------------------------------------

extern "C" fn memcpy_chk(d: *mut c_void, s: *const c_void, n: usize, _dn: usize) -> *mut c_void {
    unsafe { h::memcpy(d, s, n) }
}
extern "C" fn memset_chk(d: *mut c_void, c: c_int, n: usize, _dn: usize) -> *mut c_void {
    unsafe { h::memset(d, c, n) }
}
extern "C" fn strcat_chk(d: *mut c_char, s: *const c_char, _dn: usize) -> *mut c_char {
    unsafe { h::strcat(d, s) }
}
extern "C" fn strncpy_chk(d: *mut c_char, s: *const c_char, n: usize, _dn: usize) -> *mut c_char {
    unsafe { h::strncpy(d, s, n) }
}
extern "C" fn stack_chk_fail() -> ! {
    eprintln!("aerie-loader: the client's stack check failed");
    std::process::abort()
}
extern "C" fn bzero(d: *mut c_void, n: usize) {
    unsafe { h::memset(d, 0, n) };
}
extern "C" fn memset_pattern16(d: *mut u8, pattern: *const u8, n: usize) {
    for i in 0..n {
        unsafe { *d.add(i) = *pattern.add(i % 16) };
    }
}

// The stack probe: the host maps thread stacks whole and grows the main
// one itself, so there is nothing to touch. Keeps every register.
std::arch::global_asm!(".global aerie_chkstk", ".p2align 2", "aerie_chkstk:", "ret");
unsafe extern "C" {
    fn aerie_chkstk();
}

// ---- character classes ----------------------------------------------------

/// Darwin's `_RuneLocale` for the C locale: what its `ctype` macros read.
fn rune_locale() -> u64 {
    // magic[8], encoding[32], sgetrune, sputrune, invalid_rune, then
    // runetype[256] (u32) at 60, maplower[256] at 1084, mapupper at 2108.
    let mut b = vec![0u8; 4096];
    b[..8].copy_from_slice(b"RuneMagi");
    b[8..13].copy_from_slice(b"NONE\0");
    for c in 0u32..256 {
        let ch = c as u8;
        let mut t = 0u32;
        if c < 128 {
            if ch.is_ascii_alphabetic() {
                t |= 0x100;
            }
            if ch.is_ascii_control() {
                t |= 0x200;
            }
            if ch.is_ascii_digit() {
                t |= 0x400 | 0x8_0000 | (ch - b'0') as u32;
            }
            if ch.is_ascii_graphic() {
                t |= 0x800;
            }
            if ch.is_ascii_lowercase() {
                t |= 0x1000;
            }
            if ch.is_ascii_punctuation() {
                t |= 0x2000;
            }
            if ch.is_ascii_whitespace() || ch == 0x0b {
                t |= 0x4000;
            }
            if ch.is_ascii_uppercase() {
                t |= 0x8000;
            }
            if ch.is_ascii_hexdigit() {
                t |= 0x1_0000;
            }
            if ch == b' ' || ch == b'\t' {
                t |= 0x2_0000;
            }
            if ch.is_ascii_graphic() || ch == b' ' {
                t |= 0x4_0000;
            }
        }
        b[60 + 4 * c as usize..][..4].copy_from_slice(&t.to_le_bytes());
        let lower = if c < 128 {
            ch.to_ascii_lowercase() as u32
        } else {
            c
        };
        let upper = if c < 128 {
            ch.to_ascii_uppercase() as u32
        } else {
            c
        };
        b[1084 + 4 * c as usize..][..4].copy_from_slice(&lower.to_le_bytes());
        b[2108 + 4 * c as usize..][..4].copy_from_slice(&upper.to_le_bytes());
    }
    Box::leak(b.into_boxed_slice()).as_ptr() as u64
}

static RUNES: OnceLock<u64> = OnceLock::new();

extern "C" fn maskrune(c: c_int, mask: u64) -> c_int {
    if !(0..256).contains(&c) {
        return 0;
    }
    let table = *RUNES.get_or_init(rune_locale);
    let t = unsafe { *((table + 60) as *const u32).add(c as usize) } as u64;
    (t & mask) as c_int
}

// ---- system information ---------------------------------------------------

extern "C" fn sysconf(name: c_int) -> i64 {
    let n = match name {
        1 => h::_SC_ARG_MAX,
        2 => h::_SC_CHILD_MAX,
        3 => h::_SC_CLK_TCK,
        4 => h::_SC_NGROUPS_MAX,
        5 => h::_SC_OPEN_MAX,
        29 => return PAGE as i64,
        57 => h::_SC_NPROCESSORS_CONF,
        58 => h::_SC_NPROCESSORS_ONLN,
        70 => h::_SC_GETGR_R_SIZE_MAX,
        71 => h::_SC_GETPW_R_SIZE_MAX,
        72 => h::_SC_HOST_NAME_MAX,
        200 => {
            let bytes = unsafe { h::sysconf(h::_SC_PHYS_PAGES) * h::sysconf(h::_SC_PAGESIZE) };
            return bytes / PAGE as i64;
        }
        _ => {
            errno::set(22);
            return -1;
        }
    };
    unsafe { h::sysconf(n) }
}

/// The page size the client is told: Darwin arm64's 16 KiB. NativeAOT's
/// thunk pool finds a thunk's data from its address by rounding down to
/// this size, so every region it is handed is aligned to it too.
pub(crate) const PAGE: usize = 0x4000;

extern "C" fn getpagesize() -> c_int {
    PAGE as c_int
}

/// An anonymous mapping of `len` bytes aligned to [`PAGE`], or MAP_FAILED.
pub(crate) fn map_aligned(len: usize, prot: c_int, flags: c_int) -> *mut c_void {
    unsafe {
        let span = len + PAGE;
        let p = h::mmap(std::ptr::null_mut(), span, prot, flags, -1, 0);
        if p == h::MAP_FAILED {
            return p;
        }
        let start = p as usize;
        let aligned = (start + PAGE - 1) & !(PAGE - 1);
        if aligned > start {
            h::munmap(p, aligned - start);
        }
        let end = start + span;
        let tail = aligned + len.next_multiple_of(4096);
        if end > tail {
            h::munmap(tail as *mut c_void, end - tail);
        }
        aligned as *mut c_void
    }
}

fn rlimit_resource(d: c_int) -> Option<c_int> {
    Some(match d {
        0 => h::RLIMIT_CPU,
        1 => h::RLIMIT_FSIZE,
        2 => h::RLIMIT_DATA,
        3 => h::RLIMIT_STACK,
        4 => h::RLIMIT_CORE,
        5 => h::RLIMIT_AS,
        6 => h::RLIMIT_MEMLOCK,
        7 => h::RLIMIT_NPROC,
        8 => h::RLIMIT_NOFILE,
        _ => return None,
    } as c_int)
}

const DARWIN_RLIM_INFINITY: u64 = (1 << 63) - 1;

extern "C" fn getrlimit(d: c_int, out: *mut [u64; 2]) -> c_int {
    let Some(r) = rlimit_resource(d) else {
        return errno::fail(22);
    };
    unsafe {
        let mut l: h::rlimit = std::mem::zeroed();
        if h::getrlimit(r as _, &mut l) < 0 {
            errno::sync();
            return -1;
        }
        let f = |v: u64| {
            if v == h::RLIM_INFINITY {
                DARWIN_RLIM_INFINITY
            } else {
                v
            }
        };
        *out = [f(l.rlim_cur), f(l.rlim_max)];
    }
    0
}

extern "C" fn setrlimit(d: c_int, inp: *const [u64; 2]) -> c_int {
    let Some(r) = rlimit_resource(d) else {
        return errno::fail(22);
    };
    unsafe {
        let f = |v: u64| {
            if v >= DARWIN_RLIM_INFINITY {
                h::RLIM_INFINITY
            } else {
                v
            }
        };
        let l = h::rlimit {
            rlim_cur: f((*inp)[0]),
            rlim_max: f((*inp)[1]),
        };
        if h::setrlimit(r as _, &l) < 0 {
            errno::sync();
            return -1;
        }
    }
    0
}

/// The macOS release the client is told it runs on (macOS 15).
const OS_RELEASE: &str = "24.0.0";
const OS_PRODUCT: &str = "15.0";

/// Darwin's `struct utsname`: five 256-byte fields.
extern "C" fn uname(out: *mut [[u8; 256]; 5]) -> c_int {
    let mut host: h::utsname = unsafe { std::mem::zeroed() };
    unsafe { h::uname(&mut host) };
    let node = unsafe { CStr::from_ptr(host.nodename.as_ptr()) }.to_bytes();
    let fields: [&[u8]; 5] = [
        b"Darwin",
        node,
        OS_RELEASE.as_bytes(),
        b"Darwin Kernel Version 24.0.0",
        b"arm64",
    ];
    let mut u = [[0u8; 256]; 5];
    for (k, f) in fields.iter().enumerate() {
        let n = f.len().min(255);
        u[k][..n].copy_from_slice(&f[..n]);
    }
    unsafe { out.write(u) };
    0
}

/// What `sysctl` answers, by name.
enum Value {
    Int(i32),
    Long(i64),
    Str(String),
    Raw(Vec<u8>),
}

fn cpus() -> i64 {
    unsafe { h::sysconf(h::_SC_NPROCESSORS_ONLN) }.max(1)
}

fn by_name(name: &str) -> Option<Value> {
    let v = by_name_known(name);
    if std::env::var_os("AERIE_TRACE").is_some() {
        match &v {
            None => eprintln!("  sysctl {name}: unknown"),
            Some(Value::Int(i)) => eprintln!("  sysctl {name} = {i}"),
            Some(_) => eprintln!("  sysctl {name}"),
        }
    }
    v
}

fn by_name_known(name: &str) -> Option<Value> {
    Some(match name {
        "hw.ncpu"
        | "hw.activecpu"
        | "hw.logicalcpu"
        | "hw.physicalcpu"
        | "hw.logicalcpu_max"
        | "hw.physicalcpu_max"
        | "hw.perflevel0.logicalcpu"
        | "hw.perflevel0.physicalcpu" => Value::Int(cpus() as i32),
        "hw.nperflevels" => Value::Int(1),
        "hw.memsize" | "hw.memsize_usable" => {
            Value::Long(unsafe { h::sysconf(h::_SC_PHYS_PAGES) * h::sysconf(h::_SC_PAGESIZE) })
        }
        "hw.pagesize" | "vm.pagesize" => Value::Long(PAGE as i64),
        "hw.cachelinesize" => Value::Long(64),
        "hw.l1dcachesize" | "hw.perflevel0.l1dcachesize" => Value::Long(64 << 10),
        "hw.l2cachesize" | "hw.perflevel0.l2cachesize" => Value::Long(1 << 20),
        "hw.l3cachesize" | "hw.perflevel0.l3cachesize" => Value::Long(0),
        "hw.cputype" => Value::Int(0x0100_000c),
        "hw.cpufamily" => Value::Int(0),
        "hw.optional.arm64" | "hw.optional.neon" | "hw.optional.floatingpoint" => Value::Int(1),
        n if n.starts_with("hw.optional.") => Value::Int(cpu_feature(n) as i32),
        "kern.osrelease" => Value::Str(OS_RELEASE.into()),
        "kern.osproductversion" => Value::Str(OS_PRODUCT.into()),
        "kern.ostype" => Value::Str("Darwin".into()),
        "kern.osversion" => Value::Str("24A335".into()),
        "kern.version" => Value::Str("Darwin Kernel Version 24.0.0".into()),
        "kern.hostname" => {
            let mut b = [0u8; 256];
            unsafe { h::gethostname(b.as_mut_ptr() as *mut c_char, 255) };
            Value::Str(
                CStr::from_bytes_until_nul(&b)
                    .map(|c| c.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            )
        }
        "kern.argmax" => Value::Int(1 << 20),
        "kern.maxfilesperproc" | "kern.maxfiles" => Value::Int(1 << 16),
        "kern.boottime" => {
            let mut ts: h::timespec = unsafe { std::mem::zeroed() };
            let mut up: h::timespec = unsafe { std::mem::zeroed() };
            unsafe {
                h::clock_gettime(h::CLOCK_REALTIME, &mut ts);
                h::clock_gettime(h::CLOCK_BOOTTIME, &mut up);
            }
            let boot = ts.tv_sec - up.tv_sec;
            let mut b = Vec::new();
            b.extend_from_slice(&(boot as i64).to_le_bytes());
            b.extend_from_slice(&0i64.to_le_bytes());
            Value::Raw(b)
        }
        "sysctl.proc_translated" => Value::Int(0),
        // Free memory, in percent of all of it.
        "kern.memorystatus_level" => {
            let mut i: h::sysinfo = unsafe { std::mem::zeroed() };
            unsafe { h::sysinfo(&mut i) };
            let total = (i.totalram as u64).max(1);
            let free = i.freeram as u64 + i.bufferram as u64;
            Value::Int((free * 100 / total) as i32)
        }
        "vm.memory_pressure" => Value::Int(0),
        "machdep.cpu.brand_string" => Value::Str("Apple processor".into()),
        "machdep.cpu.core_count" | "machdep.cpu.thread_count" => Value::Int(cpus() as i32),
        _ => return None,
    })
}

/// Whether this CPU has the feature `hw.optional.*` names, from what the
/// kernel reports (`AT_HWCAP`, `AT_HWCAP2`): the real answer, so a phone
/// that lacks something the client was built for is told so.
fn cpu_feature(name: &str) -> bool {
    let (hw, hw2) = unsafe { (h::getauxval(h::AT_HWCAP), h::getauxval(h::AT_HWCAP2)) };
    let bit = |b: u32| hw & (1 << b) != 0;
    let bit2 = |b: u32| hw2 & (1 << b) != 0;
    match name.trim_start_matches("hw.optional.") {
        "arm.FEAT_AES" => bit(3),
        "arm.FEAT_PMULL" => bit(4),
        "arm.FEAT_SHA1" => bit(5),
        "arm.FEAT_SHA256" => bit(6),
        "armv8_crc32" | "arm.FEAT_CRC32" => bit(7),
        "armv8_1_atomics" | "arm.FEAT_LSE" => bit(8),
        "arm.FEAT_FP16" => bit(9) && bit(10),
        "arm.FEAT_RDM" => bit(12),
        "arm.FEAT_JSCVT" => bit(13),
        "arm.FEAT_FCMA" => bit(14),
        "arm.FEAT_LRCPC" => bit(15),
        "arm.FEAT_DPB" => bit(16),
        "arm.FEAT_SHA3" => bit(17),
        "arm.FEAT_SHA512" => bit(21),
        "arm.FEAT_DotProd" => bit(20),
        "arm.FEAT_FHM" => bit(23),
        "arm.FEAT_DIT" => bit(24),
        "arm.FEAT_LSE2" => bit(25),
        "arm.FEAT_LRCPC2" => bit(26),
        "arm.FEAT_FlagM" => bit(27),
        "arm.FEAT_SSBS" => bit(28),
        "arm.FEAT_SB" => bit(29),
        "arm.FEAT_DPB2" => bit2(0),
        "arm.FEAT_FRINTTS" => bit2(8),
        "arm.FEAT_I8MM" => bit2(13),
        "arm.FEAT_BF16" => bit2(14),
        "arm.FEAT_BTI" => bit2(17),
        _ => false,
    }
}

/// Names `sysctlnametomib` has handed out, by their made-up number.
static MIB_NAMES: Mutex<Vec<String>> = Mutex::new(Vec::new());
const MIB_MADE_UP: c_int = 0x0aee;

fn mib_name(mib: &[c_int]) -> Option<String> {
    match mib {
        [MIB_MADE_UP, k] => MIB_NAMES.lock().unwrap().get(*k as usize).cloned(),
        [1, 1] => Some("kern.ostype".into()),
        [1, 2] => Some("kern.osrelease".into()),
        [1, 4] => Some("kern.version".into()),
        [1, 8] => Some("kern.argmax".into()),
        [1, 10] => Some("kern.hostname".into()),
        [1, 21] => Some("kern.boottime".into()),
        [1, 65] => Some("kern.osversion".into()),
        [6, 3] => Some("hw.ncpu".into()),
        [6, 7] => Some("hw.pagesize".into()),
        [6, 24] => Some("hw.memsize".into()),
        [6, 25] => Some("hw.activecpu".into()),
        _ => None,
    }
}

fn answer(v: Value, old: *mut c_void, oldlen: *mut usize) -> c_int {
    let bytes = match v {
        Value::Int(i) => i.to_le_bytes().to_vec(),
        Value::Long(l) => l.to_le_bytes().to_vec(),
        Value::Str(s) => {
            let mut b = s.into_bytes();
            b.push(0);
            b
        }
        Value::Raw(b) => b,
    };
    unsafe {
        if oldlen.is_null() {
            return 0;
        }
        if old.is_null() {
            *oldlen = bytes.len();
            return 0;
        }
        if *oldlen < bytes.len() {
            return errno::fail(12); // ENOMEM
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), old as *mut u8, bytes.len());
        *oldlen = bytes.len();
    }
    0
}

/// `kern.proc.pid.N`: a zeroed `kinfo_proc` (no debugger attached).
fn kinfo_proc(old: *mut c_void, oldlen: *mut usize) -> c_int {
    answer(Value::Raw(vec![0; 648]), old, oldlen)
}

extern "C" fn sysctl(
    mib: *const c_int,
    n: u32,
    old: *mut c_void,
    oldlen: *mut usize,
    _new: *const c_void,
    _newlen: usize,
) -> c_int {
    let mib = unsafe { std::slice::from_raw_parts(mib, n as usize) };
    if mib.len() >= 3 && mib[0] == 1 && mib[1] == 14 {
        return kinfo_proc(old, oldlen);
    }
    match mib_name(mib).and_then(|name| by_name(&name)) {
        Some(v) => answer(v, old, oldlen),
        None => errno::fail(2),
    }
}

extern "C" fn sysctlbyname(
    name: *const c_char,
    old: *mut c_void,
    oldlen: *mut usize,
    _new: *const c_void,
    _newlen: usize,
) -> c_int {
    let n = unsafe { CStr::from_ptr(name).to_string_lossy() };
    match by_name(&n) {
        Some(v) => answer(v, old, oldlen),
        None => errno::fail(2),
    }
}

extern "C" fn sysctlnametomib(name: *const c_char, mib: *mut c_int, len: *mut usize) -> c_int {
    let n = unsafe { CStr::from_ptr(name).to_string_lossy().into_owned() };
    if by_name(&n).is_none() {
        return errno::fail(2);
    }
    let mut names = MIB_NAMES.lock().unwrap();
    let k = names.iter().position(|x| *x == n).unwrap_or_else(|| {
        names.push(n);
        names.len() - 1
    });
    unsafe {
        // No room given: the length is the answer.
        if mib.is_null() {
            *len = 2;
            return 0;
        }
        if *len < 2 {
            return errno::fail(12);
        }
        *mib = MIB_MADE_UP;
        *mib.add(1) = k as c_int;
        *len = 2;
    }
    0
}

/// Darwin's `struct passwd` from the host's.
#[repr(C)]
struct DarwinPasswd {
    name: *mut c_char,
    passwd: *mut c_char,
    uid: u32,
    gid: u32,
    change: i64,
    class: *mut c_char,
    gecos: *mut c_char,
    dir: *mut c_char,
    shell: *mut c_char,
    expire: i64,
}

/// The account the client runs as: the app's own, with the home the
/// loader was given.
fn passwd(
    out: *mut DarwinPasswd,
    buf: *mut c_char,
    len: usize,
    result: *mut *mut DarwinPasswd,
) -> c_int {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/".into());
    let strings = ["player", "", "", "", &home, "/bin/sh"];
    let mut at = 0usize;
    let mut ptrs = [std::ptr::null_mut(); 6];
    for (k, s) in strings.iter().enumerate() {
        if at + s.len() + 1 > len {
            unsafe { *result = std::ptr::null_mut() };
            return 34; // ERANGE
        }
        unsafe {
            std::ptr::copy_nonoverlapping(s.as_ptr() as *const c_char, buf.add(at), s.len());
            *buf.add(at + s.len()) = 0;
            ptrs[k] = buf.add(at);
        }
        at += s.len() + 1;
    }
    unsafe {
        *out = DarwinPasswd {
            name: ptrs[0],
            passwd: ptrs[1],
            uid: h::getuid(),
            gid: h::getgid(),
            change: 0,
            class: ptrs[2],
            gecos: ptrs[3],
            dir: ptrs[4],
            shell: ptrs[5],
            expire: 0,
        };
        *result = out;
    }
    0
}

extern "C" fn getpwuid_r(
    _uid: u32,
    out: *mut DarwinPasswd,
    buf: *mut c_char,
    len: usize,
    result: *mut *mut DarwinPasswd,
) -> c_int {
    passwd(out, buf, len, result)
}

extern "C" fn getpwnam_r(
    _name: *const c_char,
    out: *mut DarwinPasswd,
    buf: *mut c_char,
    len: usize,
    result: *mut *mut DarwinPasswd,
) -> c_int {
    passwd(out, buf, len, result)
}

extern "C" fn strerror(d: c_int) -> *mut c_char {
    unsafe { h::strerror(errno::to_host(d)) }
}

extern "C" fn strerror_r(d: c_int, buf: *mut c_char, len: usize) -> c_int {
    let s = unsafe { CStr::from_ptr(h::strerror(errno::to_host(d))) }.to_bytes();
    if len == 0 {
        return 34;
    }
    let n = s.len().min(len - 1);
    unsafe {
        std::ptr::copy_nonoverlapping(s.as_ptr() as *const c_char, buf, n);
        *buf.add(n) = 0;
    }
    if n < s.len() { 34 } else { 0 }
}

// ---- Mach and virtual memory ---------------------------------------------

const KERN_SUCCESS: c_int = 0;
const KERN_FAILURE: c_int = 5;
const KERN_NO_SPACE: c_int = 3;

extern "C" fn mach_ok() -> c_int {
    KERN_SUCCESS
}
extern "C" fn mach_fail() -> c_int {
    KERN_FAILURE
}
extern "C" fn mach_error(s: *const c_char, code: c_int) {
    let s = if s.is_null() {
        "".into()
    } else {
        unsafe { CStr::from_ptr(s).to_string_lossy() }
    };
    eprintln!("[client mach_error] {s} {code:#x}");
}

/// `vm_allocate(task, &addr, size, flags)`: anywhere (flag 1) or at `addr`.
extern "C" fn vm_allocate(_task: u32, addr: *mut u64, size: u64, flags: c_int) -> c_int {
    unsafe {
        let rw = h::PROT_READ | h::PROT_WRITE;
        let f = h::MAP_PRIVATE | h::MAP_ANONYMOUS;
        let p = if flags & 1 != 0 {
            map_aligned(size as usize, rw, f)
        } else {
            h::mmap(
                *addr as *mut c_void,
                size as usize,
                rw,
                f | MAP_FIXED_NOREPLACE,
                -1,
                0,
            )
        };
        if p == h::MAP_FAILED {
            return KERN_NO_SPACE;
        }
        *addr = p as u64;
    }
    KERN_SUCCESS
}

extern "C" fn vm_deallocate(_task: u32, addr: u64, size: u64) -> c_int {
    unsafe { h::munmap(addr as *mut c_void, size as usize) };
    KERN_SUCCESS
}

// NativeAOT's FlushProcessWriteBuffers lists the task's threads and reads
// each one's registers, which makes every core the process runs on drain
// its stores. Here the barrier happens up front and the list comes back
// empty. `membarrier` does it directly; where it is missing, changing the
// protection of a touched page makes the kernel interrupt every core that
// runs the process.
extern "C" fn task_threads(_task: u32, list: *mut *mut u32, count: *mut u32) -> c_int {
    process_barrier();
    unsafe {
        list.write(std::ptr::null_mut());
        count.write(0);
    }
    KERN_SUCCESS
}

fn process_barrier() {
    const PRIVATE_EXPEDITED: c_int = 1 << 3;
    const REGISTER_PRIVATE_EXPEDITED: c_int = 1 << 4;
    static REGISTERED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let ok = *REGISTERED.get_or_init(|| unsafe {
        h::syscall(h::SYS_membarrier, REGISTER_PRIVATE_EXPEDITED, 0, 0) == 0
    });
    if ok && unsafe { h::syscall(h::SYS_membarrier, PRIVATE_EXPEDITED, 0, 0) } == 0 {
        return;
    }
    static PAGE: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    static LOCK: Mutex<()> = Mutex::new(());
    let page = *PAGE.get_or_init(|| unsafe {
        h::mmap(
            std::ptr::null_mut(),
            4096,
            h::PROT_READ | h::PROT_WRITE,
            h::MAP_PRIVATE | h::MAP_ANONYMOUS,
            -1,
            0,
        ) as usize
    });
    let _g = LOCK.lock().unwrap();
    unsafe {
        h::mprotect(page as *mut c_void, 4096, h::PROT_READ | h::PROT_WRITE);
        std::ptr::write_volatile(page as *mut u8, 1);
        h::mprotect(page as *mut c_void, 4096, h::PROT_NONE);
    }
}

/// mach_absolute_time counts nanoseconds here: the timebase is 1/1.
extern "C" fn mach_absolute_time() -> u64 {
    let mut t = h::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    unsafe { h::clock_gettime(h::CLOCK_MONOTONIC, &mut t) };
    t.tv_sec as u64 * 1_000_000_000 + t.tv_nsec as u64
}

extern "C" fn mach_timebase_info(info: *mut u32) -> c_int {
    unsafe {
        *info = 1;
        *info.add(1) = 1;
    }
    KERN_SUCCESS
}

#[repr(C)]
struct SinCos {
    sin: f32,
    cos: f32,
}

/// Both at once, returned in s0 and s1.
extern "C" fn sincosf_stret(x: f32) -> SinCos {
    SinCos {
        sin: x.sin(),
        cos: x.cos(),
    }
}

extern "C" fn exp10f(x: f32) -> f32 {
    10f32.powf(x)
}

/// Lazy binding's helper: never reached, since every import is bound
/// when an image is loaded.
extern "C" fn dyld_stub_binder() {
    eprintln!("aerie-loader: dyld_stub_binder reached; a lazy import was not bound");
    std::process::abort();
}

/// Maps `size` bytes of `src` at `*target` (or anywhere, with
/// VM_FLAGS_ANYWHERE). NativeAOT uses it to make more copies of its thunk
/// code pages; a copy reads the same as Apple's shared mapping of
/// read-only code. VM_FLAGS_OVERWRITE (0x4000) may replace what is there.
#[allow(clippy::too_many_arguments)]
extern "C" fn vm_remap(
    _task: u32,
    target: *mut u64,
    size: u64,
    _mask: u64,
    flags: c_int,
    _src_task: u32,
    src: u64,
    _copy: bool,
    cur: *mut c_int,
    max: *mut c_int,
    _inherit: u32,
) -> c_int {
    let anywhere = flags & 1 != 0;
    let mut f = h::MAP_PRIVATE | h::MAP_ANONYMOUS;
    let want = if anywhere {
        std::ptr::null_mut()
    } else {
        f |= if flags & 0x4000 != 0 {
            h::MAP_FIXED
        } else {
            MAP_FIXED_NOREPLACE
        };
        unsafe { *target as *mut c_void }
    };
    let len = size as usize;
    unsafe {
        let rw = h::PROT_READ | h::PROT_WRITE;
        let p = if anywhere {
            map_aligned(len, rw, f)
        } else {
            h::mmap(want, len, rw, f, -1, 0)
        };
        if p == h::MAP_FAILED {
            return KERN_NO_SPACE;
        }
        // The source may be code that is not readable as data everywhere;
        // here it always is (images are mapped readable).
        std::ptr::copy_nonoverlapping(src as *const u8, p as *mut u8, len);
        if h::mprotect(p, len, h::PROT_READ | h::PROT_EXEC) != 0 {
            h::munmap(p, len);
            return KERN_NO_SPACE;
        }
        crate::map::clear_icache(p as u64, size);
        *target = p as u64;
        // VM_PROT_READ | VM_PROT_EXECUTE.
        if !cur.is_null() {
            *cur = 5;
        }
        if !max.is_null() {
            *max = 5;
        }
    }
    KERN_SUCCESS
}

// ---- dispatch, blocks, odds and ends -------------------------------------

static ONCE: Mutex<()> = Mutex::new(());

extern "C" fn dispatch_once_f(pred: *mut i64, ctx: *mut c_void, f: extern "C" fn(*mut c_void)) {
    unsafe {
        if std::ptr::read_volatile(pred) == !0 {
            return;
        }
        let _g = ONCE.lock().unwrap();
        if *pred != !0 {
            f(ctx);
            std::sync::atomic::fence(std::sync::atomic::Ordering::Release);
            std::ptr::write_volatile(pred, !0);
        }
    }
}

fn main_queue() -> u64 {
    static Q: OnceLock<u64> = OnceLock::new();
    *Q.get_or_init(|| super::data(&[0; 16]))
}

extern "C" fn dispatch_queue_create(_label: *const c_char, _attr: *const c_void) -> u64 {
    Box::leak(Box::new([0u64; 8])).as_ptr() as u64
}
extern "C" fn dispatch_release(_o: *mut c_void) {}

/// A GCD counting semaphore (quiche uses one to park its event thread).
struct Semaphore {
    count: Mutex<i64>,
    wake: std::sync::Condvar,
}

extern "C" fn dispatch_semaphore_create(value: i64) -> u64 {
    Box::leak(Box::new(Semaphore {
        count: Mutex::new(value),
        wake: std::sync::Condvar::new(),
    })) as *const Semaphore as u64
}

/// `dispatch_semaphore_wait`: decrement, and block while the count is
/// negative. `timeout` is a `dispatch_time_t`; `DISPATCH_TIME_NOW` (0) means
/// do not block (report a timeout instead), anything else waits. Returns 0 on
/// success, non-zero on timeout.
extern "C" fn dispatch_semaphore_wait(sem: u64, timeout: u64) -> i64 {
    let s = unsafe { &*(sem as *const Semaphore) };
    let mut count = s.count.lock().unwrap();
    *count -= 1;
    if *count < 0 {
        if timeout == 0 {
            *count += 1;
            return 1;
        }
        while *count < 0 {
            count = s.wake.wait(count).unwrap();
        }
    }
    0
}

/// `dispatch_semaphore_signal`: increment, and wake a waiter if one was
/// parked. Returns non-zero when it woke a thread, as GCD does.
extern "C" fn dispatch_semaphore_signal(sem: u64) -> i64 {
    let s = unsafe { &*(sem as *const Semaphore) };
    let mut count = s.count.lock().unwrap();
    *count += 1;
    if *count <= 0 {
        s.wake.notify_one();
        1
    } else {
        0
    }
}

/// dyld's image list, as quiche's backtrace/symbolization walks it. Only the
/// images this loader mapped are reported (the host's own libraries answer
/// `dladdr` directly).
extern "C" fn dyld_image_count() -> u32 {
    IMAGES.read().unwrap().len() as u32
}

extern "C" fn dyld_get_image_header(index: u32) -> u64 {
    IMAGES
        .read()
        .unwrap()
        .get(index as usize)
        .map_or(0, |i| i.header)
}

extern "C" fn dyld_get_image_vmaddr_slide(index: u32) -> u64 {
    IMAGES
        .read()
        .unwrap()
        .get(index as usize)
        .map_or(0, |i| i.slide)
}

extern "C" fn dyld_get_image_name(index: u32) -> *const c_char {
    IMAGES
        .read()
        .unwrap()
        .get(index as usize)
        .map_or(std::ptr::null(), |i| i.path.as_ptr())
}

/// Darwin's assertion failure (`assert()` expands to `__assert_rtn`). Report
/// where it fired and abort, as Darwin does; it never returns.
extern "C" fn assert_rtn(
    func: *const c_char,
    file: *const c_char,
    line: c_int,
    expr: *const c_char,
) -> ! {
    let s = |p: *const c_char| {
        if p.is_null() {
            "?".to_owned()
        } else {
            unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
        }
    };
    eprintln!(
        "aerie-loader: assertion failed: ({}), function {}, file {}, line {}",
        s(expr),
        s(func),
        s(file),
        line
    );
    unsafe { h::abort() }
}

/// Darwin's `qsort_r`: the context comes *before* the comparator, and the
/// comparator takes the context first. Sorted here (bionic has no
/// `qsort_r`): a stable sort of the element order, then one copy into place.
type DarwinCmp = extern "C" fn(*mut c_void, *const c_void, *const c_void) -> c_int;
extern "C" fn qsort_r(base: *mut c_void, nmemb: usize, size: usize, thunk: *mut c_void, cmp: DarwinCmp) {
    if nmemb < 2 || size == 0 || base.is_null() {
        return;
    }
    let b = base as *mut u8;
    let at = |i: usize| unsafe { b.add(i * size) as *const c_void };
    let mut order: Vec<usize> = (0..nmemb).collect();
    order.sort_by(|&x, &y| cmp(thunk, at(x), at(y)).cmp(&0));
    let copy = unsafe { std::slice::from_raw_parts(b, nmemb * size) }.to_vec();
    for (dst, &src) in order.iter().enumerate() {
        unsafe { std::ptr::copy_nonoverlapping(copy.as_ptr().add(src * size), b.add(dst * size), size) };
    }
}

/// `pthread_atfork`: the client never forks under the loader, so the handlers
/// would never run; accept and ignore them.
extern "C" fn pthread_atfork(
    _prepare: *const c_void,
    _parent: *const c_void,
    _child: *const c_void,
) -> c_int {
    0
}

/// A dispatch data object: (bytes, size), owned.
#[repr(C)]
struct DispatchData {
    bytes: *mut u8,
    size: usize,
}

extern "C" fn dispatch_data_create(
    buf: *const u8,
    size: usize,
    _q: *const c_void,
    _destructor: *const c_void,
) -> *mut DispatchData {
    let mut v = vec![0u8; size].into_boxed_slice();
    unsafe { std::ptr::copy_nonoverlapping(buf, v.as_mut_ptr(), size) };
    let bytes = Box::leak(v).as_mut_ptr();
    Box::leak(Box::new(DispatchData { bytes, size }))
}

extern "C" fn dispatch_data_create_map(
    d: *mut DispatchData,
    out: *mut *const u8,
    size: *mut usize,
) -> *mut DispatchData {
    unsafe {
        if !out.is_null() {
            *out = (*d).bytes;
        }
        if !size.is_null() {
            *size = (*d).size;
        }
    }
    d
}

extern "C" fn block_object_assign(dest: *mut *const c_void, src: *const c_void, _flags: c_int) {
    unsafe { *dest = src };
}
extern "C" fn block_object_dispose(_o: *const c_void, _flags: c_int) {}

extern "C" fn arc4random_buf(buf: *mut c_void, n: usize) {
    let mut done = 0;
    while done < n {
        let r = unsafe { h::getrandom((buf as *mut u8).add(done) as *mut c_void, n - done, 0) };
        if r > 0 {
            done += r as usize;
        }
    }
}

extern "C" fn availability_version_check(_n: u32, _versions: *const c_void) -> bool {
    true
}

extern "C" fn newlocale(_mask: c_int, _name: *const c_char, _base: *mut c_void) -> u64 {
    // The C locale is the only one used; any non-null value stands for it.
    0x10ca1e
}
extern "C" fn strtod_l(s: *const c_char, end: *mut *mut c_char, _l: *mut c_void) -> f64 {
    unsafe { h::strtod(s, end) }
}
extern "C" fn backtrace(_buf: *mut u64, _n: c_int) -> c_int {
    0
}
extern "C" fn getifaddrs(out: *mut *mut c_void) -> c_int {
    unsafe { *out = std::ptr::null_mut() };
    0
}
extern "C" fn freeifaddrs(_p: *mut c_void) {}
extern "C" fn proc_pidfdinfo() -> c_int {
    0
}
extern "C" fn atexit(f: extern "C" fn()) -> c_int {
    unsafe extern "C" {
        fn __cxa_atexit(f: extern "C" fn(*mut c_void), arg: *mut c_void, dso: *mut c_void)
        -> c_int;
    }
    // Called with an argument it ignores.
    let f: extern "C" fn(*mut c_void) = unsafe { std::mem::transmute(f) };
    unsafe { __cxa_atexit(f, std::ptr::null_mut(), std::ptr::null_mut()) }
}

extern "C" fn exit_now(code: c_int) -> ! {
    unsafe { h::_exit(code) }
}

// ---- data imports ----------------------------------------------------------

/// The host's `stderr` / `stdout` FILE pointers.
fn host_stream(name: &str) -> u64 {
    super::host_symbol(name).map_or(0, |a| unsafe { *(a as *const u64) })
}

fn data_import(name: &str) -> Option<u64> {
    Some(match name {
        "___stderrp" => super::data(&[host_stream("stderr")]),
        "___stdoutp" => super::data(&[host_stream("stdout")]),
        "___stack_chk_guard" => {
            let mut g = 0u64;
            arc4random_buf(&mut g as *mut u64 as *mut c_void, 8);
            super::data(&[g])
        }
        "__DefaultRuneLocale" => *RUNES.get_or_init(rune_locale),
        // A port name for the task itself.
        "_mach_task_self_" => super::data(&[0x103]),
        // The main queue: an object of its own, which dispatch calls here
        // recognise by address.
        "__dispatch_main_q" => main_queue(),
        // Block classes: blocks made by the image point at these; nothing
        // here reads them.
        "__NSConcreteStackBlock" | "__NSConcreteGlobalBlock" | "__NSConcreteMallocBlock" => {
            super::data(&[0; 4])
        }
        "dyld_stub_binder" => crate::addr!(dyld_stub_binder)?,
        _ => return None,
    })
}

/// CoreGraphics' mouse calls, which the client makes when it captures the
/// mouse in a world (its P/Invoke into CoreGraphics). SDL's relative mouse
/// mode does the capturing here, so both only report success (kCGErrorSuccess).
extern "C" fn cg_associate_mouse(_connected: u32) -> i32 {
    0
}

extern "C" fn cg_set_events_suppression(_seconds: f64) -> i32 {
    0
}

pub fn resolve(name: &str) -> Option<u64> {
    if let Some(a) = data_import(name) {
        return Some(a);
    }
    match super::host_name(name) {
        "_dyld_register_func_for_add_image" => crate::addr!(dyld_add_image),
        "_dyld_register_func_for_remove_image" => crate::addr!(dyld_remove_image),
        "getsectiondata" => crate::addr!(getsectiondata),
        "dladdr" => crate::addr!(dladdr),
        "dlopen" => crate::addr!(dlopen),
        "dlsym" => crate::addr!(dlsym),
        "_NSGetExecutablePath" => crate::addr!(nsget_executable_path),
        "CGAssociateMouseAndMouseCursorPosition" => crate::addr!(cg_associate_mouse),
        "CGSetLocalEventsSuppressionInterval" => crate::addr!(cg_set_events_suppression),
        "__memcpy_chk" => crate::addr!(memcpy_chk),
        "__memset_chk" => crate::addr!(memset_chk),
        "__strcat_chk" => crate::addr!(strcat_chk),
        "__strncpy_chk" => crate::addr!(strncpy_chk),
        "__stack_chk_fail" => crate::addr!(stack_chk_fail),
        "__chkstk_darwin" => crate::addr!(aerie_chkstk),
        "bzero" => crate::addr!(bzero),
        "memset_pattern16" => crate::addr!(memset_pattern16),
        "__maskrune" => crate::addr!(maskrune),
        "__tolower" => super::host_symbol("tolower"),
        "sysconf" => crate::addr!(sysconf),
        "getpagesize" => crate::addr!(getpagesize),
        "dlclose" => crate::addr!(dlclose),
        "getrlimit" => crate::addr!(getrlimit),
        "setrlimit" => crate::addr!(setrlimit),
        "uname" => crate::addr!(uname),
        "sysctl" => crate::addr!(sysctl),
        "sysctlbyname" => crate::addr!(sysctlbyname),
        "sysctlnametomib" => crate::addr!(sysctlnametomib),
        "getpwuid_r" => crate::addr!(getpwuid_r),
        "getpwnam_r" => crate::addr!(getpwnam_r),
        "strerror" => crate::addr!(strerror),
        "strerror_r" => crate::addr!(strerror_r),
        "mach_port_deallocate" | "task_set_exception_ports" => crate::addr!(mach_ok),
        "thread_get_register_pointer_values" => crate::addr!(mach_fail),
        "mach_error" => crate::addr!(mach_error),
        "vm_allocate" => crate::addr!(vm_allocate),
        "vm_deallocate" => crate::addr!(vm_deallocate),
        "vm_remap" => crate::addr!(vm_remap),
        "task_threads" => crate::addr!(task_threads),
        "mach_absolute_time" => crate::addr!(mach_absolute_time),
        "mach_timebase_info" => crate::addr!(mach_timebase_info),
        "__sincosf_stret" => crate::addr!(sincosf_stret),
        "__exp10f" => crate::addr!(exp10f),
        "dispatch_once_f" => crate::addr!(dispatch_once_f),
        "dispatch_queue_create" => crate::addr!(dispatch_queue_create),
        "dispatch_release" => crate::addr!(dispatch_release),
        "dispatch_data_create" => crate::addr!(dispatch_data_create),
        "dispatch_data_create_map" => crate::addr!(dispatch_data_create_map),
        "dispatch_semaphore_create" => crate::addr!(dispatch_semaphore_create),
        "dispatch_semaphore_wait" => crate::addr!(dispatch_semaphore_wait),
        "dispatch_semaphore_signal" => crate::addr!(dispatch_semaphore_signal),
        "_dyld_image_count" => crate::addr!(dyld_image_count),
        "_dyld_get_image_header" => crate::addr!(dyld_get_image_header),
        "_dyld_get_image_vmaddr_slide" => crate::addr!(dyld_get_image_vmaddr_slide),
        "_dyld_get_image_name" => crate::addr!(dyld_get_image_name),
        "pthread_atfork" => crate::addr!(pthread_atfork),
        "__assert_rtn" => crate::addr!(assert_rtn),
        "qsort_r" => crate::addr!(qsort_r),
        "_Block_object_assign" => crate::addr!(block_object_assign),
        "_Block_object_dispose" => crate::addr!(block_object_dispose),
        "arc4random_buf" => crate::addr!(arc4random_buf),
        "_availability_version_check" => crate::addr!(availability_version_check),
        "newlocale" => crate::addr!(newlocale),
        "strtod_l" => crate::addr!(strtod_l),
        "backtrace" | "backtrace_from_fp" => crate::addr!(backtrace),
        "getifaddrs" => crate::addr!(getifaddrs),
        "freeifaddrs" => crate::addr!(freeifaddrs),
        "proc_pidfdinfo" => crate::addr!(proc_pidfdinfo),
        "_exit" => crate::addr!(exit_now),
        "atexit" => crate::addr!(atexit),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn character_classes() {
        assert_ne!(maskrune(b' ' as c_int, 0x4000), 0);
        assert_eq!(maskrune(b'a' as c_int, 0x4000), 0);
        assert_ne!(maskrune(b'F' as c_int, 0x1_0000), 0);
    }

    #[test]
    fn sysctl_by_name_and_made_up_mib() {
        let mut v = 0i32;
        let mut len = 4usize;
        assert_eq!(
            sysctlbyname(
                c"hw.ncpu".as_ptr(),
                &mut v as *mut i32 as *mut c_void,
                &mut len,
                std::ptr::null(),
                0
            ),
            0
        );
        assert!(v >= 1);
        let mut mib = [0 as c_int; 4];
        let mut n = 4usize;
        assert_eq!(
            sysctlnametomib(c"kern.osrelease".as_ptr(), mib.as_mut_ptr(), &mut n),
            0
        );
        let mut buf = [0u8; 32];
        let mut len = 32usize;
        assert_eq!(
            sysctl(
                mib.as_ptr(),
                n as u32,
                buf.as_mut_ptr() as *mut c_void,
                &mut len,
                std::ptr::null(),
                0
            ),
            0
        );
        assert_eq!(&buf[..7], b"24.0.0\0");
    }
}

/// Linux's MAP_FIXED_NOREPLACE (4.17+); bionic's libc crate does not export it.
pub(crate) const MAP_FIXED_NOREPLACE: i32 = 0x100000;

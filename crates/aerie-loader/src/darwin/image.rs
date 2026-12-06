//! Loading one Mach-O image (the executable, or a bundled library with no
//! native build, such as Noesis): map it, answer each import by the
//! library it names, register it with the dyld layer, and hand back what
//! must run before it is used.

use std::ffi::{CString, c_void};
use std::sync::OnceLock;

use crate::fixups::Fixups;
use crate::macho::Image;
use crate::map::Mapped;
use crate::stubs::{self, Stubs};

pub struct Loaded {
    pub mapped: Mapped,
    /// The Mach-O header's address: what dlopen hands out for it.
    pub header: u64,
    /// The entry point (executables).
    pub entry: Option<u64>,
    /// Initializers, in order.
    pub inits: Vec<u64>,
}

fn dlopen_global(names: &[&str]) -> bool {
    names.iter().any(|n| {
        let c = CString::new(*n).unwrap();
        !unsafe { libc::dlopen(c.as_ptr(), libc::RTLD_NOW | libc::RTLD_GLOBAL) }.is_null()
    })
}

/// The host's C++ library, loaded once so its names resolve. On glibc
/// systems this is LLVM's libc++, whose names (`std::__1`) are the ones
/// macOS uses.
fn cxx_ready() -> bool {
    !cxx_handles().is_empty()
}

/// Handles of the host's C++ libraries. On Android `dlsym(RTLD_DEFAULT)`
/// does not see a library the app opened, so names are looked up in these.
pub(crate) fn cxx_handles() -> &'static [usize] {
    static H: OnceLock<Vec<usize>> = OnceLock::new();
    H.get_or_init(|| {
        let mut h = Vec::new();
        for n in ["libc++abi.so.1", "libc++abi.so", "libc++.so.1", "libc++.so", "libc++_shared.so"] {
            let c = CString::new(n).unwrap();
            let p = unsafe { libc::dlopen(c.as_ptr(), libc::RTLD_NOW | libc::RTLD_GLOBAL) };
            if !p.is_null() {
                h.push(p as usize);
            }
        }
        if h.is_empty() {
            eprintln!("aerie-loader: no host libc++; C++ imports stay unanswered");
        }
        h
    })
}

/// `name` (host spelling) from the host's C++ libraries, else the default scope.
pub(crate) fn cxx_lookup(name: &str) -> Option<u64> {
    let c = CString::new(name).ok()?;
    for &h in cxx_handles() {
        let a = unsafe { libc::dlsym(h as *mut c_void, c.as_ptr()) };
        if !a.is_null() {
            return Some(a as u64);
        }
    }
    let a = unsafe { libc::dlsym(libc::RTLD_DEFAULT, c.as_ptr()) };
    (!a.is_null()).then_some(a as u64)
}

/// The host's OpenGL entry points: `$AERIE_GL_LIB`, else the GL dispatch
/// library that works with an EGL context.
fn gl_library() -> *mut c_void {
    static LIB: OnceLock<usize> = OnceLock::new();
    *LIB.get_or_init(|| {
        let names = match std::env::var("AERIE_GL_LIB") {
            Ok(n) => vec![n],
            Err(_) if super::gl::es() => {
                vec!["libGLESv2.so".to_owned(), "libGLESv2.so.2".to_owned()]
            }
            Err(_) => vec!["libOpenGL.so.0".to_owned(), "libGL.so.1".to_owned()],
        };
        for n in names {
            let c = CString::new(n).unwrap();
            let h = unsafe { libc::dlopen(c.as_ptr(), libc::RTLD_NOW | libc::RTLD_GLOBAL) };
            if !h.is_null() {
                return h as usize;
            }
        }
        eprintln!("aerie-loader: no host OpenGL library");
        0
    }) as *mut c_void
}

/// GL function `name` (Darwin spelling) as the client gets it: through the
/// translation layer (`gl`).
pub(crate) fn gl_symbol(name: &str) -> Option<u64> {
    let a = super::gl::lookup(super::host_name(name));
    (a != 0).then_some(a)
}

/// The host GL library's own `name` (host spelling), 0 when it has none.
pub(crate) fn host_gl(name: &str) -> u64 {
    let lib = gl_library();
    if lib.is_null() {
        return 0;
    }
    let Ok(c) = CString::new(name) else { return 0 };
    unsafe { libc::dlsym(lib, c.as_ptr()) as u64 }
}

// libc++'s std::mutex holds a pthread mutex that code built against macOS
// initializes inline with Darwin's signature; the pthread layer knows it.
extern "C" fn mutex_lock(m: *mut c_void) {
    super::pthread::lock(m);
}
extern "C" fn mutex_unlock(m: *mut c_void) {
    super::pthread::unlock(m);
}
extern "C" fn mutex_try_lock(m: *mut c_void) -> bool {
    super::pthread::try_lock(m)
}
extern "C" fn mutex_destroy(_m: *mut c_void) {}

fn cxx_symbol(name: &str) -> Option<u64> {
    match name {
        "__ZNSt3__15mutex4lockEv" => return crate::addr!(mutex_lock),
        "__ZNSt3__15mutex6unlockEv" => return crate::addr!(mutex_unlock),
        "__ZNSt3__15mutex8try_lockEv" => return crate::addr!(mutex_try_lock),
        "__ZNSt3__15mutexD1Ev" | "__ZNSt3__15mutexD2Ev" => return crate::addr!(mutex_destroy),
        _ => {}
    }
    if !cxx_ready() {
        return None;
    }
    // One leading underscore is Mach-O's; the rest is the C++ name.
    cxx_lookup(&name[1..]).or_else(|| cxx_lookup(&ndk_name(&name[1..])?))
}

/// Android's libc++ is LLVM's with `std::__ndk1` as its inline namespace
/// where macOS has `std::__1`; the mangled name differs only there (one
/// component either way, so substitutions stay valid). `None` when the
/// name has no `std::__1`.
fn ndk_name(name: &str) -> Option<String> {
    name.contains("St3__1").then(|| name.replace("St3__1", "St6__ndk1"))
}

/// The answer to import `name` from library `lib` (its short name).
pub fn answer(lib: &str, name: &str) -> Option<u64> {
    match lib {
        "OpenGL" => gl_symbol(name),
        "libc++" | "libc++abi" => cxx_symbol(name).or_else(|| super::resolve(name)),
        _ => super::resolve(name),
    }
}

/// Loads the image in `data` (kept for the life of the process), found at
/// `path`. `main`: it is the executable.
pub fn load(data: &'static [u8], path: &str, main: bool) -> Result<Loaded, String> {
    let img = Image::parse(data).map_err(|e| e.0)?;
    let fx = Fixups::read(&img).map_err(|e| e.0)?;
    let libs: Vec<String> = fx
        .by_dylib(&img)
        .iter()
        .map(|(l, _)| l.to_string())
        .collect();
    let names: Vec<String> = fx.imports.iter().map(|i| i.name.clone()).collect();
    let st = Stubs::new(names.clone()).map_err(|e| format!("stubs: {e}"))?;
    let tracing = std::env::var_os("AERIE_TRACE").is_some();
    let mut targets = vec![0u64; names.len()];
    let mut missing = Vec::new();
    let m = crate::map::map(&img, &fx, |k| {
        if let Some(a) = answer(&libs[k], &names[k]) {
            // Calls that must keep every register are not traced.
            let keeps_all = matches!(names[k].as_str(), "__tlv_bootstrap" | "___chkstk_darwin");
            if tracing && !keeps_all && !stubs::is_data(&names[k]) && libs[k] != "OpenGL" {
                targets[k] = a;
                return Ok(st.addr(k));
            }
            return Ok(a);
        }
        missing.push(format!("{}:{}", libs[k], names[k]));
        Ok(if stubs::is_data(&names[k]) {
            stubs::data_block()
        } else {
            st.addr(k)
        })
    })
    .map_err(|e| e.0)?;
    let leaf = path.rsplit('/').next().unwrap_or(path);
    eprintln!(
        "{leaf}: {} of {} imports answered; mapped at {:#x}",
        names.len() - missing.len(),
        names.len(),
        m.base
    );
    if std::env::var_os("AERIE_MISSING").is_some() {
        missing.sort();
        eprintln!("{leaf} unanswered: {}", missing.join(" "));
    }
    if tracing {
        st.trace(&targets);
    }
    super::tlv::setup(&img, &m);
    let text = img.segment("__TEXT").map_or(img.base(), |s| s.vmaddr);
    let header = m.addr(text);
    if main {
        super::sys::set_executable(path);
    }
    let exports = crate::opcodes::image_exports(&img)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(n, e)| match e {
            crate::opcodes::Export::Here(off) => Some((n, m.base + off)),
            _ => None,
        })
        .collect();
    super::sys::register(super::sys::Loaded {
        path: CString::new(path).unwrap_or_default(),
        header,
        slide: m.base.wrapping_sub(m.linked_base),
        span: m.span,
        sections: img
            .segments
            .iter()
            .flat_map(|s| {
                s.sections
                    .iter()
                    .map(move |c| (s.name.clone(), c.name.clone(), c.addr, c.size))
            })
            .map(|(sg, sc, a, sz)| (sg, sc, m.addr(a), sz))
            .collect(),
        exports,
    });
    if std::env::var_os("AERIE_QEMU").is_some() {
        let n = crate::map::qemu_rcpc_workaround(&img, &m);
        eprintln!("{leaf}: qemu: {n} LDAPUR/STLUR rewritten as LDUR/STUR");
    }
    let inits = crate::map::initializers(&img, &m);
    Ok(Loaded {
        header,
        entry: img.entry.map(|e| header + e),
        inits,
        mapped: m,
    })
}

/// Loads the bundled library at `path` and runs its initializers: for
/// dlopen of a library that has no native build.
pub fn open_library(path: &str) -> Option<u64> {
    let data = std::fs::read(path).ok()?;
    let data: &'static [u8] = Box::leak(data.into_boxed_slice());
    let data = crate::macho::arm64_slice(data).ok()?;
    let lib = match load(data, path, false) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("aerie-loader: {path}: {e}");
            return None;
        }
    };
    for i in &lib.inits {
        let f: extern "C" fn(i32, u64, u64, u64) = unsafe { std::mem::transmute(*i as usize) };
        f(0, 0, 0, 0);
    }
    Some(lib.header)
}

#[cfg(test)]
mod ndk_tests {
    #[test]
    fn std_1_becomes_ndk1() {
        assert_eq!(
            super::ndk_name("_ZNSt3__115recursive_mutexC1Ev").as_deref(),
            Some("_ZNSt6__ndk115recursive_mutexC1Ev")
        );
        assert_eq!(super::ndk_name("_Znwm"), None);
    }
}

//! Map a bundled Mach-O dylib through the loader, run its initializers, and
//! call one exported function to prove the mapping actually works at
//! runtime (fixups, TLV, the Darwin runtime its init code touches) — not
//! just that its imports resolve. Arm64 only (run under qemu-aarch64).
//!
//!   AERIE_QEMU=1 cargo run -p aerie-loader --example runlib -- \
//!       libquiche.dylib quiche_version
//!
//! The chosen symbol must be a `const char *(*)(void)` (e.g. quiche_version).

use std::ffi::{CStr, c_char};

use aerie_loader::darwin::{image, sys};

fn main() {
    let mut args = std::env::args().skip(1);
    let path = args.next().expect("usage: runlib <dylib> <symbol>");
    let sym = args.next().expect("usage: runlib <dylib> <symbol>");

    let header = image::open_library(&path).expect("open_library failed");
    eprintln!("mapped + initialized {path}, header {header:#x}");

    let dlsym_addr = sys::resolve("dlsym").expect("no dlsym shim");
    let dlsym: extern "C" fn(u64, *const c_char) -> u64 =
        unsafe { std::mem::transmute(dlsym_addr as usize) };

    let csym = std::ffi::CString::new(sym.clone()).unwrap();
    let fptr = dlsym(header, csym.as_ptr());
    if fptr == 0 {
        eprintln!("symbol {sym} not found in {path}");
        std::process::exit(1);
    }

    let f: extern "C" fn() -> *const c_char = unsafe { std::mem::transmute(fptr as usize) };
    let ret = f();
    if ret.is_null() {
        println!("{sym}() returned NULL");
    } else {
        let s = unsafe { CStr::from_ptr(ret) }.to_string_lossy();
        println!("{sym}() = {s:?}");
    }
    println!("OK: {path} runs under the loader \u{2713}");
}

//! Imports with no implementation yet. Each function import gets a small
//! stub of its own that stops the program and names it, so a run shows
//! exactly which missing import was reached first. Data imports get a
//! zeroed block.

use std::sync::OnceLock;

/// Bytes per stub (keeps each stub's literal 8-byte aligned).
const STUB: usize = 32;

static NAMES: OnceLock<Vec<String>> = OnceLock::new();

/// Whether an import is data (a variable, a constant, a class) rather than
/// a function, by the naming conventions of Apple's libraries.
pub fn is_data(name: &str) -> bool {
    const DATA: [&str; 9] = [
        "___stack_chk_guard",
        "___stderrp",
        "___stdoutp",
        "__DefaultRuneLocale",
        "_mach_task_self_",
        "___CFConstantStringClassReference",
        "__NSConcreteStackBlock",
        "__NSConcreteGlobalBlock",
        "__nw_content_context_default_message",
    ];
    DATA.contains(&name)
        || name.starts_with("_kCF")
        || name.starts_with("_kSec")
        || name.starts_with("_OBJC_CLASS_$_")
        || name.ends_with("_oid_desc")
        || name == "__nw_parameters_configure_protocol_default_configuration"
        || name == "__nw_parameters_configure_protocol_disable"
}

/// Stubs for the imports `names` (one each, by index), in new executable
/// memory; the address of stub `k` is `base + k * STUB`.
pub struct Stubs {
    pub base: u64,
}

impl Stubs {
    pub fn new(names: Vec<String>) -> std::io::Result<Stubs> {
        let n = names.len().max(1);
        let len = (n * STUB).div_ceil(0x4000) * 0x4000;
        let p = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        if p == libc::MAP_FAILED {
            return Err(std::io::Error::last_os_error());
        }
        let common = trap_common();
        for k in 0..names.len() {
            let words: [u32; 4] = [
                0xd280_0010 | ((k as u32) & 0xffff) << 5, // movz x16, #k
                0x5800_0071,                              // ldr x17, [pc, #12]
                0xd61f_0220,                              // br x17
                0xd503_201f,                              // nop
            ];
            unsafe {
                let at = (p as *mut u8).add(k * STUB);
                for (i, w) in words.iter().enumerate() {
                    (at.add(4 * i) as *mut u32).write(*w);
                }
                (at.add(16) as *mut u64).write(common);
            }
        }
        if unsafe { libc::mprotect(p, len, libc::PROT_READ | libc::PROT_EXEC) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        crate::map::clear_icache(p as u64, len as u64);
        let _ = NAMES.set(names);
        Ok(Stubs { base: p as u64 })
    }

    pub fn addr(&self, k: usize) -> u64 {
        self.base + (k * STUB) as u64
    }
}

/// A zeroed block standing for a data import.
pub fn data_block() -> u64 {
    Box::leak(vec![0u64; 64].into_boxed_slice()).as_ptr() as u64
}

#[unsafe(no_mangle)]
extern "C" fn aerie_missing(k: u64) -> ! {
    let name = NAMES
        .get()
        .and_then(|n| n.get(k as usize))
        .map_or("?", |s| s.as_str());
    eprintln!(
        "aerie-loader: the client called {name} (import {k}), which has no implementation yet"
    );
    std::process::exit(3)
}

#[cfg(target_arch = "aarch64")]
std::arch::global_asm!(
    ".global aerie_trap_common",
    "aerie_trap_common:",
    "mov x0, x16",
    "b aerie_missing",
);

#[cfg(target_arch = "aarch64")]
fn trap_common() -> u64 {
    unsafe extern "C" {
        fn aerie_trap_common();
    }
    aerie_trap_common as usize as u64
}

#[cfg(not(target_arch = "aarch64"))]
fn trap_common() -> u64 {
    aerie_missing as *const () as usize as u64
}

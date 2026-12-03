//! Imports with no implementation yet. Each function import gets a small
//! stub of its own that stops the program and names it, so a run shows
//! exactly which missing import was reached first. Data imports get a
//! zeroed block.

use std::sync::RwLock;

/// Bytes per stub (keeps each stub's literal 8-byte aligned).
const STUB: usize = 32;

/// Every image's import names, one after another: stub sets number their
/// imports from where theirs start.
static NAMES: RwLock<Vec<String>> = RwLock::new(Vec::new());

/// With tracing on: where each import really goes (0: nowhere yet), in the
/// same numbering.
static TARGETS: RwLock<Vec<u64>> = RwLock::new(Vec::new());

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
    /// The number of this set's first import across all sets.
    pub first: usize,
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
        let first = {
            let mut all = NAMES.write().unwrap();
            let first = all.len();
            all.extend(names.iter().cloned());
            TARGETS.write().unwrap().resize(all.len(), 0);
            first
        };
        for k in 0..names.len() {
            let g = (first + k) as u32;
            let words: [u32; 4] = [
                0xd280_0010 | (g & 0xffff) << 5, // movz x16, #g
                0x5800_0071,                     // ldr x17, [pc, #12]
                0xd61f_0220,                     // br x17
                0xd503_201f,                     // nop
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
        Ok(Stubs {
            base: p as u64,
            first,
        })
    }

    /// Sends every call to this set's imports through their stubs, which
    /// log the name and go on to `targets[k]` (no target: still stops).
    pub fn trace(&self, targets: &[u64]) {
        let mut t = TARGETS.write().unwrap();
        t[self.first..self.first + targets.len()].copy_from_slice(targets);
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
        .read()
        .unwrap()
        .get(k as usize)
        .cloned()
        .unwrap_or_else(|| "?".into());
    eprintln!(
        "aerie-loader: the client called {name} (import {k}), which has no implementation yet"
    );
    std::process::exit(3)
}

/// A stub was reached: with tracing, log it and return where to go on.
#[unsafe(no_mangle)]
extern "C" fn aerie_stub_reached(k: u64, caller: u64) -> u64 {
    let target = TARGETS
        .read()
        .unwrap()
        .get(k as usize)
        .copied()
        .unwrap_or(0);
    if target == 0 {
        aerie_missing(k);
    }
    let name = NAMES
        .read()
        .unwrap()
        .get(k as usize)
        .cloned()
        .unwrap_or_else(|| "?".into());
    let tid = unsafe { libc::gettid() };
    eprintln!("[{tid}] {name} from {caller:#x}");
    target
}

// Keeps the argument registers (x0-x8, q0-q7) and the stack as they were,
// so the call goes on exactly as the client made it.
#[cfg(target_arch = "aarch64")]
std::arch::global_asm!(
    ".global aerie_trap_common",
    "aerie_trap_common:",
    "sub sp, sp, #224",
    "stp x0, x1, [sp, #0]",
    "stp x2, x3, [sp, #16]",
    "stp x4, x5, [sp, #32]",
    "stp x6, x7, [sp, #48]",
    "stp x8, x30, [sp, #64]",
    "stp x29, x18, [sp, #80]",
    "stp q0, q1, [sp, #96]",
    "stp q2, q3, [sp, #128]",
    "stp q4, q5, [sp, #160]",
    "stp q6, q7, [sp, #192]",
    "mov x0, x16",
    "mov x1, x30",
    "bl aerie_stub_reached",
    "mov x17, x0",
    "ldp q6, q7, [sp, #192]",
    "ldp q4, q5, [sp, #160]",
    "ldp q2, q3, [sp, #128]",
    "ldp q0, q1, [sp, #96]",
    "ldp x29, x18, [sp, #80]",
    "ldp x8, x30, [sp, #64]",
    "ldp x6, x7, [sp, #48]",
    "ldp x4, x5, [sp, #32]",
    "ldp x2, x3, [sp, #16]",
    "ldp x0, x1, [sp, #0]",
    "add sp, sp, #224",
    "br x17",
);

#[cfg(target_arch = "aarch64")]
fn trap_common() -> u64 {
    unsafe extern "C" {
        fn aerie_trap_common();
    }
    aerie_trap_common as *const () as usize as u64
}

#[cfg(not(target_arch = "aarch64"))]
fn trap_common() -> u64 {
    aerie_missing as *const () as usize as u64
}

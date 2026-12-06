//! Thread-local variables. A Darwin image keeps each thread-local variable
//! as a descriptor `{thunk, key, offset}` in its `__thread_vars` section;
//! code calls `thunk(descriptor)` and gets the variable's address in this
//! thread, with every other register kept. The thunk is bound to
//! `__tlv_bootstrap`; here that is `aerie_tlv_get_addr`, the key names the
//! image's template (its `__thread_data` and `__thread_bss`) and each
//! thread gets its own copy of the template the first time it asks.

use std::ffi::c_void;
use std::sync::{OnceLock, RwLock};

use crate::macho::Image;
use crate::map::Mapped;

const S_THREAD_LOCAL_REGULAR: u32 = 0x11;
const S_THREAD_LOCAL_ZEROFILL: u32 = 0x12;
const S_THREAD_LOCAL_VARIABLES: u32 = 0x13;

struct Template {
    init: Vec<u8>,
    size: usize,
}

static TEMPLATES: RwLock<Vec<Template>> = RwLock::new(Vec::new());

/// Per thread: each image's block, and the destructors registered with
/// `_tlv_atexit`, run (last first) when the thread ends.
struct Blocks {
    blocks: Vec<*mut u8>,
    exits: Vec<(extern "C" fn(*mut u8), *mut u8)>,
    errno: i32,
}

// The thread's `Blocks` lives only in a host thread-specific key, never in
// a Rust thread-local: on Android those are pthread keys too, made before
// ours, so their destructors run first and a destructor of the client's
// would find a fresh, empty state. Its own copy of the runtime's `Thread`
// would then stay linked in the GC's thread list after the block is
// freed. While the client's destructors run the key points at the state
// again, so they see their own variables; if a later destructor asks
// again after the state is gone, a fresh one is made and the host runs
// the key's cleanup once more.
static KEY: OnceLock<libc::pthread_key_t> = OnceLock::new();

fn key() -> libc::pthread_key_t {
    *KEY.get_or_init(|| {
        let mut k = 0;
        unsafe { libc::pthread_key_create(&mut k, Some(cleanup)) };
        k
    })
}

fn state() -> *mut Blocks {
    let k = key();
    let p = unsafe { libc::pthread_getspecific(k) } as *mut Blocks;
    if !p.is_null() {
        return p;
    }
    let b = Box::into_raw(Box::new(Blocks {
        blocks: Vec::new(),
        exits: Vec::new(),
        errno: 0,
    }));
    unsafe { libc::pthread_setspecific(k, b as *const c_void) };
    b
}

extern "C" fn cleanup(p: *mut c_void) {
    let b = p as *mut Blocks;
    let k = key();
    unsafe { libc::pthread_setspecific(k, p) };
    // Destructors may register more destructors and use their variables,
    // so the state stays in place until none are left.
    loop {
        let next = unsafe { (*b).exits.pop() };
        match next {
            Some((f, arg)) => f(arg),
            None => break,
        }
    }
    unsafe { libc::pthread_setspecific(k, std::ptr::null()) };
    let b = unsafe { Box::from_raw(b) };
    let t = TEMPLATES.read().unwrap();
    for (k, p) in b.blocks.iter().enumerate() {
        if !p.is_null() {
            let size = t.get(k).map_or(1, |t| t.size.max(1));
            unsafe { drop(Vec::from_raw_parts(*p, size, size)) };
        }
    }
}

/// The client's errno in this thread: kept with its thread-local variables,
/// so it stays usable for as long as they do while the thread ends.
pub fn errno() -> *mut i32 {
    unsafe { &mut (*state()).errno }
}

/// Prepares image `img` (mapped as `m`, fixups applied): records its
/// template and gives each of its descriptors the template's key.
pub fn setup(img: &Image, m: &Mapped) {
    let sections: Vec<_> = img
        .segments
        .iter()
        .flat_map(|s| s.sections.iter())
        .collect();
    let data: Vec<_> = sections
        .iter()
        .filter(|s| {
            matches!(
                s.flags & 0xff,
                S_THREAD_LOCAL_REGULAR | S_THREAD_LOCAL_ZEROFILL
            )
        })
        .collect();
    let vars: Vec<_> = sections
        .iter()
        .filter(|s| s.flags & 0xff == S_THREAD_LOCAL_VARIABLES)
        .collect();
    if vars.is_empty() {
        return;
    }
    let start = data.iter().map(|s| s.addr).min().unwrap_or(0);
    let end = data.iter().map(|s| s.addr + s.size).max().unwrap_or(start);
    let mut init = vec![0u8; (end - start) as usize];
    for s in data
        .iter()
        .filter(|s| s.flags & 0xff == S_THREAD_LOCAL_REGULAR)
    {
        let at = (s.addr - start) as usize;
        unsafe {
            std::ptr::copy_nonoverlapping(
                m.addr(s.addr) as *const u8,
                init[at..].as_mut_ptr(),
                s.size as usize,
            );
        }
    }
    let mut t = TEMPLATES.write().unwrap();
    let key = t.len() as u64;
    t.push(Template {
        size: init.len(),
        init,
    });
    for s in vars {
        for k in 0..s.size / 24 {
            let desc = m.addr(s.addr) + k * 24;
            unsafe { ((desc + 8) as *mut u64).write(key) };
        }
    }
}

/// The address of the variable `desc` names, in this thread.
extern "C" fn tlv_addr(desc: *const u64) -> u64 {
    let (key, offset) = unsafe { (*desc.add(1) as usize, *desc.add(2)) };
    let b = unsafe { &mut *state() };
    if b.blocks.len() <= key {
        b.blocks.resize(key + 1, std::ptr::null_mut());
    }
    if b.blocks[key].is_null() {
        let t = TEMPLATES.read().unwrap();
        let mut block = t[key].init.clone();
        block.resize(t[key].size.max(1), 0);
        let mut block = std::mem::ManuallyDrop::new(block.into_boxed_slice().into_vec());
        b.blocks[key] = block.as_mut_ptr();
    }
    b.blocks[key] as u64 + offset
}

extern "C" fn tlv_atexit(f: extern "C" fn(*mut u8), arg: *mut u8) {
    unsafe { (*state()).exits.push((f, arg)) };
}

// The thunk: x0 is the descriptor; every register but x0 comes back as it
// was (x1-x18, x30, all of v0-v31 and the flags are saved around the call).
std::arch::global_asm!(
    ".global aerie_tlv_get_addr",
    ".p2align 2",
    "aerie_tlv_get_addr:",
    "sub sp, sp, #688",
    "stp x1, x2, [sp, #0]",
    "stp x3, x4, [sp, #16]",
    "stp x5, x6, [sp, #32]",
    "stp x7, x8, [sp, #48]",
    "stp x9, x10, [sp, #64]",
    "stp x11, x12, [sp, #80]",
    "stp x13, x14, [sp, #96]",
    "stp x15, x16, [sp, #112]",
    "stp x17, x18, [sp, #128]",
    "stp x29, x30, [sp, #144]",
    "stp q0, q1, [sp, #160]",
    "stp q2, q3, [sp, #192]",
    "stp q4, q5, [sp, #224]",
    "stp q6, q7, [sp, #256]",
    "stp q8, q9, [sp, #288]",
    "stp q10, q11, [sp, #320]",
    "stp q12, q13, [sp, #352]",
    "stp q14, q15, [sp, #384]",
    "stp q16, q17, [sp, #416]",
    "stp q18, q19, [sp, #448]",
    "stp q20, q21, [sp, #480]",
    "stp q22, q23, [sp, #512]",
    "stp q24, q25, [sp, #544]",
    "stp q26, q27, [sp, #576]",
    "stp q28, q29, [sp, #608]",
    "stp q30, q31, [sp, #640]",
    "mrs x9, nzcv",
    "str x9, [sp, #672]",
    "add x29, sp, #144",
    "bl {f}",
    "ldr x9, [sp, #672]",
    "msr nzcv, x9",
    "ldp q0, q1, [sp, #160]",
    "ldp q2, q3, [sp, #192]",
    "ldp q4, q5, [sp, #224]",
    "ldp q6, q7, [sp, #256]",
    "ldp q8, q9, [sp, #288]",
    "ldp q10, q11, [sp, #320]",
    "ldp q12, q13, [sp, #352]",
    "ldp q14, q15, [sp, #384]",
    "ldp q16, q17, [sp, #416]",
    "ldp q18, q19, [sp, #448]",
    "ldp q20, q21, [sp, #480]",
    "ldp q22, q23, [sp, #512]",
    "ldp q24, q25, [sp, #544]",
    "ldp q26, q27, [sp, #576]",
    "ldp q28, q29, [sp, #608]",
    "ldp q30, q31, [sp, #640]",
    "ldp x1, x2, [sp, #0]",
    "ldp x3, x4, [sp, #16]",
    "ldp x5, x6, [sp, #32]",
    "ldp x7, x8, [sp, #48]",
    "ldp x9, x10, [sp, #64]",
    "ldp x11, x12, [sp, #80]",
    "ldp x13, x14, [sp, #96]",
    "ldp x15, x16, [sp, #112]",
    "ldp x17, x18, [sp, #128]",
    "ldp x29, x30, [sp, #144]",
    "add sp, sp, #688",
    "ret",
    f = sym tlv_addr,
);

unsafe extern "C" {
    fn aerie_tlv_get_addr();
}

pub fn resolve(name: &str) -> Option<u64> {
    match name {
        "__tlv_bootstrap" => crate::addr!(aerie_tlv_get_addr),
        "___tlv_atexit" | "__tlv_atexit" => crate::addr!(tlv_atexit),
        _ => None,
    }
}

//! The Darwin system interface the macOS client was built against,
//! answered on Linux and Android (bionic). Each import is either the host's
//! own function (same arguments, same meaning), a shim that translates
//! (constants, structure layouts, variadic arguments, which Apple's arm64
//! ABI passes on the stack), or data. Anything else keeps its trap stub, so
//! a run stops at the first import nobody has answered yet.

use std::ffi::CString;

pub mod cc;
pub mod cf;
pub mod codec;
pub mod errno;
pub mod fs;
pub mod gl;
pub mod image;
pub mod input;
pub mod net;
pub mod objc;
pub mod pthread;
pub mod sec;
pub mod signal;
pub mod sys;
pub mod time;
pub mod tls;
pub mod tlv;
pub mod va;

/// A Darwin symbol name as the host spells it: no leading underscore, no
/// `$NOCANCEL`-style variant suffix.
pub fn host_name(name: &str) -> &str {
    let n = name.strip_prefix('_').unwrap_or(name);
    n.split('$').next().unwrap_or(n)
}

/// Host functions whose arguments, results and meaning are the same on
/// both systems (errno aside: `___error` translates it when it is read).
const SAME: &[&str] = &[
    // memory and strings
    "memchr",
    "memcmp",
    "memcpy",
    "memmove",
    "memset",
    "strcat",
    "strchr",
    "strcmp",
    "strcpy",
    "strdup",
    "strlen",
    "strncat",
    "strncmp",
    "strncpy",
    "strrchr",
    "strstr",
    "strcasecmp",
    "strtok_r",
    "strtol",
    "strtoll",
    "strtoull",
    "bsearch",
    "qsort",
    "tolower",
    "clock",
    // allocation
    "malloc",
    "calloc",
    "realloc",
    "free",
    "aligned_alloc",
    "posix_memalign",
    // math
    "acosf",
    "asin",
    "asinf",
    "atan2",
    "atan2f",
    "cbrt",
    "cbrtf",
    "cos",
    "cosf",
    "expf",
    "fmod",
    "fmodf",
    "log",
    "log10f",
    "log2",
    "log2f",
    "logf",
    "pow",
    "powf",
    "sin",
    "sinf",
    "tan",
    "tanf",
    "tanh",
    // process
    "getenv",
    "getpid",
    "getentropy",
    "atanf",
    "exp2f",
    "puts",
    "rand",
    "srand",
    "closedir",
    "gethostname",
    "getgroups",
    "setgroups",
    "getgrouplist",
    "getegid",
    "geteuid",
    "getsid",
    "setsid",
    "setuid",
    "setgid",
    "__cxa_atexit",
    "abort",
    "exit",
    "_exit",
    "sched_yield",
    "getpriority",
    "setpriority",
    "getrusage",
    "fork",
    "execv",
    "execve",
    "waitpid",
    "waitid",
    // files (flags and structures that differ are shimmed elsewhere)
    "close",
    "read",
    "write",
    "writev",
    "pread",
    "pwrite",
    "preadv",
    "pwritev",
    "lseek",
    "dirfd",
    "dup2",
    "pipe",
    "isatty",
    "ftruncate",
    "chdir",
    "getcwd",
    "rmdir",
    "unlink",
    "rename",
    "link",
    "readlink",
    "mkdir",
    "access",
    "sync",
    "flock",
    "fsync",
    "msync",
    "madvise",
    "munmap",
    "mprotect",
    "mkstemps",
    "realpath",
    "futimens",
    "utimensat",
    "tcgetattr",
    "tcsetattr",
    // stdio (FILE* are the host's)
    "fopen",
    "fclose",
    "fflush",
    "fputs",
    "fputc",
    "perror",
    "fread",
    "fwrite",
    "fseek",
    "ftell",
    "feof",
    "ferror",
    "fgets",
    "rewind",
    "getline",
    // time
    "time",
    "gettimeofday",
    "nanosleep",
    "gmtime_r",
    "timegm",
    "strftime",
    // threads (Darwin's structures are at least as large as bionic's)
    "pthread_self",
    "pthread_equal",
    "pthread_mutexattr_init",
    "pthread_mutexattr_destroy",
    "pthread_condattr_init",
    "pthread_condattr_destroy",
    "pthread_attr_init",
    "pthread_attr_destroy",
    // thread-local storage keys (key_t is a small integer on both systems)
    "pthread_key_create",
    "pthread_key_delete",
    "pthread_getspecific",
    "pthread_setspecific",
    // non-local jumps: libpng's error path sets one up and the client's
    // save/load wrapper arms it. Whether the mask was saved is recorded in
    // the jmp_buf itself, so glibc's setjmp and longjmp stay a consistent
    // pair however the client mixes the variants (`host_name` folds the
    // `_setjmp`/`_longjmp` spellings onto these), and the client allocates a
    // Darwin-sized jmp_buf, larger than glibc's, so there is room to spare.
    "setjmp",
    "longjmp",
    "siglongjmp",
    // loading
    "dlerror",
    // networking (the structures that differ are shimmed)
    "shutdown",
    "close",
    "read",
    "write",
    "if_nametoindex",
    "if_indextoname",
    "freeifaddrs",
    "poll",
];

/// Where import `name` is answered, if anywhere yet.
pub fn resolve(name: &str) -> Option<u64> {
    if let Some(a) = shim(name) {
        return Some(a);
    }
    let host = host_name(name);
    if SAME.contains(&host) {
        return host_symbol(host);
    }
    // SDL is the host's own native build (`libSDL3.so`); its C ABI matches,
    // so any SDL entry point this layer has not shimmed (the GL and window
    // ones are shimmed; the rest, e.g. `SDL_IOFromFile`, are not) is answered
    // straight from it.
    if host.starts_with("SDL_") {
        if let Some(a) = host_sdl(host) {
            return Some(a);
        }
    }
    // The language unwinder (`_Unwind_*`): on Darwin these live in
    // libSystem, on the host in libgcc_s / libc++abi. `host_name` strips only
    // the Mach-O underscore, so `host` is already the host's own spelling
    // (one leading underscore kept). The Rust-built `libquiche` needs these
    // for its panic/landing-pad paths.
    if host.starts_with("_Unwind_") {
        if let Some(a) = host_unwind(host) {
            return Some(a);
        }
    }
    None
}

/// A `_Unwind_*` symbol from the host, making sure a library that provides
/// the unwinder is loaded globally first (libgcc_s always is on glibc; the
/// libc++ ones are tried too for the libc++abi build).
fn host_unwind(name: &str) -> Option<u64> {
    static READY: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    READY.get_or_init(|| unsafe {
        for lib in [
            c"libgcc_s.so.1".as_ptr(),
            c"libc++abi.so.1".as_ptr(),
            c"libc++abi.so".as_ptr(),
        ] {
            libc::dlopen(lib, libc::RTLD_NOW | libc::RTLD_GLOBAL);
        }
    });
    host_symbol(name).or_else(|| image::cxx_lookup(name))
}

/// `name` from the native `libSDL3.so`, loaded once (global, so its symbols
/// stay visible to everything the loader binds afterwards).
fn host_sdl(name: &str) -> Option<u64> {
    static SDL: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let h = *SDL.get_or_init(|| unsafe {
        libc::dlopen(c"libSDL3.so".as_ptr(), libc::RTLD_NOW | libc::RTLD_GLOBAL) as usize
    });
    if h == 0 {
        return None;
    }
    let c = CString::new(name).ok()?;
    let p = unsafe { libc::dlsym(h as *mut libc::c_void, c.as_ptr()) };
    (!p.is_null()).then_some(p as u64)
}

/// The shims and data, by Darwin name.
fn shim(name: &str) -> Option<u64> {
    errno::resolve(name)
        .or_else(|| cc::resolve(name))
        .or_else(|| codec::resolve(name))
        .or_else(|| tlv::resolve(name))
        .or_else(|| signal::resolve(name))
        .or_else(|| va::resolve(name))
        .or_else(|| fs::resolve(name))
        .or_else(|| net::resolve(name))
        .or_else(|| objc::resolve(name))
        .or_else(|| cf::resolve(name))
        .or_else(|| sec::resolve(name))
        .or_else(|| tls::resolve(name))
        .or_else(|| time::resolve(name))
        .or_else(|| pthread::resolve(name))
        .or_else(|| sys::resolve(name))
}

/// A host library function's address (libc, or libm for the math).
pub fn host_symbol(name: &str) -> Option<u64> {
    static LIBM: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let c = CString::new(name).ok()?;
    let p = unsafe { libc::dlsym(libc::RTLD_DEFAULT, c.as_ptr()) };
    if !p.is_null() {
        return Some(p as u64);
    }
    let libm = *LIBM.get_or_init(|| unsafe {
        let h = libc::dlopen(c"libm.so.6".as_ptr(), libc::RTLD_NOW);
        if h.is_null() {
            libc::dlopen(c"libm.so".as_ptr(), libc::RTLD_NOW) as usize
        } else {
            h as usize
        }
    });
    if libm == 0 {
        return None;
    }
    let p = unsafe { libc::dlsym(libm as *mut libc::c_void, c.as_ptr()) };
    (!p.is_null()).then_some(p as u64)
}

/// A function's address as an import value.
#[macro_export]
macro_rules! addr {
    ($f:expr) => {
        Some($f as *const () as usize as u64)
    };
}

/// A leaked block holding `words` (data imports).
pub fn data(words: &[u64]) -> u64 {
    let mut v = words.to_vec();
    v.resize(v.len().max(64), 0);
    Box::leak(v.into_boxed_slice()).as_ptr() as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_same_function_is_on_the_host() {
        let missing: Vec<_> = SAME.iter().filter(|n| host_symbol(n).is_none()).collect();
        assert!(missing.is_empty(), "not exported by the host: {missing:?}");
    }
}

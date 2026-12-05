//! Threads: the calls whose constants differ, the Darwin-only `_np`
//! calls, and error results in Darwin's numbering.

use std::ffi::{c_char, c_int, c_void};

use libc as h;

use super::errno;

fn code(r: c_int) -> c_int {
    if r == 0 { 0 } else { errno::to_darwin(r) }
}

extern "C" fn mutexattr_settype(a: *mut h::pthread_mutexattr_t, kind: c_int) -> c_int {
    let k = match kind {
        0 => h::PTHREAD_MUTEX_NORMAL,
        1 => h::PTHREAD_MUTEX_ERRORCHECK,
        2 => h::PTHREAD_MUTEX_RECURSIVE,
        _ => return 22,
    };
    code(unsafe { h::pthread_mutexattr_settype(a, k) })
}

extern "C" fn attr_setdetachstate(a: *mut h::pthread_attr_t, state: c_int) -> c_int {
    let s = match state {
        1 => h::PTHREAD_CREATE_JOINABLE,
        2 => h::PTHREAD_CREATE_DETACHED,
        _ => return 22,
    };
    code(unsafe { h::pthread_attr_setdetachstate(a, s) })
}

/// Thread cancellation is not used; the state is accepted.
extern "C" fn setcancelstate(_state: c_int, old: *mut c_int) -> c_int {
    if !old.is_null() {
        unsafe { *old = 1 }; // PTHREAD_CANCEL_ENABLE
    }
    0
}

/// Darwin names only the calling thread.
extern "C" fn setname_np(name: *const c_char) -> c_int {
    // The host keeps 15 characters.
    let mut buf = [0 as c_char; 16];
    unsafe {
        let n = h::strnlen(name, 15);
        std::ptr::copy_nonoverlapping(name, buf.as_mut_ptr(), n);
        code(h::pthread_setname_np(h::pthread_self(), buf.as_ptr()))
    }
}

extern "C" fn threadid_np(t: h::pthread_t, id: *mut u64) -> c_int {
    if id.is_null() {
        return 22;
    }
    let me = t == 0 || unsafe { h::pthread_equal(t, h::pthread_self()) } != 0;
    unsafe {
        *id = if me { h::gettid() as u64 } else { t as u64 };
    }
    0
}

/// A thread's stack: (lowest address, size).
fn stack(t: h::pthread_t) -> (u64, u64) {
    unsafe {
        let mut a: h::pthread_attr_t = std::mem::zeroed();
        if h::pthread_getattr_np(t, &mut a) != 0 {
            return (0, 0);
        }
        let (mut addr, mut size) = (std::ptr::null_mut(), 0usize);
        h::pthread_attr_getstack(&a, &mut addr, &mut size);
        h::pthread_attr_destroy(&mut a);
        (addr as u64, size as u64)
    }
}

/// Darwin gives the stack's top (its highest address).
extern "C" fn get_stackaddr_np(t: h::pthread_t) -> u64 {
    let (lo, size) = stack(t);
    lo + size
}

extern "C" fn get_stacksize_np(t: h::pthread_t) -> u64 {
    stack(t).1
}

extern "C" fn cond_timedwait_relative_np(
    c: *mut h::pthread_cond_t,
    m: *mut h::pthread_mutex_t,
    rel: *const h::timespec,
) -> c_int {
    unsafe {
        let mut now: h::timespec = std::mem::zeroed();
        h::clock_gettime(h::CLOCK_REALTIME, &mut now);
        let mut ns = now.tv_nsec + (*rel).tv_nsec;
        let mut s = now.tv_sec + (*rel).tv_sec;
        if ns >= 1_000_000_000 {
            ns -= 1_000_000_000;
            s += 1;
        }
        let abs = h::timespec {
            tv_sec: s,
            tv_nsec: ns,
        };
        fix_cond(c);
        fix_mutex(m);
        code(h::pthread_cond_timedwait(c, m, &abs))
    }
}

// The calls that are the host's own, with their error results renumbered.
macro_rules! renumbered {
    ($($name:ident($($a:ident: $t:ty),*);)*) => {
        $(extern "C" fn $name($($a: $t),*) -> c_int { code(unsafe { h::$name($($a),*) }) })*
        fn renumbered(n: &str) -> Option<u64> {
            match n {
                $(stringify!($name) => crate::addr!($name),)*
                _ => None,
            }
        }
    };
}

renumbered! {
    pthread_mutex_init(m: *mut h::pthread_mutex_t, a: *const h::pthread_mutexattr_t);
    pthread_cond_init(c: *mut h::pthread_cond_t, a: *const h::pthread_condattr_t);
    pthread_join(t: h::pthread_t, r: *mut *mut c_void);
    pthread_attr_setstacksize(a: *mut h::pthread_attr_t, s: usize);
}

// Statically initialized objects. Darwin's `PTHREAD_*_INITIALIZER` values
// are a signature word, which the host would read as a held lock or a
// broken condition. An object still carrying one is initialized the host's
// way on first use (under one lock, so two threads cannot both do it).

const MUTEX_SIGS: [(u32, c_int); 4] = [
    (0x32aa_aba7, h::PTHREAD_MUTEX_NORMAL),
    (0x32aa_aba1, h::PTHREAD_MUTEX_ERRORCHECK),
    (0x32aa_aba2, h::PTHREAD_MUTEX_RECURSIVE),
    (0x32aa_aba3, h::PTHREAD_MUTEX_NORMAL),
];
const COND_SIG: u32 = 0x3cb0_b1bb;
const RWLOCK_SIG: u32 = 0x2da8_b3b4;

static STATIC_INIT: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn first_word(p: *const c_void) -> u32 {
    unsafe { std::ptr::read_volatile(p as *const u32) }
}

fn is_static(p: *const c_void) -> bool {
    let w = first_word(p);
    MUTEX_SIGS.iter().any(|(s, _)| *s == w) || w == COND_SIG || w == RWLOCK_SIG
}

fn fix_mutex(m: *mut h::pthread_mutex_t) {
    if !is_static(m as *const c_void) {
        return;
    }
    let _g = STATIC_INIT.lock().unwrap();
    let w = first_word(m as *const c_void);
    if let Some((_, kind)) = MUTEX_SIGS.iter().find(|(s, _)| *s == w) {
        unsafe {
            let mut a: h::pthread_mutexattr_t = std::mem::zeroed();
            h::pthread_mutexattr_init(&mut a);
            h::pthread_mutexattr_settype(&mut a, *kind);
            h::pthread_mutex_init(m, &a);
            h::pthread_mutexattr_destroy(&mut a);
        }
    }
}

fn fix_cond(c: *mut h::pthread_cond_t) {
    if first_word(c as *const c_void) != COND_SIG {
        return;
    }
    let _g = STATIC_INIT.lock().unwrap();
    if first_word(c as *const c_void) == COND_SIG {
        unsafe { h::pthread_cond_init(c, std::ptr::null()) };
    }
}

fn fix_rwlock(l: *mut h::pthread_rwlock_t) {
    if first_word(l as *const c_void) != RWLOCK_SIG {
        return;
    }
    let _g = STATIC_INIT.lock().unwrap();
    if first_word(l as *const c_void) == RWLOCK_SIG {
        unsafe { h::pthread_rwlock_init(l, std::ptr::null()) };
    }
}

extern "C" fn pthread_mutex_lock(m: *mut h::pthread_mutex_t) -> c_int {
    fix_mutex(m);
    code(unsafe { h::pthread_mutex_lock(m) })
}
extern "C" fn pthread_mutex_trylock(m: *mut h::pthread_mutex_t) -> c_int {
    fix_mutex(m);
    code(unsafe { h::pthread_mutex_trylock(m) })
}
extern "C" fn pthread_mutex_unlock(m: *mut h::pthread_mutex_t) -> c_int {
    fix_mutex(m);
    code(unsafe { h::pthread_mutex_unlock(m) })
}
extern "C" fn pthread_mutex_destroy(m: *mut h::pthread_mutex_t) -> c_int {
    if is_static(m as *const c_void) {
        return 0;
    }
    code(unsafe { h::pthread_mutex_destroy(m) })
}
extern "C" fn pthread_cond_wait(c: *mut h::pthread_cond_t, m: *mut h::pthread_mutex_t) -> c_int {
    fix_cond(c);
    fix_mutex(m);
    code(unsafe { h::pthread_cond_wait(c, m) })
}
extern "C" fn pthread_cond_timedwait(
    c: *mut h::pthread_cond_t,
    m: *mut h::pthread_mutex_t,
    t: *const h::timespec,
) -> c_int {
    fix_cond(c);
    fix_mutex(m);
    code(unsafe { h::pthread_cond_timedwait(c, m, t) })
}
extern "C" fn pthread_cond_signal(c: *mut h::pthread_cond_t) -> c_int {
    fix_cond(c);
    code(unsafe { h::pthread_cond_signal(c) })
}
extern "C" fn pthread_cond_broadcast(c: *mut h::pthread_cond_t) -> c_int {
    fix_cond(c);
    code(unsafe { h::pthread_cond_broadcast(c) })
}
extern "C" fn pthread_cond_destroy(c: *mut h::pthread_cond_t) -> c_int {
    if first_word(c as *const c_void) == COND_SIG {
        return 0;
    }
    code(unsafe { h::pthread_cond_destroy(c) })
}
extern "C" fn pthread_rwlock_rdlock(l: *mut h::pthread_rwlock_t) -> c_int {
    fix_rwlock(l);
    code(unsafe { h::pthread_rwlock_rdlock(l) })
}
extern "C" fn pthread_rwlock_wrlock(l: *mut h::pthread_rwlock_t) -> c_int {
    fix_rwlock(l);
    code(unsafe { h::pthread_rwlock_wrlock(l) })
}
extern "C" fn pthread_rwlock_unlock(l: *mut h::pthread_rwlock_t) -> c_int {
    fix_rwlock(l);
    code(unsafe { h::pthread_rwlock_unlock(l) })
}
extern "C" fn pthread_rwlock_destroy(l: *mut h::pthread_rwlock_t) -> c_int {
    // An rwlock still carrying its Darwin signature was never locked, so our
    // host init never ran on it: there is nothing to destroy.
    if first_word(l as *const c_void) == RWLOCK_SIG {
        return 0;
    }
    code(unsafe { h::pthread_rwlock_destroy(l) })
}

/// Our own markers, overwriting the control's first word once we own it.
/// (A fresh Darwin control holds `PTHREAD_ONCE_INIT`'s signature,
/// `0x30b1_bcba`, which is neither of these, so it reads as "not yet run".)
const ONCE_BUSY: u32 = 0x2bd0_17e2;
const ONCE_DONE: u32 = 0x2bd0_17e1;

/// `pthread_once`: run `init` exactly once per control. glibc's own
/// `pthread_once` cannot be used on a Darwin `pthread_once_t`: Darwin fills
/// it with a nonzero signature that glibc reads as "already run", so `init`
/// would never fire. Instead the control's first word is driven as a small
/// state machine (signature → busy → done), which works for the static
/// `PTHREAD_ONCE_INIT` controls BoringSSL's `CRYPTO_once` uses. No lock is
/// held across `init`, so an init routine that itself calls `pthread_once`
/// (on another control) cannot deadlock.
extern "C" fn pthread_once(once: *mut c_void, init: extern "C" fn()) -> c_int {
    use std::sync::atomic::{AtomicU32, Ordering};
    let w = once as *const AtomicU32;
    loop {
        let cur = unsafe { &*w }.load(Ordering::Acquire);
        if cur == ONCE_DONE {
            return 0;
        }
        if cur == ONCE_BUSY {
            std::thread::yield_now();
            continue;
        }
        // Anything else (the Darwin signature, on first call) means not yet
        // run; claim it. CAS so only one caller runs `init`.
        if unsafe { &*w }
            .compare_exchange(cur, ONCE_BUSY, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            init();
            unsafe { &*w }.store(ONCE_DONE, Ordering::Release);
            return 0;
        }
    }
}

/// For libc++'s std::mutex, whose objects hold a pthread mutex.
pub fn lock(m: *mut c_void) {
    pthread_mutex_lock(m as *mut h::pthread_mutex_t);
}
pub fn unlock(m: *mut c_void) {
    pthread_mutex_unlock(m as *mut h::pthread_mutex_t);
}
pub fn try_lock(m: *mut c_void) -> bool {
    pthread_mutex_trylock(m as *mut h::pthread_mutex_t) == 0
}

fn statics(n: &str) -> Option<u64> {
    match n {
        "pthread_mutex_lock" => crate::addr!(pthread_mutex_lock),
        "pthread_mutex_trylock" => crate::addr!(pthread_mutex_trylock),
        "pthread_mutex_unlock" => crate::addr!(pthread_mutex_unlock),
        "pthread_mutex_destroy" => crate::addr!(pthread_mutex_destroy),
        "pthread_cond_wait" => crate::addr!(pthread_cond_wait),
        "pthread_cond_timedwait" => crate::addr!(pthread_cond_timedwait),
        "pthread_cond_signal" => crate::addr!(pthread_cond_signal),
        "pthread_cond_broadcast" => crate::addr!(pthread_cond_broadcast),
        "pthread_cond_destroy" => crate::addr!(pthread_cond_destroy),
        "pthread_rwlock_rdlock" => crate::addr!(pthread_rwlock_rdlock),
        "pthread_rwlock_wrlock" => crate::addr!(pthread_rwlock_wrlock),
        "pthread_rwlock_unlock" => crate::addr!(pthread_rwlock_unlock),
        "pthread_rwlock_destroy" => crate::addr!(pthread_rwlock_destroy),
        "pthread_once" => crate::addr!(pthread_once),
        _ => None,
    }
}

extern "C" fn pthread_create(
    t: *mut h::pthread_t,
    a: *const h::pthread_attr_t,
    f: extern "C" fn(*mut c_void) -> *mut c_void,
    arg: *mut c_void,
) -> c_int {
    code(unsafe { h::pthread_create(t, a, f, arg) })
}

pub fn resolve(name: &str) -> Option<u64> {
    let n = super::host_name(name);
    match n {
        "pthread_mutexattr_settype" => crate::addr!(mutexattr_settype),
        "pthread_attr_setdetachstate" => crate::addr!(attr_setdetachstate),
        "pthread_setcancelstate" => crate::addr!(setcancelstate),
        "pthread_setname_np" => crate::addr!(setname_np),
        "pthread_threadid_np" => crate::addr!(threadid_np),
        "pthread_get_stackaddr_np" => crate::addr!(get_stackaddr_np),
        "pthread_get_stacksize_np" => crate::addr!(get_stacksize_np),
        "pthread_cond_timedwait_relative_np" => crate::addr!(cond_timedwait_relative_np),
        "pthread_create" => crate::addr!(pthread_create),
        _ => statics(n).or_else(|| renumbered(n)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn darwin_static_mutex_and_cond_work() {
        // What PTHREAD_MUTEX_INITIALIZER and PTHREAD_COND_INITIALIZER are
        // on Darwin: the signature, then zeros (64 and 48 bytes).
        let mut m = [0u64; 8];
        m[0] = 0x32aa_aba7;
        let mut c = [0u64; 6];
        c[0] = 0x3cb0_b1bb;
        let m = m.as_mut_ptr() as *mut h::pthread_mutex_t;
        let c = c.as_mut_ptr() as *mut h::pthread_cond_t;
        assert_eq!(pthread_mutex_lock(m), 0);
        let rel = h::timespec {
            tv_sec: 0,
            tv_nsec: 1_000_000,
        };
        assert_eq!(cond_timedwait_relative_np(c, m, &rel), 60); // ETIMEDOUT
        assert_eq!(pthread_mutex_unlock(m), 0);
        assert_eq!(pthread_mutex_lock(m), 0);
        assert_eq!(pthread_mutex_unlock(m), 0);
    }
}

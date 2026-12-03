//! errno. Values 1 to 34 are the same on both systems except 11 (Darwin's
//! EDEADLK, the host's EAGAIN); past that Darwin numbers its own way. `___error` hands out a per-thread Darwin errno and,
//! when the host's errno has been set since, moves it over translated (so a
//! value the client stores itself is kept until a host call fails again).

use std::cell::UnsafeCell;

use libc as h;

/// (Darwin, host) for every value that differs.
const TABLE: &[(i32, i32)] = &[
    (11, h::EDEADLK),
    (35, h::EAGAIN),
    (36, h::EINPROGRESS),
    (37, h::EALREADY),
    (38, h::ENOTSOCK),
    (39, h::EDESTADDRREQ),
    (40, h::EMSGSIZE),
    (41, h::EPROTOTYPE),
    (42, h::ENOPROTOOPT),
    (43, h::EPROTONOSUPPORT),
    (44, h::ESOCKTNOSUPPORT),
    (45, h::ENOTSUP),
    (46, h::EPFNOSUPPORT),
    (47, h::EAFNOSUPPORT),
    (48, h::EADDRINUSE),
    (49, h::EADDRNOTAVAIL),
    (50, h::ENETDOWN),
    (51, h::ENETUNREACH),
    (52, h::ENETRESET),
    (53, h::ECONNABORTED),
    (54, h::ECONNRESET),
    (55, h::ENOBUFS),
    (56, h::EISCONN),
    (57, h::ENOTCONN),
    (58, h::ESHUTDOWN),
    (59, h::ETOOMANYREFS),
    (60, h::ETIMEDOUT),
    (61, h::ECONNREFUSED),
    (62, h::ELOOP),
    (63, h::ENAMETOOLONG),
    (64, h::EHOSTDOWN),
    (65, h::EHOSTUNREACH),
    (66, h::ENOTEMPTY),
    (68, h::EUSERS),
    (69, h::EDQUOT),
    (70, h::ESTALE),
    (77, h::ENOLCK),
    (78, h::ENOSYS),
    (84, h::EOVERFLOW),
    (89, h::ECANCELED),
    (90, h::EIDRM),
    (91, h::ENOMSG),
    (92, h::EILSEQ),
    (96, h::ENODATA),
    (100, h::EPROTO),
    (101, h::ETIME),
];

/// A host errno value as Darwin numbers it.
pub fn to_darwin(e: i32) -> i32 {
    match TABLE.iter().find(|(_, host)| *host == e) {
        Some((d, _)) => *d,
        None if e <= 34 => e,
        None => 5, // EIO
    }
}

/// A Darwin errno value as the host numbers it.
pub fn to_host(e: i32) -> i32 {
    match TABLE.iter().find(|(d, _)| *d == e) {
        Some((_, host)) => *host,
        None if e <= 34 => e,
        None => h::EIO,
    }
}

pub fn host() -> *mut i32 {
    #[cfg(target_os = "android")]
    unsafe {
        h::__errno()
    }
    #[cfg(not(target_os = "android"))]
    unsafe {
        h::__errno_location()
    }
}

thread_local! {
    static DARWIN: UnsafeCell<i32> = const { UnsafeCell::new(0) };
}

/// Sets the client's errno directly (from a shim that fails on its own).
pub fn set(e: i32) {
    DARWIN.with(|d| unsafe { *d.get() = e });
    unsafe { *host() = 0 };
}

/// Fails a shim with Darwin errno `e`: returns -1.
pub fn fail(e: i32) -> i32 {
    set(e);
    -1
}

/// `-1` with the host's errno moved over: for shims around host calls.
pub fn sync() {
    unsafe {
        let e = *host();
        if e != 0 {
            DARWIN.with(|d| *d.get() = to_darwin(e));
            *host() = 0;
        }
    }
}

extern "C" fn error() -> *mut i32 {
    sync();
    if std::env::var_os("AERIE_TRACE").is_some() {
        DARWIN.with(|d| eprintln!("  errno = {}", unsafe { *d.get() }));
    }
    DARWIN.with(|d| d.get())
}

pub fn resolve(name: &str) -> Option<u64> {
    match name {
        "___error" => crate::addr!(error),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errno_round_trips() {
        for (d, host) in TABLE {
            assert_eq!(to_darwin(*host), *d);
            assert_eq!(to_host(*d), *host);
        }
        assert_eq!(to_darwin(h::ENOENT), 2);
        assert_eq!(to_darwin(h::EAGAIN), 35);
        assert_eq!(to_darwin(h::EDEADLK), 11);
    }
}

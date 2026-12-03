//! Clocks: Darwin's clock ids.

use std::ffi::c_int;

use libc as h;

use super::errno;

fn clock(d: c_int) -> Option<h::clockid_t> {
    Some(match d {
        0 => h::CLOCK_REALTIME,
        4 | 5 => h::CLOCK_MONOTONIC_RAW,
        6 => h::CLOCK_MONOTONIC,
        // UPTIME_RAW does not count sleep, like the host's monotonic clock.
        8 | 9 => h::CLOCK_MONOTONIC,
        12 => h::CLOCK_PROCESS_CPUTIME_ID,
        16 => h::CLOCK_THREAD_CPUTIME_ID,
        _ => return None,
    })
}

extern "C" fn clock_gettime(d: c_int, ts: *mut h::timespec) -> c_int {
    let Some(c) = clock(d) else {
        return errno::fail(22);
    };
    let r = unsafe { h::clock_gettime(c, ts) };
    if r < 0 {
        errno::sync();
    }
    r
}

extern "C" fn clock_gettime_nsec_np(d: c_int) -> u64 {
    let Some(c) = clock(d) else {
        errno::set(22);
        return 0;
    };
    let mut ts: h::timespec = unsafe { std::mem::zeroed() };
    unsafe { h::clock_gettime(c, &mut ts) };
    ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
}

pub fn resolve(name: &str) -> Option<u64> {
    match super::host_name(name) {
        "clock_gettime" => crate::addr!(clock_gettime),
        "clock_gettime_nsec_np" => crate::addr!(clock_gettime_nsec_np),
        _ => None,
    }
}

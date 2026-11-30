//! What the phone is asked about itself and told about the frames, without any Java: the
//! once-a-process guard for the event loop, the performance hint (ADPF) and frame rate hint for
//! the render thread, and the thermal status. On a desktop the hints do nothing.
//!
//! The Android system functions newer than Android 8 are looked up in `libandroid.so` when first
//! used, so the library still loads on API 26 and a phone without one just gets no hint.
//! Adapted from the MIT snapshot of Starling (see THIRD_PARTY_NOTICES.md).
#![cfg_attr(not(target_os = "android"), allow(dead_code))]

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Whether this is the first call on `flag`. winit's event loop can be made once in a process,
/// and Android can start a new activity in the process of one that ended: the second start must
/// end the process instead of building a second loop (it would panic with "EventLoop can't be
/// recreated" and be reported as a crash).
pub fn first_start(flag: &AtomicBool) -> bool {
    !flag.swap(true, Ordering::SeqCst)
}

/// The process-wide flag `begin` uses.
static STARTED: AtomicBool = AtomicBool::new(false);

/// How long one frame may take, in nanoseconds, for a frame rate cap (`None`: no cap, 60 per
/// second, which the hint session needs as a number). Caps are kept to what a screen can show.
pub fn target_ns(cap: Option<u32>) -> i64 {
    1_000_000_000 / i64::from(cap.map_or(60, |c| c.clamp(10, 240)))
}

/// A frame rate cap of `0` in the arguments means none.
pub fn cap_from_arg(fps: u32) -> Option<u32> {
    (fps > 0).then_some(fps)
}

/// The thermal status as the NDK names it (`AThermalStatus`), for the log.
pub fn thermal_name(status: i32) -> &'static str {
    match status {
        0 => "none",
        1 => "light",
        2 => "moderate",
        3 => "severe",
        4 => "critical",
        5 => "emergency",
        6 => "shutdown",
        _ => "unknown",
    }
}

#[cfg(target_os = "android")]
mod imp {
    use std::cell::RefCell;
    use std::ffi::{CStr, c_int, c_void};
    use std::sync::OnceLock;
    use std::time::Duration;
    use winit::platform::android::activity::AndroidApp;

    unsafe extern "C" {
        fn dlopen(name: *const std::ffi::c_char, flags: c_int) -> *mut c_void;
        fn dlsym(lib: *mut c_void, name: *const std::ffi::c_char) -> *mut c_void;
        fn gettid() -> i32;
        fn _exit(status: c_int) -> !;
    }

    static APP: OnceLock<AndroidApp> = OnceLock::new();

    /// `libandroid.so`, or null.
    fn libandroid() -> *mut c_void {
        // SAFETY: a NUL-terminated name; 2 is RTLD_NOW.
        unsafe { dlopen(c"libandroid.so".as_ptr(), 2) }
    }

    /// A symbol of `lib`, if it has it.
    fn symbol(lib: *mut c_void, name: &CStr) -> Option<*mut c_void> {
        if lib.is_null() {
            return None;
        }
        // SAFETY: a library handle and a NUL-terminated name.
        let s = unsafe { dlsym(lib, name.as_ptr()) };
        (!s.is_null()).then_some(s)
    }

    /// The first thing `android_main` does: ends the process when it already ran one.
    pub fn begin(app: &AndroidApp) {
        if !super::first_start(&super::STARTED) {
            log::info!("a second start in a process that ran the app: ending it");
            // SAFETY: ends the process at once, as the end of the first run does.
            unsafe { _exit(0) }
        }
        let _ = APP.set(app.clone());
    }

    /// The end of the app's run. Android may keep the process and start a new activity in it,
    /// where the event loop cannot be made again: ask the activity to finish, then end the process
    /// so the next launch is a fresh one. `_exit`, not `exit`: the C library's exit handlers tear
    /// down locks the Java threads of the system's UI still use.
    pub fn finish_and_exit() -> ! {
        if let Some(app) = APP.get() {
            // ANativeActivity_finish(ANativeActivity*) is in the NDK's native_activity.h.
            if let Some(f) = symbol(libandroid(), c"ANativeActivity_finish") {
                // SAFETY: the NDK's signature; the activity pointer is the app's own.
                let f: unsafe extern "C" fn(*mut c_void) = unsafe { std::mem::transmute(f) };
                unsafe { f(app.activity_as_ptr()) };
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(1500));
        // SAFETY: ends the process at once.
        unsafe { _exit(0) }
    }

    /// The NDK's thermal API (Android 11; the headroom Android 12).
    struct Thermal {
        manager: usize,
        status: Option<unsafe extern "C" fn(usize) -> c_int>,
        headroom: Option<unsafe extern "C" fn(usize, c_int) -> f32>,
    }

    fn thermal() -> Option<&'static Thermal> {
        static THERMAL: OnceLock<Option<Thermal>> = OnceLock::new();
        THERMAL
            .get_or_init(|| {
                let lib = libandroid();
                let acquire = symbol(lib, c"AThermal_acquireManager")?;
                // SAFETY: the signature thermal.h gives; the manager lives for the process.
                let manager = unsafe {
                    std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> usize>(acquire)()
                };
                if manager == 0 {
                    return None;
                }
                Some(Thermal {
                    manager,
                    // SAFETY: each cast to its signature in thermal.h.
                    status: symbol(lib, c"AThermal_getCurrentThermalStatus")
                        .map(|s| unsafe { std::mem::transmute(s) }),
                    headroom: symbol(lib, c"AThermal_getThermalHeadroom")
                        .map(|s| unsafe { std::mem::transmute(s) }),
                })
            })
            .as_ref()
    }

    pub fn thermal_status() -> Option<i32> {
        let t = thermal()?;
        // SAFETY: the function and the manager came from the NDK.
        t.status.map(|f| unsafe { f(t.manager) })
    }

    /// The forecast for 10 seconds ahead (1.0 is the throttling limit); NaN when asked too often.
    pub fn thermal_headroom() -> Option<f32> {
        let t = thermal()?;
        // SAFETY: as `thermal_status`.
        t.headroom
            .map(|f| unsafe { f(t.manager, 10) })
            .filter(|h| h.is_finite())
    }

    struct Hints {
        manager: usize,
        create: Option<unsafe extern "C" fn(usize, *const i32, usize, i64) -> usize>,
        update: Option<unsafe extern "C" fn(usize, i64) -> c_int>,
        report: Option<unsafe extern "C" fn(usize, i64) -> c_int>,
        set_frame_rate: Option<unsafe extern "C" fn(*mut c_void, f32, i8) -> i32>,
    }

    fn hints() -> &'static Hints {
        static HINTS: OnceLock<Hints> = OnceLock::new();
        HINTS.get_or_init(|| {
            let lib = libandroid();
            // SAFETY: the signatures of performance_hint.h and native_window.h; the manager lives
            // for the process.
            unsafe {
                Hints {
                    manager: symbol(lib, c"APerformanceHint_getManager")
                        .map(|f| {
                            std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> usize>(f)()
                        })
                        .unwrap_or(0),
                    create: symbol(lib, c"APerformanceHint_createSession")
                        .map(|s| std::mem::transmute(s)),
                    update: symbol(lib, c"APerformanceHint_updateTargetWorkDuration")
                        .map(|s| std::mem::transmute(s)),
                    report: symbol(lib, c"APerformanceHint_reportActualWorkDuration")
                        .map(|s| std::mem::transmute(s)),
                    set_frame_rate: symbol(lib, c"ANativeWindow_setFrameRate")
                        .map(|s| std::mem::transmute(s)),
                }
            }
        })
    }

    /// The render thread's session, its target, and the window and rate last voted for.
    #[derive(Default)]
    struct State {
        session: usize,
        attempted: bool,
        target_ns: i64,
        window: usize,
        voted: f32,
    }

    thread_local! {
        static STATE: RefCell<State> = RefCell::default();
    }

    /// A frame the render thread finished took `cpu`; `cap` is the frame rate the app wants, if
    /// any. The scheduler raises the clock, or moves the thread to a bigger core, when frames run
    /// late (ADPF); a cap is told to the display as its rate, so a 60 fps cap gets a 60 Hz screen
    /// rather than a 120 Hz one that alternates one and two refreshes.
    pub fn frame_hint(cpu: Duration, cap: Option<u32>) {
        let hints = hints();
        let target = super::target_ns(cap);
        STATE.with_borrow_mut(|s| {
            if !s.attempted
                && hints.manager != 0
                && let Some(create) = hints.create
            {
                // Some builds expose ADPF and reject sessions: not retried every frame.
                s.attempted = true;
                // SAFETY: the manager came from APerformanceHint_getManager; this thread's id.
                s.session = unsafe {
                    let tid = gettid();
                    create(hints.manager, &tid, 1, target)
                };
                s.target_ns = target;
            }
            if s.session != 0 {
                // SAFETY: a session this thread created and never closes.
                unsafe {
                    if s.target_ns != target
                        && let Some(update) = hints.update
                    {
                        update(s.session, target);
                        s.target_ns = target;
                    }
                    if let Some(report) = hints.report {
                        report(s.session, (cpu.as_nanos() as i64).max(1));
                    }
                }
            }
            let (Some(set), Some(cap), Some(app)) = (hints.set_frame_rate, cap, APP.get()) else {
                return;
            };
            let Some(window) = app.native_window() else {
                return;
            };
            let rate = cap.clamp(10, 240) as f32;
            let ptr = window.ptr().as_ptr() as usize;
            if (s.window, s.voted) != (ptr, rate) {
                // SAFETY: the window is held for the call; 0 is the default compatibility.
                unsafe { set(ptr as *mut c_void, rate, 0) };
                s.window = ptr;
                s.voted = rate;
            }
        });
    }
}

#[cfg(target_os = "android")]
pub use imp::{begin, finish_and_exit, thermal_headroom, thermal_status};

/// See `imp::frame_hint`.
#[cfg(target_os = "android")]
pub fn frame_hint(cpu: Duration, cap: Option<u32>) {
    imp::frame_hint(cpu, cap)
}

#[cfg(not(target_os = "android"))]
pub fn frame_hint(_cpu: Duration, _cap: Option<u32>) {}

#[cfg(not(target_os = "android"))]
pub fn thermal_status() -> Option<i32> {
    None
}

#[cfg(not(target_os = "android"))]
pub fn thermal_headroom() -> Option<f32> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_first_start_goes_on() {
        let flag = AtomicBool::new(false);
        assert!(first_start(&flag));
        assert!(!first_start(&flag));
        assert!(!first_start(&flag));
    }

    #[test]
    fn targets_follow_the_cap() {
        assert_eq!(target_ns(None), 16_666_666);
        assert_eq!(target_ns(Some(120)), 8_333_333);
        assert_eq!(target_ns(Some(1)), 100_000_000);
        assert_eq!(target_ns(Some(1000)), 4_166_666);
        assert_eq!(cap_from_arg(0), None);
        assert_eq!(cap_from_arg(90), Some(90));
    }

    #[test]
    fn thermal_names() {
        assert_eq!(thermal_name(0), "none");
        assert_eq!(thermal_name(3), "severe");
        assert_eq!(thermal_name(99), "unknown");
    }
}

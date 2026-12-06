//! Scripted input, for driving the client with no screen or device. With
//! `$AERIE_INPUT` set to a script file, the loader wraps `SDL_PollEvent`:
//! when the real queue is empty it hands the client the next scripted event
//! once its time has come. Mouse, keyboard and text — enough to walk the
//! menus and type into a field (e.g. a server address in DIRECT CONNECT).
//! Paired with `$AERIE_SHOT` it lets a run click through the UI and see what
//! each step draws.
//!
//! Script lines, whitespace-separated, `#` comments and blanks ignored:
//!   <t_ms> move  <x> <y>
//!   <t_ms> down  <x> <y> [button]
//!   <t_ms> up    <x> <y> [button]
//!   <t_ms> click <x> <y> [button]     // down then up, 20 ms apart
//!   <t_ms> key   <name>                // press then release, 20 ms apart
//!   <t_ms> text  <string...>           // one SDL_EVENT_TEXT_INPUT
//! `<t_ms>` is milliseconds from the first poll; `button` defaults to 1
//! (left). Coordinates are window pixels. `<name>` is one of: enter, tab,
//! backspace, esc, space, left, right, up, down, home, end, delete. `text`
//! takes the rest of the line verbatim (so it may contain spaces).

use std::ffi::CString;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

/// The client's window, captured from the swap hook, so injected events
/// carry the right window id.
pub static WINDOW: AtomicU64 = AtomicU64::new(0);

static REAL_POLL: OnceLock<u64> = OnceLock::new();
static REAL_MOUSE: OnceLock<u64> = OnceLock::new();
static REAL_MOUSE_FOCUS: OnceLock<u64> = OnceLock::new();
static REAL_KBD_FOCUS: OnceLock<u64> = OnceLock::new();
static REAL_WINDOW_FLAGS: OnceLock<u64> = OnceLock::new();

/// The scripted cursor position (`f32` bits) and held-button mask, so a UI
/// that polls `SDL_GetMouseState` rather than reading the event sees the
/// pointer where the script put it. Zero until the first pointer event.
static CURSOR_X: AtomicU64 = AtomicU64::new(0);
static CURSOR_Y: AtomicU64 = AtomicU64::new(0);
static BUTTONS: AtomicU64 = AtomicU64::new(0);
/// Set once any pointer event has been injected: only then do the mouse-state
/// hooks answer, so earlier (real) polling is left untouched.
static HAVE_CURSOR: AtomicU64 = AtomicU64::new(0);

fn set_cursor(x: f32, y: f32) {
    CURSOR_X.store(x.to_bits() as u64, Ordering::Relaxed);
    CURSOR_Y.store(y.to_bits() as u64, Ordering::Relaxed);
    HAVE_CURSOR.store(1, Ordering::Relaxed);
}

/// `SDL_GetMouseState(float *x, float *y) -> SDL_MouseButtonFlags`: once the
/// script has moved the cursor, hand back its position and button mask;
/// before that, defer to the real SDL so start-up is untouched.
extern "C" fn get_mouse_state(x: *mut f32, y: *mut f32) -> u32 {
    if HAVE_CURSOR.load(Ordering::Relaxed) == 0 {
        if let Some(&r) = REAL_MOUSE.get() {
            let real: extern "C" fn(*mut f32, *mut f32) -> u32 =
                unsafe { std::mem::transmute(r as usize) };
            return real(x, y);
        }
    }
    if !x.is_null() {
        unsafe { *x = f32::from_bits(CURSOR_X.load(Ordering::Relaxed) as u32) };
    }
    if !y.is_null() {
        unsafe { *y = f32::from_bits(CURSOR_Y.load(Ordering::Relaxed) as u32) };
    }
    BUTTONS.load(Ordering::Relaxed) as u32
}

/// `SDL_GetMouseFocus()`/`SDL_GetKeyboardFocus() -> SDL_Window*`. The client's
/// input layer routes mouse and keyboard only to the focused window; an
/// offscreen (headless) window never gains focus from the driver, so once the
/// script is injecting, report the client's own window. Before any injection,
/// defer to the real SDL so start-up focus bookkeeping is untouched.
extern "C" fn mouse_focus() -> u64 {
    if HAVE_CURSOR.load(Ordering::Relaxed) == 0 {
        if let Some(&r) = REAL_MOUSE_FOCUS.get() {
            let real: extern "C" fn() -> u64 = unsafe { std::mem::transmute(r as usize) };
            return real();
        }
    }
    WINDOW.load(Ordering::Relaxed)
}

extern "C" fn keyboard_focus() -> u64 {
    if HAVE_CURSOR.load(Ordering::Relaxed) == 0 {
        if let Some(&r) = REAL_KBD_FOCUS.get() {
            let real: extern "C" fn() -> u64 = unsafe { std::mem::transmute(r as usize) };
            return real();
        }
    }
    WINDOW.load(Ordering::Relaxed)
}

/// `SDL_GetWindowFlags(SDL_Window*) -> Uint64`, with the focus bits forced on
/// once the script is injecting, so code that gates input on them treats the
/// offscreen window as focused.
extern "C" fn window_flags(window: u64) -> u64 {
    const SDL_WINDOW_INPUT_FOCUS: u64 = 0x200;
    const SDL_WINDOW_MOUSE_FOCUS: u64 = 0x400;
    let real = REAL_WINDOW_FLAGS
        .get()
        .map(|&r| {
            let f: extern "C" fn(u64) -> u64 = unsafe { std::mem::transmute(r as usize) };
            f(window)
        })
        .unwrap_or(0);
    if HAVE_CURSOR.load(Ordering::Relaxed) == 0 {
        return real;
    }
    real | SDL_WINDOW_INPUT_FOCUS | SDL_WINDOW_MOUSE_FOCUS
}

enum Act {
    Move { x: f32, y: f32 },
    Button { x: f32, y: f32, button: u8, down: bool },
    Key { scancode: u32, keycode: u32, down: bool },
    Text(CString),
}

struct Ev {
    at_ms: u64,
    act: Act,
}

/// `(scancode, keycode)` for a named key. Scancodes are SDL physical codes
/// (SDL_scancode.h); keycodes are the SDL virtual codes, which for the
/// printable keys are their ASCII value and for the named ones are
/// `scancode | SDLK_SCANCODE_MASK` (0x4000_0000).
fn key_codes(name: &str) -> Option<(u32, u32)> {
    const MASK: u32 = 0x4000_0000;
    Some(match name {
        "enter" | "return" => (40, 0x0d),
        "esc" | "escape" => (41, 0x1b),
        "backspace" => (42, 0x08),
        "tab" => (43, 0x09),
        "space" => (44, 0x20),
        "right" => (79, 79 | MASK),
        "left" => (80, 80 | MASK),
        "down" => (81, 81 | MASK),
        "up" => (82, 82 | MASK),
        "home" => (74, 74 | MASK),
        "end" => (77, 77 | MASK),
        "delete" => (76, 76 | MASK),
        _ => return None,
    })
}

fn script() -> &'static [Ev] {
    static S: OnceLock<Vec<Ev>> = OnceLock::new();
    S.get_or_init(|| {
        let Ok(path) = std::env::var("AERIE_INPUT") else {
            return Vec::new();
        };
        let Ok(text) = std::fs::read_to_string(&path) else {
            eprintln!("aerie-loader: AERIE_INPUT: cannot read {path}");
            return Vec::new();
        };
        let mut v = Vec::new();
        for line in text.lines() {
            let line = line.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.len() < 2 {
                continue;
            }
            let at: u64 = f[0].parse().unwrap_or(0);
            match f[1] {
                "text" => {
                    // The rest of the line verbatim (after "<t_ms> text ").
                    let rest = line
                        .splitn(3, char::is_whitespace)
                        .nth(2)
                        .unwrap_or("")
                        .to_owned();
                    if let Ok(c) = CString::new(rest) {
                        v.push(Ev { at_ms: at, act: Act::Text(c) });
                    }
                }
                "key" => {
                    if let Some((sc, kc)) = f.get(2).and_then(|n| key_codes(n)) {
                        v.push(Ev { at_ms: at, act: Act::Key { scancode: sc, keycode: kc, down: true } });
                        v.push(Ev { at_ms: at + 20, act: Act::Key { scancode: sc, keycode: kc, down: false } });
                    } else {
                        eprintln!("aerie-loader: AERIE_INPUT: unknown key {:?}", f.get(2));
                    }
                }
                m @ ("move" | "down" | "up" | "click") => {
                    if f.len() < 4 {
                        continue;
                    }
                    let x: f32 = f[2].parse().unwrap_or(0.0);
                    let y: f32 = f[3].parse().unwrap_or(0.0);
                    let button: u8 = f.get(4).and_then(|s| s.parse().ok()).unwrap_or(1);
                    match m {
                        "move" => v.push(Ev { at_ms: at, act: Act::Move { x, y } }),
                        "down" => v.push(Ev { at_ms: at, act: Act::Button { x, y, button, down: true } }),
                        "up" => v.push(Ev { at_ms: at, act: Act::Button { x, y, button, down: false } }),
                        "click" => {
                            v.push(Ev { at_ms: at, act: Act::Button { x, y, button, down: true } });
                            v.push(Ev { at_ms: at + 20, act: Act::Button { x, y, button, down: false } });
                        }
                        _ => unreachable!(),
                    }
                }
                other => eprintln!("aerie-loader: AERIE_INPUT: unknown action {other:?}"),
            }
        }
        v.sort_by_key(|e| e.at_ms);
        eprintln!("aerie-loader: AERIE_INPUT — {} scripted events", v.len());
        v
    })
}

/// The window id for injected events: the client's window, resolved through
/// the real `SDL_GetWindowID`. Cached once known, but a zero result (the
/// window not captured yet, or the lookup not ready) is not cached, so a
/// later event resolves it.
pub(crate) fn window_id() -> u32 {
    static ID: AtomicU64 = AtomicU64::new(0);
    let cached = ID.load(Ordering::Relaxed) as u32;
    if cached != 0 {
        return cached;
    }
    let w = WINDOW.load(Ordering::Relaxed);
    static SEEN: AtomicU64 = AtomicU64::new(0);
    if std::env::var_os("AERIE_INPUT_DEBUG").is_some() && SEEN.swap(1, Ordering::Relaxed) == 0 {
        eprintln!("aerie-loader: window_id: WINDOW.load() = {w:#x}");
    }
    if w == 0 {
        return 0;
    }
    let Some(f) = sdl_sym("SDL_GetWindowID") else {
        return 0;
    };
    let get: extern "C" fn(u64) -> u32 = unsafe { std::mem::transmute(f as usize) };
    let id = get(w);
    static LOGGED: AtomicU64 = AtomicU64::new(0);
    if std::env::var_os("AERIE_INPUT_DEBUG").is_some()
        && LOGGED.swap(1, Ordering::Relaxed) == 0
    {
        eprintln!("aerie-loader: window ptr {w:#x} -> SDL_GetWindowID = {id}");
    }
    if id != 0 {
        ID.store(id as u64, Ordering::Relaxed);
    }
    id
}

/// A handle to the native `libSDL3.so`. The client dlopens it with its own
/// flags, which need not be `RTLD_GLOBAL`, so its symbols are not reliably in
/// the default search; open it here (this bumps the refcount of the already
/// loaded library) and look symbols up on the handle.
fn sdl_handle() -> *mut libc::c_void {
    static H: OnceLock<usize> = OnceLock::new();
    *H.get_or_init(|| unsafe {
        let mut h = libc::dlopen(c"libSDL3.so".as_ptr(), libc::RTLD_NOW);
        if h.is_null() {
            h = libc::dlopen(c"libSDL3.so.0".as_ptr(), libc::RTLD_NOW);
        }
        h as usize
    }) as *mut libc::c_void
}

/// A native SDL function by name, looked up on the `libSDL3.so` handle.
pub(crate) fn sdl_sym(name: &str) -> Option<u64> {
    let h = sdl_handle();
    if h.is_null() {
        return None;
    }
    let c = CString::new(name).ok()?;
    let p = unsafe { libc::dlsym(h, c.as_ptr()) };
    (!p.is_null()).then_some(p as u64)
}

/// Move the real SDL cursor to `(x, y)` in the client's window, so a UI that
/// reads the live mouse position (rather than the event's coordinates) sees
/// the pointer where the scripted click is aimed.
fn warp(x: f32, y: f32) {
    let w = WINDOW.load(Ordering::Relaxed);
    if w == 0 {
        return;
    }
    if let Some(f) = sdl_sym("SDL_WarpMouseInWindow") {
        let warp: extern "C" fn(u64, f32, f32) = unsafe { std::mem::transmute(f as usize) };
        warp(w, x, y);
    }
}

fn elapsed_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Write scripted event `e` into the client's 128-byte `SDL_Event`. Offsets
/// are SDL 3's (see SDL_events.h): mouse, keyboard and text events share the
/// header, timestamp and window id; each adds its own fields past byte 24.
unsafe fn write_event(buf: *mut u8, e: &Ev) {
    unsafe { std::ptr::write_bytes(buf, 0, 128) };
    let win = window_id();
    let put32 = |off: usize, v: u32| unsafe { buf.add(off).cast::<u32>().write_unaligned(v) };
    let putf = |off: usize, v: f32| unsafe { buf.add(off).cast::<f32>().write_unaligned(v) };
    let putptr = |off: usize, v: u64| unsafe { buf.add(off).cast::<u64>().write_unaligned(v) };
    match &e.act {
        Act::Move { x, y } => {
            put32(0, 0x400); // SDL_EVENT_MOUSE_MOTION
            put32(16, win); // windowID
            put32(20, 1); // which (a real, non-touch mouse id)
            put32(24, 0); // state (no buttons held)
            putf(28, *x);
            putf(32, *y);
            putf(36, 0.0); // xrel
            putf(40, 0.0); // yrel
        }
        Act::Button { x, y, button, down } => {
            put32(0, if *down { 0x401 } else { 0x402 });
            put32(16, win);
            put32(20, 1); // which (a real, non-touch mouse id)
            unsafe {
                buf.add(24).write(*button); // button
                buf.add(25).write(*down as u8); // down
                buf.add(26).write(1); // clicks
            }
            putf(28, *x);
            putf(32, *y);
        }
        Act::Key { scancode, keycode, down } => {
            put32(0, if *down { 0x300 } else { 0x301 }); // KEY_DOWN / KEY_UP
            put32(16, win); // windowID
            put32(20, 0); // which (keyboard id)
            put32(24, *scancode);
            put32(28, *keycode);
            // mod @32 (u16), raw @34 (u16) left 0
            unsafe {
                buf.add(36).write(*down as u8); // down
                buf.add(37).write(0); // repeat
            }
        }
        Act::Text(text) => {
            put32(0, 0x303); // SDL_EVENT_TEXT_INPUT
            put32(16, win); // windowID
            // text @24: a const char* the client reads during this poll.
            putptr(24, text.as_ptr() as u64);
        }
    }
}

fn describe(act: &Act) -> String {
    match act {
        Act::Move { x, y } => format!("move {x} {y}"),
        Act::Button { x, y, down, .. } => format!("{} {x} {y}", if *down { "down" } else { "up" }),
        Act::Key { scancode, down, .. } => format!("key {} sc{scancode}", if *down { "down" } else { "up" }),
        Act::Text(t) => format!("text {:?}", t.to_string_lossy()),
    }
}

/// The wrapper the client gets for `SDL_PollEvent`. Real events first; when
/// the queue is empty, the next scripted event whose time has come.
extern "C" fn poll(event: *mut u8) -> i32 {
    let real: extern "C" fn(*mut u8) -> i32 =
        unsafe { std::mem::transmute(*REAL_POLL.get().unwrap() as usize) };
    let r = real(event);
    {
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        if std::env::var_os("AERIE_INPUT_DEBUG").is_some() && (n < 8 || n % 2000 == 0) {
            eprintln!(
                "aerie-loader: poll #{n} real={r} elapsed={}ms null={}",
                elapsed_ms(),
                event.is_null()
            );
        }
    }
    if r == 1 {
        return 1;
    }
    if event.is_null() {
        return 0;
    }
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let s = script();
    let i = NEXT.load(Ordering::Relaxed) as usize;
    if i >= s.len() {
        return 0;
    }
    if elapsed_ms() < s[i].at_ms {
        return 0;
    }
    // For pointer events, record the cursor (for the SDL_GetMouseState hook)
    // and also warp the real cursor, so a UI that polls the mouse position
    // (not the event coords) agrees with where the click is aimed.
    match &s[i].act {
        Act::Move { x, y } => {
            set_cursor(*x, *y);
            warp(*x, *y);
        }
        Act::Button { x, y, button, down } => {
            set_cursor(*x, *y);
            let bit = 1u64 << (button.saturating_sub(1));
            if *down {
                BUTTONS.fetch_or(bit, Ordering::Relaxed);
            } else {
                BUTTONS.fetch_and(!bit, Ordering::Relaxed);
            }
            warp(*x, *y);
        }
        _ => {}
    }
    unsafe { write_event(event, &s[i]) };
    eprintln!(
        "aerie-loader: input {} (event {}/{}, window {})",
        describe(&s[i].act),
        i + 1,
        s.len(),
        window_id()
    );
    NEXT.store((i + 1) as u64, Ordering::Relaxed);
    1
}

/// If `$AERIE_INPUT` is set and `name` is `SDL_PollEvent`, the wrapper;
/// otherwise `None`, leaving the real function in place. `real` is the real
/// `SDL_PollEvent`.
pub fn hook(name: &str, real: u64) -> Option<u64> {
    if std::env::var_os("AERIE_INPUT").is_none() {
        return None;
    }
    if real != 0 && name == "SDL_PollEvent" {
        let _ = REAL_POLL.set(real);
        return Some(poll as *const () as u64);
    }
    if real != 0 && name == "SDL_GetMouseState" {
        let _ = REAL_MOUSE.set(real);
        return Some(get_mouse_state as *const () as u64);
    }
    if real != 0 && name == "SDL_GetMouseFocus" {
        let _ = REAL_MOUSE_FOCUS.set(real);
        return Some(mouse_focus as *const () as u64);
    }
    if real != 0 && name == "SDL_GetKeyboardFocus" {
        let _ = REAL_KBD_FOCUS.set(real);
        return Some(keyboard_focus as *const () as u64);
    }
    if real != 0 && name == "SDL_GetWindowFlags" {
        let _ = REAL_WINDOW_FLAGS.set(real);
        return Some(window_flags as *const () as u64);
    }
    None
}

//! Scripted input, for driving the client with no screen or device. With
//! `$AERIE_INPUT` set to a script file, the loader wraps `SDL_PollEvent`:
//! when the real queue is empty it hands the client the next scripted event
//! once its time has come. Mouse only (moves, buttons) — enough to walk the
//! menus. Paired with `$AERIE_SHOT` it lets a run click through the UI and
//! see what each step draws.
//!
//! Script lines, whitespace-separated, `#` comments and blanks ignored:
//!   <t_ms> move  <x> <y>
//!   <t_ms> down  <x> <y> [button]
//!   <t_ms> up    <x> <y> [button]
//!   <t_ms> click <x> <y> [button]     // down then up, 20 ms apart
//! `<t_ms>` is milliseconds from the first poll; `button` defaults to 1
//! (left). Coordinates are window pixels.

use std::ffi::CString;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

/// The client's window, captured from the swap hook, so injected events
/// carry the right window id.
pub static WINDOW: AtomicU64 = AtomicU64::new(0);

static REAL_POLL: OnceLock<u64> = OnceLock::new();

#[derive(Clone, Copy)]
enum Act {
    Move,
    Down,
    Up,
}

struct Ev {
    at_ms: u64,
    act: Act,
    x: f32,
    y: f32,
    button: u8,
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
            if f.len() < 4 {
                continue;
            }
            let at: u64 = f[0].parse().unwrap_or(0);
            let x: f32 = f[2].parse().unwrap_or(0.0);
            let y: f32 = f[3].parse().unwrap_or(0.0);
            let button: u8 = f.get(4).and_then(|s| s.parse().ok()).unwrap_or(1);
            match f[1] {
                "move" => v.push(Ev { at_ms: at, act: Act::Move, x, y, button }),
                "down" => v.push(Ev { at_ms: at, act: Act::Down, x, y, button }),
                "up" => v.push(Ev { at_ms: at, act: Act::Up, x, y, button }),
                "click" => {
                    v.push(Ev { at_ms: at, act: Act::Down, x, y, button });
                    v.push(Ev { at_ms: at + 20, act: Act::Up, x, y, button });
                }
                _ => {}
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
fn window_id() -> u32 {
    static ID: AtomicU64 = AtomicU64::new(0);
    let cached = ID.load(Ordering::Relaxed) as u32;
    if cached != 0 {
        return cached;
    }
    let w = WINDOW.load(Ordering::Relaxed);
    if w == 0 {
        return 0;
    }
    let Ok(c) = CString::new("SDL_GetWindowID") else {
        return 0;
    };
    let f = unsafe { libc::dlsym(libc::RTLD_DEFAULT, c.as_ptr()) };
    if f.is_null() {
        return 0;
    }
    let get: extern "C" fn(u64) -> u32 = unsafe { std::mem::transmute(f) };
    let id = get(w);
    if id != 0 {
        ID.store(id as u64, Ordering::Relaxed);
    }
    id
}

fn elapsed_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Write scripted event `e` into the client's 128-byte `SDL_Event`. Offsets
/// are SDL 3's (see SDL_events.h): mouse-motion and mouse-button share the
/// header, window id and `which`; the button struct adds button/down at 24.
unsafe fn write_event(buf: *mut u8, e: &Ev) {
    unsafe { std::ptr::write_bytes(buf, 0, 128) };
    let win = window_id();
    let put32 = |off: usize, v: u32| unsafe { buf.add(off).cast::<u32>().write_unaligned(v) };
    let putf = |off: usize, v: f32| unsafe { buf.add(off).cast::<f32>().write_unaligned(v) };
    match e.act {
        Act::Move => {
            put32(0, 0x400); // SDL_EVENT_MOUSE_MOTION
            put32(16, win); // windowID
            put32(24, 0); // state (no buttons held)
            putf(28, e.x);
            putf(32, e.y);
            putf(36, 0.0); // xrel
            putf(40, 0.0); // yrel
        }
        Act::Down | Act::Up => {
            let down = matches!(e.act, Act::Down);
            put32(0, if down { 0x401 } else { 0x402 });
            put32(16, win);
            unsafe {
                buf.add(24).write(e.button); // button
                buf.add(25).write(down as u8); // down
                buf.add(26).write(1); // clicks
            }
            putf(28, e.x);
            putf(32, e.y);
        }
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
    unsafe { write_event(event, &s[i]) };
    let e = &s[i];
    let kind = match e.act {
        Act::Move => "move",
        Act::Down => "down",
        Act::Up => "up",
    };
    eprintln!(
        "aerie-loader: input {kind} {} {} (event {}/{}, window {})",
        e.x,
        e.y,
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
    if real != 0 && name == "SDL_PollEvent" && std::env::var_os("AERIE_INPUT").is_some() {
        let _ = REAL_POLL.set(real);
        return Some(poll as *const () as u64);
    }
    None
}

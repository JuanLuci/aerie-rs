//! Touch controls. The game activity draws them over SDL's surface
//! (`TouchControls.java`) and reports each change here, through JNI in
//! aerie-play; these turn it into the keyboard and mouse input of a
//! desktop player, pushed into SDL's own queue. A held key is also set in
//! SDL's keyboard state, which the client reads for movement.

use std::sync::atomic::Ordering;

use super::input::{sdl_sym, window_id, WINDOW};

const MASK: u32 = 0x4000_0000;

/// The SDL keycode of scancode `sc`, for the keys the controls use.
fn keycode(sc: u32) -> u32 {
    match sc {
        4..=29 => b'a' as u32 + (sc - 4),
        30..=38 => b'1' as u32 + (sc - 30),
        39 => b'0' as u32,
        40 => 0x0d,
        41 => 0x1b,
        42 => 0x08,
        43 => 0x09,
        44 => 0x20,
        _ => sc | MASK,
    }
}

fn ticks_ns() -> u64 {
    sdl_sym("SDL_GetTicksNS").map_or(0, |f| {
        let f: extern "C" fn() -> u64 = unsafe { std::mem::transmute(f as usize) };
        f()
    })
}

/// Pushes a 128-byte `SDL_Event` filled in by `fill` after the common
/// header (type, timestamp, window id).
fn push(kind: u32, fill: impl FnOnce(&mut [u8; 128])) {
    let Some(f) = sdl_sym("SDL_PushEvent") else {
        return;
    };
    let mut e = [0u8; 128];
    e[0..4].copy_from_slice(&kind.to_le_bytes());
    e[8..16].copy_from_slice(&ticks_ns().to_le_bytes());
    e[16..20].copy_from_slice(&window_id().to_le_bytes());
    fill(&mut e);
    let f: extern "C" fn(*mut u8) -> bool = unsafe { std::mem::transmute(f as usize) };
    f(e.as_mut_ptr());
}

fn put(e: &mut [u8; 128], at: usize, v: [u8; 4]) {
    e[at..at + 4].copy_from_slice(&v);
}

/// Whether the player is in a world: the client holds the mouse in
/// relative mode there, and lets it go for menus, the inventory and chat.
pub fn playing() -> bool {
    let w = WINDOW.load(Ordering::Relaxed);
    if w == 0 {
        return false;
    }
    sdl_sym("SDL_GetWindowRelativeMouseMode").is_some_and(|f| {
        let f: extern "C" fn(u64) -> bool = unsafe { std::mem::transmute(f as usize) };
        f(w)
    })
}

/// A key (by SDL scancode) pressed or released.
pub fn key(sc: u32, down: bool) {
    if sc == 0 || sc >= 512 {
        return;
    }
    if let Some(f) = sdl_sym("SDL_GetKeyboardState") {
        let f: extern "C" fn(*mut i32) -> *mut u8 = unsafe { std::mem::transmute(f as usize) };
        let state = f(std::ptr::null_mut());
        if !state.is_null() {
            unsafe { state.add(sc as usize).write(down as u8) };
        }
    }
    push(if down { 0x300 } else { 0x301 }, |e| {
        put(e, 24, sc.to_le_bytes());
        put(e, 28, keycode(sc).to_le_bytes());
        e[36] = down as u8;
    });
}

static BUTTONS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// A mouse button (1 left, 2 middle, 3 right) pressed or released.
pub fn button(b: u8, down: bool) {
    let bit = 1u32 << (b.max(1) - 1);
    if down {
        BUTTONS.fetch_or(bit, Ordering::Relaxed);
    } else {
        BUTTONS.fetch_and(!bit, Ordering::Relaxed);
    }
    push(if down { 0x401 } else { 0x402 }, |e| {
        put(e, 20, 1u32.to_le_bytes());
        e[24] = b;
        e[25] = down as u8;
        e[26] = 1;
    });
}

/// The view turned by `(dx, dy)`, as relative mouse motion.
pub fn look(dx: f32, dy: f32) {
    let held = BUTTONS.load(Ordering::Relaxed);
    push(0x400, |e| {
        put(e, 20, 1u32.to_le_bytes());
        put(e, 24, held.to_le_bytes());
        put(e, 36, dx.to_le_bytes());
        put(e, 40, dy.to_le_bytes());
    });
}

/// The mouse wheel turned by `dy` notches (positive away from the user).
pub fn wheel(dy: f32) {
    push(0x403, |e| {
        put(e, 20, 1u32.to_le_bytes());
        put(e, 28, dy.to_le_bytes());
        put(e, 48, (dy as i32).to_le_bytes());
    });
}

/// Frames per second over the last second.
pub fn fps() -> u32 {
    super::sys::FPS.load(Ordering::Relaxed)
}

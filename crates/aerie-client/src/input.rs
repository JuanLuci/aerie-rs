//! The free camera and what moves it: WASD and the mouse on a desktop, a
//! floating stick, a look drag and two buttons (up, down) on a touch screen.

use std::collections::HashMap;

use glam::Vec3;
use winit::keyboard::KeyCode;

use crate::gfx::{UiVertex, look_dir};

/// Radians of look per pixel dragged on a touch screen.
const TOUCH_LOOK: f32 = 0.0045;
/// Radians per pixel of mouse motion.
const MOUSE_LOOK: f32 = 0.0025;

#[derive(Clone, Copy)]
enum Role {
    Stick,
    Look,
    Up,
    Down,
}

struct Finger {
    role: Role,
    start: (f32, f32),
    now: (f32, f32),
}

pub struct Controls {
    pub pos: [f64; 3],
    pub yaw: f32,
    pub pitch: f32,
    /// Blocks per second.
    pub speed: f32,
    held: Vec<KeyCode>,
    fingers: HashMap<u64, Finger>,
    /// Whether anything but the network moved the camera.
    pub moved: bool,
    /// Set once a touch has been seen: the controls are drawn then.
    pub touch_seen: bool,
    /// Where the window is not safe to draw (left, top, right, bottom, pixels): the buttons keep
    /// clear of it.
    pub insets: [f32; 4],
}

impl Controls {
    pub fn new() -> Self {
        Self {
            pos: [0.0, 100.0, 0.0],
            yaw: 0.0,
            pitch: -0.3,
            speed: 14.0,
            held: Vec::new(),
            fingers: HashMap::new(),
            moved: false,
            touch_seen: false,
            insets: [0.0; 4],
        }
    }

    pub fn eye(&self) -> Vec3 {
        Vec3::new(self.pos[0] as f32, self.pos[1] as f32, self.pos[2] as f32)
    }

    pub fn key(&mut self, code: KeyCode, down: bool) {
        self.held.retain(|k| *k != code);
        if down {
            self.held.push(code);
        }
    }

    pub fn look(&mut self, dx: f32, dy: f32, k: f32) {
        self.yaw -= dx * k;
        self.pitch = (self.pitch - dy * k).clamp(-1.55, 1.55);
        self.moved = true;
    }

    pub fn mouse(&mut self, dx: f32, dy: f32) {
        self.look(dx, dy, MOUSE_LOOK);
    }

    pub fn scroll(&mut self, lines: f32) {
        self.speed = (self.speed * 1.2f32.powf(lines)).clamp(2.0, 400.0);
    }

    /// A finger went down (`phase` 0), moved (1) or went up (2).
    pub fn touch(&mut self, phase: u8, id: u64, at: (f32, f32), size: (f32, f32)) {
        self.touch_seen = true;
        match phase {
            0 => {
                let (bw, bh) = (size.1 * 0.16, size.1 * 0.16);
                let in_btn = |i: f32| {
                    let x0 = size.0 - self.insets[2] - bw * 1.4;
                    let y0 = size.1 - self.insets[3] - bh * (1.5 + i * 1.3);
                    at.0 >= x0 && at.0 <= x0 + bw && at.1 >= y0 && at.1 <= y0 + bh
                };
                let role = if in_btn(0.0) {
                    Role::Down
                } else if in_btn(1.0) {
                    Role::Up
                } else if at.0 < size.0 * 0.4 {
                    Role::Stick
                } else {
                    Role::Look
                };
                // One finger per stick.
                if matches!(role, Role::Stick)
                    && self.fingers.values().any(|f| matches!(f.role, Role::Stick))
                {
                    return;
                }
                self.fingers.insert(
                    id,
                    Finger {
                        role,
                        start: at,
                        now: at,
                    },
                );
            }
            1 => {
                if let Some(f) = self.fingers.get_mut(&id) {
                    let d = (at.0 - f.now.0, at.1 - f.now.1);
                    f.now = at;
                    if matches!(f.role, Role::Look) {
                        self.look(d.0, d.1, TOUCH_LOOK);
                    }
                }
            }
            _ => {
                self.fingers.remove(&id);
            }
        }
    }

    /// Moves the camera for `dt` seconds.
    pub fn update(&mut self, dt: f32, size: (f32, f32)) {
        let held = |k: KeyCode| self.held.contains(&k);
        let mut fwd = held(KeyCode::KeyW) as i32 as f32 - held(KeyCode::KeyS) as i32 as f32;
        let mut right = held(KeyCode::KeyD) as i32 as f32 - held(KeyCode::KeyA) as i32 as f32;
        let mut up = held(KeyCode::Space) as i32 as f32
            - (held(KeyCode::ShiftLeft) || held(KeyCode::KeyC)) as i32 as f32;
        let mut speed = self.speed;
        if held(KeyCode::ControlLeft) {
            speed *= 4.0;
        }
        let radius = size.1 * 0.14;
        for f in self.fingers.values() {
            match f.role {
                Role::Stick => {
                    let d = (f.now.0 - f.start.0, f.now.1 - f.start.1);
                    fwd -= (d.1 / radius).clamp(-1.0, 1.0);
                    right += (d.0 / radius).clamp(-1.0, 1.0);
                }
                Role::Up => up += 1.0,
                Role::Down => up -= 1.0,
                Role::Look => {}
            }
        }
        if fwd == 0.0 && right == 0.0 && up == 0.0 {
            return;
        }
        let f = look_dir(self.yaw, self.pitch);
        let r = Vec3::new(f.z, 0.0, -f.x).normalize_or_zero();
        let v = (f * fwd + r * right + Vec3::Y * up) * speed * dt;
        for i in 0..3 {
            self.pos[i] += v[i] as f64;
        }
        self.moved = true;
    }

    /// The touch controls as flat shapes in clip space.
    pub fn ui(&self, size: (f32, f32)) -> Vec<UiVertex> {
        let mut out = Vec::new();
        if !self.touch_seen {
            return out;
        }
        let ndc = |p: (f32, f32)| [p.0 / size.0 * 2.0 - 1.0, 1.0 - p.1 / size.1 * 2.0];
        let radius = size.1 * 0.14;
        let push = |out: &mut Vec<UiVertex>, pts: &[(f32, f32)], color: [f32; 4]| {
            for &p in pts {
                out.push(UiVertex { pos: ndc(p), color });
            }
        };
        let (bw, bh) = (size.1 * 0.16, size.1 * 0.16);
        for (i, up) in [(0.0f32, false), (1.0, true)] {
            let x0 = size.0 - self.insets[2] - bw * 1.4;
            let y0 = size.1 - self.insets[3] - bh * (1.5 + i * 1.3);
            let (a, b, c, d) = ((x0, y0), (x0 + bw, y0), (x0 + bw, y0 + bh), (x0, y0 + bh));
            push(&mut out, &[a, b, c, a, c, d], [1.0, 1.0, 1.0, 0.18]);
            // An arrow up or down.
            let (cx, cy) = (x0 + bw * 0.5, y0 + bh * 0.5);
            let s = bw * 0.18;
            let tri = if up {
                [(cx - s, cy + s), (cx + s, cy + s), (cx, cy - s)]
            } else {
                [(cx - s, cy - s), (cx + s, cy - s), (cx, cy + s)]
            };
            push(&mut out, &tri, [1.0, 1.0, 1.0, 0.5]);
        }
        let disc = |out: &mut Vec<UiVertex>, c: (f32, f32), r: f32, col: [f32; 4]| {
            const N: usize = 28;
            for i in 0..N {
                let a0 = i as f32 / N as f32 * std::f32::consts::TAU;
                let a1 = (i + 1) as f32 / N as f32 * std::f32::consts::TAU;
                let pts = [
                    c,
                    (c.0 + r * a0.cos(), c.1 + r * a0.sin()),
                    (c.0 + r * a1.cos(), c.1 + r * a1.sin()),
                ];
                push(out, &pts, col);
            }
        };
        for f in self.fingers.values() {
            if matches!(f.role, Role::Stick) {
                disc(&mut out, f.start, radius, [1.0, 1.0, 1.0, 0.15]);
                let d = (f.now.0 - f.start.0, f.now.1 - f.start.1);
                let len = (d.0 * d.0 + d.1 * d.1).sqrt().max(1e-3);
                let k = len.min(radius) / len;
                disc(
                    &mut out,
                    (f.start.0 + d.0 * k, f.start.1 + d.1 * k),
                    radius * 0.4,
                    [1.0, 1.0, 1.0, 0.45],
                );
            }
        }
        out
    }
}

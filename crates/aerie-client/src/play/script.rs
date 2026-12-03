//! `--screenshot --do "step; step"`: the player does things in the world
//! before the last frame is saved, through the same controls a person
//! uses (keys, mouse buttons, touches), so a run shows end to end that
//! walking, breaking, placing and the inventory work against a server.

use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use winit::keyboard::KeyCode;

use crate::app::Session;
use crate::gfx::{Gfx, Renderer, render_to_pixels};

/// Frames per second of the scripted run.
const HZ: f32 = 60.0;

pub struct Runner<'a> {
    pub s: &'a mut Session,
    pub g: &'a Gfx,
    pub r: &'a mut Renderer,
    pub size: (u32, u32),
    finger: u64,
}

impl<'a> Runner<'a> {
    pub fn new(s: &'a mut Session, g: &'a Gfx, r: &'a mut Renderer, size: (u32, u32)) -> Self {
        Self {
            s,
            g,
            r,
            size,
            finger: 100,
        }
    }

    fn fsize(&self) -> (f32, f32) {
        (self.size.0 as f32, self.size.1 as f32)
    }

    /// One frame of the game, at the scripted pace.
    fn frame(&mut self) {
        let dt = 1.0 / HZ;
        let t = Instant::now();
        let size = self.fsize();
        self.s.pump();
        // A phone's density for the screen's size, as the UI takes it.
        self.s.controls.update(dt, size, crate::ui::scale_for(size));
        self.s.step(dt, size);
        self.s.publish_pose();
        self.s.mesh_for(Duration::from_millis(4));
        // What a window's frame builds for drawing (entities, the arms, what
        // hangs on them), without drawing it.
        self.s.upload(self.g, self.r);
        // Laid out as in a window: the HUD's buttons are where taps find them.
        let _ = self.s.ui(size);
        // The frame graph counts the work, as a window's frame would.
        let busy = t.elapsed().as_secs_f32() * 1000.0;
        self.s.play.perf.frame(busy.max(dt * 1000.0));
        self.s.play.perf.cpu_ms = busy;
        let left = Duration::from_secs_f32(dt).saturating_sub(t.elapsed());
        std::thread::sleep(left);
    }

    fn frames_for(&mut self, secs: f32) {
        let n = (secs * HZ).round().max(1.0) as usize;
        for _ in 0..n {
            self.frame();
        }
    }

    /// Saves what the screen shows now, HUD included.
    pub fn shot(&mut self, file: &std::path::Path) -> Result<()> {
        self.s.mesh_for(Duration::from_secs(10));
        self.snap(file)
    }

    /// Saves what the screen shows now, without waiting for the meshing
    /// under way (what a window would show this frame).
    pub fn snap(&mut self, file: &std::path::Path) -> Result<()> {
        self.s.upload(self.g, self.r);
        let size = self.fsize();
        let ui = self.s.ui(size);
        let (eye, yaw, pitch) = self.s.camera();
        let px = render_to_pixels(self.g, self.r, self.size, eye, yaw, pitch, &ui)?;
        image::save_buffer(file, &px, self.size.0, self.size.1, image::ColorType::Rgba8)?;
        log::info!("saved {}", file.display());
        Ok(())
    }

    fn touch(&mut self, phase: u8, at: [f32; 2]) {
        let size = self.fsize();
        let px = (at[0] * size.0, at[1] * size.1);
        self.s.controls.touch_seen = true;
        if phase == 0 && self.s.play.press(px) {
            self.s.controls.touch.ignore(self.finger);
            return;
        }
        self.s.controls.touch(phase, self.finger, px, size);
    }

    fn log(&self) {
        let p = &self.s.play;
        let target = p.target.map(|t| {
            let b = self.s.world.block(t.cell[0], t.cell[1], t.cell[2]);
            format!("{:?} (block {b:?}) face {:?}", t.cell, t.normal)
        });
        let hotbar: Vec<String> = p
            .items
            .sections
            .get(&crate::play::items::HOTBAR)
            .map(|s| {
                s.slots
                    .iter()
                    .map(|(i, st)| format!("{i}:{}x{}", st.id, st.quantity))
                    .collect()
            })
            .unwrap_or_default();
        log::info!(
            "player: feet {:.2} {:.2} {:.2}, on ground {}, flying {}, {}, slot {} holding {:?}, target {}, hotbar [{}]",
            p.body.feet[0],
            p.body.feet[1],
            p.body.feet[2],
            p.body.on_ground,
            p.body.flying,
            if p.creative { "creative" } else { "adventure" },
            p.items.slot(),
            p.items.held().map(|s| (&s.id, s.quantity)),
            target.unwrap_or_else(|| "none".into()),
            hotbar.join(", ")
        );
        let fx = &self.s.particles;
        log::info!(
            "particles: {} live of {}, {} drawn, update {} us, build {} us",
            fx.live(),
            fx.max_live(),
            fx.instances.len(),
            fx.cost_us.0,
            fx.cost_us.1
        );
    }

    /// Runs one step.
    pub fn step(&mut self, line: &str) -> Result<()> {
        log::info!("do: {line}");
        let words: Vec<&str> = line.split_whitespace().collect();
        let num = |i: usize| -> Result<f32> {
            words
                .get(i)
                .and_then(|w| w.parse().ok())
                .with_context(|| format!("`{line}`: a number expected"))
        };
        match words.first().copied().unwrap_or("") {
            "wait" => self.frames_for(num(1)?),
            "look" => {
                self.s.controls.yaw = num(1)?;
                self.s.controls.pitch = num(2)?;
                self.frame();
            }
            "turn" => {
                self.s.controls.turn(-num(1)?, -num(2)?);
                self.frame();
            }
            "walk" | "back" => {
                let k = if words[0] == "walk" {
                    KeyCode::KeyW
                } else {
                    KeyCode::KeyS
                };
                self.s.controls.key(k, true);
                self.frames_for(num(1)?);
                self.s.controls.key(k, false);
                self.frame();
            }
            "sprint" => {
                self.s.controls.key(KeyCode::ControlLeft, true);
                self.s.controls.key(KeyCode::KeyW, true);
                self.frames_for(num(1)?);
                self.s.controls.key(KeyCode::KeyW, false);
                self.s.controls.key(KeyCode::ControlLeft, false);
                self.frame();
            }
            "jump" => {
                self.s.controls.key(KeyCode::Space, true);
                self.frame();
                self.s.controls.key(KeyCode::Space, false);
                self.frames_for(0.8);
            }
            "drop" => {
                self.s.controls.key(KeyCode::KeyG, true);
                self.frame();
                self.s.controls.key(KeyCode::KeyG, false);
                self.frames_for(0.5);
            }
            "fly" => {
                self.s.controls.key(KeyCode::KeyF, true);
                self.frame();
                self.s.controls.key(KeyCode::KeyF, false);
            }
            "break" => {
                self.s.controls.mouse_button(true, true);
                self.frames_for(num(1)?);
                self.s.controls.mouse_button(true, false);
                // How long to watch after letting go (half a second unless given).
                self.frames_for(num(2).unwrap_or(0.5));
            }
            "place" => {
                self.s.controls.mouse_button(false, true);
                self.frames_for(0.6);
            }
            "tap" => {
                let at = [num(1)?, num(2)?];
                self.finger += 1;
                self.touch(0, at);
                self.frame();
                self.touch(2, at);
                self.frames_for(0.6);
            }
            "hold" => {
                let at = [num(1)?, num(2)?];
                self.finger += 1;
                self.touch(0, at);
                self.frames_for(num(3)?);
                self.touch(2, at);
                self.frames_for(0.5);
            }
            "slot" => {
                let n = num(1)? as i32;
                self.s.play.choose_slot(n);
                self.frame();
            }
            "use" => {
                self.s.controls.use_block();
                self.frames_for(1.0);
            }
            // The touch controls' Use button.
            "use-button" => {
                let c = self
                    .s
                    .controls
                    .touch
                    .placement(crate::touch::layout::Control::Use)
                    .center;
                self.finger += 1;
                self.touch(0, c);
                self.frame();
                self.touch(2, c);
                self.frames_for(1.0);
            }
            // A tap on the use prompt under the crosshair (the touch screen's
            // way to use what is aimed at).
            "tap-use" => {
                self.s.controls.touch_seen = true;
                let size = self.fsize();
                self.frame();
                let _ = self.s.ui(size);
                let r = self
                    .s
                    .play
                    .hud_hits
                    .iter()
                    .find(|(_, h)| *h == crate::play::hud::Hit::Use)
                    .map(|(r, _)| *r)
                    .context("tap-use: no use prompt shown")?;
                let at = [(r.x + r.w / 2.0) / size.0, (r.y + r.h / 2.0) / size.1];
                self.finger += 1;
                self.touch(0, at);
                self.frame();
                self.touch(2, at);
                self.frames_for(1.0);
            }
            "inventory" => {
                self.s.controls.key(KeyCode::KeyE, true);
                self.frame();
                self.s.controls.key(KeyCode::KeyE, false);
            }
            // The frame rate's tap: the graph, then the debug screen too.
            "third" => self.s.controls.third_person = !self.s.controls.third_person,
            // N frames each with an upload of everything drawn (the
            // CPU side of drawing; `AERIE_UPLOAD_PROF` logs its parts).
            "bench" => {
                let n = num(1)? as usize;
                let t = Instant::now();
                for _ in 0..n {
                    self.frame();
                    self.s.upload(self.g, self.r);
                }
                log::info!(
                    "bench: {:.2} ms a frame",
                    t.elapsed().as_secs_f64() * 1000.0 / n as f64
                );
            }
            "perf" => {
                self.s.play.perf.cycle();
                self.frame();
            }
            "move" => {
                let from = (num(1)? as i32, num(2)? as i32);
                let to = (num(3)? as i32, num(4)? as i32);
                self.s.play.move_stack(from, to);
                self.frames_for(0.5);
            }
            "chat" => {
                let text = line.trim_start()["chat".len()..].trim();
                self.s.play.chat(text);
                self.frames_for(1.0);
            }
            "shot" => {
                let f = words.get(1).context("shot: a file name")?;
                self.shot(std::path::Path::new(f))?;
            }
            // The left mouse button held down / let go (a swing, breaking).
            // W held down / let go (a shot while walking).
            "walkdown" => self.s.controls.key(KeyCode::KeyW, true),
            "walkup" => self.s.controls.key(KeyCode::KeyW, false),
            "mousedown" => self.s.controls.mouse_button(true, true),
            "mouseup" => self.s.controls.mouse_button(true, false),
            // A damage number on the nearest other entity, as if the
            // player had hit it (tests the numbers and the red flush).
            "hitnum" => {
                let text = words.get(1).context("hitnum: a text")?.to_string();
                let ents = &mut self.s.entities;
                let eye = self.s.controls.eye();
                let near = ents
                    .list
                    .iter()
                    .filter(|(id, e)| **id != ents.own && e.at.distance(eye) > 2.0)
                    .min_by(|a, b| a.1.at.distance(eye).total_cmp(&b.1.at.distance(eye)))
                    .map(|(id, _)| *id);
                if let Some(id) = near {
                    let at = ents.list[&id].at + glam::Vec3::Y * 0.6;
                    ents.hit(id, text, [255, 90, 70], 0.0);
                    // Facing it, a little above.
                    let d = (at - eye).normalize_or_zero();
                    let c = &mut self.s.controls;
                    c.yaw = (-d.x).atan2(-d.z);
                    c.pitch = d.y.asin() + 0.15;
                }
                self.frame();
            }
            "snap" => {
                let f = words.get(1).context("snap: a file name")?;
                self.snap(std::path::Path::new(f))?;
            }
            "fx" => {
                // A particle effect a few blocks in front of the camera, as
                // if the server had started it there.
                let name = words.get(1).context("fx: an effect name")?;
                let dist = num(2).unwrap_or(3.0);
                let c = &self.s.controls;
                let at = c.eye() + crate::gfx::look_dir(c.yaw, c.pitch) * dist;
                let ok = self
                    .s
                    .particles
                    .spawn(name, crate::particles::Place::at(at));
                log::info!(
                    "effect {name} at {at:?}: {}",
                    if ok { "started" } else { "unknown" }
                );
                self.frame();
            }
            "log" => self.log(),
            other => bail!("no step named {other}"),
        }
        Ok(())
    }
}

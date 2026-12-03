//! Particle effects: the server's definitions (`defs`), a CPU simulation of
//! a capped number of particles, and what the renderer draws of them each
//! frame (`gpu`, one instanced draw of camera-facing quads). Effects start
//! when the server says so (an effect at a point, a block's effect for an
//! event) and from what the player does (hits, steps, landings).
//!
//! The pools are allocated once; a frame only reuses them.

pub mod atlas;
pub mod defs;
pub mod gpu;

use std::sync::Arc;

use aerie_assets::pack::Pack;
use aerie_protocol::proto;
use glam::{EulerRot, Quat, Vec3};

use atlas::Atlas;
use defs::{Blend, Facing, Library, OnHit, Span, SpawnerDef, SystemDef, Track};
pub use gpu::Instance;

/// The block events, as the protocol numbers them.
pub mod event {
    pub const RUN: usize = 1;
    pub const SPRINT: usize = 2;
    pub const SOFT_LAND: usize = 3;
    pub const HARD_LAND: usize = 4;
    pub const HIT: usize = 6;
    #[cfg(test)]
    pub const BREAK: usize = 7;
}

/// Live particles at most, at full quality.
pub fn default_cap() -> usize {
    if cfg!(target_os = "android") {
        1536
    } else {
        4096
    }
}

/// The side of the particle texture sheet, in pixels.
pub fn sheet_size() -> u32 {
    if cfg!(target_os = "android") {
        1024
    } else {
        2048
    }
}

/// Emitters at most.
const EMITTERS: usize = 640;
/// An effect that never ends by itself is stopped after this long.
const ENDLESS: f32 = 30.0;
/// Effects farther than this (when the effect gives no distance) are not started.
const CULL: f32 = 96.0;

/// Nearer than this the camera offset brings no quad (a quad on the eye
/// fills the screen).
const OFFSET_NEAREST: f32 = 0.3;

/// `CameraOffset`: moved along the view ray, positive away from the camera
/// (the assets' negative values keep effects in front of surfaces), never
/// nearer than `OFFSET_NEAREST` unless it already was.
fn camera_offset(pos: Vec3, eye: Vec3, offset: f32) -> Vec3 {
    let d = pos.distance(eye);
    if d < 1e-4 {
        return pos;
    }
    let to = (d + offset).max(d.min(OFFSET_NEAREST));
    eye + (pos - eye) / d * to
}

#[derive(Clone, Copy)]
struct Particle {
    pos: Vec3,
    vel: Vec3,
    age: f32,
    life: f32,
    seed: u32,
    emitter: u32,
    scale: [f32; 2],
    angle: f32,
    /// Bit 0: U flipped, bit 1: V flipped.
    flip: u8,
    stopped: bool,
}

struct Emitter {
    def: Arc<SpawnerDef>,
    system: Arc<SystemDef>,
    group: usize,
    tex: u16,
    origin: Vec3,
    rot: Quat,
    scale: f32,
    tint: [f32; 3],
    vel: Vec3,
    age: f32,
    delay: f32,
    life: f32,
    stop_at: f32,
    rate: f32,
    carry: f32,
    wave_left: u32,
    wave_wait: f32,
    max_live: u32,
    live: u32,
    /// Emits no more; the slot is freed when its last particle dies.
    done: bool,
    /// Its particles die at once.
    kill: bool,
    /// The share of particles emitted, for distance and load.
    lod: f32,
    name: u64,
    /// The thing it hangs on (a block, a held item; 0 for none): such an
    /// emitter runs until stopped, and moves with it.
    tag: u64,
    /// Where it was started or last moved to (`Place::at`).
    anchor: Vec3,
}

/// A small fast random generator (xorshift).
struct Rng(u32);

impl Rng {
    fn next(&mut self) -> u32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        x
    }

    fn f(&mut self) -> f32 {
        (self.next() >> 8) as f32 / (1u32 << 24) as f32
    }
}

/// A random number in 0..1 for property `k` of the particle with `seed`
/// (the same every frame, so its picks hold over its life).
fn rand_of(seed: u32, k: u32) -> f32 {
    let mut x = seed ^ k.wrapping_mul(0x9e37_79b9);
    x = (x ^ (x >> 16)).wrapping_mul(0x7feb_352d);
    x = (x ^ (x >> 15)).wrapping_mul(0x846c_a68b);
    x ^= x >> 16;
    (x >> 8) as f32 / (1u32 << 24) as f32
}

fn name_hash(s: &str) -> u64 {
    // FNV-1a.
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h
}

/// A track's value at life `t`, between keyframes, each picked by `r`.
fn eval(track: &Track, t: f32, r: f32) -> Option<f32> {
    let first = track.first()?;
    if t <= first.0 {
        return Some(first.1.at(r));
    }
    for w in track.windows(2) {
        let (a, b) = (w[0], w[1]);
        if t <= b.0 {
            let k = if b.0 > a.0 {
                (t - a.0) / (b.0 - a.0)
            } else {
                1.0
            };
            return Some(a.1.at(r) + (b.1.at(r) - a.1.at(r)) * k);
        }
    }
    track.last().map(|l| l.1.at(r))
}

fn eval_keys<T: Copy>(keys: &[(f32, T)], t: f32, lerp: impl Fn(T, T, f32) -> T) -> Option<T> {
    let first = keys.first()?;
    if t <= first.0 {
        return Some(first.1);
    }
    for w in keys.windows(2) {
        if t <= w[1].0 {
            let k = if w[1].0 > w[0].0 {
                (t - w[0].0) / (w[1].0 - w[0].0)
            } else {
                1.0
            };
            return Some(lerp(w[0].1, w[1].1, k));
        }
    }
    keys.last().map(|l| l.1)
}

/// The direction of a yaw and pitch in degrees (pitch 90: up; yaw 0: +Z).
fn direction(yaw: f32, pitch: f32) -> Vec3 {
    let (y, p) = (yaw.to_radians(), pitch.to_radians());
    Vec3::new(p.cos() * y.sin(), p.sin(), p.cos() * y.cos())
}

fn degrees_rot(r: [f32; 3]) -> Quat {
    Quat::from_euler(
        EulerRot::YXZ,
        r[0].to_radians(),
        r[1].to_radians(),
        r[2].to_radians(),
    )
}

pub struct Particles {
    pub lib: Library,
    pub atlas: Atlas,
    particles: Vec<Particle>,
    emitters: Vec<Option<Emitter>>,
    free: Vec<u32>,
    /// Live particles allowed now, and at full quality.
    cap: usize,
    max_cap: usize,
    rng: Rng,
    eye: Vec3,
    /// What the renderer gets: built each frame, back to front.
    pub instances: Vec<Instance>,
    order: Vec<(f32, u32)>,
    scratch: Vec<Instance>,
    /// Spawn requests for effects not defined (yet), logged once each.
    missing: std::collections::HashSet<String>,
    /// CPU time of the last update and build, in microseconds.
    pub cost_us: (u32, u32),
    /// Particles started since the beginning (for checks).
    pub spawned: u64,
    /// Where and when (`clock`) the player's own blows showed.
    own_hits: Vec<(Vec3, f32)>,
    clock: f32,
}

/// Where and how an effect is started.
#[derive(Clone, Copy, Debug)]
pub struct Place {
    pub at: Vec3,
    pub rot: Quat,
    pub scale: f32,
    pub tint: [f32; 3],
    /// Seconds after which it stops (0: its own life).
    pub max: f32,
    /// Share of the effect's particles started (1: all).
    pub amount: f32,
}

impl Place {
    pub fn at(at: Vec3) -> Self {
        Self {
            at,
            rot: Quat::IDENTITY,
            scale: 1.0,
            tint: [1.0; 3],
            max: 0.0,
            amount: 1.0,
        }
    }
}

impl Particles {
    pub fn new(pack: Option<Pack>) -> Self {
        let cap = default_cap();
        Self {
            lib: Library::default(),
            atlas: Atlas::new(pack, sheet_size()),
            particles: Vec::with_capacity(cap),
            emitters: (0..EMITTERS).map(|_| None).collect(),
            free: (0..EMITTERS as u32).rev().collect(),
            cap,
            max_cap: cap,
            rng: Rng(0x1234_5678),
            eye: Vec3::ZERO,
            instances: Vec::with_capacity(cap),
            order: Vec::with_capacity(cap),
            scratch: Vec::with_capacity(cap),
            missing: Default::default(),
            cost_us: (0, 0),
            spawned: 0,
            own_hits: Vec::new(),
            clock: 0.0,
        }
    }

    pub fn live(&self) -> usize {
        self.particles.len()
    }

    pub fn max_live(&self) -> usize {
        self.max_cap
    }

    /// Scales the particle budget (0.25..1), as the frame's load allows.
    pub fn set_quality(&mut self, q: f32) {
        self.cap = ((self.max_cap as f32 * q.clamp(0.25, 1.0)) as usize).max(64);
    }

    /// A packet about particles (net thread decoded it).
    pub fn packet(&mut self, p: Incoming) {
        match p {
            Incoming::Systems(m) => self.lib.update_systems(&m),
            Incoming::Spawners(m) => self.lib.update_spawners(&m),
            Incoming::Sets(m) => self.lib.update_sets(&m),
            Incoming::Spawn(m) => {
                let Some(id) = &m.particle_system_id else {
                    return;
                };
                log::debug!("server effect {id} at {:?}", m.position);
                let at = m.position.as_ref().map_or(Vec3::ZERO, |p| {
                    Vec3::new(p.x as f32, p.y as f32, p.z as f32)
                });
                let rot = m.rotation.as_ref().map_or(Quat::IDENTITY, |d| {
                    Quat::from_euler(EulerRot::YXZ, d.yaw, d.pitch, d.roll)
                });
                self.spawn(
                    id,
                    Place {
                        at,
                        rot,
                        scale: if m.scale > 0.0 { m.scale } else { 1.0 },
                        tint: defs::tint(m.color.as_ref()),
                        max: m.max_duration.max(0.0),
                        amount: 1.0,
                    },
                );
            }
            Incoming::SpawnBlock(m) => {
                let at = m.position.as_ref().map_or(Vec3::ZERO, |p| {
                    Vec3::new(p.x as f32, p.y as f32, p.z as f32)
                });
                let ev = m.particle_type.0 as usize;
                // The player's own blows already showed, smaller.
                let now = self.clock;
                if ev == event::HIT
                    && self
                        .own_hits
                        .iter()
                        .any(|(p, t)| now - t < 0.5 && p.distance(at) < 1.5)
                {
                    return;
                }
                let ok = self.block_event(m.block_id as u16, ev, at, None);
                log::debug!(
                    "server block effect {} of block {} at {at}: {}",
                    m.particle_type.0,
                    m.block_id,
                    if ok { "started" } else { "none" }
                );
            }
            Incoming::Cancel(m) => self.cancel(&m),
        }
    }

    /// The colour a block's particles take where the biome sets it (spec
    /// client-02): a block tinted by its biome on top (`share` percent)
    /// takes its top tint moved toward the biome's colour by that share,
    /// times its `ParticleColor` when the share is not whole. `None`: the
    /// particles' own rule (`ParticleColor`, else the set's colour).
    pub fn biome_tint(
        top: [u8; 3],
        share: u8,
        biome: Option<[u8; 3]>,
        particle: Option<[f32; 3]>,
    ) -> Option<[f32; 3]> {
        let s = share.min(100) as f32 / 100.0;
        let b = biome.filter(|_| s > 0.0)?;
        let mut c: [f32; 3] =
            std::array::from_fn(|i| (top[i] as f32 + (b[i] as f32 - top[i] as f32) * s) / 255.0);
        if s < 1.0
            && let Some(p) = particle
        {
            for i in 0..3 {
                c[i] *= p[i];
            }
        }
        Some(c)
    }

    /// A block's effect for `event` (`event::*`) at `at`. `tint` is the
    /// block's biome colour as its particles take it, when it has one;
    /// else its `ParticleColor`, else the set's colour.
    pub fn block_event(
        &mut self,
        block: u16,
        event: usize,
        at: Vec3,
        tint: Option<[f32; 3]>,
    ) -> bool {
        let Some((set, color)) = self.lib.blocks.get(&block) else {
            return false;
        };
        let Some(set) = set.as_ref().and_then(|s| self.lib.sets.get(s)) else {
            return false;
        };
        let Some(Some(system)) = set.systems.get(event) else {
            return false;
        };
        let place = Place {
            at: at + Vec3::from(set.offset),
            rot: Quat::IDENTITY,
            scale: set.scale,
            tint: tint.or(*color).or(set.color).unwrap_or([1.0; 3]),
            max: 0.0,
            amount: 1.0,
        };
        // The name is cloned only to end the borrow of the library.
        let system = system.clone();
        self.spawn(&system, place)
    }

    /// The player's own blow on the block whose cell centre is `at`: its
    /// `Hit` effect at once.
    pub fn block_hit(&mut self, block: u16, at: Vec3, tint: Option<[f32; 3]>) -> bool {
        let now = self.clock;
        self.own_hits.retain(|(_, t)| now - t < 1.0);
        self.own_hits.push((at, now));
        self.block_event(block, event::HIT, at, tint)
    }

    /// A blow the server reports (block damage going down): its `Hit`
    /// effect, unless it is the player's own, already shown.
    pub fn block_hit_seen(&mut self, block: u16, at: Vec3, tint: Option<[f32; 3]>) -> bool {
        let now = self.clock;
        if self
            .own_hits
            .iter()
            .any(|(p, t)| now - t < 0.6 && p.distance(at) < 0.1)
        {
            return false;
        }
        self.block_event(block, event::HIT, at, tint)
    }

    /// Whether the block has an effect for `event`.
    #[cfg(test)]
    pub fn block_has(&self, block: u16, event: usize) -> bool {
        self.lib
            .blocks
            .get(&block)
            .and_then(|(s, _)| self.lib.sets.get(s.as_ref()?))
            .is_some_and(|s| s.systems.get(event).is_some_and(Option::is_some))
    }

    /// Starts the effect `name`; false when it is unknown or too far.
    pub fn spawn(&mut self, name: &str, place: Place) -> bool {
        self.spawn_tagged(name, place, 0)
    }

    /// Starts the effect `name` hung on the thing `tag` (not 0): it runs
    /// until `stop_tag`, and `move_tag` carries it.
    pub fn spawn_attached(&mut self, name: &str, place: Place, tag: u64) -> bool {
        self.spawn_tagged(name, place, tag)
    }

    /// Stops what hangs on `tag`: nothing more starts, what flies lives
    /// out its life.
    pub fn stop_tag(&mut self, tag: u64) {
        for e in self.emitters.iter_mut().flatten() {
            if e.tag == tag {
                e.done = true;
                e.tag = 0;
            }
        }
    }

    /// Moves what hangs on `tag` to `at` (what flies keeps flying).
    /// Live particles of a moved emitter follow it, lagging by its
    /// spawner's trail multiplier (a held torch's flames stay mostly on it).
    pub fn move_tag(&mut self, tag: u64, at: Vec3) {
        let mut moved = Vec::new();
        for (k, e) in self.emitters.iter_mut().enumerate() {
            let Some(e) = e else { continue };
            if e.tag == tag {
                let d = at - e.anchor;
                e.origin += d;
                e.anchor = at;
                let follow = 1.0 - e.def.trail.clamp(0.0, 1.0);
                if follow > 0.0 && d != Vec3::ZERO {
                    moved.push((k as u32, d * follow));
                }
            }
        }
        if moved.is_empty() {
            return;
        }
        for p in &mut self.particles {
            if let Some((_, d)) = moved.iter().find(|(k, _)| *k == p.emitter) {
                p.pos += *d;
            }
        }
    }

    fn spawn_tagged(&mut self, name: &str, place: Place, tag: u64) -> bool {
        let Some(sys) = self.lib.systems.get(name).cloned() else {
            if self.missing.insert(name.to_owned()) {
                log::debug!("particle effect {name} is not defined");
            }
            return false;
        };
        let dist = place.at.distance(self.eye);
        let cull = if sys.cull > 0.0 { sys.cull } else { CULL };
        // Not started beyond the cull distance and 125 blocks more.
        if dist > cull + 125.0 && !sys.important {
            return false;
        }
        // Nearer effects get all their particles; far ones fewer.
        let lod = if dist < 24.0 {
            1.0
        } else {
            (1.0 - (dist - 24.0) / (cull - 24.0).max(1.0) * 0.7).clamp(0.3, 1.0)
        } * place.amount.clamp(0.05, 1.0);
        let name_hash = name_hash(name);
        let mut started = false;
        for (gi, g) in sys.groups.iter().enumerate() {
            let Some(def) = self.lib.spawners.get(&g.spawner).cloned() else {
                continue;
            };
            if def.blend == Blend::Hidden {
                continue;
            }
            let tex = match &def.texture {
                Some(t) => self.atlas.get(t).unwrap_or(0),
                None => 0,
            };
            for _ in 0..g.copies {
                let Some(slot) = self.free.pop() else {
                    return started;
                };
                let rot = if g.fixed {
                    degrees_rot(g.rotation)
                } else {
                    place.rot * degrees_rot(g.rotation)
                };
                let life = g
                    .life
                    .map(|l| l.at(self.rng.f()))
                    .unwrap_or(def.life)
                    .max(0.0);
                let total = def
                    .total
                    .map(|t| t.at(self.rng.f()).round().max(0.0) as u32);
                let rate = g.rate.unwrap_or(def.rate).at(self.rng.f()).max(0.0);
                let vel = g.launch.map_or(Vec3::ZERO, |l| {
                    rot * direction(l.yaw.at(self.rng.f()), l.pitch.at(self.rng.f()))
                        * l.speed.at(self.rng.f())
                        * place.scale
                });
                let mut stop_at = if sys.life > 0.0 { sys.life } else { f32::MAX };
                if place.max > 0.0 {
                    stop_at = stop_at.min(place.max);
                }
                let endless = life <= 0.0 && total.is_none() && !def.burst && stop_at == f32::MAX;
                if endless && tag == 0 {
                    stop_at = ENDLESS;
                }
                let max_live = match (g.max_live, def.max_live) {
                    (0, m) | (m, 0) => m,
                    (a, b) => a.min(b),
                };
                self.emitters[slot as usize] = Some(Emitter {
                    def: def.clone(),
                    system: sys.clone(),
                    group: gi,
                    tex,
                    origin: place.at + place.rot * Vec3::from(g.offset) * place.scale,
                    rot,
                    scale: place.scale,
                    tint: place.tint,
                    vel,
                    age: 0.0,
                    delay: g.delay,
                    life: if life > 0.0 { life } else { f32::MAX },
                    stop_at,
                    rate,
                    carry: 0.0,
                    wave_left: total.unwrap_or(u32::MAX),
                    wave_wait: 0.0,
                    max_live,
                    live: 0,
                    done: false,
                    kill: false,
                    lod,
                    name: name_hash,
                    tag,
                    anchor: place.at,
                });
                started = true;
            }
        }
        started
    }

    /// Moves the running effects named `name` by `by` (an effect that
    /// follows the camera, as the weather's): what they start from now on
    /// starts there, what flies keeps flying.
    pub fn shift_effect(&mut self, name: &str, by: Vec3) {
        let h = name_hash(name);
        for e in self.emitters.iter_mut().flatten() {
            if e.name == h && !e.done {
                e.origin += by;
            }
        }
    }

    /// Whether an effect named `name` still starts particles.
    pub fn running(&self, name: &str) -> bool {
        let h = name_hash(name);
        self.emitters
            .iter()
            .flatten()
            .any(|e| e.name == h && !e.done)
    }

    /// Stops the running effects named `name`: they start no more, and
    /// what flies lives out its life.
    pub fn stop_effect(&mut self, name: &str) {
        let h = name_hash(name);
        for e in self.emitters.iter_mut().flatten() {
            if e.name == h {
                e.done = true;
            }
        }
    }

    fn cancel(&mut self, m: &proto::CancelParticleSystems) {
        let names: Vec<u64> = m
            .particle_system_ids
            .iter()
            .flatten()
            .map(|s| name_hash(s))
            .collect();
        let (lo, hi) = (m.region_min.as_ref(), m.region_max.as_ref());
        for e in self.emitters.iter_mut().flatten() {
            if !names.is_empty() && !names.contains(&e.name) {
                continue;
            }
            if let (Some(lo), Some(hi)) = (lo, hi) {
                let o = e.origin;
                let inside = (lo.x as f32..=hi.x as f32).contains(&o.x)
                    && (lo.y as f32..=hi.y as f32).contains(&o.y)
                    && (lo.z as f32..=hi.z as f32).contains(&o.z);
                if !inside {
                    continue;
                }
            }
            e.done = true;
            e.kill |= m.instant;
        }
    }

    /// Advances everything by `dt` seconds, the camera at `eye`; `solid`
    /// tells whether a cell stops particles that collide.
    pub fn update(&mut self, dt: f32, eye: Vec3, solid: &dyn Fn(i32, i32, i32) -> bool) {
        let began = std::time::Instant::now();
        self.eye = eye;
        let dt = dt.clamp(0.0, 0.1);
        self.clock += dt;
        // Fewer new particles as the budget fills.
        let load = self.particles.len() as f32 / self.cap.max(1) as f32;
        let pressure = if load < 0.6 {
            1.0
        } else {
            ((1.0 - load) / 0.4).clamp(0.0, 1.0)
        };
        for slot in 0..self.emitters.len() {
            let Some(e) = self.emitters[slot].as_mut() else {
                continue;
            };
            if e.done {
                if e.live == 0 {
                    self.emitters[slot] = None;
                    self.free.push(slot as u32);
                }
                continue;
            }
            e.age += dt;
            if e.age >= e.stop_at {
                e.done = true;
                continue;
            }
            let t = e.age - e.delay;
            if t < 0.0 {
                continue;
            }
            if t > e.life {
                e.done = true;
                continue;
            }
            e.origin += e.vel * dt;
            if e.wave_wait > 0.0 {
                e.wave_wait -= dt;
                if e.wave_wait > 0.0 {
                    continue;
                }
                e.wave_left = e
                    .def
                    .total
                    .map_or(u32::MAX, |s| s.at(self.rng.f()).round().max(0.0) as u32);
            }
            let lod = e.lod * pressure;
            let (want, used) = if e.def.burst {
                let n = if e.wave_left == u32::MAX {
                    e.rate.round() as u32
                } else {
                    e.wave_left
                };
                ((n as f32 * lod).ceil() as u32, n)
            } else {
                e.carry += e.rate * dt;
                let n = (e.carry.floor() as u32).min(e.wave_left);
                e.carry -= n as f32;
                // Thinned out, not delayed: the share kept is random.
                let mut kept = 0;
                for _ in 0..n {
                    if lod >= 1.0 || self.rng.f() < lod {
                        kept += 1;
                    }
                }
                (kept, n)
            };
            let mut room = self.cap.saturating_sub(self.particles.len()) as u32;
            if e.max_live > 0 {
                room = room.min(e.max_live.saturating_sub(e.live));
            }
            let n = want.min(room);
            for _ in 0..n {
                let p = new_particle(e, slot as u32, &mut self.rng);
                self.particles.push(p);
                self.spawned += 1;
            }
            e.live += n;
            if e.wave_left != u32::MAX {
                e.wave_left -= used.min(e.wave_left);
                if e.wave_left == 0 {
                    let delay = e.system.groups[e.group].wave_delay.or(e.def.wave_delay);
                    match delay {
                        Some(d) => e.wave_wait = d.at(self.rng.f()).max(0.01),
                        None => e.done = true,
                    }
                }
            } else if e.def.burst {
                e.done = true;
            }
        }
        let mut i = 0;
        while i < self.particles.len() {
            let p = &mut self.particles[i];
            p.age += dt;
            let Some(e) = self.emitters[p.emitter as usize].as_mut() else {
                self.particles.swap_remove(i);
                continue;
            };
            if p.age >= p.life || e.kill {
                e.live = e.live.saturating_sub(1);
                self.particles.swap_remove(i);
                continue;
            }
            i += 1;
            if p.stopped {
                continue;
            }
            let def = &e.def;
            let mut acc = Vec3::ZERO;
            let mut keep = Vec3::ONE;
            let group = &e.system.groups[e.group].attractors;
            for a in def.attractors.iter().chain(group.iter()) {
                acc += Vec3::from(a.linear);
                // A share of the speed kept per second, per axis (0: unset).
                let d = Vec3::from(a.damping);
                if d != Vec3::ZERO {
                    keep *= d.clamp(Vec3::ZERO, Vec3::ONE);
                }
                if a.radial != 0.0 || a.tangent != 0.0 {
                    let centre = e.origin + e.rot * Vec3::from(a.pos) * e.scale;
                    let mut to = centre - p.pos;
                    let axis = Vec3::from(a.axis);
                    if axis.length_squared() > 1e-6 {
                        let n = axis.normalize();
                        to -= n * to.dot(n);
                    }
                    let d = to.length();
                    if d > 1e-4 && (a.radius <= 0.0 || d <= a.radius) {
                        let dir = to / d;
                        acc += dir * a.radial;
                        let up = if axis.length_squared() > 1e-6 {
                            axis.normalize()
                        } else {
                            Vec3::Y
                        };
                        acc += up.cross(dir).normalize_or_zero() * a.tangent;
                    }
                }
            }
            p.vel += acc * dt;
            if keep != Vec3::ONE {
                p.vel *= keep.powf(dt);
            }
            let next = p.pos + p.vel * dt;
            if let Some((stops_in_solid, on_hit)) = def.collide {
                let cell = next.floor();
                let s = solid(cell.x as i32, cell.y as i32, cell.z as i32);
                if s == stops_in_solid {
                    match on_hit {
                        OnHit::Expire => {
                            p.age = p.life;
                        }
                        OnHit::Stop => {
                            p.vel = Vec3::ZERO;
                            p.stopped = true;
                        }
                    }
                    continue;
                }
            }
            p.pos = next;
        }
        self.cost_us.0 = began.elapsed().as_micros() as u32;
    }

    /// Fills `instances` for a camera at `eye` (back to front).
    pub fn build(&mut self, eye: Vec3) {
        let began = std::time::Instant::now();
        self.scratch.clear();
        self.order.clear();
        for p in &self.particles {
            let Some(e) = self.emitters[p.emitter as usize].as_ref() else {
                continue;
            };
            let def = &e.def;
            let t = (p.age / p.life.max(1e-4)).clamp(0.0, 1.0);
            let r = |k| rand_of(p.seed, k);
            let ax = eval(&def.scale[0], t, r(1)).unwrap_or(1.0);
            let ay = eval(&def.scale[1], t, r(1)).unwrap_or(ax);
            let spot = self.atlas.spots[e.tex as usize];
            let (fw, fh) = if def.frame.0 > 0 && def.frame.1 > 0 {
                (def.frame.0, def.frame.1)
            } else {
                (spot.px.0 * spot.shrink, spot.px.1 * spot.shrink)
            };
            let mut w = p.scale[0] * ax * e.scale;
            let mut h = if def.square {
                w
            } else if def.keep_aspect {
                w * fh as f32 / fw.max(1) as f32
            } else {
                p.scale[1] * ay * e.scale
            };
            let angle = (p.angle + eval(&def.angle, t, r(2)).unwrap_or(0.0)).to_radians();
            let opacity = def.start_opacity
                * eval_keys(&def.opacity, t, |a, b, k| a + (b - a) * k).unwrap_or(1.0);
            let c = eval_keys(&def.color, t, |a: [f32; 3], b, k| {
                [
                    a[0] + (b[0] - a[0]) * k,
                    a[1] + (b[1] - a[1]) * k,
                    a[2] + (b[2] - a[2]) * k,
                ]
            })
            .or(def.start_color)
            .unwrap_or([1.0; 3]);
            let frame = eval(&def.frames, t, r(3))
                .or(def.start_frame.map(|s| s.at(r(3))))
                .unwrap_or(0.0)
                .max(0.0) as u32;
            let cols = ((spot.px.0 * spot.shrink) / fw.max(1)).max(1);
            let rows = ((spot.px.1 * spot.shrink) / fh.max(1)).max(1);
            let frame = frame.min(cols * rows - 1);
            let (fx, fy) = (frame % cols, frame / cols);
            let du = (spot.uv[2] - spot.uv[0]) / cols as f32;
            let dv = (spot.uv[3] - spot.uv[1]) / rows as f32;
            let mut uv = [
                spot.uv[0] + du * fx as f32,
                spot.uv[1] + dv * fy as f32,
                spot.uv[0] + du * (fx + 1) as f32,
                spot.uv[1] + dv * (fy + 1) as f32,
            ];
            if p.flip & 1 != 0 {
                uv.swap(0, 2);
            }
            if p.flip & 2 != 0 {
                uv.swap(1, 3);
            }
            let mut pos = p.pos;
            if def.camera_offset != 0.0 {
                pos = camera_offset(pos, eye, def.camera_offset);
            }
            let axis = match def.facing {
                Facing::Camera => [0.0; 4],
                Facing::Upright => [0.0, 1.0, 0.0, 1.0],
                Facing::Velocity => {
                    let v = p.vel.length();
                    if v > 1e-3 {
                        if def.stretch > 0.0 {
                            h *= 1.0 + v * def.stretch;
                        }
                        let d = p.vel / v;
                        [d.x, d.y, d.z, 1.0]
                    } else {
                        [0.0; 4]
                    }
                }
            };
            if w <= 0.0 || h <= 0.0 || opacity <= 0.0 {
                continue;
            }
            w = w.min(64.0);
            h = h.min(64.0);
            let (mode, erode) = match def.blend {
                Blend::Add => (1.0, 0.0),
                Blend::Erode => (0.0, 1.0),
                _ => (0.0, 0.0),
            };
            let to8 = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            self.order
                .push((pos.distance_squared(eye), self.scratch.len() as u32));
            self.scratch.push(Instance {
                pos_angle: [pos.x, pos.y, pos.z, angle],
                size_mode: [w, h, mode, erode],
                uv,
                color: [
                    to8(c[0] * e.tint[0]),
                    to8(c[1] * e.tint[1]),
                    to8(c[2] * e.tint[2]),
                    to8(opacity),
                ],
                axis,
            });
        }
        self.order
            .sort_unstable_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        self.instances.clear();
        for &(_, i) in &self.order {
            self.instances.push(self.scratch[i as usize]);
        }
        self.cost_us.1 = began.elapsed().as_micros() as u32;
    }
}

fn pick3(s: &[Span; 3], r: &mut Rng) -> Vec3 {
    let k = r.f();
    Vec3::new(s[0].at(k), s[1].at(k), s[2].at(k))
}

fn new_particle(e: &Emitter, emitter: u32, rng: &mut Rng) -> Particle {
    let def = &e.def;
    let group = &e.system.groups[e.group];
    let offset = match group.emit_offset.as_ref().or(def.emit_offset.as_ref()) {
        Some(spans) if def.cube => {
            let mut sign = || if rng.next() & 1 == 0 { -1.0 } else { 1.0 };
            let (a, b, c) = (sign(), sign(), sign());
            let v = Vec3::new(
                spans[0].at(rng.f()),
                spans[1].at(rng.f()),
                spans[2].at(rng.f()),
            );
            v * Vec3::new(a, b, c)
        }
        Some(spans) => {
            // A random direction, out to radii picked per axis.
            let z = rng.f() * 2.0 - 1.0;
            let a = rng.f() * std::f32::consts::TAU;
            let s = (1.0 - z * z).max(0.0).sqrt();
            let d = Vec3::new(s * a.cos(), z, s * a.sin());
            d * pick3(spans, rng)
        }
        None => Vec3::ZERO,
    };
    let mut dir = Vec3::ZERO;
    let mut speed = 0.0;
    if let Some(l) = def.launch {
        dir = direction(l.yaw.at(rng.f()), l.pitch.at(rng.f()));
        speed = l.speed.at(rng.f());
    }
    if def.emit_direction && offset.length_squared() > 1e-8 {
        dir = offset.normalize();
    }
    let pos = e.origin + e.rot * offset * e.scale;
    let mut vel = e.rot * dir * speed * e.scale;
    for a in def.attractors.iter().chain(group.attractors.iter()) {
        vel += Vec3::from(a.linear_kick);
        if a.radial_kick != 0.0 || a.tangent_kick != 0.0 {
            let centre = e.origin + e.rot * Vec3::from(a.pos) * e.scale;
            let out = (pos - centre).normalize_or_zero();
            vel += out * a.radial_kick;
            vel += Vec3::Y.cross(out).normalize_or_zero() * a.tangent_kick;
        }
    }
    let sx = def.start_scale[0].at(rng.f());
    let sy = def.start_scale[1].at(rng.f());
    let flip = (def.flips[2] as u8 | (def.flips[0] && rng.next() & 1 == 0) as u8)
        | ((def.flips[3] as u8 | (def.flips[1] && rng.next() & 1 == 0) as u8) << 1);
    Particle {
        pos,
        vel,
        age: 0.0,
        life: def.particle_life.at(rng.f()).max(0.05),
        seed: rng.next(),
        emitter,
        scale: [sx, sy],
        angle: def.start_angle.at(rng.f()),
        flip,
        stopped: false,
    }
}

/// The particle packets, decoded on the connection's thread.
pub enum Incoming {
    Systems(proto::UpdateParticleSystems),
    Spawners(proto::UpdateParticleSpawners),
    Sets(proto::UpdateBlockParticleSets),
    Spawn(proto::SpawnParticleSystem),
    SpawnBlock(proto::SpawnBlockParticleSystem),
    Cancel(proto::CancelParticleSystems),
}

impl Incoming {
    /// The packet ids this covers.
    pub const IDS: [u32; 6] = [44, 49, 50, 152, 153, 525];

    pub fn decode(id: u32, b: &[u8]) -> Option<Self> {
        use aerie_protocol::wire::Wire;
        let r = match id {
            44 => proto::UpdateBlockParticleSets::decode(b, 0).map(|m| Self::Sets(m.0)),
            49 => proto::UpdateParticleSystems::decode(b, 0).map(|m| Self::Systems(m.0)),
            50 => proto::UpdateParticleSpawners::decode(b, 0).map(|m| Self::Spawners(m.0)),
            152 => proto::SpawnParticleSystem::decode(b, 0).map(|m| Self::Spawn(m.0)),
            153 => proto::SpawnBlockParticleSystem::decode(b, 0).map(|m| Self::SpawnBlock(m.0)),
            525 => proto::CancelParticleSystems::decode(b, 0).map(|m| Self::Cancel(m.0)),
            _ => return None,
        };
        match r {
            Ok(m) => Some(m),
            Err(e) => {
                log::warn!("particle packet {id} not understood: {e}");
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn camera_offset_negative_comes_toward_the_camera_but_not_onto_it() {
        let eye = Vec3::ZERO;
        let p = Vec3::new(0.0, 0.0, -2.0);
        assert!((camera_offset(p, eye, -0.5).z + 1.5).abs() < 1e-5);
        assert!((camera_offset(p, eye, 0.5).z + 2.5).abs() < 1e-5);
        // A big pull stops short of the eye.
        assert!((camera_offset(p, eye, -10.0).z + OFFSET_NEAREST).abs() < 1e-5);
        // Already nearer: left where it is.
        let q = Vec3::new(0.0, 0.0, -0.2);
        assert!((camera_offset(q, eye, -1.0).z + 0.2).abs() < 1e-5);
    }
    use defs::{GroupDef, SetDef};

    fn spawner(burst: bool, total: Option<f32>, rate: f32) -> SpawnerDef {
        SpawnerDef {
            texture: None,
            frame: (0, 0),
            flips: [false; 4],
            square: true,
            keep_aspect: false,
            start_scale: [Span::one(0.5); 2],
            start_angle: Span::ZERO,
            start_opacity: 1.0,
            start_frame: None,
            start_color: None,
            scale: [vec![(0.0, Span::one(1.0)), (1.0, Span::one(0.0))], vec![]],
            angle: vec![],
            opacity: vec![(0.0, 1.0), (1.0, 0.0)],
            color: vec![],
            frames: vec![],
            cube: false,
            emit_offset: None,
            emit_direction: false,
            camera_offset: 0.0,
            life: 0.0,
            rate: Span::one(rate),
            burst,
            wave_delay: None,
            total: total.map(Span::one),
            max_live: 0,
            launch: Some(defs::Launch {
                yaw: Span::ZERO,
                pitch: Span::one(90.0),
                speed: Span::one(2.0),
            }),
            stretch: 0.0,
            facing: Facing::Camera,
            collide: None,
            blend: Blend::Alpha,
            particle_life: Span::one(1.0),
            attractors: vec![defs::Attractor {
                linear: [0.0, -9.0, 0.0],
                ..Default::default()
            }],
            trail: 0.0,
        }
    }

    fn with(name: &str, def: SpawnerDef) -> Particles {
        let mut p = Particles::new(None);
        p.lib.spawners.insert("s".into(), Arc::new(def));
        p.lib.systems.insert(
            name.into(),
            Arc::new(SystemDef {
                groups: vec![GroupDef {
                    spawner: "s".into(),
                    offset: [0.0; 3],
                    rotation: [0.0; 3],
                    fixed: false,
                    delay: 0.0,
                    rate: None,
                    wave_delay: None,
                    copies: 1,
                    max_live: 0,
                    launch: None,
                    emit_offset: None,
                    life: None,
                    attractors: vec![],
                }],
                life: 0.0,
                cull: 0.0,
                important: false,
            }),
        );
        p
    }

    #[test]
    fn particles_follow_a_moved_emitter_by_its_trail() {
        let mut def = spawner(true, Some(4.0), 0.0);
        def.trail = 0.25;
        let mut p = with("fx", def);
        assert!(p.spawn_attached("fx", Place::at(Vec3::ZERO), 9));
        p.update(1.0 / 60.0, Vec3::ZERO, &|_, _, _| false);
        let before: Vec<Vec3> = p.particles.iter().map(|q| q.pos).collect();
        assert_eq!(before.len(), 4);
        p.move_tag(9, Vec3::new(4.0, 0.0, 0.0));
        for (q, b) in p.particles.iter().zip(&before) {
            assert!((q.pos - *b - Vec3::new(3.0, 0.0, 0.0)).length() < 1e-5);
        }
    }

    #[test]
    fn a_burst_emits_its_total_at_once_and_they_fall_and_die() {
        let mut p = with("fx", spawner(true, Some(10.0), 0.0));
        assert!(p.spawn("fx", Place::at(Vec3::new(0.0, 10.0, 0.0))));
        p.update(1.0 / 60.0, Vec3::ZERO, &|_, _, _| false);
        assert_eq!(p.live(), 10);
        // Up first, then gravity wins.
        for _ in 0..30 {
            p.update(1.0 / 60.0, Vec3::ZERO, &|_, _, _| false);
        }
        assert!(p.particles.iter().all(|q| q.vel.y < 0.0));
        p.build(Vec3::ZERO);
        assert_eq!(p.instances.len(), 10);
        // Half way through life: half the size, half the opacity.
        let i = p.instances[0];
        assert!((i.size_mode[0] - 0.25).abs() < 0.03, "{:?}", i.size_mode);
        assert!((i.color[3] as i32 - 128).abs() < 10);
        for _ in 0..40 {
            p.update(1.0 / 60.0, Vec3::ZERO, &|_, _, _| false);
        }
        assert_eq!(p.live(), 0);
        // The emitter's slot comes back.
        p.update(1.0 / 60.0, Vec3::ZERO, &|_, _, _| false);
        assert_eq!(p.free.len(), EMITTERS);
    }

    #[test]
    fn a_steady_rate_and_the_cap() {
        let mut p = with("fx", spawner(false, None, 100.0));
        p.spawn("fx", Place::at(Vec3::ZERO));
        for _ in 0..30 {
            p.update(1.0 / 60.0, Vec3::ZERO, &|_, _, _| false);
        }
        // 100 a second for half a second (load slows it a little at most).
        assert!((45..=51).contains(&p.live()), "{}", p.live());
        p.set_quality(0.0);
        for _ in 0..600 {
            p.update(1.0 / 60.0, Vec3::ZERO, &|_, _, _| false);
        }
        assert!(p.live() <= p.cap);
        // Endless effects stop by themselves.
        for _ in 0..(ENDLESS as usize * 60) {
            p.update(1.0 / 60.0, Vec3::ZERO, &|_, _, _| false);
        }
        assert_eq!(p.live(), 0);
    }

    #[test]
    fn colliding_particles_expire_in_solid_blocks() {
        let mut d = spawner(true, Some(5.0), 0.0);
        d.collide = Some((true, OnHit::Expire));
        d.launch = None;
        let mut p = with("fx", d);
        p.spawn("fx", Place::at(Vec3::new(0.5, 1.2, 0.5)));
        for _ in 0..30 {
            p.update(1.0 / 60.0, Vec3::ZERO, &|_, y, _| y < 1);
        }
        assert_eq!(p.live(), 0);
    }

    #[test]
    fn far_effects_are_not_started_and_blocks_find_their_set() {
        let mut p = with("fx", spawner(true, Some(5.0), 0.0));
        assert!(!p.spawn("fx", Place::at(Vec3::new(500.0, 0.0, 0.0))));
        let mut set = SetDef {
            scale: 1.0,
            ..Default::default()
        };
        set.systems[event::BREAK] = Some("fx".into());
        p.lib.sets.insert("Stone".into(), set);
        p.lib
            .blocks
            .insert(7, (Some("Stone".into()), Some([0.5, 0.5, 0.5])));
        assert!(p.block_has(7, event::BREAK));
        assert!(!p.block_has(7, event::HIT));
        assert!(p.block_event(7, event::BREAK, Vec3::ZERO, None));
        p.update(0.01, Vec3::ZERO, &|_, _, _| false);
        p.build(Vec3::new(0.0, 0.0, 5.0));
        assert_eq!(p.instances[0].color[0], 128);
    }

    #[test]
    fn the_servers_effect_packet_starts_the_effect_where_it_says() {
        use aerie_protocol::wire::Wire;
        let mut p = with("fx", spawner(true, Some(4.0), 0.0));
        let m = proto::SpawnParticleSystem {
            particle_system_id: Some("fx".into()),
            position: Some(proto::Position {
                x: 3.0,
                y: 4.0,
                z: 5.0,
            }),
            rotation: None,
            scale: 2.0,
            color: Some(proto::Color {
                red: -1,
                green: 0,
                blue: 0,
            }),
            max_duration: 0.0,
        };
        let mut b = Vec::new();
        m.encode(&mut b).unwrap();
        p.packet(Incoming::decode(152, &b).unwrap());
        p.update(0.001, Vec3::ZERO, &|_, _, _| false);
        assert_eq!(p.live(), 4);
        assert!(p.particles[0].pos.distance(Vec3::new(3.0, 4.0, 5.0)) < 0.1);
        p.build(Vec3::ZERO);
        // Red, twice the size (0.5 at the start, scaled by 2).
        assert_eq!(&p.instances[0].color[..3], &[255, 0, 0]);
        assert!((p.instances[0].size_mode[0] - 1.0).abs() < 0.01);
    }

    #[test]
    fn tracks_interpolate_between_keyframes() {
        let t: Track = vec![(0.0, Span::one(1.0)), (0.5, Span { min: 2.0, max: 4.0 })];
        assert_eq!(eval(&t, 0.0, 0.0), Some(1.0));
        assert_eq!(eval(&t, 0.25, 1.0), Some(2.5));
        assert_eq!(eval(&t, 0.9, 0.5), Some(3.0));
        assert_eq!(eval(&Vec::new(), 0.5, 0.5), None);
    }
}

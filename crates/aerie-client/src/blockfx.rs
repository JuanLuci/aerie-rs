//! The particle effects placed blocks keep running (a torch's flame, a
//! campfire's smoke; spec client-03): started for the nearest such
//! blocks around the camera, stopped when they go out of reach, change or
//! go away.

use std::collections::HashMap;
use std::sync::Arc;

use glam::Vec3;

use crate::blocks::Blocks;
use crate::particles::{Particles, Place};
use crate::world::{SIZE, World};

/// Blocks farther than this from the camera run no effect.
const REACH: f32 = 28.0;
/// Blocks running effects at most (the nearest).
const MOST: usize = 32;
/// Seconds between looks at the blocks around.
const EVERY: f32 = 0.5;

#[derive(Default)]
pub struct BlockFxs {
    /// Per section: the blocks list it was read from (by address), and its
    /// cells whose block runs effects (cell index, block id).
    sections: HashMap<(i32, i32, i32), (usize, Vec<(u32, u16)>)>,
    /// Blocks running their effects: place, and block id and rotation.
    running: HashMap<[i32; 3], (u16, u16)>,
    wait: f32,
}

/// The tag of the effects hung on the block at `w` (never 0).
fn tag(w: [i32; 3]) -> u64 {
    let m = |v: i32| (v as u64) & 0x1f_ffff;
    1 << 63 | m(w[0]) << 42 | m(w[1]) << 21 | m(w[2])
}

impl BlockFxs {
    /// Looks at the blocks around `eye` every half second: starts the
    /// effects of the nearest ones that run some, stops the rest.
    pub fn update(
        &mut self,
        dt: f32,
        eye: Vec3,
        world: &mut World,
        blocks: &Blocks,
        fx: &mut Particles,
    ) {
        self.wait -= dt;
        if self.wait > 0.0 {
            return;
        }
        self.wait = EVERY;
        let mut table: Option<Vec<bool>> = None;
        for k in world.edited.drain() {
            self.sections.remove(&k);
        }
        let s = SIZE as f32;
        let lo = ((eye - Vec3::splat(REACH)) / s).floor().as_ivec3();
        let hi = ((eye + Vec3::splat(REACH)) / s).floor().as_ivec3();
        let mut near: Vec<(f32, [i32; 3], u16, u16)> = Vec::new();
        for sx in lo.x..=hi.x {
            for sy in lo.y..=hi.y {
                for sz in lo.z..=hi.z {
                    let key = (sx, sy, sz);
                    let Some(sec) = world.sections.get(&key) else {
                        continue;
                    };
                    let Some(ids) = &sec.blocks else {
                        continue;
                    };
                    let addr = Arc::as_ptr(ids) as usize;
                    let cells = match self.sections.get(&key) {
                        Some((a, c)) if *a == addr => c,
                        _ => {
                            let t = table.get_or_insert_with(|| fx_table(blocks));
                            let c = runs_fx(ids, sec.fillers.as_deref(), t);
                            &self
                                .sections
                                .entry(key)
                                .insert_entry((addr, c))
                                .into_mut()
                                .1
                        }
                    };
                    for &(i, id) in cells {
                        let i = i as i32;
                        let w = [
                            sx * SIZE + (i & 31),
                            sy * SIZE + (i >> 10),
                            sz * SIZE + (i >> 5 & 31),
                        ];
                        let d =
                            (Vec3::new(w[0] as f32, w[1] as f32, w[2] as f32) + 0.5).distance(eye);
                        if d < REACH {
                            let rot = sec.rotations.as_ref().map_or(0, |r| r[i as usize]);
                            near.push((d, w, id, rot));
                        }
                    }
                }
            }
        }
        // Sections out of reach are forgotten.
        self.sections.retain(|k, _| {
            (lo.x - 1..=hi.x + 1).contains(&k.0)
                && (lo.y - 1..=hi.y + 1).contains(&k.1)
                && (lo.z - 1..=hi.z + 1).contains(&k.2)
        });
        near.sort_by(|a, b| a.0.total_cmp(&b.0));
        near.truncate(MOST);
        log::trace!(
            "{} blocks with effects near, {} particles",
            near.len(),
            fx.live()
        );
        let want: HashMap<[i32; 3], (u16, u16)> =
            near.iter().map(|&(_, w, id, rot)| (w, (id, rot))).collect();
        self.running.retain(|w, now| {
            let keep = want.get(w) == Some(now);
            if !keep {
                fx.stop_tag(tag(*w));
            }
            keep
        });
        for (w, (id, rot)) in want {
            if self.running.contains_key(&w) || blocks.unread(id) {
                continue;
            }
            let Some(info) = blocks.info.get(&id) else {
                continue;
            };
            let mut started = false;
            for f in info.fx.iter() {
                let model = info.model.as_ref();
                let scale = model.map_or(1.0, |m| m.scale);
                let at = crate::mesh::model_point(model, rot, w, f.at + f.offset / scale);
                let place = Place {
                    scale: f.scale,
                    tint: f.tint,
                    ..Place::at(at)
                };
                started |= fx.spawn_attached(&f.system, place, tag(w));
                log::debug!("block {id} at {w:?}: {} at {at} -> {started}", f.system);
            }
            // An effect not known yet is tried again next time.
            if started {
                self.running.insert(w, (id, rot));
            }
        }
    }
}

/// The cells of a section whose block runs effects.
fn runs_fx(ids: &[u16], fillers: Option<&Vec<u16>>, table: &[bool]) -> Vec<(u32, u16)> {
    let mut out = Vec::new();
    for (i, &id) in ids.iter().enumerate() {
        if table[id as usize] && fillers.is_none_or(|f| f[i] == 0) {
            out.push((i as u32, id));
        }
    }
    out
}

/// Which block ids run effects, by id.
fn fx_table(blocks: &Blocks) -> Vec<bool> {
    let mut t = vec![false; 65536];
    for (id, b) in &blocks.info {
        t[*id as usize] = !b.fx.is_empty();
    }
    t
}

/// The particle effects of what is held (a torch's flame, a staff's
/// glow): started when it shows in a hand, carried with it every frame,
/// stopped when it is put away or another thing is held.
#[derive(Default)]
pub struct HeldFxs {
    /// Whose hand holds something running effects, and what.
    running: HashMap<u64, u64>,
}

/// The tag of effect `k` of what `who` holds (never 0, apart from the
/// blocks' tags).
fn held_tag(who: u64, k: usize) -> u64 {
    1 << 62 | who << 4 | k as u64 & 15
}

impl HeldFxs {
    /// `now`: what is held this frame with its effects' places.
    pub fn update(&mut self, now: Vec<crate::entities::HeldFx>, fx: &mut Particles) {
        let mut seen: HashMap<u64, u64> = HashMap::new();
        for h in now {
            if seen.contains_key(&h.who) {
                continue;
            }
            if self.running.get(&h.who).is_some_and(|w| *w != h.what) {
                stop(fx, h.who);
                self.running.remove(&h.who);
            }
            let on = self.running.contains_key(&h.who);
            let mut started = false;
            for (k, (system, at, scale, tint)) in h.fx.iter().enumerate() {
                if on {
                    fx.move_tag(held_tag(h.who, k), *at);
                } else {
                    let place = Place {
                        scale: *scale,
                        tint: *tint,
                        ..Place::at(*at)
                    };
                    started |= fx.spawn_attached(system, place, held_tag(h.who, k));
                    log::debug!(
                        "held {:x} {k}: {system} at {at} scale {scale} -> {started}",
                        h.who
                    );
                }
            }
            if started || on {
                self.running.insert(h.who, h.what);
                seen.insert(h.who, h.what);
            }
        }
        self.running.retain(|who, _| {
            let keep = seen.contains_key(who);
            if !keep {
                stop(fx, *who);
            }
            keep
        });
    }
}

fn stop(fx: &mut Particles, who: u64) {
    for k in 0..16 {
        fx.stop_tag(held_tag(who, k));
    }
}

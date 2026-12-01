//! Spawn markers in the world (spec 48): the markers the generated
//! prefabs left in the chunks near players, the creatures each keeps
//! out, and their state on disk. The assets and the search for a spot are
//! `crate::markers`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::Ordering;

use aerie_protocol::proto;
use rand::Rng;

use super::spawns::World;
use super::{FIRST_ITEM_ID, Ground, Hub, Inner};
use crate::markers as mk;
use crate::spawning::Body;
use crate::worldgen::prefabs::EntityKind;

/// A marker: where in the world, by the chunk it was generated in and its
/// place in that chunk's list.
pub(super) type Id = (i32, i32, u32);

/// Where a marker's check stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Check {
    /// Not checked since its chunk was last loaded.
    Pending,
    Passed,
}

/// One marker in the world.
pub(super) struct Marker {
    key: String,
    pos: [f64; 3],
    yaw: f32,
    /// Creatures it has out (or put away).
    count: i32,
    /// Real time markers: seconds left before it places again, counted
    /// while it has none out.
    respawn: f64,
    /// Game time markers: the wait the last choice asked for, and the game
    /// second after which it places again.
    game_respawn: Option<f64>,
    spawn_after: Option<f64>,
    /// Its creatures in the world (those frozen or unloaded with their
    /// section are counted but not listed).
    npcs: Vec<i32>,
    /// Its creatures put away while no player is near (they come back
    /// where it places).
    stored: Vec<crate::npc::Npc>,
    /// Where it last placed a creature.
    spawn_pos: [f64; 3],
    deactivate_in: f64,
    despawn_started: bool,
    /// Seconds before creatures it has not heard of count as lost.
    lost_in: f64,
    fails: u32,
    /// How far its position sits in the block below's top (raised by that
    /// much when searching).
    sunk: f64,
    check: Check,
    /// Taken out of the world (failed its check or its attempts).
    removed: bool,
    /// Its chunk is loaded.
    active: bool,
    /// Seconds its section keeps ticking since it was last hot (spec 47).
    warm: f32,
}

impl Marker {
    fn new(key: String, pos: [f64; 3], yaw: f32) -> Marker {
        Marker {
            key,
            pos,
            yaw,
            count: 0,
            respawn: 0.0,
            game_respawn: None,
            spawn_after: None,
            npcs: Vec::new(),
            stored: Vec::new(),
            spawn_pos: pos,
            deactivate_in: 0.0,
            despawn_started: false,
            lost_in: mk::LOST_TIMEOUT,
            fails: 0,
            sunk: 0.0,
            check: Check::Pending,
            removed: false,
            active: false,
            warm: 0.0,
        }
    }

    /// Its creatures are all gone: it waits for its next turn.
    fn emptied(&mut self, realtime: bool, now: f64) {
        self.count = 0;
        self.npcs.clear();
        self.stored.clear();
        if !realtime {
            match self.game_respawn.take() {
                Some(d) => self.spawn_after = Some(now + d),
                None if self.spawn_after.is_none() => self.spawn_after = Some(now),
                None => {}
            }
        }
    }

    /// The line it is saved as (`cx cz i key count respawn spawn_after
    /// game_respawn removed`, `-` for none).
    fn line(&self, id: Id) -> String {
        let opt = |v: Option<f64>| v.map_or("-".to_owned(), |v| format!("{v}"));
        format!(
            "{} {} {} {} {} {} {} {} {}",
            id.0,
            id.1,
            id.2,
            self.key,
            self.count,
            self.respawn,
            opt(self.spawn_after),
            opt(self.game_respawn),
            self.removed as u8
        )
    }

    fn apply(&mut self, s: &Saved) {
        self.count = s.count;
        self.respawn = s.respawn;
        self.spawn_after = s.spawn_after;
        self.game_respawn = s.game_respawn;
        self.removed = s.removed;
    }
}

/// A marker's state read from disk, waiting for its chunk.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Saved {
    key: String,
    count: i32,
    respawn: f64,
    spawn_after: Option<f64>,
    game_respawn: Option<f64>,
    removed: bool,
}

/// The markers of the world.
#[derive(Default)]
pub(super) struct Markers {
    by_id: BTreeMap<Id, Marker>,
    /// Chunks whose markers were read.
    read: HashSet<(i32, i32)>,
    /// Spawn suppressors (position, asset key), kept once read.
    suppressors: Vec<([f64; 3], String)>,
    /// States read from disk for chunks not read yet.
    saved: HashMap<Id, Saved>,
    /// Creatures that came back into the world for markers not read yet.
    pending: HashMap<Id, Vec<i32>>,
    /// The text last written.
    written: String,
    /// Ticks since the loaded chunks were last looked at.
    since_scan: u32,
}

/// Parses `spawn-markers.txt`.
pub(super) fn parse_saved(text: &str) -> HashMap<Id, Saved> {
    let mut out = HashMap::new();
    for line in text.lines() {
        let w: Vec<&str> = line.split_whitespace().collect();
        let [cx, cz, i, key, count, respawn, after, game, removed] = w[..] else {
            continue;
        };
        let opt = |s: &str| (s != "-").then(|| s.parse::<f64>().ok()).flatten();
        let (Ok(cx), Ok(cz), Ok(i), Ok(count), Ok(respawn)) = (
            cx.parse(),
            cz.parse(),
            i.parse(),
            count.parse(),
            respawn.parse(),
        ) else {
            continue;
        };
        out.insert(
            (cx, cz, i),
            Saved {
                key: key.to_owned(),
                count,
                respawn,
                spawn_after: opt(after),
                game_respawn: opt(game),
                removed: removed == "1",
            },
        );
    }
    out
}

/// A creature of a marker leaves the world with its section (spec 47):
/// the marker no longer lists it (it still counts it); the marker's id.
pub(super) fn unlink(g: &mut Inner, id: i32) -> Option<Id> {
    let ms = &mut g.spawn_markers;
    for (mid, m) in ms.by_id.iter_mut() {
        if let Some(i) = m.npcs.iter().position(|&n| n == id) {
            m.npcs.remove(i);
            return Some(*mid);
        }
    }
    for (mid, ids) in ms.pending.iter_mut() {
        if let Some(i) = ids.iter().position(|&n| n == id) {
            ids.remove(i);
            return Some(*mid);
        }
    }
    None
}

/// A creature of a marker came back into the world under a new id.
pub(super) fn link(g: &mut Inner, id: i32, marker: Id) {
    let ms = &mut g.spawn_markers;
    match ms.by_id.get_mut(&marker) {
        Some(m) => {
            if !m.npcs.contains(&id) {
                m.npcs.push(id);
            }
        }
        None => ms.pending.entry(marker).or_default().push(id),
    }
}

/// The marker a creature in the world belongs to.
pub(super) fn marker_of(g: &Inner, id: i32) -> Option<Id> {
    let ms = &g.spawn_markers;
    ms.by_id
        .iter()
        .find(|(_, m)| m.npcs.contains(&id))
        .map(|(k, _)| *k)
        .or_else(|| {
            ms.pending
                .iter()
                .find(|(_, ids)| ids.contains(&id))
                .map(|(k, _)| *k)
        })
}

/// Something a marker's turn asks for once the world is free.
enum Want {
    Nothing,
    Spawn,
    Store,
    Restore,
}

impl Hub {
    /// The spawn marker and suppression assets (from the world spawns
    /// table).
    pub fn with_markers(mut self, table: &str) -> Self {
        self.marker_book = mk::parse_book(table, &self.spawn_book.flocks);
        self
    }

    /// Reads `spawn-markers.txt` from the world folder.
    pub(super) fn load_markers(&self, g: &mut Inner, dir: &std::path::Path) {
        if let Ok(text) = std::fs::read_to_string(dir.join("spawn-markers.txt")) {
            g.spawn_markers.saved = parse_saved(&text);
            g.spawn_markers.written = text;
            tracing::info!("loaded {} spawn markers", g.spawn_markers.saved.len());
        }
    }

    /// Writes `spawn-markers.txt` next to `blocks.txt` when it changed:
    /// every marker read so far (and those read from disk whose chunk was
    /// not loaded since).
    pub(super) fn save_markers(&self, g: &mut Inner) {
        let Some(file) = &self.save else { return };
        let mut lines: BTreeMap<Id, String> = BTreeMap::new();
        for (id, s) in &g.spawn_markers.saved {
            let opt = |v: Option<f64>| v.map_or("-".to_owned(), |v| format!("{v}"));
            lines.insert(
                *id,
                format!(
                    "{} {} {} {} {} {} {} {} {}",
                    id.0,
                    id.1,
                    id.2,
                    s.key,
                    s.count,
                    s.respawn,
                    opt(s.spawn_after),
                    opt(s.game_respawn),
                    s.removed as u8
                ),
            );
        }
        for (id, m) in &g.spawn_markers.by_id {
            lines.insert(*id, m.line(*id));
        }
        let mut text = String::new();
        for l in lines.values() {
            text += l;
            text.push('\n');
        }
        if text == g.spawn_markers.written {
            return;
        }
        let path = file.with_file_name("spawn-markers.txt");
        let tmp = file.with_file_name("spawn-markers.txt.tmp");
        match std::fs::write(&tmp, &text).and_then(|_| std::fs::rename(&tmp, &path)) {
            Ok(()) => g.spawn_markers.written = text,
            Err(e) => tracing::warn!("saving to {} failed: {e}", path.display()),
        }
    }

    /// The game time in seconds.
    fn game_seconds(&self) -> f64 {
        let (s, n) = self.time.lock().unwrap().instant();
        s as f64 + n as f64 * 1e-9
    }

    /// One tick of the markers: the chunks near players read, markers whose
    /// chunk came or went, then each loaded marker's turn.
    pub(super) fn markers_step(&self, g: &mut Inner, ground: &Ground, dt: f32) {
        if self.marker_book.markers.is_empty() {
            return;
        }
        let Some((_, Some(gen_))) = ground else {
            return;
        };
        if crate::terrain::real().is_none() {
            return;
        }
        let seed = gen_.seed;
        let mut ms = std::mem::take(&mut g.spawn_markers);
        let players: Vec<([f64; 3], i32)> = g
            .players
            .values()
            .filter(|e| e.in_world)
            .filter_map(|e| {
                let p = e.position.as_ref()?;
                let view =
                    crate::visibility::effective_chunks(e.view_chunks, self.max_view_radius())
                        .max(2);
                Some(([p.x, p.y, p.z], view))
            })
            .collect();
        // A marker works while its section ticks (spec 47: while it is
        // hot, and for a while after) and its terrain is there.
        let viewers = self.viewers(g);
        let ticking = |m: &mut Marker| {
            let s = super::persist::section_of(m.pos);
            if super::persist::hot(&viewers, s) {
                m.warm = super::persist::TICKS_AFTER_HOT;
            } else {
                m.warm -= dt;
            }
            m.warm > 0.0 && crate::terrain::resident(seed, s.0, s.2)
        };
        // New chunks near players: their markers and suppressors.
        ms.since_scan += 1;
        if ms.since_scan >= 10 {
            ms.since_scan = 0;
            for &(p, r) in &players {
                let (px, pz) = ((p[0].floor() as i32) >> 5, (p[2].floor() as i32) >> 5);
                for dx in -r..=r {
                    for dz in -r..=r {
                        let c = (px + dx, pz + dz);
                        if dx * dx + dz * dz > r * r || ms.read.contains(&c) {
                            continue;
                        }
                        let Some(ex) = crate::terrain::extras(seed, c.0, c.1) else {
                            continue;
                        };
                        ms.read.insert(c);
                        let mut i = 0u32;
                        for e in &ex.entities {
                            match &e.kind {
                                EntityKind::Marker(k) => {
                                    let id = (c.0, c.1, i);
                                    i += 1;
                                    if self.marker_book.marker(k).is_none() {
                                        tracing::warn!(
                                            "spawn marker {k} at {:?}: no such marker",
                                            e.pos
                                        );
                                        continue;
                                    }
                                    let mut m = Marker::new(k.clone(), e.pos, e.yaw);
                                    if let Some(s) = ms.saved.remove(&id)
                                        && s.key == m.key
                                    {
                                        m.apply(&s);
                                    }
                                    m.npcs = ms.pending.remove(&id).unwrap_or_default();
                                    ms.by_id.insert(id, m);
                                }
                                EntityKind::Suppression(k) => {
                                    ms.suppressors.push((e.pos, k.clone()));
                                }
                            }
                        }
                    }
                }
            }
        }
        let now = self.game_seconds();
        let spawning = self.npc_spawning.load(Ordering::Relaxed);
        let mut rng = rand::thread_rng();
        let ids: Vec<Id> = ms.by_id.keys().copied().collect();
        for id in ids {
            let m = ms.by_id.get_mut(&id).unwrap();
            if m.removed {
                continue;
            }
            let Some(asset) = self.marker_book.marker(&m.key).cloned() else {
                continue;
            };
            if !ticking(m) {
                // Its section stopped: it is checked again when it starts
                // (its creatures go and come with their own sections).
                if m.active {
                    m.active = false;
                    m.check = Check::Pending;
                }
                continue;
            }
            m.active = true;
            // Its creatures that died or went.
            let gone: Vec<i32> = m
                .npcs
                .iter()
                .copied()
                .filter(|n| g.npcs.get(n).is_none_or(|c| c.corpse.is_some()))
                .collect();
            for n in gone {
                m.count -= 1;
                m.npcs.retain(|&x| x != n);
                if m.count <= 0 {
                    m.emptied(asset.realtime, now);
                }
            }
            // Its check, once per load.
            if m.check == Check::Pending {
                let w = World::new(g, gen_, &self.rules, seed);
                m.sunk = 0.0;
                let mut ok = true;
                if asset.validate_position {
                    let comp = asset.overlap_compensation;
                    let max = comp.ceil() as i32;
                    let d = mk::sunk(&w, m.pos, max).unwrap_or(max as f64 + 1.0);
                    if d > comp {
                        ok = false;
                    } else if d > 0.0 {
                        m.sunk = d;
                    }
                }
                if ok && asset.validate_below && !mk::ground_below(&w, m.pos) {
                    ok = false;
                }
                if !ok {
                    tracing::debug!("spawn marker {} at {:?} failed its check", m.key, m.pos);
                    m.removed = true;
                    continue;
                }
                m.check = Check::Passed;
            }
            let near = |r: f64| {
                players.iter().any(|(p, _)| {
                    let d = [p[0] - m.pos[0], p[1] - m.pos[1], p[2] - m.pos[2]];
                    d[0] * d[0] + d[1] * d[1] + d[2] * d[2] <= r * r
                })
            };
            let mut want = Want::Nothing;
            if m.count > 0 {
                if asset.deactivation_distance > 0.0 {
                    if !near(asset.deactivation_distance) {
                        if m.stored.is_empty() {
                            m.deactivate_in -= dt as f64;
                            if m.deactivate_in <= 0.0 {
                                if !m.despawn_started {
                                    m.despawn_started = true;
                                } else {
                                    want = Want::Store;
                                }
                            }
                        }
                        if !matches!(want, Want::Store) {
                            continue;
                        }
                    } else if !m.stored.is_empty() {
                        want = Want::Restore;
                    }
                }
                if matches!(want, Want::Nothing) {
                    if !m.npcs.is_empty() || !m.stored.is_empty() {
                        m.lost_in = mk::LOST_TIMEOUT;
                    } else {
                        m.lost_in -= dt as f64;
                        if m.lost_in <= 0.0 && spawning {
                            want = Want::Spawn;
                        }
                    }
                }
            } else if spawning
                && !asset.manual
                && !self.marker_suppressed(&ms.suppressors, m, &asset)
            {
                if asset.realtime {
                    m.respawn -= dt as f64;
                    if m.respawn <= 0.0 {
                        want = Want::Spawn;
                    }
                } else if m.spawn_after.is_none_or(|t| now > t) {
                    want = Want::Spawn;
                }
            }
            let m = ms.by_id.get_mut(&id).unwrap();
            match want {
                Want::Nothing => {}
                Want::Store => {
                    for nid in std::mem::take(&mut m.npcs) {
                        if let Some(c) = take_npc(g, nid) {
                            m.stored.push(c);
                        }
                    }
                    tracing::debug!(
                        "spawn marker {}: {} creatures put away",
                        m.key,
                        m.stored.len()
                    );
                }
                Want::Restore => {
                    let stored = std::mem::take(&mut m.stored);
                    for c in stored {
                        let nid = put_npc(g, c, m.spawn_pos, m.yaw);
                        m.npcs.push(nid);
                    }
                    m.count = m.npcs.len() as i32;
                    m.despawn_started = false;
                    m.deactivate_in = asset.deactivation_time;
                    tracing::debug!("spawn marker {}: {} creatures back", m.key, m.count);
                }
                Want::Spawn => {
                    let m = ms.by_id.get_mut(&id).unwrap();
                    self.marker_spawn(g, gen_, seed, m, &asset, &players, now, &mut rng);
                }
            }
        }
        g.spawn_markers = ms;
    }

    /// Whether a suppressor near the marker keeps its creatures away.
    fn marker_suppressed(
        &self,
        sup: &[([f64; 3], String)],
        m: &Marker,
        asset: &mk::Marker,
    ) -> bool {
        sup.iter().any(|(p, key)| {
            let Some(s) = self.marker_book.suppression(key) else {
                return false;
            };
            if !s.markers {
                return false;
            }
            let d = [p[0] - m.pos[0], p[1] - m.pos[1], p[2] - m.pos[2]];
            if d[0] * d[0] + d[1] * d[1] + d[2] * d[2] > s.radius * s.radius {
                return false;
            }
            s.groups.is_empty()
                || asset
                    .choices
                    .iter()
                    .filter_map(|c| c.role.as_deref())
                    .any(|r| {
                        s.groups
                            .iter()
                            .any(|gr| self.npc_book.in_group(gr, Some(r), ""))
                    })
        })
    }

    /// A marker places its creature (and flock), when it can.
    #[allow(clippy::too_many_arguments)]
    fn marker_spawn(
        &self,
        g: &mut Inner,
        gen_: &crate::terrain::Generator,
        seed: u64,
        m: &mut Marker,
        asset: &mk::Marker,
        players: &[([f64; 3], i32)],
        now: f64,
        rng: &mut impl Rng,
    ) {
        let _ = now;
        let Some(choice) = asset.pick(rng).cloned() else {
            m.lost_in = mk::LOST_TIMEOUT;
            return;
        };
        if asset.realtime {
            m.respawn = choice.realtime;
        } else {
            m.spawn_after = None;
            m.game_respawn = choice.game_time;
        }
        let Some(role_key) = choice.role.clone() else {
            // A weighted pause: nothing this time.
            m.lost_in = mk::LOST_TIMEOUT;
            return;
        };
        let Some(role) = self.npc_book.role(&role_key).cloned() else {
            tracing::warn!("spawn marker {}: no role {role_key}", m.key);
            marker_fail(m);
            return;
        };
        let facts = self
            .npc_book
            .scale_range(&role)
            .and_then(|_| self.npc_book.brain_facts(&role_key))
            .filter(|f| !f.controllers.is_empty());
        let Some(facts) = facts else {
            marker_fail(m);
            return;
        };
        let r2 = asset.exclusion * asset.exclusion;
        if players.iter().any(|(p, _)| {
            let d = [p[0] - m.pos[0], p[1] - m.pos[1], p[2] - m.pos[2]];
            d[0] * d[0] + d[1] * d[1] + d[2] * d[2] <= r2
        }) {
            m.lost_in = mk::LOST_TIMEOUT;
            return;
        }
        let Some((lo, hi)) = self.npc_book.scale_range(&role) else {
            marker_fail(m);
            return;
        };
        let Some(model) = self.npc_model(&role, lo + (hi - lo) * rng.r#gen::<f32>()) else {
            marker_fail(m);
            return;
        };
        let Some(hb) = model.hitbox.as_ref() else {
            marker_fail(m);
            return;
        };
        let body = Body {
            hitbox: [
                hb.min_x as f64,
                hb.min_y as f64,
                hb.min_z as f64,
                hb.max_x as f64,
                hb.max_y as f64,
                hb.max_z as f64,
            ],
            eye: model.eye_height as f64,
        };
        let at = [m.pos[0], m.pos[1] + m.sunk, m.pos[2]];
        let spot = {
            let w = World::new(g, gen_, &self.rules, seed);
            mk::find_spot(&w, asset, at, &body, &facts, rng)
        };
        let spot = match spot {
            Ok(s) => s,
            Err(e) => {
                tracing::debug!(
                    "spawn marker {} at {:?}: {role_key} not placed ({e:?})",
                    m.key,
                    m.pos
                );
                marker_fail(m);
                return;
            }
        };
        let dir = proto::Direction {
            yaw: m.yaw,
            pitch: 0.0,
            roll: 0.0,
        };
        let min_y = model.hitbox.as_ref().map_or(0.0, |h| h.min_y) as f64;
        let first = self.make_npc(g, role, model, spot, dir.clone(), dir, false);
        let size = choice.flock.as_ref().map_or(1, |f| f.pick(rng));
        let members = self.flock_around(g, &facts, &role_key, first, spot, m.yaw, min_y, size);
        tracing::debug!(
            "spawn marker {} at {:?} placed {} {role_key} at {spot:?}",
            m.key,
            m.pos,
            members.len()
        );
        m.count = members.len() as i32;
        m.npcs = members;
        m.stored.clear();
        m.despawn_started = false;
        m.spawn_pos = spot;
        m.lost_in = mk::LOST_TIMEOUT;
    }
}

/// A failed attempt: after `MAX_FAILS` in a row the marker is taken out.
fn marker_fail(m: &mut Marker) {
    m.fails += 1;
    if m.fails >= mk::MAX_FAILS {
        tracing::debug!(
            "spawn marker {} at {:?} removed after {} failed attempts",
            m.key,
            m.pos,
            m.fails
        );
        m.fails = 0;
        m.removed = true;
    } else {
        m.lost_in = mk::LOST_TIMEOUT;
    }
}

/// Takes a creature out of the world, keeping it.
fn take_npc(g: &mut Inner, id: i32) -> Option<crate::npc::Npc> {
    let mut c = g.npcs.remove(&id)?;
    if let Some(ai) = c.ai.as_mut() {
        super::npcs::leave_flock(g, id, ai);
    }
    Some(c)
}

/// Puts a creature put away back (under a new id) at the given place,
/// turned the marker's way.
fn put_npc(g: &mut Inner, mut c: crate::npc::Npc, at: [f64; 3], yaw: f32) -> i32 {
    c.position = at;
    c.body.yaw = yaw;
    c.look.yaw = yaw;
    g.next_item = g.next_item.max(FIRST_ITEM_ID) + 1;
    let nid = g.next_item;
    g.npcs.insert(nid, c);
    nid
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_lines_read_back() {
        let mut m = Marker::new("Goblin_Miner".into(), [1.5, 60.0, -3.5], 0.5);
        m.count = 2;
        m.spawn_after = Some(1234.5);
        let line = m.line((3, -4, 1));
        let back = parse_saved(&line);
        let s = &back[&(3, -4, 1)];
        assert_eq!(s.key, "Goblin_Miner");
        assert_eq!(
            (s.count, s.spawn_after, s.game_respawn, s.removed),
            (2, Some(1234.5), None, false)
        );
    }

    #[test]
    fn game_time_wait_starts_when_emptied() {
        let mut m = Marker::new("M".into(), [0.0; 3], 0.0);
        m.count = 1;
        m.game_respawn = Some(86400.0);
        m.emptied(false, 100.0);
        assert_eq!(m.spawn_after, Some(86500.0));
        assert_eq!(m.game_respawn, None);
        // Emptied again without a new choice: as soon as possible stays.
        m.emptied(false, 200.0);
        assert_eq!(m.spawn_after, Some(86500.0));
    }
}

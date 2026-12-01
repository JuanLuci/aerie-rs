//! Creatures kept with their chunk (spec 47). A creature in a section no
//! player has hot for a while leaves the world and is kept aside, whole
//! ("frozen"); it comes back, under a new network id, when the section is
//! hot again. A column nobody has in view for a while is unloaded: its
//! creatures and its world-spawning counts are written as text and kept in
//! `creatures.txt` next to `blocks.txt`, read back when a player comes near
//! again (or after a restart).

use std::collections::{BTreeMap, HashMap, HashSet};

use aerie_protocol::proto;

use super::spawns::Tracked;
use super::{Ground, Hub, Inner};
use crate::effects::Saved as SavedEffect;
use crate::npc::Npc;

/// How often sections and columns are looked at, in seconds.
const POLL: f32 = 0.5;
/// Looks before a section that is not hot freezes, and before a column
/// nobody has in view is unloaded (7.5 seconds).
const POLLS: u8 = 15;
/// Seconds a section keeps ticking after it stopped being hot.
pub(super) const TICKS_AFTER_HOT: f32 = POLL * POLLS as f32;
/// Sections within this distance of a player (and in its view) are hot.
const HOT: i32 = 8;
/// A player keeps at least the columns this close loaded.
const MIN_LOADED: i32 = 2;

pub(super) type Section = (i32, i32, i32);
type Column = (i32, i32);

/// The flock a creature belonged to when it left the world: the flock's
/// lasting key, whether it led it, and what the flock allows.
#[derive(Clone, Debug, PartialEq)]
struct FlockRef {
    key: u64,
    leader: bool,
    max: usize,
    allowed: Vec<String>,
}

/// A creature as the save keeps it.
#[derive(Clone, Debug, Default, PartialEq)]
struct Saved {
    role: String,
    at: [f64; 3],
    /// Body and head: yaw, pitch, roll.
    body: [f32; 3],
    look: [f32; 3],
    scale: f32,
    /// The entry of each random attachment set (`npc::Book::picks`).
    picks: Vec<usize>,
    /// Stats whose value is not a new creature's.
    stats: Vec<(String, f32)>,
    /// Armor by slot, right hand, left hand.
    hold: (Vec<String>, String, String),
    effects: Vec<SavedEffect>,
    /// Where it is leashed to, and the rotation kept with it.
    leash: Option<([f64; 3], f32, f32)>,
    /// Made with `--frozen`.
    frozen: bool,
    /// The world spawning that placed it: environment, rule and role.
    spawn: Option<(String, String, String)>,
    flock: Option<FlockRef>,
    /// The spawn marker that placed it (spec 48).
    marker: Option<super::markers::Id>,
}

fn floats<const N: usize, T: std::str::FromStr + Copy + Default>(w: &[&str]) -> Option<[T; N]> {
    if w.len() != N {
        return None;
    }
    let mut o = [T::default(); N];
    for (i, x) in w.iter().enumerate() {
        o[i] = x.parse().ok()?;
    }
    Some(o)
}

fn list(v: &[String]) -> String {
    if v.is_empty() {
        "-".into()
    } else {
        v.iter()
            .map(|s| if s.is_empty() { "." } else { s.as_str() })
            .collect::<Vec<_>>()
            .join(",")
    }
}

fn unlist(w: &str) -> Vec<String> {
    if w == "-" {
        return Vec::new();
    }
    w.split(',')
        .map(|s| {
            if s == "." {
                String::new()
            } else {
                s.to_owned()
            }
        })
        .collect()
}

/// A coordinate or count as the save writes it: to a hundred-thousandth,
/// without trailing zeros (the file stays small).
fn short(v: f64) -> String {
    let s = format!("{v:.5}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.into() }
}

/// What a creature wears when its armor slots are all empty.
fn no_armor() -> Vec<String> {
    vec![String::new(); 4]
}

impl Saved {
    /// One creature: an `npc` line, then a line per thing it has (what
    /// a new creature would have anyway is left out).
    fn text(&self, t: &mut String) {
        use std::fmt::Write;
        let [x, y, z] = self.at.map(short);
        let _ = writeln!(t, "npc {} {x} {y} {z}", self.role);
        let ([a, b, c], [d, e, f]) = (self.body, self.look);
        if self.body == self.look {
            let _ = writeln!(t, "turn {a} {b} {c}");
        } else {
            let _ = writeln!(t, "turn {a} {b} {c} {d} {e} {f}");
        }
        let picks: Vec<String> = self.picks.iter().map(|p| p.to_string()).collect();
        let _ = writeln!(t, "model {} {}", self.scale, list(&picks));
        if !self.stats.is_empty() {
            let s: Vec<String> = self.stats.iter().map(|(k, v)| format!("{k}={v}")).collect();
            let _ = writeln!(t, "stats {}", s.join(" "));
        }
        let (armor, right, left) = &self.hold;
        if *armor != no_armor() || right != "Empty" || left != "Empty" {
            let armor = if *armor == no_armor() {
                "-".into()
            } else {
                list(armor)
            };
            let _ = writeln!(t, "hold {right} {left} {armor}");
        }
        for e in &self.effects {
            let _ = writeln!(t, "effect {}", crate::playerdata::effect_text(e));
        }
        if let Some((at, pitch, yaw)) = self.leash {
            let [x, y, z] = at.map(short);
            let _ = writeln!(t, "leash {x} {y} {z} {pitch} {yaw}");
        }
        if self.frozen {
            t.push_str("frozen\n");
        }
        if let Some((env, rule, role)) = &self.spawn {
            let _ = writeln!(t, "spawn {env} {rule} {role}");
        }
        if let Some((cx, cz, i)) = self.marker {
            let _ = writeln!(t, "marker {cx} {cz} {i}");
        }
        if let Some(f) = &self.flock {
            let max = if f.max == usize::MAX {
                "-".to_owned()
            } else {
                f.max.to_string()
            };
            let _ = writeln!(
                t,
                "flock {:x} {} {max} {}",
                f.key,
                f.leader as u8,
                list(&f.allowed)
            );
        }
    }

    /// Reads one line into the creature being read (`npc` starts one).
    fn line(all: &mut Vec<Saved>, w: &[&str]) {
        if let ["npc", role, rest @ ..] = w {
            if let Some(at) = floats::<3, f64>(rest) {
                all.push(Saved {
                    role: (*role).to_owned(),
                    at,
                    scale: 1.0,
                    hold: (no_armor(), "Empty".into(), "Empty".into()),
                    ..Default::default()
                });
            }
            return;
        }
        let Some(s) = all.last_mut() else { return };
        match w {
            ["turn", rest @ ..] => {
                if let Some(v) = floats::<6, f32>(rest) {
                    s.body = [v[0], v[1], v[2]];
                    s.look = [v[3], v[4], v[5]];
                } else if let Some(v) = floats::<3, f32>(rest) {
                    (s.body, s.look) = (v, v);
                }
            }
            ["model", scale, picks] => {
                s.scale = scale.parse().unwrap_or(1.0);
                s.picks = unlist(picks)
                    .iter()
                    .filter_map(|p| p.parse().ok())
                    .collect();
            }
            ["stats", rest @ ..] => {
                s.stats = rest
                    .iter()
                    .filter_map(|kv| {
                        let (k, v) = kv.split_once('=')?;
                        Some((k.to_owned(), v.parse().ok()?))
                    })
                    .collect();
            }
            ["hold", right, left, armor] => {
                let armor = if *armor == "-" {
                    no_armor()
                } else {
                    unlist(armor)
                };
                s.hold = (armor, (*right).to_owned(), (*left).to_owned());
            }
            ["effect", rest @ ..] => s.effects.extend(crate::playerdata::parse_effect(rest)),
            ["leash", rest @ ..] => {
                if let Some(v) = floats::<5, f64>(rest) {
                    s.leash = Some(([v[0], v[1], v[2]], v[3] as f32, v[4] as f32));
                }
            }
            ["frozen"] => s.frozen = true,
            ["marker", cx, cz, i] => {
                if let (Ok(cx), Ok(cz), Ok(i)) = (cx.parse(), cz.parse(), i.parse()) {
                    s.marker = Some((cx, cz, i));
                }
            }
            ["spawn", env, rule, role] => {
                s.spawn = Some(((*env).to_owned(), (*rule).to_owned(), (*role).to_owned()));
            }
            ["flock", key, leader, max, allowed] => {
                if let Ok(key) = u64::from_str_radix(key, 16) {
                    s.flock = Some(FlockRef {
                        key,
                        leader: *leader == "1",
                        max: max.parse().unwrap_or(usize::MAX),
                        allowed: unlist(allowed),
                    });
                }
            }
            _ => {}
        }
    }
}

/// What a column's text holds: its counts by environment key, and its
/// creatures.
fn parse_column(text: &str) -> (Vec<(String, f64)>, Vec<Saved>) {
    let mut counts = Vec::new();
    let mut all = Vec::new();
    for l in text.lines() {
        let w: Vec<&str> = l.split_whitespace().collect();
        match w[..] {
            ["count", env, n] => {
                if let Ok(n) = n.parse() {
                    counts.push((env.to_owned(), n));
                }
            }
            _ => Saved::line(&mut all, &w),
        }
    }
    (counts, all)
}

/// A creature out of the world: kept whole while its column is loaded, or
/// as read from the save.
enum Body {
    Live(Box<Npc>),
    Saved(Box<Saved>),
}

struct Frozen {
    body: Body,
    spawn: Option<Tracked>,
    flock: Option<FlockRef>,
    marker: Option<super::markers::Id>,
}

/// The creatures out of the world and the columns' saved text (in the
/// world's lock).
#[derive(Default)]
pub(super) struct Kept {
    /// Creatures frozen with their section.
    frozen: HashMap<Section, Vec<Frozen>>,
    /// Looks left before a section with creatures that is not hot freezes.
    active: HashMap<Section, u8>,
    /// Looks left before a column nobody has in view is unloaded.
    keep_alive: HashMap<Column, u8>,
    /// Each column's text as last saved (`creatures.txt`); a loaded column
    /// keeps the text it was loaded from until it is saved again.
    stored: BTreeMap<Column, String>,
    /// Columns whose saved text was read back.
    loaded: HashSet<Column>,
    /// Lasting keys of flocks (live flock id ↔ key).
    flock_keys: HashMap<u32, u64>,
    flock_ids: HashMap<u64, u32>,
    poll: f32,
    /// The file is behind `stored`.
    dirty: bool,
}

impl Kept {
    /// Reads `creatures.txt`: `@ cx cz` starts a column.
    pub(super) fn load(&mut self, text: &str) {
        let mut at: Option<Column> = None;
        for l in text.lines() {
            let w: Vec<&str> = l.split_whitespace().collect();
            if let ["@", x, z] = w[..] {
                at = match (x.parse(), z.parse()) {
                    (Ok(x), Ok(z)) => Some((x, z)),
                    _ => None,
                };
                continue;
            }
            if let Some(c) = at {
                let e = self.stored.entry(c).or_default();
                e.push_str(l);
                e.push('\n');
            }
        }
    }

    fn file_text(stored: &BTreeMap<Column, String>) -> String {
        let mut t = String::new();
        for ((x, z), body) in stored {
            t.push_str(&format!("@ {x} {z}\n"));
            t.push_str(body);
        }
        t
    }

    /// How many creatures and columns the save holds, for the log.
    pub(super) fn counts(&self) -> (usize, usize) {
        let n = self
            .stored
            .values()
            .map(|t| t.lines().filter(|l| l.starts_with("npc ")).count())
            .sum();
        (n, self.stored.len())
    }
}

pub(super) fn section_of(p: [f64; 3]) -> Section {
    (
        (p[0].floor() as i32) >> 5,
        (p[1].floor() as i32) >> 5,
        (p[2].floor() as i32) >> 5,
    )
}

/// Each player in the world: the section it stands in and its view radius
/// in sections.
pub(super) type Viewers = Vec<(Section, i32)>;

/// A section is hot for a player when it is in its view and within `HOT`
/// sections of it (all three directions).
pub(super) fn hot(players: &Viewers, s: Section) -> bool {
    players.iter().any(|&(p, r)| {
        let d = (s.0 - p.0, s.1 - p.1, s.2 - p.2);
        let d2 = d.0 * d.0 + d.1 * d.1 + d.2 * d.2;
        d2 <= r * r && d2 <= HOT * HOT
    })
}

/// A column some player has in view (at least `MIN_LOADED` around it).
fn seen(players: &Viewers, c: Column) -> bool {
    players.iter().any(|&(p, r)| {
        let r = r.max(MIN_LOADED);
        let d = (c.0 - p.0, c.1 - p.2);
        d.0 * d.0 + d.1 * d.1 <= r * r
    })
}

impl Hub {
    pub(super) fn viewers(&self, g: &Inner) -> Viewers {
        g.players
            .values()
            .filter(|e| e.in_world)
            .filter_map(|e| {
                let p = e.position.as_ref()?;
                Some((
                    section_of([p.x, p.y, p.z]),
                    crate::visibility::effective_chunks(e.view_chunks, self.max_view_radius()),
                ))
            })
            .collect()
    }

    /// One tick of keeping creatures: columns near players are read back,
    /// frozen creatures of hot sections come back; twice a second,
    /// creatures of sections that stayed cold freeze and columns nobody
    /// stayed near are unloaded.
    pub(super) fn persist_step(&self, g: &mut Inner, ground: &Ground, dt: f32) {
        let players = self.viewers(g);
        let seed = match ground {
            Some((_, Some(gen_))) => Some(gen_.seed),
            _ => None,
        };
        // Columns that may hold hot sections are read back.
        if !g.kept.stored.is_empty() {
            let mut want = Vec::new();
            for &(p, r) in &players {
                let r = r.min(HOT);
                for dx in -r..=r {
                    for dz in -r..=r {
                        let c = (p.0 + dx, p.2 + dz);
                        if dx * dx + dz * dz <= r * r
                            && !g.kept.loaded.contains(&c)
                            && g.kept.stored.contains_key(&c)
                        {
                            want.push(c);
                        }
                    }
                }
            }
            for c in want {
                self.load_column(g, c);
            }
        }
        // Frozen creatures whose section is hot again, once their terrain
        // is there.
        let back: Vec<Section> = g
            .kept
            .frozen
            .keys()
            .copied()
            .filter(|&s| {
                hot(&players, s) && seed.is_none_or(|seed| crate::terrain::resident(seed, s.0, s.2))
            })
            .collect();
        for s in back {
            for f in g.kept.frozen.remove(&s).unwrap_or_default() {
                self.thaw(g, f);
            }
        }
        g.kept.poll -= dt;
        if g.kept.poll > 0.0 {
            return;
        }
        g.kept.poll += POLL;
        // Sections with creatures that stayed cold freeze.
        let mut live: HashMap<Section, Vec<i32>> = HashMap::new();
        for (id, c) in &g.npcs {
            if c.corpse.is_none() {
                live.entry(section_of(c.position)).or_default().push(*id);
            }
        }
        g.kept.active.retain(|s, _| live.contains_key(s));
        for (s, ids) in live {
            if hot(&players, s) {
                g.kept.active.remove(&s);
                continue;
            }
            let t = g.kept.active.entry(s).or_insert(POLLS);
            *t = t.saturating_sub(1);
            if *t == 0 {
                g.kept.active.remove(&s);
                for id in ids {
                    self.freeze(g, id);
                }
            }
        }
        // Columns nobody stayed near are unloaded.
        let mut columns: HashSet<Column> = g.kept.loaded.iter().copied().collect();
        columns.extend(g.kept.frozen.keys().map(|s| (s.0, s.2)));
        columns.extend(Self::spawn_count_chunks(g));
        columns.extend(g.npcs.values().map(|c| {
            let s = section_of(c.position);
            (s.0, s.2)
        }));
        g.kept.keep_alive.retain(|c, _| columns.contains(c));
        for c in columns {
            if seen(&players, c) {
                g.kept.keep_alive.remove(&c);
                continue;
            }
            let t = g.kept.keep_alive.entry(c).or_insert(POLLS);
            *t = t.saturating_sub(1);
            if *t == 0 {
                g.kept.keep_alive.remove(&c);
                self.unload_column(g, c);
            }
        }
        // Keys of flocks that are gone.
        let Kept {
            flock_keys,
            flock_ids,
            ..
        } = &mut g.kept;
        flock_keys.retain(|id, _| g.npc_flocks.contains_key(id));
        flock_ids.retain(|_, id| flock_keys.contains_key(id));
    }

    /// A creature leaves the world with its section, kept whole.
    fn freeze(&self, g: &mut Inner, id: i32) {
        let Some(mut c) = g.npcs.remove(&id) else {
            return;
        };
        let spawn = self.spawn_unload(g, id);
        let flock = c.ai.as_mut().and_then(|ai| Self::flock_unload(g, id, ai));
        let marker = super::markers::unlink(g, id);
        tracing::debug!("{} frozen with its section", c.role.key);
        g.kept
            .frozen
            .entry(section_of(c.position))
            .or_default()
            .push(Frozen {
                body: Body::Live(Box::new(c)),
                spawn,
                flock,
                marker,
            });
    }

    /// A frozen creature comes back into the world under a new network id.
    fn thaw(&self, g: &mut Inner, f: Frozen) {
        let id = match f.body {
            Body::Live(c) => {
                g.next_item = g.next_item.max(super::FIRST_ITEM_ID) + 1;
                let id = g.next_item;
                g.npcs.insert(id, *c);
                id
            }
            Body::Saved(s) => match self.restore(g, &s) {
                Some(id) => id,
                None => return,
            },
        };
        if let Some(r) = f.flock {
            Self::flock_load(g, id, r);
        }
        if let Some(t) = f.spawn {
            self.spawn_load(g, id, t);
        }
        if let Some(m) = f.marker {
            super::markers::link(g, id, m);
        }
    }

    /// Takes a creature out of its flock as it leaves the world: the flock
    /// keeps going without it (another member leads for now) and is
    /// forgotten when no member is left in the world.
    fn flock_unload(g: &mut Inner, id: i32, ai: &mut crate::npc_ai::Ai) -> Option<FlockRef> {
        let fid = ai.flock.take()?;
        let key = Self::flock_key(g, fid);
        let f = g.npc_flocks.get_mut(&fid)?;
        let leader = f.leader == Some(id);
        f.members.retain(|&m| m != id);
        if leader {
            f.leader = f.members.first().copied();
        }
        let r = FlockRef {
            key,
            leader,
            max: f.max,
            allowed: f.allowed.clone(),
        };
        if f.members.is_empty() {
            g.npc_flocks.remove(&fid);
        }
        Some(r)
    }

    fn flock_key(g: &mut Inner, fid: u32) -> u64 {
        if let Some(k) = g.kept.flock_keys.get(&fid) {
            return *k;
        }
        let k = rand::random::<u64>();
        g.kept.flock_keys.insert(fid, k);
        g.kept.flock_ids.insert(k, fid);
        k
    }

    /// A creature back in the world joins its flock again (made anew when
    /// none of its members is in the world); one that led it leads it.
    fn flock_load(g: &mut Inner, id: i32, r: FlockRef) {
        let fid = match g.kept.flock_ids.get(&r.key) {
            Some(f) if g.npc_flocks.contains_key(f) => *f,
            _ => {
                g.next_flock += 1;
                let f = g.next_flock;
                g.npc_flocks.insert(
                    f,
                    crate::npc_ai::Flock {
                        members: Vec::new(),
                        leader: None,
                        allowed: r.allowed.clone(),
                        max: r.max,
                    },
                );
                g.kept.flock_keys.insert(f, r.key);
                g.kept.flock_ids.insert(r.key, f);
                f
            }
        };
        let Some(f) = g.npc_flocks.get_mut(&fid) else {
            return;
        };
        if !f.members.contains(&id) {
            f.members.push(id);
        }
        if r.leader || f.leader.is_none() {
            f.leader = Some(id);
        }
        if let Some(ai) = g.npcs.get_mut(&id).and_then(|c| c.ai.as_mut()) {
            ai.flock = Some(fid);
        }
    }

    /// What the save keeps of a creature.
    fn saved(
        &self,
        g: &mut Inner,
        c: &Npc,
        id: Option<i32>,
        spawn: Option<&Tracked>,
        flock: Option<FlockRef>,
        marker: Option<super::markers::Id>,
    ) -> Saved {
        let base = self.npc_stats(&c.role);
        let types = &self.stat_types;
        let stats = (0..types.types.len())
            .filter_map(|i| {
                let v = c.stats.get(i)?;
                (base.get(i) != Some(v)).then(|| (types.types[i].key.clone(), v))
            })
            .collect();
        let flock = flock.or_else(|| {
            let ai = c.ai.as_ref()?;
            let fid = ai.flock?;
            let key = Self::flock_key(g, fid);
            let f = g.npc_flocks.get(&fid)?;
            Some(FlockRef {
                key,
                leader: id.is_some() && f.leader == id,
                max: f.max,
                allowed: f.allowed.clone(),
            })
        });
        let d = |d: &proto::Direction| [d.yaw, d.pitch, d.roll];
        Saved {
            role: c.role.key.clone(),
            at: c.position,
            body: d(&c.body),
            look: d(&c.look),
            scale: c.model.scale,
            picks: self.npc_book.picks(&c.role, &c.model),
            stats,
            hold: c.equipment.clone(),
            effects: c.effects.saved(&self.effects),
            leash: c
                .ai
                .as_ref()
                .map(|ai| (ai.leash, ai.leash_rotation.0, ai.leash_rotation.1)),
            frozen: c.frozen,
            spawn: spawn.and_then(|t| {
                let env = self.spawn_book.envs.get(&t.env)?.0.clone();
                let rule = self.spawn_book.rules.get(t.rule)?.key.clone();
                Some((env, rule, t.role.clone()))
            }),
            flock,
            marker,
        }
    }

    /// A creature from the save, into the world (without the new-spawn
    /// marker); its network id.
    fn restore(&self, g: &mut Inner, s: &Saved) -> Option<i32> {
        let Some(role) = self.npc_book.role(&s.role).cloned() else {
            tracing::warn!("a saved creature's role {} is gone from the assets", s.role);
            return None;
        };
        let mut picks = s.picks.iter().copied();
        let model = self
            .npc_book
            .model(&role, s.scale, &mut |_| picks.next().unwrap_or(0))?;
        let dir = |v: [f32; 3]| proto::Direction {
            yaw: v[0],
            pitch: v[1],
            roll: v[2],
        };
        let id = self.make_npc(g, role, model, s.at, dir(s.body), dir(s.look), s.frozen);
        let c = g.npcs.get_mut(&id)?;
        let text: String = s.stats.iter().map(|(k, v)| format!("{k} {v}\n")).collect();
        c.stats.load(&self.stat_types, &text);
        let _ = c.stats.take_updates();
        c.effects.restore(&self.effects, &s.effects);
        c.equipment = s.hold.clone();
        c.new_for = 0.0;
        c.resend_equipment = false;
        if let (Some(ai), Some((at, pitch, yaw))) = (c.ai.as_mut(), s.leash) {
            ai.leash = at;
            ai.leash_rotation = (pitch, yaw);
        }
        Some(id)
    }

    /// A column's saved text comes back: its creatures wait frozen for
    /// their sections to be hot, its counts go back to world spawning.
    fn load_column(&self, g: &mut Inner, c: Column) {
        g.kept.loaded.insert(c);
        let Some(text) = g.kept.stored.get(&c) else {
            return;
        };
        let (counts, all) = parse_column(text);
        let counts: HashMap<i32, f64> = counts
            .into_iter()
            .filter_map(|(k, n)| {
                let env = self.spawn_book.envs.iter().find(|(_, (e, _))| *e == k)?.0;
                Some((*env, n))
            })
            .collect();
        if !counts.is_empty() {
            Self::spawn_counts_put(g, c, counts);
        }
        let n = all.len();
        for s in all {
            let spawn = s.spawn.as_ref().and_then(|(env, rule, role)| {
                let env = *self.spawn_book.envs.iter().find(|(_, (e, _))| e == env)?.0;
                let rule = self.spawn_book.rules.iter().position(|r| r.key == *rule)?;
                Some(Tracked {
                    env,
                    role: role.clone(),
                    rule,
                    // A creature read back is checked 1 to 5 seconds later,
                    // as a new one.
                    check: 1.0 + 4.0 * rand::random::<f32>(),
                    chunk: ((s.at[0].floor() as i32) >> 5, (s.at[2].floor() as i32) >> 5),
                })
            });
            let flock = s.flock.clone();
            let marker = s.marker;
            g.kept
                .frozen
                .entry(section_of(s.at))
                .or_default()
                .push(Frozen {
                    body: Body::Saved(Box::new(s)),
                    spawn,
                    flock,
                    marker,
                });
        }
        tracing::debug!("column {} {}: {n} creatures read back", c.0, c.1);
    }

    /// A column's creatures and counts as text: those frozen and, with
    /// `live`, those in the world (left there).
    fn column_text(&self, g: &mut Inner, c: Column, live: bool) -> String {
        let mut t = String::new();
        if let Some(counts) = Self::spawn_counts(g, c) {
            let mut v: Vec<(String, f64)> = counts
                .iter()
                .filter(|(_, n)| **n > 5e-6)
                .filter_map(|(e, n)| Some((self.spawn_book.envs.get(e)?.0.clone(), *n)))
                .collect();
            v.sort_by(|a, b| a.0.cmp(&b.0));
            for (e, n) in v {
                t.push_str(&format!("count {e} {}\n", short(n)));
            }
        }
        let mut saved = Vec::new();
        let sections: Vec<Section> = g
            .kept
            .frozen
            .keys()
            .copied()
            .filter(|s| (s.0, s.2) == c)
            .collect();
        for s in sections {
            let list = g.kept.frozen.remove(&s).unwrap_or_default();
            for f in &list {
                saved.push(match &f.body {
                    Body::Live(n) => {
                        self.saved(g, n, None, f.spawn.as_ref(), f.flock.clone(), f.marker)
                    }
                    Body::Saved(s) => (**s).clone(),
                });
            }
            g.kept.frozen.insert(s, list);
        }
        if live {
            let ids: Vec<i32> = g
                .npcs
                .iter()
                .filter(|(_, n)| {
                    let s = section_of(n.position);
                    n.corpse.is_none() && (s.0, s.2) == c
                })
                .map(|(id, _)| *id)
                .collect();
            for id in ids {
                let Some(n) = g.npcs.remove(&id) else {
                    continue;
                };
                let spawn = Self::spawn_ref(g, id).cloned();
                let marker = super::markers::marker_of(g, id);
                saved.push(self.saved(g, &n, Some(id), spawn.as_ref(), None, marker));
                g.npcs.insert(id, n);
            }
        }
        for s in &saved {
            s.text(&mut t);
        }
        t
    }

    /// A column nobody stayed near: its creatures (frozen first) and its
    /// counts leave memory for the save.
    fn unload_column(&self, g: &mut Inner, c: Column) {
        let ids: Vec<i32> = g
            .npcs
            .iter()
            .filter(|(_, n)| {
                let s = section_of(n.position);
                (s.0, s.2) == c
            })
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            if g.npcs.get(&id).is_some_and(|n| n.corpse.is_some()) {
                // A corpse goes with its column.
                if let Some(mut n) = g.npcs.remove(&id)
                    && let Some(ai) = n.ai.as_mut()
                {
                    super::npcs::leave_flock(g, id, ai);
                }
                continue;
            }
            self.freeze(g, id);
        }
        let text = self.column_text(g, c, false);
        g.kept.frozen.retain(|s, _| (s.0, s.2) != c);
        Self::spawn_counts_take(g, c);
        g.kept.loaded.remove(&c);
        let old = if text.is_empty() {
            g.kept.stored.remove(&c)
        } else {
            g.kept.stored.insert(c, text.clone())
        };
        if old.as_deref() != Some(text.as_str()) && !(old.is_none() && text.is_empty()) {
            g.kept.dirty = true;
        }
        tracing::debug!("column {} {} unloaded", c.0, c.1);
    }

    /// Writes `creatures.txt`: when columns were unloaded since the last
    /// write, or, with `all`, everything as it is now (the server stops).
    pub(super) fn save_creatures(&self, g: &mut Inner, all: bool) {
        let Some(file) = self
            .save
            .as_ref()
            .map(|f| f.with_file_name("creatures.txt"))
        else {
            return;
        };
        let text = if all {
            let mut stored = g.kept.stored.clone();
            let mut columns: HashSet<Column> = g.kept.loaded.iter().copied().collect();
            columns.extend(g.kept.frozen.keys().map(|s| (s.0, s.2)));
            columns.extend(Self::spawn_count_chunks(g));
            columns.extend(g.npcs.values().map(|c| {
                let s = section_of(c.position);
                (s.0, s.2)
            }));
            for c in columns {
                let t = self.column_text(g, c, true);
                if t.is_empty() {
                    stored.remove(&c);
                } else {
                    stored.insert(c, t);
                }
            }
            Kept::file_text(&stored)
        } else if g.kept.dirty {
            Kept::file_text(&g.kept.stored)
        } else {
            return;
        };
        let tmp = file.with_file_name("creatures.txt.tmp");
        match std::fs::write(&tmp, &text).and_then(|_| std::fs::rename(&tmp, &file)) {
            Ok(()) => g.kept.dirty = false,
            Err(e) => tracing::warn!("saving to {} failed: {e}", file.display()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sheep() -> Saved {
        Saved {
            role: "Sheep".into(),
            at: [-7996.5, 200.0625, -7999.12345],
            body: [1.5, 0.0, 0.0],
            look: [1.25, -0.1, 0.0],
            scale: 1.0035292,
            picks: vec![0, 2],
            stats: vec![("Health".into(), 41.5)],
            hold: (
                vec![
                    String::new(),
                    "Armor_Iron_Head".into(),
                    String::new(),
                    String::new(),
                ],
                "Weapon_Club_Scrap".into(),
                "Empty".into(),
            ),
            effects: vec![SavedEffect {
                name: "Burn".into(),
                initial: 5.0,
                remaining: 2.25,
                since_cycle: 0.5,
                cycled: true,
                infinite: false,
                debuff: true,
                icon: None,
                invulnerable: false,
            }],
            leash: Some(([-7996.5, 200.0, -7999.5], 0.0, 1.5)),
            frozen: true,
            spawn: Some((
                "Env_Zone1_Plains".into(),
                "Zone1_Plains_Day".into(),
                "sheep".into(),
            )),
            flock: Some(FlockRef {
                key: 0xdead_beef_0123,
                leader: true,
                max: usize::MAX,
                allowed: vec!["Sheep".into(), "Ram".into()],
            }),
            marker: Some((-250, -250, 3)),
        }
    }

    #[test]
    fn a_creature_comes_back_as_it_was_saved() {
        let a = sheep();
        let b = Saved {
            role: "Cow".into(),
            look: sheep().body,
            hold: (no_armor(), "Empty".into(), "Empty".into()),
            stats: Vec::new(),
            effects: Vec::new(),
            leash: None,
            frozen: false,
            spawn: None,
            flock: None,
            marker: None,
            picks: Vec::new(),
            ..sheep()
        };
        let mut t = format!("count Env_Zone1_Plains {}\n", short(0.75));
        a.text(&mut t);
        b.text(&mut t);
        let (counts, all) = parse_column(&t);
        assert_eq!(counts, vec![("Env_Zone1_Plains".to_owned(), 0.75)]);
        assert_eq!(all, vec![a, b]);
        // Small: a few lines per creature, the second one shorter.
        assert!(t.len() < 600, "{} bytes:\n{t}", t.len());
        assert!(
            t.ends_with("npc Cow -7996.5 200.0625 -7999.12345\nturn 1.5 0 0\nmodel 1.0035292 -\n"),
            "{t}"
        );
        assert_eq!(short(0.18710937499999997), "0.18711");
        assert_eq!(short(-0.000001), "0");
        assert_eq!(short(-8163.869523596409), "-8163.86952");
    }

    #[test]
    fn the_file_keeps_columns_apart() {
        let mut k = Kept::default();
        let mut one = String::new();
        sheep().text(&mut one);
        k.load(&format!(
            "@ -250 -250\n{one}@ 3 4\ncount Env_Zone1_Plains 1\n"
        ));
        assert_eq!(k.stored.len(), 2);
        assert_eq!(k.stored[&(-250, -250)], one);
        assert_eq!(k.counts(), (1, 2));
        let again = Kept::file_text(&k.stored);
        let mut k2 = Kept::default();
        k2.load(&again);
        assert_eq!(k2.stored, k.stored);
    }

    #[test]
    fn hot_sections_are_near_and_in_view() {
        let p: Viewers = vec![((0, 3, 0), 12)];
        assert!(hot(&p, (8, 3, 0)));
        assert!(!hot(&p, (9, 3, 0)));
        assert!(!hot(&p, (6, 3, 6)));
        assert!(hot(&p, (0, 9, 0)) == (36 <= 64));
        // A small view radius: only what is in view.
        let p: Viewers = vec![((0, 3, 0), 3)];
        assert!(hot(&p, (3, 3, 0)));
        assert!(!hot(&p, (4, 3, 0)));
        // Columns stay loaded at least two around the player.
        let p: Viewers = vec![((10, 3, 10), 0)];
        assert!(seen(&p, (12, 10)));
        assert!(!seen(&p, (13, 10)));
        assert!(!seen(&Vec::new(), (0, 0)));
    }

    #[test]
    fn sections_round_down() {
        assert_eq!(section_of([-0.5, 200.0, 31.9]), (-1, 6, 0));
        assert_eq!(section_of([-7999.5, 64.0, -8000.0]), (-250, 2, -250));
    }
}

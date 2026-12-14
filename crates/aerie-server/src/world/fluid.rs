//! Fluids in the world (spec 45): the cells changed from the generated
//! terrain, the tick's step over the marked cells, what clients are sent,
//! the `/fluid` command and the column store's fluids. The rules are
//! `crate::fluids`.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use aerie_protocol::proto;

use super::{Ground, Hub, Inner, Outgoing, Pos, block_of, id, packet, section_of};
use crate::fluids::{Cells, Strategy, normal};
use crate::messages::Msg;

/// Fluid cells processed per tick at most; the others wait for the next
/// tick (a phone can host the world).
const MAX_LOOKS: usize = 2048;
/// Sections of the generated terrain kept decoded at most.
const BASE_KEEP: usize = 192;
/// Changes of a section in one tick from which the whole section is sent.
const WHOLE_SECTION: usize = 1024;
/// Ticks between two looks at the cells waiting for a column.
const WAIT_RETRY: u64 = 60;
/// How far `/fluid` finds the block looked at.
const TARGET_REACH: f64 = 8.0;

/// A generated section's fluids.
struct Base {
    ids: Vec<u8>,
    /// Two levels a byte (even index in the low nibble).
    levels: Vec<u8>,
    /// When it was last read (for dropping the oldest).
    used: AtomicU64,
}

#[derive(Default)]
pub(super) struct State {
    /// Cells whose fluid changed from the generated terrain's: section →
    /// index → (fluid, level).
    diff: HashMap<Pos, HashMap<u16, (i32, u8)>>,
    /// Changed positions per section, sent at the end of each tick.
    changes: HashMap<Pos, crate::changes::SectionChanges>,
    touched: BTreeSet<Pos>,
    /// Cells waiting for a column next to theirs.
    waiting: BTreeSet<(Pos, i32)>,
    /// Generated sections decoded (`None`: no fluid in it).
    base: RefCell<HashMap<Pos, Option<Arc<Base>>>>,
    /// Reads of the decoded sections so far.
    clock: AtomicU64,
    /// Columns some player has.
    pub(super) loaded: HashSet<(i32, i32)>,
    /// Columns whose cells left marked by settling were taken.
    activated: HashSet<(i32, i32)>,
    /// Marked fluid cells by the tick of their turn.
    due: std::collections::BTreeMap<u64, BTreeSet<(Pos, i32)>>,
}

fn generator(ground: &Ground) -> Option<&crate::terrain::Generator> {
    match ground {
        Some((_, Some(g))) => Some(g),
        _ => None,
    }
}

/// Whether a column's cells can be read: with the game's generator, once
/// it made the column.
/// Whether a column's cells can be read: with the game's generator, once
/// some player has the column (the official server keeps the columns
/// around players loaded) and it is in memory.
fn loaded(g: &Inner, ground: &Ground, cx: i32, cz: i32) -> bool {
    match generator(ground) {
        Some(w) if crate::terrain::real().is_some() => {
            g.fluid.loaded.contains(&(cx, cz)) && crate::terrain::resident(w.seed, cx, cz)
        }
        _ => true,
    }
}

impl State {
    /// A generated cell's fluid.
    fn base_at(&self, ground: &Ground, sec: Pos, i: usize) -> (i32, u8) {
        let Some(g) = generator(ground) else {
            return (0, 0);
        };
        let now = self.clock.fetch_add(1, Relaxed) + 1;
        let mut cache = self.base.borrow_mut();
        if !cache.contains_key(&sec) {
            let kept = cache.values().filter(|b| b.is_some()).count();
            if kept >= BASE_KEEP {
                // The oldest half of the decoded sections go.
                let mut ages: Vec<u64> = cache
                    .values()
                    .flatten()
                    .map(|b| b.used.load(Relaxed))
                    .collect();
                ages.sort_unstable();
                let cut = ages[ages.len() / 2];
                cache.retain(|_, b| b.as_ref().is_none_or(|b| b.used.load(Relaxed) > cut));
            }
            let b = crate::terrain::extras(g.seed, sec.0, sec.2)
                .and_then(|x| {
                    let d = x.fluids.get(usize::try_from(sec.1).ok()?)?;
                    crate::chunk::fluid_cells(d)
                })
                .map(|(ids, levels)| {
                    let mut packed = vec![0u8; levels.len() / 2];
                    for (i, l) in levels.iter().enumerate() {
                        packed[i >> 1] |= (l & 15) << ((i & 1) * 4);
                    }
                    Arc::new(Base {
                        ids: ids.into_iter().map(|i| i as u8).collect(),
                        levels: packed,
                        used: AtomicU64::new(now),
                    })
                });
            cache.insert(sec, b);
        }
        match &cache[&sec] {
            Some(b) => {
                b.used.store(now, Relaxed);
                (b.ids[i] as i32, b.levels[i >> 1] >> ((i & 1) * 4) & 15)
            }
            None => (0, 0),
        }
    }

    /// A cell's fluid now.
    pub(super) fn at(&self, ground: &Ground, x: i32, y: i32, z: i32) -> (i32, u8) {
        let (sec, i) = section_of(x, y, z);
        if let Some(v) = self.diff.get(&sec).and_then(|d| d.get(&(i as u16))) {
            return *v;
        }
        self.base_at(ground, sec, i as usize)
    }

    /// Sets a cell's fluid, queued for clients; whether it changed.
    pub(super) fn set(&mut self, ground: &Ground, tick: u64, (x, y, z): Pos, id: i32, level: u8) -> bool {
        let v = normal(id, level);
        if self.at(ground, x, y, z) == v {
            return false;
        }
        let (sec, i) = section_of(x, y, z);
        self.diff.entry(sec).or_default().insert(i as u16, v);
        self.changes.entry(sec).or_default().add(tick, i);
        self.touched.insert(sec);
        true
    }
}

/// A column's fluids as the chunk store keeps them (spec 49).
impl State {
    /// The cells changed from the generated terrain: (section, cell,
    /// (fluid, level)).
    pub(super) fn cells(&self) -> impl Iterator<Item = (Pos, u16, (i32, u8))> + '_ {
        self.diff
            .iter()
            .flat_map(|(&sec, d)| d.iter().map(move |(&i, &v)| (sec, i, v)))
    }

    /// Cells marked for later: waiting for a column, or due at a tick.
    pub(super) fn marks(&self) -> impl Iterator<Item = (Pos, i32)> + '_ {
        self.waiting
            .iter()
            .chain(self.due.values().flatten())
            .copied()
    }

    /// A changed cell read back from the store.
    pub(super) fn restore(&mut self, sec: Pos, i: u16, v: (i32, u8)) {
        self.diff.entry(sec).or_default().entry(i).or_insert(v);
    }

    /// What these columns hold leaves memory (they were written).
    pub(super) fn forget(&mut self, cols: &HashSet<(i32, i32)>) {
        let gone = |s: &Pos| cols.contains(&(s.0, s.2));
        self.diff.retain(|s, _| !gone(s));
        let touched = &self.touched;
        self.changes.retain(|s, _| !gone(s) || touched.contains(s));
        self.waiting.retain(|(s, _)| !gone(s));
        for due in self.due.values_mut() {
            due.retain(|(s, _)| !gone(s));
        }
        self.due.retain(|_, d| !d.is_empty());
        self.base.borrow_mut().retain(|s, _| !gone(s));
    }
}

/// The live world as the fluid rules see it.
struct Live<'a> {
    hub: &'a Hub,
    g: &'a mut Inner,
    ground: &'a Ground,
    /// Blocks fluid collisions put, set once the step is over.
    blocks: Vec<(Pos, i32)>,
    sounds: Vec<(i32, [f64; 3])>,
    /// Whether each column looked at in this step is loaded.
    columns: RefCell<HashMap<(i32, i32), bool>>,
}

impl Live<'_> {
    fn readable(&self, x: i32, y: i32, z: i32) -> bool {
        if !(0..crate::support::WORLD_HEIGHT).contains(&y) {
            return false;
        }
        let c = (x.div_euclid(32), z.div_euclid(32));
        *self
            .columns
            .borrow_mut()
            .entry(c)
            .or_insert_with(|| loaded(self.g, self.ground, c.0, c.1))
    }
}

impl Cells for Live<'_> {
    fn block(&self, x: i32, y: i32, z: i32) -> Option<(i32, i32, i32)> {
        use crate::support::World;
        if !self.readable(x, y, z) {
            return None;
        }
        let (id, rot) = super::View {
            g: self.g,
            ground: self.ground,
            hub_rules: &self.hub.rules,
        }
        .block(x, y, z);
        Some((id, rot, self.g.filler_at((x, y, z))))
    }
    fn fluid(&self, x: i32, y: i32, z: i32) -> Option<(i32, u8)> {
        self.readable(x, y, z)
            .then(|| self.g.fluid.at(self.ground, x, y, z))
    }
    fn set_fluid(&mut self, x: i32, y: i32, z: i32, id: i32, level: u8) -> bool {
        if !self.readable(x, y, z) {
            return false;
        }
        let tick = self.g.tick;
        self.g.fluid.set(self.ground, tick, (x, y, z), id, level)
    }
    fn mark(&mut self, x: i32, y: i32, z: i32) {
        if self.readable(x, y, z) {
            Hub::mark(self.g, x, y, z);
        }
    }
    fn set_block(&mut self, x: i32, y: i32, z: i32, id: i32) {
        self.blocks.push(((x, y, z), id));
    }
    fn sound(&mut self, index: i32, x: i32, y: i32, z: i32) {
        self.sounds.push((index, [x as f64, y as f64, z as f64]));
    }
}

impl Hub {
    pub fn with_fluids(mut self, b: Arc<crate::fluids::Book>) -> Self {
        self.fluid_book = b;
        self
    }

    /// The fluid cells among the tick's marked cells, looked at (spec 45):
    /// each spreads, dries up or waits for its turn. At most
    /// [`MAX_LOOKS`] cells a tick; the rest stay marked.
    pub(super) fn fluid_step(
        &self,
        g: &mut Inner,
        ground: &Ground,
        todo: &BTreeSet<(Pos, i32)>,
        out: &mut Outgoing,
    ) {
        let book = &*self.fluid_book;
        if book.is_empty() {
            return;
        }
        let tick = g.tick;
        if tick % WAIT_RETRY == 0 && !g.fluid.waiting.is_empty() {
            for (sec, i) in std::mem::take(&mut g.fluid.waiting) {
                g.ticking.insert((sec, i));
            }
        }
        // The cells whose turn it is, and the newly marked ones: a marked
        // cell keeps its mark until its turn (the official server looks
        // at it every tick until then), so it is kept for that tick
        // instead.
        let mut order: BTreeSet<(Pos, i32)> = BTreeSet::new();
        while let Some(e) = g.fluid.due.first_entry() {
            if *e.key() > tick {
                break;
            }
            order.extend(e.remove());
        }
        order.extend(todo.iter().copied());
        let mut live = Live {
            hub: self,
            g,
            ground,
            blocks: Vec::new(),
            sounds: Vec::new(),
            columns: RefCell::default(),
        };
        let mut looks = 0;
        for (sec, i) in order {
            let (x, y, z) = block_of(sec, i);
            if !live.readable(x, y, z) {
                continue;
            }
            let id = live.g.fluid.at(ground, x, y, z).0;
            let Some(kind) = book.kind(id).filter(|_| id != 0) else {
                continue;
            };
            if looks >= MAX_LOOKS {
                live.g
                    .fluid
                    .due
                    .entry(tick + 1)
                    .or_default()
                    .insert((sec, i));
                continue;
            }
            let wait = crate::fluids::turn_in(kind, tick, x, y, z);
            let solid = live
                .block(x, y, z)
                .is_some_and(|b| book.is_fully_solid(b.0));
            // Not its turn: kept for it (a cube in it goes at once).
            if wait != 0 && !solid {
                live.g
                    .fluid
                    .due
                    .entry(tick + wait)
                    .or_default()
                    .insert((sec, i));
                continue;
            }
            looks += 1;
            match crate::fluids::tick(book, &mut live, tick, x, y, z) {
                Strategy::Continue => {
                    // Only a collision that keeps the fluid out: again
                    // next tick.
                    live.g
                        .fluid
                        .due
                        .entry(tick + 1)
                        .or_default()
                        .insert((sec, i));
                }
                Strategy::Wait => {
                    live.g.fluid.waiting.insert((sec, i));
                }
                Strategy::Sleep | Strategy::Ignored => {}
            }
        }
        let Live {
            g, blocks, sounds, ..
        } = live;
        for (at, b) in blocks {
            self.change(g, ground, at, b, 0, super::How::default(), out);
        }
        for (s, at) in sounds {
            self.sound_near(g, s, at, out);
        }
    }

    /// The tick's fluid changes for the players who have their section:
    /// one cell alone, a section's cells together, or the whole section
    /// past [`WHOLE_SECTION`] changes.
    pub(super) fn fluid_flush(&self, g: &mut Inner, ground: &Ground, out: &mut Outgoing) {
        let tick = g.tick;
        for sec in std::mem::take(&mut g.fluid.touched) {
            let list = g
                .fluid
                .changes
                .get_mut(&sec)
                .map(|s| s.take(tick))
                .unwrap_or_default();
            if list.is_empty() {
                continue;
            }
            let who: Vec<i32> = g
                .players
                .iter()
                .filter(|(_, e)| e.columns.contains(&(sec.0, sec.2)))
                .map(|(id, _)| *id)
                .collect();
            if who.is_empty() {
                continue;
            }
            let p = if list.len() >= WHOLE_SECTION {
                packet(
                    id::SET_FLUIDS,
                    &proto::SetFluids {
                        x: sec.0,
                        y: sec.1,
                        z: sec.2,
                        data: Some(
                            Self::fluid_section(g, ground, sec)
                                .into_iter()
                                .map(|b| b as i8)
                                .collect(),
                        ),
                    },
                )
            } else if list.len() == 1 {
                let (x, y, z) = block_of(sec, list[0]);
                let (f, l) = g.fluid.at(ground, x, y, z);
                packet(
                    id::SERVER_SET_FLUID,
                    &proto::ServerSetFluid {
                        x,
                        y,
                        z,
                        fluid_id: f,
                        fluid_level: l as i8,
                    },
                )
            } else {
                let cmds = list
                    .iter()
                    .map(|&i| {
                        let (x, y, z) = block_of(sec, i);
                        let (f, l) = g.fluid.at(ground, x, y, z);
                        proto::SetFluidCmd {
                            index: i as i16,
                            fluid_id: f,
                            fluid_level: l as i8,
                        }
                    })
                    .collect();
                packet(
                    id::SERVER_SET_FLUIDS,
                    &proto::ServerSetFluids {
                        x: sec.0,
                        y: sec.1,
                        z: sec.2,
                        cmds,
                    },
                )
            };
            match p {
                Ok(p) => {
                    for pid in who {
                        out.placed.push((out.all.len(), pid, p.clone()));
                    }
                }
                Err(e) => tracing::warn!("fluid changes not sent: {e:#}"),
            }
        }
    }

    /// A section's fluids as `SetFluids.data`, the changes in.
    fn fluid_section(g: &Inner, ground: &Ground, sec: Pos) -> Vec<u8> {
        let v = crate::chunk::VOLUME;
        let (mut ids, mut levels) = (vec![0i32; v], vec![0u8; v]);
        for i in 0..v {
            (ids[i], levels[i]) = g.fluid.base_at(ground, sec, i);
        }
        if let Some(d) = g.fluid.diff.get(&sec) {
            for (&i, &(f, l)) in d {
                ids[i as usize] = f;
                levels[i as usize] = l;
            }
        }
        crate::chunk::fluids_data(&ids, &levels)
    }

    /// The fluids of section (cx, cy, cz) as `SetFluids.data` when some of
    /// its cells changed from the generated terrain (`None`: as made).
    pub fn fluids_in(&self, cx: i32, cy: i32, cz: i32) -> Option<Vec<u8>> {
        let ground = self.ground.lock().unwrap();
        let g = self.inner.lock().unwrap();
        g.fluid.diff.get(&(cx, cy, cz)).filter(|d| !d.is_empty())?;
        Some(Self::fluid_section(&g, &ground, (cx, cy, cz)))
    }

    /// A column some player now has: the cells its settling left marked
    /// flow on, and the cells waiting for it are looked at again.
    pub(super) fn fluid_column_loaded(g: &mut Inner, ground: &Ground, cx: i32, cz: i32) {
        g.fluid.loaded.insert((cx, cz));
        if !g.fluid.activated.insert((cx, cz)) {
            return;
        }
        if let Some(wg) = generator(ground)
            && let Some(x) = crate::terrain::extras(wg.seed, cx, cz)
        {
            for (cy, marks) in x.ticking.iter().enumerate() {
                for &i in marks {
                    g.ticking.insert(((cx, cy as i32, cz), i as i32));
                }
            }
        }
        let near = |s: &Pos| (s.0 - cx).abs() <= 1 && (s.2 - cz).abs() <= 1;
        let back: Vec<(Pos, i32)> = g
            .fluid
            .waiting
            .iter()
            .filter(|(s, _)| near(s))
            .copied()
            .collect();
        for k in back {
            g.fluid.waiting.remove(&k);
            g.ticking.insert(k);
        }
    }

    /// `PlaceFluid` (spec 45): fluid `key`, full, at `at`; in front of the
    /// face looked at when that block is solid. False for an unknown fluid
    /// or a cell out of the world.
    pub(super) fn place_fluid(
        &self,
        g: &mut Inner,
        ground: &Ground,
        at: Pos,
        face: proto::BlockFace,
        key: &str,
    ) -> bool {
        const DIRS: [[i32; 3]; 6] = [
            [0, 1, 0],
            [0, -1, 0],
            [0, 0, -1],
            [0, 0, 1],
            [1, 0, 0],
            [-1, 0, 0],
        ];
        let book = self.fluid_book.clone();
        let Some(f) = book.id(key) else { return false };
        let level = book.kind(f).map_or(0, |k| k.max_level);
        let mut p = at;
        if book.is_solid(self.cell_at(g, ground, at).0) {
            let Some(d) = usize::try_from(face.0 - 1).ok().and_then(|i| DIRS.get(i)) else {
                return false;
            };
            p = (at.0 + d[0], at.1 + d[1], at.2 + d[2]);
        }
        if !(0..crate::support::WORLD_HEIGHT).contains(&p.1) {
            return false;
        }
        let tick = g.tick;
        g.fluid.set(ground, tick, p, f, level);
        Hub::mark(g, p.0, p.1, p.2);
        true
    }

    /// `/fluid set|get|setradius` (the official form: the block looked at,
    /// moved by `--offset`).
    pub(super) fn fluid_command(&self, pid: i32, args: &[&str]) {
        // `--offset=X Y Z` (the line splits it into three words).
        let at_offset = args.iter().position(|a| a.starts_with("--offset="));
        let offset: Option<Vec<&str>> = at_offset.map(|i| {
            let mut w = vec![args[i].trim_start_matches("--offset=")];
            w.extend(args.iter().skip(i + 1).take(2).copied());
            w
        });
        let words: Vec<&str> = args
            .iter()
            .enumerate()
            .filter(|(i, _)| at_offset.is_none_or(|o| *i < o || *i > o + 2))
            .map(|(_, a)| *a)
            .collect();
        let Some(target) = self.target_block(pid) else {
            self.tell_msg(
                pid,
                Msg::key("server.commands.errors.playerNotLookingAtBlock"),
            );
            return;
        };
        let at = match offset {
            Some(w) => {
                let base = proto::Position {
                    x: target.0 as f64,
                    y: target.1 as f64,
                    z: target.2 as f64,
                };
                match w[..] {
                    [a, b, c] => {
                        super::block_coords(Some(&base), [&a, &b, &c]).map(|p| (p[0], p[1], p[2]))
                    }
                    _ => None,
                }
            }
            None => Some(target),
        };
        let Some((x, y, z)) = at else { return };
        let book = self.fluid_book.clone();
        match words[..] {
            ["get", ..] => {
                let (f, l) = self.world_step(|_, g, ground, _| g.fluid.at(ground, x, y, z));
                let key = book.kind(f).map_or("Empty".to_owned(), |k| k.key.clone());
                self.tell_msg(
                    pid,
                    Msg::key("server.commands.get.success")
                        .int("x", x)
                        .int("y", y)
                        .int("z", z)
                        .text("id", &key)
                        .int("level", l as i32),
                );
            }
            ["set", fluid, level, ..] | ["setradius", _, fluid, level, ..] => {
                let (Some(f), Ok(mut level)) = (book.id(fluid), level.parse::<i32>()) else {
                    self.tell_msg(pid, Msg::key("server.commands.set.unknownFluid"));
                    return;
                };
                let kind = book.kind(f).cloned().unwrap_or_default();
                if level > kind.max_level as i32 {
                    level = kind.max_level as i32;
                    self.tell_msg(
                        pid,
                        Msg::key("server.commands.set.maxFluidLevelClamped").int("level", level),
                    );
                }
                let radius = match words[..] {
                    ["setradius", r, ..] => r.parse::<i32>().ok(),
                    _ => None,
                };
                self.world_step(|_, g, ground, _| {
                    let tick = g.tick;
                    let put = |g: &mut Inner, p: Pos| {
                        if (0..crate::support::WORLD_HEIGHT).contains(&p.1) {
                            g.fluid.set(ground, tick, p, f, level as u8);
                            Hub::mark(g, p.0, p.1, p.2);
                        }
                    };
                    match radius {
                        // The official command fills the cells from
                        // `pos - radius` up to `pos + radius`, the far
                        // edge left out.
                        Some(r) => {
                            for cy in y - r..y + r {
                                for cz in z - r..z + r {
                                    for cx in x - r..x + r {
                                        put(g, (cx, cy, cz));
                                    }
                                }
                            }
                        }
                        None => put(g, (x, y, z)),
                    }
                });
                if radius.is_none() {
                    self.tell_msg(
                        pid,
                        Msg::key("server.commands.set.success")
                            .int("x", x)
                            .int("y", y)
                            .int("z", z)
                            .text("id", &kind.key)
                            .int("level", level),
                    );
                }
            }
            _ => {}
        }
    }

    /// The first block a player's look meets within reach, from its eyes.
    fn target_block(&self, pid: i32) -> Option<Pos> {
        let (from, dir) = {
            let g = self.inner.lock().unwrap();
            let e = g.players.get(&pid)?;
            let p = e.position.as_ref()?;
            let l = e.look.as_ref()?;
            (
                [p.x, p.y + self.eye_height, p.z],
                crate::trig::direction(l.pitch, l.yaw),
            )
        };
        self.world_step(|hub, g, ground, _| {
            use crate::support::World;
            let view = super::View {
                g,
                ground,
                hub_rules: &hub.rules,
            };
            first_cell(from, dir, TARGET_REACH, |x, y, z| {
                view.block(x, y, z).0 != 0
            })
        })
    }

    /// Reads `fluids.txt`, the fluids of a world saved before the chunk
    /// store (spec 49): the cells changed from the generated terrain (`x
    /// y z fluid level`, `Empty 0` for one emptied) and the fluid cells
    /// marked or waiting (`mark x y z`).
    pub(super) fn load_fluids(&self, g: &mut Inner, dir: &std::path::Path) {
        let Ok(text) = std::fs::read_to_string(dir.join("fluids.txt")) else {
            return;
        };
        let mut n = 0;
        for line in text.lines() {
            let w: Vec<&str> = line.split_whitespace().collect();
            let num = |s: &str| s.parse::<i32>().ok();
            match w[..] {
                ["mark", x, y, z] => {
                    if let (Some(x), Some(y), Some(z)) = (num(x), num(y), num(z)) {
                        Hub::mark(g, x, y, z);
                    }
                }
                [x, y, z, key, l] => {
                    let f = if key == "Empty" {
                        Some(0)
                    } else {
                        self.fluid_book.id(key)
                    };
                    if let (Some(x), Some(y), Some(z), Some(f), Ok(l)) =
                        (num(x), num(y), num(z), f, l.parse::<u8>())
                    {
                        let (sec, i) = section_of(x, y, z);
                        g.fluid
                            .diff
                            .entry(sec)
                            .or_default()
                            .insert(i as u16, normal(f, l));
                        n += 1;
                    }
                }
                _ => {}
            }
        }
        tracing::info!("loaded {n} fluid changes from fluids.txt");
    }
}

/// The first cell along a ray (within `reach`) that `hit` accepts, cell
/// by cell.
pub(super) fn first_cell(
    from: [f64; 3],
    dir: [f64; 3],
    reach: f64,
    hit: impl Fn(i32, i32, i32) -> bool,
) -> Option<Pos> {
    let mut cell = [
        from[0].floor() as i32,
        from[1].floor() as i32,
        from[2].floor() as i32,
    ];
    let mut step = [0i32; 3];
    let mut next = [f64::INFINITY; 3];
    let mut delta = [f64::INFINITY; 3];
    for a in 0..3 {
        if dir[a] > 0.0 {
            step[a] = 1;
            delta[a] = 1.0 / dir[a];
            next[a] = (cell[a] as f64 + 1.0 - from[a]) / dir[a];
        } else if dir[a] < 0.0 {
            step[a] = -1;
            delta[a] = -1.0 / dir[a];
            next[a] = (from[a] - cell[a] as f64) / -dir[a];
        }
    }
    let mut t = 0.0;
    while t <= reach {
        if hit(cell[0], cell[1], cell[2]) {
            return Some((cell[0], cell[1], cell[2]));
        }
        let a = (0..3)
            .min_by(|&i, &j| next[i].total_cmp(&next[j]))
            .unwrap_or(0);
        t = next[a];
        next[a] += delta[a];
        cell[a] += step[a];
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ray_finds_the_block_below_the_feet() {
        let solid = |_x: i32, y: i32, _z: i32| y <= 130;
        assert_eq!(
            first_cell([8000.5, 132.6, 8000.5], [0.0, -1.0, 0.0], 8.0, solid),
            Some((8000, 130, 8000))
        );
        assert_eq!(
            first_cell([0.5, 140.0, 0.5], [0.0, -1.0, 0.0], 8.0, solid),
            None
        );
    }
}

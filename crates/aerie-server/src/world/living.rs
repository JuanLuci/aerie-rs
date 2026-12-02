//! The living world in the hub (spec 50): random block ticks (grass
//! spreading and turning back to dirt), crops growing on tilled soil, the
//! soil drying out, and their state kept with the column (spec 49). The
//! rules are `crate::living`.

use std::collections::{BTreeMap, HashMap, HashSet};

use super::columns::Col;
use super::{Ground, How, Hub, Inner, Outgoing, Pos, View, block_of, section_of};
use crate::living::{Crop, Farming, Modifier, Procedure, Show, Soil, Stage};

/// Sections of a column (spec 08).
const COLUMN_SECTIONS: i32 = 10;
/// The name of the column data crops and soil are kept under.
pub(super) const KEEPER: &str = "living";
/// What the light modifier gives a crop lit only by the sun when it is
/// first placed, of its full factor.
const FIRST_SUN: f64 = 0.6;

#[derive(Default)]
pub(super) struct State {
    pub(super) crops: BTreeMap<Pos, Crop>,
    pub(super) soils: BTreeMap<Pos, Soil>,
    /// Cells whose new block has a crop or soil state to start.
    added: Vec<Pos>,
    /// Spread rates for crops a spread stage put, until their state starts.
    rates: HashMap<Pos, f32>,
    /// Generated sections: whether any of their blocks has a random tick.
    generated: HashMap<Pos, bool>,
    /// Sections where a block with a random tick was put.
    put: HashSet<Pos>,
    rng: u64,
    /// Random ticks that found a procedure, since the start.
    pub(super) runs: u64,
}

impl State {
    fn next_random(&mut self) -> u64 {
        // xorshift64*
        if self.rng == 0 {
            self.rng = 0x9E37_79B9_7F4A_7C15;
        }
        let mut x = self.rng;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn unit(&mut self) -> f64 {
        (self.next_random() >> 11) as f64 / (1u64 << 53) as f64
    }

    /// Drops what it holds of these columns.
    pub(super) fn forget(&mut self, cols: &HashSet<Col>) {
        let gone = |p: &Pos| cols.contains(&(p.0.div_euclid(32), p.2.div_euclid(32)));
        self.crops.retain(|p, _| !gone(p));
        self.soils.retain(|p, _| !gone(p));
        self.generated.retain(|s, _| !cols.contains(&(s.0, s.2)));
        self.put.retain(|s| !cols.contains(&(s.0, s.2)));
    }
}

/// The column data: `crop x y z <state>` and `soil x y z <state>` lines.
pub(super) fn save(hub: &Hub, g: &mut Inner, col: Col, leaving: bool) -> Option<Vec<u8>> {
    let _ = hub;
    let inside = |p: &Pos| (p.0.div_euclid(32), p.2.div_euclid(32)) == col;
    let mut text = String::new();
    for (p, c) in g.living.crops.iter().filter(|(p, _)| inside(p)) {
        text += &format!("{} {} {} {}\n", p.0, p.1, p.2, c.to_text());
    }
    for (p, s) in g.living.soils.iter().filter(|(p, _)| inside(p)) {
        text += &format!("{} {} {} {}\n", p.0, p.1, p.2, s.to_text());
    }
    if leaving {
        g.living.crops.retain(|p, _| !inside(p));
        g.living.soils.retain(|p, _| !inside(p));
    }
    (!text.is_empty()).then(|| text.into_bytes())
}

pub(super) fn load(hub: &Hub, g: &mut Inner, col: Col, data: &[u8]) {
    let _ = (hub, col);
    for l in String::from_utf8_lossy(data).lines() {
        let mut w = l.splitn(4, ' ');
        let (Some(x), Some(y), Some(z), Some(rest)) = (w.next(), w.next(), w.next(), w.next())
        else {
            continue;
        };
        let (Ok(x), Ok(y), Ok(z)) = (x.parse(), y.parse(), z.parse()) else {
            continue;
        };
        if let Some(c) = Crop::from_text(rest) {
            g.living.crops.entry((x, y, z)).or_insert(c);
        } else if let Some(s) = Soil::from_text(rest) {
            g.living.soils.entry((x, y, z)).or_insert(s);
        }
    }
}

/// The game time now, in seconds.
/// The quarter turn a prefab stage at `at` grows with: the official draw
/// from the cell's hash (`randomInt(x, y, z, 4)`).
fn farm_turn(at: Pos) -> u8 {
    let h = crate::living::mix(crate::weather::mix3(at.0.into(), at.1.into(), at.2.into()));
    ((h & i64::MAX) % 4) as u8
}

/// Whether a spread stage has run its times (or the crop spreads no more).
fn spread_done(crop: &Crop, sp: &crate::living::SpreadStage, at: Pos) -> bool {
    let r = crate::living::random4(
        at.0.into(),
        at.1.into(),
        at.2.into(),
        crop.generation.into(),
    );
    let times = crate::living::range_int(sp.executions, r) as f32 * crop.spread_rate;
    crop.spread_rate <= 0.0 || crop.executions as f32 >= times
}

fn game_now(hub: &Hub) -> f64 {
    let (s, n) = hub.time.lock().unwrap().instant();
    s as f64 + n as f64 / 1e9
}

impl Hub {
    /// The game files prefab farming stages read their prefabs from.
    pub fn with_prefab_assets(mut self, assets: Option<std::path::PathBuf>) -> Self {
        self.prefab_assets = assets;
        self
    }

    fn farm_prefabs(&self) -> Option<&std::sync::Arc<crate::worldgen::prefabs::Store>> {
        self.farm_prefabs
            .get_or_init(|| {
                let path = self.prefab_assets.as_ref()?;
                match crate::worldgen::prefabs::Store::open(path) {
                    Ok(s) => Some(std::sync::Arc::new(s)),
                    Err(e) => {
                        tracing::warn!("prefabs for farming not opened: {e:#}");
                        None
                    }
                }
            })
            .as_ref()
    }

    pub fn with_living(mut self, table: &str) -> Self {
        let fluids = self.fluid_book.clone();
        let book = crate::living::Book::new(
            table,
            |k| self.blocks.get(&k.to_lowercase()).copied(),
            |f| fluids.id(f),
        );
        tracing::info!(
            "living world: {} blocks with a random tick, {} with farming",
            book.ticks.len(),
            book.farming.len()
        );
        self.living = std::sync::Arc::new(book);
        self
    }

    pub(super) fn cell_at(&self, g: &Inner, ground: &Ground, p: Pos) -> (i32, i32) {
        use crate::support::World;
        View {
            g,
            ground,
            hub_rules: &self.rules,
        }
        .block(p.0, p.1, p.2)
    }

    /// The default state's block of a block.
    fn base_id(&self, id: i32) -> i32 {
        self.rules
            .base(id)
            .and_then(|b| self.blocks.get(&b.key.to_lowercase()).copied())
            .unwrap_or(id)
    }

    /// The block of one of `base`'s states.
    fn state_block(&self, base: i32, state: &str) -> Option<i32> {
        if state == "default" {
            return Some(base);
        }
        self.rules
            .block(base)?
            .states
            .iter()
            .find(|(n, _)| n == state)
            .map(|(_, b)| *b)
    }

    fn farming(&self, id: i32) -> Option<&Farming> {
        self.living.farming_of(id, Some(self.base_id(id)))
    }

    fn has_crop_state(&self, id: i32) -> bool {
        self.living.crops.contains(&id) || self.living.crops.contains(&self.base_id(id))
    }

    fn has_soil_state(&self, id: i32) -> bool {
        self.living.soil.contains(&id) || self.living.soil.contains(&self.base_id(id))
    }

    /// The sky light of a cell: full above the column's highest opaque
    /// block, none under it.
    fn sky_at(&self, g: &mut Inner, ground: &Ground, (x, y, z): Pos) -> i32 {
        if y > self.top(g, ground, x, z) { 15 } else { 0 }
    }

    /// A block was set (spec 50): crop and soil state start or end with
    /// it, a section gets a block with a random tick, soil under it looks
    /// again whether something grows on it.
    pub(super) fn living_set(&self, g: &mut Inner, at: Pos, old: i32, new: i32) {
        if self.living.ticks.contains_key(&new) {
            g.living.put.insert(section_of(at.0, at.1, at.2).0);
        }
        if old == new {
            return;
        }
        if self.has_crop_state(new) {
            if !g.living.crops.contains_key(&at) {
                g.living.added.push(at);
            }
        } else {
            g.living.crops.remove(&at);
        }
        if self.has_soil_state(new) {
            if !g.living.soils.contains_key(&at) {
                g.living.added.push(at);
            }
        } else {
            g.living.soils.remove(&at);
        }
        let below = (at.0, at.1 - 1, at.2);
        if let Some(s) = g.living.soils.get_mut(&below) {
            s.next = Some(f64::MIN);
        }
    }

    /// Whether a generated or changed section may hold blocks with a
    /// random tick.
    fn section_ticks(&self, g: &mut Inner, ground: &Ground, sec: Pos) -> bool {
        if g.living.put.contains(&sec) {
            return true;
        }
        if let Some(&t) = g.living.generated.get(&sec) {
            return t;
        }
        let t = match ground {
            Some((_, Some(gn))) => gn
                .section_palette(sec.0, sec.1, sec.2)
                .iter()
                .any(|b| self.living.ticks.contains_key(b)),
            Some((layers, None)) => layers
                .iter()
                .skip((sec.1 * 32).max(0) as usize)
                .take(32)
                .any(|b| self.living.ticks.contains_key(b)),
            None => false,
        };
        g.living.generated.insert(sec, t);
        t
    }

    /// One tick of the living world: random block ticks in every section
    /// of the columns players have, then the crops and soil whose time
    /// came.
    pub(super) fn living_step(&self, g: &mut Inner, ground: &Ground, out: &mut Outgoing) {
        if self.living.ticks.is_empty() && self.living.farming.is_empty() {
            return;
        }
        let sun = self.time.lock().unwrap().sunlight_factor();
        let mut cols: Vec<(i32, i32)> = g.fluid.loaded.iter().copied().collect();
        cols.sort_unstable();
        let real = match ground {
            Some((_, Some(gn))) if crate::terrain::real().is_some() => Some(gn.seed),
            _ => None,
        };
        if !self.living.ticks.is_empty() {
            for (cx, cz) in cols {
                if real.is_some_and(|seed| !crate::terrain::resident(seed, cx, cz)) {
                    continue;
                }
                for cy in 0..COLUMN_SECTIONS {
                    let sec = (cx, cy, cz);
                    if !self.section_ticks(g, ground, sec) {
                        continue;
                    }
                    let mut cells = [0usize; 1 + crate::living::RANDOM_PER_TICK];
                    cells[0] = crate::living::stable_cell(g.tick, sec);
                    for c in cells.iter_mut().skip(1) {
                        *c = (g.living.next_random() % crate::living::VOLUME as u64) as usize;
                    }
                    for i in cells {
                        let p = block_of(sec, i as i32);
                        let (id, _) = self.cell_at(g, ground, p);
                        if id == 0 {
                            continue;
                        }
                        if let Some(proc) = self.living.ticks.get(&id) {
                            g.living.runs += 1;
                            self.random_tick(g, ground, p, id, proc, sun, out);
                        }
                    }
                }
            }
        }
        self.farming_step(g, ground, sun, out);
    }

    #[allow(clippy::too_many_arguments)]
    fn random_tick(
        &self,
        g: &mut Inner,
        ground: &Ground,
        (x, y, z): Pos,
        id: i32,
        proc: &Procedure,
        sun: f64,
        out: &mut Outgoing,
    ) {
        let quiet = How {
            quiet: true,
            ..Default::default()
        };
        match proc {
            Procedure::Spread {
                dirs,
                min_y,
                max_y,
                targets,
                empty_above_target,
                fluids,
                light,
                revert,
            } => {
                let above = (x, y + 1, z);
                if let Some(rv) = *revert {
                    let (a, _) = self.cell_at(g, ground, above);
                    let covers = self
                        .rules
                        .block(a)
                        .is_some_and(|b| b.solid && b.opacity == crate::light::SOLID && b.cube);
                    let (f, _) = g.fluid.at(ground, above.0, above.1, above.2);
                    let drowned = f != 0 && fluids.as_ref().is_some_and(|l| !l.contains(&f));
                    if covers || drowned {
                        self.change(g, ground, (x, y, z), rv, 0, quiet, out);
                        return;
                    }
                }
                let level = (f64::from(self.sky_at(g, ground, above)) * sun) as i32;
                if level < *light {
                    return;
                }
                for dy in *min_y..=*max_y {
                    for d in dirs {
                        let t = (x + d[0], y + d[1] + dy, z + d[2]);
                        let (tid, _) = self.cell_at(g, ground, t);
                        if !targets.contains(&tid) {
                            continue;
                        }
                        let over = (t.0, t.1 + 1, t.2);
                        if *empty_above_target {
                            let (o, _) = self.cell_at(g, ground, over);
                            if o != 0 && !self.rules.block(o).is_some_and(|b| b.empty) {
                                continue;
                            }
                        }
                        if let Some(list) = fluids {
                            let (f, _) = g.fluid.at(ground, over.0, over.1, over.2);
                            if f != 0 && !list.contains(&f) {
                                continue;
                            }
                        }
                        self.change(g, ground, t, id, 0, quiet, out);
                    }
                }
            }
            Procedure::Change(to) => {
                self.change(g, ground, (x, y, z), *to, 0, quiet, out);
            }
            Procedure::Place {
                offset,
                rules,
                empty_target,
            } => {
                let state = self.rules.state_of(id).to_owned();
                let Some((_, list)) = rules.iter().find(|(s, _)| *s == state) else {
                    return;
                };
                let total: f64 = list.iter().map(|(_, w)| w).sum();
                if list.is_empty() || total <= 0.0 {
                    return;
                }
                let mut pick = g.living.unit() * total;
                let mut put = list[list.len() - 1].0;
                for (b, w) in list {
                    pick -= w;
                    if pick <= 0.0 {
                        put = *b;
                        break;
                    }
                }
                let t = (x + offset[0], y + offset[1], z + offset[2]);
                let (tid, _) = self.cell_at(g, ground, t);
                if list.iter().any(|(b, _)| *b == tid) {
                    return;
                }
                if *empty_target && tid != 0 && !self.rules.block(tid).is_some_and(|b| b.empty) {
                    return;
                }
                self.change(g, ground, t, put, 0, How::default(), out);
            }
        }
    }

    fn farming_step(&self, g: &mut Inner, ground: &Ground, sun: f64, out: &mut Outgoing) {
        if g.living.added.is_empty() && g.living.crops.is_empty() && g.living.soils.is_empty() {
            return;
        }
        let now = game_now(self);
        let added = std::mem::take(&mut g.living.added);
        for at in added {
            let (id, _) = self.cell_at(g, ground, at);
            if self.has_soil_state(id) && !g.living.soils.contains_key(&at) {
                self.soil_added(g, at, id, now);
            }
            if self.has_crop_state(id) && !g.living.crops.contains_key(&at) {
                self.crop_added(g, ground, at, id, now, sun, out);
            }
        }
        let loaded = |g: &Inner, p: &Pos| {
            g.fluid
                .loaded
                .contains(&(p.0.div_euclid(32), p.2.div_euclid(32)))
        };
        let soils: Vec<Pos> = g
            .living
            .soils
            .iter()
            .filter(|(p, s)| s.next.is_some_and(|t| t <= now) && loaded(g, p))
            .map(|(p, _)| *p)
            .collect();
        for at in soils {
            self.tick_soil(g, ground, at, now, out);
        }
        let crops: Vec<Pos> = g
            .living
            .crops
            .iter()
            .filter(|(p, c)| c.next <= now && loaded(g, p))
            .map(|(p, _)| *p)
            .collect();
        for at in crops {
            self.tick_crop(g, ground, at, now, sun, false, out);
        }
    }

    fn soil_added(&self, g: &mut Inner, at: Pos, id: i32, now: f64) {
        let mut s = Soil::default();
        if let Some(((min, max), _)) = self.farming(id).and_then(|f| f.soil) {
            let life = min + (max - min) * g.living.unit();
            let t = now.floor() as i64 + life.round() as i64;
            s.decay = Some(t);
            s.next = Some(t as f64);
        }
        g.living.soils.insert(at, s);
    }

    /// A tilled soil's tick: it turns back when nothing was planted on it
    /// for its lifetime, and shows whether it is fertilized and watered.
    fn tick_soil(&self, g: &mut Inner, ground: &Ground, at: Pos, now: f64, out: &mut Outgoing) {
        let (id, rot) = self.cell_at(g, ground, at);
        let Some(f) = self.farming(id) else {
            g.living.soils.remove(&at);
            return;
        };
        let soil_cfg = f.soil;
        let (above, _) = self.cell_at(g, ground, (at.0, at.1 + 1, at.2));
        let has_crop = self.living.grows(above, Some(self.base_id(above)));
        let now_s = now.floor() as i64;
        let unit = g.living.unit();
        let Some(s) = g.living.soils.get_mut(&at) else {
            return;
        };
        s.next = None;
        if s.planted && !has_crop {
            if let Some(((min, max), _)) = soil_cfg {
                let t = now_s + (min + (max - min) * unit).round() as i64;
                s.decay = Some(t);
                s.next = Some(t as f64);
            }
        } else if !s.planted && !has_crop {
            if s.decay.is_none_or(|t| t <= now_s) {
                if let Some((_, Some(to))) = soil_cfg {
                    let how = How {
                        quiet: true,
                        ..Default::default()
                    };
                    self.change(g, ground, at, to, rot, how, out);
                }
                return;
            }
            s.next = s.decay.map(|t| t as f64);
        } else {
            s.decay = None;
        }
        if s.watered_until.is_some_and(|t| t <= now_s) {
            s.watered_until = None;
        }
        if let Some(t) = s.watered_until {
            s.next = Some(s.next.map_or(t as f64, |n| n.min(t as f64)));
        }
        s.planted = has_crop;
        let state = s.state(now_s);
        let base = self.base_id(id);
        if let Some(to) = self.state_block(base, state)
            && to != id
        {
            let how = How {
                quiet: true,
                ..Default::default()
            };
            self.change(g, ground, at, to, rot, how, out);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn crop_added(
        &self,
        g: &mut Inner,
        ground: &Ground,
        at: Pos,
        id: i32,
        now: f64,
        sun: f64,
        out: &mut Outgoing,
    ) {
        let Some(f) = self.farming(id).cloned() else {
            return;
        };
        let set = f.start.clone().unwrap_or_else(|| "Default".into());
        let mut crop = Crop {
            farm_block: None,
            spread_rate: g.living.rates.remove(&at).unwrap_or(1.0),
            executions: 0,
            set: set.clone(),
            progress: 0.0,
            last: now.floor() as i64,
            generation: 0,
            next: now,
        };
        let base = self.base_id(id);
        let mut apply_first = None;
        if let Some(stages) = f.sets.get(&set).filter(|s| !s.is_empty()) {
            let mut found = false;
            for (i, st) in stages.iter().enumerate() {
                let shows = match &st.show {
                    Show::State(s) => self.state_block(base, s) == Some(id),
                    Show::Block(b) => *b == id,
                    Show::Prefab(_) | Show::Spread(_) | Show::Other => false,
                };
                if shows {
                    crop.progress = i as f32;
                    found = true;
                }
            }
            if !found {
                apply_first = Some(stages[0].clone());
            }
        }
        g.living.crops.insert(at, crop);
        if let Some(st) = apply_first {
            self.apply_stage(g, ground, at, &st, None, out);
        }
        self.tick_crop(g, ground, at, now, sun, true, out);
    }

    /// Shows a stage: the crop's block becomes the stage's state or block,
    /// and the stage's sound plays.
    fn apply_stage(
        &self,
        g: &mut Inner,
        ground: &Ground,
        at: Pos,
        st: &Stage,
        prev: Option<&Stage>,
        out: &mut Outgoing,
    ) {
        let prev_prefab = prev.and_then(|p| match &p.show {
            Show::Prefab(pp) => Some(pp.as_ref()),
            _ => None,
        });
        if let Show::Prefab(p) = &st.show {
            // Prefab after prefab: no sound (the official stage only plays
            // it when it is the first one).
            if prev_prefab.is_none() {
                self.stage_sound(g, at, st, out);
            }
            self.grow_prefab(g, ground, at, p, prev_prefab, out);
            return;
        }
        self.stage_sound(g, at, st, out);
        if let Show::Spread(sp) = &st.show {
            self.spread(g, ground, at, sp, out);
            return;
        }
        let (id, rot) = self.cell_at(g, ground, at);
        let to = match &st.show {
            Show::State(s) => self.state_block(self.base_id(id), s),
            Show::Block(b) => Some(*b),
            Show::Prefab(_) | Show::Spread(_) | Show::Other => None,
        };
        if let Some(to) = to
            && to != id
        {
            let how = How {
                quiet: true,
                ..Default::default()
            };
            self.change(g, ground, at, to, rot, how, out);
        }
    }

    fn stage_sound(&self, g: &mut Inner, at: Pos, st: &Stage, out: &mut Outgoing) {
        if let Some(sound) = &st.sound {
            let i = self.rules.sound_index(sound);
            if i > 0 {
                let c = [at.0 as f64 + 0.5, at.1 as f64 + 0.5, at.2 as f64 + 0.5];
                self.sound_near(g, i, c, out);
            }
        }
    }

    /// The prefab a stage grows at `at` for the crop's `generation`, its
    /// cells turned and mapped to block ids: (dx, dy, dz) from the crop,
    /// block, rotation, filler.
    fn stage_prefab(
        &self,
        p: &crate::living::PrefabStage,
        at: Pos,
        generation: i32,
    ) -> Option<Vec<((i32, i32, i32), i32, i32, u16)>> {
        let store = self.farm_prefabs()?;
        let r = crate::living::random4(at.0.into(), at.1.into(), at.2.into(), generation.into());
        let sum: f64 = p.prefabs.iter().map(|(_, w)| w).sum();
        let mut left = r.min(0.99999) * sum;
        let (path, _) = p.prefabs.iter().find(|(_, w)| {
            left -= w;
            left <= 9.99999999995449e-6
        })?;
        let prefab = match store.get(path) {
            Ok(pf) => pf,
            Err(e) => {
                tracing::warn!("farming prefab {path}: {e:#}");
                return None;
            }
        };
        let turn = crate::worldgen::prefabs::Turn(farm_turn(at));
        Some(
            prefab
                .cells
                .iter()
                .filter(|(_, _, _, c)| c.block != 0)
                .filter_map(|&(x, y, z, c)| {
                    let name = crate::worldgen::blocks::block_name(c.block);
                    let id = *self.blocks.get(&name.to_lowercase())?;
                    Some((
                        (turn.x(x, z), y, turn.z(x, z)),
                        id,
                        i32::from(turn.block(c.rotation)),
                        turn.filler(c.filler),
                    ))
                })
                .collect(),
        )
    }

    /// Whether a prefab stage may put a block where `world` is: an empty
    /// one, or one carrying a tag it may replace.
    fn farm_replaces(&self, p: &crate::living::PrefabStage, world: i32) -> bool {
        world == 0
            || self.rules.block(world).is_some_and(|b| b.empty)
            || p.replace_tags.iter().any(|t| {
                self.living
                    .mask_tags
                    .get(t)
                    .is_some_and(|set| set.contains(&world))
            })
    }

    /// A `Spread` farming stage runs once (spec 50): each behaviour puts
    /// one of its blocks at a place drawn around the crop, the block's
    /// spread rate the crop's less the decay.
    fn spread(
        &self,
        g: &mut Inner,
        ground: &Ground,
        at: Pos,
        sp: &crate::living::SpreadStage,
        out: &mut Outgoing,
    ) {
        let Some(mut crop) = g.living.crops.get(&at).cloned() else {
            return;
        };
        let generation = i64::from(crop.generation);
        let r = crate::living::random4(at.0.into(), at.1.into(), at.2.into(), generation);
        let times = (crate::living::range_int(sp.executions, r) as f32 * crop.spread_rate).floor();
        if crop.spread_rate <= 0.0 || crop.executions as f32 >= times {
            return;
        }
        for (i, b) in sp.behaviours.iter().enumerate() {
            let r = crate::living::random4(
                i as i64 | generation << 32,
                at.0.into(),
                at.1.into(),
                at.2.into(),
            );
            let decay = crate::living::range_int(sp.decay, r) as f32 / 100.0;
            self.spread_one(g, ground, at, b, crop.spread_rate - decay, out);
        }
        crop.executions += 1;
        g.living.crops.insert(at, crop);
    }

    /// One `Directional` behaviour: up to 100 tries at a place drawn
    /// around `at` until one is empty, meets the conditions and holds the
    /// block there.
    fn spread_one(
        &self,
        g: &mut Inner,
        ground: &Ground,
        at: Pos,
        b: &crate::living::Directional,
        rate: f32,
        out: &mut Outgoing,
    ) {
        use rand::Rng;
        let mut rng = rand::thread_rng();
        let sum: f64 = b.blocks.iter().map(|(_, w)| w).sum();
        let mut left = rng.r#gen::<f64>().min(0.99999) * sum;
        let Some(&(block, _)) = b.blocks.iter().find(|(_, w)| {
            left -= w;
            left <= 9.99999999995449e-6
        }) else {
            return;
        };
        for _ in 0..100 {
            let (mut dx, mut dz) = (0, 0);
            if let Some(h) = b.horizontal {
                let angle = std::f64::consts::TAU * rng.r#gen::<f32>() as f64;
                let radius = crate::living::range_int(h, rng.r#gen::<f32>() as f64) as f64;
                dx = (radius * angle.cos()).round() as i32;
                dz = (radius * angle.sin()).round() as i32;
            }
            let (x, z) = (at.0 + dx, at.2 + dz);
            let y = match b.vertical {
                Some(v) => {
                    let dir = match b.direction {
                        0 => {
                            if rng.r#gen::<bool>() {
                                1
                            } else {
                                -1
                            }
                        }
                        d => d,
                    };
                    at.1 + crate::living::range_int(v, rng.r#gen::<f32>() as f64) * dir
                }
                None => self.top(g, ground, x, z) + 1,
            };
            let p = (x, y, z);
            if self.cell_at(g, ground, p).0 != 0 || !self.spread_conditions(g, ground, p, b) {
                continue;
            }
            // Put, and kept only if it holds there.
            let how = How {
                quiet: true,
                ..Default::default()
            };
            if self.change(g, ground, p, block, 0, how, out).is_none() {
                continue;
            }
            let holds = !matches!(
                self.rules.check(
                    &super::View {
                        g,
                        ground,
                        hub_rules: &self.rules,
                    },
                    x,
                    y,
                    z,
                ),
                crate::support::Found::Unsupported
            );
            if !holds {
                self.change(g, ground, p, 0, 0, how, out);
                continue;
            }
            tracing::debug!("farming: spread from {at:?} to {p:?} (rate {rate})");
            g.living.rates.insert(p, rate);
            if let Some(c) = g.living.crops.get_mut(&p) {
                c.spread_rate = rate;
            }
            return;
        }
    }

    /// Whether a place meets a behaviour's neighbour tag conditions.
    fn spread_conditions(
        &self,
        g: &Inner,
        ground: &Ground,
        (x, y, z): Pos,
        b: &crate::living::Directional,
    ) -> bool {
        if y <= 0 {
            return b.conditions.is_empty();
        }
        b.conditions.iter().all(|c| {
            let Some(set) = self.living.patterns.get(&c.pattern) else {
                return false;
            };
            let has = |p: Pos| set.contains(&self.cell_at(g, ground, p).0);
            match c.at {
                0 => {
                    let n = [(x - 1, y, z), (x + 1, y, z), (x, y, z - 1), (x, y, z + 1)]
                        .into_iter()
                        .filter(|p| has(*p))
                        .count() as i32;
                    (c.support.0..=c.support.1).contains(&n)
                }
                d => has((x, y + d, z)),
            }
        })
    }

    /// A `Prefab` farming stage (spec 50): the crop grows into the stage's
    /// prefab, turned by the crop's cell. The first one is placed when
    /// nothing in the way stops it; a later one only when the earlier
    /// prefab is still whole, and then it replaces it, cell by cell.
    fn grow_prefab(
        &self,
        g: &mut Inner,
        ground: &Ground,
        at: Pos,
        p: &crate::living::PrefabStage,
        prev: Option<&crate::living::PrefabStage>,
        out: &mut Outgoing,
    ) {
        let Some(mut crop) = g.living.crops.get(&at).cloned() else {
            return;
        };
        let Some(new) = self.stage_prefab(p, at, crop.generation) else {
            return;
        };
        let tolerated = |dy: i32| dy <= p.below || dy >= p.above;
        let world_at = |g: &Inner, d: (i32, i32, i32)| {
            self.cell_at(g, ground, (at.0 + d.0, at.1 + d.1, at.2 + d.2))
        };
        let empty = |b: i32| b == 0 || self.rules.block(b).is_some_and(|x| x.empty);
        let obstructs = |b: i32, world: i32| !empty(b) && !self.farm_replaces(p, world);
        // The block the crop follows from now on: the one it was.
        if crop.farm_block.is_none() {
            crop.farm_block = Some(self.cell_at(g, ground, at).0);
        }
        let how = How {
            quiet: true,
            ..Default::default()
        };
        let mut sets: Vec<(Pos, i32, i32)> = Vec::new();
        match prev {
            None => {
                let clear = new
                    .iter()
                    .all(|&(d, b, _, _)| tolerated(d.1) || !obstructs(b, world_at(g, d).0));
                if !clear {
                    tracing::debug!("farming: the prefab at {at:?} is in the way of something");
                    return;
                }
                for &(d, b, rot, filler) in &new {
                    if filler != 0 || !self.farm_replaces(p, world_at(g, d).0) {
                        continue;
                    }
                    sets.push(((at.0 + d.0, at.1 + d.1, at.2 + d.2), b, rot));
                }
            }
            Some(pp) => {
                let Some(old) = self.stage_prefab(pp, at, crop.generation - 1) else {
                    return;
                };
                let old_tolerated = |dy: i32| dy <= pp.below || dy >= pp.above;
                let whole = old.iter().all(|&(d, b, rot, filler)| {
                    filler != 0 || empty(b) || old_tolerated(d.1) || world_at(g, d) == (b, rot)
                });
                if !whole {
                    tracing::debug!("farming: the prefab at {at:?} is no longer whole");
                    return;
                }
                let old_at: HashMap<(i32, i32, i32), i32> =
                    old.iter().map(|&(d, b, _, _)| (d, b)).collect();
                let new_at: HashMap<(i32, i32, i32), (i32, i32, u16)> =
                    new.iter().map(|&(d, b, r, f)| (d, (b, r, f))).collect();
                let clear = new.iter().all(|&(d, b, _, _)| {
                    let world = world_at(g, d).0;
                    tolerated(d.1) || old_at.get(&d) == Some(&world) || !obstructs(b, world)
                });
                if !clear {
                    return;
                }
                let mut cells: Vec<(i32, i32, i32)> =
                    old_at.keys().chain(new_at.keys()).copied().collect();
                cells.sort();
                cells.dedup();
                for d in cells {
                    let world = world_at(g, d).0;
                    let was = old_at.get(&d).copied().unwrap_or(0);
                    let pos = (at.0 + d.0, at.1 + d.1, at.2 + d.2);
                    match new_at.get(&d) {
                        Some(&(b, rot, filler)) => {
                            if filler != 0 {
                                continue;
                            }
                            if was == 0 && !self.farm_replaces(p, world) {
                                continue;
                            }
                            if was != 0 && was != world && !self.farm_replaces(p, world) {
                                continue;
                            }
                            sets.push((pos, b, rot));
                        }
                        None => {
                            if was != 0 && world == was {
                                sets.push((pos, 0, 0));
                            }
                        }
                    }
                }
            }
        }
        tracing::debug!(
            "farming: the crop at {at:?} grows a prefab ({} cells)",
            sets.len()
        );
        for (pos, b, rot) in sets {
            self.change(g, ground, pos, b, rot, how, out);
        }
        // The crop's own cell may have changed block: it grows on.
        g.living.crops.insert(at, crop);
    }

    /// How much faster a crop grows now: the product of its modifiers.
    #[allow(clippy::too_many_arguments)]
    fn growth(
        &self,
        g: &mut Inner,
        ground: &Ground,
        at: Pos,
        f: &Farming,
        sun: f64,
        first: bool,
        now_s: i64,
    ) -> f64 {
        let below = (at.0, at.1 - 1, at.2);
        let mut m = 1.0;
        for name in &f.modifiers {
            match self.living.modifiers.get(name) {
                Some(Modifier::Fertilizer(k)) => {
                    if g.living.soils.get(&below).is_some_and(|s| s.fertilized) {
                        m *= k;
                    }
                }
                Some(Modifier::Water {
                    factor,
                    fluids,
                    weathers,
                }) => {
                    let has_soil = g.living.soils.contains_key(&below);
                    let water = has_soil
                        && [(-1, 0), (1, 0), (0, -1), (0, 1)].iter().any(|(dx, dz)| {
                            let (fl, level) =
                                g.fluid.at(ground, below.0 + dx, below.1, below.2 + dz);
                            level > 0 && fluids.contains(&fl)
                        });
                    // Rain: one of the modifier's weathers over the crop,
                    // with nothing opaque above it.
                    let raining = !weathers.is_empty() && {
                        let w = self.weather_at(g, ground, at.0, at.1, at.2);
                        let name = self.weather_book.name_of(w).unwrap_or("");
                        weathers.iter().any(|k| k.eq_ignore_ascii_case(name))
                            && self.sky_at(g, ground, at) == 15
                    };
                    let mut active = water || raining;
                    if let Some(s) = g.living.soils.get_mut(&below) {
                        if s.external_water != active {
                            s.external_water = active;
                            s.next = Some(f64::MIN);
                        }
                        match s.watered_until {
                            Some(t) if now_s > t => s.watered_until = None,
                            Some(_) => active = true,
                            None => {}
                        }
                    }
                    if active {
                        m *= factor;
                    }
                }
                Some(Modifier::Light {
                    factor,
                    artificial,
                    sun: range,
                    both,
                }) => {
                    let day = sun * f64::from(self.sky_at(g, ground, at));
                    let sun_ok = range.0 <= day && day <= range.1;
                    // Block light is not worked out per cell yet: none.
                    let art_ok = artificial.iter().all(|(lo, hi)| *lo <= 0.0 && 0.0 <= *hi);
                    let (active, only_sun) = if *both {
                        (sun_ok && art_ok, false)
                    } else if sun_ok {
                        (true, true)
                    } else {
                        (art_ok, false)
                    };
                    if active {
                        m *= if only_sun && first {
                            factor * FIRST_SUN
                        } else {
                            *factor
                        };
                    }
                }
                None => {}
            }
        }
        m
    }

    /// A crop's growth check: the game time since its last check moves it
    /// on, stage by stage; its next check is when the current stage ends
    /// at the pace of this check.
    #[allow(clippy::too_many_arguments)]
    fn tick_crop(
        &self,
        g: &mut Inner,
        ground: &Ground,
        at: Pos,
        now: f64,
        sun: f64,
        first: bool,
        out: &mut Outgoing,
    ) {
        let Some(mut crop) = g.living.crops.get(&at).cloned() else {
            return;
        };
        // A sapling grown into a tree follows the sapling's settings.
        let id = crop
            .farm_block
            .unwrap_or_else(|| self.cell_at(g, ground, at).0);
        let Some(f) = self.farming(id).cloned() else {
            g.living.crops.remove(&at);
            return;
        };
        let stages = match f.sets.get(&crop.set) {
            Some(s) => s.clone(),
            None => {
                let Some(start) = f.start.clone() else { return };
                crop.set = start;
                match f.sets.get(&crop.set) {
                    Some(s) => s.clone(),
                    None => return,
                }
            }
        };
        let now_s = now.floor() as i64;
        let mut stage = crop.progress.floor() as i64;
        if stage < 0 {
            stage = 0;
            crop.progress = 0.0;
        }
        if stage as usize >= stages.len() {
            g.living.crops.remove(&at);
            return;
        }
        let mut elapsed = now_s - crop.last;
        let mut done = false;
        while (stage as usize) < stages.len() {
            let st = &stages[stage as usize];
            // A spread stage that has run its times ends the crop.
            if let Show::Spread(sp) = &st.show
                && spread_done(&crop, sp, at)
            {
                done = true;
                break;
            }
            let Some((min, max)) = st.duration else {
                // The last stage: the crop has grown.
                done = true;
                break;
            };
            let r = crate::living::random4(
                i64::from(crop.generation),
                at.0 as i64,
                at.1 as i64,
                at.2 as i64,
            );
            let base = min + (max - min) * r;
            let left = (base * (1.0 - f64::from(crop.progress).rem_euclid(1.0))).round();
            let mult = self.growth(g, ground, at, &f, sun, first, now_s);
            let left = (left / mult).round() as i64;
            if elapsed < left {
                crop.progress += (elapsed as f64 / (base / mult)) as f32;
                // The next check is when the stage would end at today's
                // pace: a modifier that comes or goes later counts from
                // that check on (as on the official server).
                crop.next = now + (left - elapsed) as f64;
                break;
            }
            elapsed -= left;
            stage += 1;
            crop.progress = stage as f32;
            crop.generation += 1;
            // Past a last spread stage: it runs again, until it has run its
            // times.
            if stage as usize == stages.len()
                && matches!(stages[stage as usize - 1].show, Show::Spread(_))
            {
                stage -= 1;
                crop.progress = stage as f32;
                let st = stages[stage as usize].clone();
                g.living.crops.insert(at, crop.clone());
                self.apply_stage(g, ground, at, &st, Some(&st), out);
                match g.living.crops.get(&at) {
                    Some(c) => crop = c.clone(),
                    None => return,
                }
                continue;
            }
            if (stage as usize) < stages.len() {
                crop.executions = 0;
                let st = stages[stage as usize].clone();
                let prev = stages[stage as usize - 1].clone();
                g.living.crops.insert(at, crop.clone());
                self.apply_stage(g, ground, at, &st, Some(&prev), out);
                match g.living.crops.get(&at) {
                    Some(c) => crop = c.clone(),
                    None => return,
                }
                // A prefab stage starts afresh: time left over is dropped.
                if matches!(st.show, Show::Prefab(_)) {
                    elapsed = 0;
                }
            } else {
                done = true;
            }
        }
        if done {
            g.living.crops.remove(&at);
            return;
        }
        crop.last = now_s;
        g.living.crops.insert(at, crop);
    }

    /// A grown crop was harvested and its block stays (the harvest shows
    /// the first stage of its set after harvest): its growth starts again
    /// in that set.
    pub(super) fn restart_crop(&self, g: &mut Inner, at: Pos, block: i32) {
        let Some(set) = self.farming(block).and_then(|f| f.after_harvest.clone()) else {
            return;
        };
        let now = game_now(self);
        let generation = g.living.crops.get(&at).map_or(0, |c| c.generation) + 1;
        g.living.crops.insert(
            at,
            Crop {
                farm_block: g.living.crops.get(&at).and_then(|c| c.farm_block),
                spread_rate: g.living.crops.get(&at).map_or(1.0, |c| c.spread_rate),
                executions: 0,
                set,
                progress: 0.0,
                last: now.floor() as i64,
                generation,
                next: now,
            },
        );
    }

    /// Fertilizer on soil (or on a crop, the soil under it): its crops
    /// grow faster. False when there is no tilled soil there.
    pub(super) fn fertilize(&self, g: &mut Inner, ground: &Ground, at: Pos) -> bool {
        let Some(soil) = self.soil_for(g, ground, at) else {
            return false;
        };
        if let Some(s) = g.living.soils.get_mut(&soil) {
            s.fertilized = true;
            s.next = Some(f64::MIN);
        }
        if let Some(c) = g.living.crops.get_mut(&(soil.0, soil.1 + 1, soil.2)) {
            c.next = f64::MIN;
        }
        true
    }

    /// A watering can on soil (or a crop on it): watered for `seconds` of
    /// game time. False when there is no tilled soil there.
    pub(super) fn water(&self, g: &mut Inner, ground: &Ground, at: Pos, seconds: i64) -> bool {
        let Some(soil) = self.soil_for(g, ground, at) else {
            return false;
        };
        let until = game_now(self).floor() as i64 + seconds;
        if let Some(s) = g.living.soils.get_mut(&soil) {
            s.watered_until = Some(until);
            s.next = Some(f64::MIN);
        }
        if let Some(c) = g.living.crops.get_mut(&(soil.0, soil.1 + 1, soil.2)) {
            c.next = f64::MIN;
        }
        true
    }

    /// The tilled soil at `at` or under it, its state started if needed.
    fn soil_for(&self, g: &mut Inner, ground: &Ground, at: Pos) -> Option<Pos> {
        for p in [at, (at.0, at.1 - 1, at.2)] {
            let (id, _) = self.cell_at(g, ground, p);
            if self.has_soil_state(id) {
                if !g.living.soils.contains_key(&p) {
                    self.soil_added(g, p, id, game_now(self));
                }
                return Some(p);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn soil_and_crop_hub() -> Hub {
        let blocks: HashMap<String, i32> = [
            ("soil_grass", 1),
            ("soil_dirt", 2),
            ("rock_stone", 3),
            ("soil_dirt_tilled", 4),
            ("crop", 5),
            ("soil_mud_dry", 7),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect();
        let table = "R Soil_Grass {\"Type\":\"SpreadTo\",\"AllowedAboveFluids\":[\"Empty\"],\"SpreadDirections\":[{\"X\":1,\"Z\":0},{\"X\":-1,\"Z\":0}],\"MinY\":-1,\"MaxY\":1,\"RevertBlock\":\"Soil_Dirt\",\"AllowedTag\":\"Spreadable=Grass\",\"RequiredLightLevel\":0}\nRT Soil_Grass Soil_Dirt\nF Soil_Dirt_Tilled {\"SoilConfig\":{\"Lifetime\":{\"Min\":100,\"Max\":100},\"TargetBlock\":\"Soil_Mud_Dry\"}}\nE Soil_Dirt_Tilled TilledSoil\nF Crop {\"Stages\":{\"Default\":[{\"Duration\":{\"Min\":60,\"Max\":60},\"Type\":\"BlockType\",\"Block\":\"Crop\"},{\"Type\":\"BlockType\",\"Block\":\"Rock_Stone\"}]},\"StartingStageSet\":\"Default\"}\nE Crop FarmingBlock\n";
        let mut stone = crate::support::Block::default();
        stone.key = "Rock_Stone".into();
        stone.solid = true;
        stone.cube = true;
        stone.opacity = crate::light::SOLID;
        let mut list = vec![None; 8];
        list[3] = Some(stone);
        let hub = Hub::new(blocks)
            .with_rules(crate::support::Rules::of_blocks(list))
            .with_living(table);
        hub.set_ground(vec![3, 3, 3], None);
        hub
    }

    fn step(hub: &Hub) {
        hub.world_step(|hub, g, ground, out| {
            hub.living_step(g, ground, out);
            g.tick += 1;
        });
    }

    #[test]
    fn covered_grass_turns_to_dirt_and_open_grass_spreads() {
        let hub = soil_and_crop_hub();
        {
            let mut g = hub.inner.lock().unwrap();
            g.fluid.loaded.insert((0, 0));
        }
        hub.set_block(5, 3, 5, 1).unwrap();
        hub.set_block(5, 4, 5, 3).unwrap();
        hub.set_block(10, 3, 10, 1).unwrap();
        hub.set_block(11, 3, 10, 2).unwrap();
        // Every cell is ticked once in turn within a section's volume of
        // ticks.
        for _ in 0..crate::living::VOLUME {
            step(&hub);
        }
        assert_eq!(hub.block_at(5, 3, 5), Some(2), "covered grass reverts");
        assert_eq!(hub.block_at(11, 3, 10), Some(1), "dirt next to grass turns");
        assert!(hub.inner.lock().unwrap().living.runs >= 2);
    }

    #[test]
    fn a_crop_on_soil_grows_and_untended_soil_dries_out() {
        let hub = soil_and_crop_hub();
        {
            let mut g = hub.inner.lock().unwrap();
            g.fluid.loaded.insert((0, 0));
        }
        hub.set_block(1, 3, 1, 4).unwrap();
        hub.set_block(1, 4, 1, 5).unwrap();
        hub.set_block(3, 3, 3, 4).unwrap();
        step(&hub);
        {
            let g = hub.inner.lock().unwrap();
            assert!(g.living.crops.contains_key(&(1, 4, 1)));
            assert!(g.living.soils.contains_key(&(3, 3, 3)));
        }
        // Two hours of game time later the crop is in its last stage and
        // the bare soil has turned back.
        {
            let mut t = hub.time.lock().unwrap();
            let (s, n) = t.instant();
            *t = crate::worldtime::WorldTime::at(s + 7200, n);
        }
        step(&hub);
        step(&hub);
        assert_eq!(hub.block_at(1, 4, 1), Some(3), "the crop grew");
        assert!(
            !hub.inner
                .lock()
                .unwrap()
                .living
                .crops
                .contains_key(&(1, 4, 1))
        );
        assert_eq!(hub.block_at(3, 3, 3), Some(7), "the soil dried out");
    }

    #[test]
    fn prefab_stages_turn_and_pick_as_the_official_hashes_do() {
        // Worked out with the official hash in the JVM.
        assert_eq!(
            [(304, 121, 300), (-7, 64, 12), (1000, 70, -2000)].map(farm_turn),
            [0, 2, 1]
        );
        let r = |n: i64| crate::living::random4(304, 121, 300, n);
        assert!((r(1) - 0.7699850180116448).abs() < 1e-12);
        assert!((r(2) - 0.3485628546561494).abs() < 1e-12);
    }

    #[test]
    fn rain_waters_an_open_crop() {
        let blocks: HashMap<String, i32> = [("soil_dirt_tilled", 4), ("crop", 5)]
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect();
        let table = "F Soil_Dirt_Tilled {\"SoilConfig\":{\"Lifetime\":{\"Min\":100,\"Max\":100}}}\nE Soil_Dirt_Tilled TilledSoil\nF Crop {\"Stages\":{\"Default\":[{\"Duration\":{\"Min\":60,\"Max\":60},\"Type\":\"BlockType\",\"Block\":\"Crop\"}]},\"StartingStageSet\":\"Default\",\"ActiveGrowthModifiers\":[\"Water\"]}\nE Crop FarmingBlock\nM Water {\"Type\":\"Water\",\"Modifier\":2.5,\"Fluids\":[],\"Weathers\":[\"Zone1_Rain\"]}\n";
        // The crop lets the sky through, as plants do.
        let mut crop = crate::support::Block::default();
        crop.key = "Crop".into();
        crop.transparent = true;
        let mut list = vec![None; 8];
        list[5] = Some(crop);
        let hub = Hub::new(blocks)
            .with_rules(crate::support::Rules::of_blocks(list))
            .with_living(table)
            .with_weather("U 0\nW 0 Unknown\nW 7 Zone1_Rain\n", 1);
        hub.set_ground(vec![3, 3, 3], None);
        {
            let mut g = hub.inner.lock().unwrap();
            g.fluid.loaded.insert((0, 0));
        }
        hub.set_block(1, 3, 1, 4).unwrap();
        hub.set_block(1, 4, 1, 5).unwrap();
        let wet = |hub: &Hub| hub.inner.lock().unwrap().living.soils[&(1, 3, 1)].external_water;
        step(&hub);
        step(&hub);
        assert!(!wet(&hub), "dry without rain");
        hub.inner.lock().unwrap().weather.force(7);
        // The crop is looked at again when its stage was due.
        {
            let mut t = hub.time.lock().unwrap();
            let (s, n) = t.instant();
            *t = crate::worldtime::WorldTime::at(s + 120, n);
        }
        step(&hub);
        step(&hub);
        assert!(wet(&hub), "rain over an open crop waters its soil");
    }

    #[test]
    fn crop_and_soil_state_go_with_their_column() {
        let hub = soil_and_crop_hub();
        let mut g = hub.inner.lock().unwrap();
        let crop = Crop {
            farm_block: None,
            spread_rate: 1.0,
            executions: 0,
            set: "Harvested".into(),
            progress: 2.25,
            last: 500,
            generation: 3,
            next: 520.0,
        };
        g.living.crops.insert((3, 70, 4), crop.clone());
        g.living.soils.insert(
            (3, 69, 4),
            Soil {
                fertilized: true,
                ..Default::default()
            },
        );
        g.living.crops.insert((40, 70, 4), crop.clone());
        let data = save(&hub, &mut g, (0, 0), true).unwrap();
        assert!(
            !g.living.crops.contains_key(&(3, 70, 4)),
            "left with its column"
        );
        assert!(
            g.living.crops.contains_key(&(40, 70, 4)),
            "another column's stays"
        );
        load(&hub, &mut g, (0, 0), &data);
        assert_eq!(g.living.crops.get(&(3, 70, 4)), Some(&crop));
        assert!(g.living.soils[&(3, 69, 4)].fertilized);
    }
}

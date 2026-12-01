//! An entity's box among blocks (spec 41): where a move first runs into a
//! block, the stretch of the move it stays supported by walkable blocks
//! ("slides"), which blocks it triggers, and whether a box fits at a spot.
//! NPC walking uses it; numbers follow the official server's behaviour,
//! including its tolerances and the order blocks are visited in.

/// Material bits of a block cell.
pub const EMPTY: i32 = 1;
pub const FLUID: i32 = 2;
pub const SOLID: i32 = 4;
pub const SUBMERGED: i32 = 8;
pub const DAMAGE: i32 = 16;

/// Touch band of the box tests.
const EPS: f64 = 1.0e-5;

/// A box `[min x, min y, min z, max x, max y, max z]`.
pub type Aabb = [f64; 6];

pub const UNIT: Aabb = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];

/// One block cell as stored.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Cell {
    pub id: i32,
    pub rot: i32,
    /// Packed offset to the block's origin cell (x, z, y in 5-bit fields).
    pub filler: i32,
    pub fluid: i32,
    pub level: u8,
}

/// What collision needs to know of a block type.
#[derive(Clone, Copy, Debug, Default)]
pub struct BlockFacts {
    /// Its material is solid (else empty).
    pub solid: bool,
    /// The empty block type (id 0 is always empty too).
    pub empty: bool,
    pub unknown: bool,
    pub damage: i32,
    pub trigger: bool,
    /// Its opacity is "transparent" (sight passes through it).
    pub see_through: bool,
}

/// What collision needs to know of a fluid.
#[derive(Clone, Copy, Debug, Default)]
pub struct FluidFacts {
    pub damage: i32,
    pub trigger: bool,
    pub max_level: u8,
}

/// A block's hitbox for one rotation: the box around all of it and its
/// detail boxes (none or one: the overall box is used alone).
#[derive(Clone, Debug, PartialEq)]
pub struct Boxes {
    pub overall: Aabb,
    pub details: Vec<Aabb>,
}

impl Boxes {
    pub fn unit() -> Self {
        Boxes {
            overall: UNIT,
            details: vec![UNIT],
        }
    }
}

/// The blocks a box moves among.
pub trait World {
    /// The cell, `None` where its section is not loaded.
    fn cell(&self, x: i32, y: i32, z: i32) -> Option<Cell>;
    /// Whether the chunk column holding block (x, z) is loaded.
    fn column_loaded(&self, x: i32, z: i32) -> bool;
    fn block(&self, id: i32) -> BlockFacts;
    fn fluid(&self, id: i32) -> FluidFacts;
    /// The hitbox of a block type turned so (unit box when it has none).
    fn boxes(&self, id: i32, rot: i32) -> Boxes;
}

/// The offset (x, y, z) a filler cell points back to its origin with.
pub fn unpack_filler(v: i32) -> [i32; 3] {
    let sign = |n: i32| if n & 16 != 0 { n | -32 } else { n };
    [sign(v & 31), sign(v >> 10 & 31), sign(v >> 5 & 31)]
}

/// What is at a point: whether it is inside a solid block's box (a
/// filler cell measured from its block's origin), and the fluid there (0
/// above the fluid's surface in its cell).
pub fn material_at(w: &dyn World, x: f64, y: f64, z: f64) -> (bool, i32) {
    let (bx, by, bz) = (x.floor() as i32, y.floor() as i32, z.floor() as i32);
    let Some(c) = w.cell(bx, by, bz) else {
        return (false, 0);
    };
    let mut fluid = c.fluid;
    if fluid != 0 {
        let f = w.fluid(fluid);
        if y - by as f64 > c.level as f64 / f.max_level as f64 {
            fluid = 0;
        }
    }
    if c.id == 0 {
        return (false, fluid);
    }
    let facts = w.block(c.id);
    if facts.unknown || !facts.solid {
        return (false, fluid);
    }
    let boxes = w.boxes(c.id, c.rot);
    let (dx, dy, dz) = if c.filler != 0 {
        let f = unpack_filler(c.filler);
        (f[0] as f64, f[1] as f64, f[2] as f64)
    } else {
        (0.0, 0.0, 0.0)
    };
    let p = [x - bx as f64 + dx, y - by as f64 + dy, z - bz as f64 + dz];
    let inside = |b: &Aabb| (0..3).all(|a| p[a] >= b[a] && p[a] <= b[a + 3]);
    let hit = if boxes.details.len() > 1 {
        boxes.details.iter().any(inside)
    } else {
        inside(&boxes.overall)
    };
    (hit, fluid)
}

/// A contact of the moving box with a block.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Contact {
    /// Where the box is at `start` (fraction of the move).
    pub point: [f64; 3],
    pub start: f64,
    pub end: f64,
    pub normal: [f64; 3],
    pub x: i32,
    pub y: i32,
    pub z: i32,
    /// The block id, `None` for an unloaded cell.
    pub id: Option<i32>,
    pub rot: i32,
    pub fluid: i32,
    /// A loaded block type (false for an unloaded cell).
    pub known: bool,
    pub will_damage: bool,
    pub detail: usize,
    pub touching: bool,
    pub overlapping: bool,
    pub filtered: bool,
}

/// An extra test a block must pass to collide.
pub type Filter<'a> = &'a dyn Fn(&Probe) -> bool;

/// The block currently looked at (what a filter sees).
#[derive(Clone, Debug, Default)]
pub struct Probe {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    /// `i32::MIN` for an unloaded cell.
    pub id: i32,
    pub rot: i32,
    pub fluid: i32,
    pub level: u8,
    pub facts: Option<BlockFacts>,
    pub fluid_facts: Option<FluidFacts>,
    pub material_mask: i32,
    pub can_collide: bool,
    pub can_trigger: bool,
    pub filtered_out: bool,
    offset: [i32; 3],
    boxes: Option<Boxes>,
}

impl Probe {
    fn reset(&mut self) {
        self.id = i32::MIN;
        self.x = i32::MIN;
        self.y = i32::MIN;
        self.z = i32::MIN;
    }

    fn detail_count(&self) -> usize {
        self.boxes.as_ref().map_or(1, |b| b.details.len())
    }

    /// The overall box; a fluid-only cell's top follows its level.
    fn overall(&self) -> Aabb {
        let mut b = self.boxes.as_ref().map_or(UNIT, |b| b.overall);
        if self.id == 0 && self.fluid != 0 {
            if let Some(f) = self.fluid_facts {
                b[4] -= 0.03125;
                b[4] *= self.level as f64 / f.max_level as f64;
            }
        }
        b
    }

    fn detail(&self, i: usize) -> Aabb {
        self.boxes.as_ref().map_or(UNIT, |b| b.details[i])
    }
}

/// The settings of a search and its results (one per user, reused).
#[derive(Clone, Debug)]
pub struct Search {
    /// Materials that collide (low 4 bits) plus `DAMAGE` when damaging
    /// blocks collide.
    collision_mask: i32,
    /// Materials that can be walked on (`DAMAGE` set when damaging blocks
    /// collide: walking on them is then refused).
    walkable_mask: i32,
    pub slides: bool,
    pub overlaps: bool,
    pub check_triggers: bool,
    pub check_damage: bool,
    pub collisions: Vec<Contact>,
    pub slides_found: Vec<Contact>,
    pub triggers: Vec<Contact>,
    pub slide_start: f64,
    pub slide_end: f64,
    pub sliding: bool,
    /// Bits of the last `validate`: 1 ground, 2 ceiling, −1 invalid.
    pub validate: i32,
    first: usize,
    probe: Probe,
    continue_after_collision: bool,
    no_collision: bool,
}

impl Default for Search {
    fn default() -> Self {
        Self::new()
    }
}

impl Search {
    /// Slides on, entities off; collide with solid and damaging blocks,
    /// walk on empty and solid ones.
    pub fn new() -> Self {
        let mut s = Search {
            collision_mask: 0,
            walkable_mask: 0,
            slides: true,
            overlaps: false,
            check_triggers: true,
            check_damage: true,
            collisions: Vec::new(),
            slides_found: Vec::new(),
            triggers: Vec::new(),
            slide_start: 0.0,
            slide_end: 0.0,
            sliding: false,
            validate: 0,
            first: 0,
            probe: Probe::default(),
            continue_after_collision: true,
            no_collision: true,
        };
        s.set_collision_by_material(SOLID);
        s.collision_mask |= DAMAGE;
        s.set_walkable_by_material(EMPTY | SOLID);
        s
    }

    pub fn set_collision_by_material(&mut self, m: i32) {
        self.collision_mask = self.collision_mask & -16 | m & 15;
    }

    pub fn collision_by_material(&self) -> i32 {
        self.collision_mask & 15
    }

    pub fn damage_blocking(&self) -> bool {
        self.collision_mask & DAMAGE != 0
    }

    /// Whether damaging blocks collide; returns the old setting.
    pub fn set_damage_blocking(&mut self, on: bool) -> bool {
        let old = self.damage_blocking();
        if on {
            self.collision_mask |= DAMAGE;
        } else {
            self.collision_mask &= !DAMAGE;
        }
        self.update_damage_walkable();
        old
    }

    pub fn set_walkable_by_material(&mut self, m: i32) {
        self.walkable_mask = 15 & m;
        self.update_damage_walkable();
    }

    pub fn set_collision_and_walkable(&mut self, collide: i32, walkable: i32) {
        self.set_collision_by_material(collide);
        self.set_walkable_by_material(walkable);
    }

    fn update_damage_walkable(&mut self) {
        if self.damage_blocking() {
            self.walkable_mask |= DAMAGE;
        } else {
            self.walkable_mask &= !DAMAGE;
        }
    }

    fn non_walkable(&self) -> bool {
        let m = self.probe.material_mask & self.walkable_mask;
        m == 0 || m & DAMAGE != 0
    }

    pub fn reset(&mut self) {
        self.collisions.clear();
        self.slides_found.clear();
        self.triggers.clear();
        self.first = 0;
    }

    /// The first collision not yet forgotten.
    pub fn first_collision(&self) -> Option<&Contact> {
        self.collisions.get(self.first)
    }

    /// Forgets the first collision and returns the next one.
    pub fn forget_first(&mut self) -> Option<&Contact> {
        if self.first < self.collisions.len() {
            self.first += 1;
        }
        self.collisions.get(self.first)
    }

    /// The collisions not yet forgotten, in order.
    pub fn remaining(&self) -> &[Contact] {
        &self.collisions[self.first.min(self.collisions.len())..]
    }

    /// Looks at a cell: fills the probe, `true` when it can collide or
    /// trigger.
    fn can_collide(
        &mut self,
        w: &dyn World,
        filter: Option<Filter>,
        x: i32,
        y: i32,
        z: i32,
    ) -> bool {
        let p = &mut self.probe;
        p.x = x;
        p.y = y;
        p.z = z;
        p.filtered_out = false;
        p.can_trigger = false;
        let Some(c) = w.cell(x, y, z) else {
            p.facts = None;
            p.fluid_facts = None;
            p.fluid = i32::MIN;
            p.boxes = None;
            p.material_mask = 0;
            p.can_collide = true;
            p.id = i32::MIN;
            return true;
        };
        let facts = w.block(c.id);
        let fluid = w.fluid(c.fluid);
        p.offset = if !facts.unknown && c.filler != 0 {
            let f = unpack_filler(c.filler);
            [-f[0], -f[1], -f[2]]
        } else {
            [0; 3]
        };
        if c.id == p.id && c.rot == p.rot && c.fluid == p.fluid && c.level == p.level {
            p.can_trigger = self.check_triggers && (facts.trigger || fluid.trigger);
            return p.can_collide || p.can_trigger;
        }
        p.id = c.id;
        p.facts = Some(facts);
        p.rot = c.rot;
        p.fluid = c.fluid;
        p.fluid_facts = Some(fluid);
        p.level = c.level;
        let will_damage = self.check_damage && (facts.damage > 0 || fluid.damage > 0);
        p.can_trigger = will_damage || self.check_triggers && (facts.trigger || fluid.trigger);
        p.material_mask = if will_damage { DAMAGE } else { 0 };
        if (c.id == 0 || facts.empty) && c.fluid == 0 {
            p.boxes = None;
            p.material_mask |= EMPTY;
            p.can_collide = p.material_mask & self.collision_mask != 0 && passes(p, filter);
            return p.can_collide || p.can_trigger;
        }
        p.boxes = Some(w.boxes(c.id, c.rot));
        if !facts.solid {
            p.material_mask |= if c.fluid != 0 { FLUID } else { EMPTY };
            p.can_collide = p.material_mask & self.collision_mask != 0 && passes(p, filter);
            return p.can_collide || p.can_trigger;
        }
        p.material_mask |= if c.fluid == 0 {
            SOLID
        } else {
            SOLID | SUBMERGED | FLUID
        };
        p.can_collide = p.material_mask & self.collision_mask != 0 && passes(p, filter);
        p.can_collide || p.can_trigger
    }

    fn contact(&self, m: &Mover, detail: usize) -> Contact {
        self.contact_with(
            m.point,
            m.start,
            m.end,
            m.normal,
            detail,
            m.touching,
            m.overlapping,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn contact_with(
        &self,
        point: [f64; 3],
        start: f64,
        end: f64,
        normal: [f64; 3],
        detail: usize,
        touching: bool,
        overlapping: bool,
    ) -> Contact {
        let p = &self.probe;
        Contact {
            point,
            start,
            end,
            normal,
            x: p.x,
            y: p.y,
            z: p.z,
            id: (p.id != i32::MIN).then_some(p.id),
            rot: p.rot,
            fluid: p.fluid,
            known: p.facts.is_some(),
            will_damage: p.material_mask & DAMAGE != 0,
            detail,
            touching,
            overlapping,
            filtered: p.filtered_out,
        }
    }

    /// One block met by a long move.
    fn accept(
        &mut self,
        w: &dyn World,
        filter: Option<Filter>,
        m: &mut Mover,
        x: i64,
        y: i64,
        z: i64,
    ) {
        if !self.can_collide(w, filter, x as i32, y as i32, z as i32) {
            return;
        }
        let o = self.probe.offset;
        let at = [
            (x + o[0] as i64) as f64,
            (y + o[1] as i64) as f64,
            (z + o[2] as i64) as f64,
        ];
        let details = self.probe.detail_count();
        let hit = m.collides(self.probe.overall(), at, self.slides, self.overlaps);
        if details <= 1 {
            self.process(m, hit, 0);
        } else if hit || m.overlapping || m.touching {
            for i in 0..details {
                let hit = m.collides(self.probe.detail(i), at, self.slides, self.overlaps);
                self.process(m, hit, i);
            }
        }
    }

    fn process(&mut self, m: &Mover, mut hit: bool, detail: usize) {
        if self.probe.can_collide {
            let mut no_slide = true;
            if m.on_ground {
                hit = self.probe.facts.is_none() || self.non_walkable();
                if !hit {
                    if m.start <= 1.0 {
                        let c = self.contact(m, detail);
                        self.slides_found.push(c);
                    }
                    if self.probe.can_trigger && m.start <= 1.0 {
                        let c = self.contact(m, detail);
                        self.triggers.push(c);
                    }
                    return;
                }
                no_slide = false;
            }
            if hit {
                if m.start <= 1.0 {
                    let c = self.contact(m, detail);
                    self.collisions.push(c);
                }
                if no_slide {
                    self.no_collision = false;
                }
            }
        }
        if self.probe.can_trigger && (hit || m.touching) && m.start <= 1.0 {
            let c = self.contact(m, detail);
            self.triggers.push(c);
        }
    }

    /// Sorts what was found and works out the supported stretch.
    fn finish(&mut self) {
        let by_start = |a: &Contact, b: &Contact| a.start.total_cmp(&b.start);
        self.collisions.sort_by(by_start);
        self.triggers.sort_by(by_start);
        if self.slides_found.is_empty() {
            self.sliding = false;
            return;
        }
        self.slides_found
            .sort_by(|a, b| a.start.total_cmp(&b.start).then(a.end.total_cmp(&b.end)));
        self.slide_start = self.slides_found[0].start;
        self.slide_end = self.slides_found[0].end;
        for s in &self.slides_found[1..] {
            if s.start <= self.slide_end && s.end > self.slide_end {
                self.slide_end = s.end;
            }
        }
        self.sliding = self.slide_start <= 0.0;
        if self.slide_end > 1.0 {
            self.slide_end = 1.0;
        }
    }

    /// Moves `collider` from `pos` by `v`, recording what it meets. Returns
    /// whether it was a long move (short moves only test the end spot).
    pub fn find(
        &mut self,
        w: &dyn World,
        filter: Option<Filter>,
        collider: Aabb,
        pos: [f64; 3],
        v: [f64; 3],
        stop_on_collision: bool,
    ) -> bool {
        self.reset();
        let far = !below_movement_threshold(v);
        if far {
            self.iterative(w, filter, collider, pos, v, stop_on_collision);
        } else {
            self.short(w, filter, collider, pos, v);
        }
        self.finish();
        far
    }

    fn iterative(
        &mut self,
        w: &dyn World,
        filter: Option<Filter>,
        c: Aabb,
        pos: [f64; 3],
        v: [f64; 3],
        stop: bool,
    ) {
        self.probe.reset();
        let mut m = Mover::new(c, pos, v);
        self.no_collision = true;
        let (lo, hi) = cells(c, pos, EPS);
        for x in lo[0]..=hi[0] {
            for y in lo[1]..=hi[1] {
                for z in lo[2]..=hi[2] {
                    self.accept(w, filter, &mut m, x as i64, y as i64, z as i64);
                }
            }
        }
        self.continue_after_collision = !stop;
        let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        let lo = [c[0] - EPS, c[1] - EPS, c[2] - EPS];
        let hi = [c[3] + EPS, c[4] + EPS, c[5] + EPS];
        box_walk(lo, hi, pos, v, len, &mut |step| match step {
            Step::Cell(x, y, z) => {
                self.accept(w, filter, &mut m, x, y, z);
                true
            }
            Step::Next => self.continue_after_collision || self.no_collision,
        });
        self.probe.reset();
    }

    fn short(
        &mut self,
        w: &dyn World,
        filter: Option<Filter>,
        c: Aabb,
        pos: [f64; 3],
        v: [f64; 3],
    ) {
        self.probe.reset();
        let end = [pos[0] + v[0], pos[1] + v[1], pos[2] + v[2]];
        let mut ev = Static::new(c, end);
        let (lo, hi) = cells(c, end, EPS);
        for x in lo[0]..=hi[0] {
            for y in lo[1]..=hi[1] {
                for z in lo[2]..=hi[2] {
                    if !self.can_collide(w, filter, x, y, z) {
                        continue;
                    }
                    if self.probe.id == i32::MIN {
                        let n = ev.normal;
                        let cd = self.contact_with(pos, 0.0, 1.0, n, 0, false, true);
                        self.collisions.push(cd);
                        continue;
                    }
                    let o = self.probe.offset;
                    let at = [(x + o[0]) as f64, (y + o[1]) as f64, (z + o[2]) as f64];
                    let details = self.probe.detail_count();
                    if details <= 1 {
                        let code = ev.touch(self.probe.overall(), at);
                        self.short_process(&ev, pos, code != 0, 0);
                    } else {
                        for i in 0..details {
                            let code = ev.touch(self.probe.detail(i), at);
                            self.short_process(&ev, pos, code != 0, i);
                        }
                    }
                }
            }
        }
        self.probe.reset();
    }

    fn short_process(&mut self, ev: &Static, pos: [f64; 3], mut hit: bool, detail: usize) {
        let touching = ev.code & 7 != 0;
        let overlapping = ev.code == 56;
        if ev.on_ground && self.probe.can_collide {
            hit = self.probe.facts.is_none() || self.probe.material_mask & self.collision_mask == 0;
            if !hit {
                let s =
                    self.contact_with(ev.pos, 0.0, 1.0, ev.normal, detail, touching, overlapping);
                self.slides_found.push(s.clone());
                if self.probe.can_trigger {
                    self.triggers.push(s);
                }
                return;
            }
        }
        if hit && self.probe.can_collide {
            let c = self.contact_with(pos, 0.0, 1.0, ev.normal, detail, false, true);
            self.collisions.push(c);
        }
        if self.probe.can_trigger && (hit || touching) {
            let t = self.contact_with(ev.pos, 0.0, 1.0, ev.normal, detail, touching, overlapping);
            self.triggers.push(t);
        }
    }

    /// Whether `collider` fits at `pos`: −1 overlapping a block of
    /// `invalid` materials (or an unloaded cell), else bits 1 (standing on
    /// one) and 2 (touching one above). Trigger checks are off; damage
    /// checks too unless `invalid` has `DAMAGE`.
    pub fn validate(
        &mut self,
        w: &dyn World,
        filter: Option<Filter>,
        collider: Aabb,
        pos: [f64; 3],
        invalid: i32,
        accept: &dyn Fn(&Probe) -> bool,
    ) -> i32 {
        let saved = self.collision_by_material();
        self.set_collision_by_material(invalid);
        let (st, sd) = (self.check_triggers, self.check_damage);
        self.check_triggers = false;
        if invalid & DAMAGE == 0 {
            self.check_damage = false;
        }
        self.probe.reset();
        self.validate = 0;
        let mut ev = Static::new(collider, pos);
        let (lo, hi) = cells(collider, pos, EPS);
        'all: for x in lo[0]..=hi[0] {
            for y in lo[1]..=hi[1] {
                for z in lo[2]..=hi[2] {
                    if !self.can_collide(w, filter, x, y, z) {
                        continue;
                    }
                    let o = self.probe.offset;
                    let at = [(x + o[0]) as f64, (y + o[1]) as f64, (z + o[2]) as f64];
                    let code = ev.ground(self.probe.overall(), at);
                    if self.probe.id == i32::MIN {
                        if code == 56 {
                            self.validate = -1;
                            break 'all;
                        }
                        continue;
                    }
                    if code == 0 {
                        continue;
                    }
                    let details = self.probe.detail_count();
                    if details <= 1 {
                        if !accept(&self.probe) {
                            continue;
                        }
                        if code == 56 {
                            self.validate = -1;
                            break 'all;
                        }
                        self.validate |= ev.on_ground as i32 | (ev.ceil as i32) << 1;
                    } else {
                        for i in 0..details {
                            let code = ev.ground(self.probe.detail(i), at);
                            if code != 0 && accept(&self.probe) {
                                if code == 56 {
                                    self.validate = -1;
                                    break 'all;
                                }
                                self.validate |= ev.on_ground as i32 | (ev.ceil as i32) << 1;
                            }
                        }
                    }
                }
            }
        }
        self.check_triggers = st;
        self.check_damage = sd;
        self.probe.reset();
        self.set_collision_by_material(saved);
        self.validate
    }
}

fn passes(p: &mut Probe, filter: Option<Filter>) -> bool {
    match filter {
        None => true,
        Some(f) if f(p) => true,
        Some(_) => {
            p.filtered_out = true;
            false
        }
    }
}

/// A move too short to sweep.
pub fn below_movement_threshold(v: [f64; 3]) -> bool {
    v[0] * v[0] + v[1] * v[1] + v[2] * v[2] < 1.0000000000000002e-10
}

/// The cells a box at `pos` overlaps, grown by `eps`.
fn cells(c: Aabb, pos: [f64; 3], eps: f64) -> ([i32; 3], [i32; 3]) {
    let mut lo = [0; 3];
    let mut hi = [0; 3];
    for a in 0..3 {
        lo[a] = (pos[a] + c[a] - eps).floor() as i32;
        hi[a] = (pos[a] + c[a + 3] + eps).floor() as i32;
    }
    (lo, hi)
}

/// The moving box against one block box, axis by axis.
#[derive(Clone, Copy, Debug, Default)]
struct Axis {
    p: f64,
    v: f64,
    enter: f64,
    leave: f64,
    normal: f64,
    /// 0 outside, 1 inside, 2 touching the low side, 3 the high side.
    kind: u8,
}

impl Axis {
    fn colliding(&mut self, min: f64, max: f64) -> bool {
        self.enter = -f64::MAX;
        self.leave = f64::MAX;
        self.normal = 0.0;
        let dist = min - self.p;
        if dist >= -EPS {
            if self.v < dist - EPS {
                return false;
            }
            self.normal = -1.0;
            self.touch_or_outside(max, dist, 2);
            return true;
        }
        let dist = max - self.p;
        if dist <= EPS {
            if self.v > dist + EPS {
                return false;
            }
            self.normal = 1.0;
            self.touch_or_outside(min, dist, 3);
            return true;
        }
        self.enter = 0.0;
        if self.v < 0.0 {
            self.leave = clamp_pos((min - self.p) / self.v);
            self.normal = 1.0;
        } else if self.v > 0.0 {
            self.leave = clamp_pos((max - self.p) / self.v);
            self.normal = -1.0;
        }
        self.kind = 1;
        true
    }

    fn touch_or_outside(&mut self, border: f64, dist: f64, code: u8) {
        if self.v != 0.0 {
            self.enter = (dist / self.v).clamp(0.0, 1.0);
            if self.enter != 0.0 && self.enter < 1.0e-8 {
                self.enter = 0.0;
            }
            self.leave = clamp_pos((border - self.p) / self.v);
            self.kind = 0;
        } else {
            self.enter = 0.0;
            self.kind = code;
        }
    }
}

fn clamp_pos(v: f64) -> f64 {
    if v >= 0.0 { v } else { 0.0 }
}

/// The swept box test of a long move.
struct Mover {
    collider: Aabb,
    pos: [f64; 3],
    v: [f64; 3],
    axes: [Axis; 3],
    point: [f64; 3],
    start: f64,
    end: f64,
    normal: [f64; 3],
    on_ground: bool,
    touching: bool,
    overlapping: bool,
}

impl Mover {
    fn new(collider: Aabb, pos: [f64; 3], v: [f64; 3]) -> Self {
        let mut axes = [Axis::default(); 3];
        for a in 0..3 {
            axes[a].v = v[a];
        }
        Mover {
            collider,
            pos,
            v,
            axes,
            point: [0.0; 3],
            start: 0.0,
            end: 0.0,
            normal: [0.0; 3],
            on_ground: false,
            touching: false,
            overlapping: false,
        }
    }

    /// Whether the move hits block box `b` placed at `at`; also leaves
    /// ground/touch/overlap flags and the contact numbers.
    fn collides(&mut self, b: Aabb, at: [f64; 3], slides: bool, overlaps: bool) -> bool {
        for a in 0..3 {
            self.axes[a].p = self.pos[a] - at[a];
        }
        self.on_ground = false;
        self.touching = false;
        self.overlapping = false;
        let c = self.collider;
        for a in 0..3 {
            if !self.axes[a].colliding(b[a] - c[a + 3], b[a + 3] - c[a]) {
                return false;
            }
        }
        let [x, y, z] = self.axes;
        if x.kind == 1 && y.kind == 1 && z.kind == 1 {
            self.overlapping = true;
            if !overlaps {
                return false;
            }
            self.start = 0.0;
            self.end = f64::MAX;
            self.normal = [0.0; 3];
            for (a, ax) in self.axes.iter().enumerate() {
                if ax.leave < self.end {
                    self.end = ax.leave;
                    self.normal = [0.0; 3];
                    self.normal[a] = ax.normal;
                }
            }
            return true;
        }
        self.start = -f64::MAX;
        self.end = f64::MAX;
        for (a, ax) in self.axes.iter().enumerate() {
            if ax.kind == 0 && (a == 0 || ax.enter > self.start) {
                self.normal = [0.0; 3];
                self.normal[a] = ax.normal;
                self.start = ax.enter;
            }
        }
        let leave = x.leave.min(y.leave).min(z.leave);
        if self.start <= -f64::MAX {
            if slides && y.kind == 3 {
                self.start = x.enter.max(y.enter).max(z.enter);
                self.end = leave;
                self.set_point();
                self.normal = [0.0, y.normal, 0.0];
                self.on_ground = true;
                self.touching = true;
            }
            return false;
        }
        self.end = leave;
        if self.start > self.end {
            return false;
        }
        self.set_point();
        if slides && y.kind == 3 {
            self.normal = [0.0, y.normal, 0.0];
            self.on_ground = true;
            self.touching = true;
            return false;
        }
        self.touching = x.kind >= 2 || y.kind >= 2 || z.kind >= 2;
        !self.touching
    }

    fn set_point(&mut self) {
        for a in 0..3 {
            self.point[a] = self.pos[a] + self.start * self.v[a];
        }
    }
}

/// A static box-against-block test (short moves, fit checks).
struct Static {
    collider: Aabb,
    pos: [f64; 3],
    code: i32,
    normal: [f64; 3],
    on_ground: bool,
    ceil: bool,
}

impl Static {
    fn new(collider: Aabb, pos: [f64; 3]) -> Self {
        Static {
            collider,
            pos,
            code: 0,
            normal: [0.0; 3],
            on_ground: false,
            ceil: false,
        }
    }

    /// The touch/overlap code, with the contact normal (world up is +Y).
    fn touch(&mut self, b: Aabb, at: [f64; 3]) -> i32 {
        let code = intersect(self.pos, self.collider, at, b);
        self.code = code;
        self.on_ground = false;
        self.ceil = false;
        self.normal = [0.0; 3];
        let side = |a: usize| {
            if at[a] + b[a] < self.pos[a] + self.collider[a] {
                1.0
            } else {
                -1.0
            }
        };
        if code & 7 != 0 {
            if code & 2 != 0 {
                self.normal = [0.0, side(1), 0.0];
                self.on_ground = self.normal[1] == 1.0;
                self.ceil = !self.on_ground;
            } else if code & 1 != 0 {
                self.normal = [side(0), 0.0, 0.0];
            } else {
                self.normal = [0.0, 0.0, side(2)];
            }
        }
        code
    }

    /// The code, with on ground / ceiling for a touch on Y.
    fn ground(&mut self, b: Aabb, at: [f64; 3]) -> i32 {
        let code = intersect(self.pos, self.collider, at, b);
        self.code = code;
        self.on_ground = false;
        self.ceil = false;
        if code & 7 != 0 && code & 2 != 0 {
            self.on_ground = at[1] + b[1] - self.pos[1] - self.collider[1] < 0.0;
            self.ceil = !self.on_ground;
        }
        code
    }
}

/// Bits of two boxes meeting: per axis touch (1/2/4) within the band or
/// overlap (8/16/32); 0 when apart on an axis.
pub fn intersect(p: [f64; 3], bp: Aabb, q: [f64; 3], bq: Aabb) -> i32 {
    let mut out = 0;
    for (a, mask) in [9, 18, 36].into_iter().enumerate() {
        let r = intersect_1d(p[a], bp[a], bp[a + 3], q[a], bq[a], bq[a + 3], EPS);
        if r == 0 {
            return 0;
        }
        out |= r & mask;
    }
    out
}

fn intersect_1d(p: f64, p_min: f64, p_max: f64, q: f64, q_min: f64, q_max: f64, t: f64) -> i32 {
    let offset = q - p;
    let dist = p_min - q_max - offset;
    if dist > t {
        0
    } else if dist > -t {
        7
    } else {
        let dist = q_min - p_max + offset;
        if dist > t {
            0
        } else if dist > -t {
            7
        } else {
            56
        }
    }
}

enum Step {
    Cell(i64, i64, i64),
    Next,
}

/// Walks the cells a box sweeps: its leading corner steps through the grid
/// and each time it enters a new cell on an axis the face of cells the box
/// spans on that axis is visited; `Next` after each step may stop it.
fn box_walk(
    lo: [f64; 3],
    hi: [f64; 3],
    pos: [f64; 3],
    d: [f64; 3],
    max: f64,
    f: &mut dyn FnMut(Step) -> bool,
) {
    if lo[0] > hi[0] || lo[1] > hi[1] || lo[2] > hi[2] {
        return;
    }
    let m = [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]];
    let sign = [0, 1, 2].map(|a| if d[a] > 0.0 { -1i64 } else { 1 });
    let corner = [0, 1, 2].map(|a| pos[a] + if d[a] > 0.0 { hi[a] } else { lo[a] });
    // The corner's starting cell is taken by truncation, as the official
    // server does (a face is re-visited first with negative coordinates).
    let mut last = corner.map(|v| v as i64);
    ray_walk(corner, d, max, &mut |b, p| {
        let t =
            [0, 1, 2].map(|a| (if sign[a] < 0 { 1.0 - p[a] } else { p[a] } + m[a]).ceil() as i64);
        if b[0] != last[0] {
            for iy in 0..t[1] {
                for iz in 0..t[2] {
                    f(Step::Cell(b[0], b[1] + iy * sign[1], b[2] + iz * sign[2]));
                }
            }
            last[0] = b[0];
        }
        if b[1] != last[1] {
            for iz in 0..t[2] {
                for ix in 0..t[0] {
                    f(Step::Cell(b[0] + ix * sign[0], b[1], b[2] + iz * sign[2]));
                }
            }
            last[1] = b[1];
        }
        if b[2] != last[2] {
            for ix in 0..t[0] {
                for iy in 0..t[1] {
                    f(Step::Cell(b[0] + ix * sign[0], b[1] + iy * sign[1], b[2]));
                }
            }
            last[2] = b[2];
        }
        f(Step::Next)
    });
}

const RAY_EPS: f64 = 1.0e-15;

/// Steps a point through the unit grid along `d` for `max` (in lengths of
/// `d`'s units); `f` gets each cell and the point's offset in it on entry.
fn ray_walk(s: [f64; 3], d: [f64; 3], max: f64, f: &mut dyn FnMut([i64; 3], [f64; 3]) -> bool) {
    let max = max / (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    let mut b = s.map(|v| v.floor() as i64);
    let mut p = [0, 1, 2].map(|a| s[a] - b[a] as f64);
    let mut pt = 0.0;
    while pt <= max {
        let t = exit(p, d);
        let mut q = [0, 1, 2].map(|a| p[a] + t * d[a]);
        if !f(b, p) {
            return;
        }
        for a in 0..3 {
            if d[a] < 0.0 && q[a] <= RAY_EPS {
                q[a] += 1.0;
                b[a] -= 1;
            } else if d[a] > 0.0 && q[a] >= 1.0 - RAY_EPS {
                q[a] -= 1.0;
                b[a] += 1;
            }
        }
        pt += t;
        p = q;
    }
}

/// How far along `d` the point at `p` in its cell leaves the cell.
fn exit(p: [f64; 3], d: [f64; 3]) -> f64 {
    let inside =
        |u: f64, v: f64| u >= -RAY_EPS && u <= 1.0 + RAY_EPS && v >= -RAY_EPS && v <= 1.0 + RAY_EPS;
    let mut far = 0.0;
    // (axis, the two other axes in the order the official checks them)
    for (a, (u, v)) in [(0, (2, 1)), (1, (0, 2)), (2, (0, 1))] {
        let t = if d[a] < 0.0 {
            -p[a] / d[a]
        } else if d[a] > 0.0 {
            (1.0 - p[a]) / d[a]
        } else {
            continue;
        };
        if t > far && inside(p[u] + d[u] * t, p[v] + d[v] * t) {
            far = t;
        }
    }
    far
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// Stone (id 1) at the given cells, air elsewhere, all loaded.
    struct Blocks(HashMap<(i32, i32, i32), i32>);

    impl Blocks {
        fn floor(y: i32) -> Self {
            let mut m = HashMap::new();
            for x in -8..8 {
                for z in -8..8 {
                    m.insert((x, y, z), 1);
                }
            }
            Blocks(m)
        }
    }

    impl World for Blocks {
        fn cell(&self, x: i32, y: i32, z: i32) -> Option<Cell> {
            Some(Cell {
                id: self.0.get(&(x, y, z)).copied().unwrap_or(0),
                ..Cell::default()
            })
        }
        fn column_loaded(&self, _: i32, _: i32) -> bool {
            true
        }
        fn block(&self, id: i32) -> BlockFacts {
            BlockFacts {
                solid: id == 1,
                empty: id == 0,
                ..BlockFacts::default()
            }
        }
        fn fluid(&self, _: i32) -> FluidFacts {
            FluidFacts::default()
        }
        fn boxes(&self, _: i32, _: i32) -> Boxes {
            Boxes::unit()
        }
    }

    const PIG: Aabb = [-0.4, 0.0, -0.4, 0.4, 0.9, 0.4];

    /// Walking on flat ground slides along the floor the whole way and
    /// hits nothing.
    #[test]
    fn walking_on_a_floor_slides_the_whole_move() {
        let w = Blocks::floor(0);
        let mut s = Search::new();
        s.find(&w, None, PIG, [0.5, 1.0, 0.5], [0.3, 0.0, 0.1], true);
        assert!(s.first_collision().is_none());
        assert!(s.sliding);
        assert_eq!((s.slide_start, s.slide_end), (0.0, 1.0));
    }

    /// Walking off the floor's edge: supported until the box leaves the
    /// last block.
    #[test]
    fn the_slide_ends_at_the_edge() {
        let w = Blocks::floor(0);
        let mut s = Search::new();
        // Box max x at 7.9; the floor ends at x = 8; box min leaves at 8.4.
        s.find(&w, None, PIG, [7.5, 1.0, 0.5], [1.0, 0.0, 0.0], true);
        assert!(s.first_collision().is_none());
        assert!((s.slide_end - 0.9).abs() < 1.0e-9, "{}", s.slide_end);
    }

    /// A wall ahead is hit when the box face reaches it.
    #[test]
    fn a_wall_is_hit_at_its_face() {
        let mut w = Blocks::floor(0);
        w.0.insert((2, 1, 0), 1);
        let mut s = Search::new();
        s.find(&w, None, PIG, [0.5, 1.0, 0.5], [2.0, 0.0, 0.0], true);
        let c = s.first_collision().expect("hit");
        assert_eq!((c.x, c.y, c.z), (2, 1, 0));
        assert_eq!(c.normal, [-1.0, 0.0, 0.0]);
        assert!((c.start - 0.55).abs() < 1.0e-12, "{}", c.start);
        assert!((c.point[0] - 1.6).abs() < 1.0e-12);
    }

    /// Falling onto the floor: the collision has an upward normal.
    #[test]
    fn falling_lands_on_the_top_face() {
        let w = Blocks::floor(0);
        let mut s = Search::new();
        s.find(&w, None, PIG, [0.5, 3.0, 0.5], [0.0, -4.0, 0.0], true);
        let c = s.first_collision().expect("landing");
        assert_eq!(c.normal, [0.0, 1.0, 0.0]);
        assert!((c.start - 0.5).abs() < 1.0e-12);
    }

    /// A box standing on the floor is valid and on ground; sunk into it,
    /// invalid.
    #[test]
    fn validate_reports_ground_and_overlaps() {
        let w = Blocks::floor(0);
        let mut s = Search::new();
        let ok = |_: &Probe| true;
        assert_eq!(s.validate(&w, None, PIG, [0.5, 1.0, 0.5], SOLID, &ok), 1);
        assert_eq!(s.validate(&w, None, PIG, [0.5, 0.5, 0.5], SOLID, &ok), -1);
        assert_eq!(s.validate(&w, None, PIG, [0.5, 1.5, 0.5], SOLID, &ok), 0);
    }

    /// Unloaded cells collide and make a spot invalid.
    #[test]
    fn unloaded_cells_block() {
        struct Void;
        impl World for Void {
            fn cell(&self, _: i32, _: i32, _: i32) -> Option<Cell> {
                None
            }
            fn column_loaded(&self, _: i32, _: i32) -> bool {
                false
            }
            fn block(&self, _: i32) -> BlockFacts {
                BlockFacts::default()
            }
            fn fluid(&self, _: i32) -> FluidFacts {
                FluidFacts::default()
            }
            fn boxes(&self, _: i32, _: i32) -> Boxes {
                Boxes::unit()
            }
        }
        let mut s = Search::new();
        assert_eq!(
            s.validate(&Void, None, PIG, [0.5, 1.0, 0.5], SOLID, &|_| true),
            -1
        );
    }

    /// Each crossed cell layer is visited, also for negative coordinates.
    #[test]
    fn the_box_walk_visits_every_crossed_cell() {
        let mut seen = std::collections::HashSet::new();
        let lo = [-0.4 - EPS, -EPS, -0.4 - EPS];
        let hi = [0.4 + EPS, 0.9 + EPS, 0.4 + EPS];
        box_walk(lo, hi, [-3.5, 1.0, -3.5], [3.0, 0.0, 0.0], 3.0, &mut |s| {
            if let Step::Cell(x, y, z) = s {
                seen.insert((x, y, z));
            }
            true
        });
        // The box spans z −3.9..−3.1 (cell −4); its leading x face goes
        // −3.1 → −0.1 (cells −4 … −1; −4 from the truncated start cell).
        for x in -4..=-1 {
            assert!(seen.contains(&(x, 1, -4)), "{x}");
        }
        assert!(!seen.contains(&(0, 1, -4)));
        assert!(!seen.iter().any(|c| c.2 == -3));
    }
}

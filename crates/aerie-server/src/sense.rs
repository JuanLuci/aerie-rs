//! What an NPC senses of the players and NPCs around it (spec 41).
//!
//! Every NPC keeps a cache of who is near, refreshed every 0.2 s (the first
//! refresh at a random moment within that, so NPCs spread their work). The
//! cache holds each entity with its squared distance at refresh time, sorted
//! nearest first; sensors walk it in that order and take the first entity
//! their filters accept. Ranges are compared on whole squared distances, as
//! the official server does. Players that NPCs cannot detect (creative mode
//! without NPC detection, spectators) never enter the cache.

/// An entity as a sensor sees it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Seen {
    pub id: u64,
    pub position: [f64; 3],
    pub player: bool,
    /// The NPC's role, `None` for players.
    pub role: Option<String>,
    pub dead: bool,
    pub crouching: bool,
    /// 0 not in a flock, 1 a follower, 2 its leader.
    pub flock: u8,
    /// Body pitch and yaw.
    pub rotation: (f32, f32),
    pub eye_height: f64,
    /// Item ids in its main and off hand.
    pub main_hand: Option<String>,
    pub off_hand: Option<String>,
    /// The attacks it is running (its interaction chains).
    pub combat: Vec<crate::chains::CombatData>,
    /// Its hit box's height range above its feet (min, max y).
    pub box_y: [f64; 2],
    /// Where its head faces (pitch, yaw).
    pub head: (f32, f32),
    /// Its hit box around its feet (min x y z, max x y z).
    pub hit_box: [f64; 6],
    /// A creature of the looking creature's own flock.
    pub same_flock: bool,
}

/// How often the cache is refreshed (seconds).
pub const REFRESH: f32 = 0.2;

#[derive(Clone, Debug, Default)]
pub struct Cache {
    /// Seconds until the next refresh.
    pub next: f32,
    /// Search radii (whole blocks; 0 = not searched).
    pub player_radius: i64,
    pub npc_radius: i64,
    /// How far dropped items are listed (0 = not), and the list, nearest
    /// first as of the last refresh.
    pub item_radius: f64,
    pub items: Vec<u64>,
    players: Vec<(f64, u64)>,
    npcs: Vec<(f64, u64)>,
}

impl Cache {
    /// A cache whose first refresh comes `phase` × 0.2 s from now.
    pub fn new(phase: f64) -> Cache {
        Cache {
            next: phase as f32 * REFRESH,
            ..Cache::default()
        }
    }

    /// Makes the cache search at least `range` blocks for players or NPCs.
    pub fn require(&mut self, players: bool, range: f64) {
        let r = range.ceil() as i64;
        let radius = if players {
            &mut self.player_radius
        } else {
            &mut self.npc_radius
        };
        *radius = (*radius).max(r);
    }

    /// One tick: refreshes the lists when due. `near(radius, players)` lists
    /// the entities within `radius` of `at` (not the NPC itself).
    pub fn tick(
        &mut self,
        dt: f32,
        at: [f64; 3],
        near: &dyn Fn(f64, bool) -> Vec<Seen>,
        near_items: &dyn Fn(f64) -> Vec<Seen>,
    ) {
        self.next -= dt;
        if self.next > 0.0 {
            return;
        }
        self.next = REFRESH;
        if self.item_radius > 0.0 {
            let r = (self.item_radius as i64 + 1) as f64;
            let mut l: Vec<(f64, u64)> = near_items(r)
                .into_iter()
                .map(|s| (dist2(at, s.position), s.id))
                .filter(|(d2, _)| *d2 <= r * r)
                .collect();
            l.sort_by(|a, b| a.0.total_cmp(&b.0));
            self.items = l.into_iter().map(|x| x.1).collect();
        }
        for players in [true, false] {
            let (radius, list) = if players {
                (self.player_radius, &mut self.players)
            } else {
                (self.npc_radius, &mut self.npcs)
            };
            if radius <= 0 {
                continue;
            }
            list.clear();
            for s in near(radius as f64, players) {
                let d2 = dist2(at, s.position);
                if (d2 as i64) < radius * radius {
                    list.push((d2, s.id));
                }
            }
            list.sort_by(|a, b| a.0.total_cmp(&b.0));
        }
    }

    /// The nearest cached entity in [min, max) (by whole squared distance)
    /// that `accept` takes.
    pub fn closest(
        &self,
        players: bool,
        min: f64,
        max: f64,
        mut accept: impl FnMut(u64) -> bool,
    ) -> Option<u64> {
        let mut found = None;
        self.scan(players, min, max, |id| {
            let ok = accept(id);
            if ok {
                found = Some(id);
            }
            ok
        });
        found
    }

    /// Visits the cached entities in [min, max) nearest first until `visit`
    /// returns `true`.
    pub fn scan(&self, players: bool, min: f64, max: f64, mut visit: impl FnMut(u64) -> bool) {
        let list = if players { &self.players } else { &self.npcs };
        let min2 = (min * min) as i64 as f64;
        let max2 = (max * max) as i64 as f64;
        for &(d2, id) in list {
            if d2 < min2 {
                continue;
            }
            if d2 >= max2 || visit(id) {
                return;
            }
        }
    }
}

pub fn dist2(a: [f64; 3], b: [f64; 3]) -> f64 {
    let (x, y, z) = (a[0] - b[0], a[1] - b[1], a[2] - b[2]);
    x * x + y * y + z * z
}

/// What an NPC feels about an entity (in the official order).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Attitude {
    Ignore,
    Hostile,
    Neutral,
    Friendly,
    Revered,
}

impl Attitude {
    pub fn parse(s: &str) -> Option<Attitude> {
        Some(match s.to_ascii_lowercase().as_str() {
            "ignore" => Attitude::Ignore,
            "hostile" => Attitude::Hostile,
            "neutral" => Attitude::Neutral,
            "friendly" => Attitude::Friendly,
            "revered" => Attitude::Revered,
            _ => return None,
        })
    }
}

/// A flock status a filter asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlockStatus {
    Any,
    Member,
    NotMember,
    Leader,
    Follower,
}

impl FlockStatus {
    pub fn parse(s: &str) -> FlockStatus {
        match s {
            "Member" => FlockStatus::Member,
            "NotMember" => FlockStatus::NotMember,
            "Leader" => FlockStatus::Leader,
            "Follower" => FlockStatus::Follower,
            _ => FlockStatus::Any,
        }
    }

    /// `flock`: 0 not in a flock, 1 follower, 2 leader.
    pub fn matches(self, flock: u8) -> bool {
        match self {
            FlockStatus::Any => true,
            FlockStatus::Member => flock != 0,
            FlockStatus::NotMember => flock == 0,
            FlockStatus::Leader => flock == 2,
            FlockStatus::Follower => flock == 1,
        }
    }
}

/// What filters ask about the NPC's view of an entity.
pub trait FilterCx {
    fn sees(&mut self, s: &Seen) -> bool;
    fn attitude(&mut self, s: &Seen) -> Attitude;
    /// Whether `s` is a member of the NPC group (`$self` counting the
    /// NPC's own role).
    fn in_group(&mut self, s: &Seen, group: &str) -> bool;
    /// Whether `s` is within `cone` radians of where the NPC's head faces.
    fn in_view(&mut self, s: &Seen, cone: f32) -> bool;
    /// The NPC's position.
    fn me(&mut self) -> [f64; 3] {
        [0.0; 3]
    }
    /// Whether `s` sees the NPC (from its eyes to the NPC's).
    fn seen_by(&mut self, s: &Seen) -> bool {
        let _ = s;
        true
    }
    /// A stat of `s` by name: value, minimum and maximum.
    fn stat(&mut self, s: &Seen, name: &str) -> Option<(f32, f32, f32)> {
        let _ = (s, name);
        None
    }
}

/// Glob match with `*` and `?`.
pub fn glob(p: &str, s: &str) -> bool {
    fn go(p: &[u8], s: &[u8]) -> bool {
        match (p.first(), s.first()) {
            (None, None) => true,
            (Some(b'*'), _) => go(&p[1..], s) || (!s.is_empty() && go(p, &s[1..])),
            (Some(b'?'), Some(_)) => go(&p[1..], &s[1..]),
            (Some(a), Some(b)) if a == b => go(&p[1..], &s[1..]),
            _ => false,
        }
    }
    go(p.as_bytes(), s.as_bytes())
}

/// Whether (x, z) lies in the view sector of `cone` radians around
/// `heading` seen from the viewer.
pub fn in_view_sector(xv: f64, zv: f64, heading: f32, cone: f32, x: f64, z: f64) -> bool {
    let pi = std::f32::consts::PI;
    if cone > pi {
        return !in_view_sector(xv, zv, heading + pi, 2.0 * pi - cone, x, z);
    }
    let (x, z) = (x - xv, z - zv);
    if x * x + z * z <= 1.0e-6 {
        return true;
    }
    let mut a = crate::trig::heading_from(x, z) - heading;
    while a < -pi {
        a += 2.0 * pi;
    }
    while a > pi {
        a -= 2.0 * pi;
    }
    a *= 2.0;
    -cone <= a && a <= cone
}

/// Sorts filters cheapest first (stable), as the official sensors do.
pub fn prioritise(filters: &mut [Filter]) {
    filters.sort_by_key(Filter::cost);
}

/// An entity filter of a sensor.
#[derive(Clone, Debug)]
pub enum Filter {
    Not(Box<Filter>),
    And(Vec<Filter>),
    Or(Vec<Filter>),
    /// The target is in this movement state.
    MovementState(String),
    /// Flock status: Any, Member, NotMember, Leader, Follower.
    Flock(FlockStatus),
    /// Nothing opaque between the NPC's eyes and the target's.
    LineOfSight,
    /// The NPC's attitude towards the target is one of these.
    Attitude(Vec<Attitude>),
    /// The target is in one of `include` (if any) and none of `exclude`.
    NpcGroup {
        include: Vec<String>,
        exclude: Vec<String>,
    },
    /// The target is within this many radians of where the head faces.
    ViewSector(f32),
    /// The target holds a matching item (0 main hand, 1 off hand, 2 either).
    ItemInHand {
        items: Vec<String>,
        hand: u8,
    },
    /// The target is running an attack of this kind: Sequence (that
    /// attack), Charging (either within the elapsed range), Attacking,
    /// Melee, Ranged, Blocking, Any; None passes when it runs none.
    Combat {
        mode: String,
        sequence: String,
        elapsed: [f64; 2],
    },
    /// The target's hit box height relative to the NPC's feet (plus the
    /// target's eye height, as the official filter adds it) overlaps the
    /// range.
    HeightDifference {
        range: [f64; 2],
        eye: bool,
    },
    /// The target sees the NPC: in its view sector (or cone) and, when
    /// tested, a clear line from its eyes.
    SpotsMe {
        angle: f32,
        /// 0 sector, 1 cone, 2 none.
        test: u8,
        line_of_sight: bool,
    },
    /// A ratio of the target's stats within a range (each stat's value,
    /// minimum or maximum).
    Stat {
        stat: String,
        target: u8,
        relative: String,
        relative_target: u8,
        range: [f64; 2],
    },
    /// A filter type not supported yet: never passes.
    Unsupported(String),
}

impl Filter {
    /// Builds a filter, noting unsupported types in `unsupported`.
    pub fn build(v: &serde_json::Value, unsupported: &mut Vec<String>) -> Filter {
        let ty = v.get("Type").and_then(|t| t.as_str()).unwrap_or("");
        let list = |k: &str, u: &mut Vec<String>| -> Vec<Filter> {
            v.get(k)
                .and_then(|x| x.as_array())
                .into_iter()
                .flatten()
                .filter(|x| x.get("Enabled").and_then(|e| e.as_bool()) != Some(false))
                .map(|x| Filter::build(x, u))
                .collect()
        };
        match ty {
            "Not" => match v.get("Filter") {
                Some(f) => Filter::Not(Box::new(Filter::build(f, unsupported))),
                None => Filter::Unsupported("Not".into()),
            },
            "And" => {
                let mut l = list("Filters", unsupported);
                prioritise(&mut l);
                Filter::And(l)
            }
            "Or" => {
                let mut l = list("Filters", unsupported);
                prioritise(&mut l);
                Filter::Or(l)
            }
            "LineOfSight" => Filter::LineOfSight,
            "NPCGroup" => {
                let l = |k: &str| -> Vec<String> {
                    v.get(k)
                        .and_then(|a| a.as_array())
                        .into_iter()
                        .flatten()
                        .filter_map(|x| x.as_str().map(str::to_owned))
                        .collect()
                };
                Filter::NpcGroup {
                    include: l("IncludeGroups"),
                    exclude: l("ExcludeGroups"),
                }
            }
            "ViewSector" => Filter::ViewSector(
                (v.get("ViewSector").and_then(|x| x.as_f64()).unwrap_or(0.0) * std::f64::consts::PI
                    / 180.0) as f32,
            ),
            "HeightDifference" => Filter::HeightDifference {
                range: match v.get("HeightDifference").and_then(|r| r.as_array()) {
                    Some(r) if r.len() == 2 => [
                        r[0].as_f64().unwrap_or(-f64::MAX),
                        r[1].as_f64().unwrap_or(f64::MAX),
                    ],
                    _ => [-f64::MAX, f64::MAX],
                },
                eye: v
                    .get("UseEyePosition")
                    .and_then(|e| e.as_bool())
                    .unwrap_or(true),
            },
            "SpotsMe" => Filter::SpotsMe {
                angle: (v.get("ViewAngle").and_then(|a| a.as_f64()).unwrap_or(90.0) as f32)
                    * (std::f64::consts::PI / 180.0) as f32,
                test: match v
                    .get("ViewTest")
                    .and_then(|t| t.as_str())
                    .map(str::to_ascii_uppercase)
                    .as_deref()
                {
                    Some("VIEW_CONE") => 1,
                    Some("NONE") => 2,
                    _ => 0,
                },
                line_of_sight: v
                    .get("TestLineOfSight")
                    .and_then(|e| e.as_bool())
                    .unwrap_or(true),
            },
            "Stat" => {
                let t = |k: &str| match v.get(k).and_then(|x| x.as_str()) {
                    Some("Min") => 1,
                    Some("Max") => 2,
                    _ => 0,
                };
                let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_owned();
                Filter::Stat {
                    stat: s("Stat"),
                    target: t("StatTarget"),
                    relative: s("RelativeTo"),
                    relative_target: t("RelativeToTarget"),
                    range: match v.get("ValueRange").and_then(|r| r.as_array()) {
                        Some(r) if r.len() == 2 => [
                            r[0].as_f64().unwrap_or(0.0),
                            r[1].as_f64().unwrap_or(f64::MAX),
                        ],
                        _ => [0.0, f64::MAX],
                    },
                }
            }
            "Combat" => Filter::Combat {
                mode: v
                    .get("Mode")
                    .and_then(|m| m.as_str())
                    .unwrap_or("Attacking")
                    .to_owned(),
                sequence: v
                    .get("Sequence")
                    .and_then(|m| m.as_str())
                    .unwrap_or("")
                    .to_owned(),
                elapsed: match v.get("TimeElapsedRange").and_then(|r| r.as_array()) {
                    Some(r) if r.len() == 2 => [
                        r[0].as_f64().unwrap_or(0.0),
                        r[1].as_f64().unwrap_or(f32::MAX as f64),
                    ],
                    _ => [0.0, f32::MAX as f64],
                },
            },
            "ItemInHand" => Filter::ItemInHand {
                items: v
                    .get("Items")
                    .and_then(|a| a.as_array())
                    .into_iter()
                    .flatten()
                    .filter_map(|x| x.as_str().map(str::to_owned))
                    .collect(),
                hand: match v.get("Hand").and_then(|h| h.as_str()) {
                    Some("Main") => 0,
                    Some("OffHand") => 1,
                    _ => 2,
                },
            },
            "Attitude" => Filter::Attitude(
                v.get("Attitudes")
                    .and_then(|a| a.as_array())
                    .into_iter()
                    .flatten()
                    .filter_map(|a| a.as_str().and_then(Attitude::parse))
                    .collect(),
            ),
            "MovementState" => Filter::MovementState(
                v.get("State")
                    .and_then(|s| s.as_str())
                    .unwrap_or("")
                    .to_owned(),
            ),
            "Flock" => Filter::Flock(FlockStatus::parse(
                v.get("FlockStatus")
                    .and_then(|s| s.as_str())
                    .unwrap_or("Any"),
            )),
            other => {
                unsupported.push(format!("filter {other}"));
                Filter::Unsupported(other.to_owned())
            }
        }
    }

    /// The official cost order (cheap filters run first).
    pub fn cost(&self) -> i32 {
        match self {
            Filter::Not(f) => f.cost(),
            Filter::And(l) | Filter::Or(l) => {
                let mut c = 0.0f64;
                for (i, f) in l.iter().enumerate() {
                    c += f.cost() as f64 * (1.0 / 2f64.powi(i as i32));
                }
                c as i32
            }
            Filter::LineOfSight => 400,
            Filter::NpcGroup { .. } => 200,
            Filter::ViewSector(_) | Filter::ItemInHand { .. } => 300,
            Filter::Attitude(_) | Filter::MovementState(_) => 0,
            Filter::Flock(_) | Filter::Combat { .. } => 100,
            Filter::HeightDifference { .. } | Filter::Stat { .. } => 200,
            Filter::SpotsMe { .. } => 400,
            Filter::Unsupported(_) => 0,
        }
    }

    /// Whether `s` passes.
    pub fn passes(&self, s: &Seen, cx: &mut dyn FilterCx) -> bool {
        match self {
            Filter::Not(f) => !f.passes(s, cx),
            Filter::And(l) => l.iter().all(|f| f.passes(s, cx)),
            Filter::Or(l) => l.iter().any(|f| f.passes(s, cx)),
            Filter::LineOfSight => cx.sees(s),
            Filter::Attitude(list) => list.contains(&cx.attitude(s)),
            Filter::NpcGroup { include, exclude } => {
                (include.is_empty() || include.iter().any(|g| cx.in_group(s, g)))
                    && (exclude.is_empty() || !exclude.iter().any(|g| cx.in_group(s, g)))
            }
            Filter::ViewSector(cone) => *cone == 0.0 || cx.in_view(s, *cone),
            Filter::HeightDifference { range, eye } => {
                let me = cx.me();
                let pos = me[1] + if *eye { s.eye_height } else { 0.0 };
                let (lo, hi) = (s.position[1] + s.box_y[0], s.position[1] + s.box_y[1]);
                lo - pos < range[1] && hi - pos > range[0]
            }
            Filter::SpotsMe {
                angle,
                test,
                line_of_sight,
            } => {
                let me = cx.me();
                let seen = match test {
                    0 => {
                        in_view_sector(s.position[0], s.position[2], s.head.1, *angle, me[0], me[2])
                    }
                    1 => {
                        let cos = crate::trig::cos(*angle / 2.0);
                        if cos >= 1.0 {
                            true
                        } else {
                            let v = crate::trig::direction(s.head.0, s.head.1);
                            let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
                            let o = [
                                me[0] - s.position[0],
                                me[1] - s.position[1],
                                me[2] - s.position[2],
                            ];
                            let len = (o[0] * o[0] + o[1] * o[1] + o[2] * o[2]).sqrt();
                            len < 1.0e-6
                                || (v[0] * o[0] + v[1] * o[1] + v[2] * o[2]) / l > cos as f64 * len
                        }
                    }
                    _ => false,
                };
                seen && (!*line_of_sight || cx.seen_by(s))
            }
            Filter::Stat {
                stat,
                target,
                relative,
                relative_target,
                range,
            } => {
                let pick = |v: (f32, f32, f32), t: u8| match t {
                    1 => v.1,
                    2 => v.2,
                    _ => v.0,
                };
                match (cx.stat(s, stat), cx.stat(s, relative)) {
                    (Some(a), Some(b)) => {
                        let r = (pick(a, *target) / pick(b, *relative_target)) as f64;
                        r >= range[0] && r <= range[1]
                    }
                    _ => false,
                }
            }
            Filter::Combat {
                mode,
                sequence,
                elapsed,
            } => {
                let within = |t: f32| t as f64 >= elapsed[0] && t as f64 <= elapsed[1];
                s.combat.iter().any(|d| match mode.as_str() {
                    "Sequence" => d.attack == *sequence && within(d.elapsed),
                    "Charging" => d.charging && within(d.elapsed),
                    "Attacking" => d.melee || d.ranged,
                    "Melee" => d.melee,
                    "Ranged" => d.ranged,
                    "Blocking" => d.block,
                    "Any" => true,
                    _ => false,
                }) || mode == "None"
            }
            Filter::ItemInHand { items, hand } => {
                let m = |i: &Option<String>| {
                    i.as_ref()
                        .is_some_and(|id| !id.is_empty() && items.iter().any(|p| glob(p, id)))
                };
                match hand {
                    0 => m(&s.main_hand),
                    1 => m(&s.off_hand),
                    _ => m(&s.main_hand) || m(&s.off_hand),
                }
            }
            Filter::MovementState(state) => match state.as_str() {
                "Crouching" => s.crouching,
                _ => false,
            },
            Filter::Flock(st) => st.matches(s.flock),
            Filter::Unsupported(_) => false,
        }
    }
}

/// Whether the segment `from` → `to` passes no opaque block's boxes (sight
/// between eyes). Unknown blocks block sight.
pub fn line_of_sight(w: &dyn crate::collision::World, from: [f64; 3], to: [f64; 3]) -> bool {
    let d = [to[0] - from[0], to[1] - from[1], to[2] - from[2]];
    // Every cell the segment passes through (voxel traversal).
    let mut c = [
        from[0].floor() as i32,
        from[1].floor() as i32,
        from[2].floor() as i32,
    ];
    let end = [
        to[0].floor() as i32,
        to[1].floor() as i32,
        to[2].floor() as i32,
    ];
    let mut step = [0i32; 3];
    let mut t_max = [f64::INFINITY; 3];
    let mut t_delta = [f64::INFINITY; 3];
    for i in 0..3 {
        if d[i] > 0.0 {
            step[i] = 1;
            t_max[i] = ((c[i] + 1) as f64 - from[i]) / d[i];
            t_delta[i] = 1.0 / d[i];
        } else if d[i] < 0.0 {
            step[i] = -1;
            t_max[i] = (c[i] as f64 - from[i]) / d[i];
            t_delta[i] = -1.0 / d[i];
        }
    }
    loop {
        if !blocks_sight(w, c, from, d) {
            return false;
        }
        if c == end {
            return true;
        }
        let i = if t_max[0] <= t_max[1] && t_max[0] <= t_max[2] {
            0
        } else if t_max[1] <= t_max[2] {
            1
        } else {
            2
        };
        if t_max[i] > 1.0 {
            return true;
        }
        c[i] += step[i];
        t_max[i] += t_delta[i];
    }
}

/// `false` when the cell's block stops the segment.
fn blocks_sight(w: &dyn crate::collision::World, c: [i32; 3], from: [f64; 3], d: [f64; 3]) -> bool {
    let Some(cell) = w.cell(c[0], c[1], c[2]) else {
        return false;
    };
    if cell.id == 0 {
        return true;
    }
    let facts = w.block(cell.id);
    if facts.unknown {
        return false;
    }
    if facts.see_through {
        return true;
    }
    let o = if cell.filler != 0 {
        let f = crate::collision::unpack_filler(cell.filler);
        [c[0] - f[0], c[1] - f[1], c[2] - f[2]]
    } else {
        c
    };
    let boxes = w.boxes(cell.id, cell.rot);
    let list: Vec<crate::collision::Aabb> = if boxes.details.is_empty() {
        vec![boxes.overall]
    } else {
        boxes.details.clone()
    };
    for b in list {
        if segment_hits(from, d, [o[0] as f64, o[1] as f64, o[2] as f64], b) {
            return false;
        }
    }
    true
}

/// The ray `p + t·d` (t ≥ 0) meets the box at `at` with t ≤ 1.
fn segment_hits(p: [f64; 3], d: [f64; 3], at: [f64; 3], b: crate::collision::Aabb) -> bool {
    let (mut lo, mut hi) = (0.0f64, f64::MAX);
    for i in 0..3 {
        let (min, max) = (at[i] + b[i], at[i] + b[i + 3]);
        if d[i].abs() >= 1.0e-5 {
            let (t1, t2) = ((min - p[i]) / d[i], (max - p[i]) / d[i]);
            if t2 >= t1 {
                lo = lo.max(t1);
                hi = hi.min(t2);
            } else {
                lo = lo.max(t2);
                hi = hi.min(t1);
            }
            if lo > hi {
                return false;
            }
        } else if p[i] < min || p[i] > max {
            return false;
        }
    }
    lo >= 0.0 && lo <= 1.0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Combat filter reads the target's running attacks.
    #[test]
    fn combat_filter() {
        struct C;
        impl FilterCx for C {
            fn sees(&mut self, _s: &Seen) -> bool {
                true
            }
            fn attitude(&mut self, _s: &Seen) -> Attitude {
                Attitude::Neutral
            }
            fn in_group(&mut self, _s: &Seen, _g: &str) -> bool {
                false
            }
            fn in_view(&mut self, _s: &Seen, _c: f32) -> bool {
                true
            }
        }
        let f = |j: serde_json::Value| Filter::build(&j, &mut Vec::new());
        let mut t = Seen::default();
        let attacking = f(serde_json::json!({"Type": "Combat"}));
        let none = f(serde_json::json!({"Type": "Combat", "Mode": "None"}));
        assert!(!attacking.passes(&t, &mut C));
        assert!(none.passes(&t, &mut C));
        t.combat.push(crate::chains::CombatData {
            attack: "Root_Sword_Swing".into(),
            elapsed: 0.3,
            charging: true,
            melee: true,
            ..Default::default()
        });
        assert!(attacking.passes(&t, &mut C));
        // As on the official server, None passes whatever runs.
        assert!(none.passes(&t, &mut C));
        let seq = |lo: f64, hi: f64| {
            f(serde_json::json!({"Type": "Combat", "Mode": "Sequence",
                "Sequence": "Root_Sword_Swing", "TimeElapsedRange": [lo, hi]}))
        };
        assert!(seq(0.2, 0.5).passes(&t, &mut C));
        assert!(!seq(0.4, 0.5).passes(&t, &mut C));
        let ranged = f(serde_json::json!({"Type": "Combat", "Mode": "Ranged"}));
        assert!(!ranged.passes(&t, &mut C));
        let charging = f(serde_json::json!({"Type": "Combat", "Mode": "Charging",
            "TimeElapsedRange": [0.0, 1.0]}));
        assert!(charging.passes(&t, &mut C));
    }

    fn seen(id: u64, x: f64) -> Seen {
        Seen {
            id,
            position: [x, 0.0, 0.0],
            player: true,
            ..Seen::default()
        }
    }

    #[test]
    fn refreshes_every_fifth_of_a_second_nearest_first() {
        let mut c = Cache::new(0.5);
        c.require(true, 7.5);
        assert_eq!(c.player_radius, 8);
        let far = |_: f64, _: bool| vec![seen(1, 5.0), seen(2, 3.0), seen(3, 8.0)];
        c.tick(0.05, [0.0; 3], &far, &|_| Vec::new());
        assert_eq!(c.closest(true, 0.0, 10.0, |_| true), None);
        c.tick(0.05, [0.0; 3], &far, &|_| Vec::new());
        // Nearest first; 8 blocks is outside the 8-block search radius.
        assert_eq!(c.players, vec![(9.0, 2), (25.0, 1)]);
        assert_eq!(c.closest(true, 0.0, 10.0, |id| id != 2), Some(1));
        // Range 5 compares whole squared distances: 25 is not < 25.
        assert_eq!(c.closest(true, 0.0, 5.0, |id| id != 2), None);
        assert_eq!(c.closest(true, 4.0, 10.0, |_| true), Some(1));
        // The next refresh is 0.2 s later.
        let none = |_: f64, _: bool| Vec::new();
        c.tick(0.15, [0.0; 3], &none, &|_| Vec::new());
        assert_eq!(c.players.len(), 2);
        c.tick(0.06, [0.0; 3], &none, &|_| Vec::new());
        assert!(c.players.is_empty());
    }
}

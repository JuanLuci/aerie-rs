//! An NPC's brain (spec 41): the instruction tree of its role, run once per
//! tick before its motion controller steers. Built from the expanded role
//! tree (`aerie_assets::registries::npc_brain`). Semantics follow the
//! official server: sensors and actions may fire "once" until the state
//! changes, an instruction runs the first matching child (or all with
//! `Continue`), `Random` picks a weighted child for a while, tree mode lets
//! a parent continue past a child whose children all failed, action lists
//! can be blocking (one action after the other) or atomic (all or none),
//! states have sub-states and state changes can run transition actions
//! first.

use std::collections::HashMap;

use serde_json::Value;

use crate::sense::{Attitude, Cache, Filter, FilterCx, Seen};
use crate::walk::Steering;

/// A state reference: the role's (main, sub, any sub) or a component's
/// local one.
#[derive(Clone, Debug, PartialEq)]
pub enum StateRef {
    Role {
        main: String,
        sub: String,
        any_sub: bool,
    },
    Local {
        component: String,
        sub: String,
    },
}

fn state_ref(v: &Value) -> Option<StateRef> {
    if let Some(c) = v.get("Local").and_then(Value::as_str) {
        return Some(StateRef::Local {
            component: c.to_owned(),
            sub: v.get("Sub")?.as_str()?.to_owned(),
        });
    }
    Some(StateRef::Role {
        main: v.get("Main")?.as_str()?.to_owned(),
        sub: v.get("Sub")?.as_str()?.to_owned(),
        any_sub: v
            .get("DefaultSub")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

/// Random numbers the brain draws.
pub trait Rng {
    /// Uniform in [0, 1).
    fn next(&mut self) -> f64;
}

/// What sensors and actions see and change outside the brain.
pub trait World {
    /// Plays (or clears, `None`) an animation in a slot.
    fn play_animation(&mut self, _slot: &str, _animation: Option<&str>) {}
    /// The world's game time (seconds, nanoseconds since its epoch).
    fn game_time(&self) -> (i64, i64) {
        (0, 0)
    }
    /// Whether the day time (fraction of the day) is within [min, max],
    /// scaled by the day/night lengths when `scaled`.
    fn day_time_within(&self, _min: f64, _max: f64, _scaled: bool) -> bool {
        false
    }
    /// The NPC's position and body rotation (pitch, yaw).
    fn position(&self) -> [f64; 3] {
        [0.0; 3]
    }
    /// Whether the NPC's last attack still runs or its pause lasts.
    fn executing_attack(&self) -> bool {
        false
    }
    /// Whether it is backing away from (or strafing around) a target.
    fn backing_away(&self) -> bool {
        false
    }
    /// The path finder's navigation state, throttled time and the
    /// target's squared move since the last path.
    fn nav(&self) -> (u8, f64, f64) {
        (crate::walk::nav::INIT, 0.0, 0.0)
    }
    /// Sends a beacon message to a creature, about `target`, lasting
    /// `age` seconds.
    fn beacon(&mut self, _to: u64, _message: &str, _target: u64, _age: f64) {}
    /// What aiming needs of the projectile the attack throws (the first
    /// step of its chain tagged as the aiming reference), for the named
    /// root interaction or else the held weapon's of the type (spec 51).
    fn ballistic(&self, _attack: Option<&str>, _ty: &str) -> Option<crate::aim::Ballistic> {
        None
    }
    /// Starts an attack: the named root interaction (else the held
    /// weapon's of the type), charging for `charge_for` seconds, then no
    /// new attack for `pause` seconds.
    fn attack(
        &mut self,
        attack: Option<&str>,
        ty: &str,
        charge_for: f64,
        pause: f64,
        friendly: bool,
    ) {
        let _ = (attack, ty, charge_for, pause, friendly);
    }
    fn rotation(&self) -> (f32, f32) {
        (0.0, 0.0)
    }
    fn leash(&self) -> [f64; 3] {
        [0.0; 3]
    }
    fn set_leash(&mut self, _at: [f64; 3], _pitch: f32, _yaw: f32) {}
    fn set_crouching(&mut self, _on: bool) {}
    /// Whether the NPC is in a flock, and leads it.
    fn flock(&self) -> Option<bool> {
        None
    }
    /// Sends a beacon message to the NPC's flock (or only its leader),
    /// itself included or not; `age` -1 never expires.
    fn flock_beacon(
        &mut self,
        _message: &str,
        _target: Option<u64>,
        _age: f64,
        _to_self: bool,
        _leader_only: bool,
    ) {
    }
    /// The leader of the NPC's flock.
    fn flock_leader(&self) -> Option<Seen> {
        None
    }
    /// Joins `target`'s flock, makes it join the NPC's, or makes a new
    /// flock of both (a request the world carries out after the tick).
    fn join_flock(&mut self, _target: u64) {}
    /// The players (or NPCs) within `radius` of the NPC, itself excluded.
    fn near(&self, _radius: f64, _players: bool) -> Vec<Seen> {
        Vec::new()
    }
    /// Dropped items within `radius` (as entities: `main_hand` is the item).
    fn near_items(&self, _radius: f64) -> Vec<Seen> {
        Vec::new()
    }
    /// A dropped item by id, if it is still there.
    fn item(&self, _id: u64) -> Option<Seen> {
        None
    }
    /// Takes a dropped item away (picked up and destroyed).
    fn take_item(&mut self, _id: u64) {}
    /// An entity by id, if it still exists.
    fn entity(&self, _id: u64) -> Option<Seen> {
        None
    }
    /// The NPC's own role and eye height.
    fn role(&self) -> String {
        String::new()
    }
    fn eye_height(&self) -> f64 {
        0.0
    }
    /// The attitude the role's attitude group (or a shared spawn lineage)
    /// gives towards `target`, if any (the role defaults apply otherwise).
    fn attitude(&self, _group: Option<&str>, _target: &Seen) -> Option<Attitude> {
        None
    }
    /// Whether `target` is a member of an NPC group.
    fn in_group(&self, _group: &str, _target: &Seen) -> bool {
        false
    }
    /// The yaw the NPC's head faces.
    fn head_yaw(&self) -> f32 {
        self.rotation().1
    }
    /// The pitch the NPC's head faces.
    fn head_pitch(&self) -> f32 {
        0.0
    }
    /// What an Eval expression reads: whether the NPC's movement is
    /// obstructed (`blocked`) and its health as a fraction of its range
    /// (`health`, 0 to 1).
    fn eval_scope(&self) -> (bool, f32) {
        (false, 0.0)
    }
    /// An entity's stat by name: value, minimum, maximum.
    fn stat(&self, id: u64, name: &str) -> Option<(f32, f32, f32)> {
        let _ = (id, name);
        None
    }
    /// The NPC's own entity id.
    fn id(&self) -> u64 {
        0
    }
    /// Whether the NPC has a stat of that name.
    fn has_stat(&self, _name: &str) -> bool {
        false
    }
    /// Sets (or adds to) one of the NPC's stats.
    fn set_stat(&mut self, _name: &str, _value: f32, _add: bool) {}
    /// Takes the NPC out of its flock.
    fn leave_flock(&mut self) {}
    /// Spawns particles: on the NPC's model, or (`Sensor` particles) as a
    /// world particle at `at`.
    fn spawn_particles(&mut self, _p: &Particles, _at: [f64; 3]) {}
    /// Runs an Inventory action on `target` (`None`: the NPC itself).
    fn inventory(&mut self, _target: Option<u64>, _action: &Inventory) {}
    /// Whether nothing opaque lies between two points.
    fn line_of_sight(&self, _from: [f64; 3], _to: [f64; 3]) -> bool {
        true
    }
}

/// A named timer of an NPC.
#[derive(Clone, Debug, Default)]
pub struct Timer {
    pub value: f64,
    min_restart: f64,
    max: f64,
    rate: f64,
    repeating: bool,
    /// 0 stopped, 1 running, 2 paused.
    state: u8,
    initialised: bool,
}

impl Timer {
    /// One tick of `dt` seconds.
    pub fn tick(&mut self, dt: f32, rng: &mut dyn Rng) {
        if self.state == 1 {
            self.value -= dt as f64 * self.rate;
            if self.value <= 0.0 {
                if self.repeating {
                    let offset = self.value;
                    self.restart(rng);
                    self.value -= offset;
                } else {
                    self.state = 0;
                    self.value = 0.0;
                }
            }
        }
    }

    fn restart(&mut self, rng: &mut dyn Rng) {
        self.value = self.min_restart + rng.next() * (self.max - self.min_restart);
        self.state = 1;
    }
}

/// An ISO-8601 duration ("PT6H", "P1DT2H30M", "PT45.5S") in seconds.
fn duration(s: &str) -> Option<f64> {
    let s = s.strip_prefix('P')?;
    let (days, time) = match s.split_once('T') {
        Some((d, t)) => (d, t),
        None => (s, ""),
    };
    let mut total = 0.0;
    let mut num = String::new();
    for c in days.chars() {
        match c {
            'D' => {
                total += num.parse::<f64>().ok()? * 86400.0;
                num.clear();
            }
            'W' => {
                total += num.parse::<f64>().ok()? * 7.0 * 86400.0;
                num.clear();
            }
            _ => num.push(c),
        }
    }
    for c in time.chars() {
        let unit = match c {
            'H' => 3600.0,
            'M' => 60.0,
            'S' => 1.0,
            _ => {
                num.push(c);
                continue;
            }
        };
        total += num.parse::<f64>().ok()? * unit;
        num.clear();
    }
    Some(total)
}

/// The role's states.
#[derive(Clone, Debug, Default)]
pub struct States {
    pub main: String,
    pub sub: String,
    /// Component-local machines: id → (current sub-state, default, reset on
    /// state change).
    pub locals: HashMap<String, (String, String, bool)>,
    need_clear_once: bool,
    pub clear_head_motion: bool,
    pub clear_body_motion: bool,
    /// Transition actions to run (index into the transition lists).
    running: Option<usize>,
    /// (from, to) → transition list index.
    edges: HashMap<(String, String), usize>,
    /// Named alarms: the game time they go off at, `None` unset.
    pub alarms: HashMap<String, Option<(i64, i64)>>,
    /// Named timers.
    pub timers: HashMap<String, Timer>,
    /// Named flags (unset is false).
    pub flags: HashMap<String, bool>,
    /// Marked entities by target slot.
    pub marked: HashMap<String, u64>,
    /// Damage taken since the last tick (cleared after it).
    pub damage: DamageData,
    /// Who it remembers, when its role has a combat balance asset.
    pub memory: Option<TargetMemory>,
    /// Aiming data by instruction (those with an Aim head motion).
    pub aims: HashMap<usize, Aiming>,
    /// NPC groups whose damage is ignored unless a sensor asks for it.
    pub disable_damage_groups: Vec<String>,
    /// Stored positions by slot. A slot never stored reads as the origin,
    /// as the official server allocates them zeroed.
    pub positions: HashMap<String, [f64; 3]>,
    /// Beacon messages the role listens to: message → (target, age left,
    /// queued). Messages it has no sensor for are not kept.
    pub beacons: HashMap<String, (Option<u64>, f64, bool)>,
    /// Line of sight results by entity, kept for about 0.1 s.
    pub los: HashMap<u64, bool>,
    /// Inverse line of sight results (from the entity to the NPC).
    pub los_back: HashMap<u64, bool>,
    /// Whether a friend stands in the line to a target, kept as long.
    pub friend_in_line: HashMap<u64, bool>,
    /// A RecomputePath action ran this tick.
    pub recompute_path: bool,
    pub los_ttl: f32,
    /// Attitudes by entity, cleared every 0.1 s.
    pub attitudes: HashMap<u64, Attitude>,
    pub attitude_clear: f64,
    /// Overridden attitudes by entity (attitude, seconds left).
    pub attitude_overrides: HashMap<u64, (Attitude, f64)>,
    pub attitude_group: Option<String>,
    pub default_player_attitude: Option<Attitude>,
    pub default_npc_attitude: Option<Attitude>,
    /// Instruction resets waiting for the next tick (names; empty = all).
    pending_reset: Vec<Vec<String>>,
    /// Delayed particles: (seconds left, particles, position).
    pending_particles: Vec<(f64, Particles, [f64; 3])>,
}

impl States {
    /// Sets the role's state (`clear_once` resets the "once" flags next tick).
    pub fn set(&mut self, main: &str, sub: &str, clear_once: bool, skip_transition: bool) {
        let old = std::mem::replace(&mut self.main, main.to_owned());
        self.sub = sub.to_owned();
        if clear_once {
            self.need_clear_once = true;
        }
        if !skip_transition && old != main {
            self.running = self.edges.get(&(old, main.to_owned())).copied();
        }
    }
}

/// Transition action lists by (from, to) state, highest priority first.
#[derive(Clone, Debug, Default)]
pub struct Transitions {
    edges: HashMap<(String, String), usize>,
    lists: Vec<Vec<(i64, usize)>>,
    actions: Vec<Actions>,
    current: Vec<usize>,
}

/// Damage the NPC took since its last tick, as the official damage data
/// keeps it: by attacker and by cause, the attacker that dealt the most.
#[derive(Clone, Debug, Default)]
pub struct Suffered {
    /// Attackers in the order they first hit, with their damage.
    pub by_attacker: Vec<(u64, f64)>,
    pub by_cause: HashMap<String, f64>,
    max: f64,
    pub most: Option<u64>,
}

impl Suffered {
    fn record(&mut self, cause: &str, attacker: Option<u64>, amount: f64) {
        *self.by_cause.entry(cause.to_owned()).or_default() += amount;
        if let Some(a) = attacker {
            let d = match self.by_attacker.iter_mut().find(|(i, _)| *i == a) {
                Some(e) => {
                    e.1 += amount;
                    e.1
                }
                None => {
                    self.by_attacker.push((a, amount));
                    amount
                }
            };
            if d > self.max {
                self.max = d;
                self.most = Some(a);
            }
        }
    }

    fn has(&self, cause: &str) -> bool {
        self.by_cause.get(cause).is_some_and(|d| *d > 0.0)
    }
}

/// Who a combat creature remembers (roles with a combat balance asset):
/// hostiles and friendlies with the seconds left, in the order first met,
/// and the closest hostile of the last collecting scan.
#[derive(Clone, Debug, Default)]
pub struct TargetMemory {
    pub duration: f32,
    pub hostiles: Vec<(u64, f32)>,
    pub friendlies: Vec<(u64, f32)>,
    pub closest: Option<u64>,
}

impl TargetMemory {
    pub fn new(duration: f32) -> Self {
        TargetMemory {
            duration,
            ..Default::default()
        }
    }

    fn remember(list: &mut Vec<(u64, f32)>, id: u64, duration: f32) {
        match list.iter_mut().find(|e| e.0 == id) {
            Some(e) => e.1 = duration,
            None => list.push((id, duration)),
        }
    }

    pub fn remember_hostile(&mut self, id: u64) {
        Self::remember(&mut self.hostiles, id, self.duration);
    }

    pub fn remember_friendly(&mut self, id: u64) {
        Self::remember(&mut self.friendlies, id, self.duration);
    }

    /// Before the behaviour: forgets targets gone, dead or no longer
    /// detectable, and those whose time ran out.
    fn tick(&mut self, dt: f32, world: &dyn World) {
        let valid = |id: u64| world.entity(id).is_some_and(|t| !t.dead);
        for list in [&mut self.hostiles, &mut self.friendlies] {
            for i in (0..list.len()).rev() {
                if !valid(list[i].0) {
                    list.remove(i);
                    continue;
                }
                list[i].1 -= dt;
                if list[i].1 <= 0.0 {
                    list.remove(i);
                }
            }
        }
        if self.closest.is_some_and(|c| !valid(c)) {
            self.closest = None;
        }
    }
}

/// What an Aim head motion tells the attacks of its instruction: the
/// orientation to aim at, whether it is a solution (towards a target),
/// the target, and the charge distance and hit angle an attack asked for.
///
/// A ranged attack whose projectile falls (spec 51) aims with two
/// solutions, the flatter and the higher arc (`yaws`, `pitches`, flatter
/// first), and uses one (`flat`).
#[derive(Clone, Debug, Default)]
pub struct Aiming {
    pub yaws: [f32; 2],
    pub pitches: [f32; 2],
    pub have_orientation: bool,
    pub have_solution: bool,
    pub target: Option<u64>,
    pub charge_distance: f64,
    pub hit_angle: f64,
    pub have_attacked: bool,
    /// The projectile of the attack that claimed it, when it throws one.
    pub ballistic: Option<crate::aim::Ballistic>,
    /// The flatter arc is used (else the higher one).
    pub flat: bool,
    /// How far forward the projectile starts, taken off the horizontal
    /// distance unless the offset turns with the pitch.
    depth_offset: f64,
    pitch_adjust_offset: bool,
    /// The target aimed at last, and the random point picked on it (or
    /// the miss), kept until the next shot.
    last_target: Option<u64>,
    target_offset: [f64; 3],
    spread_offset: [f64; 3],
}

impl Aiming {
    fn oriented(&self) -> bool {
        self.have_orientation || self.have_solution
    }

    fn arc(&self) -> usize {
        if self.flat { 0 } else { 1 }
    }

    pub fn yaw(&self) -> f32 {
        self.yaws[self.arc()]
    }

    pub fn pitch(&self) -> f32 {
        self.pitches[self.arc()]
    }

    fn set_orientation(&mut self, yaw: f32, pitch: f32) {
        self.yaws = [yaw; 2];
        self.pitches = [pitch; 2];
        self.have_orientation = true;
    }

    fn clear_solution(&mut self) {
        self.have_orientation = false;
        self.have_solution = false;
        self.target = None;
    }

    /// Aims with a projectile: a new solution is needed.
    fn require_ballistic(&mut self, b: crate::aim::Ballistic) {
        self.ballistic = Some(b);
        self.have_solution = false;
        self.have_orientation = false;
    }

    fn require_close_combat(&mut self) {
        self.ballistic = None;
        self.have_solution = false;
        self.have_orientation = false;
    }

    fn set_depth_offset(&mut self, depth: f64, pitch_adjust: bool) {
        self.depth_offset = depth;
        self.pitch_adjust_offset = depth != 0.0 && pitch_adjust;
    }

    /// The orientation towards (x, y, z) from the start: straight at it,
    /// or the two arcs that land on it with a projectile. None when the
    /// projectile cannot reach (or the target is where it starts).
    fn compute_solution(&mut self, mut x: f64, y: f64, mut z: f64) -> bool {
        let mut xxzz = x * x + z * z;
        if xxzz + y * y < 1.0e-4 {
            self.have_solution = false;
            return false;
        }
        let Some(b) = self.ballistic else {
            self.yaws = [crate::trig::normalize_turn(crate::trig::heading_from(x, z)); 2];
            self.pitches = [crate::trig::pitch_from(x, y, z); 2];
            self.have_solution = true;
            return true;
        };
        if !self.pitch_adjust_offset && xxzz > self.depth_offset * self.depth_offset {
            let len = xxzz.sqrt();
            let scale = (len - self.depth_offset) / len;
            x *= scale;
            z *= scale;
            xxzz = (len - self.depth_offset) * (len - self.depth_offset);
        }
        match crate::aim::pitches(xxzz.sqrt(), y, b.muzzle, b.gravity) {
            Some(p) => {
                self.pitches = p;
                self.yaws = [crate::trig::normalize_turn(crate::trig::heading_from(x, z)); 2];
                self.have_solution = true;
            }
            None => self.have_solution = false,
        }
        self.have_solution
    }

    /// Whether an attack facing `yaw` and `pitch` is on target: a melee
    /// one within `hit_angle` of the aim's yaw, a ranged one within 0.1
    /// of its yaw and pitch.
    fn on_target(&self, yaw: f32, pitch: f32, hit_angle: f64) -> bool {
        if !self.oriented() {
            return false;
        }
        let d = crate::trig::turn_angle(yaw, self.yaw()) as f64;
        if self.ballistic.is_none() {
            return -hit_angle <= d && d <= hit_angle;
        }
        let dp = crate::trig::turn_angle(pitch, self.pitch()) as f64;
        (-0.1..=0.1).contains(&dp) && (-0.1..=0.1).contains(&d)
    }
}

/// All damage, and the direct part (no damage over time).
#[derive(Clone, Debug, Default)]
pub struct DamageData {
    pub all: Suffered,
    pub direct: Suffered,
    /// Entities it killed, and where they were.
    pub kills: Vec<(u64, [f64; 3])>,
}

impl DamageData {
    fn get(&self, dot: bool) -> &Suffered {
        if dot { &self.all } else { &self.direct }
    }
}

/// Things a sensor tells the motions and actions of its instruction.
#[derive(Clone, Debug, Default)]
pub struct Info {
    pub position: Option<[f64; 3]>,
    /// The entity the position is of.
    pub target: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct Sensor {
    once: bool,
    triggered: bool,
    kind: SensorKind,
    pub info: Info,
    /// And, Or, Not: the target slot cleared when the sensor fails
    /// (`AutoUnlockTargetSlot`); Not: the slot whose entity it reports when
    /// it matches (`UseTargetSlot`).
    slots: Option<Box<(Option<String>, Option<String>)>>,
}

#[derive(Clone, Debug)]
enum SensorKind {
    Any,
    Not(Box<Sensor>),
    And(Vec<Sensor>),
    Or(Vec<Sensor>),
    State(StateRef),
    /// 0 set, 1 unset, 2 passed.
    Alarm {
        name: String,
        state: u8,
        clear: bool,
    },
    Time {
        min: f64,
        max: f64,
        check_day: bool,
        check_year: bool,
        scaled: bool,
    },
    SelfSensor {
        flock: Option<String>,
        /// Its other filters, applied to the NPC itself.
        filters: Vec<Filter>,
    },
    Leash {
        range: f64,
    },
    /// state: 0 any, 1 running, 2 paused, 3 stopped.
    Timer {
        name: String,
        state: u8,
        range: [f64; 2],
    },
    Flag {
        name: String,
        value: bool,
    },
    /// Mob / Player: the nearest entity the filters accept.
    Entity(Box<EntitySensor>),
    /// The entity in a target slot, if within range and accepted.
    Target {
        slot: String,
        range: f64,
        auto_unlock: bool,
        filters: Vec<Filter>,
    },
    /// The NPC's flock leader (its position and entity).
    FlockLeader,
    /// The nearest dropped item in range the filters accept.
    DroppedItem {
        range: f64,
        items: Vec<String>,
        view: f32,
        los: bool,
    },
    /// A queued beacon message's target within range (marked in a slot).
    Beacon {
        message: String,
        range: f64,
        slot: Option<String>,
        consume: bool,
    },
    /// Whether the NPC remembers any hostile.
    HasHostileMemory,
    /// Whether it is backing away from a target.
    BackingAway,
    /// A boolean expression over the NPC's sensor scope (an expression
    /// that does not parse never matches).
    Eval(Option<aerie_assets::npc_expr::Expr>),
    /// How many entities (players when the groups allow them, NPCs in the
    /// included and none of the excluded groups) are within a distance
    /// range: within the count range.
    Count {
        count: [i64; 2],
        range: [f64; 2],
        include: Vec<String>,
        exclude: Vec<String>,
    },
    /// The path finder's state: one of these (any when empty), throttled
    /// for at least this long, the target moved at least this far
    /// (squared).
    Nav {
        states: Vec<u8>,
        throttle: f64,
        delta2: f64,
    },
    /// Damage taken since the last tick: combat (from an attacker, marked
    /// in a slot) or by cause.
    Damage {
        combat: bool,
        friendly: bool,
        dot: bool,
        drowning: bool,
        environment: bool,
        other: bool,
        slot: Option<String>,
    },
    /// A stored position (or a marked entity's) within [min, range].
    ReadPosition {
        slot: String,
        marked: bool,
        min: f64,
        range: f64,
    },
    /// The NPC killed something since the last tick (the entity in the
    /// slot, if one is given): where it died.
    Kill(Option<String>),
    /// A sensor type not supported yet: never matches.
    Unsupported(String),
}

#[derive(Clone, Debug)]
pub struct Action {
    once: bool,
    triggered: bool,
    active: bool,
    kind: ActionKind,
}

#[derive(Clone, Debug)]
enum ActionKind {
    Nothing,
    State {
        to: StateRef,
        clear_once: bool,
        clear_head: bool,
        clear_body: bool,
    },
    ParentState {
        main: String,
        sub: String,
        clear_head: bool,
        clear_body: bool,
    },
    Timeout {
        delay: Delay,
        delay_after: bool,
        action: Option<Box<Action>>,
    },
    PlayAnimation {
        slot: String,
        animation: Option<String>,
    },
    /// `None` cancels.
    SetAlarm {
        name: String,
        range: Option<[f64; 2]>,
    },
    SetLeash {
        to_current: bool,
        to_target: bool,
    },
    ResetInstructions(Vec<String>),
    Crouch(bool),
    TimerStart {
        name: String,
        start: [f64; 2],
        restart: [f64; 2],
        rate: f64,
        repeating: bool,
    },
    TimerRestart(String),
    /// A nested action list.
    Sequence(Actions),
    SetFlag {
        name: String,
        value: bool,
    },
    /// Clears a target slot.
    ReleaseTarget(String),
    /// Stores the sensed position in a slot.
    StorePosition(String),
    /// Overrides the NPC's attitude towards the sensed entity for a while.
    OverrideAttitude {
        attitude: Option<Attitude>,
        duration: f64,
    },
    /// Marks the sensed entity in a slot (clears it without one).
    SetMarkedTarget(String),
    /// Remembers the sensed entity as hostile (with a target memory).
    AddToHostileMemory,
    /// Makes the path finder compute a new path this tick.
    RecomputePath,
    /// Changes what the NPC (or its target) holds or carries.
    Inventory(Inventory),
    /// Starts an attack chain (when no attack runs or pauses).
    Attack {
        attack: Option<String>,
        ty: String,
        charge_for: f64,
        pause: [f64; 2],
        friendly: bool,
        aiming_time: [f64; 2],
        skip_aiming: bool,
        /// Half the melee cone, radians.
        cone: f64,
        charge_distance: f64,
        line_of_sight: bool,
        /// Holds fire while a friend stands in the line to the target.
        avoid_friendly_fire: bool,
        /// Which arc a ranged attack uses, and whether its last was the
        /// flatter one.
        ballistic_mode: crate::aim::Mode,
        ballistic_short: bool,
        ready: bool,
        aiming_left: f64,
    },
    /// One of weighted actions, picked among those that can run and kept
    /// until it finishes.
    Random {
        actions: Vec<(f64, Action)>,
        available: Vec<usize>,
        total: f64,
        current: Option<usize>,
    },
    JoinFlock,
    LeaveFlock,
    /// Sets (or adds to) one of the NPC's stats.
    SetStat {
        stat: String,
        value: f32,
        add: bool,
    },
    SpawnParticles {
        particles: Particles,
        /// The optional `Delay` range (seconds).
        delay: [f64; 2],
    },
    /// Takes the sensed dropped item (or, hoovering, the nearest matching
    /// one) within range, then waits its delay.
    PickUp {
        range: f64,
        items: Vec<String>,
        hoover: bool,
        delay: Delay,
    },
    FlockBeacon {
        message: String,
        slot: Option<String>,
        age: f64,
        to_self: bool,
        leader_only: bool,
    },
    /// Sends a message to the creatures of some groups within range (all,
    /// or `count` of them picked at random), about the entity in a slot
    /// (the sender itself without one).
    Beacon {
        message: String,
        range: f64,
        groups: Vec<String>,
        slot: Option<String>,
        age: f64,
        count: i64,
    },
    Unsupported(String),
}

/// Particles a SpawnParticles action spawns.
/// An Inventory action's operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InventoryOp {
    Add,
    Remove,
    Equip,
    ClearHeldItem,
    RemoveHeldItem,
    SetHotbar,
    EquipHotbar,
    SetOffHand,
    EquipOffHand,
}

impl InventoryOp {
    fn parse(s: &str) -> Option<InventoryOp> {
        Some(match s {
            "Add" => InventoryOp::Add,
            "Remove" => InventoryOp::Remove,
            "Equip" => InventoryOp::Equip,
            "ClearHeldItem" => InventoryOp::ClearHeldItem,
            "RemoveHeldItem" => InventoryOp::RemoveHeldItem,
            "SetHotbar" => InventoryOp::SetHotbar,
            "EquipHotbar" => InventoryOp::EquipHotbar,
            "SetOffHand" => InventoryOp::SetOffHand,
            "EquipOffHand" => InventoryOp::EquipOffHand,
            _ => return None,
        })
    }

    /// Operations that need no item.
    fn item_free(self) -> bool {
        matches!(
            self,
            InventoryOp::ClearHeldItem
                | InventoryOp::RemoveHeldItem
                | InventoryOp::EquipHotbar
                | InventoryOp::EquipOffHand
        )
    }
}

/// An Inventory action: what to do, with which item, how many, on whom
/// (the sensed target or the NPC itself) and in which slot.
#[derive(Clone, Debug, PartialEq)]
pub struct Inventory {
    pub op: InventoryOp,
    pub item: Option<String>,
    pub count: i32,
    pub use_target: bool,
    pub slot: i8,
}

#[derive(Clone, Debug)]
pub struct Particles {
    pub system: String,
    /// Players within this distance see them.
    pub range: f64,
    pub scale: f32,
    /// From the NPC's feet, turned by its yaw (Self), or added to the
    /// sensed position (Sensor).
    pub offset: [f64; 3],
    pub node: Option<String>,
    pub detached: bool,
    /// At the sensed position (a world particle) instead of on the model.
    pub sensor: bool,
}

/// A random delay (the `Delay` range of an action).
#[derive(Clone, Debug)]
struct Delay {
    range: [f64; 2],
    left: f64,
    delaying: bool,
}

impl Delay {
    fn prepare(&mut self, rng: &mut dyn Rng) {
        self.left = self.range[0] + rng.next() * (self.range[1] - self.range[0]);
        self.delaying = false;
    }

    fn clear(&mut self) {
        self.left = 0.0;
        self.delaying = false;
    }
}

#[derive(Clone, Debug, Default)]
pub struct Actions {
    list: Vec<Action>,
    blocking: bool,
    atomic: bool,
    index: usize,
}

/// A body motion (what the instruction steers the body with).
pub type Body = crate::motions::Motion;

#[derive(Clone, Debug)]
pub enum Head {
    /// Look at the sensed target's eyes.
    Watch {
        relative_turn_speed: f64,
    },
    /// Aim at the sensed target (within its hit box's height), telling
    /// the instruction's attacks where it aims. Spread, hit probability
    /// and deflection only matter for ranged (ballistic) attacks.
    Aim {
        relative_turn_speed: f64,
        /// How far a missed shot may go (a ranged attack's).
        spread: f64,
        /// The chance a ranged shot is aimed at the target's box.
        hit_probability: f64,
    },
    Unsupported(String),
}

#[derive(Clone, Debug)]
struct Node {
    name: Option<String>,
    sensor: Sensor,
    children: Vec<usize>,
    body: Option<Body>,
    head: Option<Head>,
    actions: Actions,
    continue_after: bool,
    weight: f64,
    tree_mode: bool,
    invert_tree_mode: bool,
    parent_tree_step: Option<usize>,
    random: Option<RandomPick>,
}

#[derive(Clone, Debug)]
struct RandomPick {
    reset_on_state_change: bool,
    execute_for: [f64; 2],
    timeout: f64,
    current: Option<usize>,
}

/// A brain: the tree and what it is doing.
#[derive(Clone, Debug)]
pub struct Brain {
    nodes: Vec<Node>,
    root: usize,
    pub states: States,
    pub transitions: Transitions,
    tree_mode_step: Option<usize>,
    next_body: Option<usize>,
    next_head: Option<usize>,
    last_body: Option<usize>,
    last_head: Option<usize>,
    /// Component types the tree uses that are not supported yet.
    pub unsupported: Vec<String>,
    /// Who is near (refreshed by `sense`).
    pub cache: Cache,
    /// Node matches of the last tick, when tracing (tests).
    pub trace: Option<Vec<String>>,
    /// The role's combat balance asset, when it has one.
    pub combat_config: Option<String>,
    /// The actions that can wait (a timeout or a pick-up delay), by node
    /// and by transition list, and their place in it: only their delays
    /// tick.
    delay_nodes: Vec<(usize, usize)>,
    delay_lists: Vec<(usize, usize)>,
}

fn kind_name(k: &SensorKind) -> &'static str {
    match k {
        SensorKind::Any => "Any",
        SensorKind::Not(_) => "Not",
        SensorKind::And(_) => "And",
        SensorKind::Or(_) => "Or",
        SensorKind::State(_) => "State",
        SensorKind::Entity(_) => "Mob",
        SensorKind::Target { .. } => "Target",
        SensorKind::Timer { .. } => "Timer",
        SensorKind::Unsupported(_) => "Unsupported",
        _ => "",
    }
}

#[derive(Clone, Debug)]
pub struct EntitySensor {
    min: f64,
    range: f64,
    players: bool,
    npcs: bool,
    exclude_own: bool,
    lock: bool,
    slot: String,
    auto_unlock: bool,
    only_locked: bool,
    ignored: Option<String>,
    include_dead: bool,
    filters: Vec<Filter>,
    /// Attitude prioritiser: attitudes best first.
    priority: Option<Vec<Attitude>>,
    /// A combat target collector: every match is remembered (hostile or
    /// friendly) when the NPC has a target memory.
    collect: bool,
}

// ---- building ---------------------------------------------------------------

fn b(v: &Value, k: &str, d: bool) -> bool {
    v.get(k).and_then(Value::as_bool).unwrap_or(d)
}

fn range(v: Option<&Value>, d: [f64; 2]) -> [f64; 2] {
    match v {
        Some(Value::Array(a)) if a.len() == 2 => {
            [a[0].as_f64().unwrap_or(d[0]), a[1].as_f64().unwrap_or(d[1])]
        }
        Some(x) if x.is_number() => {
            let n = x.as_f64().unwrap_or(d[0]);
            [n, n]
        }
        _ => d,
    }
}

struct Builder<'a> {
    nodes: Vec<Node>,
    unsupported: &'a mut Vec<String>,
}

impl Builder<'_> {
    fn note(&mut self, what: &str, ty: &str) -> String {
        let s = format!("{what} {ty}");
        if !self.unsupported.contains(&s) {
            self.unsupported.push(s.clone());
        }
        s
    }

    fn filters(&mut self, v: &Value) -> Vec<Filter> {
        v.get("Filters")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|f| f.get("Enabled").and_then(Value::as_bool) != Some(false))
            .map(|f| Filter::build(f, self.unsupported))
            .collect()
    }

    fn sensor(&mut self, v: Option<&Value>) -> Sensor {
        let Some(v) = v.filter(|v| v.is_object()) else {
            return Sensor {
                once: false,
                triggered: false,
                kind: SensorKind::Any,
                info: Info::default(),
                slots: None,
            };
        };
        let ty = v.get("Type").and_then(Value::as_str).unwrap_or("");
        let kind = match ty {
            "Any" => SensorKind::Any,
            "Not" => SensorKind::Not(Box::new(self.sensor(v.get("Sensor")))),
            "And" | "Or" => {
                let list: Vec<Sensor> = v
                    .get("Sensors")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter(|s| s.get("Enabled").and_then(Value::as_bool) != Some(false))
                    .map(|s| self.sensor(Some(s)))
                    .collect();
                if ty == "And" {
                    SensorKind::And(list)
                } else {
                    SensorKind::Or(list)
                }
            }
            "State" => match v.get("State").and_then(state_ref) {
                Some(s) => SensorKind::State(s),
                None => SensorKind::Unsupported(self.note("sensor", "State (bad state)")),
            },
            "Mob" | "Player" => {
                let mut filters = self.filters(v);
                let priority = match v.get("Prioritiser") {
                    Some(p) if p.get("Type").and_then(Value::as_str) == Some("Attitude") => {
                        let l: Vec<Attitude> = p
                            .get("AttitudesByPriority")
                            .and_then(Value::as_array)
                            .into_iter()
                            .flatten()
                            .filter_map(|a| a.as_str().and_then(Attitude::parse))
                            .collect();
                        filters.push(Filter::Attitude(l.clone()));
                        Some(l)
                    }
                    Some(p) => {
                        let t = p.get("Type").and_then(Value::as_str).unwrap_or("");
                        self.note("prioritiser", t);
                        None
                    }
                    None => None,
                };
                crate::sense::prioritise(&mut filters);
                let collect = match v.get("Collector") {
                    Some(c) => match c.get("Type").and_then(Value::as_str) {
                        Some("CombatTargets") => true,
                        t => {
                            self.note("collector", t.unwrap_or(""));
                            false
                        }
                    },
                    None => false,
                };
                let players = ty == "Player" || b(v, "GetPlayers", false);
                SensorKind::Entity(Box::new(EntitySensor {
                    min: v.get("MinRange").and_then(Value::as_f64).unwrap_or(0.0),
                    range: v.get("Range").and_then(Value::as_f64).unwrap_or(0.0),
                    players,
                    npcs: ty == "Mob" && b(v, "GetNPCs", true),
                    exclude_own: ty == "Mob" && b(v, "ExcludeOwnType", true),
                    lock: b(v, "LockOnTarget", false),
                    slot: v
                        .get("LockedTargetSlot")
                        .and_then(Value::as_str)
                        .unwrap_or("LockedTarget")
                        .to_owned(),
                    auto_unlock: b(v, "AutoUnlockTarget", false),
                    only_locked: b(v, "OnlyLockedTarget", false),
                    ignored: v
                        .get("IgnoredTargetSlot")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    include_dead: false,
                    filters,
                    priority,
                    collect,
                }))
            }
            "Target" => SensorKind::Target {
                slot: v
                    .get("TargetSlot")
                    .and_then(Value::as_str)
                    .unwrap_or("LockedTarget")
                    .to_owned(),
                range: v.get("Range").and_then(Value::as_f64).unwrap_or(f64::MAX),
                auto_unlock: b(v, "AutoUnlockTarget", false),
                filters: {
                    let mut f = self.filters(v);
                    crate::sense::prioritise(&mut f);
                    f
                },
            },
            "FlockLeader" => SensorKind::FlockLeader,
            "DroppedItem" => {
                if v.get("Attitudes")
                    .and_then(Value::as_array)
                    .is_some_and(|a| !a.is_empty())
                {
                    self.note("filter", "item attitudes");
                }
                SensorKind::DroppedItem {
                    range: v.get("Range").and_then(Value::as_f64).unwrap_or(1.0),
                    items: v
                        .get("Items")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(|x| x.as_str().map(str::to_owned))
                        .collect(),
                    view: (v.get("ViewSector").and_then(Value::as_f64).unwrap_or(0.0)
                        * std::f64::consts::PI
                        / 180.0) as f32,
                    los: b(v, "LineOfSight", false),
                }
            }
            "Beacon" => SensorKind::Beacon {
                message: v
                    .get("Message")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                range: v.get("Range").and_then(Value::as_f64).unwrap_or(64.0),
                slot: v
                    .get("TargetSlot")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                consume: b(v, "ConsumeMessage", true),
            },
            "Flag" => SensorKind::Flag {
                name: v
                    .get("Name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                value: b(v, "Set", true),
            },
            "Alarm" => SensorKind::Alarm {
                name: v
                    .get("Name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                state: match v.get("State").and_then(Value::as_str) {
                    Some("Unset") => 1,
                    Some("Passed") => 2,
                    _ => 0,
                },
                clear: b(v, "Clear", false),
            },
            "Time" => {
                let p = range(v.get("Period"), [0.0, 24.0]);
                SensorKind::Time {
                    min: p[0] / 24.0,
                    max: p[1] / 24.0,
                    check_day: b(v, "CheckDay", true),
                    check_year: b(v, "CheckYear", false),
                    scaled: b(v, "ScaleDayTimeRange", true),
                }
            }
            "Self" => {
                let mut flock = None;
                let mut filters = Vec::new();
                for f in v
                    .get("Filters")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter(|f| f.get("Enabled").and_then(Value::as_bool) != Some(false))
                {
                    match f.get("Type").and_then(Value::as_str) {
                        Some("Flock") => {
                            flock = Some(
                                f.get("FlockStatus")
                                    .and_then(Value::as_str)
                                    .unwrap_or("Any")
                                    .to_owned(),
                            )
                        }
                        _ => filters.push(Filter::build(f, self.unsupported)),
                    }
                }
                SensorKind::SelfSensor { flock, filters }
            }
            "HasHostileTargetMemory" => SensorKind::HasHostileMemory,
            "IsBackingAway" => SensorKind::BackingAway,
            "Eval" => SensorKind::Eval(
                v.get("Expression")
                    .and_then(Value::as_str)
                    .and_then(|e| aerie_assets::npc_expr::parse(e).ok()),
            ),
            "Count" => {
                let list = |k: &str| -> Vec<String> {
                    v.get(k)
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(|x| x.as_str().map(str::to_owned))
                        .collect()
                };
                let c = range(v.get("Count"), [0.0, i64::MAX as f64]);
                SensorKind::Count {
                    count: [c[0] as i64, c[1] as i64],
                    range: range(v.get("Range"), [0.0, f64::MAX]),
                    include: list("IncludeGroups"),
                    exclude: list("ExcludeGroups"),
                }
            }
            "Nav" => SensorKind::Nav {
                states: v
                    .get("NavStates")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|s| s.as_str().and_then(crate::walk::nav::parse))
                    .collect(),
                throttle: v
                    .get("ThrottleDuration")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0),
                delta2: v
                    .get("TargetDelta")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0)
                    .powi(2),
            },
            "Kill" => SensorKind::Kill(
                v.get("TargetSlot")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
            ),
            "Damage" => SensorKind::Damage {
                combat: b(v, "Combat", true),
                friendly: b(v, "Friendly", false),
                dot: b(v, "IncludeDoT", true),
                drowning: b(v, "Drowning", false),
                environment: b(v, "Environment", false),
                other: b(v, "Other", false),
                slot: v
                    .get("TargetSlot")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            },
            "ReadPosition" => SensorKind::ReadPosition {
                slot: v
                    .get("Slot")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                marked: b(v, "UseMarkedTarget", false),
                min: v.get("MinRange").and_then(Value::as_f64).unwrap_or(0.0),
                range: v.get("Range").and_then(Value::as_f64).unwrap_or(0.0),
            },
            "Leash" => SensorKind::Leash {
                range: v.get("Range").and_then(Value::as_f64).unwrap_or(0.0),
            },
            "Timer" => SensorKind::Timer {
                name: v
                    .get("Name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                state: match v.get("State").and_then(Value::as_str) {
                    Some("Running") => 1,
                    Some("Paused") => 2,
                    Some("Stopped") => 3,
                    _ => 0,
                },
                range: range(v.get("TimeRemainingRange"), [0.0, f64::MAX]),
            },
            other => SensorKind::Unsupported(self.note("sensor", other)),
        };
        let slot = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
        let slots = matches!(ty, "And" | "Or" | "Not")
            .then(|| (slot("AutoUnlockTargetSlot"), slot("UseTargetSlot")))
            .filter(|s| s.0.is_some() || s.1.is_some())
            .map(Box::new);
        Sensor {
            once: b(v, "Once", false),
            triggered: false,
            kind,
            info: Info::default(),
            slots,
        }
    }

    fn action(&mut self, v: &Value) -> Action {
        let ty = v.get("Type").and_then(Value::as_str).unwrap_or("");
        let kind = match ty {
            "Nothing" => ActionKind::Nothing,
            "State" => match v.get("State").and_then(state_ref) {
                Some(to) => ActionKind::State {
                    to,
                    clear_once: b(v, "ClearState", true),
                    clear_head: b(v, "ClearHeadMotion", true),
                    clear_body: b(v, "ClearBodyMotion", true),
                },
                None => ActionKind::Unsupported(self.note("action", "State (bad state)")),
            },
            "ParentState" => match v.get("State") {
                Some(s) => ActionKind::ParentState {
                    main: s
                        .get("Main")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    sub: s
                        .get("Sub")
                        .and_then(Value::as_str)
                        .unwrap_or("Default")
                        .to_owned(),
                    clear_head: b(v, "ClearHeadMotion", true),
                    clear_body: b(v, "ClearBodyMotion", true),
                },
                None => ActionKind::Unsupported(self.note("action", "ParentState")),
            },
            "Timeout" => ActionKind::Timeout {
                delay: Delay {
                    range: range(v.get("Delay"), [1.0, 1.0]),
                    left: 0.0,
                    delaying: false,
                },
                delay_after: b(v, "DelayAfter", false),
                action: v
                    .get("Action")
                    .filter(|a| a.is_object())
                    .map(|a| Box::new(self.action(a))),
            },
            "PlayAnimation" => ActionKind::PlayAnimation {
                slot: v
                    .get("Slot")
                    .and_then(Value::as_str)
                    .unwrap_or("Status")
                    .to_owned(),
                animation: v
                    .get("Animation")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            },
            "SetAlarm" => {
                let r: Vec<f64> = v
                    .get("DurationRange")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|x| x.as_str().and_then(duration))
                    .collect();
                let (lo, hi) = (
                    r.first().copied().unwrap_or(0.0),
                    r.get(1).copied().unwrap_or(0.0),
                );
                ActionKind::SetAlarm {
                    name: v
                        .get("Name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    range: (hi != 0.0).then_some([lo, hi]),
                }
            }
            "SetLeashPosition" => ActionKind::SetLeash {
                to_current: b(v, "ToCurrent", false),
                to_target: b(v, "ToTarget", false),
            },
            "ResetInstructions" => ActionKind::ResetInstructions(
                v.get("Instructions")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|x| x.as_str().map(str::to_owned))
                    .collect(),
            ),
            "Crouch" => ActionKind::Crouch(b(v, "Crouch", true)),
            "TimerStart" => ActionKind::TimerStart {
                name: v
                    .get("Name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                start: range(v.get("StartValueRange"), [0.0, 0.0]),
                restart: range(v.get("RestartValueRange"), [0.0, 0.0]),
                rate: v.get("Rate").and_then(Value::as_f64).unwrap_or(1.0),
                repeating: b(v, "Repeating", false),
            },
            "TimerRestart" => ActionKind::TimerRestart(
                v.get("Name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
            ),
            "Sequence" => ActionKind::Sequence(self.actions(
                v.get("Actions"),
                b(v, "Blocking", false),
                b(v, "Atomic", false),
            )),
            "JoinFlock" => ActionKind::JoinFlock,
            "LeaveFlock" => ActionKind::LeaveFlock,
            "SetStat" => ActionKind::SetStat {
                stat: v
                    .get("Stat")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                value: v.get("Value").and_then(Value::as_f64).unwrap_or(0.0) as f32,
                add: b(v, "Add", false),
            },
            "SpawnParticles" => {
                let o = v.get("Offset").and_then(Value::as_array);
                let at = |i: usize| {
                    o.and_then(|a| a.get(i))
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0)
                };
                ActionKind::SpawnParticles {
                    particles: Particles {
                        system: v
                            .get("ParticleSystem")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned(),
                        range: v.get("Range").and_then(Value::as_f64).unwrap_or(75.0),
                        scale: v.get("Scale").and_then(Value::as_f64).unwrap_or(1.0) as f32,
                        offset: [at(0), at(1), at(2)],
                        node: v
                            .get("TargetNodeName")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                        detached: b(v, "IsDetachedFromModel", false),
                        sensor: v
                            .get("PositionSource")
                            .and_then(Value::as_str)
                            .is_some_and(|x| x.eq_ignore_ascii_case("Sensor")),
                    },
                    delay: range(v.get("Delay"), [0.0, 0.0]),
                }
            }
            "PickUpItem" => {
                let storage = v
                    .get("StorageTarget")
                    .and_then(Value::as_str)
                    .unwrap_or("Hotbar");
                if storage != "Destroy" {
                    self.note("pick-up storage", storage);
                }
                ActionKind::PickUp {
                    range: v.get("Range").and_then(Value::as_f64).unwrap_or(1.0),
                    items: v
                        .get("Items")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(|x| x.as_str().map(str::to_owned))
                        .collect(),
                    hoover: b(v, "Hoover", false),
                    delay: Delay {
                        range: range(v.get("Delay"), [0.0, 0.0]),
                        left: 0.0,
                        delaying: false,
                    },
                }
            }
            "Beacon" => ActionKind::Beacon {
                message: v
                    .get("Message")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                range: v.get("Range").and_then(Value::as_f64).unwrap_or(64.0),
                groups: v
                    .get("TargetGroups")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|g| g.as_str().map(str::to_owned))
                    .collect(),
                slot: v
                    .get("SendTargetSlot")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                age: v
                    .get("ExpirationTime")
                    .and_then(Value::as_f64)
                    .unwrap_or(1.0),
                count: v.get("SendCount").and_then(Value::as_i64).unwrap_or(-1),
            },
            "FlockBeacon" => ActionKind::FlockBeacon {
                message: v
                    .get("Message")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                slot: v
                    .get("SendTargetSlot")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                age: v
                    .get("ExpirationTime")
                    .and_then(Value::as_f64)
                    .unwrap_or(1.0),
                to_self: b(v, "SendToSelf", true),
                leader_only: b(v, "SendToLeaderOnly", false),
            },
            "Random" => ActionKind::Random {
                actions: v
                    .get("Actions")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter(|w| w.get("Enabled").and_then(Value::as_bool) != Some(false))
                    .map(|w| {
                        let weight = w.get("Weight").and_then(Value::as_f64).unwrap_or(1.0);
                        let a = w.get("Action").cloned().unwrap_or(Value::Null);
                        (weight, self.action(&a))
                    })
                    .collect(),
                available: Vec::new(),
                total: 0.0,
                current: None,
            },
            "OverrideAttitude" => ActionKind::OverrideAttitude {
                attitude: v
                    .get("Attitude")
                    .and_then(Value::as_str)
                    .and_then(Attitude::parse),
                duration: v.get("Duration").and_then(Value::as_f64).unwrap_or(10.0),
            },
            "AddToHostileTargetMemory" => ActionKind::AddToHostileMemory,
            "RecomputePath" => ActionKind::RecomputePath,
            "Attack" => ActionKind::Attack {
                attack: v
                    .get("Attack")
                    .and_then(Value::as_str)
                    .filter(|a| !a.is_empty())
                    .map(str::to_owned),
                ty: v
                    .get("AttackType")
                    .and_then(Value::as_str)
                    .unwrap_or("Primary")
                    .to_owned(),
                charge_for: v.get("ChargeFor").and_then(Value::as_f64).unwrap_or(0.0),
                pause: range(v.get("AttackPauseRange"), [0.0, 0.0]),
                friendly: b(v, "DamageFriendlies", false),
                aiming_time: range(v.get("AimingTimeRange"), [0.0, 0.0]),
                skip_aiming: b(v, "SkipAiming", false),
                cone: v
                    .get("MeleeConeAngle")
                    .and_then(Value::as_f64)
                    .unwrap_or(30.0)
                    / 2.0
                    * (std::f64::consts::PI / 180.0) as f32 as f64,
                charge_distance: v
                    .get("ChargeDistance")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0),
                line_of_sight: b(v, "LineOfSight", false),
                avoid_friendly_fire: b(v, "AvoidFriendlyFire", true),
                ballistic_mode: crate::aim::Mode::parse(
                    v.get("BallisticMode").and_then(Value::as_str),
                ),
                ballistic_short: false,
                ready: false,
                aiming_left: 0.0,
            },
            "SetMarkedTarget" => ActionKind::SetMarkedTarget(
                v.get("TargetSlot")
                    .and_then(Value::as_str)
                    .unwrap_or("LockedTarget")
                    .to_owned(),
            ),
            "StorePosition" => ActionKind::StorePosition(
                v.get("Slot")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
            ),
            "ReleaseTarget" => ActionKind::ReleaseTarget(
                v.get("TargetSlot")
                    .and_then(Value::as_str)
                    .unwrap_or("LockedTarget")
                    .to_owned(),
            ),
            "SetFlag" => ActionKind::SetFlag {
                name: v
                    .get("Name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                value: b(v, "SetTo", true),
            },
            "Inventory" => {
                let op = v
                    .get("Operation")
                    .and_then(Value::as_str)
                    .unwrap_or("Add")
                    .to_owned();
                match InventoryOp::parse(&op) {
                    Some(op) => ActionKind::Inventory(Inventory {
                        op,
                        item: v
                            .get("Item")
                            .and_then(Value::as_str)
                            .filter(|i| !i.is_empty())
                            .map(str::to_owned),
                        count: v.get("Count").and_then(Value::as_f64).unwrap_or(1.0) as i32,
                        use_target: b(v, "UseTarget", true),
                        slot: v.get("Slot").and_then(Value::as_f64).unwrap_or(0.0) as i8,
                    }),
                    None => ActionKind::Unsupported(self.note("action", "Inventory (operation)")),
                }
            }
            other => ActionKind::Unsupported(self.note("action", other)),
        };
        Action {
            once: b(v, "Once", false),
            triggered: false,
            active: false,
            kind,
        }
    }

    fn actions(&mut self, v: Option<&Value>, blocking: bool, atomic: bool) -> Actions {
        // `Actions` is a list, or an action list object with `Actions`.
        let list = match v {
            Some(Value::Array(a)) => a
                .iter()
                .filter(|x| x.get("Enabled").and_then(Value::as_bool) != Some(false))
                .map(|x| self.action(x))
                .collect(),
            Some(Value::Object(o)) => o
                .get("Actions")
                .or_else(|| o.get("Content"))
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|x| self.action(x))
                .collect(),
            _ => Vec::new(),
        };
        Actions {
            list,
            blocking,
            atomic,
            index: 0,
        }
    }

    fn body(&mut self, v: Option<&Value>) -> Option<Body> {
        let v = v.filter(|v| v.is_object())?;
        Some(crate::motions::build(v, self.unsupported))
    }

    fn head(&mut self, v: Option<&Value>) -> Option<Head> {
        let v = v.filter(|v| v.is_object())?;
        let ty = v.get("Type").and_then(Value::as_str).unwrap_or("");
        Some(match ty {
            "Watch" => Head::Watch {
                relative_turn_speed: v
                    .get("RelativeTurnSpeed")
                    .and_then(Value::as_f64)
                    .unwrap_or(1.0),
            },
            "Aim" => Head::Aim {
                relative_turn_speed: v
                    .get("RelativeTurnSpeed")
                    .and_then(Value::as_f64)
                    .unwrap_or(1.0),
                spread: v.get("Spread").and_then(Value::as_f64).unwrap_or(1.0),
                hit_probability: v
                    .get("HitProbability")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.33),
            },
            _ => Head::Unsupported(self.note("head motion", ty)),
        })
    }

    fn node(&mut self, v: &Value) -> usize {
        let sensor = self.sensor(v.get("Sensor"));
        let random =
            (v.get("Type").and_then(Value::as_str) == Some("Random")).then(|| RandomPick {
                reset_on_state_change: b(v, "ResetOnStateChange", true),
                execute_for: range(v.get("ExecuteFor"), [f64::MAX, f64::MAX]),
                timeout: 0.0,
                current: None,
            });
        let children: Vec<usize> = v
            .get("Instructions")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|x| x.is_object())
            .map(|x| self.node(x))
            .collect();
        let (body, head, actions) = if children.is_empty() && v.get("Instructions").is_none() {
            (
                self.body(v.get("BodyMotion")),
                self.head(v.get("HeadMotion")),
                self.actions(
                    v.get("Actions"),
                    b(v, "ActionsBlocking", false),
                    b(v, "ActionsAtomic", false),
                ),
            )
        } else {
            (None, None, Actions::default())
        };
        let node = Node {
            name: v.get("Name").and_then(Value::as_str).map(str::to_owned),
            sensor,
            children,
            body,
            head,
            actions,
            continue_after: b(v, "Continue", false),
            weight: v.get("Weight").and_then(Value::as_f64).unwrap_or(1.0),
            tree_mode: b(v, "TreeMode", false),
            invert_tree_mode: b(v, "InvertTreeModeResult", false),
            parent_tree_step: None,
            random,
        };
        self.nodes.push(node);
        self.nodes.len() - 1
    }
}

impl Brain {
    /// Builds the brain of an expanded role tree.
    pub fn build(role: &Value, rng: &mut dyn Rng) -> Brain {
        // Values worked out per creature ($Compute with random parts).
        let mut resolved = role.clone();
        resolve_computes(&mut resolved, rng);
        let role = &resolved;
        let mut unsupported = Vec::new();
        let mut bld = Builder {
            nodes: Vec::new(),
            unsupported: &mut unsupported,
        };
        let children: Vec<usize> = role
            .get("Instructions")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|x| x.is_object())
            .map(|x| bld.node(x))
            .collect();
        let root = Node {
            name: Some("Root".into()),
            sensor: Sensor {
                once: false,
                triggered: false,
                kind: SensorKind::Any,
                info: Info::default(),
                slots: None,
            },
            children,
            body: None,
            head: None,
            actions: Actions::default(),
            continue_after: false,
            weight: 1.0,
            tree_mode: false,
            invert_tree_mode: false,
            parent_tree_step: None,
            random: None,
        };
        bld.nodes.push(root);
        let root = bld.nodes.len() - 1;
        // Transitions.
        let mut t = Transitions::default();
        let all_states = main_states(role);
        for entry in role
            .get("StateTransitions")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let list = bld.actions(entry.get("Actions"), true, false);
            t.actions.push(list);
            let li = t.actions.len() - 1;
            for edge in entry
                .get("States")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let prio = edge.get("Priority").and_then(Value::as_i64).unwrap_or(0);
                let names = |k: &str| -> Vec<String> {
                    match edge.get(k).and_then(Value::as_array) {
                        Some(a) if !a.is_empty() => a
                            .iter()
                            .filter_map(|x| x.as_str().map(str::to_owned))
                            .collect(),
                        _ => all_states.clone(),
                    }
                };
                for from in names("From") {
                    for to in names("To") {
                        if from == to {
                            continue;
                        }
                        let e = (from.clone(), to.clone());
                        let idx = *t.edges.entry(e).or_insert_with(|| {
                            t.lists.push(Vec::new());
                            t.current.push(0);
                            t.lists.len() - 1
                        });
                        let l = &mut t.lists[idx];
                        let at = l.iter().position(|(p, _)| prio > *p).unwrap_or(l.len());
                        l.insert(at, (prio, li));
                    }
                }
            }
        }
        let start = role
            .get("StartState")
            .and_then(Value::as_str)
            .unwrap_or("start");
        let (main, sub) = start.split_once('.').unwrap_or((start, "Default"));
        let mut brain = Brain {
            nodes: bld.nodes,
            root,
            states: States {
                main: main.to_owned(),
                sub: sub.to_owned(),
                edges: t.edges.clone(),
                ..States::default()
            },
            transitions: t,
            tree_mode_step: None,
            next_body: None,
            next_head: None,
            last_body: None,
            last_head: None,
            unsupported,
            cache: Cache::new(rng.next()),
            trace: None,
            combat_config: None,
            delay_nodes: Vec::new(),
            delay_lists: Vec::new(),
        };
        brain.states.los_ttl = 0.09 + rng.next() as f32 * 0.02;
        let mut names = Vec::new();
        for n in &brain.nodes {
            n.sensor.beacon_names(&mut names);
        }
        for m in names {
            brain.states.beacons.insert(m, (None, 0.0, false));
        }
        for n in &brain.nodes {
            brain.cache.item_radius = brain.cache.item_radius.max(n.sensor.item_range());
            for a in &n.actions.list {
                if let ActionKind::PickUp { range, .. } = &a.kind {
                    brain.cache.item_radius = brain.cache.item_radius.max(*range);
                }
            }
        }
        brain.states.attitude_clear = 0.1;
        // A combat balance asset gives a target memory only when the tree
        // has a combat action evaluator (its sensor sets the creature up).
        fn has_evaluator(v: &Value) -> bool {
            match v {
                Value::Object(m) => {
                    m.get("Type").and_then(Value::as_str) == Some("CombatActionEvaluator")
                        || m.values().any(has_evaluator)
                }
                Value::Array(a) => a.iter().any(has_evaluator),
                _ => false,
            }
        }
        brain.combat_config = role
            .get("CombatConfig")
            .and_then(Value::as_str)
            .filter(|_| has_evaluator(role.get("Instructions").unwrap_or(&Value::Null)))
            .map(str::to_owned);
        // Instructions with an Aim head motion hold aiming data from the
        // start, for their attacks.
        for (i, node) in brain.nodes.iter().enumerate() {
            if matches!(node.head, Some(Head::Aim { .. })) {
                brain.states.aims.insert(i, Aiming::default());
            }
        }
        brain.states.disable_damage_groups = role
            .get("DisableDamageGroups")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|g| g.as_str().map(str::to_owned))
            .collect();
        brain.states.attitude_group = role
            .get("AttitudeGroup")
            .and_then(Value::as_str)
            .map(str::to_owned);
        brain.states.default_player_attitude = role
            .get("DefaultPlayerAttitude")
            .and_then(Value::as_str)
            .and_then(Attitude::parse);
        brain.states.default_npc_attitude = role
            .get("DefaultNPCAttitude")
            .and_then(Value::as_str)
            .and_then(Attitude::parse);
        let mut need = Vec::new();
        for n in &brain.nodes {
            n.sensor.entity_ranges(&mut need);
        }
        for (players, range) in need {
            brain.cache.require(players, range);
        }
        brain.collect_locals(role);
        brain.register(rng);
        brain
    }

    fn collect_locals(&mut self, v: &Value) {
        match v {
            Value::Object(o) => {
                if let Some(c) = o.get("$Component") {
                    let id = c.get("Id").and_then(Value::as_str).unwrap_or("").to_owned();
                    let d = c
                        .get("DefaultState")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let reset = c
                        .get("ResetOnStateChange")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    self.states.locals.insert(id, (d.clone(), d, reset));
                }
                o.values().for_each(|x| self.collect_locals(x));
            }
            Value::Array(a) => a.iter().for_each(|x| self.collect_locals(x)),
            _ => {}
        }
    }

    /// Prepares delays the way actions do when they register.
    fn register(&mut self, rng: &mut dyn Rng) {
        for n in &mut self.nodes {
            for a in &mut n.actions.list {
                register_action(a, rng);
            }
        }
        for l in &mut self.transitions.actions {
            for a in &mut l.list {
                register_action(a, rng);
            }
        }
        let waiting = |l: &Actions, i: usize| -> Vec<(usize, usize)> {
            (0..l.list.len())
                .filter(|&a| l.list[a].can_wait())
                .map(|a| (i, a))
                .collect()
        };
        self.delay_nodes = (0..self.nodes.len())
            .flat_map(|i| waiting(&self.nodes[i].actions, i))
            .collect();
        self.delay_lists = (0..self.transitions.actions.len())
            .flat_map(|i| waiting(&self.transitions.actions[i], i))
            .collect();
    }
}

fn register_action(a: &mut Action, rng: &mut dyn Rng) {
    if let ActionKind::Timeout {
        delay,
        delay_after,
        action,
    } = &mut a.kind
    {
        if *delay_after {
            delay.clear();
        } else {
            delay.prepare(rng);
        }
        if let Some(x) = action {
            register_action(x, rng);
        }
    }
    if let ActionKind::Sequence(l) = &mut a.kind {
        l.list.iter_mut().for_each(|x| register_action(x, rng));
    }
    if let ActionKind::Random { actions, .. } = &mut a.kind {
        actions
            .iter_mut()
            .for_each(|(_, x)| register_action(x, rng));
    }
}

/// Replaces `{"$Compute": expr, "$Scope": {..}}` values by their value
/// for this creature (random parts drawn now, as the official server does
/// when it builds a creature's role).
fn resolve_computes(v: &mut Value, rng: &mut dyn Rng) {
    struct R<'a>(&'a mut dyn Rng);
    impl aerie_assets::npc_expr::Random for R<'_> {
        fn next(&mut self) -> f64 {
            self.0.next()
        }
    }
    match v {
        Value::Object(o) => {
            if let Some(Value::String(e)) = o.get("$Compute").cloned() {
                let mut scope = aerie_assets::npc_expr::Scope::new();
                if let Some(Value::Object(sc)) = o.get_mut("$Scope") {
                    for (k, x) in sc.iter_mut() {
                        resolve_computes(x, rng);
                        if let Some(val) = aerie_assets::npc_expr::Value::from_json(x) {
                            scope.insert(k.clone(), val);
                        }
                    }
                }
                *v = aerie_assets::npc_expr::eval(&e, &scope, &mut R(rng))
                    .map(|r| r.to_json())
                    .unwrap_or(Value::Null);
                return;
            }
            for x in o.values_mut() {
                resolve_computes(x, rng);
            }
        }
        Value::Array(a) => a.iter_mut().for_each(|x| resolve_computes(x, rng)),
        _ => {}
    }
}

/// Every main state the role names (for transitions from/to "any").
fn main_states(role: &Value) -> Vec<String> {
    let mut out = vec!["start".to_owned()];
    fn walk(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::Object(o) => {
                if let Some(m) = o.get("Main").and_then(Value::as_str)
                    && !m.is_empty()
                    && !out.iter().any(|x| x == m)
                {
                    out.push(m.to_owned());
                }
                o.values().for_each(|x| walk(x, out));
            }
            Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    walk(role, &mut out);
    if let Some(s) = role.get("StartState").and_then(Value::as_str) {
        let m = s.split('.').next().unwrap_or(s).to_owned();
        if !out.contains(&m) {
            out.push(m);
        }
    }
    out
}

// ---- running ----------------------------------------------------------------

struct Run<'a> {
    states: &'a mut States,
    cache: &'a Cache,
    world: &'a mut dyn World,
    rng: &'a mut dyn Rng,
    dt: f64,
    node: usize,
    /// The sensor info of the instruction whose actions run.
    info: Option<Info>,
}

/// Whether the NPC sees `t` (cached for about 0.1 s, as the official
/// position cache does).
fn sees(r: &mut Run, t: &Seen) -> bool {
    if let Some(&v) = r.states.los.get(&t.id) {
        return v;
    }
    let me = r.world.position();
    let v = if crate::sense::dist2(me, t.position) <= 1.0e-12 {
        true
    } else {
        let from = [me[0], me[1] + r.world.eye_height(), me[2]];
        r.world.line_of_sight(
            from,
            [t.position[0], t.position[1] + t.eye_height, t.position[2]],
        )
    };
    r.states.los.insert(t.id, v);
    v
}

/// Whether a player or creature this NPC must not hurt (its flock, or a
/// group its role takes no damage from) stands in the straight line from
/// its eyes to the target's eyes (spec 51).
fn friend_in_the_line(r: &mut Run, t: &Seen) -> bool {
    if let Some(&v) = r.states.friend_in_line.get(&t.id) {
        return v;
    }
    let me = r.world.position();
    let from = [me[0], me[1] + r.world.eye_height(), me[2]];
    let to = [t.position[0], t.position[1] + t.eye_height, t.position[2]];
    let dir = [to[0] - from[0], to[1] - from[1], to[2] - from[2]];
    let len2 = dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2];
    let mut v = false;
    if len2 >= 1.0e-6 {
        let reach = len2.sqrt();
        let near = [r.world.near(reach, true), r.world.near(reach, false)].concat();
        v = near.iter().any(|e| {
            crate::sense::dist2(e.position, me) < len2
                && (e.same_flock
                    || r.states
                        .disable_damage_groups
                        .iter()
                        .any(|g| r.world.in_group(g, e)))
                && crate::aim::in_the_line(from, dir, e.position, e.hit_box)
        });
    }
    r.states.friend_in_line.insert(t.id, v);
    v
}

/// The NPC's attitude towards `t`: an override, else what the world says
/// (lineage, attitude group), else the role's default for players or NPCs.
/// Kept for 0.1 s.
fn attitude(r: &mut Run, t: &Seen) -> Attitude {
    if let Some(&a) = r.states.attitudes.get(&t.id) {
        return a;
    }
    let a = r
        .states
        .attitude_overrides
        .get(&t.id)
        .map(|o| o.0)
        .or_else(|| r.world.attitude(r.states.attitude_group.as_deref(), t))
        .unwrap_or(if t.player {
            r.states
                .default_player_attitude
                .unwrap_or(Attitude::Hostile)
        } else {
            r.states.default_npc_attitude.unwrap_or(Attitude::Neutral)
        });
    r.states.attitudes.insert(t.id, a);
    a
}

struct RunCx<'r, 'a>(&'r mut Run<'a>);

impl FilterCx for RunCx<'_, '_> {
    fn sees(&mut self, s: &Seen) -> bool {
        sees(self.0, s)
    }
    fn attitude(&mut self, s: &Seen) -> Attitude {
        attitude(self.0, s)
    }
    fn in_group(&mut self, s: &Seen, group: &str) -> bool {
        self.0.world.in_group(group, s)
    }
    fn in_view(&mut self, s: &Seen, cone: f32) -> bool {
        let me = self.0.world.position();
        crate::sense::in_view_sector(
            me[0],
            me[2],
            self.0.world.head_yaw(),
            cone,
            s.position[0],
            s.position[2],
        )
    }
    fn me(&mut self) -> [f64; 3] {
        self.0.world.position()
    }
    /// From the target's eyes to the NPC's, cached like the forward test.
    fn seen_by(&mut self, s: &Seen) -> bool {
        let r = &mut *self.0;
        if let Some(&v) = r.states.los_back.get(&s.id) {
            return v;
        }
        let me = r.world.position();
        let v = if crate::sense::dist2(me, s.position) <= 1.0e-12 {
            true
        } else {
            r.world.line_of_sight(
                [s.position[0], s.position[1] + s.eye_height, s.position[2]],
                [me[0], me[1] + r.world.eye_height(), me[2]],
            )
        };
        r.states.los_back.insert(s.id, v);
        v
    }
    fn stat(&mut self, s: &Seen, name: &str) -> Option<(f32, f32, f32)> {
        self.0.world.stat(s.id, name)
    }
}

/// Whether `t` passes `filters`.
fn passes(filters: &[Filter], r: &mut Run, t: &Seen) -> bool {
    let mut cx = RunCx(r);
    filters.iter().all(|f| f.passes(t, &mut cx))
}

/// The nearest entity an entity sensor accepts (its locked target first);
/// with an attitude prioritiser, the nearest of the best attitude.
/// The best player and NPC an entity sensor finds around (players or NPCs
/// as it asks), and what a combat collector remembers on the way: it
/// keeps scanning past the first match. `collect_only` for the scan a
/// collector makes when the locked target is kept.
fn scan_entities(
    e: &EntitySensor,
    r: &mut Run,
    me: [f64; 3],
    collect_only: bool,
) -> (Option<u64>, Option<u64>) {
    let _ = collect_only;
    let ignored = e
        .ignored
        .as_ref()
        .and_then(|s| r.states.marked.get(s.as_str()))
        .copied();
    let cache = r.cache;
    // Its role only matters when its own kind is left out.
    let own = if e.exclude_own {
        r.world.role()
    } else {
        String::new()
    };
    let accept = |r: &mut Run, t: &Seen| -> bool {
        (e.include_dead || !t.dead)
            && !(e.exclude_own && t.role.as_deref() == Some(own.as_str()))
            && passes(&e.filters, r, t)
    };
    let priority_of = |r: &mut Run, t: &Seen| -> Option<usize> {
        let a = attitude(r, t);
        e.priority
            .as_ref()
            .and_then(|l| l.iter().position(|&x| x == a))
    };
    let collecting = e.collect && r.states.memory.is_some();
    let mut closest = f64::MAX;
    let mut find = |r: &mut Run, players: bool| -> Option<u64> {
        let mut best: Option<(usize, u64)> = None;
        cache.scan(players, e.min, e.range, |id| {
            if Some(id) == ignored {
                return false;
            }
            let Some(t) = r.world.entity(id) else {
                return false;
            };
            if !accept(r, &t) {
                return false;
            }
            let matched = match &e.priority {
                None => {
                    if best.is_none() {
                        best = Some((0, id));
                    }
                    true
                }
                Some(_) => {
                    if let Some(p) = priority_of(r, &t)
                        && best.is_none_or(|b| p < b.0)
                    {
                        best = Some((p, id));
                    }
                    best.is_some_and(|b| b.0 == 0)
                }
            };
            if matched && collecting {
                collect_target(r, me, &t, &mut closest);
            }
            !collecting && matched
        });
        best.map(|b| b.1)
    };
    let player = if e.players { find(r, true) } else { None };
    let npc = if e.npcs { find(r, false) } else { None };
    (player, npc)
}

/// What the combat target collector does with a match: hostiles and
/// friendlies (by attitude) are remembered, the closest hostile kept.
fn collect_target(r: &mut Run, me: [f64; 3], t: &Seen, closest: &mut f64) {
    let a = attitude(r, t);
    let Some(m) = r.states.memory.as_mut() else {
        return;
    };
    match a {
        Attitude::Hostile => {
            m.remember_hostile(t.id);
            let d2 = crate::sense::dist2(me, t.position);
            if d2 < *closest {
                m.closest = Some(t.id);
                *closest = d2;
            }
        }
        Attitude::Friendly | Attitude::Revered => m.remember_friendly(t.id),
        _ => {}
    }
}

fn sense_entity(e: &EntitySensor, r: &mut Run) -> Option<u64> {
    let me = r.world.position();
    // Its role only matters when its own kind is left out.
    let own = if e.exclude_own {
        r.world.role()
    } else {
        String::new()
    };
    let accept = |r: &mut Run, t: &Seen| -> bool {
        (e.include_dead || !t.dead)
            && !(e.exclude_own && t.role.as_deref() == Some(own.as_str()))
            && passes(&e.filters, r, t)
    };
    if e.ignored.as_deref() != Some(e.slot.as_str())
        && let Some(&id) = r.states.marked.get(e.slot.as_str())
    {
        let ok = match r.world.entity(id) {
            Some(t) => {
                let d2 = crate::sense::dist2(me, t.position);
                (if t.player { e.players } else { e.npcs })
                    && d2 >= e.min * e.min
                    && d2 <= e.range * e.range
                    && accept(r, &t)
            }
            None => false,
        };
        if ok {
            // A collector still looks at everyone around.
            if e.collect && r.states.memory.is_some() {
                scan_entities(e, r, me, true);
            }
            return Some(id);
        }
        if e.auto_unlock {
            r.states.marked.remove(e.slot.as_str());
        }
    }
    if e.only_locked {
        return None;
    }
    let (player, npc) = scan_entities(e, r, me, false);
    let priority_of = |r: &mut Run, t: &Seen| -> Option<usize> {
        let a = attitude(r, t);
        e.priority
            .as_ref()
            .and_then(|l| l.iter().position(|&x| x == a))
    };
    let target = match (player, npc) {
        (Some(p), Some(n)) => {
            let tp = r.world.entity(p);
            let tn = r.world.entity(n);
            let (pp, pn) = match (&e.priority, &tp, &tn) {
                (Some(_), Some(a), Some(b)) => (priority_of(r, a), priority_of(r, b)),
                _ => (None, None),
            };
            if pp != pn {
                if pp <= pn { Some(p) } else { Some(n) }
            } else {
                let d = |t: &Option<Seen>| {
                    t.as_ref()
                        .map_or(f64::MAX, |t| crate::sense::dist2(me, t.position))
                };
                if d(&tp) <= d(&tn) { Some(p) } else { Some(n) }
            }
        }
        (p, n) => p.or(n),
    };
    if let Some(t) = target
        && e.lock
    {
        r.states.marked.insert(e.slot.clone(), t);
    }
    target
}

impl Sensor {
    /// The search ranges the entity sensors in this sensor need.
    /// How far this sensor lists dropped items.
    fn item_range(&self) -> f64 {
        match &self.kind {
            SensorKind::DroppedItem { range, .. } => *range,
            SensorKind::Not(s) => s.item_range(),
            SensorKind::And(l) | SensorKind::Or(l) => {
                l.iter().map(Sensor::item_range).fold(0.0, f64::max)
            }
            _ => 0.0,
        }
    }

    /// The beacon messages this sensor listens to.
    fn beacon_names(&self, out: &mut Vec<String>) {
        match &self.kind {
            SensorKind::Beacon { message, .. } => out.push(message.clone()),
            SensorKind::Not(s) => s.beacon_names(out),
            SensorKind::And(l) | SensorKind::Or(l) => l.iter().for_each(|s| s.beacon_names(out)),
            _ => {}
        }
    }

    fn entity_ranges(&self, out: &mut Vec<(bool, f64)>) {
        match &self.kind {
            SensorKind::Entity(e) => {
                if e.players {
                    out.push((true, e.range));
                }
                if e.npcs {
                    out.push((false, e.range));
                }
            }
            SensorKind::Not(s) => s.entity_ranges(out),
            SensorKind::And(l) | SensorKind::Or(l) => l.iter().for_each(|s| s.entity_ranges(out)),
            _ => {}
        }
    }

    /// Clears the auto-unlock slot of a composite sensor that failed.
    fn unlock(&self, r: &mut Run) {
        if let Some(slot) = self.slots.as_ref().and_then(|b| b.0.as_deref()) {
            r.states.marked.remove(slot);
        }
    }

    fn matches(&mut self, r: &mut Run) -> bool {
        let base = !self.once || !self.triggered;
        match &mut self.kind {
            SensorKind::Any => base,
            // Composite sensors report the first matching inner sensor's
            // position (And, Or), or the entity of their used slot (Not);
            // failing, they clear their auto-unlock slot.
            SensorKind::Not(s) => {
                let ok = base && !s.matches(r);
                self.info = Info::default();
                if ok {
                    let used = self.slots.as_ref().and_then(|b| b.1.as_deref());
                    let t = used.and_then(|u| r.states.marked.get(u).copied());
                    self.info.target = t;
                    self.info.position = t.and_then(|id| r.world.entity(id)).map(|e| e.position);
                } else {
                    self.unlock(r);
                }
                ok
            }
            SensorKind::And(list) => {
                self.info = Info::default();
                let mut ok = base && !list.is_empty();
                if ok {
                    for s in list.iter_mut() {
                        if !s.matches(r) {
                            ok = false;
                            break;
                        }
                        if self.info.position.is_none() && s.info.position.is_some() {
                            self.info = s.info.clone();
                        }
                    }
                }
                if !ok {
                    self.info = Info::default();
                    self.unlock(r);
                }
                ok
            }
            SensorKind::Or(list) => {
                self.info = Info::default();
                let mut any = false;
                if base {
                    for s in list.iter_mut() {
                        if s.matches(r) {
                            any = true;
                            if self.info.position.is_none() && s.info.position.is_some() {
                                self.info = s.info.clone();
                            }
                        }
                    }
                }
                if !any {
                    self.unlock(r);
                }
                any
            }
            SensorKind::State(StateRef::Role { main, sub, any_sub }) => {
                base && r.states.main == *main && (*any_sub || r.states.sub == *sub)
            }
            SensorKind::State(StateRef::Local { component, sub }) => {
                base && r.states.locals.get(component).is_some_and(|l| l.0 == *sub)
            }
            SensorKind::Alarm { name, state, clear } => {
                if !base {
                    return false;
                }
                let at = r.states.alarms.get(name).copied().flatten();
                let now = r.world.game_time();
                match state {
                    0 => at.is_some_and(|a| now <= a),
                    1 => at.is_none(),
                    _ => {
                        let passed = at.is_some_and(|a| now > a);
                        if passed && *clear {
                            r.states.alarms.insert(name.clone(), None);
                        }
                        passed
                    }
                }
            }
            SensorKind::Time {
                min,
                max,
                check_day,
                check_year,
                scaled,
            } => {
                if !base {
                    return false;
                }
                // Year ranges are not read yet: a role that asks for them
                // never matches.
                *check_day && !*check_year && r.world.day_time_within(*min, *max, *scaled)
            }
            SensorKind::SelfSensor { flock, filters } => {
                let ok =
                    base && match flock.as_deref() {
                        None => true,
                        Some("Leader") => r.world.flock() == Some(true),
                        Some("Follower") => r.world.flock() == Some(false),
                        Some("NotMember") => r.world.flock().is_none(),
                        Some("Member") => r.world.flock().is_some(),
                        _ => true,
                    } && (filters.is_empty() || {
                        let me = Seen {
                            id: r.world.id(),
                            position: r.world.position(),
                            rotation: r.world.rotation(),
                            ..Seen::default()
                        };
                        passes(filters, r, &me)
                    });
                self.info.position = ok.then(|| r.world.position());
                ok
            }
            SensorKind::Leash { range } => {
                if !base {
                    return false;
                }
                let (p, l) = (r.world.position(), r.world.leash());
                let d2 = (p[0] - l[0]).powi(2) + (p[1] - l[1]).powi(2) + (p[2] - l[2]).powi(2);
                if d2 > *range * *range {
                    self.info.position = Some(l);
                    true
                } else {
                    self.info.position = None;
                    false
                }
            }
            SensorKind::Timer { name, state, range } => {
                if !base {
                    return false;
                }
                let between = |v: f64| v >= range[0] && v <= range[1];
                match r.states.timers.get(name).filter(|t| t.initialised) {
                    None => (*state == 0 || *state == 3) && between(0.0),
                    Some(t) => {
                        let in_state = match state {
                            0 => true,
                            1 => t.state == 1,
                            2 => t.state == 2,
                            _ => t.state == 0,
                        };
                        in_state && between(t.value)
                    }
                }
            }
            SensorKind::Entity(e) => {
                let found = base.then(|| sense_entity(e, r)).flatten();
                self.info.target = found;
                self.info.position = found.and_then(|id| r.world.entity(id)).map(|s| s.position);
                found.is_some()
            }
            SensorKind::Target {
                slot,
                range,
                auto_unlock,
                filters,
            } => {
                self.info.target = None;
                self.info.position = None;
                if !base {
                    return false;
                }
                let Some(&id) = r.states.marked.get(slot.as_str()) else {
                    return false;
                };
                let me = r.world.position();
                let ok = match r.world.entity(id) {
                    Some(t)
                        if (*range == f64::MAX
                            || crate::sense::dist2(me, t.position) <= *range * *range)
                            && passes(filters, r, &t) =>
                    {
                        Some(t)
                    }
                    _ => None,
                };
                match ok {
                    Some(t) if !t.dead => {
                        self.info.target = Some(id);
                        self.info.position = Some(t.position);
                        true
                    }
                    _ => {
                        if *auto_unlock {
                            r.states.marked.remove(slot.as_str());
                        }
                        false
                    }
                }
            }
            SensorKind::Beacon {
                message,
                range,
                slot,
                consume,
            } => {
                self.info.target = None;
                self.info.position = None;
                if !base {
                    return false;
                }
                let Some(b) = r.states.beacons.get_mut(message.as_str()) else {
                    return false;
                };
                if !b.2 {
                    return false;
                }
                if *consume {
                    b.2 = false;
                }
                let Some(t) = b.0.and_then(|id| r.world.entity(id)) else {
                    return false;
                };
                let me = r.world.position();
                if crate::sense::dist2(t.position, me) > *range * *range {
                    return false;
                }
                if let Some(s) = slot {
                    r.states.marked.insert(s.clone(), t.id);
                }
                self.info.target = Some(t.id);
                self.info.position = Some(t.position);
                true
            }
            SensorKind::DroppedItem {
                range,
                items,
                view,
                los,
            } => {
                self.info.target = None;
                self.info.position = None;
                if !base {
                    return false;
                }
                let me = r.world.position();
                let heading = r.world.head_yaw();
                let cache = r.cache;
                for &id in &cache.items {
                    let Some(it) = r.world.item(id) else {
                        continue;
                    };
                    let d2 = crate::sense::dist2(it.position, me);
                    if d2 >= *range * *range {
                        break;
                    }
                    if *view > 0.0
                        && !crate::sense::in_view_sector(
                            me[0],
                            me[2],
                            heading,
                            *view,
                            it.position[0],
                            it.position[2],
                        )
                    {
                        continue;
                    }
                    if *los && !sees(r, &it) {
                        continue;
                    }
                    let name = it.main_hand.as_deref().unwrap_or("");
                    if !items.is_empty() && !items.iter().any(|p| crate::sense::glob(p, name)) {
                        continue;
                    }
                    self.info.target = Some(id);
                    self.info.position = Some(it.position);
                    return true;
                }
                false
            }
            SensorKind::FlockLeader => {
                let l = if base { r.world.flock_leader() } else { None };
                self.info.target = l.as_ref().map(|s| s.id);
                self.info.position = l.as_ref().map(|s| s.position);
                l.is_some()
            }
            SensorKind::Flag { name, value } => {
                r.states.flags.get(name).copied().unwrap_or(false) == *value
            }
            SensorKind::BackingAway => base && r.world.backing_away(),
            SensorKind::Eval(expr) => {
                use aerie_assets::npc_expr::Value as V;
                struct NoRandom;
                impl aerie_assets::npc_expr::Random for NoRandom {
                    fn next(&mut self) -> f64 {
                        0.0
                    }
                }
                let Some(e) = expr else { return false };
                if !base {
                    return false;
                }
                let (blocked, health) = r.world.eval_scope();
                let mut scope = aerie_assets::npc_expr::Scope::new();
                scope.insert("blocked".into(), V::Bool(blocked));
                scope.insert("health".into(), V::Num(health as f64));
                matches!(e.eval(&scope, &mut NoRandom), Ok(V::Bool(true)))
            }
            SensorKind::Count {
                count,
                range,
                include,
                exclude,
            } => {
                if !base {
                    return false;
                }
                // Players count when the groups can hold them.
                let player = Seen {
                    player: true,
                    ..Seen::default()
                };
                let players = if include.is_empty() {
                    exclude.is_empty() || !exclude.iter().any(|g| r.world.in_group(g, &player))
                } else {
                    include.iter().any(|g| r.world.in_group(g, &player))
                };
                let cache = r.cache;
                let mut n: i64 = 0;
                for kind in [true, false] {
                    if kind && !players {
                        continue;
                    }
                    let limit = count[1] - n + 1;
                    let mut found = 0;
                    cache.scan(kind, range[0], range[1], |id| {
                        let Some(t) = r.world.entity(id) else {
                            return false;
                        };
                        let ok = (include.is_empty()
                            || include.iter().any(|g| r.world.in_group(g, &t)))
                            && (exclude.is_empty()
                                || !exclude.iter().any(|g| r.world.in_group(g, &t)));
                        if ok {
                            found += 1;
                        }
                        found >= limit
                    });
                    n += found;
                    if kind && n > count[1] {
                        return false;
                    }
                }
                n >= count[0] && n <= count[1]
            }
            SensorKind::Nav {
                states,
                throttle,
                delta2,
            } => {
                let (state, t, d2) = r.world.nav();
                base && (*throttle == 0.0 || t >= *throttle)
                    && (*delta2 == 0.0 || d2 >= *delta2)
                    && (states.is_empty() || states.contains(&state))
            }
            SensorKind::HasHostileMemory => {
                base && r
                    .states
                    .memory
                    .as_ref()
                    .is_some_and(|m| !m.hostiles.is_empty())
            }
            SensorKind::Kill(slot) => {
                self.info.target = None;
                self.info.position = None;
                if !base || r.states.damage.kills.is_empty() {
                    return false;
                }
                let kill = match slot {
                    Some(s) => r
                        .states
                        .marked
                        .get(s.as_str())
                        .and_then(|t| r.states.damage.kills.iter().find(|k| k.0 == *t)),
                    None => r.states.damage.kills.first(),
                };
                match kill {
                    Some(k) => {
                        self.info.position = Some(k.1);
                        true
                    }
                    None => false,
                }
            }
            SensorKind::Damage {
                combat,
                friendly,
                dot,
                drowning,
                environment,
                other,
                slot,
            } => {
                self.info.target = None;
                self.info.position = None;
                if !base {
                    return false;
                }
                let d = r.states.damage.get(*dot).clone();
                if *combat {
                    let attacker = d.most.or_else(|| d.by_attacker.first().map(|a| a.0));
                    // The attacker counts while it is there and alive.
                    if let Some(t) = attacker.and_then(|a| r.world.entity(a)).filter(|t| !t.dead) {
                        self.info.target = Some(t.id);
                        self.info.position = Some(t.position);
                        if !*friendly
                            && r.states
                                .disable_damage_groups
                                .iter()
                                .any(|g| r.world.in_group(g, &t))
                        {
                            return false;
                        }
                        if let Some(s) = slot {
                            r.states.marked.insert(s.clone(), t.id);
                        }
                        return true;
                    }
                    if d.has("Physical") || d.has("Projectile") {
                        return true;
                    }
                }
                *drowning && d.has("Drowning")
                    || *environment && d.has("Environment")
                    || *other
                        && ["Fall", "OutOfWorld", "Suffocation", "Command"]
                            .iter()
                            .any(|c| d.has(c))
            }
            SensorKind::ReadPosition {
                slot,
                marked,
                min,
                range,
            } => {
                self.info.target = None;
                self.info.position = None;
                if !base {
                    return false;
                }
                let at = if *marked {
                    match r
                        .states
                        .marked
                        .get(slot.as_str())
                        .and_then(|&id| r.world.entity(id))
                    {
                        Some(t) => t.position,
                        None => return false,
                    }
                } else {
                    r.states
                        .positions
                        .get(slot.as_str())
                        .copied()
                        .unwrap_or([0.0; 3])
                };
                let d2 = crate::sense::dist2(r.world.position(), at);
                if d2 > *range * *range || d2 < *min * *min {
                    return false;
                }
                self.info.position = Some(at);
                true
            }
            SensorKind::Unsupported(_) => false,
        }
    }

    fn set_once(&mut self) {
        self.triggered = true;
    }

    fn clear_once(&mut self) {
        self.triggered = false;
        match &mut self.kind {
            SensorKind::Not(s) => s.clear_once(),
            SensorKind::And(l) | SensorKind::Or(l) => l.iter_mut().for_each(Sensor::clear_once),
            _ => {}
        }
    }
}

impl Action {
    fn can_execute(&mut self, r: &mut Run, index: usize) -> bool {
        let base = !self.once || !self.triggered;
        match &mut self.kind {
            ActionKind::Timeout { delay, action, .. } => {
                if base && action.as_mut().is_none_or(|a| a.can_execute(r, index)) {
                    if !delay.delaying && delay.left > 0.0 {
                        delay.delaying = true;
                    }
                    !delay.delaying
                } else {
                    false
                }
            }
            ActionKind::Sequence(l) => base && l.can_execute(r),
            ActionKind::Attack { .. } => base && !r.world.executing_attack(),
            ActionKind::Random {
                actions,
                available,
                total,
                current,
            } => {
                if !base || actions.is_empty() {
                    return false;
                }
                if let Some(c) = *current {
                    return actions[c].1.can_execute(r, index);
                }
                available.clear();
                *total = 0.0;
                for (i, (w, a)) in actions.iter_mut().enumerate() {
                    if a.can_execute(r, index) {
                        available.push(i);
                        *total += *w;
                    }
                }
                !available.is_empty()
            }
            ActionKind::SetStat { stat, .. } => base && r.world.has_stat(stat),
            ActionKind::Inventory(i) => {
                base && (!i.use_target || r.info.as_ref().is_some_and(|i| i.position.is_some()))
                    && (i.op.item_free() || i.item.is_some())
            }
            ActionKind::LeaveFlock => base && r.world.flock().is_some(),
            ActionKind::Beacon { slot, .. } => {
                base && slot
                    .as_ref()
                    .is_none_or(|s| r.states.marked.contains_key(s.as_str()))
            }
            ActionKind::JoinFlock
            | ActionKind::StorePosition(_)
            | ActionKind::OverrideAttitude { .. }
            | ActionKind::AddToHostileMemory => {
                base && r.info.as_ref().is_some_and(|i| i.position.is_some())
            }
            ActionKind::PickUp {
                range,
                hoover,
                delay,
                ..
            } => {
                if !base || delay.delaying {
                    return false;
                }
                if *hoover {
                    !r.cache.items.is_empty()
                } else {
                    let me = r.world.position();
                    r.info
                        .as_ref()
                        .and_then(|i| i.target)
                        .and_then(|t| r.world.item(t))
                        .is_some_and(|it| crate::sense::dist2(it.position, me) <= *range * *range)
                }
            }
            ActionKind::Unsupported(_) => false,
            _ => base,
        }
    }

    fn execute(&mut self, r: &mut Run) -> bool {
        self.triggered = true;
        match &mut self.kind {
            ActionKind::Nothing | ActionKind::Unsupported(_) => {}
            ActionKind::State {
                to,
                clear_once,
                clear_head,
                clear_body,
            } => match to {
                StateRef::Local { component, sub } => {
                    if let Some(l) = r.states.locals.get_mut(component) {
                        l.0 = sub.clone();
                    }
                }
                StateRef::Role { main, sub, .. } => {
                    r.states.clear_head_motion = *clear_head;
                    r.states.clear_body_motion = *clear_body;
                    let (m, s) = (main.clone(), sub.clone());
                    r.states.set(&m, &s, *clear_once, false);
                }
            },
            ActionKind::ParentState {
                main,
                sub,
                clear_head,
                clear_body,
            } => {
                r.states.clear_head_motion = *clear_head;
                r.states.clear_body_motion = *clear_body;
                let (m, s) = (main.clone(), sub.clone());
                r.states.set(&m, &s, true, false);
            }
            ActionKind::Timeout { delay, action, .. } => {
                if let Some(a) = action {
                    a.execute(r);
                }
                delay.prepare(r.rng);
            }
            ActionKind::SetAlarm { name, range } => {
                let at = range.map(|[lo, hi]| {
                    let (s, n) = r.world.game_time();
                    // A whole number of seconds in [0, max − min].
                    let variation = (hi - lo) as i64;
                    let extra = (r.rng.next() * (variation + 1) as f64) as i64;
                    (s + lo as i64 + extra, n)
                });
                r.states.alarms.insert(name.clone(), at);
            }
            ActionKind::SetLeash {
                to_current,
                to_target,
            } => {
                if *to_current {
                    let (pitch, yaw) = r.world.rotation();
                    let p = r.world.position();
                    r.world.set_leash(p, pitch, yaw);
                } else if *to_target
                    && let Some(t) = r.info.as_ref().and_then(|i| i.target)
                    && let Some(s) = r.world.entity(t)
                {
                    let (pitch, yaw) = s.rotation;
                    r.world.set_leash(s.position, pitch, yaw);
                }
            }
            ActionKind::ResetInstructions(names) => {
                r.states.pending_reset.push(names.clone());
            }
            ActionKind::Crouch(on) => r.world.set_crouching(*on),
            ActionKind::TimerStart {
                name,
                start,
                restart,
                rate,
                repeating,
            } => {
                let t = r.states.timers.entry(name.clone()).or_default();
                if !t.initialised {
                    t.value = start[0] + r.rng.next() * (start[1] - start[0]);
                    t.min_restart = restart[0];
                    t.max = restart[1];
                    t.rate = *rate;
                    t.repeating = *repeating;
                    t.state = 1;
                    t.initialised = true;
                }
            }
            ActionKind::TimerRestart(name) => {
                if let Some(t) = r.states.timers.get_mut(name) {
                    t.restart(r.rng);
                }
            }
            ActionKind::PlayAnimation { slot, animation } => {
                r.world.play_animation(slot, animation.as_deref());
            }
            ActionKind::SetFlag { name, value } => {
                r.states.flags.insert(name.clone(), *value);
            }
            ActionKind::ReleaseTarget(slot) => {
                r.states.marked.remove(slot.as_str());
            }
            ActionKind::StorePosition(slot) => {
                if let Some(p) = r.info.as_ref().and_then(|i| i.position) {
                    r.states.positions.insert(slot.clone(), p);
                }
            }
            ActionKind::OverrideAttitude { attitude, duration } => {
                if let (Some(t), Some(a)) = (r.info.as_ref().and_then(|i| i.target), *attitude) {
                    r.states.attitude_overrides.insert(t, (a, *duration));
                    r.states.attitudes.remove(&t);
                }
            }
            ActionKind::Attack {
                attack,
                ty,
                charge_for,
                pause,
                friendly,
                aiming_time,
                skip_aiming,
                cone,
                charge_distance,
                line_of_sight,
                avoid_friendly_fire,
                ballistic_mode,
                ballistic_short,
                ready,
                aiming_left,
            } => {
                let node = r.node;
                if !*ready {
                    *ready = true;
                    *aiming_left = if aiming_time[1] > 0.0 {
                        aiming_time[0] + r.rng.next() * (aiming_time[1] - aiming_time[0])
                    } else {
                        0.0
                    };
                    // With an Aim head motion: aim first, with the arc of
                    // the projectile the attack throws (spec 51), else for
                    // close combat.
                    if !*skip_aiming && r.states.aims.contains_key(&node) {
                        let ballistic = r.world.ballistic(attack.as_deref(), ty);
                        let random = r.rng.next() < 0.5;
                        let aim = r.states.aims.get_mut(&node).unwrap();
                        match ballistic {
                            Some(b) => {
                                aim.require_ballistic(b);
                                *ballistic_short = match ballistic_mode {
                                    crate::aim::Mode::Short => true,
                                    crate::aim::Mode::Long => false,
                                    crate::aim::Mode::Alternate => !*ballistic_short,
                                    crate::aim::Mode::Random => random,
                                };
                                aim.flat = *ballistic_short;
                            }
                            None => {
                                if *charge_distance > 0.0 {
                                    aim.charge_distance = *charge_distance;
                                    aim.hit_angle = *cone;
                                }
                                aim.require_close_combat();
                            }
                        }
                        return false;
                    }
                }
                let charging = r
                    .states
                    .aims
                    .get(&node)
                    .is_some_and(|a| a.charge_distance > 0.0);
                let (yaw, pitch) = if charging {
                    (r.world.rotation().1, r.world.rotation().0)
                } else {
                    (r.world.head_yaw(), r.world.head_pitch())
                };
                let has_time = if *aiming_left > 0.0 {
                    *aiming_left -= r.dt;
                    true
                } else {
                    false
                };
                if has_time
                    && let Some(aim) = r.states.aims.get_mut(&node)
                    && !aim.on_target(yaw, pitch, *cone)
                {
                    aim.clear_solution();
                    return false;
                }
                let target = r.states.aims.get(&node).and_then(|a| a.target);
                let seen = target.and_then(|t| r.world.entity(t));
                if !*line_of_sight || seen.as_ref().is_some_and(|s| sees(r, s)) {
                    // A friend in the line to the target: no shot this time.
                    if *avoid_friendly_fire
                        && let Some(s) = &seen
                        && friend_in_the_line(r, s)
                    {
                        tracing::debug!("attack {:?}: a friend is in the line", attack);
                        if let Some(aim) = r.states.aims.get_mut(&node) {
                            aim.clear_solution();
                        }
                        return true;
                    }
                    let p = pause[0] + r.rng.next() * (pause[1] - pause[0]);
                    tracing::debug!(
                        "attack {:?}: target {:?}, aim {:?}",
                        attack,
                        target,
                        r.states.aims.get(&node).map(|a| (
                            a.yaw(),
                            a.pitch(),
                            a.ballistic.is_some()
                        ))
                    );
                    r.world
                        .attack(attack.as_deref(), ty, *charge_for, p, *friendly);
                    if let Some(aim) = r.states.aims.get_mut(&node) {
                        aim.have_attacked = true;
                    }
                    *ready = false;
                } else if let Some(aim) = r.states.aims.get_mut(&node) {
                    aim.clear_solution();
                }
            }
            ActionKind::RecomputePath => r.states.recompute_path = true,
            ActionKind::Inventory(i) => {
                let target = if i.use_target {
                    match r.info.as_ref().and_then(|i| i.target) {
                        Some(t) => Some(t),
                        None => return false,
                    }
                } else {
                    None
                };
                r.world.inventory(target, i);
            }
            ActionKind::AddToHostileMemory => {
                if let (Some(m), Some(t)) = (
                    r.states.memory.as_mut(),
                    r.info.as_ref().and_then(|i| i.target),
                ) && r.world.entity(t).is_some()
                {
                    m.remember_hostile(t);
                }
            }
            ActionKind::SetMarkedTarget(slot) => {
                match r.info.as_ref().and_then(|i| i.target) {
                    Some(t) => r.states.marked.insert(slot.clone(), t),
                    None => r.states.marked.remove(slot.as_str()),
                };
            }
            ActionKind::FlockBeacon {
                message,
                slot,
                age,
                to_self,
                leader_only,
            } => {
                // The target: the slot's entity, or the NPC itself (none).
                let target = match slot {
                    Some(s) => r.states.marked.get(s.as_str()).copied(),
                    None => None,
                };
                r.world
                    .flock_beacon(message, target, *age, *to_self, *leader_only);
            }
            ActionKind::Beacon {
                message,
                range,
                groups,
                slot,
                age,
                count,
            } => {
                let me = r.world.id();
                let target = match slot {
                    Some(s) => r.states.marked.get(s.as_str()).copied(),
                    None => None,
                }
                .unwrap_or(me);
                let mut to: Vec<u64> = r
                    .world
                    .near(*range, false)
                    .into_iter()
                    .filter(|e| groups.iter().any(|g| r.world.in_group(g, e)))
                    .map(|e| e.id)
                    .collect();
                // A random few: reservoir sampling.
                if *count > 0 && to.len() > *count as usize {
                    let n = *count as usize;
                    for i in n..to.len() {
                        let j = (r.rng.next() * (i + 1) as f64) as usize;
                        if j < n {
                            to.swap(i, j);
                        }
                    }
                    to.truncate(n);
                }
                for id in to {
                    r.world.beacon(id, message, target, *age);
                }
            }
            ActionKind::PickUp {
                range,
                items,
                hoover,
                delay,
            } => {
                let id = if *hoover {
                    let me = r.world.position();
                    let cache = r.cache;
                    cache.items.iter().copied().find(|&id| {
                        r.world.item(id).is_some_and(|it| {
                            crate::sense::dist2(it.position, me) < *range * *range
                                && (items.is_empty()
                                    || items.iter().any(|p| {
                                        crate::sense::glob(p, it.main_hand.as_deref().unwrap_or(""))
                                    }))
                        })
                    })
                } else {
                    r.info.as_ref().and_then(|i| i.target)
                };
                delay.prepare(r.rng);
                delay.delaying = delay.left > 0.0;
                match id {
                    Some(id) => r.world.take_item(id),
                    None => return false,
                }
            }
            ActionKind::JoinFlock => {
                if let Some(t) = r.info.as_ref().and_then(|i| i.target) {
                    r.world.join_flock(t);
                }
            }
            ActionKind::LeaveFlock => r.world.leave_flock(),
            ActionKind::SetStat { stat, value, add } => r.world.set_stat(stat, *value, *add),
            ActionKind::SpawnParticles { particles, delay } => {
                let at = if particles.sensor {
                    // Nothing without a sensed position (the action still
                    // ran).
                    let Some(p) = r.info.as_ref().and_then(|i| i.position) else {
                        return true;
                    };
                    let o = particles.offset;
                    [p[0] + o[0], p[1] + o[1], p[2] + o[2]]
                } else {
                    [0.0; 3]
                };
                if delay[1] > 0.0 {
                    let left = delay[0] + r.rng.next() * (delay[1] - delay[0]);
                    r.states
                        .pending_particles
                        .push((left, particles.clone(), at));
                } else {
                    r.world.spawn_particles(particles, at);
                }
            }
            ActionKind::Sequence(l) => return l.execute(r),
            ActionKind::Random {
                actions,
                available,
                total,
                current,
            } => {
                if available.is_empty() {
                    return true;
                }
                let c = match *current {
                    Some(c) => c,
                    None => {
                        // Walks the available actions taking off their
                        // weights from a random part of the total.
                        let mut c = available[0];
                        let mut left = *total * r.rng.next() - actions[c].0;
                        for &i in &available[1..] {
                            if left < 0.0 {
                                break;
                            }
                            c = i;
                            left -= actions[c].0;
                        }
                        *total = left;
                        *current = Some(c);
                        c
                    }
                };
                let finished = actions[c].1.execute(r);
                if finished {
                    actions[c].1.clear_once(r.rng);
                    *current = None;
                }
                return finished;
            }
        }
        true
    }

    /// Whether the action (or one inside it) has a delay that ticks.
    fn can_wait(&self) -> bool {
        match &self.kind {
            ActionKind::Timeout { .. } | ActionKind::PickUp { .. } => true,
            ActionKind::Sequence(l) => l.list.iter().any(Action::can_wait),
            ActionKind::Random { actions, .. } => actions.iter().any(|(_, a)| a.can_wait()),
            _ => false,
        }
    }

    /// Counts down a running delay (after the behaviour, like the
    /// official entity support's registered delays).
    fn tick_delays(&mut self, dt: f64) {
        match &mut self.kind {
            ActionKind::Timeout { delay, action, .. } => {
                if delay.delaying {
                    delay.left -= dt;
                    if delay.left <= 0.0 {
                        delay.delaying = false;
                    }
                }
                if let Some(a) = action {
                    a.tick_delays(dt);
                }
            }
            ActionKind::Sequence(l) => l.list.iter_mut().for_each(|a| a.tick_delays(dt)),
            ActionKind::Random { actions, .. } => {
                actions.iter_mut().for_each(|(_, a)| a.tick_delays(dt))
            }
            ActionKind::PickUp { delay, .. } => {
                if delay.delaying {
                    delay.left -= dt;
                    if delay.left <= 0.0 {
                        delay.delaying = false;
                    }
                }
            }
            _ => {}
        }
    }

    fn clear_once(&mut self, rng: &mut dyn Rng) {
        self.triggered = false;
        if let ActionKind::Timeout {
            delay,
            delay_after,
            action,
        } = &mut self.kind
        {
            if *delay_after {
                delay.clear();
            } else {
                delay.prepare(rng);
            }
            if let Some(a) = action {
                a.clear_once(rng);
            }
        }
        if let ActionKind::Sequence(l) = &mut self.kind {
            l.clear_once(rng);
        }
    }

    fn is_busy(&self) -> bool {
        match &self.kind {
            ActionKind::Timeout { delay, action, .. } => {
                delay.delaying || action.as_ref().is_some_and(|a| a.is_busy())
            }
            ActionKind::Sequence(l) => l.list.iter().any(Action::is_busy),
            ActionKind::Random { actions, .. } => actions.iter().any(|(_, a)| a.is_busy()),
            _ => false,
        }
    }
}

impl Actions {
    fn can_execute(&mut self, r: &mut Run) -> bool {
        if self.list.is_empty() {
            return false;
        }
        if self.blocking {
            if self.index >= self.list.len() {
                self.index = 0;
            }
            let i = self.index;
            return self.list[i].can_execute(r, i);
        }
        for i in 0..self.list.len() {
            if self.list[i].can_execute(r, i) {
                if !self.atomic {
                    return true;
                }
            } else if self.atomic {
                return false;
            }
        }
        self.atomic
    }

    fn execute(&mut self, r: &mut Run) -> bool {
        if self.blocking {
            let i = self.index;
            let a = &mut self.list[i];
            if !a.can_execute(r, i) {
                return false;
            }
            a.active = true;
            if !a.execute(r) {
                return false;
            }
            a.active = false;
            self.index += 1;
            return self.index >= self.list.len();
        }
        for i in 0..self.list.len() {
            if self.list[i].can_execute(r, i) {
                self.list[i].active = true;
                self.list[i].execute(r);
            } else if self.list[i].active {
                self.list[i].active = false;
            }
        }
        true
    }

    fn completed_run(&mut self) -> bool {
        if self.index >= self.list.len() {
            self.index = 0;
            true
        } else {
            false
        }
    }

    fn clear_once(&mut self, rng: &mut dyn Rng) {
        for a in &mut self.list {
            a.clear_once(rng);
        }
        self.index = 0;
    }
}

impl Brain {
    fn matches(&mut self, n: usize, r: &mut Run) -> bool {
        r.node = n;
        let m = self.nodes[n].sensor.matches(r);
        if let Some(t) = &mut self.trace {
            t.push(format!(
                "{n}:{}{}",
                if m { "Y" } else { "n" },
                kind_name(&self.nodes[n].sensor.kind)
            ));
        }
        if m {
            let node = &self.nodes[n];
            if !node.tree_mode
                && !node.continue_after
                && !node.invert_tree_mode
                && let Some(t) = self.tree_mode_step
                && self.nodes[t].tree_mode
            {
                self.nodes[t].continue_after = false;
            }
            true
        } else {
            false
        }
    }

    fn on_matched(&mut self, n: usize) {
        let node = &mut self.nodes[n];
        if node.tree_mode || node.invert_tree_mode {
            node.parent_tree_step = std::mem::replace(&mut self.tree_mode_step, Some(n));
            if self.nodes[n].tree_mode {
                self.nodes[n].continue_after = true;
            }
        }
    }

    fn on_completed(&mut self, n: usize) {
        let node = &self.nodes[n];
        if node.tree_mode || node.invert_tree_mode {
            let parent = node.parent_tree_step;
            let notify = node.continue_after == node.invert_tree_mode;
            self.tree_mode_step = parent;
            if let Some(p) = parent {
                if notify && self.nodes[p].tree_mode {
                    self.nodes[p].continue_after = false;
                }
                self.nodes[n].parent_tree_step = None;
            }
        }
    }

    fn execute(&mut self, n: usize, r: &mut Run) {
        if let Some(pick) = self.nodes[n].random.clone() {
            self.execute_random(n, pick, r);
            return;
        }
        if self.nodes[n].children.is_empty() {
            let has_head = self.nodes[n].head.is_some();
            let has_body = self.nodes[n].body.is_some();
            if has_head && self.next_head.is_none() {
                self.next_head = Some(n);
            }
            if has_body && self.next_body.is_none() {
                self.next_body = Some(n);
            }
            r.node = n;
            r.info = Some(self.nodes[n].sensor.info.clone());
            let mut acts = std::mem::take(&mut self.nodes[n].actions);
            if acts.can_execute(r) {
                acts.execute(r);
            }
            self.nodes[n].actions = acts;
            r.info = None;
            if !has_head && !has_body {
                self.nodes[n].sensor.set_once();
            }
        } else {
            // The tree does not change: its children are read in place.
            for i in 0..self.nodes[n].children.len() {
                let c = self.nodes[n].children[i];
                if self.matches(c, r) {
                    self.on_matched(c);
                    self.execute(c, r);
                    self.on_completed(c);
                    if !self.nodes[c].continue_after {
                        break;
                    }
                }
            }
            self.nodes[n].sensor.set_once();
        }
    }

    fn execute_random(&mut self, n: usize, mut pick: RandomPick, r: &mut Run) {
        let children = &self.nodes[n].children;
        if children.is_empty() {
            return;
        }
        pick.timeout -= r.dt;
        if pick.timeout <= 0.0 || pick.current.is_none() {
            let sum: f64 = children.iter().map(|c| self.nodes[*c].weight).sum();
            let mut x = r.rng.next().min(0.99999) * sum;
            let mut chosen = None;
            for c in children {
                x -= self.nodes[*c].weight;
                if x <= 9.99999999995449e-6 {
                    chosen = Some(*c);
                    break;
                }
            }
            pick.current = chosen;
            pick.timeout =
                pick.execute_for[0] + r.rng.next() * (pick.execute_for[1] - pick.execute_for[0]);
        }
        self.nodes[n].random = Some(pick.clone());
        if let Some(c) = pick.current
            && self.matches(c, r)
        {
            self.on_matched(c);
            self.execute(c, r);
            self.on_completed(c);
        }
    }

    fn clear_once(&mut self, rng: &mut dyn Rng) {
        for n in &mut self.nodes {
            n.sensor.clear_once();
            n.actions.clear_once(rng);
            if let Some(p) = &mut n.random
                && p.reset_on_state_change
            {
                p.current = None;
            }
        }
        for l in &mut self.transitions.actions {
            l.clear_once(rng);
        }
    }

    /// Runs the transition actions of a state change; `true` while they run.
    fn run_transition(&mut self, r: &mut Run) -> bool {
        let Some(edge) = r.states.running else {
            return false;
        };
        let lists = self.transitions.lists[edge].clone();
        let mut cur = self.transitions.current[edge];
        if cur >= lists.len() {
            cur = 0;
        }
        let li = lists[cur].1;
        let mut acts = std::mem::take(&mut self.transitions.actions[li]);
        let mut done = false;
        if acts.can_execute(r) && acts.execute(r) && acts.completed_run() {
            cur += 1;
            if cur >= lists.len() {
                cur = 0;
                done = true;
            }
        }
        self.transitions.actions[li] = acts;
        self.transitions.current[edge] = cur;
        if done {
            for (_, li) in &lists {
                let mut acts = std::mem::take(&mut self.transitions.actions[*li]);
                acts.clear_once(r.rng);
                self.transitions.actions[*li] = acts;
            }
            r.states.running = None;
            return false;
        }
        true
    }

    /// The instruction steering the body this tick, if any.
    pub fn body_motion(&self) -> Option<&Body> {
        self.last_body.and_then(|n| self.nodes[n].body.as_ref())
    }

    /// One tick (before the motion controller steers): clear "once" flags
    /// after a state change, run the transition actions or the tree, pick
    /// the motions, wait out delays. Body and head steering are filled by
    /// the motions (not yet: only `Nothing`, which clears them).
    pub fn tick(
        &mut self,
        dt: f64,
        world: &mut dyn World,
        cx: &mut crate::motions::Cx,
        body: &mut Steering,
        head: &mut Steering,
    ) {
        let rng: &mut dyn Rng = &mut *cx.rng;
        if self.states.need_clear_once {
            self.states.need_clear_once = false;
            self.clear_once(rng);
            for l in self.states.locals.values_mut() {
                if l.2 {
                    l.0 = l.1.clone();
                }
            }
        }
        // Deferred actions (delayed particles, instruction resets) run
        // before the behaviour.
        let mut pending = std::mem::take(&mut self.states.pending_particles);
        pending.retain_mut(|(left, p, at)| {
            *left -= dt;
            if *left > 0.0 {
                return true;
            }
            world.spawn_particles(p, *at);
            false
        });
        self.states.pending_particles = pending;
        for names in std::mem::take(&mut self.states.pending_reset) {
            for n in &mut self.nodes {
                if names.is_empty() || n.name.as_ref().is_some_and(|x| names.contains(x)) {
                    n.sensor.clear_once();
                    n.actions.clear_once(rng);
                    if let Some(p) = &mut n.random {
                        p.current = None;
                    }
                }
            }
        }
        let mut states = std::mem::take(&mut self.states);
        let cache = std::mem::take(&mut self.cache);
        let mut r = Run {
            states: &mut states,
            cache: &cache,
            world,
            rng,
            dt,
            node: 0,
            info: None,
        };
        let in_transition = self.run_transition(&mut r);
        if !in_transition {
            self.next_body = None;
            self.next_head = None;
            let root = self.root;
            self.execute(root, &mut r);
        } else {
            if r.states.clear_head_motion {
                self.next_head = None;
            }
            if r.states.clear_body_motion {
                self.next_body = None;
            }
        }
        let (next_body, last_body) = (self.next_body, self.last_body);
        self.last_head = self.next_head;
        // Delays tick after the behaviour.
        for &(n, a) in &self.delay_nodes {
            self.nodes[n].actions.list[a].tick_delays(dt);
        }
        for &(l, a) in &self.delay_lists {
            self.transitions.actions[l].list[a].tick_delays(dt);
        }
        self.states = states;
        // Before the motions the navigation state is "at goal": only a
        // path-finding motion that runs this tick says otherwise.
        cx.walk.recompute_path = std::mem::take(&mut self.states.recompute_path);
        cx.walk.nav = crate::walk::nav::AT_GOAL;
        cx.walk.nav_throttle = 0.0;
        cx.walk.nav_delta2 = 0.0;
        // The body motion: a new one is activated (the old one deactivated
        // and its instruction's actions told the motion ended), then it
        // steers.
        if next_body != last_body {
            if let Some(o) = last_body {
                if let Some(m) = self.nodes[o].body.as_mut() {
                    m.deactivate(cx);
                }
                let acts = &mut self.nodes[o].actions;
                if !acts.blocking {
                    acts.clear_once(&mut *cx.rng);
                }
            }
            if let Some(n) = next_body
                && let Some(m) = self.nodes[n].body.as_mut()
            {
                m.activate(cx);
            }
        }
        self.last_body = next_body;
        // Timers tick after the behaviour.
        for t in self.states.timers.values_mut() {
            t.tick(dt as f32, &mut *cx.rng);
        }
        if let Some(n) = next_body {
            cx.target = self.nodes[n].sensor.info.position;
        }
        if let Some(n) = next_body
            && let Some(m) = self.nodes[n].body.as_mut()
        {
            m.compute(cx, dt, body);
        }
        self.cache = cache;
        for b in self.states.beacons.values_mut() {
            if b.2 && b.1 != -1.0 {
                b.1 -= dt;
                if b.1 <= 0.0 {
                    b.2 = false;
                }
            }
        }
        self.states.los_ttl -= dt as f32;
        if self.states.los_ttl <= 0.0 {
            self.states.los_ttl = 0.09 + cx.rng.next() as f32 * 0.02;
            self.states.los.clear();
            self.states.los_back.clear();
            self.states.friend_in_line.clear();
        }
        if let Some(n) = self.next_head
            && let Some(h) = &self.nodes[n].head
        {
            match h {
                Head::Watch {
                    relative_turn_speed,
                } => {
                    let info = &self.nodes[n].sensor.info;
                    match info.position {
                        Some(p) => {
                            let eye = info
                                .target
                                .and_then(|id| world.entity(id))
                                .map_or(0.0, |t| t.eye_height);
                            let me = world.position();
                            let (x, y, z) = (
                                p[0] - me[0],
                                p[1] + eye - (me[1] + world.eye_height()),
                                p[2] - me[2],
                            );
                            head.clear_translation();
                            head.set_yaw(crate::trig::normalize_turn(crate::trig::heading_from(
                                x, z,
                            )));
                            head.set_pitch(crate::trig::pitch_from(x, y, z));
                            head.relative_turn_speed = *relative_turn_speed;
                            head.has_relative_turn_speed = true;
                        }
                        None => head.clear(),
                    }
                }
                Head::Aim {
                    relative_turn_speed,
                    spread,
                    hit_probability,
                } => {
                    let info = &self.nodes[n].sensor.info;
                    let aim = self.states.aims.entry(n).or_default();
                    match info.position {
                        Some(p) => {
                            let me = world.position();
                            let mut start = [me[0], me[1] + world.eye_height(), me[2]];
                            let (look_yaw, look_pitch) = (world.head_yaw(), world.head_pitch());
                            let mut t = p;
                            let seen = info.target.and_then(|id| world.entity(id));
                            let bx = seen.as_ref().map_or([0.0; 6], |s| s.hit_box);
                            // Close combat: at its own height within the
                            // target's box.
                            if aim.ballistic.is_none() && seen.is_some() {
                                let (lo, hi) = (t[1] + bx[1], t[1] + bx[4]);
                                t[1] = if lo > start[1] {
                                    lo
                                } else if hi < start[1] {
                                    hi
                                } else {
                                    start[1]
                                };
                            }
                            let near = crate::sense::dist2(start, t) <= 16.0;
                            if let Some(b) = aim.ballistic {
                                // A projectile: from where it leaves, at a
                                // point of the target's box picked for each
                                // shot (or beside it, a miss).
                                aim.set_depth_offset(b.depth, b.pitch_adjust);
                                let off = if near {
                                    [0.0; 3]
                                } else {
                                    crate::aim::start_offset(&b, look_yaw, look_pitch)
                                };
                                if info.target.is_some() && info.target != aim.last_target {
                                    aim.last_target = info.target;
                                    aim.have_attacked = true;
                                }
                                if aim.have_attacked {
                                    aim.spread_offset = [0.0; 3];
                                    aim.target_offset = [0.0; 3];
                                    if *spread > 0.0 && cx.rng.next() > *hit_probability {
                                        let s2 =
                                            2.0 * spread * crate::sense::dist2(start, t).sqrt()
                                                / 10.0;
                                        for a in 0..3 {
                                            aim.spread_offset[a] = (cx.rng.next() - 0.5) * s2;
                                        }
                                    } else {
                                        for a in 0..3 {
                                            let f = 0.1 + 0.8 * cx.rng.next();
                                            aim.target_offset[a] = bx[a] + (bx[a + 3] - bx[a]) * f;
                                        }
                                    }
                                    aim.have_attacked = false;
                                }
                                for a in 0..3 {
                                    t[a] += aim.spread_offset[a] + aim.target_offset[a];
                                    start[a] += off[a];
                                }
                            } else {
                                aim.set_depth_offset(0.0, false);
                            }
                            let (mut x, mut y, mut z) =
                                (t[0] - start[0], t[1] - start[1], t[2] - start[2]);
                            if near && let Some(b) = aim.ballistic {
                                // Close by: straight at it, from the side
                                // the projectile leaves.
                                let mut yaw = look_yaw;
                                let mut pitch = look_pitch;
                                let xz = x * x + z * z;
                                if xz >= 1.0e-4 {
                                    yaw = crate::trig::normalize_turn(crate::trig::heading_from(
                                        x, z,
                                    ));
                                    let inv = 1.0 / xz.sqrt();
                                    let mut h = b.horizontal;
                                    if b.depth != 0.0 && !b.pitch_adjust {
                                        h += b.depth;
                                    }
                                    let (dx, dy, dz) = (h * x * inv, -b.vertical, h * z * inv);
                                    x -= dx;
                                    y -= dy;
                                    z -= dz;
                                }
                                if xz + y * y >= 1.0e-4 {
                                    pitch = crate::trig::pitch_from(x, y, z);
                                }
                                aim.set_orientation(yaw, pitch);
                                aim.target = info.target;
                            } else if aim.compute_solution(x, y, z) {
                                aim.target = info.target;
                            } else {
                                let xz = x * x + z * z;
                                let yaw = if xz >= 1.0e-4 {
                                    crate::trig::normalize_turn(crate::trig::heading_from(x, z))
                                } else {
                                    look_yaw
                                };
                                let pitch = if xz + y * y >= 1.0e-4 {
                                    crate::trig::pitch_from(x, y, z)
                                } else {
                                    look_pitch
                                };
                                aim.set_orientation(yaw, pitch);
                                aim.target = None;
                            }
                            head.clear_translation();
                            head.set_yaw(aim.yaw());
                            head.set_pitch(aim.pitch());
                            head.relative_turn_speed = *relative_turn_speed;
                            head.has_relative_turn_speed = true;
                        }
                        None => head.clear(),
                    }
                }
                Head::Unsupported(_) => {}
            }
        }
    }

    /// Refreshes who the NPC sees (every tick, also while its behaviour is
    /// still locked after spawning).
    pub fn sense(&mut self, dt: f32, world: &dyn World) {
        self.world_tick(dt);
        // The target memory ticks before the behaviour, every tick.
        if let Some(m) = self.states.memory.as_mut() {
            m.tick(dt, world);
        }
        let at = world.position();
        self.cache.tick(
            dt,
            at,
            &|radius, players| world.near(radius, players),
            &|radius| world.near_items(radius),
        );
    }

    /// The official world support's tick: attitude overrides run out and
    /// the attitude cache clears every 0.1 s. It runs every tick from the
    /// tick the creature is made (the spawn lock only holds the behaviour
    /// back), after the behaviour; run before the next behaviour tick, as
    /// `sense` does, it is the same.
    pub fn world_tick(&mut self, dt: f32) {
        self.states.attitude_overrides.retain(|_, o| {
            o.1 = (o.1 - dt as f64).max(0.0);
            o.1 > 0.0
        });
        self.states.attitude_clear -= dt as f64;
        if self.states.attitude_clear <= 0.0 {
            self.states.attitudes.clear();
            self.states.attitude_clear = 0.1;
        }
    }

    /// Notes damage the NPC took (`attacker` only when NPCs can detect it;
    /// `dot` for damage over time). Its behaviour senses it next.
    pub fn suffer(&mut self, cause: &str, attacker: Option<u64>, amount: f64, dot: bool) {
        self.states.damage.all.record(cause, attacker, amount);
        if !dot {
            self.states.damage.direct.record(cause, attacker, amount);
        }
    }

    /// Forgets the damage taken, after the NPC's steering (every tick).
    /// It killed `victim`, which was at `at`.
    pub fn killed(&mut self, victim: u64, at: [f64; 3]) {
        self.states.damage.kills.push((victim, at));
    }

    pub fn clear_damage(&mut self) {
        self.states.damage = DamageData::default();
    }

    /// Queues a beacon message for the NPC (kept only when its role listens
    /// to it); `age` -1 never expires.
    pub fn receive(&mut self, message: &str, target: Option<u64>, age: f64) {
        if age < 0.0 && age != -1.0 {
            return;
        }
        if let Some(b) = self.states.beacons.get_mut(message) {
            *b = (target, age, true);
        }
    }

    /// Whether any action is waiting out a delay.
    pub fn busy(&self) -> bool {
        self.nodes
            .iter()
            .any(|n| n.actions.list.iter().any(Action::is_busy))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    use crate::collision::{BlockFacts, Boxes, Cell, FluidFacts};
    use crate::motions::Cx;
    use crate::walk::{Env, Params, Walk};

    const PIG: [f64; 6] = [-0.4, 0.0, -0.4, 0.4, 0.8, 0.4];

    /// Stone below y 64, all loaded.
    struct Flat;
    impl crate::collision::World for Flat {
        fn cell(&self, _: i32, y: i32, _: i32) -> Option<Cell> {
            Some(Cell {
                id: (y < 64) as i32,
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
            FluidFacts {
                max_level: 8,
                ..FluidFacts::default()
            }
        }
        fn boxes(&self, _: i32, _: i32) -> Boxes {
            Boxes::unit()
        }
    }
    impl Env for Flat {}

    /// Stone below y 64 plus the given solid blocks.
    struct Blocks(std::collections::HashSet<(i32, i32, i32)>);
    impl crate::collision::World for Blocks {
        fn cell(&self, x: i32, y: i32, z: i32) -> Option<Cell> {
            Some(Cell {
                id: (y < 64 || self.0.contains(&(x, y, z))) as i32,
                ..Cell::default()
            })
        }
        fn column_loaded(&self, _: i32, _: i32) -> bool {
            true
        }
        fn block(&self, id: i32) -> BlockFacts {
            Flat.block(id)
        }
        fn fluid(&self, id: i32) -> FluidFacts {
            Flat.fluid(id)
        }
        fn boxes(&self, _: i32, _: i32) -> Boxes {
            Boxes::unit()
        }
    }
    impl Env for Blocks {}

    /// A simple repeatable sequence of numbers in [0, 1).
    struct Seq(u64);
    impl Rng for Seq {
        fn next(&mut self) -> f64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 11) as f64 / (1u64 << 53) as f64
        }
    }

    struct Fixed(f64);
    impl Rng for Fixed {
        fn next(&mut self) -> f64 {
            self.0
        }
    }

    /// Played animations; like the NPC entity, a status or movement slot
    /// only plays when its animation changes (action always).
    #[derive(Default)]
    struct Log(Vec<String>, HashMap<String, Option<String>>);
    impl World for Log {
        fn play_animation(&mut self, slot: &str, a: Option<&str>) {
            let now = a.map(str::to_owned);
            if slot != "Action" && self.1.get(slot).cloned().unwrap_or(None) == now {
                return;
            }
            self.1.insert(slot.to_owned(), now);
            self.0.push(format!("{slot}:{}", a.unwrap_or("-")));
        }
    }

    /// Idle → after a 1 s timeout → Sleep, with the transition's animation
    /// played first.
    #[test]
    fn states_timeouts_and_transitions() {
        let role = json!({
            "StartState": "Idle",
            "Instructions": [
                {"Sensor": {"Type": "State", "State": {"Main": "Idle", "Sub": "Default", "DefaultSub": true}},
                 "ActionsBlocking": true,
                 "Actions": [
                    {"Type": "Timeout", "Delay": [1.0, 1.0]},
                    {"Type": "State", "State": {"Main": "Sleep", "Sub": "Default", "DefaultSub": true}}]},
                {"Sensor": {"Type": "State", "State": {"Main": "Sleep", "Sub": "Default", "DefaultSub": true}},
                 "BodyMotion": {"Type": "Nothing"}}
            ],
            "StateTransitions": [
                {"States": [{"From": ["Idle"], "To": ["Sleep"]}],
                 "Actions": [{"Type": "PlayAnimation", "Slot": "Status", "Animation": "Laydown"}]}
            ]
        });
        let mut rng = Fixed(0.0);
        let mut brain = Brain::build(&role, &mut rng);
        assert!(brain.unsupported.is_empty(), "{:?}", brain.unsupported);
        let mut log = Log::default();
        let (mut body, mut head) = (Steering::default(), Steering::default());
        let dt = 1.0 / 30.0;
        let env = Flat;
        let mut walk = Walk::new(Params::default(), PIG, 0.5, [0.5, 64.0, 0.5], 0.0);
        let mut ticks = 0;
        let mut step = |brain: &mut Brain, log: &mut Log, walk: &mut Walk| {
            let mut cx = Cx {
                walk,
                env: &env,
                leash: [0.5, 64.0, 0.5],
                speed_mult: 1.0,
                target: None,
                rng: &mut rng,
            };
            brain.tick(dt, log, &mut cx, &mut body, &mut head);
        };
        while brain.states.main == "Idle" {
            step(&mut brain, &mut log, &mut walk);
            ticks += 1;
            assert!(ticks < 100);
        }
        // 1 s of delay, then the state action the tick after.
        assert!((30..=33).contains(&ticks), "{ticks}");
        assert!(log.0.is_empty());
        step(&mut brain, &mut log, &mut walk);
        assert_eq!(log.0, vec!["Status:Laydown"]);
        step(&mut brain, &mut log, &mut walk);
        assert!(matches!(brain.body_motion(), Some(Body::Nothing)));
    }

    /// An And reports the first inner sensor with a position (a Not has
    /// none), so SetMarkedTarget marks the mob an inner Or sensed.
    #[test]
    fn composite_sensors_pass_their_match_on() {
        struct W(Seen);
        impl World for W {
            fn near(&self, _r: f64, players: bool) -> Vec<Seen> {
                if players {
                    vec![self.0.clone()]
                } else {
                    Vec::new()
                }
            }
            fn entity(&self, id: u64) -> Option<Seen> {
                (id == self.0.id).then(|| self.0.clone())
            }
        }
        let role = json!({"Instructions": [
            {"Continue": true, "Sensor": {"Type": "Target"},
             "Actions": [{"Type": "SetFlag", "Name": "Marked"}]},
            {"Sensor": {"Type": "And", "Sensors": [
                {"Type": "Not", "Sensor": {"Type": "Target", "Range": 1}},
                {"Type": "Or", "Sensors": [
                    {"Type": "State", "State": "Nowhere"},
                    {"Type": "Player", "Range": 10}]}]},
             "Actions": [{"Type": "SetMarkedTarget", "TargetSlot": "LockedTarget"}]}]});
        let mut rng = Fixed(0.0);
        let mut brain = Brain::build(&role, &mut rng);
        let mut w = W(Seen {
            id: 7,
            position: [5.0, 0.0, 0.0],
            player: true,
            ..Seen::default()
        });
        let env = Flat;
        let mut walk = Walk::new(Params::default(), PIG, 0.5, [0.0; 3], 0.0);
        for _ in 0..2 {
            brain.sense(1.0 / 30.0, &w);
            let (mut body, mut head) = (Steering::default(), Steering::default());
            let mut cx = Cx {
                walk: &mut walk,
                env: &env,
                leash: [0.0; 3],
                speed_mult: 1.0,
                target: None,
                rng: &mut rng,
            };
            brain.tick(1.0 / 30.0, &mut w, &mut cx, &mut body, &mut head);
        }
        assert_eq!(brain.states.marked.get("LockedTarget"), Some(&7));
        assert!(brain.states.flags.get("Marked").copied().unwrap_or(false));
    }

    /// SetStat runs only on a stat the NPC has, LeaveFlock only in a flock;
    /// SpawnParticles fires on the model at once, and a delayed Sensor one
    /// at the sensed position plus its offset when its delay has passed.
    #[test]
    fn stats_flocks_and_particles() {
        #[derive(Default)]
        struct W(Vec<String>, bool);
        impl World for W {
            fn has_stat(&self, name: &str) -> bool {
                name == "Health"
            }
            fn set_stat(&mut self, name: &str, value: f32, add: bool) {
                self.0.push(format!("stat {name} {value} {add}"));
            }
            fn flock(&self) -> Option<bool> {
                self.1.then_some(true)
            }
            fn leave_flock(&mut self) {
                self.1 = false;
                self.0.push("leave".into());
            }
            fn spawn_particles(&mut self, p: &Particles, at: [f64; 3]) {
                self.0.push(format!("{} {} {:?}", p.system, p.sensor, at));
            }
            fn position(&self) -> [f64; 3] {
                [1.0, 2.0, 3.0]
            }
        }
        let role = json!({"Instructions": [
            {"Sensor": {"Type": "Self"}, "Continue": true, "Actions": [
                {"Type": "SetStat", "Stat": "Mana", "Value": 1, "Once": true},
                {"Type": "SetStat", "Stat": "Health", "Value": 5, "Add": true, "Once": true},
                {"Type": "LeaveFlock", "Once": true},
                {"Type": "SpawnParticles", "ParticleSystem": "A", "Offset": [0, 2, 0], "Once": true},
                {"Type": "SpawnParticles", "ParticleSystem": "B", "Offset": [0, 1, 0],
                 "PositionSource": "Sensor", "Delay": [0.1, 0.1], "Once": true}]},
            {"Sensor": {"Type": "Any"}, "BodyMotion": {"Type": "Nothing"}}]});
        let mut rng = Fixed(0.0);
        let mut brain = Brain::build(&role, &mut rng);
        assert!(brain.unsupported.is_empty(), "{:?}", brain.unsupported);
        let mut w = W(Vec::new(), true);
        let env = Flat;
        let mut walk = Walk::new(Params::default(), PIG, 0.5, [0.0; 3], 0.0);
        for _ in 0..5 {
            let (mut body, mut head) = (Steering::default(), Steering::default());
            let mut cx = Cx {
                walk: &mut walk,
                env: &env,
                leash: [0.0; 3],
                speed_mult: 1.0,
                target: None,
                rng: &mut rng,
            };
            brain.tick(1.0 / 30.0, &mut w, &mut cx, &mut body, &mut head);
            w.0.push("-".into());
        }
        assert_eq!(
            w.0,
            vec![
                "stat Health 5 true",
                "leave",
                "A false [0.0, 0.0, 0.0]",
                "-",
                "-",
                "-",
                // 0.1 s less three ticks leaves a sliver: the fourth.
                "-",
                "B true [1.0, 3.0, 3.0]",
                "-",
            ]
        );
    }

    /// A beacon message is sensed once (consumed) and marks its target;
    /// messages the role does not listen to are dropped, and targets out of
    /// range are not sensed.
    #[test]
    fn beacon_messages() {
        let role = json!({
            "StartState": "Idle",
            "Instructions": [
                {"Sensor": {"Type": "Beacon", "Message": "Hi", "TargetSlot": "LockedTarget", "Range": 5.0},
                 "Actions": [{"Type": "PlayAnimation", "Slot": "Action", "Animation": "Wave"}]}
            ]
        });
        struct W(Log);
        impl World for W {
            fn play_animation(&mut self, slot: &str, a: Option<&str>) {
                self.0.play_animation(slot, a);
            }
            fn entity(&self, id: u64) -> Option<Seen> {
                (id == 7).then(|| Seen {
                    id: 7,
                    position: [3.0, 0.0, 0.0],
                    ..Seen::default()
                })
            }
        }
        let mut rng = Fixed(0.0);
        let mut brain = Brain::build(&role, &mut rng);
        let mut w = W(Log::default());
        let env = Flat;
        let mut walk = Walk::new(Params::default(), PIG, 0.5, [0.0, 64.0, 0.0], 0.0);
        let mut step = |brain: &mut Brain, w: &mut W| {
            let (mut body, mut head) = (Steering::default(), Steering::default());
            let mut cx = Cx {
                walk: &mut walk,
                env: &env,
                leash: [0.0; 3],
                speed_mult: 1.0,
                rng: &mut rng,
                target: None,
            };
            brain.tick(1.0 / 30.0, w, &mut cx, &mut body, &mut head);
        };
        brain.receive("Bye", Some(7), 1.0);
        step(&mut brain, &mut w);
        assert!(w.0.0.is_empty());
        brain.receive("Hi", Some(7), 1.0);
        step(&mut brain, &mut w);
        assert_eq!(w.0.0, vec!["Action:Wave"]);
        assert_eq!(brain.states.marked.get("LockedTarget"), Some(&7));
        step(&mut brain, &mut w);
        assert_eq!(w.0.0.len(), 1, "consumed");
        // A message out of range is not sensed.
        brain.states.marked.clear();
        brain.receive("Hi", Some(7), 1.0);
        brain.states.beacons.get_mut("Hi").unwrap().1 = 1.0;
        let far = json!({"StartState": "Idle", "Instructions": [{"Sensor": {"Type": "Beacon", "Message": "Hi", "Range": 2.0},
            "Actions": [{"Type": "PlayAnimation", "Slot": "Action", "Animation": "Wave"}]}]});
        let mut b2 = Brain::build(&far, &mut Fixed(0.0));
        b2.receive("Hi", Some(7), 1.0);
        step(&mut b2, &mut w);
        assert_eq!(w.0.0.len(), 1);
    }

    /// Stored positions: a slot never stored reads as the origin, a stored
    /// one as what the instruction sensed, and with UseMarkedTarget the
    /// slot's entity, all within [MinRange, Range].
    #[test]
    fn stored_positions() {
        struct W(Log, [f64; 3]);
        impl World for W {
            fn play_animation(&mut self, slot: &str, a: Option<&str>) {
                self.0.play_animation(slot, a);
            }
            fn position(&self) -> [f64; 3] {
                self.1
            }
            fn entity(&self, id: u64) -> Option<Seen> {
                (id == 7).then(|| Seen {
                    id: 7,
                    position: [3.0, 0.0, 0.0],
                    ..Seen::default()
                })
            }
        }
        let run = |role: Value, w: &mut W, prep: &dyn Fn(&mut Brain)| -> Brain {
            let mut rng = Fixed(0.0);
            let mut brain = Brain::build(&role, &mut rng);
            prep(&mut brain);
            let env = Flat;
            let mut walk = Walk::new(Params::default(), PIG, 0.5, w.1, 0.0);
            let (mut body, mut head) = (Steering::default(), Steering::default());
            let mut cx = Cx {
                walk: &mut walk,
                env: &env,
                leash: [0.0; 3],
                speed_mult: 1.0,
                rng: &mut rng,
                target: None,
            };
            brain.tick(1.0 / 30.0, w, &mut cx, &mut body, &mut head);
            brain
        };
        let read = json!({"Instructions": [{"Sensor": {"Type": "ReadPosition", "Slot": "Spot", "Range": 1.0},
            "Actions": [{"Type": "PlayAnimation", "Slot": "Action", "Animation": "Near"}]}]});
        let mut w = W(Log::default(), [0.5, 0.0, 0.0]);
        run(read.clone(), &mut w, &|_| {});
        assert_eq!(w.0.0, vec!["Action:Near"], "unset slot reads as the origin");
        let mut w = W(Log::default(), [5.0, 0.0, 0.0]);
        run(read.clone(), &mut w, &|_| {});
        assert!(w.0.0.is_empty());
        run(read, &mut w, &|b| {
            b.states.positions.insert("Spot".into(), [5.5, 0.0, 0.0]);
        });
        assert_eq!(w.0.0, vec!["Action:Near"]);
        // StorePosition keeps what the sensor saw.
        let store = json!({"Instructions": [{"Sensor": {"Type": "Target", "TargetSlot": "LockedTarget"},
            "Actions": [{"Type": "StorePosition", "Slot": "Spot"}]}]});
        let mut w = W(Log::default(), [0.0; 3]);
        let b = run(store, &mut w, &|b| {
            b.states.marked.insert("LockedTarget".into(), 7);
        });
        assert_eq!(b.states.positions.get("Spot"), Some(&[3.0, 0.0, 0.0]));
        // UseMarkedTarget reads the slot's entity.
        let marked = |min: f64| {
            json!({"Instructions": [{"Sensor": {"Type": "ReadPosition", "Slot": "LockedTarget",
                "UseMarkedTarget": true, "MinRange": min, "Range": 4.0},
                "Actions": [{"Type": "PlayAnimation", "Slot": "Action", "Animation": "Near"}]}]})
        };
        run(marked(1.0), &mut w, &|_| {});
        assert!(w.0.0.is_empty(), "nothing marked");
        let mark = |b: &mut Brain| {
            b.states.marked.insert("LockedTarget".into(), 7);
        };
        run(marked(1.0), &mut w, &mark);
        assert_eq!(w.0.0, vec!["Action:Near"]);
        run(marked(3.5), &mut w, &mark);
        assert_eq!(w.0.0.len(), 1, "closer than MinRange");
    }

    /// SetMarkedTarget marks the sensed entity (and clears the slot without
    /// one); OverrideAttitude holds an attitude for its duration, counted
    /// by the world tick.
    #[test]
    fn mark_and_override() {
        struct W;
        impl World for W {
            fn near(&self, _r: f64, players: bool) -> Vec<Seen> {
                if players {
                    vec![Seen {
                        id: 7,
                        player: true,
                        position: [1.0, 0.0, 0.0],
                        ..Seen::default()
                    }]
                } else {
                    Vec::new()
                }
            }
            fn entity(&self, id: u64) -> Option<Seen> {
                self.near(0.0, true).into_iter().find(|s| s.id == id)
            }
        }
        let role = json!({"Instructions": [{"Sensor": {"Type": "Player", "Range": 5},
            "Actions": [{"Type": "SetMarkedTarget", "TargetSlot": "Hunted"},
                        {"Type": "OverrideAttitude", "Attitude": "Friendly", "Duration": 0.1}]}]});
        let mut rng = Fixed(0.0);
        let mut brain = Brain::build(&role, &mut rng);
        let env = Flat;
        let mut walk = Walk::new(Params::default(), PIG, 0.5, [0.0; 3], 0.0);
        brain.sense(1.0 / 30.0, &W);
        let (mut body, mut head) = (Steering::default(), Steering::default());
        let mut cx = Cx {
            walk: &mut walk,
            env: &env,
            leash: [0.0; 3],
            speed_mult: 1.0,
            rng: &mut rng,
            target: None,
        };
        brain.tick(1.0 / 30.0, &mut W, &mut cx, &mut body, &mut head);
        assert_eq!(brain.states.marked.get("Hunted"), Some(&7));
        assert_eq!(
            brain.states.attitude_overrides.get(&7).map(|o| o.0),
            Some(Attitude::Friendly)
        );
        for _ in 0..3 {
            brain.world_tick(1.0 / 30.0);
        }
        assert!(brain.states.attitude_overrides.is_empty(), "ran out");
    }

    /// Combat memory: the CombatTargets collector remembers every match by
    /// attitude (and keeps scanning), AddToHostileTargetMemory adds the
    /// sensed entity, HasHostileTargetMemory sees the hostiles; memories
    /// run out and are forgotten when the target goes.
    #[test]
    fn target_memory() {
        struct W(Vec<Seen>);
        impl World for W {
            fn near(&self, _r: f64, players: bool) -> Vec<Seen> {
                self.0
                    .iter()
                    .filter(|s| s.player == players)
                    .cloned()
                    .collect()
            }
            fn entity(&self, id: u64) -> Option<Seen> {
                self.0.iter().find(|s| s.id == id).cloned()
            }
        }
        let npc = |id: u64, x: f64, role: &str| Seen {
            id,
            position: [x, 0.0, 0.0],
            role: Some(role.into()),
            ..Seen::default()
        };
        let role = json!({"DefaultNPCAttitude": "Hostile", "Instructions": [
            {"Sensor": {"Type": "HasHostileTargetMemory"},
             "Actions": [{"Type": "SetFlag", "Name": "Remembers"}], "Continue": true},
            {"Sensor": {"Type": "Mob", "Range": 10, "Collector": {"Type": "CombatTargets"}},
             "Actions": [{"Type": "SetFlag", "Name": "Saw"}]}]});
        let mut rng = Fixed(0.0);
        let mut brain = Brain::build(&role, &mut rng);
        brain.states.memory = Some(TargetMemory::new(0.1));
        let mut w = W(vec![npc(5, 3.0, "Bear"), npc(6, 2.0, "Wolf")]);
        let env = Flat;
        let mut walk = Walk::new(Params::default(), PIG, 0.5, [0.0; 3], 0.0);
        let mut step = |brain: &mut Brain, w: &mut W| {
            brain.sense(1.0 / 30.0, w);
            let (mut body, mut head) = (Steering::default(), Steering::default());
            let mut cx = Cx {
                walk: &mut walk,
                env: &env,
                leash: [0.0; 3],
                speed_mult: 1.0,
                rng: &mut rng,
                target: None,
            };
            brain.tick(1.0 / 30.0, w, &mut cx, &mut body, &mut head);
        };
        step(&mut brain, &mut w);
        let m = brain.states.memory.as_ref().unwrap();
        // Both seen, nearest first; the closest hostile kept.
        assert_eq!(
            m.hostiles.iter().map(|h| h.0).collect::<Vec<_>>(),
            vec![6, 5]
        );
        assert_eq!(m.closest, Some(6));
        assert!(!brain.states.flags.contains_key("Remembers"), "not yet");
        step(&mut brain, &mut w);
        assert_eq!(brain.states.flags.get("Remembers"), Some(&true));
        // Gone: forgotten at once; out of sight: forgotten after its time.
        w.0.retain(|s| s.id != 6);
        brain.sense(1.0 / 30.0, &w);
        let m = brain.states.memory.as_ref().unwrap();
        assert_eq!(m.hostiles.iter().map(|h| h.0).collect::<Vec<_>>(), vec![5]);
        assert_eq!(m.closest, None);
        w.0.clear();
        let mut w2 = W(vec![npc(5, 30.0, "Bear")]);
        for _ in 0..3 {
            brain.sense(1.0 / 30.0, &w2);
        }
        assert!(brain.states.memory.as_ref().unwrap().hostiles.is_empty());
        // AddToHostileTargetMemory adds the sensed entity.
        let add = json!({"Instructions": [{"Sensor": {"Type": "Mob", "Range": 40},
            "Actions": [{"Type": "AddToHostileTargetMemory"}]}]});
        let mut b2 = Brain::build(&add, &mut Fixed(0.0));
        b2.states.memory = Some(TargetMemory::new(5.0));
        step(&mut b2, &mut w2);
        assert_eq!(b2.states.memory.as_ref().unwrap().hostiles, vec![(5, 5.0)]);
        // Without a memory the action still runs (and does nothing).
        let mut b3 = Brain::build(&add, &mut Fixed(0.0));
        step(&mut b3, &mut w2);
        assert!(b3.states.memory.is_none());
        w2.0.clear();
    }

    /// The Attack action starts an attack (its pause drawn from its range)
    /// only while no attack runs or pauses.
    #[test]
    fn attack_action() {
        #[derive(Default)]
        struct W {
            busy: bool,
            started: Vec<(Option<String>, String, f64)>,
        }
        impl World for W {
            fn executing_attack(&self) -> bool {
                self.busy
            }
            fn attack(&mut self, a: Option<&str>, ty: &str, _c: f64, pause: f64, _f: bool) {
                self.started
                    .push((a.map(str::to_owned), ty.to_owned(), pause));
                self.busy = true;
            }
        }
        let role = json!({"Instructions": [{"Sensor": {"Type": "Any"},
            "Actions": [{"Type": "Attack", "Attack": "Root_Bite", "AttackPauseRange": [2.0, 3.0]}]}]});
        let mut rng = Fixed(0.5);
        let mut brain = Brain::build(&role, &mut rng);
        let mut w = W::default();
        let env = Flat;
        let mut walk = Walk::new(Params::default(), PIG, 0.5, [0.0; 3], 0.0);
        for _ in 0..3 {
            let (mut body, mut head) = (Steering::default(), Steering::default());
            let mut cx = Cx {
                walk: &mut walk,
                env: &env,
                leash: [0.0; 3],
                speed_mult: 1.0,
                rng: &mut rng,
                target: None,
            };
            brain.tick(1.0 / 30.0, &mut w, &mut cx, &mut body, &mut head);
        }
        assert_eq!(
            w.started,
            vec![(Some("Root_Bite".into()), "Primary".into(), 2.5)]
        );
    }

    /// Inventory actions reach the world with their operation, item and
    /// slot: on the NPC itself, or on the sensed target (none without
    /// one). A state change whose transition equips a weapon finishes, so
    /// the new state's instructions run (intelligent roles were stuck in
    /// such transitions).
    #[test]
    fn inventory_action_and_transition() {
        #[derive(Default)]
        struct W(Vec<(Option<u64>, InventoryOp, Option<String>, i8)>);
        impl World for W {
            fn inventory(&mut self, t: Option<u64>, a: &Inventory) {
                self.0.push((t, a.op, a.item.clone(), a.slot));
            }
        }
        let role = json!({"StartState": "Idle",
            "Instructions": [
                {"Sensor": {"Type": "State", "State": {"Main": "Idle", "Sub": "Default", "DefaultSub": true}},
                 "Actions": [{"Type": "Inventory", "Operation": "SetHotbar", "Item": "Weapon_Club", "Slot": 1.0, "UseTarget": false},
                             {"Type": "State", "State": {"Main": "Combat", "Sub": "Default", "DefaultSub": true}}]},
                {"Sensor": {"Type": "State", "State": {"Main": "Combat", "Sub": "Default", "DefaultSub": true}},
                 "Actions": [{"Type": "Inventory", "Operation": "EquipOffHand", "Slot": -1.0}]}],
            "StateTransitions": [{"States": [{"From": [], "To": ["Combat"]}],
                "Actions": [{"Type": "Inventory", "Operation": "EquipHotbar", "Slot": 0.0, "UseTarget": false}]}]});
        let mut rng = Fixed(0.5);
        let mut brain = Brain::build(&role, &mut rng);
        assert!(brain.unsupported.is_empty(), "{:?}", brain.unsupported);
        let mut w = W::default();
        let env = Flat;
        let mut walk = Walk::new(Params::default(), PIG, 0.5, [0.0; 3], 0.0);
        for _ in 0..4 {
            let (mut body, mut head) = (Steering::default(), Steering::default());
            let mut cx = Cx {
                walk: &mut walk,
                env: &env,
                leash: [0.0; 3],
                speed_mult: 1.0,
                rng: &mut rng,
                target: None,
            };
            brain.tick(1.0 / 30.0, &mut w, &mut cx, &mut body, &mut head);
        }
        assert_eq!(brain.states.main, "Combat");
        // The off-hand action wants a target (UseTarget by default): none.
        assert_eq!(
            w.0,
            vec![
                (None, InventoryOp::SetHotbar, Some("Weapon_Club".into()), 1),
                (None, InventoryOp::EquipHotbar, None, 0),
            ]
        );
    }

    /// The Kill sensor matches in the tick after a kill, at the victim's
    /// place, and no longer once the damage data is cleared.
    #[test]
    fn kill_sensor() {
        let role = json!({"Instructions": [{"Sensor": {"Type": "Kill"},
            "Actions": [{"Type": "PlayAnimation", "Slot": "Status", "Animation": "Laugh"}]}]});
        let mut rng = Fixed(0.5);
        let mut brain = Brain::build(&role, &mut rng);
        let mut log = Log::default();
        let env = Flat;
        let mut walk = Walk::new(Params::default(), PIG, 0.5, [0.0; 3], 0.0);
        let mut tick = |brain: &mut Brain, log: &mut Log, rng: &mut Fixed| {
            let (mut body, mut head) = (Steering::default(), Steering::default());
            let mut cx = Cx {
                walk: &mut walk,
                env: &env,
                leash: [0.0; 3],
                speed_mult: 1.0,
                rng,
                target: None,
            };
            brain.tick(1.0 / 30.0, log, &mut cx, &mut body, &mut head);
            brain.clear_damage();
        };
        tick(&mut brain, &mut log, &mut rng);
        assert!(log.0.is_empty());
        brain.killed(7, [1.0, 2.0, 3.0]);
        tick(&mut brain, &mut log, &mut rng);
        assert_eq!(log.0.len(), 1);
        assert!(
            brain
                .nodes
                .iter()
                .any(|n| n.sensor.info.position == Some([1.0, 2.0, 3.0]))
        );
        tick(&mut brain, &mut log, &mut rng);
        assert_eq!(log.0.len(), 1);
    }

    /// The Damage sensor: the attacker that dealt the most is marked; a
    /// disabled group's damage is ignored unless Friendly; causes without
    /// an attacker by kind; damage is sensed until cleared.
    #[test]
    fn damage_sensor() {
        struct W;
        impl World for W {
            fn entity(&self, id: u64) -> Option<Seen> {
                (id == 7 || id == 8).then(|| Seen {
                    id,
                    player: id == 7,
                    position: [id as f64, 0.0, 0.0],
                    ..Seen::default()
                })
            }
            fn in_group(&self, group: &str, t: &Seen) -> bool {
                group == "Players" && t.player
            }
        }
        let run = |role: Value, hits: &[(&str, Option<u64>, f64)]| -> (bool, Option<u64>) {
            let mut rng = Fixed(0.0);
            let mut brain = Brain::build(&role, &mut rng);
            for (c, a, n) in hits {
                brain.suffer(c, *a, *n, false);
            }
            let env = Flat;
            let mut walk = Walk::new(Params::default(), PIG, 0.5, [0.0; 3], 0.0);
            let (mut body, mut head) = (Steering::default(), Steering::default());
            let mut cx = Cx {
                walk: &mut walk,
                env: &env,
                leash: [0.0; 3],
                speed_mult: 1.0,
                rng: &mut rng,
                target: None,
            };
            brain.tick(1.0 / 30.0, &mut W, &mut cx, &mut body, &mut head);
            (
                brain.states.flags.get("Hit").copied().unwrap_or(false),
                brain.states.marked.get("LockedTarget").copied(),
            )
        };
        let role = |sensor: Value, extra: Value| {
            let mut r = json!({"Instructions": [{"Sensor": sensor,
                "Actions": [{"Type": "SetFlag", "Name": "Hit"}]}]});
            if let Value::Object(m) = extra {
                r.as_object_mut().unwrap().extend(m);
            }
            r
        };
        let combat = json!({"Type": "Damage", "TargetSlot": "LockedTarget"});
        assert_eq!(run(role(combat.clone(), json!({})), &[]), (false, None));
        assert_eq!(
            run(
                role(combat.clone(), json!({})),
                &[("Physical", Some(8), 2.0), ("Physical", Some(7), 3.0)]
            ),
            (true, Some(7)),
            "the one that dealt the most"
        );
        let groups = json!({"DisableDamageGroups": ["Players"]});
        assert_eq!(
            run(
                role(combat.clone(), groups.clone()),
                &[("Physical", Some(7), 3.0)]
            ),
            (false, None)
        );
        let friendly = json!({"Type": "Damage", "Friendly": true, "TargetSlot": "LockedTarget"});
        assert_eq!(
            run(role(friendly, groups), &[("Physical", Some(7), 3.0)]),
            (true, Some(7))
        );
        // No attacker: physical damage still counts as combat; a fall only
        // with Other.
        assert_eq!(
            run(role(combat.clone(), json!({})), &[("Physical", None, 1.0)]),
            (true, None)
        );
        assert_eq!(
            run(role(combat, json!({})), &[("Fall", None, 1.0)]),
            (false, None)
        );
        let other = json!({"Type": "Damage", "Combat": false, "Other": true});
        assert_eq!(
            run(role(other, json!({})), &[("Fall", None, 1.0)]),
            (true, None)
        );
    }

    /// Random actions: the pick walks the runnable actions taking their
    /// weights off a random part of their total.
    #[test]
    fn random_action() {
        let role = json!({"Instructions": [{"Sensor": {"Type": "Any"},
            "Actions": [{"Type": "Random", "Actions": [
                {"Weight": 1.0, "Action": {"Type": "SetFlag", "Name": "A"}},
                {"Weight": 3.0, "Action": {"Type": "SetFlag", "Name": "B"}}]}]}]});
        for (roll, flag) in [(0.0, "A"), (0.2, "A"), (0.3, "B"), (0.9, "B")] {
            let mut rng = Fixed(roll);
            let mut brain = Brain::build(&role, &mut rng);
            let env = Flat;
            let mut walk = Walk::new(Params::default(), PIG, 0.5, [0.0; 3], 0.0);
            let (mut body, mut head) = (Steering::default(), Steering::default());
            let mut cx = Cx {
                walk: &mut walk,
                env: &env,
                leash: [0.0; 3],
                speed_mult: 1.0,
                rng: &mut rng,
                target: None,
            };
            brain.tick(
                1.0 / 30.0,
                &mut Log::default(),
                &mut cx,
                &mut body,
                &mut head,
            );
            assert_eq!(
                brain.states.flags.keys().collect::<Vec<_>>(),
                vec![flag],
                "{roll}"
            );
        }
    }

    /// A pig on flat ground: wander in a circle for a while, rest, repeat.
    #[test]
    fn wanders_in_its_circle() {
        let role = json!({
            "StartState": "Idle",
            "Instructions": [{"BodyMotion": {"Type": "Sequence", "Looped": true, "Motions": [
                {"Type": "Timer", "Time": [1, 5], "Motion": {"Type": "WanderInCircle", "Radius": 7.0, "MaxHeadingChange": 60, "RelativeSpeed": 0.18}},
                {"Type": "Timer", "Time": [3, 8], "Motion": {"Type": "Nothing"}}]}}]
        });
        let mut rng = Seq(12345);
        let mut brain = Brain::build(&role, &mut rng);
        assert!(brain.unsupported.is_empty(), "{:?}", brain.unsupported);
        let env = Flat;
        let p = Params {
            max_horizontal_speed: 4.0,
            acceleration: 100.0,
            gravity: 15.0,
            max_vertical_speed: 15.0,
            ..Params::default()
        };
        let mut walk = Walk::new(p, PIG, 0.5, [0.5, 64.0, 0.5], 0.0);
        walk.read_ground(&env);
        let mut log = Log::default();
        let mut far = 0.0f64;
        let mut moved = 0;
        for _ in 0..30 * 60 {
            let (mut body, mut head) = (Steering::default(), Steering::default());
            let before = walk.position;
            {
                let mut cx = Cx {
                    walk: &mut walk,
                    env: &env,
                    leash: [0.5, 64.0, 0.5],
                    speed_mult: 1.0,
                    target: None,
                    rng: &mut rng,
                };
                brain.tick(1.0 / 30.0, &mut log, &mut cx, &mut body, &mut head);
            }
            walk.steer(&env, &mut body, &mut head, 1.0 / 30.0);
            if walk.position != before {
                moved += 1;
            }
            let d = ((walk.position[0] - 0.5).powi(2) + (walk.position[2] - 0.5).powi(2)).sqrt();
            far = far.max(d);
            assert_eq!(walk.position[1], 64.0);
        }
        // It walks some of the time and stays near its leash point.
        assert!(moved > 30 * 5, "{moved}");
        assert!(far > 1.0 && far < 7.0 + 1.0, "{far}");
    }

    /// Lists what a role tree uses that the brain does not support yet: set
    /// BRAIN_ROLE to an expanded role JSON (npc_brain example output).
    #[test]
    #[ignore]
    fn unsupported_in_role() {
        let Ok(f) = std::env::var("BRAIN_ROLE") else {
            return;
        };
        let role: Value = serde_json::from_str(&std::fs::read_to_string(f).unwrap()).unwrap();
        let b = Brain::build(&role, &mut Fixed(0.0));
        for u in &b.unsupported {
            println!("unsupported: {u}");
        }
    }

    /// Runs a role for `BRAIN_TICKS` ticks (default 600) from its spawn and
    /// prints each animation with the tick it was played on (tick 0 is the
    /// spawn tick). The behaviour is locked for the role's spawn lock time,
    /// as on the official server.
    #[test]
    #[ignore]
    fn replay_role() {
        let Ok(f) = std::env::var("BRAIN_ROLE") else {
            return;
        };
        let ticks: usize = std::env::var("BRAIN_TICKS")
            .ok()
            .and_then(|t| t.parse().ok())
            .unwrap_or(600);
        let role: Value = serde_json::from_str(&std::fs::read_to_string(f).unwrap()).unwrap();
        let mut rng = Fixed(0.0);
        let mut brain = Brain::build(&role, &mut rng);
        for u in &brain.unsupported {
            println!("unsupported: {u}");
        }
        let mut lock = role
            .get("SpawnLockTime")
            .and_then(Value::as_f64)
            .unwrap_or(1.5) as f32;
        let dt = 1.0f32 / 30.0 + 1e-6;
        let env = Flat;
        let mut walk = Walk::new(Params::default(), PIG, 0.5, [0.5, 64.0, 0.5], 0.0);
        let mut log = Log::default();
        let mut locked = true;
        for tick in 0..ticks {
            if !locked {
                let (mut body, mut head) = (Steering::default(), Steering::default());
                let mut cx = Cx {
                    walk: &mut walk,
                    env: &env,
                    leash: [0.5, 64.0, 0.5],
                    speed_mult: 1.0,
                    target: None,
                    rng: &mut rng,
                };
                brain.tick(dt as f64, &mut log, &mut cx, &mut body, &mut head);
                for a in log.0.drain(..) {
                    println!("{tick} {a}");
                }
                if std::env::var("BRAIN_TRACE").is_ok() {
                    let timers: Vec<_> = brain
                        .states
                        .timers
                        .iter()
                        .map(|(k, t)| format!("{k}={:.3}/{}", t.value, t.state))
                        .collect();
                    println!(
                        "{tick} state {}.{} {timers:?}",
                        brain.states.main, brain.states.sub
                    );
                }
            }
            // The lock ends in this tick's command buffer: behaviour from the next.
            lock -= dt;
            if lock <= 0.0 {
                locked = false;
            }
        }
    }

    /// One NPC and one player moving by steps (`BRAIN_CASE`: role, NPC and
    /// player positions, eye heights, the player's moves by tick, cache
    /// phase). Prints, per tick from the spawn tick, the head's yaw and
    /// pitch and the animations played.
    #[test]
    #[ignore]
    fn replay_watch() {
        let Ok(f) = std::env::var("BRAIN_CASE") else {
            return;
        };
        let case: Value = serde_json::from_str(&std::fs::read_to_string(f).unwrap()).unwrap();
        let role: Value =
            serde_json::from_str(&std::fs::read_to_string(case["role"].as_str().unwrap()).unwrap())
                .unwrap();
        let v3 = |v: &Value| {
            [
                v[0].as_f64().unwrap(),
                v[1].as_f64().unwrap(),
                v[2].as_f64().unwrap(),
            ]
        };
        struct One {
            walls: Blocks,
            log: Log,
            npc: [f64; 3],
            eye: f64,
            player: [f64; 3],
            player_eye: f64,
            nav: (u8, f64, f64),
            obstructed: bool,
            /// Ticks the harness pretends an attack chain runs.
            attacking: u32,
            /// Head pitch and yaw (from the walk).
            head: (f32, f32),
            /// Where the player looks (pitch, yaw).
            player_head: (f32, f32),
            /// Where it was spawned (its leash).
            home: [f64; 3],
        }
        impl World for One {
            fn play_animation(&mut self, slot: &str, a: Option<&str>) {
                self.log.play_animation(slot, a);
            }
            fn eval_scope(&self) -> (bool, f32) {
                (self.obstructed, 1.0)
            }
            fn nav(&self) -> (u8, f64, f64) {
                self.nav
            }
            fn attack(&mut self, a: Option<&str>, _t: &str, _c: f64, pause: f64, _f: bool) {
                self.log
                    .0
                    .push(format!("attack {} pause {pause:.3}", a.unwrap_or("-")));
                // A bite chain (16 ticks) while the pause runs.
                self.attacking = 17u32.max((pause * 30.0).round() as u32);
            }
            fn executing_attack(&self) -> bool {
                self.attacking > 0
            }
            fn head_yaw(&self) -> f32 {
                self.head.1
            }
            fn head_pitch(&self) -> f32 {
                self.head.0
            }
            fn position(&self) -> [f64; 3] {
                self.npc
            }
            fn leash(&self) -> [f64; 3] {
                self.home
            }
            fn eye_height(&self) -> f64 {
                self.eye
            }
            fn near(&self, radius: f64, players: bool) -> Vec<Seen> {
                let p = self.entity(1).unwrap();
                if players && crate::sense::dist2(p.position, self.npc) <= radius * radius {
                    vec![p]
                } else {
                    Vec::new()
                }
            }
            fn line_of_sight(&self, from: [f64; 3], to: [f64; 3]) -> bool {
                crate::sense::line_of_sight(&self.walls, from, to)
            }
            fn entity(&self, id: u64) -> Option<Seen> {
                (id == 1).then(|| Seen {
                    id: 1,
                    position: self.player,
                    player: true,
                    eye_height: self.player_eye,
                    // The player model's hit box height.
                    box_y: [0.0, 1.85],
                    head: self.player_head,
                    ..Seen::default()
                })
            }
        }
        let blocks: std::collections::HashSet<(i32, i32, i32)> = case
            .get("blocks")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|b| {
                (
                    b[0].as_i64().unwrap() as i32,
                    b[1].as_i64().unwrap() as i32,
                    b[2].as_i64().unwrap() as i32,
                )
            })
            .collect();
        let mut w = One {
            walls: Blocks(blocks.clone()),
            log: Log::default(),
            npc: v3(&case["npc"]),
            eye: case["npc_eye"].as_f64().unwrap(),
            player: v3(&case["player"]),
            player_eye: case["player_eye"].as_f64().unwrap(),
            nav: (crate::walk::nav::INIT, 0.0, 0.0),
            obstructed: false,
            attacking: 0,
            head: (0.0, 0.0),
            player_head: (0.0, 0.0),
            home: v3(&case["npc"]),
        };
        let mut rng = Fixed(case["phase"].as_f64().unwrap_or(0.0));
        let mut brain = Brain::build(&role, &mut rng);
        // The target memory seconds of the role's combat balance asset.
        if let Some(d) = case.get("memory").and_then(Value::as_f64)
            && brain.combat_config.is_some()
        {
            brain.states.memory = Some(TargetMemory::new(d as f32));
        }
        for u in &brain.unsupported {
            println!("unsupported: {u}");
        }
        // A move may also turn the player's head: [tick, at, [pitch, yaw]].
        let moves: Vec<(i64, [f64; 3], Option<(f32, f32)>)> = case["moves"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| {
                let look = m.get(2).and_then(Value::as_array).map(|l| {
                    (
                        l[0].as_f64().unwrap_or(0.0) as f32,
                        l[1].as_f64().unwrap_or(0.0) as f32,
                    )
                });
                (m[0].as_i64().unwrap(), v3(&m[1]), look)
            })
            .collect();
        let ticks = case["ticks"].as_i64().unwrap();
        let mut lock = role
            .get("SpawnLockTime")
            .and_then(Value::as_f64)
            .unwrap_or(1.5) as f32;
        let dt = 1.0f32 / 30.0 + 1e-6;
        let env = Blocks(blocks);
        let deg = (std::f64::consts::PI / 180.0) as f32 as f64;
        let params = match case.get("params") {
            Some(c) => {
                let f = |k: &str| c[k].as_f64().unwrap();
                Params {
                    max_horizontal_speed: f("max_speed"),
                    gravity: f("gravity"),
                    max_vertical_speed: f("max_fall"),
                    jump_height: f("jump_height"),
                    acceleration: f("acceleration"),
                    max_climb_height: f("climb"),
                    descent_steepness: f("descent_steepness"),
                    descent_blending: f("descent_blending"),
                    jump_descent_steepness: f("jump_descent_steepness"),
                    max_rotation_speed: deg * f("rotation_speed"),
                    ..Params::default()
                }
            }
            None => Params::default(),
        };
        let mut walk = Walk::new(params, PIG, 0.5, w.npc, 0.0);
        walk.read_ground(&env);
        // Per-tick dt fitted to the official turns (real time per tick).
        let dts: HashMap<i64, f32> = case
            .get("dts")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .map(|(k, v)| (k.parse().unwrap(), v.as_f64().unwrap() as f32))
            .collect();
        // The official creature is made the tick before its first update
        // (tick 0 here); its world support already ticks then.
        brain.world_tick(dt);
        for tick in 0..ticks {
            let dt = dts.get(&tick).copied().unwrap_or(dt);
            // The cache refreshes before the players' moves of the tick land.
            brain.sense(dt, &w);
            for (t, at, look) in &moves {
                if *t == tick {
                    w.player = *at;
                    if let Some(l) = look {
                        w.player_head = *l;
                    }
                }
            }
            let (mut body, mut head) = (Steering::default(), Steering::default());
            if lock <= 0.0 {
                let mut cx = Cx {
                    walk: &mut walk,
                    env: &env,
                    leash: w.npc,
                    speed_mult: 1.0,
                    target: None,
                    rng: &mut rng,
                };
                brain.tick(dt as f64, &mut w, &mut cx, &mut body, &mut head);
            }
            walk.steer(&env, &mut body, &mut head, dt as f64);
            w.npc = walk.position;
            w.nav = (walk.nav, walk.nav_throttle, walk.nav_delta2);
            w.obstructed = walk.obstructed;
            w.head = (walk.head[0], walk.head[1]);
            w.attacking = w.attacking.saturating_sub(1);
            lock -= dt;
            for a in w.log.0.drain(..) {
                println!("{tick} anim {a}");
            }
            if let Some(t) = &mut brain.trace {
                if std::env::var("BRAIN_NODES").is_ok() {
                    println!("{tick} nodes {}", t.join(" "));
                }
                t.clear();
            } else if std::env::var("BRAIN_NODES").is_ok() {
                brain.trace = Some(Vec::new());
            }
            if std::env::var("BRAIN_TRACE").is_ok() {
                let locals: Vec<_> = brain
                    .states
                    .locals
                    .iter()
                    .map(|(k, v)| format!("{k}={}", v.0))
                    .collect();
                println!(
                    "{tick} state {}.{} {:?} body={:?}",
                    brain.states.main,
                    brain.states.sub,
                    locals,
                    brain.last_body.map(|n| brain.nodes[n].name.clone())
                );
            }
            println!("{tick} look {} {} {}", walk.head[1], walk.head[0], walk.yaw);
            println!(
                "{tick} pos {} {} {}",
                walk.position[0], walk.position[1], walk.position[2]
            );
        }
    }
}

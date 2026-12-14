//! Interaction chains run on the server next to the client (spec 18).
//!
//! [`Book`] is the static side: every interaction and root interaction of
//! the registries, each root compiled to a flat list of operations.
//! [`Manager`] is one entity's running chains: it reads the client's chain
//! packets, starts chains, runs their operations each tick and collects
//! the states to send back. What an operation does to the world goes
//! through [`Host`].

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use aerie_protocol::proto::{
    self as p, InteractionState as St, InteractionType as IT, WaitForDataFrom as W,
};
use aerie_protocol::wire::Wire;

/// The name of the server types table among the registry extras.
pub const TABLE: &str = "interaction-types";
/// One world tick in nanoseconds, the step of an entity's interaction clock.
pub const TICK_NANOS: i64 = 33_333_333;
const NONE: i32 = i32::MIN;
const TYPES: usize = 28;

pub type Pos = (i32, i32, i32);
/// A step's state, shared with the packets that carry it: a packet shows
/// the state as it is when the tick's packets are written.
pub type Data = Arc<Mutex<p::InteractionSyncData>>;

/// A step state as the official server makes one.
pub fn data(counter: i32, root: i32) -> p::InteractionSyncData {
    p::InteractionSyncData {
        state: St::NOT_FINISHED,
        operation_counter: counter,
        root_interaction: root,
        entered_root_interaction: NONE,
        block_face: p::BlockFace(0),
        placed_block_id: NONE,
        charge_value: -1.0,
        chaining_index: -1,
        flag_index: -1,
        ..Default::default()
    }
}

fn failed(s: St) -> bool {
    matches!(s, St::FAILED | St::SKIP | St::ITEM_CHANGED)
}

/// Interrupt and block rules of a root or an interaction.
#[derive(Clone, Debug, Default)]
pub struct Rules {
    blocked_by: Option<u64>,
    blocking: u64,
    interrupted_by: Option<u64>,
    interrupting: Option<u64>,
    blocked_by_bypass: i32,
    blocking_bypass: i32,
    interrupted_by_bypass: i32,
    interrupting_bypass: i32,
}

fn bits(v: &Option<Vec<IT>>) -> Option<u64> {
    v.as_ref()
        .map(|v| v.iter().fold(0u64, |b, t| b | 1 << (t.0 as u64 & 63)))
}

fn has(set: u64, t: IT) -> bool {
    set & (1 << (t.0 as u64 & 63)) != 0
}

/// What blocks an interaction type when its rules do not say.
fn default_blocked_by(t: IT) -> u64 {
    let standard = bits(&Some(vec![
        IT::PRIMARY,
        IT::SECONDARY,
        IT::ABILITY1,
        IT::ABILITY2,
        IT::ABILITY3,
        IT::ABILITY4,
        IT::USE,
        IT::PICK,
        IT::SWAP_FROM,
        IT::SWAP_TO,
    ]))
    .unwrap_or(0);
    let swap = bits(&Some(vec![IT::SWAP_FROM, IT::SWAP_TO])).unwrap_or(0);
    match t {
        IT::PRIMARY
        | IT::SECONDARY
        | IT::ABILITY1
        | IT::ABILITY2
        | IT::ABILITY3
        | IT::ABILITY4
        | IT::USE
        | IT::PICK => standard,
        IT::SWAP_TO | IT::SWAP_FROM => swap,
        IT::HELD | IT::HELD_OFFHAND | IT::EQUIPPED | IT::DODGE | IT::GAME_MODE_SWAP => {
            1 << t.0 as u64
        }
        _ => 0,
    }
}

impl Rules {
    fn of(r: &p::InteractionRules) -> Rules {
        Rules {
            blocked_by: bits(&r.blocked_by),
            blocking: bits(&r.blocking).unwrap_or(0),
            interrupted_by: bits(&r.interrupted_by),
            interrupting: bits(&r.interrupting),
            blocked_by_bypass: r.blocked_by_bypass_index,
            blocking_bypass: r.blocking_bypass_index,
            interrupted_by_bypass: r.interrupted_by_bypass_index,
            interrupting_bypass: r.interrupting_bypass_index,
        }
    }

    /// Whether a new root with these rules interrupts a running one.
    fn interrupts(
        &self,
        ty: IT,
        tags: &[i32],
        other_ty: IT,
        other_tags: &[i32],
        other: &Rules,
    ) -> bool {
        let by_other = other.interrupted_by.is_some_and(|s| has(s, ty))
            && !(other.interrupted_by_bypass != NONE
                && tags.contains(&other.interrupted_by_bypass));
        by_other
            || (self.interrupting.is_some_and(|s| has(s, other_ty))
                && (self.interrupting_bypass == NONE
                    || !other_tags.contains(&self.interrupting_bypass)))
    }

    /// Whether a running root keeps a new one with these rules from starting.
    fn blocked(
        &self,
        ty: IT,
        tags: &[i32],
        other_ty: IT,
        other_tags: &[i32],
        other: &Rules,
    ) -> bool {
        let set = self.blocked_by.unwrap_or_else(|| default_blocked_by(ty));
        let by_self = has(set, other_ty)
            && !(self.blocked_by_bypass != NONE && other_tags.contains(&self.blocked_by_bypass));
        by_self
            || (has(other.blocking, ty)
                && (other.blocking_bypass == NONE || !tags.contains(&other.blocking_bypass)))
    }
}

/// What an interaction does, by server type.
#[derive(Clone, Debug)]
pub enum Kind {
    Simple,
    Serial(Vec<i32>),
    /// Root interactions: the first is entered, the others forked.
    Parallel(Vec<i32>),
    Condition {
        mode: Option<p::GameMode>,
        /// jumping, swimming, crouching, running, flying, gliding
        states: [Option<bool>; 6],
    },
    Repeat {
        fork: i32,
        repeat: i32,
    },
    Replace {
        var: String,
        default: i32,
    },
    UseBlock,
    PickBlock,
    /// Opens or closes a door (spec 22); horizontal doors (trapdoors)
    /// only open one way.
    Door {
        horizontal: bool,
    },
    UseEntity,
    BreakBlock {
        harvest: bool,
        soft_only: bool,
        tool: Option<String>,
        match_tool: bool,
    },
    PlaceBlock {
        block: i32,
        remove_item: bool,
        quick_replace: bool,
        quick_retype: bool,
        no_physics: bool,
    },
    DragPlace {
        fork: i32,
        per_tick: i32,
        per_gesture: i32,
    },
    PlaceModeSelect([i32; 6]),
    Chaining {
        next: Vec<i32>,
        flags: Vec<i32>,
        /// Seconds within which running it again takes the next branch
        /// (an entity without a client picks its branch itself), and the
        /// key its count is kept under (its chain id, else its branches).
        allowance: f32,
        key: String,
    },
    Select {
        fail_on: p::FailOnType,
        hit_entity: bool,
        hit_block: bool,
        /// How the server runs it for an entity without a client.
        own: Box<OwnSelect>,
    },
    /// Held input: ends when the client lets go, and goes to the branch
    /// of the longest charge time reached.
    Charging {
        next: Vec<(f32, i32)>,
        failed: i32,
        forks: Vec<(IT, i32)>,
    },
    ModifyInventory(Box<p::ModifyInventoryInteraction>),
    ChangeStat {
        stats: Vec<(i32, f32)>,
        percent: bool,
        behaviour: p::ChangeStatBehaviour,
        /// On the entity that runs the chain (other targets: not yet).
        user: bool,
        ability_cost: bool,
    },
    StatsCondition {
        costs: Vec<(i32, f32)>,
        less_than: bool,
        lenient: bool,
        percent: bool,
        ability_cost: bool,
    },
    /// An entity effect on the entity that runs the chain (`user`) or on
    /// its target entity: applied (for a duration, or the effect's own
    /// when 0), tested, cleared. Without a target entity a step on the
    /// target does nothing (a test passes).
    ApplyEffect {
        effect: i32,
        duration: f32,
        user: bool,
    },
    EffectCondition {
        effects: Vec<i32>,
        all: bool,
        user: bool,
    },
    ClearEffect {
        effect: i32,
        user: bool,
    },
    /// Changes the active hotbar slot: to a fixed slot, or to the chain's
    /// target slot.
    ChangeActiveSlot(i32),
    /// Switches the target block to the interaction state its current
    /// state maps to (spec 22); with `placement`, only where placing
    /// blocks is allowed.
    ChangeState {
        changes: Vec<(String, String)>,
        placement: bool,
    },
    /// Replaces the target block by the block its own maps to, keeping
    /// its rotation, with a sound (spec 22).
    ChangeBlock {
        changes: HashMap<i32, i32>,
        sound: i32,
        not_broken: bool,
    },
    /// Passes when the target block matches one of the matchers (spec 22).
    BlockCondition(Vec<p::BlockMatcher>),
    /// Harvests a crop by use (spec 22).
    HarvestCrop {
        not_broken: bool,
    },
    /// Click or held: the client's verdict (spec 18).
    FirstClick {
        click: i32,
        held: i32,
    },
    /// A push the client applies to itself; the client tells how it
    /// ended (timer, ground, collision), which picks the branch. For a
    /// creature the server runs the push itself.
    ApplyForce(Vec<i32>, Box<crate::push::Push>),
    /// Takes a charge of a cooldown (`true`) or resets it (`false`).
    SetCooldown {
        cooldown: Option<p::InteractionCooldown>,
        trigger: bool,
    },
    /// Fails while the named cooldown runs.
    CooldownCondition(String),
    /// Adds time, charges or charge time to a running cooldown.
    IncrementCooldown {
        id: Option<String>,
        time: f32,
        charge: i32,
        charge_time: f32,
        interrupt: bool,
    },
    /// Not run on the server yet: the step follows the client's state.
    /// `branches` are the label targets its type compiles, after itself.
    Other {
        branches: Branches,
        /// A block type: the server runs it when the client's data is
        /// there and ends it by its run time, without waiting for the
        /// client's verdict.
        block: bool,
    },
}

/// A select step as the server runs it itself, for an entity with no
/// client (a creature): its volume, and the roots forked on what it finds.
#[derive(Clone, Debug)]
pub struct OwnSelect {
    pub shape: crate::hitzone::Shape,
    /// The root forked on each entity found (`NONE` for none).
    pub entity_root: i32,
    /// Roots by what was found: the last rule whose matchers all agree
    /// picks the root. Matchers: (type, inverted).
    pub rules: Vec<(i32, Vec<(p::EntityMatcherType, bool)>)>,
    /// The root forked on each block found (`NONE` for none).
    pub block_root: i32,
    /// At most this many forks a tick, picked at random (0: no limit).
    pub max_targets: i32,
    pub ignore_owner: bool,
}

/// What a select step keeps while it runs on the server.
#[derive(Default)]
struct SelectRun {
    sweep: crate::hitzone::Sweep,
    entities: std::collections::HashSet<i32>,
    blocks: std::collections::HashSet<[i32; 3]>,
    /// The hits its forks dealt so far, shared with them.
    hits: Hits,
}

/// How many entities the forks of one select step hit so far (later hits
/// deal less, and give their attacker less).
pub type Hits = Arc<std::sync::atomic::AtomicU32>;

/// Keeps `n` of the list (when longer), each with the same chance.
fn sample<T>(list: &mut Vec<T>, n: i32) {
    use rand::Rng;
    if n <= 0 || list.len() <= n as usize {
        return;
    }
    let n = n as usize;
    let mut rng = rand::thread_rng();
    let rest = list.split_off(n);
    for (i, x) in rest.into_iter().enumerate() {
        let j = rng.gen_range(0..=n + i);
        if j < n {
            list[j] = x;
        }
    }
}

/// How a type the server does not run yet lays out its branches.
#[derive(Clone, Debug)]
pub enum Branches {
    /// Next, then failed (label 0).
    Plain,
    /// Keyed branches (labels in order), a jump to the end right after the
    /// operation, the last label being the failed branch.
    Charged(Vec<i32>, i32),
    /// Every label has a branch followed by a jump to the end.
    Each(Vec<i32>),
    /// Damage: failed, next, blocked, then per angle and per target.
    Damage(Vec<i32>),
}

pub struct Inter {
    pub ty: String,
    pub kind: Kind,
    pub wait: W,
    pub run_time: f32,
    pub item_change: p::InteractionItemChangeBehavior,
    pub skip_on_click: Vec<p::GameMode>,
    pub view_distance: f64,
    pub rules: Option<Rules>,
    pub tags: Vec<i32>,
    pub next: i32,
    pub failed: i32,
    pub use_latest: bool,
    /// A damage entity step's damage calculator and effects (spec 39).
    pub damage: Option<serde_json::Value>,
    /// A wielding step's guard (spec 39): its damage and knockback
    /// modifiers by cause, its angled ones, its stamina cost and the
    /// effects of a blocked hit.
    pub wield: Option<serde_json::Value>,
    /// Whether a chain with this interaction needs the client: always,
    /// never, or when the next or failed interaction does.
    remote: Option<bool>,
    /// The projectile a projectile step launches (spec 44).
    pub launch: Option<Launch>,
    /// Which entity a remove entity step removes: true for its `User`.
    pub remove_user: Option<bool>,
    /// What a farming step does to its target block (spec 50).
    pub farm: Option<Farm>,
}

/// A step that tends blocks (spec 50).
#[derive(Clone, Debug, PartialEq)]
pub enum Farm {
    Fertilize,
    /// A watering can: game seconds the soil stays watered.
    Water(i64),
}

#[derive(Clone, Debug)]
pub enum Op {
    Run { inter: i32, labels: Vec<u32> },
    Jump(u32),
}

pub struct Root {
    pub id: String,
    pub ops: Vec<Op>,
    pub cooldown: Option<p::InteractionCooldown>,
    pub settings: Vec<(p::GameMode, p::RootInteractionSettings)>,
    pub rules: Rules,
    pub tags: Vec<i32>,
    /// A chain of this root needs the client even when the server starts
    /// it.
    pub needs_remote: bool,
}

/// An item's roots per interaction type and its interaction variables.
#[derive(Default)]
pub struct ItemRoots {
    pub roots: Vec<(IT, i32)>,
    pub vars: HashMap<String, i32>,
}

#[derive(Default)]
pub struct Book {
    pub inters: Vec<Option<Inter>>,
    pub roots: Vec<Option<Root>>,
    pub unarmed: Vec<(IT, i32)>,
    pub items: HashMap<String, ItemRoots>,
    /// Block id → its roots per interaction type.
    pub blocks: HashMap<i32, Vec<(IT, i32)>>,
}

struct Builder {
    ops: Vec<(Option<i32>, Vec<usize>, usize)>,
    labels: Vec<u32>,
}

impl Builder {
    fn unresolved(&mut self) -> usize {
        self.labels.push(u32::MAX);
        self.labels.len() - 1
    }
    fn here(&mut self) -> usize {
        self.labels.push(self.ops.len() as u32);
        self.labels.len() - 1
    }
    fn resolve(&mut self, l: usize) {
        self.labels[l] = self.ops.len() as u32;
    }
    fn run(&mut self, inter: i32, labels: Vec<usize>) {
        self.ops.push((Some(inter), labels, 0));
    }
    fn jump(&mut self, to: usize) {
        self.ops.push((None, Vec::new(), to));
    }
}

macro_rules! base_of {
    ($i:expr, [$($nf:ident),*], [$($o:ident),*]) => {
        match $i {
            $(p::Interaction::$nf(x) => (x.wait_for_data_from, x.run_time, x.on_item_change_behavior,
                &x.settings, &x.rules, &x.tags, x.next, x.failed),)*
            $(p::Interaction::$o(x) => (x.wait_for_data_from, x.run_time, x.on_item_change_behavior,
                &x.settings, &x.rules, &x.tags, NONE, NONE),)*
        }
    };
}

impl Book {
    /// From the registry packets (interactions, root interactions, unarmed
    /// interactions, items, block types) and the server types table.
    pub fn build(
        interactions: &[u8],
        roots: &[u8],
        unarmed: Option<&[u8]>,
        items: Option<&[u8]>,
        blocks: Option<&[u8]>,
        table: &str,
    ) -> anyhow::Result<Book> {
        let mut types: HashMap<i32, (String, serde_json::Value)> = HashMap::new();
        for l in table.lines() {
            let mut f = l.splitn(3, '\t');
            if let (Some(i), Some(t), Some(j)) = (f.next(), f.next(), f.next())
                && let Ok(i) = i.parse()
            {
                types.insert(
                    i,
                    (t.to_owned(), serde_json::from_str(j).unwrap_or_default()),
                );
            }
        }
        let mut book = Book::default();
        let (m, _) = p::UpdateInteractions::decode(interactions, 0)?;
        for (i, x) in m.interactions.into_iter().flatten() {
            let (ty, extra) = types
                .remove(&i)
                .unwrap_or_else(|| ("Simple".into(), serde_json::Value::Null));
            let inter = Self::inter(&x, ty, &extra);
            let i = i as usize;
            if book.inters.len() <= i {
                book.inters.resize_with(i + 1, || None);
            }
            book.inters[i] = Some(inter);
        }
        let (m, _) = p::UpdateRootInteractions::decode(roots, 0)?;
        for (i, r) in m.interactions.into_iter().flatten() {
            let mut b = Builder {
                ops: Vec::new(),
                labels: Vec::new(),
            };
            for &x in &r.interactions {
                book.compile(x, &mut b, 0);
            }
            let ops = b
                .ops
                .iter()
                .map(|(inter, labels, to)| match inter {
                    Some(i) => Op::Run {
                        inter: *i,
                        labels: labels.iter().map(|&l| b.labels[l]).collect(),
                    },
                    None => Op::Jump(b.labels[*to]),
                })
                .collect();
            let mut memo = HashMap::new();
            let needs_remote = r
                .interactions
                .iter()
                .any(|&x| book.needs_remote(x, &mut memo, 0));
            let root = Root {
                needs_remote,
                id: r.id.clone().unwrap_or_default(),
                ops,
                cooldown: r.cooldown.clone(),
                settings: r.settings.clone().unwrap_or_default(),
                rules: Rules::of(&r.rules),
                tags: r.tags.clone().unwrap_or_default(),
            };
            let i = i as usize;
            if book.roots.len() <= i {
                book.roots.resize_with(i + 1, || None);
            }
            book.roots[i] = Some(root);
        }
        if let Some(u) = unarmed {
            let (m, _) = p::UpdateUnarmedInteractions::decode(u, 0)?;
            book.unarmed = m.interactions.unwrap_or_default();
        }
        if let Some(b) = items {
            let (m, _) = p::UpdateItems::decode(b, 0)?;
            for (k, it) in m.items.into_iter().flatten() {
                let r = ItemRoots {
                    roots: it.interactions.clone().unwrap_or_default(),
                    vars: it
                        .interaction_vars
                        .clone()
                        .unwrap_or_default()
                        .into_iter()
                        .collect(),
                };
                if !r.roots.is_empty() || !r.vars.is_empty() {
                    book.items.insert(k, r);
                }
            }
        }
        if let Some(b) = blocks {
            let (m, _) = p::UpdateBlockTypes::decode(b, 0)?;
            for (i, bt) in m.block_types.into_iter().flatten() {
                if let Some(v) = bt.interactions.filter(|v| !v.is_empty()) {
                    book.blocks.insert(i, v);
                }
            }
        }
        Ok(book)
    }

    fn inter(x: &p::Interaction, ty: String, extra: &serde_json::Value) -> Inter {
        let (wait, run_time, item_change, settings, rules, tags, next, failed) = base_of!(
            x,
            [
                SimpleBlockInteraction,
                SimpleInteraction,
                PlaceBlockInteraction,
                BreakBlockInteraction,
                PickBlockInteraction,
                UseBlockInteraction,
                UseEntityInteraction,
                BuilderToolInteraction,
                ModifyInventoryInteraction,
                ConditionInteraction,
                StatsConditionInteraction,
                BlockConditionInteraction,
                ChangeBlockInteraction,
                ChangeStateInteraction,
                SelectInteraction,
                DamageEntityInteraction,
                RepeatInteraction,
                EffectConditionInteraction,
                ApplyForceInteraction,
                ApplyEffectInteraction,
                ClearEntityEffectInteraction,
                ChangeStatInteraction,
                MovementConditionInteraction,
                ProjectileInteraction,
                RemoveEntityInteraction,
                ResetCooldownInteraction,
                TriggerCooldownInteraction,
                CooldownConditionInteraction,
                ChainFlagInteraction,
                IncrementCooldownInteraction,
                CancelChainInteraction,
                RunRootInteraction,
                CameraInteraction,
                SpawnDeployableFromRaycastInteraction,
                ToggleGliderInteraction,
                DurabilityConditionInteraction,
                DragPlaceBlockInteraction,
                ExtrudePlaceBlockInteraction,
                SurfaceDrawPlaceBlockInteraction,
                PlaceModeSelectInteraction,
                DragEraseBlockInteraction,
                GroundedConditionInteraction
            ],
            [
                ChargingInteraction,
                WieldingInteraction,
                ChainingInteraction,
                ReplaceInteraction,
                FirstClickInteraction,
                ParallelInteraction,
                ChangeActiveSlotInteraction,
                SerialInteraction,
                MemoriesConditionInteraction
            ]
        );
        let mut use_latest = false;
        use p::Interaction as I;
        let ty_damage = matches!(x, I::DamageEntityInteraction(_));
        // What each hit gives the attacker: [stat, amount, multipliers by
        // entities hit, multiplier past those].
        let stats_on_hit: Vec<serde_json::Value> = match x {
            I::DamageEntityInteraction(s) => s
                .entity_stats_on_hit
                .iter()
                .flatten()
                .map(|h| {
                    serde_json::json!([
                        h.entity_stat_index,
                        h.amount,
                        h.multipliers_per_entities_hit,
                        h.multiplier_per_extra_entity_hit
                    ])
                })
                .collect(),
            _ => Vec::new(),
        };
        let kind = match x {
            I::SerialInteraction(s) => Kind::Serial(s.serial_interactions.clone()),
            I::ParallelInteraction(s) => Kind::Parallel(s.next.clone()),
            I::ConditionInteraction(s) => Kind::Condition {
                mode: s.required_game_mode,
                states: [
                    s.jumping,
                    s.swimming,
                    s.crouching,
                    s.running,
                    s.flying,
                    s.gliding,
                ],
            },
            I::RepeatInteraction(s) => Kind::Repeat {
                fork: s.fork_interactions,
                repeat: s.repeat,
            },
            I::ReplaceInteraction(s) => Kind::Replace {
                var: s.variable.clone().unwrap_or_default(),
                default: s.default_value,
            },
            I::UseBlockInteraction(s) if ty == "UseBlock" => {
                use_latest = s.use_latest_target;
                Kind::UseBlock
            }
            I::PickBlockInteraction(s) if ty == "PickBlock" => {
                use_latest = s.use_latest_target;
                Kind::PickBlock
            }
            I::UseEntityInteraction(_) if ty == "UseEntity" => Kind::UseEntity,
            I::BreakBlockInteraction(s) if ty == "BreakBlock" => {
                use_latest = s.use_latest_target;
                Kind::BreakBlock {
                    harvest: s.harvest,
                    soft_only: s.soft_only,
                    tool: extra
                        .get("Tool")
                        .and_then(|v| v.as_str())
                        .map(str::to_owned),
                    match_tool: extra
                        .get("MatchTool")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false),
                }
            }
            I::PlaceBlockInteraction(s) if ty == "PlaceBlock" => Kind::PlaceBlock {
                block: s.block_id,
                remove_item: s.remove_item_in_hand,
                quick_replace: s.quick_replace,
                quick_retype: s.quick_retype,
                no_physics: s.no_physics,
            },
            I::DragPlaceBlockInteraction(s) if ty == "DragPlaceBlock" => Kind::DragPlace {
                fork: s.fork_interactions,
                per_tick: s.max_blocks_per_tick,
                per_gesture: s.max_blocks_per_gesture,
            },
            I::PlaceModeSelectInteraction(s) => Kind::PlaceModeSelect([
                s.default_interactions,
                s.replace_interactions,
                s.retype_interactions,
                s.extrude_interactions,
                s.surface_draw_interactions,
                s.fast_place_interactions,
            ]),
            I::ChainingInteraction(s) => {
                let mut flags = s.flags.clone().unwrap_or_default();
                flags.sort_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16()));
                Kind::Chaining {
                    next: s.chaining_next.clone(),
                    flags: flags.into_iter().map(|f| f.1).collect(),
                    allowance: s.chaining_allowance,
                    key: s
                        .chain_id
                        .clone()
                        .unwrap_or_else(|| format!("{:?}", s.chaining_next)),
                }
            }
            I::SelectInteraction(s) => {
                let block_root = extra
                    .get("HitBlockRoot")
                    .and_then(|v| v.as_i64())
                    .map_or(NONE, |v| v as i32);
                Kind::Select {
                    fail_on: s.fail_on,
                    hit_entity: s.hit_entity != NONE || s.hit_entity_rules.is_some(),
                    hit_block: block_root != NONE,
                    own: Box::new(OwnSelect {
                        shape: extra
                            .get("Selector")
                            .and_then(crate::hitzone::Shape::from_asset)
                            .unwrap_or_else(|| crate::hitzone::Shape::from_packet(&s.selector)),
                        entity_root: s.hit_entity,
                        rules: s
                            .hit_entity_rules
                            .iter()
                            .flatten()
                            .map(|r| {
                                (
                                    r.next,
                                    r.matchers.iter().map(|m| (m.r#type, m.invert)).collect(),
                                )
                            })
                            .collect(),
                        block_root,
                        max_targets: extra
                            .get("MaxTargets")
                            .and_then(|v| v.as_i64())
                            .unwrap_or(0) as i32,
                        ignore_owner: s.ignore_owner,
                    }),
                }
            }
            I::ChargingInteraction(s) => {
                let mut next = s.charged_next.clone().unwrap_or_default();
                next.sort_by(|a, b| a.0.total_cmp(&b.0));
                Kind::Charging {
                    next,
                    failed: s.failed,
                    forks: s.forks.clone().unwrap_or_default(),
                }
            }
            I::ModifyInventoryInteraction(s) => Kind::ModifyInventory(s.clone()),
            I::ApplyEffectInteraction(s) if ty == "ApplyEffect" => Kind::ApplyEffect {
                effect: s.effect_id,
                duration: extra
                    .get("Duration")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0) as f32,
                user: s.entity_target != p::InteractionTarget::TARGET,
            },
            I::EffectConditionInteraction(s) if ty == "EffectCondition" => Kind::EffectCondition {
                effects: s.entity_effects.clone(),
                all: s.r#match == p::Match::ALL,
                user: s.entity_target != p::InteractionTarget::TARGET,
            },
            I::ClearEntityEffectInteraction(s) if ty == "ClearEntityEffect" => Kind::ClearEffect {
                effect: s.effect_id,
                user: s.entity_target != p::InteractionTarget::TARGET,
            },
            I::ChangeStatInteraction(s) if ty == "ChangeStat" => Kind::ChangeStat {
                stats: s.stat_modifiers.clone().unwrap_or_default(),
                percent: s.value_type == p::ValueType::PERCENT,
                behaviour: s.change_stat_behaviour,
                user: s.entity_target == p::InteractionTarget::USER,
                ability_cost: s.use_ability_cost,
            },
            I::StatsConditionInteraction(s) if ty == "StatsCondition" => Kind::StatsCondition {
                costs: s.costs.clone().unwrap_or_default(),
                less_than: s.less_than,
                lenient: s.lenient,
                percent: s.value_type == p::ValueType::PERCENT,
                ability_cost: s.use_ability_cost,
            },
            I::WieldingInteraction(s) => Kind::Other {
                branches: Self::charged(&s.charged_next, s.failed),
                block: false,
            },
            I::MemoriesConditionInteraction(s) => {
                let mut v = s.memories_next.clone();
                v.sort_by_key(|e| e.0);
                Kind::Other {
                    branches: Branches::Charged(v.into_iter().map(|e| e.1).collect(), s.failed),
                    block: false,
                }
            }
            I::FirstClickInteraction(s) => Kind::FirstClick {
                click: s.click,
                held: s.held,
            },
            I::ApplyForceInteraction(s) => {
                let or = |x: i32| if x == NONE { s.next } else { x };
                Kind::ApplyForce(
                    vec![s.next, or(s.ground_next), or(s.collision_next)],
                    Box::new(crate::push::Push::new(s)),
                )
            }
            I::TriggerCooldownInteraction(s) => Kind::SetCooldown {
                cooldown: s.cooldown.clone(),
                trigger: true,
            },
            I::ResetCooldownInteraction(s) => Kind::SetCooldown {
                cooldown: s.cooldown.clone(),
                trigger: false,
            },
            I::CooldownConditionInteraction(s) => Kind::CooldownCondition(s.cooldown_id.clone()),
            I::IncrementCooldownInteraction(s) => Kind::IncrementCooldown {
                id: s.cooldown_id.clone(),
                time: s.cooldown_increment_time,
                charge: s.cooldown_increment_charge,
                charge_time: s.cooldown_increment_charge_time,
                interrupt: s.cooldown_increment_interrupt,
            },
            I::ChangeStateInteraction(s) => {
                use_latest = s.use_latest_target;
                Kind::ChangeState {
                    changes: s.state_changes.clone().unwrap_or_default(),
                    placement: s.require_block_placement,
                }
            }
            I::ChangeBlockInteraction(s) => {
                use_latest = s.use_latest_target;
                Kind::ChangeBlock {
                    changes: s.block_changes.iter().flatten().copied().collect(),
                    sound: s.world_sound_event_index,
                    not_broken: s.require_not_broken,
                }
            }
            I::BlockConditionInteraction(s) => {
                use_latest = s.use_latest_target;
                Kind::BlockCondition(s.matchers.clone().unwrap_or_default())
            }
            I::MovementConditionInteraction(s) => Kind::Other {
                branches: Branches::Each(vec![
                    s.failed,
                    s.forward,
                    s.back,
                    s.left,
                    s.right,
                    s.forward_left,
                    s.forward_right,
                    s.back_left,
                    s.back_right,
                ]),
                block: false,
            },
            I::DamageEntityInteraction(s) => {
                let or = |x: i32| if x == NONE { s.next } else { x };
                let mut v = vec![s.failed, s.next, s.blocked];
                v.extend(s.angled_damage.iter().flatten().map(|a| or(a.next)));
                let mut t: Vec<_> = s.targeted_damage.iter().collect();
                t.sort_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16()));
                v.extend(t.into_iter().map(|a| or(a.1.next)));
                Kind::Other {
                    branches: Branches::Damage(v),
                    block: false,
                }
            }
            I::ChangeActiveSlotInteraction(s) => Kind::ChangeActiveSlot(s.target_slot),
            _ if ty == "Simple" => Kind::Simple,
            I::SimpleBlockInteraction(s) if ty == "Door" => {
                use_latest = s.use_latest_target;
                Kind::Door {
                    horizontal: extra.get("Horizontal").and_then(|v| v.as_bool()) == Some(true),
                }
            }
            I::SimpleBlockInteraction(s) if ty == "HarvestCrop" => {
                use_latest = s.use_latest_target;
                Kind::HarvestCrop {
                    not_broken: extra.get("RequireNotBroken").and_then(|v| v.as_bool())
                        == Some(true),
                }
            }
            I::SimpleBlockInteraction(s) => {
                use_latest = s.use_latest_target;
                Kind::Other {
                    branches: Branches::Plain,
                    block: true,
                }
            }
            I::BreakBlockInteraction(_)
            | I::PickBlockInteraction(_)
            | I::UseBlockInteraction(_) => {
                use_latest = match x {
                    I::BreakBlockInteraction(s) => s.use_latest_target,
                    I::PickBlockInteraction(s) => s.use_latest_target,
                    I::UseBlockInteraction(s) => s.use_latest_target,
                    _ => false,
                };
                Kind::Other {
                    branches: Branches::Plain,
                    block: true,
                }
            }
            _ => Kind::Other {
                branches: Branches::Plain,
                block: false,
            },
        };
        let launch = Self::launch_of(x, &ty, extra);
        let farm = match (x, ty.as_str()) {
            (_, "FertilizeSoil") => Some(Farm::Fertilize),
            (_, "UseWateringCan") => Some(Farm::Water(
                extra.get("Duration").and_then(|v| v.as_i64()).unwrap_or(0),
            )),
            _ => None,
        };
        let remove_user = match x {
            I::RemoveEntityInteraction(s) => Some(s.entity_target != p::InteractionTarget::TARGET),
            _ => None,
        };
        let remote = match x {
            I::ApplyForceInteraction(_)
            | I::BuilderToolInteraction(_)
            | I::CameraInteraction(_)
            | I::PlaceBlockInteraction(_)
            | I::ChainingInteraction(_)
            | I::ChangeActiveSlotInteraction(_)
            | I::ChargingInteraction(_)
            | I::WieldingInteraction(_)
            | I::DamageEntityInteraction(_)
            | I::DragPlaceBlockInteraction(_)
            | I::ExtrudePlaceBlockInteraction(_)
            | I::SurfaceDrawPlaceBlockInteraction(_)
            | I::DragEraseBlockInteraction(_)
            | I::FirstClickInteraction(_)
            | I::MovementConditionInteraction(_)
            | I::ParallelInteraction(_)
            | I::PickBlockInteraction(_)
            | I::PlaceModeSelectInteraction(_)
            | I::ProjectileInteraction(_)
            | I::RepeatInteraction(_)
            | I::ReplaceInteraction(_)
            | I::SelectInteraction(_)
            | I::SimpleBlockInteraction(_)
            | I::BreakBlockInteraction(_)
            | I::UseBlockInteraction(_)
            | I::ChangeBlockInteraction(_)
            | I::ChangeStateInteraction(_)
            | I::BlockConditionInteraction(_)
            | I::SpawnDeployableFromRaycastInteraction(_)
            | I::UseEntityInteraction(_) => Some(true),
            I::SerialInteraction(_) | I::MemoriesConditionInteraction(_) => Some(false),
            _ => match ty.as_str() {
                "RunOnBlockTypes" => Some(true),
                "SignalNearbyVolumes"
                | "SpawnDeployableAtHitLocation"
                | "SpawnDeployableAtLocation"
                | "SpawnTriggerVolume" => Some(false),
                _ => None,
            },
        };
        Inter {
            ty,
            kind,
            wait,
            run_time,
            item_change,
            skip_on_click: settings
                .iter()
                .flatten()
                .filter(|s| s.1.allow_skip_on_click)
                .map(|s| s.0)
                .collect(),
            view_distance: extra
                .get("ViewDistance")
                .and_then(|v| v.as_f64())
                .unwrap_or(96.0),
            rules: Some(Rules::of(rules)),
            tags: tags.clone().unwrap_or_default(),
            next,
            failed,
            use_latest,
            damage: (ty_damage).then(|| {
                serde_json::json!({
                    "Calculator": extra.get("DamageCalculator"),
                    "Effects": extra.get("DamageEffects"),
                    "RunTime": run_time,
                    "StatsOnHit": stats_on_hit,
                })
            }),
            wield: matches!(x, I::WieldingInteraction(_)).then(|| {
                serde_json::json!({
                    "DamageModifiers": extra.get("DamageModifiers"),
                    "KnockbackModifiers": extra.get("KnockbackModifiers"),
                    "AngledWielding": extra.get("AngledWielding"),
                    "StaminaCost": extra.get("StaminaCost"),
                    "BlockedEffects": extra.get("BlockedEffects"),
                    "Ignore": extra.get("IgnoreForFlaggedConditions"),
                })
            }),
            remote,
            launch,
            remove_user,
            farm,
        }
    }

    /// What a projectile step launches: a projectile config, or (the older
    /// kind) a projectile asset with its look adjustments.
    fn launch_of(x: &p::Interaction, ty: &str, extra: &serde_json::Value) -> Option<Launch> {
        let flag = |k: &str| extra.get(k).and_then(|v| v.as_bool()).unwrap_or(false);
        match x {
            p::Interaction::ProjectileInteraction(s) => Some(Launch {
                config: s.config_id.clone(),
                ignore: [s.ignore_pitch, s.ignore_yaw, s.ignore_roll],
                lifetime: extra
                    .get("Lifetime")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0) as f32,
                ..Default::default()
            }),
            _ if ty == "LaunchProjectile" => {
                let o = extra.get("RotationOffset");
                let deg = |k: &str| {
                    o.and_then(|o| o.get(k))
                        .and_then(|v| v.as_f64())
                        .unwrap_or(0.0) as f32
                        * (std::f32::consts::PI / 180.0)
                };
                Some(Launch {
                    projectile: extra
                        .get("ProjectileId")
                        .and_then(|v| v.as_str())
                        .map(str::to_owned),
                    ignore: [flag("IgnorePitch"), flag("IgnoreYaw"), flag("IgnoreRoll")],
                    offset: [deg("Pitch"), deg("Yaw"), deg("Roll")],
                    ..Default::default()
                })
            }
            _ => None,
        }
    }

    fn charged(next: &Option<Vec<(f32, i32)>>, failed: i32) -> Branches {
        let mut v = next.clone().unwrap_or_default();
        v.sort_by(|a, b| a.0.total_cmp(&b.0));
        Branches::Charged(v.into_iter().map(|e| e.1).collect(), failed)
    }

    fn needs_remote(&self, i: i32, memo: &mut HashMap<i32, bool>, depth: u32) -> bool {
        let Some(x) = self.inter_at(i) else {
            return false;
        };
        if let Some(r) = x.remote {
            return r;
        }
        if let Some(&r) = memo.get(&i) {
            return r;
        }
        let r = depth < 512
            && (self.needs_remote(x.next, memo, depth + 1)
                || self.needs_remote(x.failed, memo, depth + 1));
        memo.insert(i, r);
        r
    }

    pub fn inter_at(&self, i: i32) -> Option<&Inter> {
        self.inters.get(usize::try_from(i).ok()?)?.as_ref()
    }

    pub fn root(&self, i: i32) -> Option<&Root> {
        self.roots.get(usize::try_from(i).ok()?)?.as_ref()
    }

    /// The root interaction with this name (inline ones are `*Owner_Field`).
    /// The first projectile step of a root tagged with `tag` (the step a
    /// creature aims by), in the order the root runs its steps.
    pub fn tagged_launch(&self, root: i32, tag: i32) -> Option<&Launch> {
        self.root(root)?.ops.iter().find_map(|op| match op {
            Op::Run { inter, .. } => {
                let x = self.inter_at(*inter)?;
                x.tags.contains(&tag).then_some(x.launch.as_ref()).flatten()
            }
            _ => None,
        })
    }

    pub fn root_named(&self, name: &str) -> Option<i32> {
        self.roots
            .iter()
            .position(|r| r.as_ref().is_some_and(|r| r.id == name))
            .and_then(|i| i32::try_from(i).ok())
    }

    /// The plain layout: the operation, its next branch, a jump over the
    /// failed branch when there is one, the failed branch.
    fn plain(&self, i: i32, next: i32, failed: i32, b: &mut Builder, depth: u32) {
        if next == NONE && failed == NONE {
            return b.run(i, Vec::new());
        }
        let (failed_label, end) = (b.unresolved(), b.unresolved());
        b.run(i, vec![failed_label]);
        if next != NONE {
            self.compile(next, b, depth);
        }
        if failed != NONE {
            b.jump(end);
        }
        b.resolve(failed_label);
        if failed != NONE {
            self.compile(failed, b, depth);
        }
        b.resolve(end);
    }

    /// Every label has its branch, each followed by a jump to the end.
    fn each(&self, i: i32, list: &[i32], b: &mut Builder, depth: u32) {
        let labels: Vec<usize> = (0..list.len()).map(|_| b.unresolved()).collect();
        b.run(i, labels.clone());
        let end = b.unresolved();
        for (n, &c) in list.iter().enumerate() {
            b.resolve(labels[n]);
            if c != NONE {
                self.compile(c, b, depth);
            }
            b.jump(end);
        }
        b.resolve(end);
    }

    fn compile(&self, i: i32, b: &mut Builder, depth: u32) {
        let Some(x) = self.inter_at(i) else { return };
        if depth > 512 {
            return;
        }
        let depth = depth + 1;
        match &x.kind {
            Kind::Serial(list) => {
                for &c in list {
                    self.compile(c, b, depth);
                }
            }
            Kind::Parallel(_) | Kind::Replace { .. } | Kind::ChangeActiveSlot(_) => {
                b.run(i, Vec::new())
            }
            Kind::Chaining { next, flags, .. } => {
                let labels: Vec<usize> = (0..next.len() + flags.len())
                    .map(|_| b.unresolved())
                    .collect();
                b.run(i, labels.clone());
                let end = b.unresolved();
                for (n, &c) in next.iter().chain(flags.iter()).enumerate() {
                    b.resolve(labels[n]);
                    self.compile(c, b, depth);
                    b.jump(end);
                }
                b.resolve(end);
            }
            Kind::PlaceModeSelect(branches) => {
                let mut labels = vec![0usize; 6];
                let at = b.ops.len();
                b.run(i, Vec::new());
                let end = b.unresolved();
                labels[0] = b.here();
                self.compile(branches[0], b, depth);
                b.jump(end);
                for n in 1..6 {
                    if branches[n] == NONE {
                        labels[n] = labels[0];
                    } else {
                        labels[n] = b.here();
                        self.compile(branches[n], b, depth);
                        b.jump(end);
                    }
                }
                b.resolve(end);
                b.ops[at].1 = labels;
                if x.next != NONE {
                    self.compile(x.next, b, depth);
                }
            }
            Kind::Charging { next, failed, .. } => {
                let end = b.unresolved();
                let labels: Vec<usize> = (0..next.len() + 1).map(|_| b.unresolved()).collect();
                b.run(i, labels.clone());
                b.jump(end);
                for (n, c) in next.iter().enumerate() {
                    b.resolve(labels[n]);
                    self.compile(c.1, b, depth);
                    b.jump(end);
                }
                b.resolve(labels[next.len()]);
                if *failed != NONE {
                    self.compile(*failed, b, depth);
                }
                b.resolve(end);
            }
            Kind::FirstClick { click, held } => self.plain(i, *click, *held, b, depth),
            Kind::ApplyForce(list, _) => self.each(i, list, b, depth),
            Kind::Other { branches, .. } => match branches {
                Branches::Plain => self.plain(i, x.next, x.failed, b, depth),
                Branches::Charged(keyed, failed) => {
                    let end = b.unresolved();
                    let labels: Vec<usize> = (0..keyed.len() + 1).map(|_| b.unresolved()).collect();
                    b.run(i, labels.clone());
                    b.jump(end);
                    for (n, &c) in keyed.iter().enumerate() {
                        b.resolve(labels[n]);
                        self.compile(c, b, depth);
                        b.jump(end);
                    }
                    b.resolve(labels[keyed.len()]);
                    if *failed != NONE {
                        self.compile(*failed, b, depth);
                    }
                    b.resolve(end);
                }
                Branches::Each(list) => self.each(i, list, b, depth),
                Branches::Damage(list) => {
                    let at = b.ops.len();
                    b.run(i, Vec::new());
                    let end = b.unresolved();
                    let mut labels = Vec::new();
                    for &c in list {
                        labels.push(b.here());
                        if c != NONE {
                            self.compile(c, b, depth);
                        }
                        b.jump(end);
                    }
                    b.resolve(end);
                    b.ops[at].1 = labels;
                }
            },
            _ => self.plain(i, x.next, x.failed, b, depth),
        }
    }

    /// The root an item (or an empty hand) gives an interaction type.
    pub fn held_root(&self, item: Option<&str>, ty: IT) -> Option<i32> {
        let list = match item {
            Some(k) => &self.items.get(k)?.roots,
            None => &self.unarmed,
        };
        list.iter().find(|e| e.0 == ty).map(|e| e.1)
    }

    pub fn block_root(&self, block: i32, ty: IT) -> Option<i32> {
        self.blocks
            .get(&block)?
            .iter()
            .find(|e| e.0 == ty)
            .map(|e| e.1)
    }
}

/// What a chain runs for: the held item it started with and its targets.
#[derive(Clone, Debug, Default)]
pub struct Ctx {
    /// The inventory section of the held item (−1 hotbar, −5 utility, −3
    /// armor, −8 tools).
    pub section: i32,
    pub slot: i32,
    /// The item the chain started with (its interaction variables).
    pub original: Option<String>,
    /// The item the chain holds now.
    pub held: Option<String>,
    pub target_block: Option<Pos>,
    pub target_raw: Option<Pos>,
    pub target_entity: Option<i32>,
    pub target_slot: Option<i32>,
    /// Where the target entity was hit (the client's, or a server-side
    /// selector's own, more precise).
    pub hit_location: Option<[f64; 3]>,
    pub hit_detail: Option<String>,
    /// Where a client saw the attacker and the target when its selector
    /// hit (a hit's knockback is worked out from these).
    pub seen: Option<([f64; 3], [f64; 3])>,
    /// The hits of the select step this chain was forked from.
    pub hits: Option<Hits>,
    /// An inventory move that waits for the chain's slot change.
    pub moved: Option<Move>,
    /// A creature's role: its interaction variables replace the item's.
    pub role: Option<String>,
    /// A creature's attack hurts its friends too.
    pub friendly: bool,
    /// The projectile a chain runs for (its hit, miss or bounce chain,
    /// spec 44): the entity its `User` steps act on.
    pub proxy: Option<i32>,
    /// The held stack's durability when the chain started: a step that
    /// takes from the held stack fails once the stack changed.
    pub held_wear: Option<f64>,
}

/// A projectile an interaction launches (spec 44): by a projectile config
/// (the newer kind) or a projectile asset (the older kind).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Launch {
    pub config: Option<String>,
    pub projectile: Option<String>,
    /// The look's pitch, yaw and roll are taken as 0.
    pub ignore: [bool; 3],
    /// Added to the look (older kind): pitch, yaw, roll, in radians.
    pub offset: [f32; 3],
    /// Seconds before it disappears (0: the default).
    pub lifetime: f32,
}

/// What a client tells of a projectile it launches: where from, the look,
/// and the id of its own copy.
#[derive(Clone, Debug)]
pub struct ClientLaunch {
    pub at: p::Position,
    pub look: p::Direction,
    /// None when the client does not predict it.
    pub id: Option<uuid::Uuid>,
}

/// An item move between two slots: (section, slot), a quantity, (section,
/// slot).
#[derive(Clone, Debug, PartialEq)]
pub struct Move {
    pub from: (i32, i32),
    pub quantity: i32,
    pub to: (i32, i32),
}

/// A placement the client reports for a place operation. The face, the
/// operation's own block and its quick-replace, quick-retype and
/// no-physics settings are carried for the placing rules that use them.
#[allow(dead_code)]
pub struct PlaceRequest {
    pub pos: Pos,
    pub rotation: p::BlockRotation,
    pub face: p::BlockFace,
    pub client_block: i32,
    pub block: i32,
    pub remove_item: bool,
    pub quick_replace: bool,
    pub quick_retype: bool,
    pub no_physics: bool,
    pub slot: i32,
}

/// What running operations needs from the world, for one entity.
pub trait Host {
    fn creative(&self) -> bool;
    /// The server still waits for the client to be ready: no timeouts.
    fn waiting_for_client(&self) -> bool {
        false
    }
    /// How long to wait for the client's side of a step, in ms.
    fn timeout_ms(&self) -> i64 {
        3000
    }
    /// The active slot of a section, −1 without one.
    fn active_slot(&self, section: i32) -> i32;
    /// The item in a slot.
    fn item_at(&self, section: i32, slot: i32) -> Option<String>;
    fn movement(&self) -> p::MovementStates;
    /// The label a place mode select takes: 0, or the creative place mode.
    fn place_mode(&self) -> usize {
        0
    }
    /// The block id of a cell, `None` when its section is not loaded.
    fn block(&self, pos: Pos) -> Option<i32>;
    /// A cell's block id and rotation, for a step's state.
    fn cell(&self, pos: Pos) -> Option<(i32, p::BlockRotation)>;
    /// The base cell of a block that fills several.
    fn base_of(&self, pos: Pos) -> Pos;
    fn in_reach(&self, held: Option<&str>, pos: Pos) -> bool;
    /// Places a block (spec 15); `None` when refused before placing. The
    /// second value tells the held stack's last unit was used.
    fn place(&mut self, r: &PlaceRequest) -> Option<bool>;
    /// One break operation on a block (spec 12); false when not allowed.
    fn break_block(
        &mut self,
        pos: Pos,
        ctx: &Ctx,
        harvest: bool,
        soft_only: bool,
        tool: Option<&str>,
        match_tool: bool,
    ) -> bool;
    /// A door is used: it opens or closes; false when it is blocked.
    fn door(&mut self, pos: Pos, horizontal: bool) -> bool;
    /// A change state step (spec 22): the block switches to the state
    /// its current one maps to, with the new block's interaction sound;
    /// false when nothing maps or (with `placement`) placing is not
    /// allowed.
    fn change_state(&mut self, pos: Pos, changes: &[(String, String)], placement: bool) -> bool {
        let _ = (pos, changes, placement);
        false
    }
    /// A change block step (spec 22): the block becomes the one it maps
    /// to, keeping its rotation, and `sound` plays at its middle. What the
    /// cell holds then; `None` when nothing maps.
    fn change_block(
        &mut self,
        pos: Pos,
        changes: &HashMap<i32, i32>,
        sound: i32,
    ) -> Option<(i32, p::BlockRotation)> {
        let _ = (pos, changes, sound);
        None
    }
    /// Whether the block matches one of the matchers, used from `face`.
    fn block_matches(&self, pos: Pos, matchers: &[p::BlockMatcher], face: p::BlockFace) -> bool {
        let _ = (pos, matchers, face);
        false
    }
    /// A crop is harvested by use (spec 22); false when it cannot be.
    fn harvest_crop(&mut self, pos: Pos) -> bool {
        let _ = pos;
        false
    }
    /// Whether the stack the chain holds is broken.
    fn held_broken(&self, ctx: &Ctx) -> bool {
        let _ = ctx;
        false
    }
    /// A damage entity step starts (spec 39): the hit on the chain's
    /// target entity, from the step's calculator and effects; false when
    /// the target cannot be hit at all (none, gone, dead, invulnerable).
    /// The branch the step takes: 0 the target could not be hit, 1 it
    /// was hit, 2 the hit was blocked.
    fn damage_entity(&mut self, damage: &serde_json::Value, ctx: &Ctx) -> usize {
        let _ = (damage, ctx);
        1
    }
    /// A type the server does not run itself starts a step; false when
    /// the step fails (a recipe already known).
    fn other(&mut self, ty: &str, ctx: &Ctx) -> bool {
        let _ = (ty, ctx);
        true
    }
    fn cancel(&mut self, chain: i32, fork: Option<p::ForkedChainId>);
    fn set_active_slot(&mut self, section: i32, slot: i32);
    /// The entity's active hotbar slot changes.
    fn change_hotbar_slot(&mut self, slot: i32);
    /// An interaction changes the inventory (items removed and added, the
    /// held stack's quantity and durability); false when it cannot.
    fn modify_inventory(&mut self, m: &p::ModifyInventoryInteraction, ctx: &mut Ctx) -> bool;
    /// Stat changes of an interaction, predicted by the entity's client.
    fn change_stats(
        &mut self,
        stats: &[(i32, f32)],
        percent: bool,
        behaviour: p::ChangeStatBehaviour,
    );
    /// An effect is put on an entity: `on` another one (the chain's
    /// target), else the one running the chain; `duration` `None`: for the
    /// effect's own time.
    fn apply_effect(&mut self, on: Option<i32>, effect: i32, duration: Option<f32>);
    fn has_effect(&self, on: Option<i32>, effect: i32) -> bool;
    fn clear_effect(&mut self, on: Option<i32>, effect: i32);
    /// A stat's value, minimum and maximum.
    fn stat(&self, index: i32) -> Option<(f32, f32, f32)>;
    /// The inventory move a slot change was waiting for is made now, and
    /// the whole inventory sent.
    fn move_item(&mut self, m: &Move);
    /// The world as a select step run by the server sees it, for an
    /// entity without a client.
    fn scene(&self) -> Option<&dyn crate::hitzone::Scene> {
        None
    }
    /// An entity as a hit sees it, by network id (a client's selector
    /// names the entities it hit).
    fn body(&self, id: i32) -> Option<crate::hitzone::Body> {
        let _ = id;
        None
    }
    /// Tells the players around about a step.
    fn play(&mut self, packet: p::PlayInteractionFor, view_distance: f64, owner_too: bool);
    fn network_id(&self) -> i32;
    /// A projectile step launches (spec 44), with what the client said of
    /// it.
    fn launch(&mut self, launch: &Launch, ctx: &Ctx, client: Option<&p::InteractionSyncData>) {
        let _ = (launch, ctx, client);
    }
    /// Acting as a client: what a projectile step tells the server.
    fn client_launch(&mut self, launch: &Launch) -> Option<ClientLaunch> {
        let _ = launch;
        None
    }
    /// A remove entity step removes an entity (a projectile its chain
    /// runs for); false when there is none to remove.
    fn remove_entity(&mut self, id: i32) -> bool {
        let _ = id;
        false
    }
    /// The projectile a client's chain runs for, by the id of the
    /// client's own copy: its network id and its root for `ty`.
    fn proxy_root(&self, copy: uuid::Uuid, ty: IT) -> Option<(i32, i32)> {
        let _ = (copy, ty);
        None
    }
    /// A farming step on the chain's target block (spec 50); false when
    /// it does nothing there.
    fn farm(&mut self, farm: &Farm, ctx: &Ctx) -> bool {
        let _ = (farm, ctx);
        true
    }
    /// The durability of the stack in a slot.
    fn durability_at(&self, section: i32, slot: i32) -> Option<f64> {
        let _ = (section, slot);
        None
    }
    /// Where the entity's head looks: pitch and yaw (radians).
    fn head(&self) -> (f32, f32) {
        (0.0, 0.0)
    }
    /// An apply force step run for an entity without a client pushes it:
    /// the velocity replaces (`set`) or adds to its own, with the step's
    /// velocity configuration.
    fn push(&mut self, velocity: [f64; 3], set: bool, config: Option<&p::VelocityConfig>) {
        let _ = (velocity, set, config);
    }
    /// How many entities other than this one are within `radius` blocks.
    fn others_near(&self, radius: f64) -> usize {
        let _ = radius;
        0
    }
}

#[derive(Default)]
struct Cooldown {
    max: f32,
    charges: Vec<f32>,
    remaining: f32,
    timer: f32,
    count: usize,
    interrupt: bool,
}

impl Cooldown {
    fn new(max: f32, charges: Vec<f32>, interrupt: bool) -> Cooldown {
        Cooldown {
            max,
            count: charges.len(),
            charges,
            interrupt,
            ..Default::default()
        }
    }
    /// Whether it runs (no time left and a charge to take means not).
    fn running(&self) -> bool {
        !(self.remaining <= 0.0 && self.count > 0)
    }
    fn set_max(&mut self, max: f32) {
        self.max = max;
        self.remaining = self.remaining.min(max);
    }
    fn set_charges(&mut self, charges: Vec<f32>) {
        self.count = self.count.min(charges.len());
        self.charges = charges;
    }
    /// Takes a charge (when one is left) and restarts the time.
    fn deduct(&mut self) {
        self.count = self.count.saturating_sub(1);
        if self.interrupt {
            self.timer = 0.0;
        }
        self.remaining = self.max;
    }
    fn full(&self) -> bool {
        self.count >= self.charges.len()
    }
    /// Whether it is on cooldown; taking a charge when it is not.
    fn check(&mut self) -> bool {
        if self.remaining <= 0.0 && self.count > 0 {
            self.count -= 1;
            if self.interrupt {
                self.timer = 0.0;
            }
            self.remaining = self.max;
            false
        } else {
            true
        }
    }
    /// True when it can be forgotten.
    fn tick(&mut self, dt: f32) -> bool {
        if !self.full() {
            self.timer += dt;
            if self.timer >= self.charges[self.count] {
                self.count += 1;
                self.timer = 0.0;
            }
        }
        self.remaining -= dt;
        (self.full() || self.charges.len() <= 1) && self.remaining <= 0.0
    }
}

struct Entry {
    index: i32,
    timestamp: i64,
    server: Data,
    client: Option<p::InteractionSyncData>,
    waiting_sync: i64,
    waiting_server: i64,
    desynced: bool,
    send_initial: bool,
    shift: Option<f32>,
    forked: i32,
    repeats: i32,
    fork: Option<(i32, i32)>,
    /// Forks made per interaction type (charging).
    counts: Vec<(IT, i32)>,
    /// A select step run by the server.
    select: Option<Box<SelectRun>>,
    /// The branch (label) a step without a client chose for when it ends.
    branch: Option<usize>,
}

impl Entry {
    fn time(&self, now: i64) -> f32 {
        if self.timestamp == 0 {
            0.0
        } else {
            (now - self.timestamp) as f32 / 1.0e9
        }
    }
    /// False when the client's state is for another operation.
    fn set_client(&mut self, c: Option<p::InteractionSyncData>) -> bool {
        if let Some(c) = &c {
            let s = self.server.lock().unwrap();
            if c.operation_counter != s.operation_counter
                || c.root_interaction != s.root_interaction
            {
                return false;
            }
        }
        self.client = c;
        true
    }
    fn state(&self) -> St {
        self.server.lock().unwrap().state
    }
}

/// Client data that arrived for a fork the server has not made yet.
#[derive(Default)]
struct Temp {
    client_state: Option<St>,
    sync: Vec<Option<p::InteractionSyncData>>,
    forks: HashMap<(i32, i32), Temp>,
    fork_id: Option<p::ForkedChainId>,
    root: i32,
    data: Option<p::InteractionChainData>,
}

pub struct Chain {
    ty: IT,
    base_ty: IT,
    id: i32,
    fork_id: Option<p::ForkedChainId>,
    base_fork: Option<(i32, i32)>,
    data: p::InteractionChainData,
    pub ctx: Ctx,
    forks: Vec<((i32, i32), Chain)>,
    temp: HashMap<(i32, i32), Temp>,
    new_forks: Vec<(i32, i32)>,
    initial_root: i32,
    root: i32,
    counter: usize,
    call_stack: Vec<(i32, usize)>,
    op_index: i32,
    index_offset: i32,
    entries: Vec<Entry>,
    temp_sync: Vec<Option<p::InteractionSyncData>>,
    temp_sync_offset: i32,
    waiting_server: i64,
    waiting_client: i64,
    client_state: St,
    server_state: St,
    final_state: St,
    sent_initial: bool,
    desynced: bool,
    time_shift: f32,
    first_run: bool,
    is_first_run: bool,
    pre_ticked: bool,
    skip_on_click: bool,
    predicted: bool,
    completed: bool,
    /// The client runs this chain too.
    requires_client: bool,
    /// A chain the manager runs as a client would (`act_as_client`).
    acting: bool,
    /// The manager's clock when the chain was made (0 until stamped).
    created: i64,
}

/// One chain's states of a tick, as they go to the client.
struct Sync {
    initial_root: Option<i32>,
    ty: IT,
    equip_slot: i32,
    id: i32,
    fork_id: Option<p::ForkedChainId>,
    data: p::InteractionChainData,
    state: St,
    forks: Vec<Sync>,
    base: i32,
    states: Option<Vec<Option<Data>>>,
}

impl Sync {
    fn packet(&self) -> p::SyncInteractionChain {
        p::SyncInteractionChain {
            initial: self.initial_root.is_some(),
            override_root_interaction: self.initial_root.unwrap_or(NONE),
            interaction_type: self.ty,
            equip_slot: self.equip_slot,
            chain_id: self.id,
            forked_id: self.fork_id.clone(),
            data: Some(self.data.clone()),
            state: self.state,
            new_forks: (!self.forks.is_empty())
                .then(|| self.forks.iter().map(Sync::packet).collect()),
            operation_base_index: self.base,
            interaction_data: self.states.as_ref().map(|v| {
                v.iter()
                    .map(|d| d.as_ref().map(|d| d.lock().unwrap().clone()))
                    .collect()
            }),
            ..Default::default()
        }
    }
}

struct Cancelled(St);

fn fork_key(f: &p::ForkedChainId) -> (i32, i32) {
    (f.entry_index, f.sub_index)
}

impl Chain {
    fn new(ty: IT, ctx: Ctx, data: p::InteractionChainData, root: i32) -> Chain {
        Chain {
            ty,
            base_ty: ty,
            id: 0,
            fork_id: None,
            base_fork: None,
            data,
            ctx,
            forks: Vec::new(),
            temp: HashMap::new(),
            new_forks: Vec::new(),
            initial_root: root,
            root,
            created: 0,
            counter: 0,
            call_stack: Vec::new(),
            op_index: 0,
            index_offset: 0,
            entries: Vec::new(),
            temp_sync: Vec::new(),
            temp_sync_offset: 0,
            waiting_server: 0,
            waiting_client: 0,
            client_state: St::NOT_FINISHED,
            server_state: St::NOT_FINISHED,
            final_state: St::FINISHED,
            sent_initial: false,
            desynced: false,
            time_shift: 0.0,
            first_run: true,
            is_first_run: true,
            pre_ticked: false,
            skip_on_click: false,
            predicted: false,
            completed: false,
            requires_client: true,
            acting: false,
        }
    }

    fn fork_mut(&mut self, key: (i32, i32)) -> Option<&mut Chain> {
        self.forks.iter_mut().find(|f| f.0 == key).map(|f| &mut f.1)
    }

    fn entry_pos(&self, index: i32) -> Option<usize> {
        let o = index - self.index_offset;
        (o >= 0 && (o as usize) < self.entries.len()).then_some(o as usize)
    }

    /// The entry of an operation index, made when the chain reaches it.
    fn entry_or_new(&mut self, index: i32) -> usize {
        let o = (index - self.index_offset).max(0) as usize;
        if o >= self.entries.len() {
            self.entries.push(Entry {
                index,
                timestamp: 0,
                server: Arc::new(Mutex::new(data(self.counter as i32, self.root))),
                client: None,
                waiting_sync: 0,
                waiting_server: 0,
                desynced: false,
                send_initial: true,
                shift: None,
                forked: 0,
                repeats: 0,
                fork: None,
                counts: Vec::new(),
                select: None,
                branch: None,
            });
            return self.entries.len() - 1;
        }
        o
    }

    fn flag_desync(&mut self) {
        self.desynced = true;
        for f in &mut self.forks {
            f.1.flag_desync();
        }
    }

    fn put_sync(&mut self, index: i32, d: p::InteractionSyncData) {
        let i = index - self.temp_sync_offset;
        if i < 0 {
            return;
        }
        let i = i as usize;
        if i < self.temp_sync.len() {
            self.temp_sync[i] = Some(d);
        } else if i == self.temp_sync.len() {
            self.temp_sync.push(Some(d));
        }
    }

    /// Drops the client states kept from an operation index on, and the
    /// ones already attached to entries from there.
    fn clear_sync(&mut self, index: i32) {
        let t = (index - self.temp_sync_offset).max(0) as usize;
        self.temp_sync.truncate(t);
        let i = (index - self.index_offset).max(0) as usize;
        for e in self.entries.iter_mut().skip(i) {
            e.client = None;
        }
    }

    fn take_sync(&mut self, index: i32) -> Option<p::InteractionSyncData> {
        if index != self.temp_sync_offset || self.temp_sync.first()?.is_none() {
            return None;
        }
        self.temp_sync_offset += 1;
        self.temp_sync.remove(0)
    }

    fn pop_root(&mut self) {
        if let Some((root, counter)) = self.call_stack.pop() {
            self.root = root;
            self.counter = counter + 1;
        }
    }

    fn update_server_state(&mut self, book: &Book) {
        if self.server_state != St::NOT_FINISHED {
            return;
        }
        let max = book.root(self.root).map_or(0, |r| r.ops.len());
        if self.counter >= max {
            self.server_state = self.final_state;
        } else {
            let e = self.entry_or_new(self.op_index);
            self.server_state = match self.entries[e].state() {
                St::NOT_FINISHED | St::FINISHED => St::NOT_FINISHED,
                _ => St::FAILED,
            };
        }
    }

    /// The fork id of a new fork made by the entry at `e`.
    fn next_fork_id(&mut self, e: usize) -> (p::ForkedChainId, (i32, i32)) {
        let key = {
            let mut s = self.entries[e].server.lock().unwrap();
            s.total_forks += 1;
            (self.entries[e].index, s.total_forks - 1)
        };
        let new = p::ForkedChainId {
            entry_index: key.0,
            sub_index: key.1,
            forked_id: None,
        };
        let full = match &self.fork_id {
            Some(f) => {
                let mut f = f.clone();
                let mut tail = &mut f;
                while tail.forked_id.is_some() {
                    tail = tail.forked_id.as_mut().unwrap();
                }
                tail.forked_id = Some(Box::new(new));
                f
            }
            None => new,
        };
        (full, key)
    }
}

fn sync_temp(t: &mut Temp, packet: &p::SyncInteractionChain) {
    if packet.initial && packet.override_root_interaction != NONE {
        t.root = packet.override_root_interaction;
    }
    for f in packet.new_forks.iter().flatten() {
        if let (Some(id), Some(_)) = (&f.forked_id, &f.data) {
            let mut base = id;
            while let Some(n) = &base.forked_id {
                base = n;
            }
            let sub = t.forks.entry(fork_key(base)).or_default();
            sub.fork_id = f.forked_id.clone();
            sub.data = f.data.clone();
            sync_temp(sub, f);
        }
    }
    let Some(states) = &packet.interaction_data else {
        t.client_state = Some(packet.state);
        return;
    };
    if packet.operation_base_index < 0 {
        return;
    }
    for (i, d) in states.iter().enumerate() {
        let Some(d) = d else { continue };
        let index = packet.operation_base_index as usize + i;
        if index < t.sync.len() {
            t.sync[index] = Some(d.clone());
        } else if index == t.sync.len() {
            t.sync.push(Some(d.clone()));
        }
    }
    t.sync
        .truncate(packet.operation_base_index as usize + states.len());
    t.client_state = Some(packet.state);
}

/// Where a packet's chain is.
enum Found<'a, 'b> {
    Chain(&'a mut Chain),
    /// The fork named from here on does not exist (yet) under this chain.
    Missing(&'a mut Chain, &'b p::ForkedChainId),
    None,
}

fn find<'a, 'b>(
    chains: &'a mut [Chain],
    id: i32,
    fork: Option<&'b p::ForkedChainId>,
) -> Found<'a, 'b> {
    let Some(mut chain) = chains.iter_mut().find(|c| c.id == id) else {
        return Found::None;
    };
    let mut f = fork;
    while let Some(x) = f {
        if chain.forks.iter().any(|e| e.0 == fork_key(x)) {
            chain = chain.fork_mut(fork_key(x)).unwrap();
            f = x.forked_id.as_deref();
        } else {
            return Found::Missing(chain, x);
        }
    }
    Found::Chain(chain)
}

/// One entity's chains.
/// The tag indexes of the attack tags (the official combat support's).
#[derive(Clone, Copy, Debug, Default)]
pub struct CombatTags {
    pub attack: Option<i32>,
    pub melee: Option<i32>,
    pub ranged: Option<i32>,
    pub block: Option<i32>,
    /// The step a creature aims a ranged attack by (spec 51).
    pub aiming: Option<i32>,
}

/// One running attack as creatures see it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CombatData {
    /// The chain's first root interaction.
    pub attack: String,
    /// Seconds since the chain was made.
    pub elapsed: f32,
    pub charging: bool,
    pub melee: bool,
    pub ranged: bool,
    pub block: bool,
}

pub struct Manager {
    chains: Vec<Chain>,
    queue: VecDeque<p::SyncInteractionChain>,
    queue_time: i64,
    last_client: i32,
    now: i64,
    cooldowns: HashMap<String, Cooldown>,
    shift: [f32; TYPES],
    shift_dirty: [bool; TYPES],
    shifts_dirty: bool,
    out: Vec<Sync>,
    last_server: i32,
    /// Chains the server starts, run at the next tick.
    starting: Vec<Chain>,
    /// The manager plays a client's part (the probe): its local chains
    /// take the choices a client makes itself (the first of a chaining
    /// step's branches).
    pub act_as_client: bool,
    /// Acting as a client: the button is still held (a charging or
    /// wielding step goes on until it is let go).
    pub holding: bool,
    /// An entity without a client (a creature): the branch each chaining
    /// step last took, and when one last ran (0: never).
    chaining: HashMap<String, usize>,
    last_chaining: i64,
}

impl Default for Manager {
    fn default() -> Self {
        Manager {
            chains: Vec::new(),
            queue: VecDeque::new(),
            queue_time: 0,
            last_client: 0,
            now: 1,
            cooldowns: HashMap::new(),
            shift: [0.0; TYPES],
            shift_dirty: [false; TYPES],
            shifts_dirty: false,
            out: Vec::new(),
            last_server: 0,
            starting: Vec::new(),
            act_as_client: false,
            holding: false,
            chaining: HashMap::new(),
            last_chaining: 0,
        }
    }
}

impl Manager {
    /// The client's chain packets: queued for the next tick.
    pub fn receive(&mut self, updates: Vec<p::SyncInteractionChain>, host: &mut dyn Host) {
        for u in updates {
            if self.queue.len() < 1000 {
                self.queue.push_back(u);
            } else if u.initial {
                host.cancel(u.chain_id, u.forked_id);
            }
        }
    }

    /// Whether a chain is running or about to start.
    pub fn has_chains(&self) -> bool {
        !self.chains.is_empty() || !self.starting.is_empty()
    }

    /// Whether a chain of its own runs: not one run for one of its
    /// projectiles (a creature's attack is over once its own chain is,
    /// while its arrow may still fly and hit).
    pub fn has_own_chains(&self) -> bool {
        self.chains
            .iter()
            .chain(self.starting.iter())
            .any(|c| c.ctx.proxy.is_none())
    }

    pub fn is_idle(&self) -> bool {
        self.chains.is_empty()
            && self.queue.is_empty()
            && self.cooldowns.is_empty()
            && self.starting.is_empty()
            // A step's leftover time is kept for one more tick only.
            && !self.shifts_dirty
    }

    /// The server starts a chain of its own; it runs from the next tick,
    /// with a negative id.
    pub fn start_server(
        &mut self,
        book: &Book,
        ty: IT,
        ctx: Ctx,
        root: i32,
        data: p::InteractionChainData,
    ) {
        let mut chain = Chain::new(ty, ctx, data, root);
        chain.requires_client = book.root(root).is_some_and(|r| r.needs_remote);
        self.starting.push(chain);
    }

    /// A chain of an entity with no client (a creature): the server runs
    /// every step itself, never waiting for a client.
    pub fn start_local(&mut self, ty: IT, ctx: Ctx, root: i32, data: p::InteractionChainData) {
        let mut chain = Chain::new(ty, ctx, data, root);
        chain.requires_client = false;
        chain.acting = self.act_as_client;
        self.starting.push(chain);
    }

    /// A server chain the client has to confirm too (the game mode swap
    /// chain): it is sent to the client and waits for its states.
    pub fn start_server_synced(
        &mut self,
        ty: IT,
        ctx: Ctx,
        root: i32,
        data: p::InteractionChainData,
    ) {
        let mut chain = Chain::new(ty, ctx, data, root);
        chain.requires_client = true;
        self.starting.push(chain);
    }

    /// The wielding step (a guard) a running chain is in, if any: the
    /// step at its current operation, not finished yet (spec 39).
    pub fn wielding<'a>(&self, book: &'a Book) -> Option<&'a serde_json::Value> {
        self.chains.iter().find_map(|c| {
            let e = c.entry_pos(c.op_index)?;
            let d = c.entries[e].server.lock().unwrap().clone();
            if d.state != St::NOT_FINISHED {
                return None;
            }
            let op = book
                .root(d.root_interaction)?
                .ops
                .get(d.operation_counter as usize)?;
            let Op::Run { inter, .. } = op else {
                return None;
            };
            book.inter_at(*inter)?.wield.as_ref()
        })
    }

    /// The states of this tick for the client, if any.
    pub fn take_packet(&mut self) -> Option<p::SyncInteractionChains> {
        if self.out.is_empty() {
            return None;
        }
        self.out.truncate(128);
        let updates = self.out.iter().map(Sync::packet).collect();
        self.out.clear();
        Some(p::SyncInteractionChains { updates })
    }

    pub fn tick(&mut self, book: &Book, host: &mut dyn Host, dt: f32) {
        self.tick_inner(book, host, dt);
        // Chains and forks made this tick get the tick's time.
        fn stamp(c: &mut Chain, now: i64) {
            if c.created == 0 {
                c.created = now;
            }
            for (_, f) in &mut c.forks {
                stamp(f, now);
            }
        }
        let now = self.now;
        for c in &mut self.chains {
            stamp(c, now);
        }
    }

    /// What NPCs see of the attacks running (the official combat view):
    /// every running chain and fork whose current operation is an
    /// interaction and whose first root is tagged as an attack.
    pub fn combat_view(&self, book: &Book, tags: &CombatTags) -> Vec<CombatData> {
        fn walk(c: &Chain, book: &Book, tags: &CombatTags, now: i64, out: &mut Vec<CombatData>) {
            let inter = book
                .root(c.root)
                .and_then(|r| r.ops.get(c.counter))
                .and_then(|op| match op {
                    Op::Run { inter, .. } => book.inter_at(*inter),
                    Op::Jump(_) => None,
                });
            if let (Some(i), Some(first)) = (inter, book.root(c.initial_root))
                && tags.attack.is_some_and(|t| first.tags.contains(&t))
            {
                let has = |t: Option<i32>| t.is_some_and(|t| first.tags.contains(&t));
                out.push(CombatData {
                    attack: first.id.clone(),
                    elapsed: if c.created == 0 {
                        0.0
                    } else {
                        (now - c.created) as f32 / 1.0e9
                    },
                    // Wielding is a kind of charging there.
                    charging: i.ty == "Charging" || i.ty == "Wielding",
                    melee: has(tags.melee),
                    ranged: has(tags.ranged),
                    block: has(tags.block),
                });
            }
            for (_, f) in &c.forks {
                walk(f, book, tags, now, out);
            }
        }
        let mut out = Vec::new();
        for c in &self.chains {
            walk(c, book, tags, self.now, &mut out);
        }
        out
    }

    fn tick_inner(&mut self, book: &Book, host: &mut dyn Host, dt: f32) {
        self.now += TICK_NANOS;
        if self.shifts_dirty {
            let mut clear = true;
            for i in 0..TYPES {
                if !self.shift_dirty[i] {
                    self.shift[i] = 0.0;
                } else {
                    clear = false;
                    self.shift[i] += dt;
                }
            }
            self.shift_dirty = [false; TYPES];
            if clear {
                self.shifts_dirty = false;
            }
        }
        self.cooldowns.retain(|_, c| !c.tick(dt));
        for mut chain in std::mem::take(&mut self.starting) {
            let Some(root) = book.root(chain.initial_root) else {
                continue;
            };
            if self.on_cooldown(root, chain.ty, host, false) {
                continue;
            }
            self.last_server -= 1;
            if self.last_server >= 0 {
                self.last_server = -1;
            }
            chain.id = self.last_server;
            if !self.tick_chain(book, host, &mut chain, None) {
                chain.pre_ticked = true;
                self.chains.push(chain);
            }
        }
        if self.queue.is_empty() {
            self.tick_chains(book, host);
            return;
        }
        let mut first = true;
        while self.consume_queue(book, host) || first {
            self.tick_chains(book, host);
            let shift = self.shift.iter().fold(0.0f32, |a, &b| a.max(b));
            if shift > 0.0 {
                self.cooldowns.retain(|_, c| !c.tick(shift));
            }
            first = false;
        }
    }

    fn tick_chains(&mut self, book: &Book, host: &mut dyn Host) {
        if self.chains.is_empty() {
            return;
        }
        let order = crate::changes::map_order(self.chains.iter().map(|c| c.id));
        let mut chains = std::mem::take(&mut self.chains);
        chains.sort_by_key(|c| order.iter().position(|&i| i == c.id));
        chains.retain_mut(|c| !self.tick_chain(book, host, c, None));
        chains.append(&mut self.chains);
        self.chains = chains;
    }

    fn consume_queue(&mut self, book: &Book, host: &mut dyn Host) -> bool {
        let (mut finished, mut desynced, mut changed) = (false, false, false);
        let mut i = 0;
        while i < self.queue.len() {
            let packet = self.queue[i].clone();
            if packet.desync {
                desynced = true;
            }
            let now = self.now;
            let exists = match find(&mut self.chains, packet.chain_id, packet.forked_id.as_ref()) {
                Found::Chain(_) => true,
                Found::None => false,
                Found::Missing(chain, id) => {
                    // The fork may still come: keep the data for it, unless
                    // the step it names already made that fork or is gone.
                    let gone = match chain.entry_pos(id.entry_index) {
                        Some(e) => {
                            id.sub_index < chain.entries[e].server.lock().unwrap().total_forks
                        }
                        None => id.entry_index < chain.index_offset,
                    };
                    if gone {
                        i += 1;
                    } else {
                        let mut t = chain.temp.entry(fork_key(id)).or_default();
                        let mut next = id.forked_id.as_deref();
                        while let Some(n) = next {
                            t = t.forks.entry(fork_key(n)).or_default();
                            next = n.forked_id.as_deref();
                        }
                        t.fork_id = packet.forked_id.clone();
                        t.data = packet.data.clone();
                        sync_temp(t, &packet);
                        changed = true;
                        self.queue.remove(i);
                        self.queue_time = 0;
                    }
                    continue;
                }
            };
            if !exists && !finished {
                if self.start(book, host, &packet) {
                    changed = true;
                    self.queue.remove(i);
                    self.queue_time = 0;
                    continue;
                }
                let mut dropped = false;
                if !host.waiting_for_client() {
                    let queued = if self.queue_time == 0 {
                        self.queue_time = now;
                        0
                    } else {
                        now - self.queue_time
                    };
                    if queued > host.timeout_ms() * 1_000_000 {
                        host.cancel(packet.chain_id, packet.forked_id.clone());
                        self.queue.remove(i);
                        dropped = true;
                    }
                }
                if !desynced {
                    finished = true;
                }
                if !dropped {
                    i += 1;
                }
            } else if exists {
                if let Found::Chain(chain) =
                    find(&mut self.chains, packet.chain_id, packet.forked_id.as_ref())
                {
                    Self::sync(chain, &packet, now, host);
                }
                changed = true;
                self.queue.remove(i);
                self.queue_time = 0;
            } else if desynced {
                host.cancel(packet.chain_id, packet.forked_id.clone());
                self.queue.remove(i);
            } else {
                i += 1;
            }
        }
        if desynced && !self.queue.is_empty() {
            let mut keep = VecDeque::new();
            for v in std::mem::take(&mut self.queue) {
                let known = matches!(
                    find(&mut self.chains, v.chain_id, v.forked_id.as_ref()),
                    Found::Chain(_)
                );
                if !known && v.initial {
                    host.cancel(v.chain_id, v.forked_id);
                } else {
                    keep.push_back(v);
                }
            }
            self.queue = keep;
        }
        changed
    }

    /// Applies a client packet to a chain the server has.
    fn sync(chain: &mut Chain, packet: &p::SyncInteractionChain, now: i64, host: &mut dyn Host) {
        for f in packet.new_forks.iter().flatten() {
            let (Some(id), Some(_)) = (&f.forked_id, &f.data) else {
                continue;
            };
            let mut base = id;
            while let Some(n) = &base.forked_id {
                base = n;
            }
            let key = fork_key(base);
            if chain.forks.iter().any(|e| e.0 == key) {
                Self::sync(chain.fork_mut(key).unwrap(), f, now, host);
                continue;
            }
            let gone = match chain.entry_pos(base.entry_index) {
                Some(e) => base.sub_index < chain.entries[e].server.lock().unwrap().total_forks,
                None => base.entry_index < chain.index_offset,
            };
            if !gone {
                let t = chain.temp.entry(key).or_default();
                t.fork_id = f.forked_id.clone();
                t.data = f.data.clone();
                sync_temp(t, f);
            }
        }
        let Some(states) = &packet.interaction_data else {
            chain.client_state = packet.state;
            return;
        };
        if packet.operation_base_index < 0 {
            return;
        }
        for (i, d) in states.iter().enumerate() {
            let Some(d) = d else { continue };
            let index = packet.operation_base_index + i as i32;
            if index > chain.temp_sync_offset + chain.temp_sync.len() as i32 {
                continue;
            }
            let Some(e) = chain.entry_pos(index) else {
                chain.put_sync(index, d.clone());
                continue;
            };
            let entry = &mut chain.entries[e];
            let back = entry
                .client
                .as_ref()
                .is_some_and(|c| c.state != St::NOT_FINISHED)
                && d.state == St::NOT_FINISHED;
            if back || !entry.set_client(Some(d.clone())) {
                entry.desynced = true;
                chain.clear_sync(index);
                chain.flag_desync();
                return;
            }
            if chain.temp_sync_offset == index {
                chain.temp_sync_offset = index + 1;
            }
            Self::remove_if_finished(chain, e, now, host);
        }
        chain.clear_sync(packet.operation_base_index + states.len() as i32);
        chain.client_state = packet.state;
    }

    fn cancel_chains(chain: &mut Chain, host: &mut dyn Host) {
        chain.server_state = St::FAILED;
        chain.client_state = St::FAILED;
        host.cancel(chain.id, chain.fork_id.clone());
        for f in &mut chain.forks {
            Self::cancel_chains(&mut f.1, host);
        }
    }

    fn remove_if_finished(chain: &mut Chain, e: usize, now: i64, host: &mut dyn Host) {
        let (index, state) = (chain.entries[e].index, chain.entries[e].state());
        if chain.op_index == index && state != St::NOT_FINISHED {
            chain.final_state = state;
        }
        let client_ended = chain.entries[e]
            .client
            .as_ref()
            .is_some_and(|c| c.state != St::NOT_FINISHED);
        if state != St::NOT_FINISHED {
            if !chain.requires_client || client_ended {
                if e != 0 {
                    chain.flag_desync();
                } else {
                    chain.entries.remove(0);
                    chain.index_offset += 1;
                    let id = chain.id;
                    chain.temp.retain(|k, t| {
                        if k.0 != index {
                            return true;
                        }
                        host.cancel(id, t.fork_id.clone());
                        false
                    });
                }
            }
        } else if client_ended && !host.waiting_for_client() {
            let entry = &mut chain.entries[e];
            if entry.waiting_server == 0 {
                entry.waiting_server = now;
            }
            if (now - entry.waiting_server) / 1_000_000 > host.timeout_ms() {
                Self::cancel_chains(chain, host);
            }
        }
    }

    /// Whether a root is on cooldown for a chain the client starts.
    fn on_cooldown(&mut self, root: &Root, ty: IT, host: &dyn Host, remote: bool) -> bool {
        let mut id = root.id.clone();
        let mut time = match ty {
            IT::COLLISION_ENTER
            | IT::COLLISION_LEAVE
            | IT::PROJECTILE_SPAWN
            | IT::PROJECTILE_HIT
            | IT::PROJECTILE_MISS
            | IT::PROJECTILE_BOUNCE
            | IT::GAME_MODE_SWAP
            | IT::ENTITY_STAT_EFFECT
            | IT::PICKUP
            | IT::ON_BREAK
            | IT::ON_BREAK_IMPACT => 0.0,
            _ => 0.35,
        };
        let mut charges = vec![0.0f32];
        let mut interrupt = false;
        let mode = if host.creative() {
            p::GameMode::CREATIVE
        } else {
            p::GameMode::ADVENTURE
        };
        let settings = root.settings.iter().find(|s| s.0 == mode).map(|s| &s.1);
        let mut bypass = false;
        for c in [
            root.cooldown.as_ref(),
            settings.and_then(|s| s.cooldown.as_ref()),
        ]
        .into_iter()
        .flatten()
        {
            time = c.cooldown;
            if let Some(t) = c.charge_times.as_ref().filter(|t| !t.is_empty()) {
                charges = t.clone();
            }
            if let Some(i) = &c.cooldown_id {
                id = i.clone();
            }
            interrupt |= c.interrupt_recharge;
            if c.click_bypass && remote {
                bypass = true;
                break;
            }
        }
        bypass |= remote && settings.is_some_and(|s| s.allow_skip_chain_on_click);
        let force = bypass
            || root
                .cooldown
                .as_ref()
                .is_none_or(|c| !c.skip_cooldown_reset);
        if !bypass && time <= 0.0 {
            return false;
        }
        if !force && !self.cooldowns.contains_key(&id) {
            return false;
        }
        let c = self.cooldowns.entry(id).or_insert_with(|| Cooldown {
            max: time,
            count: charges.len(),
            charges,
            interrupt,
            ..Default::default()
        });
        if bypass {
            c.remaining = c.max;
            c.count = c.charges.len();
            return false;
        }
        c.check()
    }

    /// The rules between a new root and the running chains: the chains it
    /// interrupts (by path), or `None` when one blocks it.
    fn rules(
        book: &Book,
        ty: IT,
        slot: i32,
        root: &Root,
        chains: &[&Chain],
        path: &mut Vec<(i32, i32)>,
        cancel: &mut Vec<(i32, Vec<(i32, i32)>)>,
    ) -> bool {
        for chain in chains {
            if !(chain.fork_id.is_none() || chain.predicted)
                || (ty == IT::EQUIPPED && chain.ty == IT::EQUIPPED && chain.ctx.slot != slot)
            {
                continue;
            }
            if chain.server_state == St::NOT_FINISHED
                && let Some(current) = book.root(chain.root)
            {
                let op = match current.ops.get(chain.counter) {
                    Some(Op::Run { inter, .. }) => book.inter_at(*inter),
                    _ => None,
                };
                let op = op.and_then(|o| o.rules.as_ref().map(|r| (r, &o.tags)));
                if root
                    .rules
                    .interrupts(ty, &root.tags, chain.ty, &current.tags, &current.rules)
                    || op.is_some_and(|(r, tags)| {
                        root.rules.interrupts(ty, &root.tags, chain.ty, tags, r)
                    })
                {
                    cancel.push((chain.id, path.clone()));
                } else if root.rules.blocked(
                    ty,
                    &root.tags,
                    chain.ty,
                    &current.tags,
                    &current.rules,
                ) || op
                    .is_some_and(|(r, tags)| root.rules.blocked(ty, &root.tags, chain.ty, tags, r))
                {
                    return false;
                }
            }
            if cancel.is_empty() {
                let forks: Vec<&Chain> = chain.forks.iter().map(|f| &f.1).collect();
                for (n, f) in forks.iter().enumerate() {
                    path.push(chain.forks[n].0);
                    let ok = Self::rules(book, ty, slot, root, &[f], path, cancel);
                    path.pop();
                    if !ok {
                        return false;
                    }
                }
            }
        }
        true
    }

    /// Starts the chain a client's first packet names. False when it has
    /// to wait in the queue.
    fn start(
        &mut self,
        book: &Book,
        host: &mut dyn Host,
        packet: &p::SyncInteractionChain,
    ) -> bool {
        let index = packet.chain_id;
        let cancel = |host: &mut dyn Host| {
            tracing::debug!(
                "chain {index} refused at start ({:?}, held {:?}, slots {} {})",
                packet.interaction_type,
                packet.item_in_hand_id,
                packet.active_hotbar_slot,
                packet.active_utility_slot
            );
            host.cancel(index, packet.forked_id.clone());
            true
        };
        if !packet.initial {
            if packet.forked_id.is_none() {
                host.cancel(index, None);
            }
            return true;
        }
        let Some(data) = packet.data.clone().filter(|_| packet.forked_id.is_none()) else {
            return cancel(host);
        };
        if index <= 0 || index <= self.last_client {
            return cancel(host);
        }
        let ty = packet.interaction_type;
        let (section, slot) = match ty {
            IT::EQUIPPED => (-3, packet.equip_slot),
            IT::HELD_OFFHAND => (-5, host.active_slot(-5)),
            _ => (-1, host.active_slot(-1)),
        };
        let held = host.item_at(section, slot);
        // A chain for a projectile the client predicted runs that
        // projectile's root, for it.
        let proxy = if data.proxy_id.is_nil() {
            None
        } else {
            match host.proxy_root(data.proxy_id, ty) {
                Some(p) => Some(p),
                None => {
                    tracing::debug!("chain {index}: no projectile {}", data.proxy_id);
                    return cancel(host);
                }
            }
        };
        let Some(root_index) = proxy
            .map(|p| p.1)
            .or_else(|| book.held_root(held.as_deref(), ty))
        else {
            tracing::debug!("chain {index}: no root for {held:?} in slot {section}/{slot}");
            return cancel(host);
        };
        let Some(root) = book.root(root_index) else {
            return false;
        };
        if root.ops.is_empty() {
            return cancel(host);
        }
        let mut interrupted = Vec::new();
        {
            let chains: Vec<&Chain> = self.chains.iter().collect();
            if !Self::rules(
                book,
                ty,
                slot,
                root,
                &chains,
                &mut Vec::new(),
                &mut interrupted,
            ) {
                return false;
            }
        }
        for (id, path) in interrupted {
            let Some(mut c) = self.chains.iter_mut().find(|c| c.id == id) else {
                continue;
            };
            for k in path {
                match c.forks.iter().position(|f| f.0 == k) {
                    Some(n) => c = &mut c.forks[n].1,
                    None => break,
                }
            }
            Self::cancel_chains(c, host);
        }
        let (hotbar, utility) = (host.active_slot(-1), host.active_slot(-5));
        if packet.active_hotbar_slot != hotbar {
            cancel(host);
            host.set_active_slot(-1, hotbar);
            return true;
        }
        if packet.active_utility_slot != utility {
            cancel(host);
            host.set_active_slot(-5, utility);
            return true;
        }
        if host.item_at(-1, hotbar) != packet.item_in_hand_id
            || host.item_at(-5, utility) != packet.utility_item_id
        {
            return cancel(host);
        }
        if self.on_cooldown(root, ty, host, true) {
            return false;
        }
        let mut ctx = Ctx {
            section,
            slot,
            original: held.clone(),
            held,
            proxy: proxy.map(|p| p.0),
            held_wear: host.durability_at(section, slot),
            ..Default::default()
        };
        if let Some(b) = &data.block_position {
            let raw = (b.x, b.y, b.z);
            if host.block(raw).is_none() {
                return cancel(host);
            }
            ctx.target_block = Some(host.base_of(raw));
            ctx.target_raw = Some(raw);
        }
        if data.entity_id >= 0 {
            ctx.target_entity = Some(data.entity_id);
        }
        if data.target_slot != NONE {
            ctx.target_slot = Some(data.target_slot);
        }
        ctx.hit_location = data.hit_location.map(|h| h.map(f64::from));
        ctx.hit_detail = data.hit_detail.clone();
        let mut chain = Chain::new(ty, ctx, data, root_index);
        chain.id = index;
        Self::sync(&mut chain, packet, self.now, host);
        self.last_client = index;
        if !self.tick_chain(book, host, &mut chain, None) {
            chain.pre_ticked = true;
            self.chains.push(chain);
        }
        true
    }

    fn make_sync(chain: &mut Chain, base: i32, states: Option<Vec<Option<Data>>>) -> Sync {
        let mut forks = Vec::new();
        for key in std::mem::take(&mut chain.new_forks) {
            if let Some(f) = chain.fork_mut(key) {
                forks.push(Self::make_sync(f, 0, None));
            }
        }
        let s = Sync {
            initial_root: (!chain.sent_initial).then_some(chain.initial_root),
            ty: chain.ty,
            equip_slot: chain.ctx.slot,
            id: chain.id,
            fork_id: chain.fork_id.clone(),
            data: chain.data.clone(),
            state: chain.server_state,
            forks,
            base,
            states,
        };
        chain.sent_initial = true;
        s
    }

    fn send_sync(&mut self, chain: &mut Chain, base: i32, states: Vec<Option<Data>>) {
        if !chain.sent_initial || states.iter().any(Option::is_some) || !chain.new_forks.is_empty()
        {
            let s = Self::make_sync(chain, base, Some(states));
            self.out.push(s);
        }
    }

    /// Ticks a chain; true when it is over and can be dropped.
    fn tick_chain(
        &mut self,
        book: &Book,
        host: &mut dyn Host,
        chain: &mut Chain,
        top_first: Option<bool>,
    ) -> bool {
        if chain.pre_ticked {
            chain.pre_ticked = false;
            return false;
        }
        let first_of_top = top_first.unwrap_or(chain.is_first_run);
        let mut forks = std::mem::take(&mut chain.forks);
        forks.retain_mut(|f| !self.tick_chain(book, host, &mut f.1, Some(first_of_top)));
        forks.append(&mut chain.forks);
        chain.forks = forks;
        if chain.server_state != St::NOT_FINISHED {
            if chain.requires_client && chain.client_state == St::NOT_FINISHED {
                if !host.waiting_for_client() {
                    if chain.waiting_client == 0 {
                        chain.waiting_client = self.now;
                    }
                    if (self.now - chain.waiting_client) / 1_000_000 > host.timeout_ms() {
                        Self::cancel_chains(chain, host);
                        return chain.forks.is_empty();
                    }
                }
                return false;
            }
            self.finish(book, host, chain);
            return chain.forks.is_empty();
        }
        let base = chain.op_index;
        let mut states = Vec::new();
        if let Err(Cancelled(state)) = self.run(book, host, chain, top_first, &mut states) {
            chain.server_state = state;
            chain.client_state = state;
            chain.update_server_state(book);
            if chain.requires_client {
                self.send_sync(chain, base, states);
                host.cancel(chain.id, chain.fork_id.clone());
            }
        }
        if chain.server_state != St::NOT_FINISHED {
            if !chain.requires_client || chain.client_state != St::NOT_FINISHED {
                self.finish(book, host, chain);
                return chain.forks.is_empty();
            }
        } else if chain.client_state != St::NOT_FINISHED && !host.waiting_for_client() {
            if chain.waiting_server == 0 {
                chain.waiting_server = self.now;
            }
            if (self.now - chain.waiting_server) / 1_000_000 > host.timeout_ms() {
                Self::cancel_chains(chain, host);
            }
        }
        false
    }

    /// A chain that is over: the operation it was on is told it failed,
    /// and a client chain's cooldown gets one more frame.
    fn finish(&mut self, book: &Book, host: &mut dyn Host, chain: &mut Chain) {
        let max = book.root(chain.root).map_or(0, |r| r.ops.len());
        if chain.counter < max
            && let Some(e) = chain.entry_pos(chain.op_index)
        {
            chain.entries[e].server.lock().unwrap().state = St::FAILED;
            if let Some(c) = &mut chain.entries[e].client {
                c.state = St::FAILED;
            }
            if let Some(Op::Run { inter, .. }) =
                book.root(chain.root).and_then(|r| r.ops.get(chain.counter))
            {
                Self::handle(book, host, chain, e, *inter, false);
            }
            chain.counter = max;
        }
        if !chain.completed {
            chain.completed = true;
            if let Some(root) = book.root(chain.initial_root) {
                let id = root
                    .cooldown
                    .as_ref()
                    .and_then(|c| c.cooldown_id.clone())
                    .unwrap_or_else(|| root.id.clone());
                if let Some(c) = self.cooldowns.get_mut(&id) {
                    c.tick(0.016666668);
                }
            }
        }
    }

    /// Tells the players around that a step started or ended.
    fn handle(book: &Book, host: &mut dyn Host, chain: &Chain, e: usize, inter: i32, first: bool) {
        let Some(x) = book.inter_at(inter) else {
            return;
        };
        let state = chain.entries[e].state();
        let mut play = |cancel: bool| {
            host.play(
                p::PlayInteractionFor {
                    entity_id: host.network_id(),
                    chain_id: chain.id,
                    forked_id: chain.fork_id.clone(),
                    operation_index: chain.op_index,
                    interaction_id: inter,
                    interacted_item_id: None,
                    interaction_type: chain.base_ty,
                    cancel,
                },
                x.view_distance,
                !chain.requires_client,
            )
        };
        if state != St::NOT_FINISHED {
            if first && state == St::FINISHED {
                play(false);
            }
            play(true);
        } else if first {
            play(false);
        }
    }

    /// Runs a chain's operations for one tick, collecting the states to
    /// send.
    fn run(
        &mut self,
        book: &Book,
        host: &mut dyn Host,
        chain: &mut Chain,
        top_first: Option<bool>,
        states: &mut Vec<Option<Data>>,
    ) -> Result<(), Cancelled> {
        let ops = |c: &Chain| book.root(c.root).map_or(0, |r| r.ops.len());
        let mut max = ops(chain);
        let mut current = chain.counter;
        let base = chain.op_index;
        let mut depth = chain.call_stack.len();
        chain.is_first_run = chain.first_run;
        chain.first_run = false;
        if chain.is_first_run {
            match top_first {
                None => chain.time_shift = self.shift[chain.ty.0 as usize % TYPES],
                Some(first) => chain.is_first_run = first,
            }
        } else {
            chain.time_shift = 0.0;
        }
        loop {
            if current >= max {
                while depth > 0 && current >= max {
                    chain.pop_root();
                    depth = chain.call_stack.len();
                    current = chain.counter;
                    max = ops(chain);
                }
                if depth == 0 && current >= max {
                    break;
                }
            }
            states.push(self.server_tick(book, host, chain)?);
            if depth != chain.call_stack.len() {
                depth = chain.call_stack.len();
                max = ops(chain);
            } else if current == chain.counter {
                break;
            }
            chain.op_index += 1;
            current = chain.counter;
            if current >= max {
                while depth > 0 {
                    chain.pop_root();
                    depth = chain.call_stack.len();
                    current = chain.counter;
                    max = ops(chain);
                    if current < max || depth == 0 {
                        break;
                    }
                }
                if depth == 0 && current >= max {
                    break;
                }
            }
        }
        chain.update_server_state(book);
        // A client's runner tells its states as a client does.
        if chain.requires_client || self.act_as_client {
            self.send_sync(chain, base, std::mem::take(states));
        }
        Ok(())
    }

    /// One operation of a chain, for the entry at its operation index.
    fn server_tick(
        &mut self,
        book: &Book,
        host: &mut dyn Host,
        chain: &mut Chain,
    ) -> Result<Option<Data>, Cancelled> {
        let op = book
            .root(chain.root)
            .and_then(|r| r.ops.get(chain.counter))
            .cloned()
            .unwrap_or(Op::Jump(u32::MAX));
        let index = chain.op_index;
        let e = chain.entry_or_new(index);
        let mut ret = None;
        let mut wrong = std::mem::take(&mut chain.entries[e].desynced);
        if chain.entries[e].client.is_none() {
            let d = chain.take_sync(index);
            wrong |= !chain.entries[e].set_client(d);
        }
        if wrong {
            ret = Some(chain.entries[e].server.clone());
            chain.flag_desync();
            chain.clear_sync(index);
        }
        // A projectile's hit chain the server started runs each step as
        // its type says, never waiting for the client where the type
        // does not.
        let own = chain.id < 0 && chain.ctx.proxy.is_some();
        let wait = match &op {
            Op::Run { inter, .. } => book
                .inter_at(*inter)
                .map_or(W::NONE, |x| if own { x.wait } else { Self::waits(x) }),
            Op::Jump(_) => W::NONE,
        };
        // A chain no client runs (a creature's) never waits for one.
        if wait == W::CLIENT && chain.requires_client && chain.entries[e].client.is_none() {
            if host.waiting_for_client() {
                return Ok(None);
            }
            let entry = &mut chain.entries[e];
            if entry.waiting_sync == 0 {
                entry.waiting_sync = self.now;
            }
            if (self.now - entry.waiting_sync) / 1_000_000 > host.timeout_ms() {
                chain.server_state = St::FAILED;
                chain.client_state = St::FAILED;
                Self::cancel_chains(chain, host);
                return Ok(None);
            }
            if std::mem::take(&mut entry.send_initial) || wrong {
                ret = Some(entry.server.clone());
            }
            return Ok(ret);
        }
        let before = {
            let mut s = chain.entries[e].server.lock().unwrap().clone();
            s.progress = s.progress.trunc();
            s
        };
        let mut time = chain.entries[e].time(self.now);
        let mut first = false;
        if chain.entries[e].timestamp == 0 {
            time = chain.time_shift;
            chain.entries[e].timestamp = self.now - (time * 1.0e9) as i64;
            first = true;
        }
        match &op {
            Op::Jump(to) => {
                chain.counter = *to as usize;
                chain.entries[e].server.lock().unwrap().state = St::FINISHED;
            }
            Op::Run { inter, labels } => {
                self.tick_op(book, host, chain, e, *inter, labels, first, time)?;
            }
        }
        let after = {
            let mut s = chain.entries[e].server.lock().unwrap().clone();
            s.progress = s.progress.trunc();
            s
        };
        if first || before != after {
            ret = Some(chain.entries[e].server.clone());
        }
        if let Op::Run { inter, .. } = &op {
            Self::handle(book, host, chain, e, *inter, first);
        }
        Self::remove_if_finished(chain, e, self.now, host);
        Ok(ret)
    }

    /// Where an operation waits for data. A type the server does not run
    /// follows the client, so it waits for it unless the client is the one
    /// waiting.
    fn waits(x: &Inter) -> W {
        match (&x.kind, x.wait) {
            (Kind::Other { .. }, W::SERVER) => W::SERVER,
            (Kind::Other { .. }, _) => W::CLIENT,
            (_, w) => w,
        }
    }
}

impl Manager {
    fn set_shift(&mut self, chain: &mut Chain, shift: f32) {
        chain.time_shift = shift;
        if chain.fork_id.is_none() {
            let t = chain.ty.0 as usize % TYPES;
            self.shift[t] = shift;
            self.shift_dirty[t] = true;
            self.shifts_dirty = true;
        }
    }

    /// Enters another root: the chain continues there and comes back after
    /// this operation.
    fn execute(chain: &mut Chain, e: usize, root: i32) {
        chain.entries[e]
            .server
            .lock()
            .unwrap()
            .entered_root_interaction = root;
        chain.call_stack.push((chain.root, chain.counter));
        chain.counter = 0;
        chain.root = root;
    }

    /// A step forks a chain of its own.
    #[allow(clippy::too_many_arguments)]
    fn fork(
        chain: &mut Chain,
        e: usize,
        ty: IT,
        mut ctx: Ctx,
        root: i32,
        predicted: bool,
        data: Option<p::InteractionChainData>,
    ) -> (i32, i32) {
        let mut data = data.unwrap_or_else(|| chain.data.clone());
        // A chain without a target slot gets slot 0 the first time one
        // is asked for.
        let slot = match ctx.target_slot {
            Some(s) => s,
            None => *chain.ctx.target_slot.get_or_insert(0),
        };
        ctx.target_slot = Some(slot);
        data.target_slot = slot;
        if let Some(t) = ctx.target_entity {
            data.entity_id = t;
        }
        if let Some(h) = ctx.hit_location {
            data.hit_location = Some(h.map(|v| v as f32));
        }
        if let Some(h) = &ctx.hit_detail {
            data.hit_detail = Some(h.clone());
        }
        if let Some((x, y, z)) = ctx.target_raw {
            data.block_position = Some(p::BlockPosition { x, y, z });
        }
        let (fork_id, key) = chain.next_fork_id(e);
        let mut f = Chain::new(ty, ctx, data, root);
        // A creature's forks run without a client too, and so do those of
        // a chain run as a client.
        if !chain.requires_client && (chain.ctx.role.is_some() || chain.acting) {
            f.requires_client = false;
        }
        f.acting = chain.acting;
        f.fork_id = Some(fork_id);
        f.base_fork = Some(key);
        f.id = chain.id;
        f.base_ty = chain.base_ty;
        f.predicted = predicted;
        f.skip_on_click = chain.skip_on_click;
        f.time_shift = chain.time_shift;
        if let Some(t) = chain.temp.remove(&key) {
            f.client_state = t.client_state.unwrap_or(St::NOT_FINISHED);
            f.temp_sync.extend(t.sync);
            f.temp.extend(t.forks);
        }
        chain.new_forks.push(key);
        chain.forks.push((key, f));
        key
    }

    /// One tick of an interaction, with what every type shares around its
    /// own logic.
    #[allow(clippy::too_many_arguments)]
    fn tick_op(
        &mut self,
        book: &Book,
        host: &mut dyn Host,
        chain: &mut Chain,
        e: usize,
        inter: i32,
        labels: &[u32],
        first: bool,
        time: f32,
    ) -> Result<(), Cancelled> {
        let Some(x) = book.inter_at(inter) else {
            chain.entries[e].server.lock().unwrap().state = St::FINISHED;
            chain.counter += 1;
            return Ok(());
        };
        let mode = if host.creative() {
            p::GameMode::CREATIVE
        } else {
            p::GameMode::ADVENTURE
        };
        chain.skip_on_click |= book.root(chain.root).is_some_and(|r| {
            r.settings
                .iter()
                .any(|s| s.0 == mode && s.1.allow_skip_chain_on_click)
        });
        let (counter, depth) = (chain.counter, chain.call_stack.len());
        // The held item must still be the one the chain started with.
        let active = if chain.ty != IT::EQUIPPED && chain.ctx.section != -11 {
            host.active_slot(chain.ctx.section)
        } else {
            chain.ctx.slot
        };
        let same_item = x.item_change == p::InteractionItemChangeBehavior::IGNORE
            || ((chain.ty == IT::EQUIPPED || active == chain.ctx.slot)
                && (chain.ctx.slot == -1
                    || (chain.ctx.held.is_some()
                        && host.item_at(chain.ctx.section, chain.ctx.slot) == chain.ctx.held)
                    || (chain.ctx.held.is_none()
                        && host.item_at(chain.ctx.section, chain.ctx.slot).is_none())));
        let mut changed = false;
        let mut shift = None;
        {
            let mut s = chain.entries[e].server.lock().unwrap();
            if same_item {
                if !failed(s.state) {
                    if time < x.run_time {
                        s.state = St::NOT_FINISHED;
                    } else {
                        if x.run_time > 0.0 {
                            shift = Some(time - x.run_time);
                        }
                        s.state = St::FINISHED;
                    }
                    s.progress = time;
                }
            } else {
                s.state = match x.item_change {
                    p::InteractionItemChangeBehavior::FAIL => St::FAILED,
                    p::InteractionItemChangeBehavior::FINISH => St::FINISHED,
                    _ => St::ITEM_CHANGED,
                };
                s.progress = time;
                changed = s.state == St::ITEM_CHANGED;
            }
        }
        if shift.is_some() {
            chain.entries[e].shift = shift;
        }
        if !changed {
            self.tick0(book, host, chain, e, x, labels, first, time);
        }
        let state = {
            let mut s = chain.entries[e].server.lock().unwrap();
            if !chain.is_first_run
                && s.state == St::NOT_FINISHED
                && (chain.skip_on_click || x.skip_on_click.contains(&mode))
                && chain.entries[e]
                    .client
                    .as_ref()
                    .is_some_and(|c| c.state == St::SKIP)
            {
                s.state = St::SKIP;
                s.progress = time;
            }
            s.state
        };
        match state {
            St::FAILED | St::FINISHED | St::SKIP => {
                if let Some(shift) = chain.entries[e].shift {
                    self.set_shift(chain, shift);
                }
                if chain.counter == counter && chain.call_stack.len() == depth {
                    chain.counter += 1;
                }
                Ok(())
            }
            St::ITEM_CHANGED => Err(Cancelled(state)),
            _ => Ok(()),
        }
    }

    /// What an interaction type does in a tick.
    #[allow(clippy::too_many_arguments)]
    fn tick0(
        &mut self,
        book: &Book,
        host: &mut dyn Host,
        chain: &mut Chain,
        e: usize,
        x: &Inter,
        labels: &[u32],
        first: bool,
        time: f32,
    ) {
        let set = |chain: &Chain, s: St| chain.entries[e].server.lock().unwrap().state = s;
        let state = |chain: &Chain| chain.entries[e].state();
        // The end every plain type shares: a failed step goes to its
        // failed branch.
        let tail = |chain: &mut Chain| {
            if chain.entries[e].state() == St::FAILED
                && let Some(l) = labels.first()
            {
                chain.counter = *l as usize;
            }
        };
        let client = chain.entries[e].client.clone();
        match &x.kind {
            Kind::Simple | Kind::Serial(_) => tail(chain),
            Kind::Condition { mode, states } => {
                let m = host.movement();
                let now = [
                    m.jumping,
                    m.swimming,
                    m.crouching,
                    m.running,
                    m.flying,
                    m.gliding,
                ];
                let mode_ok = mode.is_none_or(|g| (g == p::GameMode::CREATIVE) == host.creative());
                let ok = mode_ok
                    && states
                        .iter()
                        .zip(now)
                        .all(|(want, is)| want.is_none_or(|w| w == is));
                set(chain, if ok { St::FINISHED } else { St::FAILED });
                tail(chain);
            }
            Kind::Parallel(roots) => {
                if let Some(&r) = roots.first() {
                    Self::execute(chain, e, r);
                }
                for &r in roots.iter().skip(1) {
                    Self::fork(chain, e, chain.ty, chain.ctx.clone(), r, true, None);
                }
                set(chain, St::FINISHED);
            }
            Kind::Repeat { fork, repeat } => {
                if first && *repeat != -1 {
                    chain.entries[e].repeats = *repeat;
                }
                if let Some(key) = chain.entries[e].fork {
                    let s = chain
                        .forks
                        .iter()
                        .find(|f| f.0 == key)
                        .map_or(St::FINISHED, |f| f.1.server_state);
                    match s {
                        St::NOT_FINISHED => return set(chain, St::NOT_FINISHED),
                        St::FINISHED => {
                            if *repeat != -1 && chain.entries[e].repeats <= 0 {
                                set(chain, St::FINISHED);
                                return tail(chain);
                            }
                            set(chain, St::NOT_FINISHED);
                        }
                        St::FAILED => {
                            set(chain, St::FAILED);
                            return tail(chain);
                        }
                        _ => {}
                    }
                }
                let key = Self::fork(chain, e, chain.ty, chain.ctx.clone(), *fork, true, None);
                chain.entries[e].fork = Some(key);
                set(chain, St::NOT_FINISHED);
                if *repeat != -1 {
                    chain.entries[e].repeats -= 1;
                }
            }
            Kind::Replace { var, default } => {
                if failed(state(chain)) || !first {
                    return;
                }
                // A creature's role variables (inline roots named after
                // the role), else the item's, else the default.
                let next = match &chain.ctx.role {
                    Some(role) => book.root_named(&format!("*{role}_{var}")),
                    None => chain
                        .ctx
                        .original
                        .as_ref()
                        .and_then(|k| book.items.get(k))
                        .and_then(|i| i.vars.get(var))
                        .copied(),
                }
                .or((*default != NONE).then_some(*default));
                match next {
                    Some(r) => {
                        set(chain, St::FINISHED);
                        Self::execute(chain, e, r);
                    }
                    None => set(chain, St::FAILED),
                }
            }
            Kind::UseBlock
            | Kind::PickBlock
            | Kind::BreakBlock { .. }
            | Kind::Door { .. }
            | Kind::ChangeState { .. }
            | Kind::ChangeBlock { .. }
            | Kind::BlockCondition(_)
            | Kind::HarvestCrop { .. } => {
                if first {
                    self.block_step(book, host, chain, e, x, &client);
                    tail(chain);
                }
                if matches!(x.kind, Kind::BreakBlock { .. })
                    && let Some(t) = chain.ctx.target_block
                    && let Some((id, rot)) = host.cell(t)
                {
                    let mut s = chain.entries[e].server.lock().unwrap();
                    s.block_position = Some(p::BlockPosition {
                        x: t.0,
                        y: t.1,
                        z: t.2,
                    });
                    s.placed_block_id = id;
                    s.block_rotation = Some(rot);
                }
            }
            Kind::Charging { next, forks, .. } => {
                let Some(c) = client else {
                    // A client's click: let go (at once, or when the
                    // button is), the charge as far as it got.
                    if self.act_as_client && self.holding {
                        set(chain, St::NOT_FINISHED);
                    } else if self.act_as_client {
                        chain.entries[e].server.lock().unwrap().charge_value = time;
                        set(chain, St::FINISHED);
                        let reached = next.iter().rposition(|k| time >= k.0);
                        if let Some(l) = reached.and_then(|n| labels.get(n)) {
                            chain.counter = *l as usize;
                        }
                    }
                    return;
                };
                if c.state == St::FAILED && !labels.is_empty() {
                    set(chain, St::FAILED);
                    if let Some(l) = labels.get(next.len()) {
                        chain.counter = *l as usize;
                    }
                    return;
                }
                if let Some(wanted) = c.fork_counts.as_ref().filter(|_| !forks.is_empty()) {
                    let mut running = chain.entries[e].fork.filter(|k| {
                        chain
                            .forks
                            .iter()
                            .any(|f| f.0 == *k && f.1.server_state == St::NOT_FINISHED)
                    });
                    let mut matches = true;
                    for &(ty, want) in wanted {
                        let mut made = chain.entries[e]
                            .counts
                            .iter()
                            .find(|x| x.0 == ty)
                            .map_or(0, |x| x.1);
                        if running.is_none()
                            && made < want
                            && let Some(root) = forks.iter().find(|f| f.0 == ty).map(|f| f.1)
                        {
                            let key = Self::fork(chain, e, ty, chain.ctx.clone(), root, true, None);
                            running = Some(key);
                            chain.entries[e].fork = Some(key);
                            made += 1;
                            chain.entries[e].counts.retain(|x| x.0 != ty);
                            chain.entries[e].counts.push((ty, made));
                        }
                        matches &= made == want;
                    }
                    if !matches {
                        return set(chain, St::NOT_FINISHED);
                    }
                }
                if c.charge_value == -1.0 {
                    set(chain, St::NOT_FINISHED);
                } else {
                    set(chain, St::FINISHED);
                    if c.charge_value != -2.0 {
                        // The longest charge time reached.
                        let reached = next.iter().rposition(|k| c.charge_value >= k.0);
                        if let Some(l) = reached.and_then(|n| labels.get(n)) {
                            chain.counter = *l as usize;
                        }
                    }
                }
            }
            Kind::ModifyInventory(m) => {
                if first {
                    if !host.modify_inventory(m, &mut chain.ctx) {
                        set(chain, St::FAILED);
                    }
                    tail(chain);
                }
            }
            Kind::ChangeStat {
                stats,
                percent,
                behaviour,
                user,
                ability_cost,
            } => {
                if first {
                    if *user && !*ability_cost {
                        host.change_stats(stats, *percent, *behaviour);
                    }
                    tail(chain);
                }
            }
            Kind::StatsCondition {
                costs,
                less_than,
                lenient,
                percent,
                ability_cost,
            } => {
                if first {
                    let afford = *ability_cost
                        || costs.iter().all(|&(i, cost)| {
                            let Some((value, min, max)) = host.stat(i) else {
                                return false;
                            };
                            let v = if *percent {
                                if max > min {
                                    (value - min) / (max - min) * 100.0
                                } else {
                                    0.0
                                }
                            } else {
                                value
                            };
                            if *less_than {
                                v < cost
                            } else {
                                v >= cost || (*lenient && v > 0.0 && min < 0.0)
                            }
                        });
                    if !afford {
                        set(chain, St::FAILED);
                    }
                    tail(chain);
                }
            }
            Kind::ApplyEffect {
                effect,
                duration,
                user,
            } => {
                if first {
                    let duration = (*duration > 0.0).then_some(*duration);
                    if *user {
                        host.apply_effect(None, *effect, duration);
                    } else if let Some(t) = chain.ctx.target_entity {
                        host.apply_effect(Some(t), *effect, duration);
                    }
                    tail(chain);
                }
            }
            Kind::EffectCondition { effects, all, user } => {
                if first {
                    let on = if *user {
                        Some(None)
                    } else {
                        chain.ctx.target_entity.map(Some)
                    };
                    if let Some(on) = on
                        && effects.iter().any(|&i| host.has_effect(on, i) != *all)
                    {
                        set(chain, St::FAILED);
                    }
                    tail(chain);
                }
            }
            Kind::ClearEffect { effect, user } => {
                if first {
                    if *user {
                        host.clear_effect(None, *effect);
                    } else if let Some(t) = chain.ctx.target_entity {
                        host.clear_effect(Some(t), *effect);
                    }
                    tail(chain);
                }
            }
            Kind::ChangeActiveSlot(target) => {
                if !first {
                    return set(chain, St::FINISHED);
                }
                let slot = if *target == NONE {
                    chain.ctx.target_slot.unwrap_or(0)
                } else {
                    if host.active_slot(-1) == *target {
                        return set(chain, St::FINISHED);
                    }
                    chain.ctx.target_slot = Some(*target);
                    *target
                };
                host.change_hotbar_slot(slot);
                let moved = chain.ctx.moved.take();
                if let Some(m) = &moved {
                    host.move_item(m);
                }
                // The item now held runs its swap-to interactions.
                let held = host.item_at(-1, slot);
                if let Some(root) = book.held_root(held.as_deref(), IT::SWAP_TO) {
                    let ctx = Ctx {
                        section: -1,
                        slot,
                        original: held.clone(),
                        held,
                        target_slot: (*target != NONE).then_some(slot),
                        ..Default::default()
                    };
                    Self::fork(chain, e, IT::SWAP_TO, ctx, root, moved.is_none(), None);
                }
                set(chain, St::FINISHED);
            }
            Kind::FirstClick { .. } => {
                // The client's verdict: failed (to the held branch) or
                // finished (the click branch).
                if client.as_ref().is_some_and(|c| c.state == St::FAILED) && !labels.is_empty() {
                    set(chain, St::FAILED);
                    tail(chain);
                } else if client.is_some() || !chain.requires_client {
                    set(chain, St::FINISHED);
                }
            }
            Kind::ApplyForce(_, push) => {
                // A creature has no client: the server pushes it and makes
                // the client's checks (spec 18).
                let own = !chain.requires_client && client.is_none();
                if own && push.pushing(first, time) {
                    push.apply(host);
                    return set(chain, St::NOT_FINISHED);
                }
                // Not finished on its first run; then the way the client
                // says the push ended picks the branch.
                if first {
                    return set(chain, St::NOT_FINISHED);
                }
                let label = if own {
                    match push.check(host, time, x.run_time) {
                        Some(l) => l,
                        None => return set(chain, St::NOT_FINISHED),
                    }
                } else {
                    match client.as_ref().map(|c| c.apply_force_state) {
                        Some(p::ApplyForceState::TIMER) => 0,
                        Some(p::ApplyForceState::GROUND) => 1,
                        Some(p::ApplyForceState::COLLISION) => 2,
                        _ => return set(chain, St::NOT_FINISHED),
                    }
                };
                set(chain, St::FINISHED);
                if let Some(l) = labels.get(label) {
                    chain.counter = *l as usize;
                }
            }
            Kind::SetCooldown { cooldown, trigger } => {
                if first {
                    self.set_cooldown(book, chain, cooldown.as_ref(), *trigger);
                    tail(chain);
                }
            }
            Kind::CooldownCondition(id) => {
                if first {
                    if self.cooldowns.get(id).is_some_and(Cooldown::running) {
                        set(chain, St::FAILED);
                    }
                    tail(chain);
                }
            }
            Kind::IncrementCooldown {
                id,
                time,
                charge,
                charge_time,
                interrupt,
            } => {
                if first {
                    // Without an id: the current root's cooldown id.
                    let id = id.clone().filter(|i| !i.is_empty()).or_else(|| {
                        book.root(chain.root)
                            .and_then(|r| r.cooldown.as_ref())
                            .and_then(|c| c.cooldown_id.clone())
                    });
                    if let Some(c) = id.and_then(|i| self.cooldowns.get_mut(&i)) {
                        if *time != 0.0 {
                            c.remaining = (c.remaining + time).clamp(0.0, c.max);
                        }
                        if *charge != 0 {
                            c.count = (c.count as i64 + *charge as i64)
                                .clamp(0, c.charges.len() as i64)
                                as usize;
                            if *interrupt {
                                c.timer = 0.0;
                            }
                        }
                        if *charge_time != 0.0 && !c.full() && c.charges.len() > 1 {
                            let most = c.charges[c.count];
                            c.timer = (c.timer + charge_time).clamp(0.0, most);
                        }
                    }
                    set(chain, St::FINISHED);
                    tail(chain);
                }
            }
            Kind::UseEntity => {
                if first {
                    // No entity gives a root of its own yet.
                    set(chain, St::FAILED);
                    tail(chain);
                }
            }
            Kind::PlaceModeSelect(branches) => {
                let mut i = host.place_mode();
                if i >= 6 || branches[i] == NONE {
                    i = 0;
                }
                if let Some(l) = labels.get(i) {
                    chain.counter = *l as usize;
                }
                let mut s = chain.entries[e].server.lock().unwrap();
                s.next_label = i as i32;
                s.state = St::FINISHED;
            }
            Kind::DragPlace {
                fork,
                per_tick,
                per_gesture,
            } => {
                let Some(c) = client else { return };
                if first {
                    chain.entries[e].forked = 0;
                }
                let mut made = chain.entries[e].forked;
                let wanted = c
                    .fork_counts
                    .iter()
                    .flatten()
                    .find(|f| f.0 == chain.ty)
                    .map_or(0, |f| f.1);
                if wanted > *per_gesture || wanted < made {
                    set(chain, St::FAILED);
                    return tail(chain);
                }
                for _ in 0..(wanted - made).min(*per_tick) {
                    Self::fork(chain, e, chain.ty, chain.ctx.clone(), *fork, true, None);
                    made += 1;
                }
                chain.entries[e].forked = made;
                if made >= wanted && c.state != St::NOT_FINISHED {
                    set(chain, c.state);
                    tail(chain);
                } else {
                    set(chain, St::NOT_FINISHED);
                }
            }
            Kind::PlaceBlock {
                block,
                remove_item,
                quick_replace,
                quick_retype,
                no_physics,
            } => {
                let Some(c) = client else { return };
                if !first {
                    return set(chain, c.state);
                }
                if let (Some(pos), Some(rot)) = (&c.block_position, &c.block_rotation) {
                    let at = (pos.x, pos.y, pos.z);
                    if host.block(at).is_none() || !host.in_reach(chain.ctx.held.as_deref(), at) {
                        return set(chain, St::FAILED);
                    }
                    let r = PlaceRequest {
                        pos: at,
                        rotation: rot.clone(),
                        face: c.block_face,
                        client_block: c.placed_block_id,
                        block: *block,
                        remove_item: *remove_item,
                        quick_replace: *quick_replace,
                        quick_retype: *quick_retype,
                        no_physics: *no_physics,
                        slot: chain.ctx.slot,
                    };
                    match host.place(&r) {
                        None => return set(chain, St::FAILED),
                        Some(used_up) => {
                            if used_up {
                                chain.ctx.held = None;
                            }
                        }
                    }
                    if let Some((id, rot)) = host.cell(at) {
                        let mut s = chain.entries[e].server.lock().unwrap();
                        s.block_position = Some(pos.clone());
                        s.placed_block_id = id;
                        s.block_rotation = Some(rot);
                    }
                }
                tail(chain);
            }
            Kind::Chaining {
                next,
                flags,
                allowance,
                key,
            } => {
                let Some(c) = client else {
                    // An entity without a client picks the branch after the
                    // one it took last, back to the first once the
                    // allowance has passed since a chaining step last ran.
                    if !self.act_as_client && !chain.requires_client {
                        if first && !next.is_empty() {
                            let since = if self.last_chaining == 0 {
                                0.0
                            } else {
                                (self.now - self.last_chaining) as f64 / 1e9
                            };
                            let mut i = self.chaining.get(key).copied().unwrap_or(0) + 1;
                            if i >= next.len() || (*allowance > 0.0 && since > *allowance as f64) {
                                i = 0;
                            }
                            self.chaining.insert(key.clone(), i);
                            self.last_chaining = self.now;
                            chain.entries[e].server.lock().unwrap().chaining_index = i as i32;
                            set(chain, St::FINISHED);
                            if let Some(l) = labels.get(i) {
                                chain.counter = *l as usize;
                            }
                        }
                        return;
                    }
                    // A client's first swing: the first branch.
                    if self.act_as_client && !next.is_empty() {
                        chain.entries[e].server.lock().unwrap().chaining_index = 0;
                        set(chain, St::FINISHED);
                        if let Some(l) = labels.first() {
                            chain.counter = *l as usize;
                        }
                    }
                    return;
                };
                if c.flag_index != -1 {
                    if c.flag_index >= 0 && (c.flag_index as usize) < flags.len() {
                        set(chain, St::FINISHED);
                        if let Some(l) = labels.get(next.len() + c.flag_index as usize) {
                            chain.counter = *l as usize;
                        }
                    } else {
                        set(chain, St::FAILED);
                    }
                } else if c.chaining_index == -1 {
                    set(chain, St::NOT_FINISHED);
                } else if c.chaining_index >= 0 && (c.chaining_index as usize) < next.len() {
                    set(chain, St::FINISHED);
                    if let Some(l) = labels.get(c.chaining_index as usize) {
                        chain.counter = *l as usize;
                    }
                } else {
                    set(chain, St::FAILED);
                }
            }
            Kind::Select { own, .. } if !chain.requires_client && host.scene().is_some() => {
                self.own_select(host, chain, e, x, own, labels, first, time);
            }
            Kind::Select {
                fail_on,
                hit_entity,
                hit_block,
                own,
            } => {
                // The entities the client's selector hit (as it tells them)
                // fork chains of their own; blocks: not yet.
                if first {
                    chain.entries[e].select = Some(Box::default());
                }
                if *hit_entity && let Some(c) = &client {
                    self.client_hits(host, chain, e, own, c);
                }
                let labelled = !labels.is_empty();
                let fails = |on: p::FailOnType| *fail_on == on || *fail_on == p::FailOnType::EITHER;
                let none_hit = chain.entries[e]
                    .select
                    .as_ref()
                    .is_none_or(|r| r.entities.is_empty());
                if *hit_entity
                    && labelled
                    && none_hit
                    && state(chain) == St::FINISHED
                    && fails(p::FailOnType::ENTITY)
                {
                    set(chain, St::FAILED);
                }
                if *hit_block
                    && labelled
                    && state(chain) == St::FINISHED
                    && fails(p::FailOnType::BLOCK)
                {
                    set(chain, St::FAILED);
                }
                if state(chain) != St::FAILED
                    && let Some(c) = &client
                {
                    set(chain, c.state);
                }
                tail(chain);
            }
            // A client wielding (a guard): held as long as the button is,
            // then its first branch.
            Kind::Other {
                branches: Branches::Charged(keys, _),
                ..
            } if self.act_as_client && client.is_none() && x.ty == "Wielding" => {
                if self.holding {
                    let mut s = chain.entries[e].server.lock().unwrap();
                    s.state = St::NOT_FINISHED;
                    s.progress = time;
                } else {
                    {
                        let mut s = chain.entries[e].server.lock().unwrap();
                        s.state = St::FINISHED;
                        s.charge_value = time;
                    }
                    if !keys.is_empty()
                        && let Some(l) = labels.first()
                    {
                        chain.counter = *l as usize;
                    }
                }
            }
            Kind::Other { .. } => {
                if first
                    && !self.act_as_client
                    && x.remove_user == Some(true)
                    && let Some(id) = chain.ctx.proxy
                {
                    host.remove_entity(id);
                }
                if first && let Some(l) = &x.launch {
                    if self.act_as_client {
                        if x.ty == "Projectile"
                            && let Some(c) = host.client_launch(l)
                        {
                            let mut s = chain.entries[e].server.lock().unwrap();
                            s.attacker_pos = Some(c.at);
                            s.attacker_rot = Some(c.look);
                            s.generated_uuid = c.id;
                        }
                    } else {
                        host.launch(l, &chain.ctx, client.as_ref());
                    }
                }
                self.follow(book, host, chain, e, x, labels, first, time, client)
            }
        }
    }

    /// A client's select step: each entity the client says it hit, the
    /// first time it names it, forks a chain aimed at it (the step's hit
    /// root, or the last of its rules that matches; none when the target
    /// cannot be hurt), at the hit location it gives, with where it saw
    /// both entities.
    fn client_hits(
        &mut self,
        host: &mut dyn Host,
        chain: &mut Chain,
        e: usize,
        own: &OwnSelect,
        c: &p::InteractionSyncData,
    ) {
        let Some(list) = &c.hit_entities else {
            return;
        };
        let me = host.network_id();
        let mut run = chain.entries[e].select.take().unwrap_or_default();
        let mut found = Vec::new();
        for h in list {
            let Some(b) = host.body(h.network_id) else {
                continue;
            };
            if b.id == me || !run.entities.insert(b.id) {
                continue;
            }
            let mut root = own.entity_root;
            if root != NONE && b.untouchable(me) {
                root = NONE;
            }
            for (next, matchers) in &own.rules {
                let all = matchers.iter().all(|(t, invert)| {
                    let m = match *t {
                        p::EntityMatcherType::VULNERABLE_MATCHER => !b.invulnerable,
                        p::EntityMatcherType::PLAYER => b.player,
                        _ => false,
                    };
                    m != *invert
                });
                if all {
                    root = *next;
                }
            }
            if root != NONE {
                found.push((b.id, h, root));
            }
        }
        chain.entries[e].select = Some(run);
        sample(&mut found, own.max_targets);
        let pos = |p: &Option<p::Position>| p.as_ref().map(|p| [p.x, p.y, p.z]);
        for (id, h, root) in found {
            let mut ctx = chain.ctx.clone();
            ctx.target_entity = Some(id);
            ctx.hit_location = h.hit_location.map(|v| v.map(f64::from));
            ctx.target_block = None;
            ctx.target_raw = None;
            ctx.seen = pos(&c.attacker_pos).zip(pos(&h.position));
            ctx.hits = chain.entries[e].select.as_ref().map(|r| r.hits.clone());
            let fresh = p::InteractionChainData {
                entity_id: -1,
                target_slot: NONE,
                ..Default::default()
            };
            Self::fork(chain, e, chain.ty, ctx, root, false, Some(fresh));
        }
    }

    /// A select step of an entity without a client: its volume moves on
    /// and each entity and block it finds for the first time forks a chain
    /// aimed at it.
    #[allow(clippy::too_many_arguments)]
    fn own_select(
        &mut self,
        host: &mut dyn Host,
        chain: &mut Chain,
        e: usize,
        x: &Inter,
        own: &OwnSelect,
        labels: &[u32],
        first: bool,
        time: f32,
    ) {
        let run_time = x.run_time;
        if first {
            chain.entries[e].select = Some(Box::default());
            // The volume starts with the step's clock.
            if time <= 0.0 && run_time > 0.0 {
                return;
            }
        }
        let Some(scene) = host.scene() else {
            return;
        };
        let mut run = chain.entries[e].select.take().unwrap_or_default();
        run.sweep
            .tick(&own.shape, scene, time.min(run_time), run_time);
        let me = scene.pose().id;
        let check_entities = own.entity_root != NONE || !own.rules.is_empty();
        let mut on_entities = Vec::new();
        if check_entities {
            // Never the attacker; a creature owns itself, so its owner is
            // the attacker too.
            let owner = me;
            let keep =
                |b: &crate::hitzone::Body| b.id != me && !(own.ignore_owner && b.id == owner);
            for (b, at) in run.sweep.entities(&own.shape, scene, &keep) {
                if !run.entities.insert(b.id) {
                    continue;
                }
                let mut root = own.entity_root;
                if root != NONE && b.untouchable(me) {
                    root = NONE;
                }
                for (next, matchers) in &own.rules {
                    let all = matchers.iter().all(|(t, invert)| {
                        let m = match *t {
                            p::EntityMatcherType::VULNERABLE_MATCHER => !b.invulnerable,
                            p::EntityMatcherType::PLAYER => b.player,
                            _ => false,
                        };
                        m != *invert
                    });
                    if all {
                        root = *next;
                    }
                }
                if root != NONE {
                    on_entities.push((b.id, at, root));
                }
            }
        }
        let mut on_blocks = Vec::new();
        if own.block_root != NONE {
            for (raw, base) in run.sweep.blocks(&own.shape, scene) {
                if run.blocks.insert(base) {
                    on_blocks.push((raw, base));
                }
            }
        }
        let (no_entity, no_block) = (run.entities.is_empty(), run.blocks.is_empty());
        chain.entries[e].select = Some(run);
        sample(&mut on_entities, own.max_targets);
        sample(&mut on_blocks, own.max_targets);
        let fresh = || p::InteractionChainData {
            entity_id: -1,
            target_slot: NONE,
            ..Default::default()
        };
        // What a client tells of its hits: the entities, where each was
        // hit and stood, and where the attacker stood.
        if !on_entities.is_empty() {
            let pose = scene.pose();
            let mut s = chain.entries[e].server.lock().unwrap();
            s.attacker_pos = Some(p::Position {
                x: pose.at[0],
                y: pose.at[1],
                z: pose.at[2],
            });
            s.attacker_rot = Some(p::Direction {
                yaw: pose.yaw,
                pitch: pose.pitch,
                roll: 0.0,
            });
            let list = s.hit_entities.get_or_insert_with(Vec::new);
            for (id, at, _) in &on_entities {
                let b = scene
                    .bodies_near(*at, 8.0)
                    .into_iter()
                    .find(|b| b.id == *id)
                    .unwrap_or_default();
                list.push(p::SelectedHitEntity {
                    network_id: *id,
                    hit_location: Some(at.map(|v| v as f32)),
                    position: Some(p::Position {
                        x: b.at[0],
                        y: b.at[1],
                        z: b.at[2],
                    }),
                    body_rotation: Some(p::Direction {
                        yaw: b.rotation[0],
                        pitch: b.rotation[1],
                        roll: b.rotation[2],
                    }),
                });
            }
        }
        let hits = chain.entries[e].select.as_ref().map(|r| r.hits.clone());
        for (id, at, root) in on_entities {
            let mut ctx = chain.ctx.clone();
            ctx.hits = hits.clone();
            ctx.target_entity = Some(id);
            ctx.hit_location = Some(at);
            ctx.target_block = None;
            ctx.target_raw = None;
            Self::fork(chain, e, chain.ty, ctx, root, false, Some(fresh()));
        }
        for (raw, base) in on_blocks {
            let mut ctx = chain.ctx.clone();
            ctx.target_block = Some((base[0], base[1], base[2]));
            ctx.target_raw = Some((raw[0], raw[1], raw[2]));
            ctx.target_entity = None;
            Self::fork(
                chain,
                e,
                chain.ty,
                ctx,
                own.block_root,
                false,
                Some(fresh()),
            );
        }
        let fails = |on: p::FailOnType| {
            let f = match x.kind {
                Kind::Select { fail_on, .. } => fail_on,
                _ => p::FailOnType::NEITHER,
            };
            f == on || f == p::FailOnType::EITHER
        };
        let finished = |c: &Chain| c.entries[e].state() == St::FINISHED;
        if check_entities
            && !labels.is_empty()
            && no_entity
            && finished(chain)
            && fails(p::FailOnType::ENTITY)
        {
            chain.entries[e].server.lock().unwrap().state = St::FAILED;
        }
        if own.block_root != NONE
            && !labels.is_empty()
            && no_block
            && finished(chain)
            && fails(p::FailOnType::BLOCK)
        {
            chain.entries[e].server.lock().unwrap().state = St::FAILED;
        }
        if chain.entries[e].state() == St::FAILED
            && let Some(l) = labels.first()
        {
            chain.counter = *l as usize;
        }
    }

    /// The part block types share: the target must be a block in reach.
    fn block_step(
        &mut self,
        book: &Book,
        host: &mut dyn Host,
        chain: &mut Chain,
        e: usize,
        x: &Inter,
        client: &Option<p::InteractionSyncData>,
    ) {
        let fail = |chain: &Chain| chain.entries[e].server.lock().unwrap().state = St::FAILED;
        if x.use_latest {
            let Some(b) = client.as_ref().and_then(|c| c.block_position.as_ref()) else {
                return fail(chain);
            };
            let raw = (b.x, b.y, b.z);
            chain.ctx.target_block = Some(host.base_of(raw));
            chain.ctx.target_raw = Some(raw);
        }
        let Some(target) = chain.ctx.target_block else {
            return fail(chain);
        };
        if !host.in_reach(chain.ctx.held.as_deref(), target) {
            tracing::debug!("chain {}: {target:?} out of reach", chain.id);
            return fail(chain);
        }
        let Some(block) = host.block(target).filter(|&b| b != 0 && b != 1) else {
            tracing::debug!("chain {}: no block at {target:?}", chain.id);
            return fail(chain);
        };
        match &x.kind {
            Kind::UseBlock => match book.block_root(block, chain.ty) {
                Some(root) if book.root(root).is_some() => {
                    chain.entries[e].server.lock().unwrap().state = St::FINISHED;
                    Self::execute(chain, e, root);
                }
                _ => fail(chain),
            },
            Kind::Door { horizontal } => {
                if !host.door(target, *horizontal) {
                    fail(chain);
                }
            }
            Kind::ChangeState { changes, placement } => {
                if !host.change_state(target, changes, *placement) {
                    fail(chain);
                }
            }
            Kind::ChangeBlock {
                changes,
                sound,
                not_broken,
            } => {
                if *not_broken && host.held_broken(&chain.ctx) {
                    return fail(chain);
                }
                match host.change_block(target, changes, *sound) {
                    Some((id, rot)) => {
                        let mut s = chain.entries[e].server.lock().unwrap();
                        s.block_position = Some(p::BlockPosition {
                            x: target.0,
                            y: target.1,
                            z: target.2,
                        });
                        s.placed_block_id = id;
                        s.block_rotation = Some(rot);
                    }
                    None => fail(chain),
                }
            }
            Kind::BlockCondition(matchers) => {
                let face = client.as_ref().map_or(p::BlockFace(0), |c| c.block_face);
                // A creative player placing in another mode than the
                // default one never matches.
                let ok = host.block_matches(target, matchers, face)
                    && !(host.creative() && host.place_mode() != 0);
                chain.entries[e].server.lock().unwrap().state =
                    if ok { St::FINISHED } else { St::FAILED };
            }
            Kind::HarvestCrop { not_broken } => {
                if (*not_broken && host.held_broken(&chain.ctx)) || !host.harvest_crop(target) {
                    fail(chain);
                }
            }
            Kind::BreakBlock {
                harvest,
                soft_only,
                tool,
                match_tool,
            } => {
                if !host.break_block(
                    target,
                    &chain.ctx,
                    *harvest,
                    *soft_only,
                    tool.as_deref(),
                    *match_tool,
                ) {
                    fail(chain);
                }
            }
            _ => {}
        }
    }

    /// A trigger or reset cooldown step: the cooldown it names (else the
    /// first root's, else the first root's id) takes a charge or starts
    /// over, with the step's time and charges when it gives them.
    fn set_cooldown(
        &mut self,
        book: &Book,
        chain: &Chain,
        given: Option<&p::InteractionCooldown>,
        trigger: bool,
    ) {
        let mut id = given.and_then(|c| c.cooldown_id.clone());
        let (mut time, mut charges, mut interrupt) = (0.35f32, vec![0.0f32], false);
        if id.is_none() {
            let root = book.root(chain.initial_root);
            if let Some(c) = root.and_then(|r| r.cooldown.as_ref()) {
                id = c.cooldown_id.clone();
                if c.cooldown > 0.0 {
                    time = c.cooldown;
                }
                interrupt |= c.interrupt_recharge;
                if let Some(t) = c.charge_times.as_ref().filter(|t| !t.is_empty()) {
                    charges = t.clone();
                }
            }
            if id.is_none() {
                id = root.map(|r| r.id.clone());
            }
        }
        let id = id.unwrap_or_default();
        if let Some(c) = self.cooldowns.get(&id) {
            time = c.max;
            charges = c.charges.clone();
            interrupt = c.interrupt;
        }
        if let Some(g) = given {
            if g.cooldown > 0.0 {
                time = g.cooldown;
            }
            if let Some(t) = g.charge_times.as_ref().filter(|t| !t.is_empty()) {
                charges = t.clone();
            }
            interrupt |= g.interrupt_recharge;
        }
        let c = self
            .cooldowns
            .entry(id)
            .or_insert_with(|| Cooldown::new(time, charges.clone(), interrupt));
        c.set_max(time);
        c.set_charges(charges);
        if trigger {
            c.deduct();
        } else {
            c.remaining = c.max;
            c.count = c.charges.len();
        }
    }

    /// A type the server does not run yet: the step takes the client's
    /// state and the chain goes where the client's went.
    #[allow(clippy::too_many_arguments)]
    fn follow(
        &mut self,
        book: &Book,
        host: &mut dyn Host,
        chain: &mut Chain,
        e: usize,
        x: &Inter,
        labels: &[u32],
        first: bool,
        time: f32,
        client: Option<p::InteractionSyncData>,
    ) {
        if let Kind::Other { block: true, .. } = &x.kind {
            // A block type: the target must be a block in reach; then the
            // step ends by its run time, taking the client's verdict when
            // the client already has one.
            if !first {
                return;
            }
            self.block_step(book, host, chain, e, x, &client);
            if chain.entries[e].state() != St::FAILED {
                if let Some(f) = &x.farm
                    && !host.farm(f, &chain.ctx)
                {
                    chain.entries[e].server.lock().unwrap().state = St::FAILED;
                }
                if !host.other(&x.ty, &chain.ctx) {
                    chain.entries[e].server.lock().unwrap().state = St::FAILED;
                }
                if let Some(c) = client.filter(|c| c.state != St::NOT_FINISHED) {
                    chain.entries[e].server.lock().unwrap().state = c.state;
                }
            }
            if chain.entries[e].state() == St::FAILED
                && let Some(l) = labels.first()
            {
                chain.counter = *l as usize;
            }
            return;
        }
        if first && let Some(d) = &x.damage {
            let branch = host.damage_entity(d, &chain.ctx);
            // Without a client the step picks its own branch: the failed
            // one when the target could not be hit, the blocked one when
            // the hit was blocked, else the next one.
            if !chain.requires_client || (chain.id < 0 && chain.ctx.proxy.is_some()) {
                chain.entries[e].branch = Some(branch);
                if branch == 0 {
                    chain.entries[e].server.lock().unwrap().state = St::FAILED;
                }
            }
        }
        if first && !host.other(&x.ty, &chain.ctx) {
            chain.entries[e].server.lock().unwrap().state = St::FAILED;
        }
        // Where the client waits for the server there is nothing to
        // follow.
        let Some(c) = client.filter(|_| x.wait != W::SERVER) else {
            // The client waits for the server here: the step ends by its
            // run time alone.
            let state = chain.entries[e].state();
            if state == St::FAILED
                && let Some(l) = labels.first()
            {
                chain.counter = *l as usize;
            } else if state == St::FINISHED
                && let Some(l) = chain.entries[e].branch.and_then(|b| labels.get(b))
            {
                chain.counter = *l as usize;
            }
            return;
        };
        // Forks the client made for this step.
        let index = chain.entries[e].index;
        let mut keys: Vec<(i32, i32)> = chain
            .temp
            .iter()
            .filter(|(k, t)| k.0 == index && t.root != NONE && book.root(t.root).is_some())
            .map(|(k, _)| *k)
            .collect();
        keys.sort();
        for k in keys {
            let made = chain.entries[e].server.lock().unwrap().total_forks;
            if k.1 != made {
                break;
            }
            let (root, data) = {
                let t = &chain.temp[&k];
                (t.root, t.data.clone())
            };
            Self::fork(chain, e, chain.ty, chain.ctx.clone(), root, true, data);
        }
        {
            let mut s = chain.entries[e].server.lock().unwrap();
            s.state = c.state;
            s.progress = time;
        }
        if c.state == St::NOT_FINISHED {
            return;
        }
        if c.entered_root_interaction != NONE && book.root(c.entered_root_interaction).is_some() {
            return Self::execute(chain, e, c.entered_root_interaction);
        }
        // Where the client went next: its state for the following step
        // names the operation.
        let next = chain
            .temp_sync
            .get((index + 1 - chain.temp_sync_offset).max(0) as usize)
            .and_then(|d| d.as_ref())
            .filter(|_| index + 1 >= chain.temp_sync_offset);
        match next {
            Some(n) if n.root_interaction == chain.root => {
                chain.counter = n.operation_counter.max(0) as usize
            }
            Some(_) => {}
            None if chain.client_state == St::NOT_FINISHED && !labels.is_empty() => {
                // Not known yet: wait for the client's next step.
                chain.entries[e].server.lock().unwrap().state = St::NOT_FINISHED;
            }
            None => {
                if c.state == St::FAILED
                    && let Some(l) = labels.first()
                {
                    chain.counter = *l as usize;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hitzone::{Aabb, Body, Cell, Pose, Scene, Shape};

    /// A creature (id 1) at the origin facing −z, and what its chains did.
    struct Creature {
        bodies: Vec<Body>,
        /// (tick, target) of each damage step.
        hits: Vec<(u32, Option<i32>, Option<[f64; 3]>)>,
        tick: u32,
    }

    impl Scene for Creature {
        fn pose(&self) -> Pose {
            Pose {
                id: 1,
                at: [0.5, 64.0, 0.5],
                eye: 0.6,
                yaw: 0.0,
                pitch: 0.0,
            }
        }
        fn bodies_near(&self, c: [f64; 3], range: f64) -> Vec<Body> {
            self.bodies
                .iter()
                .filter(|b| {
                    let d = [b.at[0] - c[0], b.at[1] - c[1], b.at[2] - c[2]];
                    d[0] * d[0] + d[1] * d[1] + d[2] * d[2] < range * range
                })
                .cloned()
                .collect()
        }
        fn bodies_in(&self, _min: [f64; 3], _max: [f64; 3]) -> Vec<Body> {
            Vec::new()
        }
        fn cell(&self, _x: i32, _y: i32, _z: i32) -> Option<Cell> {
            Some(Cell::default())
        }
        fn solid(&self, id: i32) -> Option<bool> {
            Some(id != 0)
        }
        fn hit_boxes(&self, _id: i32, _rot: i32) -> Option<Vec<Aabb>> {
            None
        }
    }

    impl Host for Creature {
        fn creative(&self) -> bool {
            false
        }
        fn active_slot(&self, _section: i32) -> i32 {
            0
        }
        fn item_at(&self, _section: i32, _slot: i32) -> Option<String> {
            None
        }
        fn movement(&self) -> p::MovementStates {
            p::MovementStates::default()
        }
        fn block(&self, _pos: Pos) -> Option<i32> {
            Some(0)
        }
        fn cell(&self, _pos: Pos) -> Option<(i32, p::BlockRotation)> {
            None
        }
        fn base_of(&self, pos: Pos) -> Pos {
            pos
        }
        fn in_reach(&self, _held: Option<&str>, _pos: Pos) -> bool {
            false
        }
        fn place(&mut self, _r: &PlaceRequest) -> Option<bool> {
            None
        }
        fn break_block(
            &mut self,
            _pos: Pos,
            _ctx: &Ctx,
            _harvest: bool,
            _soft_only: bool,
            _tool: Option<&str>,
            _match_tool: bool,
        ) -> bool {
            false
        }
        fn door(&mut self, _pos: Pos, _horizontal: bool) -> bool {
            false
        }
        fn damage_entity(&mut self, _damage: &serde_json::Value, ctx: &Ctx) -> usize {
            self.hits
                .push((self.tick, ctx.target_entity, ctx.hit_location));
            1
        }
        fn cancel(&mut self, _chain: i32, _fork: Option<p::ForkedChainId>) {}
        fn set_active_slot(&mut self, _section: i32, _slot: i32) {}
        fn change_hotbar_slot(&mut self, _slot: i32) {}
        fn modify_inventory(&mut self, _m: &p::ModifyInventoryInteraction, _ctx: &mut Ctx) -> bool {
            false
        }
        fn change_stats(&mut self, _s: &[(i32, f32)], _percent: bool, _b: p::ChangeStatBehaviour) {}
        fn apply_effect(&mut self, _on: Option<i32>, _effect: i32, _duration: Option<f32>) {}
        fn has_effect(&self, _on: Option<i32>, _effect: i32) -> bool {
            false
        }
        fn clear_effect(&mut self, _on: Option<i32>, _effect: i32) {}
        fn stat(&self, _index: i32) -> Option<(f32, f32, f32)> {
            None
        }
        fn move_item(&mut self, _m: &Move) {}
        fn scene(&self) -> Option<&dyn Scene> {
            Some(self)
        }
        fn play(&mut self, _p: p::PlayInteractionFor, _view_distance: f64, _owner_too: bool) {}
        fn network_id(&self) -> i32 {
            1
        }
        fn body(&self, id: i32) -> Option<Body> {
            self.bodies.iter().find(|b| b.id == id).cloned()
        }
    }

    fn inter(kind: Kind, run_time: f32) -> Option<Inter> {
        Some(Inter {
            ty: "Simple".into(),
            kind,
            wait: W::NONE,
            run_time,
            item_change: p::InteractionItemChangeBehavior::IGNORE,
            skip_on_click: Vec::new(),
            view_distance: 96.0,
            rules: None,
            tags: Vec::new(),
            next: NONE,
            failed: NONE,
            use_latest: false,
            damage: None,
            wield: None,
            remote: Some(false),
            launch: None,
            remove_user: None,
            farm: None,
        })
    }

    fn root(id: &str, ops: Vec<Op>) -> Option<Root> {
        Some(Root {
            id: id.into(),
            ops,
            cooldown: None,
            settings: Vec::new(),
            rules: Rules::default(),
            tags: Vec::new(),
            needs_remote: false,
        })
    }

    fn player(id: i32, at: [f64; 3]) -> Body {
        Body {
            id,
            at,
            hitbox: Some([-0.3, 0.0, -0.3, 0.3, 1.8, 0.3]),
            player: true,
            attackable: true,
            ..Default::default()
        }
    }

    /// A bite: 0.2 s of wind-up, the bite's arc over 0.167 s (forking the
    /// damage root on each entity found), then a pause; a miss with
    /// `fail_on` set takes the failed branch (a marker step).
    fn bite_book(fail_on: p::FailOnType) -> Book {
        let shape = Shape::from_asset(&serde_json::json!({
            "Id": "Horizontal", "Direction": "ToLeft", "TestLineOfSight": true,
            "ExtendTop": 0.5, "ExtendBottom": 0.5, "StartDistance": 0.5, "EndDistance": 2,
            "Length": 30, "RollOffset": 90, "YawStartOffset": -15
        }))
        .unwrap();
        let mut damage = inter(
            Kind::Other {
                branches: Branches::Plain,
                block: false,
            },
            0.0,
        )
        .unwrap();
        damage.ty = "DamageEntity".into();
        damage.damage = Some(serde_json::json!({"Calculator": {"BaseDamage": {"Physical": 5}}}));
        let mut miss = inter(
            Kind::Other {
                branches: Branches::Plain,
                block: false,
            },
            0.0,
        )
        .unwrap();
        miss.damage = Some(serde_json::json!({"miss": true}));
        let select = Kind::Select {
            fail_on,
            hit_entity: true,
            hit_block: false,
            own: Box::new(OwnSelect {
                shape,
                entity_root: 1,
                rules: Vec::new(),
                block_root: NONE,
                max_targets: 0,
                ignore_owner: true,
            }),
        };
        let labelled = fail_on != p::FailOnType::NEITHER;
        Book {
            inters: vec![
                inter(Kind::Simple, 0.2),
                inter(select, 0.167),
                inter(Kind::Simple, 0.167),
                Some(damage),
                Some(miss),
            ],
            roots: vec![
                root(
                    "Bite",
                    vec![
                        Op::Run {
                            inter: 0,
                            labels: Vec::new(),
                        },
                        Op::Run {
                            inter: 1,
                            labels: if labelled { vec![4] } else { Vec::new() },
                        },
                        Op::Run {
                            inter: 2,
                            labels: Vec::new(),
                        },
                        Op::Jump(5),
                        Op::Run {
                            inter: 4,
                            labels: Vec::new(),
                        },
                    ],
                ),
                root(
                    "Bite_Damage",
                    vec![Op::Run {
                        inter: 3,
                        labels: Vec::new(),
                    }],
                ),
            ],
            ..Default::default()
        }
    }

    fn run(book: &Book, host: &mut Creature) {
        let mut m = Manager::default();
        let ctx = Ctx {
            role: Some("Wolf".into()),
            ..Default::default()
        };
        let data = p::InteractionChainData {
            entity_id: -1,
            target_slot: NONE,
            ..Default::default()
        };
        m.start_local(IT::PRIMARY, ctx, 0, data);
        for t in 0..40 {
            host.tick = t;
            m.tick(book, host, 1.0 / 30.0);
        }
        assert!(!m.has_chains());
    }

    /// A trigger cooldown step starts its root's cooldown; a cooldown
    /// condition fails (to its failed branch, a marker) while it runs and
    /// passes once it is over.
    #[test]
    fn a_triggered_cooldown_fails_its_condition_until_it_is_over() {
        let mut marker = inter(
            Kind::Other {
                branches: Branches::Plain,
                block: false,
            },
            0.0,
        )
        .unwrap();
        marker.damage = Some(serde_json::json!({}));
        let book = Book {
            inters: vec![
                inter(
                    Kind::SetCooldown {
                        cooldown: None,
                        trigger: true,
                    },
                    0.0,
                ),
                inter(Kind::CooldownCondition("Cast".into()), 0.0),
                Some(marker),
            ],
            roots: vec![
                root(
                    "Cast",
                    vec![Op::Run {
                        inter: 0,
                        labels: Vec::new(),
                    }],
                ),
                root(
                    "Check",
                    vec![
                        Op::Run {
                            inter: 1,
                            labels: vec![2],
                        },
                        Op::Jump(3),
                        Op::Run {
                            inter: 2,
                            labels: Vec::new(),
                        },
                    ],
                ),
            ],
            ..Default::default()
        };
        let mut host = Creature {
            bodies: Vec::new(),
            hits: Vec::new(),
            tick: 0,
        };
        let mut m = Manager::default();
        let data = || p::InteractionChainData {
            entity_id: -1,
            target_slot: NONE,
            ..Default::default()
        };
        let start = |m: &mut Manager, root: i32, host: &mut Creature, ticks: u32| {
            m.start_local(IT::COLLISION_ENTER, Ctx::default(), root, data());
            for _ in 0..ticks {
                m.tick(&book, host, 1.0 / 30.0);
            }
        };
        start(&mut m, 0, &mut host, 2);
        assert!(m.cooldowns.get("Cast").is_some_and(Cooldown::running));
        start(&mut m, 1, &mut host, 2);
        assert_eq!(host.hits.len(), 1, "on cooldown: the failed branch");
        // 0.35 s (the default) later it is over.
        for _ in 0..12 {
            m.tick(&book, &mut host, 1.0 / 30.0);
        }
        start(&mut m, 1, &mut host, 2);
        assert_eq!(host.hits.len(), 1, "over: no failed branch");
    }

    #[test]
    fn a_creatures_bite_forks_a_hit_on_each_entity_it_finds_once() {
        let book = bite_book(p::FailOnType::NEITHER);
        let mut host = Creature {
            bodies: vec![
                player(2, [0.5, 64.0, -0.7]),
                player(3, [0.8, 64.0, -1.2]),
                // Out of reach, behind, and the creature itself.
                player(4, [0.5, 64.0, -3.5]),
                player(5, [0.5, 64.0, 2.0]),
                player(1, [0.5, 64.0, 0.5]),
            ],
            hits: Vec::new(),
            tick: 0,
        };
        run(&book, &mut host);
        let mut targets: Vec<i32> = host.hits.iter().filter_map(|h| h.1).collect();
        targets.sort();
        assert_eq!(targets, vec![2, 3], "{:?}", host.hits);
        // Each hit carries where the target was met: on its box.
        for (_, t, at) in &host.hits {
            let at = at.unwrap();
            let b = host.bodies.iter().find(|b| Some(b.id) == *t).unwrap();
            assert!((at[0] as f64 - b.at[0]).abs() <= 0.31);
            assert!((at[2] as f64 - b.at[2]).abs() <= 0.31);
        }
        // The hits come while the bite's step runs (after the wind-up).
        assert!(
            host.hits.iter().all(|h| (6..=13).contains(&h.0)),
            "{:?}",
            host.hits
        );
    }

    /// The bite run as a client runs it (the probe), its states sent to a
    /// server: the server forks a hit on each entity the client says it
    /// hit, where it says it hit it.
    #[test]
    fn a_client_s_hits_fork_on_the_server_where_it_says() {
        let mut book = bite_book(p::FailOnType::NEITHER);
        book.unarmed = vec![(IT::PRIMARY, 0)];
        let bodies = vec![
            player(2, [0.5, 64.0, -0.7]),
            player(3, [0.8, 64.0, -1.2]),
            player(4, [0.5, 64.0, -3.5]),
        ];
        let mut client = Creature {
            bodies: bodies.clone(),
            hits: Vec::new(),
            tick: 0,
        };
        let mut server = Creature {
            bodies,
            hits: Vec::new(),
            tick: 0,
        };
        let mut c = Manager {
            act_as_client: true,
            ..Default::default()
        };
        let data = p::InteractionChainData {
            entity_id: -1,
            target_slot: NONE,
            ..Default::default()
        };
        c.start_local(IT::PRIMARY, Ctx::default(), 0, data);
        let mut s = Manager::default();
        let mut first = true;
        fn ids(u: &mut p::SyncInteractionChain) {
            u.chain_id = 1;
            for f in u.new_forks.iter_mut().flatten() {
                ids(f);
            }
        }
        for t in 0..40 {
            client.tick = t;
            server.tick = t;
            c.tick(&book, &mut client, 1.0 / 30.0);
            if let Some(mut pk) = c.take_packet() {
                for u in &mut pk.updates {
                    ids(u);
                    if u.forked_id.is_none() {
                        u.initial = first;
                        u.override_root_interaction = NONE;
                        first = false;
                    }
                }
                s.receive(pk.updates, &mut server);
            }
            s.tick(&book, &mut server, 1.0 / 30.0);
        }
        let mut want: Vec<_> = client.hits.iter().map(|h| (h.1, h.2)).collect();
        let mut got: Vec<_> = server
            .hits
            .iter()
            .map(|h| (h.1, h.2.map(|v| v.map(|x| x as f32))))
            .collect();
        want.sort_by_key(|h| h.0);
        got.sort_by_key(|h| h.0);
        let want: Vec<_> = want
            .into_iter()
            .map(|h| (h.0, h.1.map(|v| v.map(|x| x as f32))))
            .collect();
        assert_eq!(
            got.iter().map(|h| h.0).collect::<Vec<_>>(),
            vec![Some(2), Some(3)]
        );
        assert_eq!(got, want);
        assert!(!s.has_chains() && !c.has_chains());
    }

    #[test]
    fn untouchable_entities_are_found_but_not_hit() {
        let book = bite_book(p::FailOnType::ENTITY);
        let mut dead = player(2, [0.5, 64.0, -0.7]);
        dead.dead = true;
        let mut host = Creature {
            bodies: vec![dead],
            hits: Vec::new(),
            tick: 0,
        };
        run(&book, &mut host);
        // No damage, and found counts: the failed branch is not taken.
        assert!(host.hits.is_empty(), "{:?}", host.hits);
    }

    #[test]
    fn a_miss_takes_the_failed_branch_when_asked() {
        let book = bite_book(p::FailOnType::ENTITY);
        let mut host = Creature {
            bodies: vec![player(4, [0.5, 64.0, -3.5])],
            hits: Vec::new(),
            tick: 0,
        };
        run(&book, &mut host);
        // The failed branch's marker step ran (no target).
        assert_eq!(host.hits.len(), 1);
        assert_eq!(host.hits[0].1, None);
        let book = bite_book(p::FailOnType::NEITHER);
        let mut host = Creature {
            bodies: vec![player(4, [0.5, 64.0, -3.5])],
            hits: Vec::new(),
            tick: 0,
        };
        run(&book, &mut host);
        assert!(host.hits.is_empty());
    }

    #[test]
    fn at_most_max_targets_are_hit() {
        let mut book = bite_book(p::FailOnType::NEITHER);
        if let Some(Some(Inter {
            kind: Kind::Select { own, .. },
            ..
        })) = book.inters.get_mut(1)
        {
            own.max_targets = 1;
        }
        let mut host = Creature {
            bodies: vec![player(2, [0.5, 64.0, -1.0]), player(3, [0.6, 64.0, -1.0])],
            hits: Vec::new(),
            tick: 0,
        };
        run(&book, &mut host);
        // Both are found in the same tick: one of them is hit.
        assert_eq!(host.hits.len(), 1, "{:?}", host.hits);
    }

    #[test]
    fn sampling_keeps_the_asked_number() {
        let mut v: Vec<i32> = (0..10).collect();
        sample(&mut v, 3);
        assert_eq!(v.len(), 3);
        let mut w = vec![1, 2];
        sample(&mut w, 3);
        assert_eq!(w, vec![1, 2]);
        sample(&mut w, 0);
        assert_eq!(w.len(), 2);
    }
}

#[cfg(test)]
mod push_tests {
    use super::*;
    use crate::push::Push;

    /// A creature (no client) that records its pushes and the branch
    /// markers its chain reached.
    #[derive(Default)]
    struct Body {
        tick: u32,
        on_ground: bool,
        others: usize,
        look: (f32, f32),
        pushes: Vec<(u32, [f64; 3], bool)>,
        marks: Vec<(u32, String)>,
    }

    impl Host for Body {
        fn creative(&self) -> bool {
            false
        }
        fn active_slot(&self, _section: i32) -> i32 {
            0
        }
        fn item_at(&self, _section: i32, _slot: i32) -> Option<String> {
            None
        }
        fn movement(&self) -> p::MovementStates {
            p::MovementStates {
                on_ground: self.on_ground,
                ..Default::default()
            }
        }
        fn block(&self, _pos: Pos) -> Option<i32> {
            Some(0)
        }
        fn cell(&self, _pos: Pos) -> Option<(i32, p::BlockRotation)> {
            None
        }
        fn base_of(&self, pos: Pos) -> Pos {
            pos
        }
        fn in_reach(&self, _held: Option<&str>, _pos: Pos) -> bool {
            false
        }
        fn place(&mut self, _r: &PlaceRequest) -> Option<bool> {
            None
        }
        fn break_block(
            &mut self,
            _pos: Pos,
            _ctx: &Ctx,
            _harvest: bool,
            _soft_only: bool,
            _tool: Option<&str>,
            _match_tool: bool,
        ) -> bool {
            false
        }
        fn door(&mut self, _pos: Pos, _horizontal: bool) -> bool {
            false
        }
        fn damage_entity(&mut self, damage: &serde_json::Value, _ctx: &Ctx) -> usize {
            let name = damage["mark"].as_str().unwrap_or_default().to_owned();
            self.marks.push((self.tick, name));
            1
        }
        fn cancel(&mut self, _chain: i32, _fork: Option<p::ForkedChainId>) {}
        fn set_active_slot(&mut self, _section: i32, _slot: i32) {}
        fn change_hotbar_slot(&mut self, _slot: i32) {}
        fn modify_inventory(&mut self, _m: &p::ModifyInventoryInteraction, _ctx: &mut Ctx) -> bool {
            false
        }
        fn change_stats(&mut self, _s: &[(i32, f32)], _percent: bool, _b: p::ChangeStatBehaviour) {}
        fn apply_effect(&mut self, _on: Option<i32>, _effect: i32, _duration: Option<f32>) {}
        fn has_effect(&self, _on: Option<i32>, _effect: i32) -> bool {
            false
        }
        fn clear_effect(&mut self, _on: Option<i32>, _effect: i32) {}
        fn stat(&self, _index: i32) -> Option<(f32, f32, f32)> {
            None
        }
        fn move_item(&mut self, _m: &Move) {}
        fn play(&mut self, _p: p::PlayInteractionFor, _view_distance: f64, _owner_too: bool) {}
        fn network_id(&self) -> i32 {
            1
        }
        fn head(&self) -> (f32, f32) {
            self.look
        }
        fn push(&mut self, velocity: [f64; 3], set: bool, _config: Option<&p::VelocityConfig>) {
            self.pushes.push((self.tick, velocity, set));
        }
        fn others_near(&self, _radius: f64) -> usize {
            self.others
        }
    }

    fn step(kind: Kind, run_time: f32, mark: Option<&str>) -> Option<Inter> {
        Some(Inter {
            ty: "Simple".into(),
            kind,
            wait: W::NONE,
            run_time,
            item_change: p::InteractionItemChangeBehavior::IGNORE,
            skip_on_click: Vec::new(),
            view_distance: 96.0,
            rules: None,
            tags: Vec::new(),
            next: NONE,
            failed: NONE,
            use_latest: false,
            damage: mark.map(|m| serde_json::json!({ "mark": m })),
            wield: None,
            remote: Some(false),
            launch: None,
            remove_user: None,
            farm: None,
        })
    }

    /// A leap: an apply force step (compiled as the official server
    /// compiles it: its three branches, each with a jump to the end), each
    /// branch a marker.
    fn leap_book(push: Push, run_time: f32) -> Book {
        let marker = |m| {
            step(
                Kind::Other {
                    branches: Branches::Plain,
                    block: false,
                },
                0.0,
                Some(m),
            )
        };
        let mut force = step(
            Kind::ApplyForce(vec![1, 2, 3], Box::new(push)),
            run_time,
            None,
        )
        .unwrap();
        force.ty = "ApplyForce".into();
        force.wait = W::CLIENT;
        let run = |inter: i32| Op::Run {
            inter,
            labels: Vec::new(),
        };
        Book {
            inters: vec![
                Some(force),
                marker("next"),
                marker("ground"),
                marker("collision"),
            ],
            roots: vec![Some(Root {
                id: "Leap".into(),
                ops: vec![
                    Op::Run {
                        inter: 0,
                        labels: vec![1, 3, 5],
                    },
                    run(1),
                    Op::Jump(7),
                    run(2),
                    Op::Jump(7),
                    run(3),
                    Op::Jump(7),
                ],
                cooldown: None,
                settings: Vec::new(),
                rules: Rules::default(),
                tags: Vec::new(),
                needs_remote: false,
            })],
            ..Default::default()
        }
    }

    fn run(book: &Book, body: &mut Body, ticks: u32, mut each: impl FnMut(&mut Body)) {
        let mut m = Manager::default();
        let data = p::InteractionChainData {
            entity_id: -1,
            target_slot: NONE,
            ..Default::default()
        };
        let ctx = Ctx {
            role: Some("Leaper".into()),
            ..Default::default()
        };
        m.start_local(IT::PRIMARY, ctx, 0, data);
        for t in 0..ticks {
            body.tick = t;
            each(body);
            m.tick(book, body, 1.0 / 30.0);
        }
        assert!(!m.has_chains());
    }

    fn leap() -> Push {
        Push {
            forces: vec![p::AppliedForce {
                direction: [0.0, 0.0, -1.0],
                adjust_vertical: false,
                force: 12.0,
            }],
            set: true,
            wait_ground: true,
            ground_delay: 0.1,
            ..Default::default()
        }
    }

    /// The creature is pushed once, along its head's yaw, then the step
    /// waits for the ground (not before its delay) and takes the ground
    /// branch.
    #[test]
    fn a_creatures_leap_pushes_it_then_lands_on_the_ground_branch() {
        let book = leap_book(leap(), 2.0);
        let mut body = Body {
            look: (0.0, std::f32::consts::PI),
            on_ground: true,
            ..Default::default()
        };
        // In the air from the tick after the push until tick 6.
        run(&book, &mut body, 30, |b| {
            b.on_ground = !(1..6).contains(&b.tick)
        });
        assert_eq!(body.pushes.len(), 1);
        let (t, v, set) = body.pushes[0];
        assert_eq!(t, 0);
        assert!(set);
        assert!((v[2] - 12.0).abs() < 1e-5 && v[0].abs() < 1e-5, "{v:?}");
        assert_eq!(body.marks, vec![(6, "ground".to_owned())]);
    }

    /// On the ground the whole time: the ground counts once its delay
    /// has passed.
    #[test]
    fn the_ground_counts_after_its_delay() {
        let book = leap_book(leap(), 2.0);
        let mut body = Body {
            on_ground: true,
            ..Default::default()
        };
        run(&book, &mut body, 30, |_| {});
        let (t, mark) = &body.marks[0];
        assert_eq!(mark, "ground");
        // 0.1 s after the first run, at 30 ticks a second.
        assert!((3..=4).contains(t), "{t}");
    }

    /// Another entity close by ends it on the collision branch; with
    /// neither, its run time ends it on the timer's branch.
    #[test]
    fn collision_and_timer_branches() {
        let mut push = leap();
        push.wait_ground = false;
        push.wait_collision = true;
        let book = leap_book(push, 0.5);
        let mut body = Body::default();
        run(&book, &mut body, 30, |b| {
            b.others = usize::from(b.tick >= 5)
        });
        assert_eq!(body.marks, vec![(5, "collision".to_owned())]);
        let mut body = Body::default();
        run(&book, &mut body, 30, |_| {});
        let (t, mark) = &body.marks[0];
        assert_eq!(mark, "next");
        assert!((15..=16).contains(t), "{t}");
    }

    /// A push with a duration is applied each tick until it is over.
    #[test]
    fn a_push_with_a_duration_is_applied_each_tick() {
        let mut push = leap();
        push.duration = 0.2;
        push.wait_ground = false;
        let book = leap_book(push, 0.3);
        let mut body = Body::default();
        run(&book, &mut body, 30, |_| {});
        let ticks: Vec<u32> = body.pushes.iter().map(|p| p.0).collect();
        assert!((6..=7).contains(&ticks.len()), "{ticks:?}");
        assert_eq!(ticks[..3], [0, 1, 2]);
    }
}

//! Input to interaction chains (spec client-09), at the data level.
//!
//! Everything here runs in the interaction module's tick. Looking up the
//! root interaction, the chain rules and the cooldown belong to other
//! parts of the client; they come in through [`InteractionEnv`] so the
//! logic can be tested alone. Running a chain (spec 18, prediction in
//! client-04) and the network are not here yet.

use crate::modules::Network;

/// The protocol's interaction types, with their wire values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum InteractionType {
    Primary = 0,
    Secondary = 1,
    Ability1 = 2,
    Ability2 = 3,
    Ability3 = 4,
    Ability4 = 5,
    Use = 6,
    Pick = 7,
    Pickup = 8,
    CollisionEnter = 9,
    CollisionLeave = 10,
    Collision = 11,
    EntityStatEffect = 12,
    SwapTo = 13,
    SwapFrom = 14,
    Death = 15,
    Wielding = 16,
    ProjectileSpawn = 17,
    ProjectileHit = 18,
    ProjectileMiss = 19,
    ProjectileBounce = 20,
    Held = 21,
    HeldOffhand = 22,
    Equipped = 23,
    Dodge = 24,
    GameModeSwap = 25,
    OnBreak = 26,
    OnBreakImpact = 27,
}

impl InteractionType {
    /// How many types there are.
    pub const COUNT: usize = 28;

    /// Every type, by wire value.
    pub const ALL: [InteractionType; Self::COUNT] = [
        Self::Primary,
        Self::Secondary,
        Self::Ability1,
        Self::Ability2,
        Self::Ability3,
        Self::Ability4,
        Self::Use,
        Self::Pick,
        Self::Pickup,
        Self::CollisionEnter,
        Self::CollisionLeave,
        Self::Collision,
        Self::EntityStatEffect,
        Self::SwapTo,
        Self::SwapFrom,
        Self::Death,
        Self::Wielding,
        Self::ProjectileSpawn,
        Self::ProjectileHit,
        Self::ProjectileMiss,
        Self::ProjectileBounce,
        Self::Held,
        Self::HeldOffhand,
        Self::Equipped,
        Self::Dodge,
        Self::GameModeSwap,
        Self::OnBreak,
        Self::OnBreakImpact,
    ];

    /// The types bound to buttons, in the order a tick checks them.
    pub const BUTTONS: [InteractionType; 9] = [
        Self::Primary,
        Self::Secondary,
        Self::Ability1,
        Self::Ability2,
        Self::Ability3,
        Self::Ability4,
        Self::Use,
        Self::Pick,
        Self::Dodge,
    ];

    /// The passive types a tick also checks, needing no button.
    pub const PASSIVE: [InteractionType; 3] = [Self::Held, Self::HeldOffhand, Self::Equipped];

    /// The wire value.
    pub fn wire(self) -> u8 {
        self as u8
    }

    /// The type for a wire value.
    pub fn from_wire(value: u8) -> Option<Self> {
        Self::ALL.get(value as usize).copied()
    }
}

/// How a binding is down this tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    /// The button went down this tick.
    Fresh,
    /// Still down from an earlier tick.
    Held,
}

impl Press {
    /// From a binding's state: whether it went down since the last tick,
    /// and whether it is down now.
    pub fn from_button(went_down: bool, down: bool) -> Option<Press> {
        if went_down {
            Some(Press::Fresh)
        } else if down {
            Some(Press::Held)
        } else {
            None
        }
    }
}

/// What a chain starts with: the held item and the active slots. Kept per
/// type to notice an item or slot change while a button is held.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChainOrigin {
    pub item_id: Option<String>,
    pub hotbar_slot: i32,
    pub utility_slot: i32,
}

/// Per-type input state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TypeState {
    /// A held button may not start a chain until the next fresh press.
    pub need_new_click: bool,
    /// The item and slots of the last chain of this type.
    pub last_origin: Option<ChainOrigin>,
}

/// What [`InteractionEnv`] knows about a root interaction.
#[derive(Debug, Clone, PartialEq)]
pub struct RootInfo {
    pub id: i32,
    /// Operations the root compiles to; a root with none is rejected.
    pub operation_count: usize,
    /// `requireNewClick`.
    pub require_new_click: bool,
    /// `clickQueuingTimeout`, in seconds; above 0 lets refused fresh
    /// clicks queue.
    pub click_queuing_timeout: f32,
}

/// The rest of the client, as the interaction logic sees it.
pub trait InteractionEnv {
    /// The root interaction the held item (or the empty hand) gives a type.
    fn root_interaction(&self, ty: InteractionType, item_id: Option<&str>) -> Option<RootInfo>;
    /// Whether the root's rules allow a new chain next to the running ones.
    fn rules_allow(&self, ty: InteractionType, root: &RootInfo) -> bool;
    /// Whether the root's cooldown is ready.
    fn cooldown_ready(&self, root: &RootInfo) -> bool;
    /// Flashes the root's binding in the HUD (a fresh click on cooldown).
    fn flash_binding(&mut self, root: &RootInfo) {
        let _ = root;
    }
}

/// Why a chain did or did not start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartOutcome {
    /// A held button that needs a new click first.
    NeedsNewClick,
    /// The item has no root for this type ("no interactions defined").
    NoRoot,
    /// The root has no operations.
    EmptyRoot,
    /// Refused by the rules of the running chains.
    RefusedByRules { queued: bool },
    /// The cooldown is not ready.
    OnCooldown { queued: bool },
    /// A chain was created.
    Started { chain_id: i32, root_id: i32 },
}

/// The session's chain id counter: client chains count up from 1.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChainIds {
    last: i32,
}

impl ChainIds {
    /// A counter whose next id follows `last`.
    pub fn after(last: i32) -> Self {
        Self { last }
    }

    /// The last id given out (0 before the first).
    pub fn last(&self) -> i32 {
        self.last
    }

    /// The next id: one more, or back to 1 when that would overflow.
    pub fn next_id(&mut self) -> i32 {
        self.last = self.last.checked_add(1).unwrap_or(1);
        self.last
    }
}

/// A click waiting for the running chain to end.
#[derive(Debug, Clone, PartialEq)]
pub struct QueuedClick {
    pub ty: InteractionType,
    /// When it was queued, in seconds of the clock passed to the queue.
    pub made_at: f64,
    /// The root's `clickQueuingTimeout`, in seconds.
    pub timeout: f32,
    pub equip_slot: Option<i32>,
}

impl QueuedClick {
    /// Whether its age, scaled by the time scale, is within its timeout.
    pub fn in_time(&self, now: f64, time_scale: f64) -> bool {
        (now - self.made_at) * time_scale <= f64::from(self.timeout)
    }
}

/// Clicks refused while a chain ran, to start right after it.
#[derive(Debug, Clone, Default)]
pub struct ClickQueue {
    clicks: Vec<QueuedClick>,
}

impl ClickQueue {
    /// Queues a click; one already queued for the same type is replaced,
    /// which restarts its timer.
    pub fn push(&mut self, click: QueuedClick) {
        match self.clicks.iter_mut().find(|c| c.ty == click.ty) {
            Some(queued) => *queued = click,
            None => self.clicks.push(click),
        }
    }

    /// Removes and returns the first click still within its timeout.
    /// Clicks walked past that are out of time are dropped.
    pub fn take_ready(&mut self, now: f64, time_scale: f64) -> Option<QueuedClick> {
        while !self.clicks.is_empty() {
            let click = self.clicks.remove(0);
            if click.in_time(now, time_scale) {
                return Some(click);
            }
            // TODO(spec client-09): the spec does not say when an expired
            // click leaves the queue; we drop it when walked.
        }
        None
    }

    pub fn len(&self) -> usize {
        self.clicks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.clicks.is_empty()
    }
}

/// The most chain syncs sent in one tick.
pub const MAX_SYNCS_PER_TICK: usize = 128;

/// A chain's state, with the protocol's wire values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum ChainState {
    Finished = 0,
    Skip = 1,
    ItemChanged = 2,
    Failed = 3,
    #[default]
    NotFinished = 4,
}

/// The data a chain starts with (`InteractionChainData`).
#[derive(Debug, Clone, PartialEq)]
pub struct ChainData {
    /// The targeted entity, or -1.
    pub entity_id: i32,
    pub block_position: Option<[i32; 3]>,
    pub hit_location: Option<[f32; 3]>,
    pub hit_normal: Option<[f32; 3]>,
    pub hit_detail: Option<String>,
    /// The equipment slot for `Equipped`, otherwise `i32::MIN`.
    pub target_slot: i32,
}

impl Default for ChainData {
    fn default() -> Self {
        Self {
            entity_id: -1,
            block_position: None,
            hit_location: None,
            hit_normal: None,
            hit_detail: None,
            target_slot: i32::MIN,
        }
    }
}

/// A fork's id: entry index and sub index, nested for forks of forks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForkId {
    pub entry_index: i32,
    pub sub_index: i32,
    pub child: Option<Box<ForkId>>,
}

/// One step's sync data.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StepSync {
    // TODO(spec 18): the step state fields.
}

/// One `SyncInteractionChain`, as the client fills it.
#[derive(Debug, Clone, PartialEq)]
pub struct ChainSync {
    /// The hotbar slot the chain started with.
    pub active_hotbar_slot: i32,
    pub active_utility_slot: i32,
    pub active_tools_slot: i32,
    /// Item ids: only on the chain's first sync.
    pub item_in_hand_id: Option<String>,
    pub utility_item_id: Option<String>,
    pub tools_item_id: Option<String>,
    pub initial: bool,
    pub desync: bool,
    /// Always `i32::MIN` (no override).
    pub override_root_interaction: i32,
    pub interaction_type: InteractionType,
    pub chain_id: i32,
    pub equip_slot: i32,
    pub forked_id: Option<ForkId>,
    pub data: Option<ChainData>,
    pub state: ChainState,
    pub new_forks: Vec<ChainSync>,
    pub operation_base_index: i32,
    pub interaction_data: Vec<StepSync>,
}

/// One tick's syncs, sent as one packet. `S` is the sync type: this
/// crate's [`ChainSync`], or a client's own (its protocol type).
#[derive(Debug, Clone, PartialEq)]
pub struct SyncBatch<S = ChainSync> {
    pub chains: Vec<S>,
    /// Syncs over the cap, dropped (the sender logs them).
    pub dropped: usize,
}

impl<S> Default for SyncBatch<S> {
    fn default() -> Self {
        Self {
            chains: Vec::new(),
            dropped: 0,
        }
    }
}

/// The syncs queued during a tick.
#[derive(Debug, Clone)]
pub struct SyncQueue<S = ChainSync> {
    pending: SyncBatch<S>,
}

impl<S> Default for SyncQueue<S> {
    fn default() -> Self {
        Self {
            pending: SyncBatch::default(),
        }
    }
}

impl<S> SyncQueue<S> {
    /// Queues a sync; past [`MAX_SYNCS_PER_TICK`] it is dropped and
    /// counted. Returns whether it was kept.
    pub fn push(&mut self, sync: S) -> bool {
        if self.pending.chains.len() < MAX_SYNCS_PER_TICK {
            self.pending.chains.push(sync);
            true
        } else {
            self.pending.dropped += 1;
            false
        }
    }

    /// Takes the tick's batch, if anything was queued.
    pub fn drain(&mut self) -> Option<SyncBatch<S>> {
        if self.pending.chains.is_empty() && self.pending.dropped == 0 {
            None
        } else {
            Some(std::mem::take(&mut self.pending))
        }
    }

    pub fn len(&self) -> usize {
        self.pending.chains.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pending.chains.is_empty()
    }
}

/// The interaction module: targeting, interaction chains and the block
/// outline.
#[derive(Debug, Default)]
pub struct Interaction {
    types: [TypeState; InteractionType::COUNT],
    pub chain_ids: ChainIds,
    pub click_queue: ClickQueue,
    pub syncs: SyncQueue,
}

impl Interaction {
    /// The input state of one type.
    pub fn type_state(&self, ty: InteractionType) -> &TypeState {
        &self.types[ty as usize]
    }

    /// The fixed tick: input to chains, then the tick's syncs go out as
    /// one packet.
    pub fn tick(&mut self, network: &mut Network) {
        // TODO(spec client-09): while the player controls their character
        // and is alive, poll `InteractionType::BUTTONS` in order, the
        // passive types and the hotbar keys (`SwapFrom`), each type at
        // most once, through `try_start`; check interface state and the
        // player's effects first; walk the click queue when no chain runs.
        // TODO(spec 18, client-04): run the chains, queue their syncs.
        if let Some(batch) = self.syncs.drain() {
            network.send_interaction_chains(batch);
        }
    }

    /// The per-frame step: targeting and the block outline.
    pub fn pre_update(&mut self) {
        // TODO(spec client-05, client-01)
    }

    /// Whether a held button is blocked by the new-click rule. Notes an
    /// item or slot change since the last chain of the type.
    fn held_blocked(&mut self, ty: InteractionType, origin: &ChainOrigin) -> bool {
        let state = &mut self.types[ty as usize];
        if !state.need_new_click
            && state
                .last_origin
                .as_ref()
                .is_some_and(|last| last != origin)
        {
            state.need_new_click = true;
        }
        state.need_new_click
    }

    /// Tries to start a chain of one type (spec client-09, "Starting a
    /// chain"). `now` is the clock queued clicks are aged by.
    pub fn try_start(
        &mut self,
        ty: InteractionType,
        press: Press,
        origin: &ChainOrigin,
        equip_slot: Option<i32>,
        now: f64,
        env: &mut impl InteractionEnv,
    ) -> StartOutcome {
        let fresh = press == Press::Fresh;
        if fresh {
            self.types[ty as usize].need_new_click = false;
        } else if self.held_blocked(ty, origin) {
            return StartOutcome::NeedsNewClick;
        }

        let Some(root) = env.root_interaction(ty, origin.item_id.as_deref()) else {
            return StartOutcome::NoRoot;
        };
        if root.operation_count == 0 {
            return StartOutcome::EmptyRoot;
        }

        let queueable = fresh && root.click_queuing_timeout > 0.0;
        let queue = |queue: &mut ClickQueue| {
            queue.push(QueuedClick {
                ty,
                made_at: now,
                timeout: root.click_queuing_timeout,
                equip_slot,
            })
        };
        if !env.rules_allow(ty, &root) {
            if queueable {
                queue(&mut self.click_queue);
            }
            return StartOutcome::RefusedByRules { queued: queueable };
        }
        if !env.cooldown_ready(&root) {
            if fresh {
                env.flash_binding(&root);
            }
            if queueable {
                queue(&mut self.click_queue);
            }
            return StartOutcome::OnCooldown { queued: queueable };
        }

        let chain_id = self.chain_ids.next_id();
        let state = &mut self.types[ty as usize];
        state.last_origin = Some(origin.clone());
        state.need_new_click = root.require_new_click;
        // TODO(spec client-09, client-05): build the chain data from the
        // target; create the chain, mark it started and run its first
        // operations (prediction, client-04); queue its sync.
        StartOutcome::Started {
            chain_id,
            root_id: root.id,
        }
    }

    /// Starts the first queued click still in time, as a fresh click, when
    /// no chain is running. `time_scale` scales the clicks' age.
    pub fn run_click_queue(
        &mut self,
        chain_running: bool,
        origin: &ChainOrigin,
        now: f64,
        time_scale: f64,
        env: &mut impl InteractionEnv,
    ) -> Option<StartOutcome> {
        if chain_running {
            return None;
        }
        let click = self.click_queue.take_ready(now, time_scale)?;
        Some(self.try_start(click.ty, Press::Fresh, origin, click.equip_slot, now, env))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A configurable environment with one root for every type.
    struct Env {
        root: Option<RootInfo>,
        rules: bool,
        cooldown: bool,
        flashes: u32,
    }

    impl Env {
        fn new() -> Self {
            Self {
                root: Some(RootInfo {
                    id: 7,
                    operation_count: 3,
                    require_new_click: false,
                    click_queuing_timeout: 0.0,
                }),
                rules: true,
                cooldown: true,
                flashes: 0,
            }
        }

        fn root(&mut self) -> &mut RootInfo {
            self.root.as_mut().unwrap()
        }
    }

    impl InteractionEnv for Env {
        fn root_interaction(&self, _: InteractionType, _: Option<&str>) -> Option<RootInfo> {
            self.root.clone()
        }
        fn rules_allow(&self, _: InteractionType, _: &RootInfo) -> bool {
            self.rules
        }
        fn cooldown_ready(&self, _: &RootInfo) -> bool {
            self.cooldown
        }
        fn flash_binding(&mut self, _: &RootInfo) {
            self.flashes += 1;
        }
    }

    fn origin(item: &str, hotbar: i32, utility: i32) -> ChainOrigin {
        ChainOrigin {
            item_id: Some(item.to_string()),
            hotbar_slot: hotbar,
            utility_slot: utility,
        }
    }

    fn started(outcome: &StartOutcome) -> bool {
        matches!(outcome, StartOutcome::Started { .. })
    }

    const P: InteractionType = InteractionType::Primary;

    #[test]
    fn wire_values_round_trip() {
        for ty in InteractionType::ALL {
            assert_eq!(InteractionType::from_wire(ty.wire()), Some(ty));
        }
        assert_eq!(InteractionType::Use.wire(), 6);
        assert_eq!(InteractionType::SwapFrom.wire(), 14);
        assert_eq!(InteractionType::Dodge.wire(), 24);
        assert_eq!(InteractionType::from_wire(28), None);
    }

    #[test]
    fn press_from_button() {
        assert_eq!(Press::from_button(true, true), Some(Press::Fresh));
        assert_eq!(Press::from_button(true, false), Some(Press::Fresh));
        assert_eq!(Press::from_button(false, true), Some(Press::Held));
        assert_eq!(Press::from_button(false, false), None);
    }

    #[test]
    fn held_retriggers_with_same_item_and_slots() {
        let (mut i, mut env) = (Interaction::default(), Env::new());
        let o = origin("Pickaxe", 0, 0);
        assert!(started(&i.try_start(
            P,
            Press::Fresh,
            &o,
            None,
            0.0,
            &mut env
        )));
        assert!(started(&i.try_start(
            P,
            Press::Held,
            &o,
            None,
            0.1,
            &mut env
        )));
    }

    #[test]
    fn held_blocked_by_require_new_click_until_fresh_press() {
        let (mut i, mut env) = (Interaction::default(), Env::new());
        env.root().require_new_click = true;
        let o = origin("Sword", 0, 0);
        assert!(started(&i.try_start(
            P,
            Press::Fresh,
            &o,
            None,
            0.0,
            &mut env
        )));
        assert!(i.type_state(P).need_new_click);
        let held = i.try_start(P, Press::Held, &o, None, 0.1, &mut env);
        assert_eq!(held, StartOutcome::NeedsNewClick);
        assert!(started(&i.try_start(
            P,
            Press::Fresh,
            &o,
            None,
            0.2,
            &mut env
        )));
    }

    #[test]
    fn held_blocked_by_item_or_slot_change() {
        let mut env = Env::new();
        let first = origin("Pickaxe", 0, 0);
        for changed in [
            origin("Axe", 0, 0),
            origin("Pickaxe", 1, 0),
            origin("Pickaxe", 0, 2),
        ] {
            let mut i = Interaction::default();
            assert!(started(&i.try_start(
                P,
                Press::Fresh,
                &first,
                None,
                0.0,
                &mut env
            )));
            let held = i.try_start(P, Press::Held, &changed, None, 0.1, &mut env);
            assert_eq!(held, StartOutcome::NeedsNewClick, "{changed:?}");
            // Going back to the first item does not lift it either.
            let back = i.try_start(P, Press::Held, &first, None, 0.2, &mut env);
            assert_eq!(back, StartOutcome::NeedsNewClick);
            assert!(started(&i.try_start(
                P,
                Press::Fresh,
                &changed,
                None,
                0.3,
                &mut env
            )));
        }
    }

    #[test]
    fn held_with_no_earlier_chain_starts() {
        let (mut i, mut env) = (Interaction::default(), Env::new());
        let o = origin("Pickaxe", 0, 0);
        assert!(started(&i.try_start(
            P,
            Press::Held,
            &o,
            None,
            0.0,
            &mut env
        )));
    }

    #[test]
    fn no_root_and_empty_root() {
        let (mut i, mut env) = (Interaction::default(), Env::new());
        let o = ChainOrigin::default();
        env.root().operation_count = 0;
        assert_eq!(
            i.try_start(P, Press::Fresh, &o, None, 0.0, &mut env),
            StartOutcome::EmptyRoot
        );
        env.root = None;
        assert_eq!(
            i.try_start(P, Press::Fresh, &o, None, 0.0, &mut env),
            StartOutcome::NoRoot
        );
    }

    #[test]
    fn refused_fresh_click_queues_only_with_timeout() {
        let (mut i, mut env) = (Interaction::default(), Env::new());
        let o = ChainOrigin::default();
        env.rules = false;
        let r = i.try_start(P, Press::Fresh, &o, None, 0.0, &mut env);
        assert_eq!(r, StartOutcome::RefusedByRules { queued: false });
        env.root().click_queuing_timeout = 0.5;
        let r = i.try_start(P, Press::Held, &o, None, 0.0, &mut env);
        assert_eq!(r, StartOutcome::RefusedByRules { queued: false });
        let r = i.try_start(P, Press::Fresh, &o, None, 0.0, &mut env);
        assert_eq!(r, StartOutcome::RefusedByRules { queued: true });
        assert_eq!(i.click_queue.len(), 1);
    }

    #[test]
    fn cooldown_flashes_on_fresh_click_only() {
        let (mut i, mut env) = (Interaction::default(), Env::new());
        let o = ChainOrigin::default();
        env.cooldown = false;
        env.root().click_queuing_timeout = 0.5;
        let r = i.try_start(P, Press::Held, &o, None, 0.0, &mut env);
        assert_eq!(r, StartOutcome::OnCooldown { queued: false });
        assert_eq!(env.flashes, 0);
        let r = i.try_start(P, Press::Fresh, &o, None, 0.0, &mut env);
        assert_eq!(r, StartOutcome::OnCooldown { queued: true });
        assert_eq!(env.flashes, 1);
    }

    #[test]
    fn queue_fires_only_when_no_chain_runs_and_in_time() {
        let (mut i, mut env) = (Interaction::default(), Env::new());
        let o = ChainOrigin::default();
        env.rules = false;
        env.root().click_queuing_timeout = 0.25;
        i.try_start(P, Press::Fresh, &o, None, 1.0, &mut env);
        env.rules = true;

        // A chain still runs: nothing fires, the click stays.
        assert_eq!(i.run_click_queue(true, &o, 1.1, 1.0, &mut env), None);
        assert_eq!(i.click_queue.len(), 1);
        // No chain, within the timeout: it starts and leaves the queue.
        let r = i.run_click_queue(false, &o, 1.2, 1.0, &mut env);
        assert!(started(&r.unwrap()));
        assert!(i.click_queue.is_empty());

        // Out of time: dropped without starting.
        env.rules = false;
        i.try_start(P, Press::Fresh, &o, None, 2.0, &mut env);
        env.rules = true;
        assert_eq!(i.run_click_queue(false, &o, 2.3, 1.0, &mut env), None);
        assert!(i.click_queue.is_empty());
    }

    #[test]
    fn queue_age_is_scaled_by_time_scale() {
        let click = QueuedClick {
            ty: P,
            made_at: 0.0,
            timeout: 0.25,
            equip_slot: None,
        };
        assert!(!click.in_time(0.4, 1.0));
        assert!(click.in_time(0.4, 0.5));
        assert!(!click.in_time(0.2, 2.0));
    }

    #[test]
    fn requeue_restarts_the_timer() {
        let mut q = ClickQueue::default();
        let click = |made_at| QueuedClick {
            ty: P,
            made_at,
            timeout: 0.25,
            equip_slot: None,
        };
        q.push(click(0.0));
        q.push(click(0.2));
        assert_eq!(q.len(), 1);
        assert_eq!(q.take_ready(0.4, 1.0).map(|c| c.made_at), Some(0.2));
    }

    #[test]
    fn chain_ids_count_up_and_wrap_to_one() {
        let mut ids = ChainIds::default();
        assert_eq!(ids.next_id(), 1);
        assert_eq!(ids.next_id(), 2);
        let mut ids = ChainIds::after(i32::MAX - 1);
        assert_eq!(ids.next_id(), i32::MAX);
        assert_eq!(ids.next_id(), 1);
    }

    fn sync(chain_id: i32) -> ChainSync {
        ChainSync {
            active_hotbar_slot: 0,
            active_utility_slot: -1,
            active_tools_slot: -1,
            item_in_hand_id: None,
            utility_item_id: None,
            tools_item_id: None,
            initial: true,
            desync: false,
            override_root_interaction: i32::MIN,
            interaction_type: P,
            chain_id,
            equip_slot: i32::MIN,
            forked_id: None,
            data: Some(ChainData::default()),
            state: ChainState::NotFinished,
            new_forks: Vec::new(),
            operation_base_index: 0,
            interaction_data: Vec::new(),
        }
    }

    #[test]
    fn sync_queue_caps_at_128_and_drains_once() {
        let mut i = Interaction::default();
        let mut net = Network::default();
        for id in 0..200 {
            let kept = i.syncs.push(sync(id));
            assert_eq!(kept, (id as usize) < MAX_SYNCS_PER_TICK);
        }
        let batch = i.syncs.drain().unwrap();
        assert_eq!(batch.chains.len(), MAX_SYNCS_PER_TICK);
        assert_eq!(batch.dropped, 200 - MAX_SYNCS_PER_TICK);
        assert_eq!(batch.chains.last().unwrap().chain_id, 127);
        assert!(i.syncs.drain().is_none());

        // The tick drains the queue.
        i.syncs.push(sync(1));
        i.tick(&mut net);
        assert!(i.syncs.is_empty());
        assert!(i.syncs.drain().is_none());
    }
}

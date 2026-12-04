//! Breaking and placing as the game does them: the client runs the
//! interaction chain of what it holds (spec 18) with the server's own chain
//! runner acting as a client, and sends the state of each step as it goes;
//! the server runs the same chain next to it and changes the world (specs
//! 12 and 15). The runner needs the interaction registries the server sent
//! at join; it is built from them on a thread of its own.

use std::collections::HashMap;
use std::sync::mpsc;

use aerie_protocol::proto;
use aerie_protocol::wire::Wire;
use aerie_server::chains::{Book, Ctx, Host, Manager, Move, PlaceRequest, Pos};

/// The registries the runner is built from: interactions, root
/// interactions, the empty hand's, items and block types.
const REGISTRIES: [u32; 5] = [66, 67, 68, 54, 40];
const NONE: i32 = i32::MIN;

/// What the client knows that a chain asks about while it runs.
pub struct View<'a> {
    pub creative: bool,
    pub slot: i32,
    pub held: Option<String>,
    pub movement: proto::MovementStates,
    pub block: &'a dyn Fn(Pos) -> Option<i32>,
    /// Where a placement goes: the cell, the block id, the face hit.
    pub placement: Option<(Pos, i32, proto::BlockFace)>,
    pub network_id: i32,
}

/// A chain about to start: its type, root and id come from the
/// interaction input (spec client-09, `aerie_game::interaction`).
pub struct Start {
    pub ty: proto::InteractionType,
    pub root: i32,
    pub chain_id: i32,
    pub target: Option<[i32; 3]>,
    /// The side of the target block the ray came in through.
    pub normal: Option<[i32; 3]>,
    /// The hotbar slot a swap goes to.
    pub slot: Option<i32>,
    /// The entity aimed at (its network id) and where the ray met it.
    pub entity: Option<(i32, [f32; 3], [f32; 3])>,
}

/// The player entity's own interactions (its `InteractionsUpdate`
/// component): they come first when a root is looked up.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OwnInteractions {
    pub map: Vec<(proto::InteractionType, i32)>,
    pub override_all: bool,
}

/// What the input needs of a root interaction besides its id.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RootSettings {
    pub require_new_click: bool,
    pub click_queuing_timeout: f32,
}

#[derive(Default)]
pub struct Actor {
    raw: HashMap<u32, Vec<u8>>,
    building: Option<mpsc::Receiver<Option<(Book, HashMap<i32, RootSettings>)>>>,
    book: Option<Book>,
    /// `requireNewClick` and `clickQueuingTimeout` of each root.
    settings: HashMap<i32, RootSettings>,
    manager: Manager,
    /// The id of the chain that runs, as the server knows it.
    chain: i32,
    /// The next chain's first packet has not gone yet.
    first: bool,
    /// Placement asked for by the chain that runs.
    placement: Option<(Pos, i32, proto::BlockFace)>,
    /// The slot and the item the chain started with (its first packet
    /// names them, whatever changed since).
    started: (i32, Option<String>),
    /// Blocks the chain struck since the game last looked (their effects).
    /// With the step's flags: a harvest, soft blocks only.
    pub hits: Vec<(Pos, bool, bool)>,
    /// Blocks the chain placed since the game last looked: where, which.
    pub places: Vec<(Pos, i32)>,
}

impl Actor {
    /// A registry packet arrived (the first of each kind is kept).
    pub fn registry(&mut self, id: u32, payload: &[u8]) {
        if !REGISTRIES.contains(&id) || self.raw.contains_key(&id) {
            return;
        }
        self.raw.insert(id, payload.to_vec());
        if REGISTRIES.iter().all(|i| self.raw.contains_key(i)) {
            let raw = self.raw.clone();
            let (tx, rx) = mpsc::channel();
            std::thread::Builder::new()
                .name("chains".into())
                .spawn(move || {
                    let book = build(&raw)
                        .map_err(|e| log::warn!("the interaction chains cannot run: {e:#}"))
                        .ok();
                    let _ = tx.send(book);
                })
                .ok();
            self.building = Some(rx);
        }
    }

    /// Whether the chains can run (the registries arrived and were read).
    pub fn ready(&mut self) -> bool {
        if let Some(b) = self.building.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.building = None;
            if let Some((book, settings)) = b {
                log::info!("interaction chains ready");
                self.book = Some(book);
                self.settings = settings;
            }
        }
        self.book.is_some()
    }

    /// The effects of the step the running chain is at (its animation,
    /// sounds, particles), if any.
    pub fn running_effects(&self) -> Option<&proto::InteractionEffects> {
        let b = self.book.as_ref()?;
        b.inter_at(self.manager.running(b)?)?.effects.as_ref()
    }

    /// Whether a chain is still running.
    pub fn busy(&self) -> bool {
        self.manager.has_chains()
    }

    /// Whether a chain of `root` waits for its cooldown now.
    pub fn cooling(&self, root: i32, creative: bool) -> bool {
        self.book
            .as_ref()
            .is_some_and(|b| self.manager.cooling(b, root, creative))
    }

    /// The root interaction of a type (spec client-09, "Starting a
    /// chain"): the player entity's own map first (an entry for the type
    /// wins; `overrideAll` stops there), then the held item's, with no
    /// fall back to the empty hand, and with an empty hand the unarmed
    /// ones.
    pub fn root_for(
        &self,
        ty: proto::InteractionType,
        held: Option<&str>,
        own: Option<&OwnInteractions>,
    ) -> Option<i32> {
        if let Some(own) = own {
            if let Some((_, root)) = own.map.iter().find(|(t, _)| *t == ty) {
                return Some(*root);
            }
            if own.override_all {
                return None;
            }
        }
        self.book.as_ref()?.held_root(held, ty)
    }

    /// How many operations a root runs (0: unknown or empty).
    pub fn operation_count(&self, root: i32) -> usize {
        self.book
            .as_ref()
            .and_then(|b| b.root(root))
            .map_or(0, |r| r.ops.len())
    }

    /// A root's input settings.
    pub fn root_settings(&self, root: i32) -> RootSettings {
        self.settings.get(&root).copied().unwrap_or_default()
    }

    /// Starts a chain of `start.root` with the id the input gave it; false
    /// when the chains cannot run yet or one is still running.
    pub fn start(&mut self, start: Start, view: &View) -> bool {
        if !self.ready() || self.busy() {
            return false;
        }
        let root = start.root;
        let target = start.target.map(|t| (t[0], t[1], t[2]));
        let ctx = Ctx {
            section: -1,
            slot: view.slot,
            original: view.held.clone(),
            held: view.held.clone(),
            target_block: target,
            target_raw: target,
            target_slot: start.slot,
            target_entity: start.entity.map(|e| e.0),
            hit_location: start.entity.map(|e| e.1.map(|v| v as f64)),
            ..Default::default()
        };
        let data = proto::InteractionChainData {
            entity_id: start.entity.map_or(-1, |e| e.0),
            hit_location: start.entity.map(|e| e.1),
            target_slot: start.slot.unwrap_or(NONE),
            block_position: start.target.map(|t| proto::BlockPosition {
                x: t[0],
                y: t[1],
                z: t[2],
            }),
            hit_normal: start
                .entity
                .map(|e| e.2)
                .or(start.normal.map(|n| n.map(|v| v as f32))),
            ..Default::default()
        };
        // One runner for every chain: it keeps the cooldowns, as the
        // server's does (a fresh one each time sent chains faster than the
        // server takes them).
        self.manager.act_as_client = true;
        self.manager.start_local(start.ty, ctx, root, data);
        self.chain = start.chain_id;
        self.first = true;
        self.placement = view.placement;
        self.started = (view.slot, view.held.clone());
        true
    }

    /// Runs the chain for `dt` seconds; the packet to send, if any.
    pub fn tick(&mut self, dt: f32, view: &View) -> Option<proto::SyncInteractionChains> {
        if !self.busy() {
            self.manager.idle(dt);
            return None;
        }
        let book = self.book.as_ref()?;
        let mut host = ClientHost {
            view,
            placement: self.placement,
            hits: &mut self.hits,
            placed: std::cell::Cell::new(false),
        };
        self.manager.tick(book, &mut host, dt);
        // The chain placed the block: shown at once, the server settles it.
        if host.placed.get()
            && let Some((at, id, _)) = self.placement
            && self.places.len() < 8
        {
            self.places.push((at, id));
        }
        let mut p = self.manager.take_packet()?;
        for c in &mut p.updates {
            let top = c.forked_id.is_none();
            as_client(c, self.chain, self.first && top, &self.started);
            self.first &= !top;
        }
        (!p.updates.is_empty()).then_some(p)
    }
}

/// The runner's book from the registries, with each interaction's type
/// taken from its packet kind (as the probe does).
fn build(raw: &HashMap<u32, Vec<u8>>) -> anyhow::Result<(Book, HashMap<i32, RootSettings>)> {
    let (roots, _) = proto::UpdateRootInteractions::decode(&raw[&67], 0)?;
    let settings = roots
        .interactions
        .iter()
        .flatten()
        .map(|(id, r)| {
            let s = RootSettings {
                require_new_click: r.require_new_click,
                click_queuing_timeout: r.click_queuing_timeout,
            };
            (*id, s)
        })
        .collect();
    Ok((book(raw)?, settings))
}

fn book(raw: &HashMap<u32, Vec<u8>>) -> anyhow::Result<Book> {
    let (m, _) = proto::UpdateInteractions::decode(&raw[&66], 0)?;
    let mut table = String::new();
    for (i, x) in m.interactions.iter().flatten() {
        let name = format!("{x:?}");
        let ty = name
            .split('(')
            .next()
            .unwrap_or("")
            .trim_end_matches("Interaction");
        table += &format!("{i}\t{ty}\tnull\n");
    }
    Book::build(
        &raw[&66],
        &raw[&67],
        raw.get(&68).map(Vec::as_slice),
        raw.get(&54).map(Vec::as_slice),
        raw.get(&40).map(Vec::as_slice),
        &table,
    )
}

/// The runner writes a chain's states the way the server sends them to a
/// client; a client sends them with its own chain id, the first packet
/// marked and carrying the slots and the held item.
fn as_client(
    c: &mut proto::SyncInteractionChain,
    chain_id: i32,
    first: bool,
    started: &(i32, Option<String>),
) {
    fn ids(c: &mut proto::SyncInteractionChain, chain_id: i32) {
        c.chain_id = chain_id;
        for f in c.new_forks.iter_mut().flatten() {
            ids(f, chain_id);
        }
    }
    ids(c, chain_id);
    if c.forked_id.is_some() {
        return;
    }
    c.initial = first;
    c.override_root_interaction = NONE;
    c.equip_slot = 0;
    if first {
        c.active_hotbar_slot = started.0;
        c.active_utility_slot = -1;
        c.active_tools_slot = -1;
        c.item_in_hand_id = started.1.clone();
    }
}

/// What the runner asks of the world while the client runs a chain: the
/// client changes nothing itself (the server does and tells it).
struct ClientHost<'a, 'b> {
    view: &'a View<'b>,
    placement: Option<(Pos, i32, proto::BlockFace)>,
    hits: &'a mut Vec<(Pos, bool, bool)>,
    /// The chain reported the placement.
    placed: std::cell::Cell<bool>,
}

impl Host for ClientHost<'_, '_> {
    fn creative(&self) -> bool {
        self.view.creative
    }
    fn active_slot(&self, section: i32) -> i32 {
        if section == -1 { self.view.slot } else { -1 }
    }
    fn item_at(&self, section: i32, slot: i32) -> Option<String> {
        (section == -1 && slot == self.view.slot)
            .then(|| self.view.held.clone())
            .flatten()
    }
    fn movement(&self) -> proto::MovementStates {
        self.view.movement.clone()
    }
    fn client_placement(&self) -> Option<(Pos, proto::BlockRotation, i32, proto::BlockFace)> {
        self.placed.set(self.placement.is_some());
        self.placement
            .map(|(at, id, face)| (at, proto::BlockRotation::default(), id, face))
    }
    fn block(&self, pos: Pos) -> Option<i32> {
        (self.view.block)(pos)
    }
    fn cell(&self, pos: Pos) -> Option<(i32, proto::BlockRotation)> {
        (self.view.block)(pos).map(|b| (b, Default::default()))
    }
    fn base_of(&self, pos: Pos) -> Pos {
        pos
    }
    fn in_reach(&self, _held: Option<&str>, _pos: Pos) -> bool {
        true
    }
    fn place(&mut self, _r: &PlaceRequest) -> Option<bool> {
        Some(false)
    }
    fn break_block(
        &mut self,
        pos: Pos,
        _ctx: &Ctx,
        harvest: bool,
        soft_only: bool,
        _tool: Option<&str>,
        _match_tool: bool,
    ) -> bool {
        // Shown at once, before the server answers (a few at most).
        if self.hits.len() < 8 {
            self.hits.push((pos, harvest, soft_only));
        }
        true
    }
    fn door(&mut self, _pos: Pos, _horizontal: bool) -> bool {
        true
    }
    fn cancel(&mut self, _chain: i32, _fork: Option<proto::ForkedChainId>) {}
    fn set_active_slot(&mut self, _section: i32, _slot: i32) {}
    fn change_hotbar_slot(&mut self, _slot: i32) {}
    fn modify_inventory(&mut self, _m: &proto::ModifyInventoryInteraction, _ctx: &mut Ctx) -> bool {
        true
    }
    fn change_stats(&mut self, _s: &[(i32, f32)], _p: bool, _b: proto::ChangeStatBehaviour) {}
    fn apply_effect(&mut self, _on: Option<i32>, _effect: i32, _duration: Option<f32>) {}
    fn has_effect(&self, _on: Option<i32>, _effect: i32) -> bool {
        false
    }
    fn clear_effect(&mut self, _on: Option<i32>, _effect: i32) {}
    fn stat(&self, _index: i32) -> Option<(f32, f32, f32)> {
        // Not tracked yet: as if full.
        Some((100.0, 0.0, 100.0))
    }
    fn move_item(&mut self, _m: &Move) {}
    fn play(&mut self, _p: proto::PlayInteractionFor, _view: f64, _owner_too: bool) {}
    fn network_id(&self) -> i32 {
        self.view.network_id
    }
}

/// The face of a block a ray came in through, by its normal.
pub fn face(normal: [i32; 3]) -> proto::BlockFace {
    proto::BlockFace(match normal {
        [0, 1, 0] => 1,
        [0, -1, 0] => 2,
        [0, 0, -1] => 3,
        [0, 0, 1] => 4,
        [1, 0, 0] => 5,
        [-1, 0, 0] => 6,
        _ => 0,
    })
}

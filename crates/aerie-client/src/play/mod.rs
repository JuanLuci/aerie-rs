//! Playing in the world rather than flying a camera through it: the body
//! that walks with gravity among the blocks (`body`), what the crosshair
//! aims at (`ray`), breaking and placing through the interaction chains
//! (`act`), the items the server says the player has (`items`, `icons`),
//! and the hotbar, crosshair and inventory drawn over the world (`hud`).

pub mod act;
pub mod body;
pub mod cracks;
pub mod craft;
pub mod debug;
pub mod hud;
pub mod icons;
pub mod items;
pub mod outline;
pub mod predict;
pub mod ray;
#[cfg(test)]
mod rules;
pub mod script;
pub mod shapes;
pub mod stats;
pub mod time;
pub mod weather;

use std::collections::HashMap;

use aerie_assets::pack::Pack;
use aerie_protocol::proto;
use aerie_protocol::wire::Wire;
use glam::Vec3;

use crate::gfx::look_dir;
use crate::input::{Controls, Intent};
use crate::net::{Outbox, packet};
use crate::world::World;
use act::{Actor, OwnInteractions, Start, View};
use aerie_game::interaction::{
    ChainIds, ChainOrigin, Interaction, InteractionEnv, InteractionType, Press, RootInfo,
    StartOutcome, SyncQueue,
};
use body::{Body, CellBox, Wish};
use items::{HOTBAR, Items, UTILITY};
use ray::Hit;

/// Seconds the view takes to ease most of a step's rise in (it falls
/// behind by the rise, then catches up by this time constant).
const STEP_EASE: f64 = 0.05;
/// The eyes are this far above the feet.
pub const EYE_HEIGHT: f64 = 1.6;
/// How far blocks can be reached: in adventure, in creative.
const REACH: f64 = 5.0;
const REACH_CREATIVE: f64 = 10.0;
/// The camera's vertical field of view by default, in degrees.
pub const FOV_Y: f32 = 70.0;

static FOV: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static NO_HUD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The camera's vertical field of view in degrees (`--fov`).
pub fn fov_y() -> f32 {
    match FOV.load(std::sync::atomic::Ordering::Relaxed) {
        0 => FOV_Y,
        b => f32::from_bits(b),
    }
}

pub fn set_fov_y(degrees: f32) {
    FOV.store(
        degrees.clamp(20.0, 150.0).to_bits(),
        std::sync::atomic::Ordering::Relaxed,
    );
}

/// Whether nothing is drawn over the world (`--no-hud`, for comparing
/// pictures of it).
pub fn hud_hidden() -> bool {
    NO_HUD.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn hide_hud(hidden: bool) {
    NO_HUD.store(hidden, std::sync::atomic::Ordering::Relaxed);
}
/// The bindings the tick polls (spec client-09): break (primary), place
/// (secondary), use, pick, the first ability, dodge. One type at most a
/// tick each, so their order hardly matters. Abilities 2 to 4 have no
/// key: no item uses them.
const BINDINGS: [InteractionType; 6] = [
    InteractionType::Primary,
    InteractionType::Secondary,
    InteractionType::Use,
    InteractionType::Pick,
    InteractionType::Ability1,
    InteractionType::Dodge,
];

/// The passive types, polled every tick without a button (spec
/// client-09): the main-hand item, the off-hand (utility) item, and each
/// armour piece.
const PASSIVES: [InteractionType; 2] = [InteractionType::Held, InteractionType::HeldOffhand];

/// The bindings' state between ticks: pressed since the last tick (kept
/// until a tick takes it), and down now.
#[derive(Clone, Copy, Debug, Default)]
struct Buttons {
    fresh: [bool; BINDINGS.len()],
    down: [bool; BINDINGS.len()],
}

/// The protocol's interaction type for one of the input's.
fn wire_type(ty: InteractionType) -> proto::InteractionType {
    proto::InteractionType(ty.wire() as i32)
}

/// The rest of the client as the interaction input sees it: the roots
/// come from the chain runner's registries, in spec client-09's order;
/// the runner runs one chain at a time, so a running chain refuses a new
/// one.
struct Env<'a> {
    actor: &'a Actor,
    own: Option<&'a OwnInteractions>,
}

impl InteractionEnv for Env<'_> {
    fn root_interaction(&self, ty: InteractionType, item_id: Option<&str>) -> Option<RootInfo> {
        let id = self.actor.root_for(wire_type(ty), item_id, self.own)?;
        let settings = self.actor.root_settings(id);
        Some(RootInfo {
            id,
            operation_count: self.actor.operation_count(id),
            require_new_click: settings.require_new_click,
            click_queuing_timeout: settings.click_queuing_timeout,
        })
    }
    fn rules_allow(&self, _ty: InteractionType, _root: &RootInfo) -> bool {
        !self.actor.busy()
    }
    fn cooldown_ready(&self, _root: &RootInfo) -> bool {
        // The runner keeps the cooldowns of the chains it runs.
        true
    }
}

/// What a block type is to the body and the crosshair.
#[derive(Clone, Copy, Default)]
struct Kind {
    /// It stops the body.
    solid: bool,
    /// The crosshair stops at it (anything drawn).
    aimable: bool,
}

/// A block that can be used (its own `Use` interaction): the hint the
/// game shows for it and the item it is (for the hint's name).
#[derive(Clone, Debug, Default)]
pub struct Usable {
    pub hint: Option<String>,
    pub item: Option<String>,
}

/// What a blow does at once, before the server answers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Blow {
    /// The block goes (Creative; a soft block or a harvest).
    Breaks,
    /// Its hit effects play; the block waits for the server.
    Hits,
    /// The item cannot gather it: nothing.
    Nothing,
}

/// What breaking a block type takes (`Gathering`).
#[derive(Clone, Debug, Default)]
pub struct Gather {
    /// `Breaking.GatherType`: the tools that gather it.
    pub ty: Option<String>,
    /// `Soft`: goes in one blow; `true` when weapons may break it too.
    pub soft: Option<bool>,
    /// `Harvest`: picked in one go.
    pub harvest: bool,
}

pub struct Play {
    pub body: Body,
    pub items: Items,
    pub creative: bool,
    network_id: i32,
    kinds: HashMap<u16, Kind>,
    /// The block types that can be used, by id.
    usable: HashMap<u16, Usable>,
    gather: HashMap<u16, Gather>,
    /// Cells the server reported a blow on (block damage going down).
    pub damage_hits: Vec<[i32; 3]>,
    /// The hit flash, the low-health vignette and the low-health audio
    /// cut (spec client-20).
    pub feedback: aerie_game::damage::DamageFeedback,
    /// The health last seen, to see it drop.
    last_health: Option<f32>,
    /// Block shapes (hitboxes) for the outline.
    pub shapes: shapes::Shapes,
    /// Damaged blocks and their crack decals.
    /// A container window open (a chest): its id (its slots are the
    /// section of that id) and the block's item, for its title.
    pub container: Option<(i32, Option<String>)>,
    pub cracks: cracks::Cracks,
    /// The frame rate, its graph and the debug screen.
    pub perf: debug::Perf,
    /// The debug screen's lines (made by the app, which holds the world).
    pub debug_lines: Vec<String>,
    /// The time of day.
    pub clock: time::Clock,
    /// The weathers and the one in use (spec client-21).
    pub weathers: weather::Weathers,
    /// The animations the player plays holding an item, by their id
    /// (`UpdateItemPlayerAnimations`): animation name to its first-person
    /// file, speed and looping.
    pub item_anims: HashMap<String, HashMap<String, (String, f32, bool)>>,
    /// The same sets' third-person files (the whole body, by movement
    /// state: Idle, Walk, Run...), shared with the models.
    pub item_anims_third: std::sync::Arc<crate::entities::ItemAnims>,
    pub predict: predict::Predict,
    /// The boxes of the block aimed at, in world coordinates (the outline).
    pub target_boxes: Option<([i32; 3], Vec<[f32; 6]>)>,
    /// What the block aimed at can be used for (shown under the crosshair).
    /// Names over entities: where (world, the top of the name), what.
    pub nameplates: Vec<(glam::Vec3, String)>,
    /// Damage numbers: where (world), the text, its colour and how far
    /// through its life (0..1).
    pub combat_texts: Vec<(glam::Vec3, String, [u8; 3], f32)>,
    /// Where the camera is and looks this frame (eye, yaw, pitch): the
    /// eyes, or behind the player in third person.
    pub camera: Option<(glam::Vec3, f32, f32)>,
    pub hint: Option<String>,
    /// The prompt was tapped (touch): use the block.
    pub use_tapped: bool,
    actor: Actor,
    pub icons: icons::Icons,
    out: Outbox,
    /// What the crosshair (or the finger) aims at.
    pub target: Option<Hit>,
    /// The entity aimed at, when one is nearer than the block (spec
    /// client-05): its network id, where the ray met it, the side.
    pub target_entity: Option<(i32, [f32; 3], [f32; 3])>,
    /// The other entities' hitboxes in the world (network id, min x, y, z,
    /// max x, y, z), given by the app each frame.
    pub entity_boxes: Vec<(i32, [f32; 6])>,
    /// Where the inventory's character preview is, in pixels (x, y, w, h),
    /// while the inventory shows it: the renderer draws the player's own
    /// model there.
    pub preview: Option<[f32; 4]>,
    /// The camera button was tapped: first and third person swap.
    pub camera_toggle: bool,
    /// The inventory screen is open; a slot picked on it (section, slot).
    pub inventory_open: bool,
    pub picked: Option<(i32, i32)>,
    /// Where the HUD's buttons were drawn last (pixels).
    pub hud_hits: Vec<(crate::ui::Rect, hud::Hit)>,
    /// The body has been placed by the server (until then it waits).
    pub placed: bool,
    /// A hotbar slot asked for, waiting for the chain that runs to end.
    pending_slot: Option<i32>,
    /// Health, stamina and the other stats of the player.
    pub stats: stats::Stats,
    /// The chat's lines, newest last, with when they came.
    pub chat_lines: Vec<(Vec<aerie_game::markup::Run>, std::time::Instant)>,
    /// The hotbar slot last drawn and since when (the held item's name shows a moment).
    pub hud_slot: (i32, Option<std::time::Instant>),
    /// The game's interface documents, pictures and texts (from the assets).
    pub ui: crate::uidoc::Library,
    /// The inventory screen, built for the slot counts it was made for.
    pub inventory_screen: Option<(crate::uidoc::page::Page, (i32, i32, i32, i32, i32))>,
    /// A page the server opened (spec 33), and its controls' paths by hit.
    pub page: Option<crate::uidoc::page::Page>,
    pub page_paths: Vec<Vec<usize>>,
    /// The player's name (the inventory's title).
    pub name: String,
    /// The pointer was last given to a screen (not the camera).
    pub pointer_shown: bool,
    /// The line being typed into the chat, while the chat is open.
    pub chat_input: Option<String>,
    /// The chat was open last frame (the phone's keyboard follows it).
    pub chat_shown: bool,
    /// The pause menu is open (its page, built once).
    pub paused: bool,
    pub pause_page: Option<crate::uidoc::page::Page>,
    /// The player chose to leave the world (the app goes back to its menus).
    pub leave: bool,
    /// The player asked for the touch controls' settings (the app opens them).
    pub touch_settings: bool,
    /// Pocket crafting: the recipes and the one chosen.
    pub crafting: craft::Crafting,
    /// The pocket crafting window is open on the server (with the inventory).
    pocket_open: bool,
    /// Block effects the player caused this frame: the block, the event
    /// (`particles::event`), where.
    pub fx: Vec<(u16, usize, Vec3)>,
    /// Seconds to the next step's effect.
    step_clock: f32,
    /// On the ground last tick, and the speed of the fall under way.
    was_on_ground: bool,
    fall_speed: f64,
    /// The fixed 60 Hz tick (spec client-08): movement and interactions
    /// run in it, the camera is drawn between its last two positions.
    pub ticker: aerie_game::FixedTicker,
    /// The feet at the start of the last tick (the camera eases from there).
    prev_feet: [f64; 3],
    /// The bindings polled by the tick; a press waits for it (a frame may
    /// run no tick at all).
    buttons: Buttons,
    /// What a tap that places aimed at (the finger, not the crosshair).
    tap_target: Option<Option<Hit>>,
    /// Interaction input (spec client-09): per-type new-click state, the
    /// chain ids, the click queue.
    interaction: Interaction,
    /// The chain syncs of a tick, sent as one packet at its end.
    syncs: SyncQueue<proto::SyncInteractionChain>,
    /// The player entity's own interactions, when the server set them.
    own_interactions: Option<OwnInteractions>,
    /// Ticks run (the clock queued clicks are aged by).
    ticks: u64,
    /// How far the view still sits below the eyes after a step up, at the
    /// end of the last tick and the one before (it eases the rise in).
    view_drop: f64,
    prev_view_drop: f64,
    /// The movement the tick reports to the server (spec client-17).
    movement: aerie_game::MovementSender<proto::MovementStates>,
}

/// How many chat lines are kept.
const CHAT_KEPT: usize = 100;

impl Play {
    pub fn new(out: Outbox, pack: Option<Pack>, ui_pack: Option<Pack>, feet: [f64; 3]) -> Self {
        Self {
            body: Body::new(feet),
            items: Items::default(),
            creative: false,
            network_id: 0,
            kinds: HashMap::new(),
            usable: HashMap::new(),
            gather: HashMap::new(),
            damage_hits: Vec::new(),
            feedback: Default::default(),
            last_health: None,
            shapes: shapes::Shapes::default(),
            cracks: cracks::Cracks::default(),
            perf: debug::Perf::default(),
            debug_lines: Vec::new(),
            container: None,
            clock: time::Clock::default(),
            weathers: weather::Weathers::default(),
            item_anims: HashMap::new(),
            item_anims_third: Default::default(),
            predict: predict::Predict::default(),
            target_boxes: None,
            hint: None,
            nameplates: Vec::new(),
            combat_texts: Vec::new(),
            camera: None,
            use_tapped: false,
            actor: Actor::default(),
            icons: icons::Icons::new(pack),
            out,
            target: None,
            target_entity: None,
            entity_boxes: Vec::new(),
            preview: None,
            camera_toggle: false,
            inventory_open: false,
            picked: None,
            hud_hits: Vec::new(),
            placed: false,
            pending_slot: None,
            stats: stats::Stats::default(),
            chat_lines: Vec::new(),
            hud_slot: (-1, None),
            ui: crate::uidoc::Library::new(ui_pack),
            inventory_screen: None,
            page: None,
            page_paths: Vec::new(),
            name: String::new(),
            pointer_shown: false,
            chat_input: None,
            chat_shown: false,
            paused: false,
            pause_page: None,
            leave: false,
            touch_settings: false,
            crafting: craft::Crafting::default(),
            pocket_open: false,
            fx: Vec::new(),
            step_clock: 0.0,
            was_on_ground: true,
            fall_speed: 0.0,
            ticker: aerie_game::FixedTicker::default(),
            prev_feet: feet,
            buttons: Buttons::default(),
            tap_target: None,
            interaction: Interaction::default(),
            syncs: SyncQueue::default(),
            own_interactions: None,
            ticks: 0,
            movement: aerie_game::MovementSender::default(),
            view_drop: 0.0,
            prev_view_drop: 0.0,
        }
    }

    fn send<T: Wire>(&self, id: u32, m: &T) {
        match packet(id, m) {
            Ok(w) => {
                let _ = self.out.send(w);
            }
            Err(e) => log::warn!("packet {id} not sent: {e}"),
        }
    }

    /// Tells the server about its page: an acknowledgement, a control's
    /// data, or that the player closed it.
    pub fn page_event(&self, t: proto::CustomPageEventType, data: Option<String>) {
        self.send(219, &proto::CustomPageEvent { r#type: t, data });
    }

    /// Closes the server's page, when it lets the player.
    pub fn dismiss_page(&mut self) -> bool {
        match &self.page {
            Some(p) if p.can_dismiss => {
                self.page = None;
                self.page_event(proto::CustomPageEventType::DISMISS, None);
                true
            }
            _ => false,
        }
    }

    /// A screen over the world wants the pointer (inventory, a page).
    pub fn wants_pointer(&self) -> bool {
        self.inventory_open || self.page.is_some() || self.chat_input.is_some() || self.paused
    }

    /// Opens the chat to type in, starting with `text` (`/` for a command).
    pub fn open_chat(&mut self, text: &str) {
        if self.page.is_none() {
            self.inventory_open = false;
            self.chat_input = Some(text.to_owned());
        }
    }

    /// Sends what was typed (when anything) and closes the chat.
    pub fn send_chat(&mut self) {
        if let Some(t) = self.chat_input.take() {
            let t = t.trim();
            if !t.is_empty() {
                self.chat(t);
            }
        }
    }

    /// The pocket crafting window follows the inventory screen.
    fn sync_pocket(&mut self) {
        // A bench's window closes with the screen it opened.
        if !self.inventory_open
            && let Some(b) = self.crafting.bench.take()
        {
            self.send(202, &proto::CloseWindow { id: b.window });
            self.crafting.selected = None;
            self.inventory_screen = None;
        }
        // A chest's window too.
        if !self.inventory_open
            && let Some((id, _)) = self.container.take()
        {
            self.send(202, &proto::CloseWindow { id });
            self.items.sections.remove(&id);
            self.inventory_screen = None;
        }
        if self.crafting.bench.is_some() || self.container.is_some() {
            return;
        }
        if self.inventory_open == self.pocket_open {
            return;
        }
        self.pocket_open = self.inventory_open;
        if self.pocket_open {
            self.send(
                204,
                &proto::ClientOpenWindow {
                    r#type: proto::WindowType::POCKET_CRAFTING,
                },
            );
        } else {
            self.send(202, &proto::CloseWindow { id: craft::WINDOW });
        }
    }

    /// Crafts the chosen recipe once.
    pub fn craft(&self) {
        if let Some(r) = self.crafting.chosen() {
            log::info!("crafting {}", r.id);
            self.send(203, &craft::craft_action(self.crafting.window(), &r.id, 1));
        }
    }

    /// What the block aimed at can be used for, as the game words it
    /// (`Press [F] to open Workbench`), with `key` for the key's name.
    pub fn use_hint(&self, world: &World, key: &str) -> Option<String> {
        let t = self.target?;
        let id = world.block(t.cell[0], t.cell[1], t.cell[2])?;
        let u = self.usable.get(&id)?;
        let name = u
            .item
            .as_deref()
            .map(|i| self.item_name(i))
            .unwrap_or_default();
        let params = [
            ("key".to_string(), key.to_string()),
            ("name".to_string(), name),
        ];
        let hint = u
            .hint
            .as_deref()
            .unwrap_or("server.interactionHints.generic");
        let key_full = if hint.starts_with("server.") {
            hint.to_owned()
        } else {
            format!("server.{hint}")
        };
        Some(self.ui.text(&key_full, &params))
    }

    /// An item's name in the game's texts, else made from its id.
    pub fn item_name(&self, id: &str) -> String {
        let key = format!("server.items.{id}.name");
        if self.ui.has_text(&key) {
            self.ui.text(&key, &[])
        } else {
            items::display_name(id)
        }
    }

    /// Says `text` in the chat (a command when it starts with `/`).
    pub fn chat(&self, text: &str) {
        self.send(
            211,
            &proto::ChatMessage {
                message: Some(text.to_owned()),
            },
        );
    }

    /// The player's own entity.
    pub fn network_id(&self) -> i32 {
        self.network_id
    }

    /// A packet of the game (`net::Event::Packet`).
    pub fn packet(&mut self, id: u32, p: &[u8]) {
        self.actor.registry(id, p);
        let r: anyhow::Result<()> = (|| {
            match id {
                40 => {
                    let (m, _) = proto::UpdateBlockTypes::decode(p, 0)?;
                    if m.r#type == proto::UpdateType::INIT {
                        self.kinds.clear();
                        self.usable.clear();
                    }
                    for (i, b) in m.block_types.iter().flatten() {
                        let solid = b.material == proto::BlockMaterial::SOLID;
                        let kind = Kind {
                            solid,
                            aimable: solid || b.draw_type != proto::DrawType::EMPTY,
                        };
                        self.kinds.insert(*i as u16, kind);
                        // The outline and aiming use the collision hitbox.
                        self.shapes.set_block_hitbox(*i as u16, b.hitbox);
                        self.cracks
                            .set_block_decal(*i as u16, b.block_breaking_decal_id.as_deref());
                        use proto::ShaderType as S;
                        let fluidish = b
                            .shader_effect
                            .iter()
                            .flatten()
                            .any(|s| matches!(*s, S::ICE | S::WATER | S::LAVA | S::SLIME));
                        self.cracks.set_fluidish(*i as u16, fluidish);
                        let uses = b
                            .interactions
                            .iter()
                            .flatten()
                            .any(|(t, _)| *t == proto::InteractionType::USE);
                        if uses {
                            self.usable.insert(
                                *i as u16,
                                Usable {
                                    hint: b.interaction_hint.clone(),
                                    item: b.item.clone(),
                                },
                            );
                        } else {
                            self.usable.remove(&(*i as u16));
                        }
                        let g = b.gathering.as_ref();
                        self.gather.insert(
                            *i as u16,
                            Gather {
                                ty: g
                                    .and_then(|g| g.breaking.as_ref())
                                    .and_then(|b| b.gather_type.clone()),
                                soft: g
                                    .and_then(|g| g.soft.as_ref())
                                    .map(|s| s.is_weapon_breakable),
                                harvest: g.is_some_and(|g| g.harvest.is_some()),
                            },
                        );
                    }
                }
                54 => self
                    .items
                    .update_types(&proto::UpdateItems::decode(p, 0)?.0),
                72 => self
                    .stats
                    .update_types(&proto::UpdateEntityStatTypes::decode(p, 0)?.0),
                161 => {
                    let m = proto::EntityUpdates::decode(p, 0)?.0;
                    self.own_interactions_from(&m);
                    self.stats.update_entities(&m, self.network_id);
                }
                59 => self
                    .crafting
                    .update_resources(&proto::UpdateResourceTypes::decode(p, 0)?.0),
                60 => self
                    .crafting
                    .update_recipes(&proto::UpdateRecipes::decode(p, 0)?.0),
                228 => self
                    .crafting
                    .update_known(&proto::UpdateKnownRecipes::decode(p, 0)?.0),
                145 => {
                    let m = proto::UpdateTimeSettings::decode(p, 0)?.0;
                    self.clock.settings(&m);
                    self.weathers.settings(&m);
                }
                52 => {
                    let m = proto::UpdateItemPlayerAnimations::decode(p, 0)?.0;
                    let third = std::sync::Arc::make_mut(&mut self.item_anims_third);
                    if m.r#type == proto::UpdateType::INIT {
                        self.item_anims.clear();
                        third.clear();
                    }
                    for (id, a) in m.item_player_animations.into_iter().flatten() {
                        if m.r#type == proto::UpdateType::REMOVE {
                            self.item_anims.remove(&id);
                            third.remove(&id);
                            continue;
                        }
                        let set3 = a
                            .animations
                            .iter()
                            .filter_map(|(name, x)| {
                                let speed = if x.speed > 0.0 { x.speed } else { 1.0 };
                                Some((name.clone(), (x.third_person.clone()?, speed, x.looping)))
                            })
                            .collect();
                        third.insert(id.clone(), set3);
                        let set = a
                            .animations
                            .into_iter()
                            .filter_map(|(name, x)| {
                                let speed = if x.speed > 0.0 { x.speed } else { 1.0 };
                                Some((name, (x.first_person?, speed, x.looping)))
                            })
                            .collect();
                        self.item_anims.insert(id, set);
                    }
                }
                47 => self
                    .weathers
                    .update_types(&proto::UpdateWeathers::decode(p, 0)?.0),
                149 => self
                    .weathers
                    .on_packet(&proto::UpdateWeather::decode(p, 0)?.0),
                146 => self.clock.time(&proto::UpdateTime::decode(p, 0)?.0),
                45 => self
                    .cracks
                    .update_decals(&proto::UpdateBlockBreakingDecals::decode(p, 0)?.0),
                117 => {
                    let m = proto::UpdateBlockDamages::decode(p, 0)?.0;
                    for c in &m.cmds {
                        let i = c.index as u16 as i32;
                        let (x, z, y) = (i & 31, (i >> 5) & 31, i >> 10);
                        let at = [m.x * 32 + x, m.y * 32 + y, m.z * 32 + z];
                        self.predict.damage(at, c.damage);
                        if c.delta < 0.0 {
                            self.damage_hits.push(at);
                            self.cracks.hit(at);
                        }
                    }
                    self.cracks.damages(&m);
                }
                144 => {
                    let m = proto::UpdateBlockDamage::decode(p, 0)?.0;
                    if let Some(b) = &m.block_position {
                        self.predict.damage([b.x, b.y, b.z], m.damage);
                        if m.delta < 0.0 {
                            self.damage_hits.push([b.x, b.y, b.z]);
                            self.cracks.hit([b.x, b.y, b.z]);
                        }
                    }
                    self.cracks.damage(&m);
                }
                41 => self
                    .shapes
                    .update_hitboxes(&proto::UpdateBlockHitboxes::decode(p, 0)?.0),
                100 => self.network_id = proto::SetClientId::decode(p, 0)?.0.client_id,
                110 => {
                    let m = proto::UpdateMovementSettings::decode(p, 0)?
                        .0
                        .movement_settings;
                    self.body.auto_jump = body::AutoJumpSettings {
                        max_angle: m.auto_jump_obstacle_max_angle as f64,
                        effect: m.auto_jump_obstacle_effect_duration as f64,
                        sprint_effect: m.auto_jump_obstacle_sprint_effect_duration as f64,
                        speed_loss: m.auto_jump_obstacle_speed_loss as f64,
                        sprint_speed_loss: m.auto_jump_obstacle_sprint_speed_loss as f64,
                    };
                }
                101 => {
                    let m = proto::SetGameMode::decode(p, 0)?.0;
                    self.creative = m.game_mode == proto::GameMode::CREATIVE;
                    log::info!(
                        "game mode: {}",
                        if self.creative {
                            "creative"
                        } else {
                            "adventure"
                        }
                    );
                }
                170 => self
                    .items
                    .update_inventory(&proto::UpdatePlayerInventory::decode(p, 0)?.0),
                177 => {
                    let m = proto::SetActiveSlot::decode(p, 0)?.0;
                    log::debug!(
                        "server: active slot {} of {}",
                        m.active_slot,
                        m.inventory_section_id
                    );
                    self.items.set_active(m.inventory_section_id, m.active_slot);
                }
                210 => {
                    let m = proto::ServerMessage::decode(p, 0)?.0;
                    if let Some(m) = &m.message {
                        let runs = message_runs(&self.ui, m, &Default::default());
                        let text: String = runs.iter().map(|r| r.text.as_str()).collect();
                        log::info!("server says: {text}");
                        self.chat_lines.push((runs, std::time::Instant::now()));
                        if self.chat_lines.len() > CHAT_KEPT {
                            self.chat_lines.remove(0);
                        }
                    }
                }
                200 => {
                    let m = proto::OpenWindow::decode(p, 0)?.0;
                    use proto::WindowType as W;
                    let recipes = matches!(
                        m.window_type,
                        W::BASIC_CRAFTING | W::DIAGRAM_CRAFTING | W::STRUCTURAL_CRAFTING
                    );
                    let bench = m
                        .window_data
                        .as_deref()
                        .filter(|_| recipes)
                        .and_then(|d| craft::Bench::parse(m.id, d));
                    log::info!("window {} opened: {:?}", m.id, m.window_type);
                    if m.window_type == W::CONTAINER {
                        // A chest: its slots beside the player's.
                        if self.pocket_open {
                            self.send(202, &proto::CloseWindow { id: craft::WINDOW });
                            self.pocket_open = false;
                        }
                        let item = m
                            .window_data
                            .as_deref()
                            .and_then(|d| serde_json::from_str::<serde_json::Value>(d).ok())
                            .and_then(|v| {
                                v.get("blockItemId")
                                    .or_else(|| v.get("itemId"))
                                    .and_then(|x| x.as_str())
                                    .map(str::to_owned)
                            });
                        let sec = m
                            .inventory
                            .as_ref()
                            .map(items::Section::of)
                            .unwrap_or_default();
                        self.items.sections.insert(m.id, sec);
                        self.items.version += 1;
                        self.container = Some((m.id, item));
                        self.inventory_screen = None;
                        self.inventory_open = true;
                        self.picked = None;
                    }
                    if let Some(b) = bench {
                        // The pocket window gives way to the bench's.
                        if self.pocket_open {
                            self.send(202, &proto::CloseWindow { id: craft::WINDOW });
                            self.pocket_open = false;
                        }
                        self.crafting.bench = Some(b);
                        self.crafting.selected = None;
                        self.inventory_screen = None;
                        self.inventory_open = true;
                        self.picked = None;
                    }
                }
                201 => {
                    let m = proto::UpdateWindow::decode(p, 0)?.0;
                    if self.container.as_ref().is_some_and(|c| c.0 == m.id)
                        && let Some(inv) = &m.inventory
                    {
                        self.items.sections.insert(m.id, items::Section::of(inv));
                        self.items.version += 1;
                    }
                }
                202 => {
                    let m = proto::CloseWindow::decode(p, 0)?.0;
                    if self.container.as_ref().is_some_and(|c| c.0 == m.id) {
                        self.container = None;
                        self.items.sections.remove(&m.id);
                        self.inventory_open = false;
                        self.inventory_screen = None;
                    }
                    if self
                        .crafting
                        .bench
                        .as_ref()
                        .is_some_and(|b| b.window == m.id)
                    {
                        self.crafting.bench = None;
                        self.inventory_open = false;
                        self.inventory_screen = None;
                    }
                }
                216 => {
                    let m = proto::SetPage::decode(p, 0)?.0;
                    log::debug!("server: page {:?}", m.page);
                    if m.page != proto::Page::CUSTOM {
                        self.page = None;
                    }
                }
                218 => {
                    let m = proto::CustomPage::decode(p, 0)?.0;
                    if m.is_initial || self.page.is_none() {
                        self.page = Some(crate::uidoc::page::Page::default());
                    }
                    if let Some(page) = self.page.as_mut() {
                        page.apply(&self.ui, &m);
                    }
                    self.inventory_open = false;
                    self.page_event(proto::CustomPageEventType::ACKNOWLEDGE, None);
                }
                290 => {
                    let m = proto::SyncInteractionChains::decode(p, 0)?.0;
                    log::debug!("server chains: {m:?}");
                    // Our chain ids go on from the highest the server took.
                    let top = m.updates.iter().map(|u| u.chain_id).max();
                    if let Some(top) = top.filter(|t| *t > self.interaction.chain_ids.last()) {
                        self.interaction.chain_ids = ChainIds::after(top);
                    }
                }
                _ => {}
            }
            Ok(())
        })();
        if let Err(e) = r {
            log::warn!("packet {id} not understood: {e:#}");
        }
    }

    /// The server put the player at `feet` (looking `look`, when it says).
    pub fn teleport(&mut self, feet: [f64; 3], look: Option<(f32, f32)>, c: &mut Controls) {
        self.body.feet = feet;
        self.prev_feet = feet;
        self.view_drop = 0.0;
        self.prev_view_drop = 0.0;
        self.body.vel = [0.0; 3];
        self.movement.reset();
        self.placed = true;
        if let Some((yaw, pitch)) = look
            && yaw.is_finite()
            && pitch.is_finite()
        {
            c.yaw = yaw;
            c.pitch = pitch.clamp(-1.55, 1.55);
        }
        c.pos = self.eye_of(feet);
    }

    fn eye_of(&self, feet: [f64; 3]) -> [f64; 3] {
        [feet[0], feet[1] + EYE_HEIGHT, feet[2]]
    }

    fn kind(&self, world: &World, x: i32, y: i32, z: i32) -> Option<Kind> {
        let id = world.block(x, y, z)?;
        Some(if id == 0 {
            Kind::default()
        } else {
            // A type not described yet: a block all the same.
            self.kinds.get(&id).copied().unwrap_or(Kind {
                solid: true,
                aimable: true,
            })
        })
    }

    /// Whether a cell stops what moves through the world.
    pub fn is_solid(&self, world: &World, x: i32, y: i32, z: i32) -> bool {
        self.kind(world, x, y, z).is_some_and(|k| k.solid)
    }

    /// The block under the feet, and where its effects start.
    fn ground(&self, world: &World) -> Option<(u16, Vec3)> {
        let f = self.body.feet;
        let (x, y, z) = (
            f[0].floor() as i32,
            (f[1] - 0.05).floor() as i32,
            f[2].floor() as i32,
        );
        let id = world.block(x, y, z).filter(|&b| b != 0)?;
        Some((id, Vec3::new(f[0] as f32, f[1] as f32, f[2] as f32)))
    }

    /// The effects of the body's steps and landings (the block's particle
    /// set says which it has).
    fn body_fx(&mut self, dt: f32, i: &Intent, world: &World) {
        let b = &self.body;
        let landed = b.on_ground && !self.was_on_ground && !b.flying;
        let fall = self.fall_speed;
        self.was_on_ground = b.on_ground;
        self.fall_speed = if b.on_ground { 0.0 } else { -b.vel[1] };
        if landed && fall > 5.0 {
            if let Some((id, at)) = self.ground(world) {
                let ev = if fall > 15.0 {
                    crate::particles::event::HARD_LAND
                } else {
                    crate::particles::event::SOFT_LAND
                };
                self.fx.push((id, ev, at));
            }
        }
        let moving = (i.forward != 0.0 || i.right != 0.0) && b.on_ground && !b.flying;
        if !moving {
            self.step_clock = 0.0;
            return;
        }
        self.step_clock -= dt;
        if self.step_clock > 0.0 {
            return;
        }
        // Moving normally is running to the block effects; the slow walk
        // has none here.
        let (ev, every) = if i.sprint {
            (crate::particles::event::SPRINT, 0.22)
        } else {
            (crate::particles::event::RUN, 0.32)
        };
        self.step_clock = every;
        if let Some((id, at)) = self.ground(world) {
            self.fx.push((id, ev, at));
        }
    }

    /// What the body reports to the server: what it is doing (spec 32).
    pub fn states(&self, i: &Intent) -> proto::MovementStates {
        let moving = i.forward != 0.0 || i.right != 0.0;
        let b = &self.body;
        proto::MovementStates {
            idle: !moving && b.on_ground,
            horizontal_idle: !moving,
            jumping: b.jumping,
            flying: b.flying,
            walking: moving && !i.sprint,
            running: moving && i.sprint,
            sprinting: moving && i.sprint && !b.flying,
            falling: !b.on_ground && !b.flying && b.vel[1] < 0.0,
            on_ground: b.on_ground,
            ..Default::default()
        }
    }

    /// The feet drawn this frame: between the last two ticks by `alpha`.
    pub fn drawn_feet(&self, alpha: f32) -> [f64; 3] {
        let a = alpha.clamp(0.0, 1.0) as f64;
        std::array::from_fn(|k| self.prev_feet[k] + (self.body.feet[k] - self.prev_feet[k]) * a)
    }

    /// One frame (spec client-08's new frame): the fixed ticks the frame
    /// time adds up to (movement, interactions), then aiming with the
    /// camera placed between the last two ticks.
    /// The damage feedback for one frame: a drop in health flashes, low
    /// health draws the vignette (spec client-20). Health unknown (no
    /// stats yet, or dead and gone) shows nothing.
    fn feel_health(&mut self, dt: f32) {
        let h = self
            .stats
            .get("Health")
            .filter(|b| b.max > b.min)
            .map(|b| b.fraction());
        if let (Some(now), Some(was)) = (h, self.last_health)
            && now < was
        {
            self.feedback.hit(1.0);
        }
        self.last_health = h;
        // No heartbeat sound is known to the client yet: no pulse.
        self.feedback.update(dt, h.unwrap_or(1.0), false, false);
    }

    /// Drops `quantity` of the stack at `slot` of `section` on the ground
    /// (`DropItemStack`); the server's inventory update follows.
    pub fn drop_stack(&mut self, section: i32, slot: i32, quantity: i32) {
        if quantity <= 0 || self.items.stack(section, slot).is_none() {
            return;
        }
        log::info!("drop {quantity} from {section}:{slot}");
        self.send(
            174,
            &proto::DropItemStack {
                inventory_section_id: section,
                slot_id: slot,
                quantity,
            },
        );
    }

    /// The effects of the step the player's running chain is at.
    pub fn running_effects(&self) -> Option<&proto::InteractionEffects> {
        self.actor.running_effects()
    }

    pub fn update(&mut self, dt: f32, c: &mut Controls, world: &World, size: (f32, f32)) {
        self.clock.tick(dt as f64);
        self.cracks.tick(dt);
        self.feel_health(dt);
        // The ability button shows while the held item has one.
        let held = self.items.held().map(|s| s.id.clone());
        c.touch.has_ability = self
            .actor
            .root_for(
                proto::InteractionType::ABILITY1,
                held.as_deref(),
                self.own_interactions.as_ref(),
            )
            .is_some();
        if std::mem::take(&mut self.camera_toggle) {
            c.third_person = !c.third_person;
        }
        c.playing = true;
        c.touch.flying = self.body.flying;
        let i = c.take_actions();
        // G drops from the held slot (Ctrl+G the whole stack).
        if i.drop && !self.wants_pointer() {
            let slot = self.items.slot();
            if let Some(n) = self.items.held().map(|s| s.quantity) {
                self.drop_stack(HOTBAR, slot, if i.drop_all { n } else { 1 });
            }
        }
        if i.debug_screen {
            self.perf.screen = !self.perf.screen;
        }
        if i.debug_graph {
            self.perf.graph = !self.perf.graph;
        }
        if i.inventory && self.page.is_none() {
            self.inventory_open = !self.inventory_open;
            self.picked = None;
        }
        if i.fly {
            self.body.flying = !self.body.flying;
            self.body.vel[1] = 0.0;
        }
        self.select(&i);
        self.sync_pocket();
        // The bindings: presses wait for the next tick.
        let use_tapped = std::mem::take(&mut self.use_tapped);
        let down = [
            i.breaking,
            i.place_held,
            i.use_held,
            i.pick_held,
            i.ability1_held,
            i.dodge_held,
        ];
        let pressed = [
            i.break_pressed || (i.breaking && !self.buttons.down[0]),
            i.place > 0,
            i.use_block || use_tapped,
            i.pick || (i.pick_held && !self.buttons.down[3]),
            i.ability1 || (i.ability1_held && !self.buttons.down[4]),
            i.dodge || (i.dodge_held && !self.buttons.down[5]),
        ];
        for k in 0..BINDINGS.len() {
            self.buttons.fresh[k] |= pressed[k];
            self.buttons.down[k] = down[k];
        }
        if i.place > 0 && i.place_at.is_some() {
            self.tap_target = Some(self.aim(world, c, i.place_at, size));
        }
        // Fixed ticks, then the interpolation alpha.
        let ticks = self.ticker.advance(dt as f64);
        for _ in 0..ticks {
            self.tick(&i, (c.yaw, c.pitch), world);
        }
        if self.placed {
            let alpha = self.ticker.alpha();
            let mut eye = self.eye_of(self.drawn_feet(alpha));
            let a = alpha as f64;
            eye[1] -= self.prev_view_drop + (self.view_drop - self.prev_view_drop) * a;
            c.pos = eye;
        }
        // What is aimed at: through the finger that holds or taps, else the
        // crosshair.
        let at = if i.breaking { i.break_at } else { i.place_at };
        self.target = self.aim(world, c, at, size);
        // Then entities, up to the block: the nearest wins over it.
        self.target_entity = self.aim_entity(c, at, size);
        if self.target_entity.is_some() {
            self.target = None;
        }
        let key = if c.touch_seen { "Use" } else { "F" };
        self.hint = self.use_hint(world, key);
        // The block aimed at, for its outline: its own cell (a filler
        // cell's block is drawn from there) and its turned hitbox.
        self.target_boxes = match self.target.filter(|_| self.shows_outline()) {
            Some(t) => {
                let [x, y, z] = t.cell;
                let off = crate::world::filler_offset(world.filler(x, y, z));
                let (x, y, z) = (x - off[0], y - off[1], z - off[2]);
                let id = world.block(x, y, z).unwrap_or(0);
                let rot = world.rotation(x, y, z);
                Some(([x, y, z], self.shapes.boxes(id, rot)))
            }
            None => None,
        };
        // Placements show before the server answers.
        for (p, id) in self.actor.places.drain(..) {
            let id = id as u16;
            let Some(was) = world.block(p.0, p.1, p.2) else {
                continue;
            };
            if self.shapes.one_cell(id) && world.filler(p.0, p.1, p.2) == 0 {
                let rot = world.rotation(p.0, p.1, p.2);
                self.predict.place([p.0, p.1, p.2], (was, 0, rot), id, 0);
            }
        }
        let held = self.items.held().map(|s| s.id.clone());
        // Each blow of a breaking chain on a block shows on the face aimed at.
        let hits: Vec<_> = self.actor.hits.drain(..).collect();
        for (cell, harvest, soft_only) in hits {
            let Some(id) = world.block(cell.0, cell.1, cell.2).filter(|&b| b != 0) else {
                continue;
            };
            let at = [cell.0, cell.1, cell.2];
            let rot = world.rotation(cell.0, cell.1, cell.2);
            let single = self.shapes.one_cell(id) && world.filler(cell.0, cell.1, cell.2) == 0;
            let centre = Vec3::new(
                cell.0 as f32 + 0.5,
                cell.1 as f32 + 0.5,
                cell.2 as f32 + 0.5,
            );
            // A harvest step only takes a block that is harvested, a soft
            // one only a soft block (a Use chain's step on a door is
            // neither): the rest is the server's to refuse.
            let g = self.gather.get(&id).cloned().unwrap_or_default();
            if (harvest && !g.harvest) || (soft_only && g.soft.is_none()) {
                continue;
            }
            match self.blow(id, held.as_deref()) {
                Blow::Breaks => {
                    if single {
                        self.predict.remove(at, (id, 0, rot));
                    }
                }
                Blow::Hits => {
                    self.fx.push((id, crate::particles::event::HIT, centre));
                    self.cracks.hit(at);
                }
                Blow::Nothing => {}
            }
        }
        self.predict.tick(dt, |a| world.block(a[0], a[1], a[2]));
    }

    /// One fixed tick (1/60 s): the body moves, then the interactions run
    /// and their syncs go out.
    fn tick(&mut self, i: &Intent, (yaw, pitch): (f32, f32), world: &World) {
        let dt = aerie_game::TICK_LENGTH as f32;
        self.prev_feet = self.body.feet;
        if self.placed {
            let wish = if self.wants_pointer() {
                Wish {
                    yaw: yaw as f64,
                    ..Wish::default()
                }
            } else {
                Wish {
                    forward: i.forward as f64,
                    right: i.right as f64,
                    up: i.up as f64,
                    yaw: yaw as f64,
                    sprint: i.sprint,
                    jump: i.jump,
                    auto_jump: true,
                }
            };
            let cells = |x, y, z, out: &mut Vec<CellBox>| self.cell_boxes(world, x, y, z, out);
            let loaded = |x, y, z| world.block(x, y, z).is_some();
            let mut b = self.body.clone();
            // Inside a block (put there, or a block placed on it): out on top.
            for _ in 0..4 {
                if !b.stuck(&cells) {
                    break;
                }
                b.feet[1] = b.feet[1].floor() + 1.0;
            }
            b.step(dt as f64, wish, &cells, &loaded);
            self.body = b;
            // A step up: the view eases over the rise (spec client-12).
            self.prev_view_drop = self.view_drop;
            let rise: f64 = self.body.stepped.iter().map(|s| s.rise).sum();
            self.view_drop = (self.view_drop + rise) * (-(dt as f64) / STEP_EASE).exp();
            if self.view_drop < 1e-3 {
                self.view_drop = 0.0;
            }
            // TODO(spec client-12): an auto-jump plays the StepWalk,
            // StepRun, StepSprint or StepCrouchWalk sound event; this
            // client has no sound yet.
            self.send_movement(i, yaw, pitch);
        }
        self.act(dt, world);
        if self.placed {
            self.body_fx(dt, i, world);
        }
    }

    /// What stops the body in a cell: the turned hitbox of a solid block
    /// (a filler cell: its block's, cut to the cell).
    fn cell_boxes(&self, world: &World, x: i32, y: i32, z: i32, out: &mut Vec<CellBox>) {
        if !self.is_solid(world, x, y, z) {
            return;
        }
        let filler = world.filler(x, y, z);
        let off = crate::world::filler_offset(filler);
        let (bx, by, bz) = (x - off[0], y - off[1], z - off[2]);
        let Some(id) = world.block(bx, by, bz) else {
            out.push([0.0, 0.0, 0.0, 1.0, 1.0, 1.0]);
            return;
        };
        let rot = world.rotation(bx, by, bz);
        for b in self.shapes.boxes(id, rot) {
            let mut c: CellBox = std::array::from_fn(|k| b[k] as f64 + off[k % 3] as f64);
            if filler != 0 {
                for k in 0..3 {
                    c[k] = c[k].max(0.0);
                    c[k + 3] = c[k + 3].min(1.0);
                }
                if (0..3).any(|k| c[k] >= c[k + 3]) {
                    continue;
                }
            }
            out.push(c);
        }
    }

    /// The network module's part of the tick (spec client-17): one
    /// `ClientMovement` when anything changed, with only what changed.
    fn send_movement(&mut self, i: &Intent, yaw: f32, pitch: f32) {
        let now = aerie_game::MovementSnapshot {
            position: self.body.feet,
            body: [yaw, 0.0, 0.0],
            look: [yaw, pitch, 0.0],
            states: self.states(i),
            mounted_to: 0,
            rider_states: None,
        };
        let Some(m) = self.movement.tick(&now, self.body.vel, self.body.wish) else {
            return;
        };
        let pos = |p: [f64; 3]| proto::Position {
            x: p[0],
            y: p[1],
            z: p[2],
        };
        let dir = |d: [f32; 3]| proto::Direction {
            yaw: d[0],
            pitch: d[1],
            roll: d[2],
        };
        self.send(
            108,
            &proto::ClientMovement {
                movement_states: m.movement_states,
                absolute_position: m.absolute_position.map(pos),
                body_orientation: m.body_orientation.map(dir),
                look_orientation: m.look_orientation.map(dir),
                wish_movement: m.wish_movement.map(pos),
                velocity: Some(proto::Vector3d {
                    x: m.velocity[0],
                    y: m.velocity[1],
                    z: m.velocity[2],
                }),
                mounted_to: m.mounted_to,
                rider_movement_states: m.rider_movement_states,
                ..Default::default()
            },
        );
    }

    /// Whether the aimed block's outline shows: always in Creative; in
    /// Adventure when the held item's `DisplayOutlines` is on or it is a
    /// block. With nothing in hand it shows too (not settled: spec
    /// client-01).
    fn shows_outline(&self) -> bool {
        if self.creative {
            return true;
        }
        match self.items.held() {
            None => true,
            Some(s) => self
                .items
                .types
                .get(&s.id)
                .is_none_or(|t| t.outlines || t.block.is_some()),
        }
    }

    /// What the player's blow with `held` does to a block of type `id`
    /// before the server answers (spec client-04).
    fn blow(&self, id: u16, held: Option<&str>) -> Blow {
        if self.creative {
            return Blow::Breaks;
        }
        let g = self.gather.get(&id).cloned().unwrap_or_default();
        let item = held.and_then(|h| self.items.types.get(h));
        let weapon = item.is_some_and(|t| t.weapon);
        if g.harvest || g.soft.is_some_and(|by_weapon| !weapon || by_weapon) {
            return Blow::Breaks;
        }
        let gathers = match (item, &g.ty) {
            (None, _) => held.is_none(),
            (Some(t), Some(ty)) => !t.weapon && t.gathers.iter().any(|x| x == ty),
            (Some(_), None) => false,
        };
        if gathers { Blow::Hits } else { Blow::Nothing }
    }

    /// The hotbar slot the keys, the wheel or a tap chose.
    fn select(&mut self, i: &Intent) {
        let n = self.items.hotbar_size();
        let cur = self.items.slot();
        let mut want = i.select.filter(|s| *s < n);
        if i.scroll != 0 {
            want = Some((cur + i.scroll).rem_euclid(n));
        }
        if let Some(s) = want {
            self.choose_slot(s);
        }
    }

    /// Makes hotbar slot `s` active: the hotbar changes through a swap
    /// chain (spec 18), started as soon as no other chain runs.
    pub fn choose_slot(&mut self, s: i32) {
        self.pending_slot = (s != self.items.slot()).then_some(s);
    }

    /// The slot shown as active: the one asked for, until its chain starts.
    pub fn shown_slot(&self) -> i32 {
        self.pending_slot.unwrap_or_else(|| self.items.slot())
    }

    /// Moves a stack between slots (spec 14): the server is told, and the
    /// inventory shows it at once.
    pub fn move_stack(&mut self, from: (i32, i32), to: (i32, i32)) {
        let Some(q) = self.items.stack(from.0, from.1).map(|s| s.quantity) else {
            return;
        };
        self.send(
            175,
            &proto::MoveItemStack {
                from_section_id: from.0,
                from_slot_id: from.1,
                quantity: q,
                to_section_id: to.0,
                to_slot_id: to.1,
            },
        );
        self.items.predict_move(from, q, to);
    }

    fn aim(
        &self,
        world: &World,
        c: &Controls,
        at: Option<[f32; 2]>,
        size: (f32, f32),
    ) -> Option<Hit> {
        if !self.placed || self.wants_pointer() {
            return None;
        }
        let dir = match at {
            Some(p) => screen_ray(c.yaw, c.pitch, p, size),
            None => look_dir(c.yaw, c.pitch),
        };
        // A cell stops the ray where it meets the block's turned hitbox (a
        // filler cell: its block's, from the block's own cell).
        ray::cast_boxes(
            c.aim_from.unwrap_or(c.pos),
            [dir.x as f64, dir.y as f64, dir.z as f64],
            self.reach(),
            |x, y, z| {
                if !self.kind(world, x, y, z).is_some_and(|k| k.aimable) {
                    return None;
                }
                let off = crate::world::filler_offset(world.filler(x, y, z));
                let (ox, oy, oz) = (x - off[0], y - off[1], z - off[2]);
                let id = world.block(ox, oy, oz)?;
                let rot = world.rotation(ox, oy, oz);
                let o = [ox as f32, oy as f32, oz as f32];
                Some(
                    self.shapes
                        .boxes(id, rot)
                        .into_iter()
                        .map(|b| std::array::from_fn(|k| b[k] + o[k % 3]))
                        .collect(),
                )
            },
        )
    }

    /// The entity the ray meets first, before the block aimed at (or the
    /// reach when there is none): its id, the point and the side.
    fn aim_entity(
        &self,
        c: &Controls,
        at: Option<[f32; 2]>,
        size: (f32, f32),
    ) -> Option<(i32, [f32; 3], [f32; 3])> {
        if !self.placed || self.wants_pointer() {
            return None;
        }
        let dir = match at {
            Some(p) => screen_ray(c.yaw, c.pitch, p, size),
            None => look_dir(c.yaw, c.pitch),
        }
        .normalize_or_zero();
        let d = [dir.x as f64, dir.y as f64, dir.z as f64];
        let limit = self.target.map_or(self.reach(), |t| t.distance);
        let mut best: Option<(f64, i32, [i32; 3])> = None;
        for (id, b) in &self.entity_boxes {
            if let Some((t, n)) = ray::ray_box(c.aim_from.unwrap_or(c.pos), d, *b, limit)
                && t > 0.0
                && best.is_none_or(|(bt, _, _)| t < bt)
            {
                best = Some((t, *id, n));
            }
        }
        best.map(|(t, id, n)| {
            let p = std::array::from_fn(|k| (c.aim_from.unwrap_or(c.pos)[k] + d[k] * t) as f32);
            (id, p, n.map(|v| v as f32))
        })
    }

    /// How far the player reaches (spec client-05): 5 blocks in
    /// Adventure, 10 in Creative, unless the held item's `UseDistance`
    /// says otherwise for the mode (no entry for it: nothing in reach).
    fn reach(&self) -> f64 {
        let base = if self.creative { REACH_CREATIVE } else { REACH };
        let mode = if self.creative {
            proto::GameMode::CREATIVE
        } else {
            proto::GameMode::ADVENTURE
        };
        let table = self
            .items
            .held()
            .and_then(|s| self.items.types.get(&s.id))
            .and_then(|t| t.use_distance.as_ref());
        match table {
            Some(t) => t
                .iter()
                .find(|(m, _)| *m == mode)
                .map_or(0.0, |(_, d)| *d as f64),
            None => base,
        }
    }

    fn view<'a>(&self, block: &'a dyn Fn((i32, i32, i32)) -> Option<i32>) -> View<'a> {
        View {
            creative: self.creative,
            slot: self.items.slot(),
            held: self.items.held().map(|s| s.id.clone()),
            movement: proto::MovementStates {
                on_ground: self.body.on_ground,
                idle: true,
                horizontal_idle: true,
                ..Default::default()
            },
            block,
            placement: None,
            network_id: self.network_id,
        }
    }

    /// The player entity's `InteractionsUpdate` (the first place a root
    /// is looked up).
    fn own_interactions_from(&mut self, m: &proto::EntityUpdates) {
        for u in m.updates.iter().flatten() {
            if u.network_id != self.network_id {
                continue;
            }
            let gone = u
                .removed
                .iter()
                .flatten()
                .any(|r| *r == proto::ComponentUpdateType::INTERACTIONS);
            if gone {
                self.own_interactions = None;
            }
            for c in u.updates.iter().flatten() {
                if let proto::ComponentUpdate::InteractionsUpdate(x) = c {
                    self.own_interactions = Some(OwnInteractions {
                        map: x.interactions.clone(),
                        override_all: x.override_all,
                    });
                }
            }
        }
    }

    /// The item and slots a chain starts with.
    fn origin(&self) -> ChainOrigin {
        ChainOrigin {
            item_id: self.items.held().map(|s| s.id.clone()),
            hotbar_slot: self.items.slot(),
            utility_slot: -1,
        }
    }

    /// The interaction module's tick (spec client-09): the bindings, fresh
    /// or held, start chains through the input rules; a queued click
    /// starts when no chain runs; the runner runs the chain; the tick's
    /// syncs go out as one packet.
    fn act(&mut self, dt: f32, world: &World) {
        let block = |p: (i32, i32, i32)| world.block(p.0, p.1, p.2).map(i32::from);
        let fresh = std::mem::take(&mut self.buttons.fresh);
        let down = self.buttons.down;
        let tap_target = self.tap_target.take();
        self.ticks += 1;
        if !self.actor.ready() {
            return;
        }
        if !self.wants_pointer() {
            for (k, ty) in BINDINGS.into_iter().enumerate() {
                let Some(press) = Press::from_button(fresh[k], down[k]) else {
                    continue;
                };
                let target = match ty {
                    InteractionType::Secondary => tap_target.unwrap_or(self.target),
                    _ => self.target,
                };
                self.try_start(ty, press, target, None, &block);
            }
        }
        // The passive types, as if held down (never queued): the held
        // item's, the off-hand item's, each armour piece's, only while no
        // chain runs (the runner runs one at a time, and the buttons came
        // first).
        if !self.wants_pointer() && !self.actor.busy() {
            let base = self.origin();
            let utility = self
                .items
                .stack(UTILITY, self.items.active_of(UTILITY))
                .map(|s| s.id.clone());
            for ty in PASSIVES {
                let item_id = match ty {
                    InteractionType::Held => base.item_id.clone(),
                    _ => utility.clone(),
                };
                if item_id.is_none() || self.actor.busy() {
                    continue;
                }
                let origin = ChainOrigin {
                    item_id,
                    ..base.clone()
                };
                self.try_start_from(origin, ty, Press::Held, None, None, &block);
            }
            let armour: Vec<(i32, String)> = self
                .items
                .sections
                .get(&items::ARMOR)
                .map(|s| s.slots.iter().map(|(i, st)| (*i, st.id.clone())).collect())
                .unwrap_or_default();
            for (slot, id) in armour {
                if self.actor.busy() {
                    break;
                }
                let origin = ChainOrigin {
                    item_id: Some(id),
                    ..base.clone()
                };
                let ty = InteractionType::Equipped;
                self.try_start_from(origin, ty, Press::Held, None, Some(slot), &block);
            }
        }
        // A hotbar key: a swap chain for the slot left (only through one
        // may the hotbar change), as soon as no chain runs.
        if let Some(s) = self.pending_slot {
            let ty = InteractionType::SwapFrom;
            match self.try_start(ty, Press::Fresh, None, Some(s), &block) {
                Some(true) => {
                    self.items.set_active(HOTBAR, s);
                    self.pending_slot = None;
                }
                // Refused while a chain runs: tried again next tick.
                None => {}
                Some(false) => {
                    log::warn!("no swap interaction for {:?}", self.origin().item_id);
                    self.pending_slot = None;
                }
            }
        }
        // A click refused while a chain ran starts once none runs.
        if !self.actor.busy() {
            let now = self.ticks as f64 * aerie_game::TICK_LENGTH;
            if let Some(click) = self.interaction.click_queue.take_ready(now, 1.0) {
                let target = self.target;
                self.try_start(click.ty, Press::Fresh, target, click.equip_slot, &block);
            }
        }
        let view = self.view(&block);
        if let Some(m) = self.actor.tick(dt, &view) {
            for u in m.updates {
                self.syncs.push(u);
            }
        }
        if let Some(batch) = self.syncs.drain() {
            if batch.dropped > 0 {
                log::warn!("{} chain syncs over the cap dropped", batch.dropped);
            }
            let m = proto::SyncInteractionChains {
                updates: batch.chains,
            };
            log::debug!("chains -> {m:?}");
            self.send(290, &m);
        }
    }

    /// Tries to start a chain of `ty` (spec client-09): `Some(true)` when
    /// it started, `None` when the running chain refused it (or its
    /// cooldown), `Some(false)` when there is nothing to run.
    fn try_start(
        &mut self,
        ty: InteractionType,
        press: Press,
        target: Option<Hit>,
        slot: Option<i32>,
        block: &dyn Fn((i32, i32, i32)) -> Option<i32>,
    ) -> Option<bool> {
        let origin = self.origin();
        self.try_start_from(origin, ty, press, target, slot, block)
    }

    /// [`Self::try_start`] for the item `origin` names (the off-hand item,
    /// an armour piece: the passive types).
    fn try_start_from(
        &mut self,
        origin: ChainOrigin,
        ty: InteractionType,
        press: Press,
        target: Option<Hit>,
        slot: Option<i32>,
        block: &dyn Fn((i32, i32, i32)) -> Option<i32>,
    ) -> Option<bool> {
        let now = self.ticks as f64 * aerie_game::TICK_LENGTH;
        let mut env = Env {
            actor: &self.actor,
            own: self.own_interactions.as_ref(),
        };
        let outcome = self
            .interaction
            .try_start(ty, press, &origin, None, now, &mut env);
        let (chain_id, root) = match outcome {
            StartOutcome::Started { chain_id, root_id } => (chain_id, root_id),
            StartOutcome::RefusedByRules { .. } | StartOutcome::OnCooldown { .. } => return None,
            StartOutcome::NeedsNewClick => return Some(false),
            StartOutcome::NoRoot | StartOutcome::EmptyRoot => {
                if press == Press::Fresh {
                    log::debug!(
                        "no interactions defined for {ty:?} with {:?}",
                        origin.item_id
                    );
                }
                return Some(false);
            }
        };
        let mut view = self.view(block);
        if ty == InteractionType::Secondary
            && let Some(t) = target
        {
            view.placement = self.placement(t);
        }
        let placement = view.placement;
        let start = Start {
            ty: wire_type(ty),
            root,
            chain_id,
            target: target.map(|t| t.cell),
            normal: target.map(|t| t.normal),
            slot,
            entity: self.target_entity,
        };
        let ok = self.actor.start(start, &view);
        if ok && press == Press::Fresh {
            log::info!(
                "{ty:?} on {:?}{}{}",
                target.map(|t| t.cell),
                self.target_entity
                    .map_or(String::new(), |e| format!(", entity {} at {:?}", e.0, e.1)),
                placement.map_or(String::new(), |p| format!(", place {} at {:?}", p.1, p.0))
            );
        }
        Some(ok)
    }

    /// Where the held block goes when a secondary chain places it: against
    /// the face aimed at, never into the player's own body.
    fn placement(&self, t: Hit) -> Option<((i32, i32, i32), i32, proto::BlockFace)> {
        let cell = t.before();
        let inside = |p: [i32; 3]| {
            let (lo, hi) = (
                [
                    self.body.feet[0] - body::HALF_WIDTH,
                    self.body.feet[1],
                    self.body.feet[2] - body::HALF_WIDTH,
                ],
                [
                    self.body.feet[0] + body::HALF_WIDTH,
                    self.body.feet[1] + body::HEIGHT,
                    self.body.feet[2] + body::HALF_WIDTH,
                ],
            );
            (0..3).all(|k| (p[k] as f64) < hi[k] && (p[k] as f64 + 1.0) > lo[k])
        };
        self.items
            .held_block()
            .filter(|_| !inside(cell))
            .map(|id| ((cell[0], cell[1], cell[2]), id, act::face(t.normal)))
    }

    /// The HUD: the crosshair, the outline of the block aimed at, the
    /// hotbar and the inventory screen.
    pub fn hud(&mut self, size: (f32, f32), c: &Controls) -> Vec<crate::gfx::UiVertex> {
        hud::draw(self, size, c)
    }
}

/// A chat line as text: its words, or its message key translated with the
/// game's texts and its parameters filled in.
/// A chat line as styled runs (spec client-19): its words (or its
/// message key translated) with the message's own style, its markup
/// (`<color is>`, `<b>`...) read when it has some, then its children.
pub fn message_runs(
    lib: &crate::uidoc::Library,
    m: &proto::FormattedMessage,
    base: &aerie_game::markup::Style,
) -> Vec<aerie_game::markup::Run> {
    use aerie_game::markup;
    let mut style = base.clone();
    if let Some(c) = m.color.as_deref().and_then(markup::parse_color) {
        style.color = Some(c);
    }
    style.bold |= m.bold.unwrap_or(false);
    style.italic |= m.italic.unwrap_or(false);
    style.underline |= m.underlined.unwrap_or(false);
    style.strike |= m.strikethrough.unwrap_or(false);
    if m.link.is_some() {
        style.link = m.link.clone();
    }
    let mut own = m.clone();
    own.children = None;
    let text = message_text(lib, &own);
    let translate = |k: &str| {
        let k = if k.starts_with("server.") {
            k.to_owned()
        } else {
            format!("server.{k}")
        };
        lib.has_text(&k).then(|| lib.text(&k, &[]))
    };
    let item = |id: &str| {
        let k = format!("server.items.{id}.name");
        Some(if lib.has_text(&k) {
            lib.text(&k, &[])
        } else {
            items::display_name(id)
        })
    };
    let mut out: Vec<markup::Run> = if text.contains('<') || text.contains('\\') {
        markup::parse(&text, &translate, &item)
            .into_iter()
            .map(|mut r| {
                // The message's style under the markup's own.
                r.style.color = r.style.color.or(style.color);
                r.style.bold |= style.bold;
                r.style.italic |= style.italic;
                r.style.underline |= style.underline;
                r.style.strike |= style.strike;
                r.style.link = r.style.link.or(style.link.clone());
                r
            })
            .collect()
    } else if text.is_empty() {
        Vec::new()
    } else {
        vec![markup::Run {
            text,
            style: style.clone(),
        }]
    };
    for c in m.children.iter().flatten() {
        out.extend(message_runs(lib, c, &style));
    }
    out
}

fn message_text(lib: &crate::uidoc::Library, m: &proto::FormattedMessage) -> String {
    let mut params: Vec<(String, String)> = Vec::new();
    for (k, v) in m.params.iter().flatten() {
        let v = match v {
            proto::ParamValue::StringParamValue(v) => v.value.clone().unwrap_or_default(),
            proto::ParamValue::BoolParamValue(v) => v.value.to_string(),
            proto::ParamValue::DoubleParamValue(v) => v.value.to_string(),
            proto::ParamValue::IntParamValue(v) => v.value.to_string(),
            proto::ParamValue::LongParamValue(v) => v.value.to_string(),
        };
        params.push((k.clone(), v));
    }
    for (k, v) in m.message_params.iter().flatten() {
        params.push((k.clone(), message_text(lib, v)));
    }
    let mut s = match (&m.raw_text, &m.message_id) {
        (Some(t), _) => t.clone(),
        (None, Some(k)) if lib.has_text(k) => lib.text(k, &params),
        (None, Some(k)) => {
            // Not translated: the key and its parameters, as they came.
            let mut s = k.clone();
            for (k, v) in &params {
                s += &format!(" {k}={v}");
            }
            s
        }
        (None, None) => String::new(),
    };
    for c in m.children.iter().flatten() {
        s += &message_text(lib, c);
    }
    s
}

/// The direction through a point of the screen (0..1 each, from the top
/// left), for a camera looking along `yaw` and `pitch`.
pub fn screen_ray(yaw: f32, pitch: f32, p: [f32; 2], size: (f32, f32)) -> Vec3 {
    let f = look_dir(yaw, pitch);
    let r = f.cross(Vec3::Y).normalize_or(Vec3::X);
    let u = r.cross(f);
    let t = (fov_y().to_radians() / 2.0).tan();
    let aspect = size.0 / size.1.max(1.0);
    let x = (p[0] * 2.0 - 1.0) * t * aspect;
    let y = (1.0 - p[1] * 2.0) * t;
    (f + r * x + u * y).normalize()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_markup_becomes_coloured_runs() {
        let lib = crate::uidoc::Library::new(None);
        let m = proto::FormattedMessage {
            raw_text: Some("<color is=\"#ff4040\">Warning</color>: <b>hot</b>".into()),
            markup_enabled: true,
            children: Some(vec![proto::FormattedMessage {
                raw_text: Some(" lava".into()),
                color: Some("#ffaa00".into()),
                ..Default::default()
            }]),
            ..Default::default()
        };
        let runs = message_runs(&lib, &m, &Default::default());
        let text: String = runs.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(text, "Warning: hot lava");
        assert_eq!(runs[0].style.color, Some(0xff4040));
        assert!(runs.iter().any(|r| r.text == "hot" && r.style.bold));
        assert_eq!(runs.last().unwrap().style.color, Some(0xffaa00));
    }

    #[test]
    fn the_middle_of_the_screen_is_where_the_camera_looks() {
        let d = screen_ray(0.4, -0.3, [0.5, 0.5], (1920.0, 1080.0));
        assert!((d - look_dir(0.4, -0.3)).length() < 1e-5);
        // Right of the middle turns right, the top looks up.
        let r = screen_ray(0.0, 0.0, [0.9, 0.5], (1920.0, 1080.0));
        assert!(r.x > 0.1 && r.y.abs() < 1e-5);
        let up = screen_ray(0.0, 0.0, [0.5, 0.0], (1920.0, 1080.0));
        assert!((up.y.atan2(-up.z).to_degrees() - FOV_Y / 2.0).abs() < 1e-3);
    }

    fn walking_play() -> (Play, Controls) {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut p = Play::new(tx, None, None, [0.5, 50.0, 0.5]);
        p.placed = true;
        let mut c = Controls::new();
        c.playing = true;
        c.intent.forward = 1.0;
        (p, c)
    }

    #[test]
    fn the_body_moves_in_fixed_ticks_and_the_camera_eases_between_them() {
        let (mut p, mut c) = walking_play();
        let world = World::default();
        let tick = aerie_game::TICK_LENGTH;
        // Half a tick: nothing moves yet.
        p.update((tick / 2.0) as f32, &mut c, &world, (100.0, 100.0));
        assert_eq!(p.body.feet[2], 0.5);
        // A bit more than the other half: one tick, of one tick's walk
        // toward -Z.
        p.update((tick * 0.6) as f32, &mut c, &world, (100.0, 100.0));
        let one = body::WALK * tick;
        assert!(
            (p.body.feet[2] - (0.5 - one)).abs() < 1e-6,
            "{:?}",
            p.body.feet
        );
        // A quarter of a tick held over: the camera is a quarter of the
        // way along the last tick's move.
        p.update((tick * 0.15) as f32, &mut c, &world, (100.0, 100.0));
        assert!((p.ticker.alpha() - 0.25).abs() < 1e-3);
        let eye_z = c.pos[2];
        let want = 0.5 - one * 0.25;
        assert!((eye_z - want).abs() < 1e-3, "{eye_z} {want}");
    }

    #[test]
    fn the_view_eases_over_a_step_up() {
        // A floor at y 0 and a ledge a block high from z -2 on, walked
        // into toward -Z.
        let mut world = World::default();
        for (sx, sz) in [(0, 0), (0, -1), (-1, 0), (-1, -1)] {
            world
                .sections
                .insert((sx, 0, sz), crate::world::Section::of(None));
        }
        for x in -4..4 {
            for z in -6..4 {
                world.set_block(x, 0, z, 5);
            }
        }
        for x in -4..4 {
            for z in -6..=-2 {
                world.set_block(x, 1, z, 5);
            }
        }
        let (mut p, mut c) = walking_play();
        p.teleport([0.5, 1.0, 0.5], None, &mut c);
        let tick = aerie_game::TICK_LENGTH as f32;
        let mut stepped = false;
        for _ in 0..60 {
            p.update(tick, &mut c, &world, (100.0, 100.0));
            if !p.body.stepped.is_empty() {
                stepped = true;
                break;
            }
        }
        assert!(stepped, "auto-jump onto the block: {:?}", p.body.feet);
        assert!((p.body.feet[1] - 2.0).abs() < 1e-3);
        // The view is still well below the eyes, then catches up.
        let eye = |p: &Play| p.body.feet[1] + EYE_HEIGHT;
        p.update(tick, &mut c, &world, (100.0, 100.0));
        assert!(c.pos[1] < eye(&p) - 0.3, "{} {}", c.pos[1], eye(&p));
        let mut last = c.pos[1];
        for _ in 0..30 {
            p.update(tick, &mut c, &world, (100.0, 100.0));
            assert!(c.pos[1] >= last - 1e-9, "never back down");
            last = c.pos[1];
        }
        assert!(
            (c.pos[1] - eye(&p)).abs() < 1e-6,
            "{} {}",
            c.pos[1],
            eye(&p)
        );
    }

    #[test]
    fn a_slow_frame_runs_at_most_five_ticks() {
        let (mut p, mut c) = walking_play();
        let world = World::default();
        p.update(1.0, &mut c, &world, (100.0, 100.0));
        let five = body::WALK * aerie_game::TICK_LENGTH * 5.0;
        assert!(
            (p.body.feet[2] - (0.5 - five)).abs() < 1e-6,
            "{:?}",
            p.body.feet
        );
    }

    #[test]
    fn a_press_waits_for_the_next_tick() {
        let (mut p, mut c) = walking_play();
        c.intent.forward = 0.0;
        let world = World::default();
        c.intent.place = 1;
        p.update(0.001, &mut c, &world, (100.0, 100.0));
        assert!(p.buttons.fresh[1], "kept: no tick ran");
        p.update(
            aerie_game::TICK_LENGTH as f32,
            &mut c,
            &world,
            (100.0, 100.0),
        );
        assert!(!p.buttons.fresh[1], "taken by the tick");
    }

    #[test]
    fn bindings_are_primary_secondary_use_and_pick() {
        let wire: Vec<i32> = BINDINGS.iter().map(|t| wire_type(*t).0).collect();
        assert_eq!(wire, [0, 1, 6, 7, 2, 24]);
    }

    #[test]
    fn a_held_button_is_fresh_once_then_held() {
        let (mut p, mut c) = walking_play();
        let world = World::default();
        c.intent.breaking = true;
        p.update(0.0, &mut c, &world, (100.0, 100.0));
        assert!(p.buttons.fresh[0] && p.buttons.down[0]);
        p.update(
            aerie_game::TICK_LENGTH as f32,
            &mut c,
            &world,
            (100.0, 100.0),
        );
        assert!(!p.buttons.fresh[0]);
        // Still down the next frame: held, not a new press.
        p.update(0.0, &mut c, &world, (100.0, 100.0));
        let b = p.buttons;
        assert_eq!(Press::from_button(b.fresh[0], b.down[0]), Some(Press::Held));
    }
}

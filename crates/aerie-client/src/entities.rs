//! The entities the server tells the client about (`EntityUpdates`):
//! creatures, other players, dropped items, falling blocks, projectiles.
//! Each keeps what its components say; every frame they move smoothly to
//! where the server last put them, play the animation their movement
//! asks for, and are turned into quads for the renderer.

use std::collections::HashMap;
use std::sync::Arc;

use aerie_protocol::proto;
use glam::{Mat4, Quat, Vec3};

use crate::blocks::{Blocks, TILE};
use crate::mesh::Vertex;
use crate::rig::{self, Anim, Rig};

/// Entities farther than this are not drawn.
pub const DRAW_DISTANCE: f32 = 80.0;
/// How quickly drawn positions catch up with the server's (per second).
const FOLLOW: f32 = 14.0;
/// Seconds a hurt animation plays after a hit.
const HURT: f32 = 0.35;
/// Model units per block of an entity's model (spec client-11): a point
/// `p` of the model is at `p * Model.scale / 64` blocks from the feet.
pub const ENTITY_UNIT: f32 = 64.0;
/// The hitbox of a model that names none (spec client-11): min x, y, z,
/// max x, y, z, in blocks from the feet.
pub const DEFAULT_HITBOX: [f32; 6] = [-0.25, 0.0, -0.25, 0.25, 0.5, 0.25];

/// A model as the server describes it (`Model`).
#[derive(Clone, Debug, Default)]
pub struct Look {
    pub path: String,
    pub texture: Option<String>,
    pub scale: f32,
    /// Animation set name (`Idle`, `Walk`, ...) to its animations' files
    /// and their speeds.
    /// Shared: a look is copied each frame for a dressed player.
    pub sets: Arc<HashMap<String, Vec<(String, f32)>>>,
    pub attachments: Vec<Part>,
    /// The gradient colouring a greyscale texture (set, id).
    pub gradient: Option<(String, String)>,
    /// The model's hitbox in blocks from the feet (min x, y, z, max x,
    /// y, z), or [`DEFAULT_HITBOX`].
    pub hitbox: [f32; 6],
    /// How far crouching, sitting and sleeping move the hitbox's top.
    pub pose_offsets: [f32; 3],
}

/// A pose that changes the hitbox's height (spec client-11).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HitboxPose {
    Standing,
    Crouching,
    Sitting,
    Sleeping,
}

impl Look {
    /// What one unit of the model's rig (built in block-model units,
    /// [`crate::model::UNIT`] a block) is scaled by to stand in the world:
    /// `Model.scale / 64` per model unit. The entity's own `entityScale` is
    /// never applied on top: the server already folded it into
    /// `Model.scale`.
    pub fn rig_scale(&self) -> f32 {
        self.scale * crate::model::UNIT / ENTITY_UNIT
    }

    /// The hitbox in a pose: only its top moves.
    pub fn hitbox_in(&self, pose: HitboxPose) -> [f32; 6] {
        let mut b = self.hitbox;
        b[4] += match pose {
            HitboxPose::Standing => 0.0,
            HitboxPose::Crouching => self.pose_offsets[0],
            HitboxPose::Sitting => self.pose_offsets[1],
            HitboxPose::Sleeping => self.pose_offsets[2],
        };
        b
    }
}

/// A model hung on another (hair, clothes, an udder): its nodes named
/// like the main model's follow them.
#[derive(Clone, Debug, Default)]
pub struct Part {
    pub model: String,
    pub texture: Option<String>,
    pub gradient: Option<(String, String)>,
}

impl Look {
    fn of(m: &proto::Model) -> Option<Look> {
        let path = m.path.clone()?;
        let sets = m
            .animation_sets
            .iter()
            .flatten()
            .map(|(name, set)| {
                let list = set
                    .animations
                    .iter()
                    .flatten()
                    .filter_map(|a| {
                        Some((a.name.clone()?, if a.speed > 0.0 { a.speed } else { 1.0 }))
                    })
                    .collect();
                (name.clone(), list)
            })
            .collect::<HashMap<_, _>>();
        let sets = Arc::new(sets);
        Some(Look {
            path,
            texture: m.texture.clone(),
            scale: if m.scale > 0.0 { m.scale } else { 1.0 },
            sets,
            attachments: m
                .attachments
                .iter()
                .flatten()
                .filter_map(|a| {
                    Some(Part {
                        model: a.model.clone()?,
                        texture: a.texture.clone(),
                        gradient: a.gradient_set.clone().zip(a.gradient_id.clone()),
                    })
                })
                .collect(),
            gradient: m.gradient_set.clone().zip(m.gradient_id.clone()),
            hitbox: m.hitbox.as_ref().map_or(DEFAULT_HITBOX, |h| {
                [h.min_x, h.min_y, h.min_z, h.max_x, h.max_y, h.max_z]
            }),
            pose_offsets: [m.crouch_offset, m.sitting_offset, m.sleeping_offset],
        })
    }
}

#[derive(Clone, Debug)]
pub struct Ent {
    pub look: Option<Look>,
    /// A dropped item's id.
    pub item: Option<String>,
    /// A falling block's type.
    pub block: Option<u16>,
    pub scale: f32,
    pub name: Option<String>,
    pub states: proto::MovementStates,
    /// Drawn position (feet), and where the server put it.
    pub at: Vec3,
    pub target: Vec3,
    pub yaw: f32,
    pub target_yaw: f32,
    /// Horizontal speed, blocks a second (smoothed).
    pub speed: f32,
    /// Seconds since it appeared (animations run on it).
    pub clock: f32,
    /// Seconds of hurt animation left.
    pub hurt: f32,
    /// A player's look (`None`: the default pieces).
    pub skin: Option<proto::PlayerSkin>,
    /// The light it gives (`DynamicLightUpdate`, block light levels).
    pub light: Option<[u8; 3]>,
    /// What it holds in its right and left hands (`EquipmentUpdate`).
    pub hands: [Option<String>; 2],
    /// Where its head looks, from its body: yaw and pitch (radians).
    pub head: (f32, f32),
    /// An action the server played on it (`PlayAnimation`: an attack, a
    /// swing): file, speed and when it started (its clock). It plays once
    /// over the movement's.
    pub action: Option<(String, f32, f32)>,
    placed: bool,
    /// The server's last states (spec client-16), and the state of the
    /// last fixed tick and the one before (frames draw between them).
    snaps: aerie_game::interp::Snapshots,
    last_state: Option<aerie_game::interp::State>,
    prev: Option<aerie_game::interp::State>,
    cur: Option<aerie_game::interp::State>,
    last_move: f32,
}

impl Default for Ent {
    fn default() -> Self {
        Self {
            look: None,
            item: None,
            block: None,
            scale: 1.0,
            name: None,
            states: Default::default(),
            at: Vec3::ZERO,
            target: Vec3::ZERO,
            yaw: 0.0,
            target_yaw: 0.0,
            speed: 0.0,
            clock: 0.0,
            hurt: 0.0,
            skin: None,
            light: None,
            hands: [None, None],
            action: None,
            head: (0.0, 0.0),
            placed: false,
            snaps: Default::default(),
            last_state: None,
            prev: None,
            cur: None,
            last_move: 0.0,
        }
    }
}

impl Ent {
    /// The newest state the server gave.
    fn snaps_last(&self) -> Option<aerie_game::interp::State> {
        self.last_state
    }

    /// The animation set its state asks for.
    pub fn set_name(&self) -> &'static str {
        let s = &self.states;
        if self.hurt > 0.0 {
            "Hurt"
        } else if s.swimming {
            if self.speed > 0.3 { "Swim" } else { "SwimIdle" }
        } else if s.flying {
            if self.speed > 0.3 { "Fly" } else { "FlyIdle" }
        } else if (s.falling || s.jumping) && !s.on_ground {
            if s.jumping { "Jump" } else { "Fall" }
        } else if self.speed > 0.3 || s.walking || s.running || s.sprinting {
            if s.sprinting || self.speed > 7.0 {
                "Sprint"
            } else if s.running || self.speed > 3.5 {
                "Run"
            } else if s.crouching {
                "CrouchWalk"
            } else {
                "Walk"
            }
        } else if s.crouching {
            "Crouch"
        } else {
            "Idle"
        }
    }
}

/// What an item looks like when dropped.
#[derive(Clone, Debug, Default)]
pub struct ItemLook {
    pub model: Option<String>,
    pub texture: Option<String>,
    pub scale: f32,
    pub block: Option<u16>,
    /// Its animation set's id.
    pub anims: Option<String>,
    /// The particle effects on its model (`Particles`).
    pub particles: Arc<Vec<proto::ModelParticle>>,
}

/// The tag of what the own player holds in first person (entities' are
/// their ids).
pub const FIRST_PERSON: u64 = 1 << 40;

#[derive(Default)]
pub struct Entities {
    /// The particle effects of what is held this frame (a torch's flame,
    /// a staff's glow), taken by the caller each frame.
    pub held_fx: Vec<HeldFx>,
    /// Whose held items are being drawn (none: not recorded).
    drawing: Option<u64>,
    pub list: HashMap<i32, Ent>,
    /// The player's own entity (not drawn: the camera is in it).
    pub own: i32,
    rigs: HashMap<String, Option<Arc<Rig>>>,
    anims: HashMap<String, Option<Arc<Anim>>>,
    cosmetics: crate::skin::Cosmetics,
    /// Each player's pieces, worked out once per skin.
    dressed: HashMap<i32, crate::skin::Dressed>,
    /// The server's tick as estimated here, and the fixed ticks entities
    /// move on (spec client-16, client-08).
    clock: Clock,
    ticker: aerie_game::FixedTicker,
    /// The item animation sets' third-person files (from the play state).
    pub item_third: Arc<ItemAnims>,
    /// The own player's name (a look is made up from it without a skin).
    pub own_name: Option<String>,
    /// Each player's look with its skin's pieces and colour, made once.
    dressed_looks: HashMap<i32, Look>,
    /// How many vertices the last frame's entities took (the next frame's
    /// list starts that big).
    last_len: usize,
    /// Damage numbers shown over entities (`CombatTextUpdate`), newest
    /// last.
    pub combat_texts: Vec<CombatText>,
}

/// A number shown over an entity when it is hit.
#[derive(Clone, Debug)]
pub struct CombatText {
    pub entity: i32,
    pub text: String,
    pub color: [u8; 3],
    /// Where the hit came from (degrees): the number drifts away from it.
    pub angle: f32,
    /// Seconds since it appeared.
    pub age: f32,
}

/// How long a damage number shows, in seconds.
pub const COMBAT_TEXT_SECONDS: f32 = 1.2;

/// Item animation sets by id: animation name (Idle, Walk, SwingLeft...)
/// to its file, speed and looping.
pub type ItemAnims = HashMap<String, HashMap<String, (String, f32, bool)>>;

/// The server tick clock, 30 a second until told otherwise.
struct Clock(aerie_game::interp::TickClock);

impl Default for Clock {
    fn default() -> Self {
        Self(aerie_game::interp::TickClock::new(30.0))
    }
}

fn v3(p: &proto::Position) -> Vec3 {
    Vec3::new(p.x as f32, p.y as f32, p.z as f32)
}

impl Entities {
    /// No entities yet; the own player is called `name`.
    pub fn named(name: String) -> Self {
        Self {
            own_name: Some(name),
            ..Default::default()
        }
    }

    /// An animation the server plays on an entity (`PlayAnimation`): from
    /// an item's set (its third-person file) or the model's own sets; none
    /// stops the one playing.
    pub fn play_animation(&mut self, m: &proto::PlayAnimation) {
        let third = self.item_third.clone();
        let Some(e) = self.list.get_mut(&m.entity_id) else {
            return;
        };
        let Some(name) = m.animation_id.as_deref() else {
            e.action = None;
            return;
        };
        let from_item = m
            .item_animations_id
            .as_deref()
            .and_then(|id| third.get(id)?.get(name))
            .map(|(p, speed, _)| (p.clone(), *speed));
        let from_model = || e.look.as_ref()?.sets.get(name)?.first().cloned();
        if let Some((path, speed)) = from_item.or_else(from_model) {
            e.action = Some((path, speed, e.clock));
        }
    }

    pub fn update(&mut self, m: &proto::EntityUpdates) {
        for id in m.removed.iter().flatten() {
            self.list.remove(id);
            self.dressed.remove(id);
            self.dressed_looks.remove(id);
        }
        let now = self.clock.0.clock;
        let mut hits = Vec::new();
        for u in m.updates.iter().flatten() {
            let e = self.list.entry(u.network_id).or_default();
            for r in u.removed.iter().flatten() {
                use proto::ComponentUpdateType as T;
                match *r {
                    T::MODEL => e.look = None,
                    T::ITEM => e.item = None,
                    T::BLOCK => e.block = None,
                    T::NAMEPLATE => e.name = None,
                    T::DYNAMIC_LIGHT => e.light = None,
                    _ => {}
                }
            }
            for c in u.updates.iter().flatten() {
                use proto::ComponentUpdate as C;
                match c {
                    // The model's own scale only: its `entityScale` is
                    // ignored (spec client-11).
                    C::ModelUpdate(m) => {
                        e.look = m.model.as_ref().and_then(Look::of);
                        self.dressed_looks.remove(&u.network_id);
                    }
                    C::ItemUpdate(i) => {
                        e.item = Some(i.item.item_id.clone());
                        if i.entity_scale > 0.0 {
                            e.scale = i.entity_scale;
                        }
                    }
                    C::BlockUpdate(b) => {
                        e.block = Some(b.block_id as u16);
                        if b.entity_scale > 0.0 {
                            e.scale = b.entity_scale;
                        }
                    }
                    C::PlayerSkinUpdate(k) => {
                        e.skin = k.skin.clone();
                        self.dressed.remove(&u.network_id);
                        self.dressed_looks.remove(&u.network_id);
                    }
                    C::NameplateUpdate(n) => {
                        e.name = (!n.text.is_empty()).then(|| n.text.clone());
                        // A look made up from the name: made again.
                        if e.skin.is_none() {
                            self.dressed.remove(&u.network_id);
                            self.dressed_looks.remove(&u.network_id);
                        }
                    }
                    C::MovementStatesUpdate(s) => e.states = s.movement_states.clone(),
                    C::CombatTextUpdate(t) => {
                        e.hurt = HURT;
                        let color = t.color.as_ref().map_or([255, 255, 255], |c| {
                            [c.red as u8, c.green as u8, c.blue as u8]
                        });
                        hits.push((u.network_id, t.text.clone(), color, t.hit_angle_deg));
                    }
                    C::EquipmentUpdate(q) => {
                        let item = |s: &Option<String>| {
                            s.clone().filter(|s| !s.is_empty() && s != "Empty")
                        };
                        e.hands = [item(&q.right_hand_item_id), item(&q.left_hand_item_id)];
                    }
                    C::DynamicLightUpdate(l) => {
                        let c = &l.dynamic_light;
                        let rgb = [c.red, c.green, c.blue].map(|v| v.clamp(0, 15) as u8);
                        e.light = rgb.iter().any(|v| *v > 0).then_some(rgb);
                    }
                    C::TransformUpdate(t) => {
                        // A snapshot at the server tick it is believed to
                        // be from.
                        let last = e.snaps_last();
                        let dir = |d: &Option<proto::Direction>, old: [f32; 3]| {
                            d.as_ref().map_or(old, |d| [d.yaw, d.pitch, d.roll])
                        };
                        let state = aerie_game::interp::State {
                            position: t
                                .transform
                                .position
                                .as_ref()
                                .map_or(last.map_or([0.0; 3], |l| l.position), |p| [p.x, p.y, p.z]),
                            body: dir(
                                &t.transform.body_orientation,
                                last.map_or([0.0; 3], |l| l.body),
                            ),
                            look: dir(
                                &t.transform.look_orientation,
                                last.map_or([0.0; 3], |l| l.look),
                            ),
                        };
                        e.snaps.push(now, state);
                        e.last_state = Some(state);
                        if e.cur.is_none() {
                            // The first is shown at once.
                            e.cur = Some(state);
                            e.prev = Some(state);
                        }
                        if let Some(p) = &t.transform.position {
                            let to = v3(p);
                            if e.placed {
                                // Speed from how far it went since the last move.
                                let dt = (e.clock - e.last_move).max(1.0 / 30.0);
                                let d = Vec3::new(to.x - e.target.x, 0.0, to.z - e.target.z);
                                let v = d.length() / dt;
                                e.speed = e.speed * 0.5 + v.min(20.0) * 0.5;
                            } else {
                                e.at = to;
                                e.placed = true;
                            }
                            e.target = to;
                            e.last_move = e.clock;
                        }
                        if let Some(d) = &t.transform.body_orientation {
                            e.target_yaw = d.yaw;
                            if e.clock == 0.0 {
                                e.yaw = d.yaw;
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        for (id, text, color, angle) in hits {
            self.hit(id, text, color, angle);
        }
    }

    /// Entity `id` was hit: it flushes red and `text` (the damage) rises
    /// over it, drifting away from `angle` (degrees).
    pub fn hit(&mut self, id: i32, text: String, color: [u8; 3], angle: f32) {
        if let Some(e) = self.list.get_mut(&id) {
            e.hurt = HURT;
        }
        self.combat_texts.push(CombatText {
            entity: id,
            text,
            color,
            angle,
            age: 0.0,
        });
    }

    pub fn clear(&mut self) {
        self.list.clear();
    }

    /// Time passes: on each fixed tick every entity takes its state at the
    /// render tick (the server's tick a little in the past, spec
    /// client-16); frames draw between the last two ticks' states.
    pub fn tick(&mut self, dt: f32) {
        for t in &mut self.combat_texts {
            t.age += dt;
        }
        self.combat_texts.retain(|t| t.age < COMBAT_TEXT_SECONDS);
        let k = 1.0 - (-FOLLOW * dt).exp();
        let ticks = self.ticker.advance(dt as f64);
        for _ in 0..ticks {
            self.clock.0.tick(0.0, 1.0);
            let r = self.clock.0.render_tick();
            for e in self.list.values_mut() {
                e.prev = e.cur;
                if let Some(s) = e.snaps.sample(r) {
                    e.cur = Some(s);
                }
            }
        }
        let alpha = self.ticker.alpha();
        for e in self.list.values_mut() {
            e.clock += dt;
            e.hurt = (e.hurt - dt).max(0.0);
            if let (Some(a), Some(b)) = (e.prev, e.cur) {
                let s = aerie_game::interp::lerp_state(&a, &b, alpha);
                let p = s.position;
                e.at = Vec3::new(p[0] as f32, p[1] as f32, p[2] as f32);
                e.yaw = s.body[0];
                let wrap = |a: f32| {
                    (a + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU)
                        - std::f32::consts::PI
                };
                e.head = (wrap(s.look[0] - s.body[0]), s.look[1]);
            }
            // Standing still: the speed dies down.
            if e.clock - e.last_move > 0.25 {
                e.speed *= 1.0 - k;
            }
        }
    }

    fn rig(&mut self, blocks: &Blocks, path: &str) -> Option<Arc<Rig>> {
        if let Some(r) = self.rigs.get(path) {
            return r.clone();
        }
        let r = blocks.read(path).and_then(|b| match Rig::parse(&b) {
            Ok(r) => Some(Arc::new(r)),
            Err(e) => {
                log::warn!("model {path}: {e}");
                None
            }
        });
        self.rigs.insert(path.to_owned(), r.clone());
        r
    }

    fn anim(&mut self, blocks: &Blocks, path: &str) -> Option<Arc<Anim>> {
        if let Some(a) = self.anims.get(path) {
            return a.clone();
        }
        let a = blocks.read(path).and_then(|b| match Anim::parse(&b) {
            Ok(a) => Some(Arc::new(a)),
            Err(e) => {
                log::warn!("animation {path}: {e}");
                None
            }
        });
        self.anims.insert(path.to_owned(), a.clone());
        a
    }

    /// The quads of every entity near `eye`; `items` says what a dropped
    /// item looks like. True with them when a texture went into the atlas
    /// (it must be built again).
    /// The hitboxes of the entities in the world (not the player's own), by
    /// network id: a model's in its pose, a dropped item's small box, a
    /// falling block's cell (spec client-05 aims at them).
    pub fn boxes(&self) -> Vec<(i32, [f32; 6])> {
        self.list
            .iter()
            .filter(|(id, e)| **id != self.own && e.placed)
            .map(|(id, e)| {
                let local = if let Some(look) = &e.look {
                    let s = &e.states;
                    let pose = if s.sleeping {
                        HitboxPose::Sleeping
                    } else if s.sitting {
                        HitboxPose::Sitting
                    } else if s.crouching {
                        HitboxPose::Crouching
                    } else {
                        HitboxPose::Standing
                    };
                    look.hitbox_in(pose)
                } else if e.block.is_some() {
                    [-0.5, 0.0, -0.5, 0.5, 1.0, 0.5]
                } else {
                    [-0.2, 0.0, -0.2, 0.2, 0.4, 0.2]
                };
                let a = e.at;
                (
                    *id,
                    [
                        local[0] + a.x,
                        local[1] + a.y,
                        local[2] + a.z,
                        local[3] + a.x,
                        local[4] + a.y,
                        local[5] + a.z,
                    ],
                )
            })
            .collect()
    }

    pub fn quads(
        &mut self,
        blocks: &mut Blocks,
        eye: Vec3,
        items: &dyn Fn(&str) -> Option<ItemLook>,
        light: &dyn Fn(Vec3) -> [u8; 4],
        own: Option<&OwnPose>,
    ) -> (Vec<Vertex>, bool) {
        let mut out = Vec::with_capacity(self.last_len + 64);
        let mut changed = false;
        // Where each entity's quads start, and the light it stands in.
        let mut lit: Vec<(usize, [u8; 4])> = Vec::new();
        let ids: Vec<i32> = self.list.keys().copied().collect();
        for id in ids {
            if id == self.own {
                // The own player (third person): where the game has it
                // now, not where the server last echoed it.
                let Some(o) = own else { continue };
                let Some(mut e) = self.list.get(&id).cloned() else {
                    continue;
                };
                e.at = o.at;
                e.yaw = o.yaw;
                e.speed = o.speed;
                e.head = (0.0, o.pitch);
                e.states = o.states.clone();
                e.placed = true;
                e.hands = [None, None];
                e.action = o
                    .action
                    .as_ref()
                    .map(|(p, speed, t)| (p.clone(), *speed, e.clock - t));
                changed |= self.draw_one(
                    blocks,
                    id,
                    &e,
                    eye,
                    items,
                    light,
                    Some(&o.held),
                    &mut lit,
                    &mut out,
                );
            } else {
                // Out of the list while drawn (no copy), then back.
                let Some(e) = self.list.remove(&id) else {
                    continue;
                };
                changed |=
                    self.draw_one(blocks, id, &e, eye, items, light, None, &mut lit, &mut out);
                self.list.insert(id, e);
            }
        }
        for (k, &(start, l)) in lit.iter().enumerate() {
            let end = lit.get(k + 1).map_or(out.len(), |n| n.0);
            for v in &mut out[start..end] {
                v.light = l;
            }
        }
        self.last_len = out.len();
        (out, changed)
    }

    /// One entity's quads (see `quads`).
    #[allow(clippy::too_many_arguments)]
    fn draw_one(
        &mut self,
        blocks: &mut Blocks,
        id: i32,
        e: &Ent,
        eye: Vec3,
        items: &dyn Fn(&str) -> Option<ItemLook>,
        light: &dyn Fn(Vec3) -> [u8; 4],
        own_held: Option<&[Held]>,
        lit: &mut Vec<(usize, [u8; 4])>,
        out: &mut Vec<Vertex>,
    ) -> bool {
        let mut changed = false;
        if !e.placed || e.at.distance(eye) > DRAW_DISTANCE {
            return changed;
        }
        lit.push((out.len(), light(e.at + Vec3::Y * 0.5)));
        if let Some(look) = &e.look {
            // Players: their skin's pieces and colour on their look (made
            // once); others as they are.
            let mut dressed_look = None;
            let mut look = look;
            if look.path.ends_with("Player.blockymodel") {
                if !self.dressed_looks.contains_key(&id) {
                    let mut l = look.clone();
                    if !self.dressed.contains_key(&id) {
                        let d = self.dress_of(blocks, id, e);
                        self.dressed.insert(id, d);
                    }
                    let d = &self.dressed[&id];
                    if let Some(b) = &d.body {
                        l.gradient = Some(b.clone());
                    }
                    l.attachments.extend(d.parts.iter().cloned());
                    self.dressed_looks.insert(id, l);
                }
                // Taken out while drawn (`draw_model` needs `self`).
                dressed_look = self.dressed_looks.remove(&id);
                look = dressed_look.as_ref().unwrap_or(look);
            }
            // What it holds: right hand, then left.
            let mut held: Vec<Held> = e
                .hands
                .iter()
                .enumerate()
                .filter_map(|(k, id)| {
                    let il = items(id.as_deref()?)?;
                    Some(Held {
                        model: il.model,
                        texture: il.texture,
                        scale: il.scale,
                        block: il.block,
                        left: k == 1,
                        anims: il.anims,
                        particles: il.particles,
                    })
                })
                .collect();
            if let Some(h) = own_held {
                held = h.to_vec();
            }
            self.drawing = Some(id as u32 as u64);
            changed |= self.draw_model(blocks, e, look, &held, out);
            self.drawing = None;
            if let Some(l) = dressed_look {
                self.dressed_looks.insert(id, l);
            }
        } else if let Some(item) = &e.item {
            let Some(il) = items(item) else {
                return changed;
            };
            // Turning slowly, bobbing a little.
            let bob = (e.clock * 2.0).sin() * 0.06 + 0.15;
            let place =
                Mat4::from_translation(e.at + Vec3::Y * bob) * Mat4::from_rotation_y(e.clock * 1.2);
            match (&il.model, il.block) {
                (Some(model), _) => {
                    let s = if il.scale > 0.0 { il.scale } else { 1.0 } * 0.5 * e.scale;
                    changed |= self.draw_static(
                        blocks,
                        model,
                        il.texture.as_deref(),
                        place * Mat4::from_scale(Vec3::splat(s)),
                        out,
                    );
                }
                (None, Some(b)) => {
                    block_item(blocks, b, place * Mat4::from_scale(Vec3::splat(0.3)), out)
                }
                _ => {}
            }
        } else if let Some(b) = e.block {
            cube(blocks, b, Mat4::from_translation(e.at + Vec3::Y * 0.5), out);
        }
        changed
    }

    fn draw_model(
        &mut self,
        blocks: &mut Blocks,
        e: &Ent,
        look: &Look,
        held: &[Held],
        out: &mut Vec<Vertex>,
    ) -> bool {
        let Some(rig) = self.rig(blocks, &look.path) else {
            return false;
        };
        // The animation: the set's first, at its speed, looping (a hurt
        // plays once over its time).
        let mut set = e.set_name();
        if !look.sets.contains_key(set) {
            set = match set {
                "Sprint" | "Run" => "Walk",
                _ => "Idle",
            };
            if !look.sets.contains_key(set) {
                set = "Idle";
            }
        }
        let mut chosen = look.sets.get(set).and_then(|l| l.first()).cloned();
        // Holding an item: its set's third-person animation for the state
        // (the whole body: a sword held up while walking), the right hand's
        // first.
        let item_set = held
            .iter()
            .find(|h| !h.left)
            .into_iter()
            .chain(held.iter().filter(|h| h.left))
            .find_map(|h| self.item_third.get(h.anims.as_deref()?));
        if set != "Hurt"
            && let Some(s) = item_set
            && let Some((p, speed, _)) = s.get(e.set_name()).or_else(|| s.get(set))
        {
            chosen = Some((p.clone(), *speed));
        }
        // An action the server played, while it lasts.
        if let Some((p, speed, start)) = &e.action
            && let Some(a) = self.anim(blocks, p)
        {
            let secs = (e.clock - start) * speed;
            if secs < a.duration / rig::FPS {
                let t = a.frame(secs, false);
                let mut pose = rig::pose(&rig, &[(&a, t, 1.0)]);
                turn_head(&rig, &mut pose, e.head);
                return self.draw_posed(blocks, e, look, held, &rig, &pose, out);
            }
        }
        let anim = chosen.as_ref().and_then(|(p, _)| self.anim(blocks, p));
        let pose = match (&anim, &chosen) {
            (Some(a), Some((_, speed))) => {
                let secs = if set == "Hurt" {
                    HURT - e.hurt
                } else {
                    e.clock * speed
                };
                let t = a.frame(secs, set != "Hurt");
                rig::pose(&rig, &[(a, t, 1.0)])
            }
            _ => rig::pose(&rig, &[]),
        };
        let mut pose = pose;
        turn_head(&rig, &mut pose, e.head);
        self.draw_posed(blocks, e, look, held, &rig, &pose, out)
    }

    /// A model in a pose, with its attachments and what it holds.
    #[allow(clippy::too_many_arguments)]
    fn draw_posed(
        &mut self,
        blocks: &mut Blocks,
        e: &Ent,
        look: &Look,
        held: &[Held],
        rig: &Rig,
        pose: &rig::Pose,
        out: &mut Vec<Vertex>,
    ) -> bool {
        let start = out.len();
        let changed = self.draw_posed_plain(blocks, e, look, held, rig, pose, out);
        // Just hit: flushed red, fading over the hurt time.
        if e.hurt > 0.0 {
            let k = (e.hurt / HURT).clamp(0.0, 1.0) * 0.6;
            for v in &mut out[start..] {
                v.color[1] = (v.color[1] as f32 * (1.0 - k)) as u8;
                v.color[2] = (v.color[2] as f32 * (1.0 - k)) as u8;
            }
        }
        changed
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_posed_plain(
        &mut self,
        blocks: &mut Blocks,
        e: &Ent,
        look: &Look,
        held: &[Held],
        rig: &Rig,
        pose: &rig::Pose,
        out: &mut Vec<Vertex>,
    ) -> bool {
        // Models face +Z; a yaw of 0 looks toward -Z.
        let place = Mat4::from_translation(e.at)
            * Mat4::from_quat(Quat::from_rotation_y(e.yaw + std::f32::consts::PI))
            * Mat4::from_scale(Vec3::splat(look.rig_scale()));
        let mut changed = false;
        let tex = look.texture.as_deref().and_then(|t| {
            let (spot, scale, new) = texture(blocks, t, look.gradient.as_ref())?;
            changed |= new;
            Some((spot, scale))
        });
        if let Some(tex) = tex {
            emit(&rig, &pose, place, tex, out);
        }
        // Attachments hang from the same nodes (they name them).
        for part in &look.attachments {
            let Some(att) = self.rig(blocks, &part.model) else {
                continue;
            };
            let t = part.texture.as_deref().or(look.texture.as_deref());
            let g = part.gradient.as_ref().or(look.gradient.as_ref());
            let Some((spot, scale, new)) = t.and_then(|t| texture(blocks, t, g)) else {
                continue;
            };
            changed |= new;
            let ap = attach_pose(&att, &rig, &pose);
            emit(&att, &ap, place, (spot, scale), out);
        }
        for h in held {
            changed |= self.draw_held(blocks, &rig, &pose, place, look.rig_scale(), h, out);
        }
        changed
    }

    /// A player's pieces: its skin's, or a look made up from its name
    /// when the server relays none.
    fn dress_of(&mut self, blocks: &Blocks, id: i32, e: &Ent) -> crate::skin::Dressed {
        let name = if id == self.own {
            self.own_name.clone()
        } else {
            e.name.clone()
        };
        match (&e.skin, name) {
            (None, Some(n)) if !n.is_empty() => {
                let s = self.cosmetics.made_up(blocks, &n);
                self.cosmetics.dress(blocks, Some(&s))
            }
            (s, _) => self.cosmetics.dress(blocks, s.as_ref()),
        }
    }

    /// The own player as the game has it (`o`), for its shadow in first
    /// person: the model is not drawn, only its shadow is cast.
    pub fn own_model(&mut self, blocks: &mut Blocks, o: &OwnPose, out: &mut Vec<Vertex>) -> bool {
        let own = self.own;
        // Out of the list while drawn (no copy), the way it was put back.
        let Some((mut e, look)) = self.take_dressed(blocks, own) else {
            return false;
        };
        let kept = (
            e.at,
            e.yaw,
            e.speed,
            e.states.clone(),
            e.head,
            e.action.take(),
            e.hurt,
        );
        e.at = o.at;
        e.yaw = o.yaw;
        e.speed = o.speed;
        e.states = o.states.clone();
        e.head = (0.0, o.pitch);
        e.action = o
            .action
            .as_ref()
            .map(|(p, speed, t)| (p.clone(), *speed, e.clock - t));
        let changed = self.draw_model(blocks, &e, &look, &o.held, out);
        (e.at, e.yaw, e.speed, e.states, e.head, e.action, e.hurt) = kept;
        self.give_back(own, e, look);
        changed
    }

    /// The own player whole, standing at `at` and turned by `yaw`, as the
    /// inventory's character panel shows it (dressed, idle, with what it
    /// holds).
    pub fn preview(
        &mut self,
        blocks: &mut Blocks,
        at: Vec3,
        yaw: f32,
        held: &[Held],
        out: &mut Vec<Vertex>,
    ) -> bool {
        let own = self.own;
        // Out of the list while drawn (no copy), the way it was put back.
        let Some((mut e, look)) = self.take_dressed(blocks, own) else {
            return false;
        };
        let kept = (
            e.at,
            e.yaw,
            e.speed,
            e.states.clone(),
            e.head,
            e.action.take(),
            e.hurt,
        );
        e.at = at;
        e.yaw = yaw;
        e.states = proto::MovementStates::default();
        e.hurt = 0.0;
        let changed = self.draw_model(blocks, &e, &look, held, out);
        (e.at, e.yaw, e.speed, e.states, e.head, e.action, e.hurt) = kept;
        self.give_back(own, e, look);
        changed
    }

    /// Entity `id` out of the list, with its look (a player's dressed in
    /// its skin, made once); `give_back` puts both back.
    fn take_dressed(&mut self, blocks: &Blocks, id: i32) -> Option<(Ent, Look)> {
        let e = self.list.remove(&id)?;
        let Some(base) = &e.look else {
            self.list.insert(id, e);
            return None;
        };
        let look = if base.path.ends_with("Player.blockymodel") {
            match self.dressed_looks.remove(&id) {
                Some(l) => l,
                None => {
                    let mut l = base.clone();
                    if !self.dressed.contains_key(&id) {
                        let d = self.dress_of(blocks, id, &e);
                        self.dressed.insert(id, d);
                    }
                    let d = &self.dressed[&id];
                    if let Some(b) = &d.body {
                        l.gradient = Some(b.clone());
                    }
                    l.attachments.extend(d.parts.iter().cloned());
                    l
                }
            }
        } else {
            base.clone()
        };
        Some((e, look))
    }

    fn give_back(&mut self, id: i32, e: Ent, look: Look) {
        if look.path.ends_with("Player.blockymodel") {
            self.dressed_looks.insert(id, look);
        }
        self.list.insert(id, e);
    }

    /// What is held, in its hand (`place` carries the rig's scale).
    #[allow(clippy::too_many_arguments)]
    fn draw_held(
        &mut self,
        blocks: &mut Blocks,
        rig: &Rig,
        pose: &rig::Pose,
        place: Mat4,
        rig_scale: f32,
        h: &Held,
        out: &mut Vec<Vertex>,
    ) -> bool {
        let node = if h.left {
            "L-Attachment"
        } else {
            "R-Attachment"
        };
        let Some(&hand) = rig.by_name.get(node) else {
            return false;
        };
        let at = place * pose.world[hand];
        match (&h.model, h.block) {
            (Some(model), _) => {
                let s = if h.scale > 0.0 { h.scale } else { 1.0 };
                let item = at * Mat4::from_scale(Vec3::splat(s));
                if let Some(who) = self.drawing
                    && !h.particles.is_empty()
                    && let Some(rig) = self.rig(blocks, model)
                {
                    let pose = rig::pose(&rig, &[]);
                    // How big it is drawn (the rig's scale and its own).
                    let size = item.x_axis.truncate().length();
                    let fx = h
                        .particles
                        .iter()
                        .filter_map(|p| {
                            let system = p.system_id.clone()?;
                            // The offset is in the target node's frame, in
                            // blocks (a flame sword's runs along its blade).
                            let off = p.position_offset.map_or(Vec3::ZERO, Vec3::from);
                            let local = p
                                .target_node_name
                                .as_ref()
                                .and_then(|n| rig.by_name.get(n))
                                .map_or(off, |&i| {
                                    pose.world[i].transform_point3(
                                        rig.nodes[i].offset / crate::model::UNIT + off,
                                    )
                                });
                            let at = item.transform_point3(local);
                            let tint = p.color.as_ref().map_or([1.0; 3], |c| {
                                [c.red, c.green, c.blue].map(|v| (v as u8) as f32 / 255.0)
                            });
                            let scale = if p.scale > 0.0 { p.scale } else { 1.0 };
                            Some((system, at, scale * size, tint))
                        })
                        .collect();
                    let mut what = 0xcbf2_9ce4_8422_2325u64;
                    for b in model.bytes() {
                        what = (what ^ b as u64).wrapping_mul(0x100_0000_01b3);
                    }
                    self.held_fx.push(HeldFx { who, what, fx });
                }
                self.draw_static(blocks, model, h.texture.as_deref(), item, out)
            }
            (None, Some(b)) => {
                // Half its size in the world (a torch, a loaf), times the
                // item's scale; a cube at half a block. `at` carries the rig's scale: undone here.
                // The item's own scale too (food is held bigger).
                let item = if h.scale > 0.0 { h.scale } else { 1.0 };
                let size = match blocks.info.get(&b) {
                    Some(i) if i.cube.is_empty() => 0.5 * item,
                    _ => 0.5,
                };
                let s = size / rig_scale;
                let item = at * Mat4::from_scale(Vec3::splat(s));
                if let Some(who) = self.drawing
                    && let Some(info) = blocks.info.get(&b)
                    && !info.fx.is_empty()
                {
                    let model_scale = info.model.as_ref().map_or(1.0, |m| m.scale);
                    let fx = info
                        .fx
                        .iter()
                        .filter_map(|f| {
                            let p = f.at + f.offset / model_scale;
                            let at = block_item_point(blocks, b, item, p)?;
                            Some((f.system.clone(), at, f.scale * size, f.tint))
                        })
                        .collect();
                    self.held_fx.push(HeldFx {
                        who,
                        what: b as u64,
                        fx,
                    });
                }
                block_item(blocks, b, item, out);
                false
            }
            _ => false,
        }
    }

    fn draw_static(
        &mut self,
        blocks: &mut Blocks,
        model: &str,
        texture: Option<&str>,
        place: Mat4,
        out: &mut Vec<Vertex>,
    ) -> bool {
        let Some(rig) = self.rig(blocks, model) else {
            return false;
        };
        let Some((spot, scale, new)) = texture.and_then(|t| blocks.entity_texture(t)) else {
            return false;
        };
        let pose = rig::pose(&rig, &[]);
        emit(&rig, &pose, place, (spot, scale), out);
        new
    }
}

/// The own player as the game has it this frame (third person).
pub struct OwnPose {
    pub at: Vec3,
    pub yaw: f32,
    /// Where it looks up or down (radians).
    pub pitch: f32,
    /// Horizontal speed, blocks a second.
    pub speed: f32,
    pub states: proto::MovementStates,
    pub held: Vec<Held>,
    /// An action playing (a swing): file, speed, seconds into it.
    pub action: Option<(String, f32, f32)>,
}

/// What a player holds, in which hand.
#[derive(Clone, Debug)]
pub struct Held {
    pub model: Option<String>,
    pub texture: Option<String>,
    pub scale: f32,
    pub block: Option<u16>,
    /// Held in the left hand (a utility: the off-hand animations hold it).
    pub left: bool,
    /// Its animation set's id (`PlayerAnimationsId`).
    pub anims: Option<String>,
    /// The particle effects on its model.
    pub particles: Arc<Vec<proto::ModelParticle>>,
}

/// The nodes of the arms: under `R-Shoulder` or `L-Shoulder`.
fn arm_nodes(rig: &Rig) -> Vec<bool> {
    let mut keep = vec![false; rig.nodes.len()];
    for (i, n) in rig.nodes.iter().enumerate() {
        keep[i] =
            n.name == "R-Shoulder" || n.name == "L-Shoulder" || n.parent.is_some_and(|p| keep[p]);
    }
    keep
}

impl Entities {
    /// How long an animation file lasts, in seconds (`None` until read).
    pub fn anim_seconds(&mut self, blocks: &Blocks, path: &str) -> Option<f32> {
        let a = self.anim(blocks, path)?;
        Some(a.duration / rig::FPS)
    }

    /// The own player's arms and what it holds, for first person: the
    /// player's model posed by a first-person animation (`anim`: file,
    /// speed, looping) at `clock` seconds, only its arms shown, placed by
    /// `place` (the model's feet frame). Returns whether the atlas gained
    /// a texture.
    pub fn first_person(
        &mut self,
        blocks: &mut Blocks,
        place: Mat4,
        anim: Option<(&str, f32, bool)>,
        clock: f32,
        held: Option<&Held>,
        out: &mut Vec<Vertex>,
    ) -> bool {
        let own = self.own;
        let Some(e) = self.list.get(&own).cloned() else {
            return false;
        };
        let Some(look) = &e.look else { return false };
        let mut look = look.clone();
        if look.path.ends_with("Player.blockymodel") {
            if !self.dressed.contains_key(&own) {
                let d = self.dress_of(blocks, own, &e);
                self.dressed.insert(own, d);
            }
            let d = &self.dressed[&own];
            if let Some(b) = &d.body {
                look.gradient = Some(b.clone());
            }
            look.attachments.extend(d.parts.iter().cloned());
        }
        let Some(rig) = self.rig(blocks, &look.path) else {
            return false;
        };
        let a = anim.and_then(|(p, _, _)| self.anim(blocks, p));
        let mut pose = match (&a, anim) {
            (Some(a), Some((_, speed, looping))) => {
                let t = a.frame(clock * speed, looping);
                rig::pose(&rig, &[(a, t, 1.0)])
            }
            _ => rig::pose(&rig, &[]),
        };
        if std::env::var_os("AERIE_FP_DEBUG").is_some()
            && let Some(&h) = rig.by_name.get("R-Hand")
        {
            let rest = rig::pose(&rig, &[]);
            let lh = rig.by_name.get("L-Hand").copied().unwrap_or(h);
            let head = rig.by_name.get("Head").copied().unwrap_or(h);
            eprintln!(
                "fp: anim {} scale {} R-Hand posed {:?} rest {:?} L-Hand posed {:?} head {:?}",
                a.is_some(),
                look.rig_scale(),
                pose.world[h].w_axis.truncate(),
                rest.world[h].w_axis.truncate(),
                pose.world[lh].w_axis.truncate(),
                rest.world[head].w_axis.truncate(),
            );
        }
        let keep = arm_nodes(&rig);
        for (v, k) in pose.visible.iter_mut().zip(&keep) {
            *v &= *k;
        }
        let place = place * Mat4::from_scale(Vec3::splat(look.rig_scale()));
        let mut changed = false;
        let tex = look.texture.as_deref().and_then(|t| {
            let (spot, scale, new) = texture(blocks, t, look.gradient.as_ref())?;
            changed |= new;
            Some((spot, scale))
        });
        if let Some(tex) = tex {
            emit(&rig, &pose, place, tex, out);
        }
        // Cosmetics on the arms (sleeves, gloves): a part's node shows when
        // the main model's node it hangs from does.
        for part in &look.attachments {
            let Some(att) = self.rig(blocks, &part.model) else {
                continue;
            };
            let t = part.texture.as_deref().or(look.texture.as_deref());
            let g = part.gradient.as_ref().or(look.gradient.as_ref());
            let Some((spot, scale, new)) = t.and_then(|t| texture(blocks, t, g)) else {
                continue;
            };
            changed |= new;
            let mut ap = attach_pose(&att, &rig, &pose);
            let mut shown = vec![false; att.nodes.len()];
            for (i, n) in att.nodes.iter().enumerate() {
                shown[i] = match rig.by_name.get(&n.name) {
                    Some(&mi) => keep[mi],
                    None => n.parent.is_some_and(|p| shown[p]),
                };
                ap.visible[i] &= shown[i];
            }
            emit(&att, &ap, place, (spot, scale), out);
        }
        if let Some(h) = held {
            self.drawing = Some(FIRST_PERSON);
            changed |= self.draw_held(blocks, &rig, &pose, place, look.rig_scale(), h, out);
            self.drawing = None;
        }
        changed
    }
}

/// A texture in the atlas, coloured by a gradient when it has one.
fn texture(
    blocks: &mut Blocks,
    path: &str,
    gradient: Option<&(String, String)>,
) -> Option<([u16; 2], f32, bool)> {
    match gradient {
        Some((set, id)) => blocks.tinted_texture(path, set, id),
        None => blocks.entity_texture(path),
    }
}

/// Turns the head (and what hangs from it) to where the entity looks:
/// `look` is the yaw from the body and the pitch, kept within what a neck
/// does.
fn turn_head(rig: &Rig, pose: &mut rig::Pose, look: (f32, f32)) {
    let (yaw, pitch) = (look.0.clamp(-1.2, 1.2), look.1.clamp(-0.9, 0.9));
    if yaw.abs() < 1e-3 && pitch.abs() < 1e-3 {
        return;
    }
    let Some(&h) = rig.by_name.get("Head") else {
        return;
    };
    let at = pose.world[h];
    // Models face +Z: a pitch up turns the face up (about -X).
    let turned = at * Mat4::from_rotation_y(yaw) * Mat4::from_rotation_x(-pitch);
    let change = turned * at.inverse();
    // The head and every node under it (nodes come after their parents).
    let mut under = vec![false; rig.nodes.len()];
    under[h] = true;
    for (i, n) in rig.nodes.iter().enumerate() {
        if i != h && n.parent.is_some_and(|p| under[p]) {
            under[i] = true;
        }
        if under[i] {
            pose.world[i] = change * pose.world[i];
        }
    }
}

/// An attachment's pose: its nodes named like the main model's take
/// those nodes' places.
fn attach_pose(att: &Rig, main: &Rig, main_pose: &rig::Pose) -> rig::Pose {
    let mut p = rig::pose(att, &[]);
    for (i, n) in att.nodes.iter().enumerate() {
        if let Some(&mi) = main.by_name.get(&n.name) {
            p.world[i] = main_pose.world[mi];
            p.visible[i] = main_pose.visible[mi];
        } else if let Some(pi) = n.parent {
            // A node sits after its parent's shape offset. Under a node the
            // main model has (a piece's `Head`, often an empty node), that
            // is the main model's shape offset: the face sits on the head's
            // box, not 20 units under it.
            let mut pos = n.pos;
            if let Some(&mp) = main.by_name.get(&att.nodes[pi].name) {
                pos += main.nodes[mp].offset - att.nodes[pi].offset;
            }
            let local = Mat4::from_rotation_translation(n.rot, pos / crate::model::UNIT);
            p.world[i] = p.world[pi] * local;
        }
    }
    p
}

/// The rig's faces in `pose`, placed by `place`, textured from the atlas
/// at `spot` (texels scaled by `scale` if the picture was made smaller).
fn emit(
    rig: &Rig,
    pose: &rig::Pose,
    place: Mat4,
    (spot, scale): ([u16; 2], f32),
    out: &mut Vec<Vertex>,
) {
    for (pos, q) in rig::faces(rig, pose) {
        let p = pos.map(|p| place.transform_point3(p));
        let n = (p[1] - p[0]).cross(p[3] - p[0]).normalize_or_zero();
        let l = if q.shaded {
            crate::mesh::shade_of(n)
        } else {
            0.9
        };
        let c = (255.0 * l) as u8;
        let mid = q
            .tex
            .iter()
            .fold([0.0f32; 2], |m, t| [m[0] + t[0] / 4.0, m[1] + t[1] / 4.0]);
        for (k, pk) in p.iter().enumerate() {
            let t = q.tex[k];
            let toward = |v: f32, c: f32| v + (c - v).signum() * 0.03f32.min((c - v).abs());
            out.push(Vertex {
                pos: pk.to_array(),
                uv: [
                    spot[0] as f32 + toward(t[0], mid[0]) * scale / TILE as f32,
                    spot[1] as f32 + toward(t[1], mid[1]) * scale / TILE as f32,
                ],
                color: [c, c, c, 255],
                light: crate::mesh::FULL_SKY,
            });
        }
    }
}

/// The particle effects on something held this frame.
#[derive(Clone, Debug)]
pub struct HeldFx {
    /// Whose hand (an entity's id, or `FIRST_PERSON`).
    pub who: u64,
    /// What is held (a block id, or a model's hash): another thing starts
    /// its effects anew.
    pub what: u64,
    /// Each effect: its system, where, its scale and its tint.
    pub fx: Vec<(String, Vec3, f32, [f32; 3])>,
}

/// Where point `p` of block `b`'s model (model space, blocks) is when
/// `block_item` draws it by `place`.
pub fn block_item_point(blocks: &Blocks, b: u16, place: Mat4, p: Vec3) -> Option<Vec3> {
    let info = blocks.info.get(&b)?;
    let m = match &info.model {
        Some(m) if info.cube.is_empty() => m,
        _ => return Some(place.transform_point3(p - Vec3::new(0.0, 0.5, 0.0))),
    };
    Some(place.transform_point3(p * m.scale - item_centre(m)))
}

/// The middle of what a block's model fills (a loaf lies low in its cell,
/// a torch stands up through it), scaled.
fn item_centre(m: &crate::blocks::ModelLook) -> Vec3 {
    let (lo, hi) = m.shape.quads.iter().flat_map(|q| q.pos).fold(
        (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)),
        |(lo, hi), p| (lo.min(p * m.scale), hi.max(p * m.scale)),
    );
    if lo.x <= hi.x {
        (lo + hi) * 0.5
    } else {
        Vec3::new(0.0, 0.5, 0.0)
    }
}

/// A block of type `b` as a unit cube centred on `place`'s origin.
/// A block as an item (held, dropped): its cube, or else its model (a
/// torch, a lantern), centred on `place`'s origin, a block across.
pub fn block_item(blocks: &Blocks, b: u16, place: Mat4, out: &mut Vec<Vertex>) {
    let Some(info) = blocks.info.get(&b) else {
        return;
    };
    if !info.cube.is_empty() {
        cube(blocks, b, place, out);
        return;
    }
    let Some(m) = &info.model else { return };
    let Some(&(_, spot)) = m.textures.first() else {
        return;
    };
    let tile = crate::blocks::TILE as f32;
    let centre = item_centre(m);
    for q in &m.shape.quads {
        let n = place.transform_vector3(q.normal).normalize_or_zero();
        let l = if q.shaded {
            crate::mesh::shade_of(n)
        } else {
            0.9
        };
        let t = m.tint;
        let col = [
            (t[0] as f32 * l) as u8,
            (t[1] as f32 * l) as u8,
            (t[2] as f32 * l) as u8,
            255,
        ];
        for k in 0..4 {
            let p = q.pos[k] * m.scale - centre;
            out.push(Vertex {
                pos: place.transform_point3(p).to_array(),
                uv: [
                    spot[0] as f32 + q.tex[k][0] / tile,
                    spot[1] as f32 + q.tex[k][1] / tile,
                ],
                color: col,
                light: crate::mesh::FULL_SKY,
            });
        }
    }
}

pub fn cube(blocks: &Blocks, b: u16, place: Mat4, out: &mut Vec<Vertex>) {
    let Some(info) = blocks.info.get(&b) else {
        return;
    };
    let Some(look) = info.cube.first() else {
        return;
    };
    // `FACES` order: east, west, up, down, south, north.
    let faces: [(Vec3, Vec3, Vec3); 6] = [
        (Vec3::X, Vec3::NEG_Z, Vec3::Y),
        (Vec3::NEG_X, Vec3::Z, Vec3::Y),
        (Vec3::Y, Vec3::X, Vec3::NEG_Z),
        (Vec3::NEG_Y, Vec3::X, Vec3::Z),
        (Vec3::Z, Vec3::X, Vec3::Y),
        (Vec3::NEG_Z, Vec3::NEG_X, Vec3::Y),
    ];
    for (f, (n, r, u)) in faces.into_iter().enumerate() {
        let tile = look.tiles[f];
        let t = info.tint[f];
        let l = crate::mesh::shade_of(place.transform_vector3(n).normalize_or_zero());
        let col = [
            (t[0] as f32 * l) as u8,
            (t[1] as f32 * l) as u8,
            (t[2] as f32 * l) as u8,
            255,
        ];
        let c = n * 0.5;
        let corners = [(-0.5, -0.5), (0.5, -0.5), (0.5, 0.5), (-0.5, 0.5)];
        for (a, b2) in corners {
            let p = place.transform_point3(c + r * a + u * b2);
            out.push(Vertex {
                pos: p.to_array(),
                uv: [tile[0] as f32 + a + 0.5, tile[1] as f32 + 0.5 - b2],
                color: col,
                light: crate::mesh::FULL_SKY,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn moved(id: i32, x: f64) -> proto::EntityUpdates {
        proto::EntityUpdates {
            removed: None,
            updates: Some(vec![proto::EntityUpdate {
                network_id: id,
                removed: None,
                updates: Some(vec![proto::ComponentUpdate::TransformUpdate(Box::new(
                    proto::TransformUpdate {
                        transform: proto::ModelTransform {
                            position: Some(proto::Position { x, y: 64.0, z: 0.0 }),
                            body_orientation: None,
                            look_orientation: None,
                        },
                    },
                ))]),
            }]),
        }
    }

    #[test]
    fn entities_glide_to_where_the_server_puts_them_and_walk() {
        let mut e = Entities::default();
        e.update(&moved(7, 0.0));
        assert_eq!(e.list[&7].at, Vec3::new(0.0, 64.0, 0.0));
        assert_eq!(e.list[&7].set_name(), "Idle");
        for i in 1..=10 {
            e.tick(1.0 / 30.0);
            e.update(&moved(7, i as f64 * 0.1));
        }
        let ent = &e.list[&7];
        // Three blocks a second: walking, close behind its target.
        assert!(ent.speed > 1.0, "{}", ent.speed);
        assert_eq!(ent.set_name(), "Walk");
        assert!((ent.at.x - 1.0).abs() < 0.3, "{}", ent.at);
        // Gone when the server says so.
        e.update(&proto::EntityUpdates {
            removed: Some(vec![7]),
            updates: None,
        });
        assert!(e.list.is_empty());
    }

    fn modelled(
        id: i32,
        scale: f32,
        entity_scale: f32,
        hitbox: Option<proto::Hitbox>,
    ) -> proto::EntityUpdates {
        proto::EntityUpdates {
            removed: None,
            updates: Some(vec![proto::EntityUpdate {
                network_id: id,
                removed: None,
                updates: Some(vec![proto::ComponentUpdate::ModelUpdate(Box::new(
                    proto::ModelUpdate {
                        model: Some(proto::Model {
                            path: Some("Bear.blockymodel".into()),
                            scale,
                            hitbox,
                            crouch_offset: -0.4,
                            ..Default::default()
                        }),
                        entity_scale,
                    },
                ))]),
            }]),
        }
    }

    #[test]
    fn a_model_is_sized_by_its_scale_over_64_and_never_by_entity_scale() {
        let mut e = Entities::default();
        // A bear the server scaled by 1.2: Model.scale already holds it,
        // entityScale says it again.
        e.update(&modelled(3, 1.2, 1.2, None));
        let look = e.list[&3].look.clone().unwrap();
        // The rig is in block-model units (32 a block): a model unit is
        // 1.2 / 64 blocks, so the rig is scaled by 1.2 * 32 / 64.
        assert!(
            (look.rig_scale() - 0.6).abs() < 1e-6,
            "{}",
            look.rig_scale()
        );
        // 115 model units at scale 1 are 1.8 blocks.
        let one = Look {
            scale: 1.0,
            ..look.clone()
        };
        let tall = 115.0 / crate::model::UNIT * one.rig_scale();
        assert!((tall - 1.797).abs() < 1e-3, "{tall}");
        // entityScale is not kept for a model.
        assert_eq!(e.list[&3].scale, 1.0);
    }

    #[test]
    fn the_hitbox_is_the_models_or_the_default_and_poses_raise_its_top() {
        let mut e = Entities::default();
        e.update(&modelled(4, 1.0, 1.0, None));
        let look = e.list[&4].look.clone().unwrap();
        assert_eq!(look.hitbox, DEFAULT_HITBOX);
        let h = proto::Hitbox {
            min_x: -0.8,
            min_y: 0.0,
            min_z: -1.3,
            max_x: 0.8,
            max_y: 1.8,
            max_z: 1.0,
        };
        e.update(&modelled(5, 1.0, 1.0, Some(h)));
        let look = e.list[&5].look.clone().unwrap();
        assert_eq!(look.hitbox, [-0.8, 0.0, -1.3, 0.8, 1.8, 1.0]);
        assert_eq!(look.hitbox_in(HitboxPose::Standing), look.hitbox);
        let crouch = look.hitbox_in(HitboxPose::Crouching);
        assert!((crouch[4] - 1.4).abs() < 1e-6);
        assert_eq!(crouch[..4], look.hitbox[..4]);
    }
}

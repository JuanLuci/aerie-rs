//! The probe as a client that attacks (`attack`): it turns to a creature,
//! runs its own copy of the primary interaction chain of what it holds
//! with the chain runner acting as the client (`Manager::act_as_client`),
//! and sends the step states a client sends as the chain goes: its
//! selector's hits (the entity, where it was hit and stood, where the
//! attacker stood) and the forks they make.

use std::collections::HashMap;

use aerie_protocol::proto;
use anyhow::{Context, Result};

use super::state::{Seen, State};
use crate::chains::{self, Ctx, Host, Move, PlaceRequest, Pos};
use crate::hitzone::{Aabb, Body, Cell, Pose, Scene};

const PRIMARY: i32 = 0;
const SECONDARY: i32 = 1;
const ABILITY2: i32 = proto::InteractionType::ABILITY2.0;
const ABILITY3: i32 = proto::InteractionType::ABILITY3.0;
/// The eye height of the default player model, when the probe's own model
/// was not seen.
const EYE: f32 = 1.6;

/// The chain runner's view of the interaction registries the server sent;
/// each interaction's type comes from its packet's kind.
pub fn book(s: &State) -> Result<chains::Book> {
    use aerie_protocol::wire::Wire;
    let inters = s.raw.get(&66).context("attack: no interactions registry")?;
    let roots = s
        .raw
        .get(&67)
        .context("attack: no root interactions registry")?;
    let (m, _) = proto::UpdateInteractions::decode(inters, 0)?;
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
    chains::Book::build(
        inters,
        roots,
        s.raw.get(&68).map(Vec::as_slice),
        s.raw.get(&54).map(Vec::as_slice),
        s.raw.get(&40).map(Vec::as_slice),
        &table,
    )
}

/// The creature nearest to the probe (a player when `players`).
pub fn nearest(s: &State, players: bool) -> Option<(i32, Seen)> {
    let at = s.position?;
    s.entities
        .iter()
        .filter(|(_, e)| e.player == players && e.hitbox.is_some() && !e.projectile)
        .min_by(|a, b| {
            let d = |e: &Seen| (0..3).map(|i| (e.at[i] - at[i]).powi(2)).sum::<f64>();
            d(a.1).total_cmp(&d(b.1))
        })
        .map(|(i, e)| (*i, e.clone()))
}

/// The look (yaw, pitch) from the probe's eyes to the middle of an
/// entity's hit box.
pub fn aim(s: &State, e: &Seen) -> Option<(f32, f32)> {
    let at = s.position?;
    let eye = at[1] + s.eye.unwrap_or(EYE) as f64;
    let h = e.hitbox?;
    let mid = [
        e.at[0] + (h[0] + h[3]) / 2.0,
        e.at[1] + (h[1] + h[4]) / 2.0,
        e.at[2] + (h[2] + h[5]) / 2.0,
    ];
    let (dx, dy, dz) = (mid[0] - at[0], mid[1] - eye, mid[2] - at[2]);
    // A yaw of 0 looks towards −z.
    let yaw = (-dx).atan2(-dz) as f32;
    let pitch = dy.atan2((dx * dx + dz * dz).sqrt()) as f32;
    Some((yaw, pitch))
}

/// What the chain runner sees of the world while the probe attacks: its
/// own pose, the other entities, the cells around it.
pub struct Probe {
    pub id: i32,
    pub at: [f64; 3],
    pub eye: f32,
    pub yaw: f32,
    pub pitch: f32,
    pub creative: bool,
    pub slot: i32,
    pub held: Option<String>,
    /// The ability bench (section −11): slot → item.
    pub bench: HashMap<i32, String>,
    pub entities: Vec<(i32, Seen)>,
    pub cells: HashMap<Pos, i32>,
    /// Its stats: value, minimum, maximum.
    pub stats: HashMap<i32, (f32, f32, f32)>,
    /// A projectile it launches is its own to predict: it tells the
    /// server the id of its copy, flies the copy and reports its hit.
    pub predict: bool,
    /// The projectile configs the server sent (spec 44).
    pub projectiles: std::sync::Arc<crate::projectile::Book>,
    /// Its own copies in flight.
    pub flying: Vec<Copy>,
    /// The chain id its next chain takes.
    pub next_chain: i32,
}

/// A projectile the probe predicts: its flight, the kind, its id.
pub struct Copy {
    pub flight: crate::projectile::Flight,
    pub kind: std::sync::Arc<crate::projectile::Kind>,
    pub id: uuid::Uuid,
    pub ticks: u32,
}

/// The projectile configs of the registry the server sent, each with its
/// model's hit box.
pub fn projectiles(s: &State) -> crate::projectile::Book {
    use aerie_protocol::wire::Wire;
    let mut b = crate::projectile::Book::default();
    let Some(raw) = s.raw.get(&85) else {
        return b;
    };
    let Ok((m, _)) = proto::UpdateProjectileConfigs::decode(raw, 0) else {
        return b;
    };
    for (k, c) in m.configs.into_iter().flatten() {
        let Some(model) = &c.model else { continue };
        let Some(h) = &model.hitbox else { continue };
        let bx = [h.min_x, h.min_y, h.min_z, h.max_x, h.max_y, h.max_z].map(|v| v as f64);
        let asset = model.asset_id.clone().unwrap_or_default();
        b.insert(crate::projectile::newer_kind(&k, &c, asset, bx));
    }
    b
}

impl Probe {
    pub fn new(s: &mut State) -> Result<Probe> {
        let at = s.position.context("attack: position not known")?;
        let look = s.look.unwrap_or_default();
        let mut cells = HashMap::new();
        let (bx, by, bz) = (
            at[0].floor() as i32,
            at[1].floor() as i32,
            at[2].floor() as i32,
        );
        for x in bx - 12..=bx + 12 {
            for y in by - 6..=by + 8 {
                for z in bz - 12..=bz + 12 {
                    if let Some(b) = s.world.get(x, y, z) {
                        cells.insert((x, y, z), b);
                    }
                }
            }
        }
        Ok(Probe {
            id: s.client_id.unwrap_or(0),
            at,
            eye: s.eye.unwrap_or(EYE),
            yaw: look[0],
            pitch: look[1],
            creative: s.game_mode == Some(1),
            slot: s.active.get(&-1).copied().unwrap_or(0),
            held: s.held().map(|i| i.id.clone()),
            bench: s
                .sections
                .get(&-11)
                .map(|b| b.slots.iter().map(|(k, i)| (*k, i.id.clone())).collect())
                .unwrap_or_default(),
            entities: s.entities.iter().map(|(i, e)| (*i, e.clone())).collect(),
            cells,
            stats: s
                .stats
                .iter()
                .filter_map(|(i, v)| s.reg.stats.get(i).map(|t| (*i, (*v, t.min, t.max))))
                .collect(),
            predict: true,
            projectiles: std::sync::Arc::new(projectiles(s)),
            flying: Vec::new(),
            next_chain: s.next_chain,
        })
    }

    fn body(&self, id: i32, e: &Seen) -> Body {
        Body {
            id,
            at: e.at,
            hitbox: e.hitbox,
            player: e.player,
            attackable: true,
            rotation: e.body,
            ..Default::default()
        }
    }

    /// The probe's primary chain on what it holds, run as a client runs
    /// it; `send` gets each tick's states as the client sends them, with
    /// the chain id `chain_id`.
    pub async fn attack(
        &mut self,
        book: &chains::Book,
        chain_id: i32,
        send: impl FnMut(proto::SyncInteractionChains) -> Result<()>,
    ) -> Result<()> {
        self.run(book, PRIMARY, 0.0, chain_id, send).await
    }

    /// The primary interaction of what the probe holds, the button held
    /// `secs` seconds (a bow's draw), then let go.
    pub async fn hold_primary(
        &mut self,
        book: &chains::Book,
        secs: f32,
        chain_id: i32,
        send: impl FnMut(proto::SyncInteractionChains) -> Result<()>,
    ) -> Result<()> {
        self.run(book, PRIMARY, secs, chain_id, send).await
    }

    /// The secondary interaction of what the probe holds (a guard), the
    /// button held `secs` seconds, then let go.
    pub async fn hold_secondary(
        &mut self,
        book: &chains::Book,
        secs: f32,
        chain_id: i32,
        send: impl FnMut(proto::SyncInteractionChains) -> Result<()>,
    ) -> Result<()> {
        self.run(book, SECONDARY, secs, chain_id, send).await
    }

    /// Casts the core ability in the bench's first (`n` 2: Ability2) or
    /// fourth (3: Ability3) slot when it suits the held weapon, as a
    /// client casts it.
    pub async fn cast(
        &mut self,
        book: &chains::Book,
        n: i32,
        chain_id: i32,
        send: impl FnMut(proto::SyncInteractionChains) -> Result<()>,
    ) -> Result<()> {
        let ty = if n == 2 { ABILITY2 } else { ABILITY3 };
        self.run(book, ty, 0.0, chain_id, send).await
    }

    /// A chain of an interaction type run as a client runs it, the button
    /// held `hold` seconds.
    async fn run(
        &mut self,
        book: &chains::Book,
        ty: i32,
        hold: f32,
        chain_id: i32,
        mut send: impl FnMut(proto::SyncInteractionChains) -> Result<()>,
    ) -> Result<()> {
        let ty = proto::InteractionType(ty);
        let (ctx, root) = if ty.0 == ABILITY2 || ty.0 == ABILITY3 {
            // Cast from the bench (spec 18): its first or fourth slot.
            let at = if ty.0 == ABILITY2 { 0 } else { 3 };
            let ability = self
                .bench
                .get(&at)
                .filter(|a| book.can_cast(a, self.held.as_deref()))
                .cloned();
            let root = book
                .cast_root(ability.as_deref())
                .context("no core ability in that bench slot that suits what is held")?;
            let ctx = Ctx {
                section: crate::inventory::ABILITIES,
                slot: at,
                original: ability.clone(),
                held: ability,
                ..Default::default()
            };
            (ctx, root)
        } else {
            let root = book
                .held_root(self.held.as_deref(), ty)
                .or_else(|| book.held_root(None, ty))
                .context("nothing to run for that interaction type")?;
            let ctx = Ctx {
                section: -1,
                slot: self.slot,
                original: self.held.clone(),
                held: self.held.clone(),
                ..Default::default()
            };
            (ctx, root)
        };
        let mut m = chains::Manager::default();
        m.act_as_client = true;
        m.holding = hold > 0.0;
        let data = proto::InteractionChainData {
            entity_id: -1,
            target_slot: i32::MIN,
            ..Default::default()
        };
        m.start_local(ty, ctx, root, data);
        let dt = 1.0 / 30.0;
        let mut first = true;
        let ticks = ((hold + 10.0) / dt) as u32;
        // The chains its predicted projectiles' hits start: runner, id,
        // first packet still to send.
        let mut hits: Vec<(chains::Manager, i32, bool)> = Vec::new();
        for t in 0..ticks {
            if t as f32 * dt >= hold {
                m.holding = false;
            }
            m.tick(book, self, dt);
            if let Some(mut p) = m.take_packet() {
                // The runner numbers its chain its own way.
                for c in &mut p.updates {
                    let top = c.forked_id.is_none();
                    self.as_client(c, chain_id, first && top);
                    first &= !top;
                }
                if !p.updates.is_empty() {
                    tracing::debug!("attack → {p:?}");
                    send(p)?;
                }
            }
            let new = self.fly_copies();
            hits.extend(new);
            for (hm, id, first) in &mut hits {
                hm.tick(book, self, dt);
                if let Some(mut p) = hm.take_packet() {
                    for c in &mut p.updates {
                        let top = c.forked_id.is_none();
                        self.as_client(c, *id, *first && top);
                        *first &= !top;
                    }
                    if !p.updates.is_empty() {
                        tracing::debug!("projectile → {p:?}");
                        send(p)?;
                    }
                }
            }
            hits.retain(|(hm, ..)| hm.has_chains());
            if !m.has_chains() && self.flying.is_empty() && hits.is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_secs_f32(dt)).await;
        }
        Ok(())
    }

    /// Its predicted projectiles fly one tick; each that hits something
    /// starts its hit (or miss) chain, as a client reports it.
    fn fly_copies(&mut self) -> Vec<(chains::Manager, i32, bool)> {
        use crate::projectile::Outcome;
        let mut out = Vec::new();
        let mut flying = std::mem::take(&mut self.flying);
        flying.retain_mut(|c| {
            c.ticks += 1;
            let o = c
                .flight
                .tick(&*self, crate::projectile::tick_seconds(), &[self.id]);
            let (ty, target, at, cell) = match o {
                Outcome::Hit(at, id, _) => (proto::InteractionType::PROJECTILE_HIT, id, at, None),
                Outcome::Landed(at, cell) => {
                    (proto::InteractionType::PROJECTILE_MISS, -1, at, Some(cell))
                }
                _ => return c.ticks < 300,
            };
            let Some(root) = c.kind.roots.iter().find(|r| r.0 == ty).map(|r| r.1) else {
                return false;
            };
            let mut hm = chains::Manager::default();
            hm.act_as_client = true;
            let ctx = Ctx {
                section: -1,
                slot: self.slot,
                original: self.held.clone(),
                held: self.held.clone(),
                target_entity: (target >= 0).then_some(target),
                hit_location: Some(at),
                target_block: cell.map(|c| (c[0], c[1], c[2])),
                target_raw: cell.map(|c| (c[0], c[1], c[2])),
                ..Default::default()
            };
            let data = proto::InteractionChainData {
                entity_id: target,
                proxy_id: c.id,
                hit_location: Some([at[0] as f32, at[1] as f32, at[2] as f32]),
                block_position: cell.map(|c| proto::BlockPosition {
                    x: c[0],
                    y: c[1],
                    z: c[2],
                }),
                target_slot: i32::MIN,
                ..Default::default()
            };
            tracing::info!("predicted projectile hit {ty:?} at {at:?} ({target})");
            hm.start_local(ty, ctx, root, data);
            out.push((hm, self.next_chain, true));
            self.next_chain += 1;
            false
        });
        self.flying = flying;
        out
    }

    /// A chain's states as the runner writes them for a client, turned
    /// into what the client itself sends.
    fn as_client(&self, c: &mut proto::SyncInteractionChain, chain_id: i32, first: bool) {
        fn ids(c: &mut proto::SyncInteractionChain, chain_id: i32) {
            c.chain_id = chain_id;
            for f in c.new_forks.iter_mut().flatten() {
                ids(f, chain_id);
            }
        }
        ids(c, chain_id);
        // A fork keeps what the runner says of it (its root).
        if c.forked_id.is_some() {
            return;
        }
        c.initial = first;
        c.override_root_interaction = i32::MIN;
        c.equip_slot = 0;
        if first {
            c.active_hotbar_slot = self.slot;
            c.active_utility_slot = -1;
            c.active_tools_slot = -1;
            c.item_in_hand_id = self.held.clone();
        }
    }
}

/// The world as the probe's own projectiles see it: the cells it knows
/// (any block a unit box), the entities it sees.
impl crate::projectile::Space for Probe {
    fn boxes(&self, x: i32, y: i32, z: i32) -> Option<Vec<crate::projectile::Aabb>> {
        self.cells
            .get(&(x, y, z))
            .filter(|b| **b != 0)
            .map(|_| vec![[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]])
    }
    fn block(&self, x: i32, y: i32, z: i32) -> i32 {
        self.cells.get(&(x, y, z)).copied().unwrap_or(0)
    }
    fn targets(&self, _at: [f64; 3], _radius: f64) -> Vec<crate::projectile::Target> {
        self.entities
            .iter()
            .filter(|(i, e)| *i != self.id && !e.projectile)
            .filter_map(|(i, e)| {
                Some(crate::projectile::Target {
                    id: *i,
                    at: e.at,
                    hitbox: e.hitbox?,
                    yaw: e.body[0],
                    details: Vec::new(),
                })
            })
            .collect()
    }
}

impl Scene for Probe {
    fn pose(&self) -> Pose {
        Pose {
            id: self.id,
            at: self.at,
            eye: self.eye,
            yaw: self.yaw,
            pitch: self.pitch,
        }
    }

    fn bodies_near(&self, center: [f64; 3], range: f64) -> Vec<Body> {
        let mut v: Vec<(bool, Body)> = self
            .entities
            .iter()
            .filter(|(_, e)| {
                (0..3).map(|i| (e.at[i] - center[i]).powi(2)).sum::<f64>() < range * range
            })
            .map(|(i, e)| (!e.player, self.body(*i, e)))
            .collect();
        v.sort_by_key(|b| b.0);
        v.into_iter().map(|b| b.1).collect()
    }

    fn bodies_in(&self, min: [f64; 3], max: [f64; 3]) -> Vec<Body> {
        let mut v: Vec<(bool, Body)> = self
            .entities
            .iter()
            .filter(|(_, e)| (0..3).all(|i| e.at[i] >= min[i] && e.at[i] <= max[i]))
            .map(|(i, e)| (e.player, self.body(*i, e)))
            .collect();
        v.sort_by_key(|b| b.0);
        v.into_iter().map(|b| b.1).collect()
    }

    fn cell(&self, x: i32, y: i32, z: i32) -> Option<Cell> {
        Some(Cell {
            id: self.cells.get(&(x, y, z)).copied().unwrap_or(0),
            rot: 0,
            filler: [0; 3],
            fluid: 0,
        })
    }

    fn solid(&self, id: i32) -> Option<bool> {
        Some(id != 0)
    }

    fn hit_boxes(&self, id: i32, _rot: i32) -> Option<Vec<Aabb>> {
        (id != 0).then(|| vec![[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]])
    }
}

/// A client does not act on the world while it runs its chain: the server
/// does. What the runner asks is answered from what the probe knows.
impl Host for Probe {
    fn creative(&self) -> bool {
        self.creative
    }
    fn active_slot(&self, section: i32) -> i32 {
        if section == -1 { self.slot } else { -1 }
    }
    fn item_at(&self, section: i32, slot: i32) -> Option<String> {
        if section == crate::inventory::ABILITIES {
            return self.bench.get(&slot).cloned();
        }
        (section == -1 && slot == self.slot)
            .then(|| self.held.clone())
            .flatten()
    }
    fn movement(&self) -> proto::MovementStates {
        proto::MovementStates {
            idle: true,
            horizontal_idle: true,
            on_ground: true,
            ..Default::default()
        }
    }
    fn block(&self, pos: Pos) -> Option<i32> {
        self.cells.get(&pos).copied()
    }
    fn cell(&self, pos: Pos) -> Option<(i32, proto::BlockRotation)> {
        self.cells.get(&pos).map(|b| (*b, Default::default()))
    }
    fn base_of(&self, pos: Pos) -> Pos {
        pos
    }
    fn in_reach(&self, _held: Option<&str>, _pos: Pos) -> bool {
        true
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
    fn cancel(&mut self, _chain: i32, _fork: Option<proto::ForkedChainId>) {}
    fn set_active_slot(&mut self, _section: i32, _slot: i32) {}
    fn change_hotbar_slot(&mut self, _slot: i32) {}
    /// The server decides; a client goes on as if it agreed (a bow takes
    /// its arrow).
    fn modify_inventory(&mut self, _m: &proto::ModifyInventoryInteraction, _ctx: &mut Ctx) -> bool {
        true
    }
    fn change_stats(&mut self, _s: &[(i32, f32)], _p: bool, _b: proto::ChangeStatBehaviour) {}
    fn apply_effect(&mut self, _on: Option<i32>, _effect: i32, _duration: Option<f32>) {}
    fn has_effect(&self, _on: Option<i32>, _effect: i32) -> bool {
        false
    }
    fn clear_effect(&mut self, _on: Option<i32>, _effect: i32) {}
    fn stat(&self, index: i32) -> Option<(f32, f32, f32)> {
        self.stats.get(&index).copied()
    }
    fn move_item(&mut self, _m: &Move) {}
    fn scene(&self) -> Option<&dyn Scene> {
        Some(self)
    }
    fn play(&mut self, _p: proto::PlayInteractionFor, _view: f64, _owner_too: bool) {}
    fn network_id(&self) -> i32 {
        self.id
    }
    /// A client launching a projectile tells where from (its eyes), the
    /// look, and the id of its own copy of the projectile, which it then
    /// flies itself.
    fn client_launch(&mut self, launch: &chains::Launch) -> Option<chains::ClientLaunch> {
        let at = proto::Position {
            x: self.at[0],
            y: self.at[1] + self.eye as f64,
            z: self.at[2],
        };
        let look = proto::Direction {
            yaw: self.yaw,
            pitch: self.pitch,
            roll: 0.0,
        };
        let id = self.predict.then(uuid::Uuid::new_v4);
        if let (Some(id), Some(kind)) = (
            id,
            launch
                .config
                .as_deref()
                .and_then(|c| self.projectiles.config(c)),
        ) {
            let mut l = [look.yaw, look.pitch, look.roll];
            for (i, k) in [1, 0, 2].into_iter().enumerate() {
                if launch.ignore[i] {
                    l[k] = 0.0;
                }
            }
            let (pos, rot, vel) = crate::projectile::launch_newer(&kind, [at.x, at.y, at.z], l);
            self.flying.push(Copy {
                flight: crate::projectile::Flight::new(
                    pos,
                    rot,
                    vel,
                    kind.bx,
                    kind.physics.clone(),
                ),
                kind,
                id,
                ticks: 0,
            });
        }
        Some(chains::ClientLaunch { at, look, id })
    }
}

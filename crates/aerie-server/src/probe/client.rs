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
        .filter(|(_, e)| e.player == players && e.hitbox.is_some())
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
    pub entities: Vec<(i32, Seen)>,
    pub cells: HashMap<Pos, i32>,
    /// Its stats: value, minimum, maximum.
    pub stats: HashMap<i32, (f32, f32, f32)>,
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
        for x in bx - 6..=bx + 6 {
            for y in by - 3..=by + 6 {
                for z in bz - 6..=bz + 6 {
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
            entities: s.entities.iter().map(|(i, e)| (*i, e.clone())).collect(),
            cells,
            stats: s
                .stats
                .iter()
                .filter_map(|(i, v)| s.reg.stats.get(i).map(|t| (*i, (*v, t.min, t.max))))
                .collect(),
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
        let root = book
            .held_root(self.held.as_deref(), ty)
            .or_else(|| book.held_root(None, ty))
            .context("nothing to run for that interaction type")?;
        let mut m = chains::Manager::default();
        m.act_as_client = true;
        m.holding = hold > 0.0;
        let ctx = Ctx {
            section: -1,
            slot: self.slot,
            original: self.held.clone(),
            held: self.held.clone(),
            ..Default::default()
        };
        let data = proto::InteractionChainData {
            entity_id: -1,
            target_slot: i32::MIN,
            ..Default::default()
        };
        m.start_local(ty, ctx, root, data);
        let dt = 1.0 / 30.0;
        let mut first = true;
        let ticks = ((hold + 10.0) / dt) as u32;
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
            if !m.has_chains() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_secs_f32(dt)).await;
        }
        Ok(())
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
    fn modify_inventory(&mut self, _m: &proto::ModifyInventoryInteraction, _ctx: &mut Ctx) -> bool {
        false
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
}

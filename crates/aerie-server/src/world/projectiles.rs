//! Projectiles in the world (spec 44): a projectile step launches one,
//! each tick it flies, what clients are sent of it, and what its hits and
//! misses do.
//!
//! A projectile of the newer kind runs its config's hit, miss and bounce
//! roots on its shooter's chains, with the projectile as the entity those
//! steps act for. When the shooter's client predicts it (it named its own
//! copy), the client reports the hit itself and the server only flies it
//! for everyone else. The older kind does its own damage, particles and
//! sounds, and stays a while after it lands.

use aerie_protocol::proto::{self, InteractionType as IT};

use super::{Ground, Hub, Inner, Outgoing, View, dist2, id, packet};
use crate::projectile::{self, Flight, Kind, Outcome, State, Target};

/// Seconds a projectile of the newer kind lasts without its own lifetime.
const NEWER_LIFE: f64 = 300.0;
/// Seconds one of the older kind lasts.
const OLDER_LIFE: f64 = 60.0;
/// How far its particles are seen.
const PARTICLE_RANGE: f64 = 75.0;
/// How far a client's launch point may be from the server's.
const DESYNC: f64 = 0.5 * 1.25;

/// One projectile in the world.
#[derive(Clone, Debug)]
pub(crate) struct Shot {
    pub kind: std::sync::Arc<Kind>,
    pub flight: Flight,
    /// The entity that launched it.
    pub shooter: i32,
    /// The id of the shooter's client's own copy, when it predicts it.
    pub predicted: Option<uuid::Uuid>,
    /// The rotation it was launched with (what clients see as its look).
    pub head: [f32; 3],
    pub announced: bool,
    /// Its transform changed this tick.
    pub moved: bool,
    /// It stopped flying this tick (older kind: clients are told).
    pub stopped: bool,
    /// Older kind: seconds it stays after a hit or a miss.
    pub dead_timer: Option<f64>,
    pub have_hit: bool,
    /// Seconds left before it disappears.
    pub life: f64,
    /// Removed: it goes at the start of the next tick.
    pub gone: bool,
    last_bounce: Option<[f64; 3]>,
}

/// The world as a flying projectile sees it.
struct Space<'a> {
    hub: &'a Hub,
    view: View<'a>,
}

impl projectile::Space for Space<'_> {
    fn boxes(&self, x: i32, y: i32, z: i32) -> Option<Vec<projectile::Aabb>> {
        crate::items::Blocks::solid_boxes(&self.view, x, y, z)
    }

    fn block(&self, x: i32, y: i32, z: i32) -> i32 {
        crate::support::World::block(&self.view, x, y, z).0
    }

    fn targets(&self, at: [f64; 3], radius: f64) -> Vec<Target> {
        let g = self.view.g;
        let near = |p: [f64; 3]| dist2(p, at) <= radius * radius;
        let mut out = Vec::new();
        for (id, e) in &g.players {
            if e.life.dead.is_some() {
                continue;
            }
            if let Some(b) = self.hub.player_body(*id, e)
                && let Some(h) = b.hitbox
                && near(b.at)
            {
                out.push(Target {
                    id: *id,
                    at: b.at,
                    hitbox: h,
                    yaw: b.rotation[0],
                    details: Vec::new(),
                });
            }
        }
        for (id, c) in &g.npcs {
            if c.corpse.is_some() || !near(c.position) {
                continue;
            }
            let b = self.hub.npc_body(*id, c);
            if let Some(h) = b.hitbox {
                out.push(Target {
                    id: *id,
                    at: b.at,
                    hitbox: h,
                    yaw: b.rotation[0],
                    details: Vec::new(),
                });
            }
        }
        out
    }
}

/// Where an entity's eyes are and where it looks (yaw, pitch, roll).
fn look_of(hub: &Hub, g: &Inner, who: i32) -> Option<([f64; 3], [f32; 3])> {
    if let Some(e) = g.players.get(&who) {
        let p = e.position.as_ref()?;
        let l = e.look.clone().unwrap_or_default();
        return Some(([p.x, p.y + hub.eye_height, p.z], [l.yaw, l.pitch, l.roll]));
    }
    let c = g.npcs.get(&who)?;
    let crouching = c.ai.as_ref().is_some_and(|a| a.states.crouching);
    let eye = c.model.eye_height
        + if crouching {
            c.model.crouch_offset
        } else {
            0.0
        };
    Some((
        [c.position[0], c.position[1] + eye as f64, c.position[2]],
        [c.look.yaw, c.look.pitch, c.look.roll],
    ))
}

impl Hub {
    pub fn with_projectiles(mut self, b: projectile::Book) -> Self {
        self.projectiles = b;
        self
    }

    /// A projectile step of `shooter`'s chain launches (spec 44,
    /// "Launching").
    pub(super) fn launch(
        &self,
        g: &mut Inner,
        ground: &Ground,
        shooter: i32,
        l: &crate::chains::Launch,
        client: Option<&proto::InteractionSyncData>,
        out: &mut Outgoing,
    ) {
        let kind = match (&l.config, &l.projectile) {
            (Some(c), _) => self.projectiles.config(c),
            (None, Some(a)) => self.projectiles.asset(a),
            _ => None,
        };
        let Some(kind) = kind else {
            tracing::debug!("launch: no projectile {:?}", l);
            return;
        };
        let Some((mut eye, mut look)) = look_of(self, g, shooter) else {
            return;
        };
        // The client's own launch point and look, when close enough to
        // the server's.
        if kind.newer
            && let Some(c) = client
            && let (Some(at), Some(rot)) = (&c.attacker_pos, &c.attacker_rot)
        {
            if dist2([at.x, at.y, at.z], eye) <= DESYNC {
                eye = [at.x, at.y, at.z];
                look = [rot.yaw, rot.pitch, rot.roll];
            } else {
                tracing::debug!("launch: client launch point too far, using the server's");
            }
        }
        if l.ignore[0] {
            look[1] = 0.0;
        }
        if l.ignore[1] {
            look[0] = 0.0;
        }
        if l.ignore[2] {
            look[2] = 0.0;
        }
        let (pos, rot, vel, head) = if kind.newer {
            let (pos, rot, vel) = projectile::launch_newer(&kind, eye, look);
            (pos, rot, vel, rot)
        } else {
            let rot = [
                look[0] + l.offset[1],
                look[1] + l.offset[0],
                look[2] + l.offset[2],
            ];
            let (pos, vel) = projectile::launch_older(&kind, eye, rot[0], rot[1]);
            (pos, rot, vel, [0.0; 3])
        };
        let predicted = client
            .and_then(|c| c.generated_uuid)
            .filter(|u| !u.is_nil() && kind.newer);
        let life = if kind.newer {
            if l.lifetime > 0.0 {
                l.lifetime as f64
            } else {
                NEWER_LIFE
            }
        } else {
            OLDER_LIFE
        };
        g.next_item = g.next_item.max(super::FIRST_ITEM_ID) + 1;
        let nid = g.next_item;
        let shot = Shot {
            flight: Flight::new(pos, rot, vel, kind.bx, kind.physics.clone()),
            kind: kind.clone(),
            shooter,
            predicted,
            head,
            announced: false,
            moved: false,
            stopped: false,
            dead_timer: None,
            have_hit: false,
            life,
            gone: false,
            last_bounce: None,
        };
        // The world hears it leave (never its shooter, who plays its own).
        if kind.launch_world_sound > 0
            && let Ok(p) =
                super::sound_3d_packet(kind.launch_world_sound, proto::SoundCategory::SFX, pos)
        {
            let reach = self.rules.sound_distance(kind.launch_world_sound) as f64;
            for (&pid, e) in &g.players {
                if pid != shooter
                    && let Some(q) = &e.position
                    && dist2([q.x, q.y, q.z], pos) <= reach * reach
                {
                    out.to.push((pid, p.clone()));
                }
            }
        }
        // The older kind wears the weapon that throws it.
        if !kind.newer {
            self.wear_shooter_weapon(g, shooter, 1, out);
        }
        g.shots.insert(nid, shot);
        // It flies its first tick the tick it is launched.
        self.fly(g, ground, nid, crate::items::DT, out);
    }

    /// The held weapon of a player wears `hits` times its loss per hit.
    fn wear_shooter_weapon(&self, g: &mut Inner, pid: i32, hits: u32, out: &mut Outgoing) {
        if let Some(e) = g.players.get_mut(&pid)
            && !e.creative
            && let Some(st) = e.inv.get(crate::inventory::HOTBAR, e.hotbar_slot)
            && !st.unbreakable()
            && !st.broken()
            && let Some(loss) = self.gather.weapon_wear(&st.item)
        {
            let worn = st.worn(-loss * hits as f64);
            let slot = e.hotbar_slot;
            e.inv
                .set(crate::inventory::HOTBAR, slot, Some(worn.clone()));
            e.weapon_worn = true;
            if worn.broken() {
                self.tell_broken(pid, &st, out);
            }
        }
    }

    /// Every projectile for one tick: the removed ones go, the older
    /// kind's stay runs out, the rest fly.
    pub(super) fn projectiles_step(
        &self,
        g: &mut Inner,
        ground: &Ground,
        _dt: f32,
        out: &mut Outgoing,
    ) {
        // The flight counts fixed ticks, as the official server does.
        let ids: Vec<i32> = g.shots.keys().copied().collect();
        for nid in ids {
            let Some(s) = g.shots.get_mut(&nid) else {
                continue;
            };
            s.moved = false;
            s.stopped = false;
            if s.gone {
                g.shots.remove(&nid);
                continue;
            }
            if let Some(t) = s.dead_timer.as_mut() {
                *t -= crate::items::DT as f64;
                if *t <= 0.0 {
                    let s = g.shots.remove(&nid).expect("a projectile");
                    self.older_death(g, ground, nid, &s, out);
                    continue;
                }
            }
            s.life -= crate::items::DT as f64;
            if s.life <= 0.0 {
                g.shots.remove(&nid);
                continue;
            }
            self.fly(g, ground, nid, crate::items::DT, out);
        }
    }

    /// One tick of one projectile's flight, and what it ran into.
    fn fly(&self, g: &mut Inner, ground: &Ground, nid: i32, dt: f32, out: &mut Outgoing) {
        let Some(mut s) = g.shots.remove(&nid) else {
            return;
        };
        let before = (s.flight.pos, s.flight.rot);
        let outcome = {
            let space = Space {
                hub: self,
                view: View {
                    g,
                    ground,
                    hub_rules: &self.rules,
                },
            };
            s.flight.tick(&space, dt as f64, &[s.shooter, nid])
        };
        if (s.flight.pos, s.flight.rot) != before {
            s.moved = true;
        }
        let shooter = s.shooter;
        let kind = s.kind.clone();
        match outcome {
            Outcome::Hit(at, target, detail) => {
                s.stopped = true;
                if kind.newer {
                    if s.predicted.is_none() {
                        self.impact(
                            g,
                            nid,
                            &s,
                            IT::PROJECTILE_HIT,
                            Some(target),
                            at,
                            None,
                            detail,
                        );
                    }
                } else {
                    self.older_hit(g, &mut s, target, at, out);
                }
            }
            Outcome::Landed(at, cell) => {
                s.stopped = true;
                if kind.newer {
                    if s.predicted.is_none() {
                        self.impact(g, nid, &s, IT::PROJECTILE_MISS, None, at, Some(cell), None);
                    }
                } else {
                    self.older_miss(g, &mut s, at, out);
                }
            }
            Outcome::Bounced(at) => {
                if kind.newer {
                    if s.predicted.is_none() {
                        self.impact(g, nid, &s, IT::PROJECTILE_BOUNCE, None, at, None, None);
                    }
                } else {
                    let far = s.last_bounce.is_none_or(|b| dist2(b, at) >= 0.5);
                    if far {
                        s.last_bounce = Some(at);
                        self.older_effect(
                            g,
                            &kind.older.bounce_particles,
                            kind.older.bounce_sound,
                            at,
                            out,
                        );
                    }
                }
            }
            Outcome::Moved | Outcome::Still => {}
        }
        // A shooter that left takes its projectiles with it.
        if !g.players.contains_key(&shooter) && !g.npcs.contains_key(&shooter) && kind.newer {
            s.gone = true;
        }
        g.shots.insert(nid, s);
    }

    /// A projectile of the newer kind ran into something: its config's
    /// root for that runs on its shooter's chains, for the projectile.
    #[allow(clippy::too_many_arguments)]
    fn impact(
        &self,
        g: &mut Inner,
        nid: i32,
        s: &Shot,
        ty: IT,
        target: Option<i32>,
        at: [f64; 3],
        cell: Option<[i32; 3]>,
        detail: Option<String>,
    ) {
        let Some(root) = s.kind.roots.iter().find(|(t, _)| *t == ty).map(|r| r.1) else {
            return;
        };
        let raw = cell.map(|c| (c[0], c[1], c[2]));
        let base = raw.map(|(x, y, z)| {
            let f = super::unpack_filler(g.filler_at((x, y, z)));
            (x - f[0], y - f[1], z - f[2])
        });
        let data = proto::InteractionChainData {
            entity_id: -1,
            target_slot: i32::MIN,
            ..Default::default()
        };
        if let Some(e) = g.players.get_mut(&s.shooter) {
            let held = e
                .inv
                .get(crate::inventory::HOTBAR, e.hotbar_slot)
                .map(|st| st.item);
            let ctx = crate::chains::Ctx {
                section: crate::inventory::HOTBAR,
                slot: e.hotbar_slot,
                original: held.clone(),
                held,
                target_entity: target,
                hit_location: Some(at),
                hit_detail: detail,
                target_block: base,
                target_raw: raw,
                proxy: Some(nid),
                ..Default::default()
            };
            e.chains.start_server_synced(ty, ctx, root, data);
        } else if let Some(a) = g.npcs.get_mut(&s.shooter).and_then(|c| c.ai.as_mut()) {
            let ctx = crate::chains::Ctx {
                section: crate::inventory::HOTBAR,
                slot: 0,
                target_entity: target,
                hit_location: Some(at),
                hit_detail: detail,
                target_block: base,
                target_raw: raw,
                proxy: Some(nid),
                ..Default::default()
            };
            a.chains.start_local(ty, ctx, root, data);
        }
    }

    /// The older kind's own hit: its particles and sound, its damage to a
    /// living target, then it stays a short while.
    fn older_hit(
        &self,
        g: &mut Inner,
        s: &mut Shot,
        target: i32,
        at: [f64; 3],
        out: &mut Outgoing,
    ) {
        let o = &s.kind.older;
        self.older_effect(g, &o.hit_particles, o.hit_sound, at, out);
        if g.players.contains_key(&target) || g.npcs.contains_key(&target) {
            let d = crate::damage::Damage::new(
                crate::damage::Source::Entity(s.shooter),
                "Projectile",
                o.damage,
            );
            let mut sends = Vec::new();
            if self.hurt(g, target, d, &mut sends).is_some()
                && self.stat_types.damage.cause("Projectile").durability_loss
            {
                self.wear_shooter_weapon(g, s.shooter, 1, out);
            }
            out.to.extend(sends);
            s.have_hit = true;
        }
        s.dead_timer = Some(o.dead_time);
    }

    /// The older kind's own miss: its particles and sound; it lies there a
    /// while.
    fn older_miss(&self, g: &mut Inner, s: &mut Shot, at: [f64; 3], out: &mut Outgoing) {
        let o = &s.kind.older;
        self.older_effect(g, &o.miss_particles, o.miss_sound, at, out);
        s.dead_timer = Some(o.dead_time_miss);
    }

    /// The older kind's end: its death particles and sound, unless it hit
    /// something and shows them only on a miss.
    /// An older projectile's death (its dead timer ran out): its
    /// explosion, if it has one (from its shooter, or itself once the
    /// shooter is gone), then its death particles and sound, unless it hit
    /// something and keeps those for a miss.
    fn older_death(&self, g: &mut Inner, ground: &Ground, nid: i32, s: &Shot, out: &mut Outgoing) {
        let o = &s.kind.older;
        if let Some(x) = &o.explosion {
            let shooter = g.players.contains_key(&s.shooter) || g.npcs.contains_key(&s.shooter);
            let blast = super::explosions::Blast {
                at: s.flight.pos,
                source: crate::damage::Source::Entity(if shooter { s.shooter } else { nid }),
                ignore: Some(nid),
                friendly: false,
            };
            self.explode(g, ground, &blast, x, out);
        }
        if !s.have_hit || o.death_effects_on_hit {
            self.older_effect(g, &o.death_particles, o.death_sound, s.flight.pos, out);
        }
    }

    /// Particles (seen within 75 blocks) and a sound at a point.
    fn older_effect(
        &self,
        g: &Inner,
        particles: &Option<serde_json::Value>,
        sound: i32,
        at: [f64; 3],
        out: &mut Outgoing,
    ) {
        if let Some(fx) = particles
            && let Some(system) = fx.get("SystemId").and_then(|v| v.as_str())
            && let Ok(p) = packet(
                id::SPAWN_PARTICLE_SYSTEM,
                &proto::SpawnParticleSystem {
                    particle_system_id: Some(system.to_owned()),
                    position: Some(proto::Position {
                        x: at[0],
                        y: at[1],
                        z: at[2],
                    }),
                    rotation: None,
                    scale: fx.get("Scale").and_then(|v| v.as_f64()).unwrap_or(1.0) as f32,
                    color: None,
                    max_duration: 0.0,
                },
            )
        {
            for (&pid, e) in &g.players {
                if let Some(q) = &e.position
                    && dist2([q.x, q.y, q.z], at) <= PARTICLE_RANGE * PARTICLE_RANGE
                {
                    out.to.push((pid, p.clone()));
                }
            }
        }
        if sound > 0 {
            self.sound_near(g, sound, at, out);
        }
    }

    /// A remove entity step for a projectile: it goes next tick.
    pub(super) fn remove_shot(&self, g: &mut Inner, nid: i32) -> bool {
        match g.shots.get_mut(&nid) {
            Some(s) => {
                s.gone = true;
                true
            }
            None => false,
        }
    }

    /// A projectile a client predicted, by the id of its copy: its network
    /// id and its root for an interaction type.
    pub(super) fn predicted_root(
        &self,
        g: &Inner,
        shooter: i32,
        copy: uuid::Uuid,
        ty: IT,
    ) -> Option<(i32, i32)> {
        let (nid, s) = g
            .shots
            .iter()
            .find(|(_, s)| s.predicted == Some(copy) && s.shooter == shooter)?;
        let root = s.kind.roots.iter().find(|(t, _)| *t == ty)?.1;
        Some((*nid, root))
    }

    /// Where a projectile is and how it turns, for a hit it deals: its
    /// position and the yaw it was launched with.
    pub(super) fn shot_standing(&self, g: &Inner, nid: i32) -> Option<([f64; 3], f32)> {
        g.shots.get(&nid).map(|s| (s.flight.pos, s.head[0]))
    }

    /// The projectiles clients can be sent.
    pub(super) fn shot_subjects(&self, g: &Inner, v: &mut Vec<crate::visibility::Subject>) {
        for (n, s) in g.shots.iter().filter(|(_, s)| s.announced) {
            let b = s.flight.bx;
            let side = (b[3] - b[0]).max(b[4] - b[1]).max(b[5] - b[2]);
            v.push(crate::visibility::Subject {
                id: *n,
                at: s.flight.pos,
                thickness: side,
            });
        }
    }

    /// A projectile as clients first see it (spec 44, "What clients
    /// see").
    pub(super) fn shot_full(&self, g: &Inner, nid: i32) -> Option<proto::EntityUpdate> {
        let s = g.shots.get(&nid)?;
        let mut parts = Vec::new();
        if let Some(m) = self.projectiles.models.get(&s.kind.model) {
            parts.push(proto::ComponentUpdate::ModelUpdate(Box::new(
                proto::ModelUpdate {
                    model: Some(m.clone()),
                    entity_scale: 0.0,
                },
            )));
        }
        if s.kind.newer {
            let mut roots = s.kind.roots.clone();
            roots.sort_by(|a, b| b.0.0.cmp(&a.0.0));
            parts.push(proto::ComponentUpdate::InteractionsUpdate(Box::new(
                proto::InteractionsUpdate {
                    interactions: roots,
                    interaction_hint: None,
                    override_all: false,
                },
            )));
            if let Some(u) = s.predicted {
                parts.push(proto::ComponentUpdate::PredictionUpdate(Box::new(
                    proto::PredictionUpdate { prediction_id: u },
                )));
            }
            if s.kind.loop_sound > 0 {
                parts.push(proto::ComponentUpdate::AudioUpdate(Box::new(
                    proto::AudioUpdate {
                        sound_event_ids: vec![s.kind.loop_sound],
                    },
                )));
            }
        } else {
            parts.push(proto::ComponentUpdate::IntangibleUpdate(Box::default()));
            parts.push(flying_states(s.flight.state == State::Active));
        }
        parts.push(shot_transform(s));
        Some(proto::EntityUpdate {
            network_id: nid,
            removed: None,
            updates: Some(parts),
        })
    }

    /// What clients are sent of the projectiles this tick.
    pub(super) fn shot_updates(&self, g: &mut Inner, updates: &mut Vec<proto::EntityUpdate>) {
        let ids: Vec<i32> = g.shots.keys().copied().collect();
        for nid in ids {
            let Some(s) = g.shots.get(&nid) else {
                continue;
            };
            if !s.announced {
                if let Some(full) = self.shot_full(g, nid) {
                    updates.push(full);
                }
                if let Some(s) = g.shots.get_mut(&nid) {
                    s.announced = true;
                }
                continue;
            }
            let mut parts = Vec::new();
            if s.stopped && !s.kind.newer {
                parts.push(flying_states(false));
            }
            if s.moved || (s.stopped && !s.kind.newer) {
                parts.push(shot_transform(s));
            }
            if !parts.is_empty() {
                updates.push(proto::EntityUpdate {
                    network_id: nid,
                    removed: None,
                    updates: Some(parts),
                });
            }
        }
    }
}

/// The older kind's movement states: idle, and flying until it stops.
fn flying_states(flying: bool) -> proto::ComponentUpdate {
    proto::ComponentUpdate::MovementStatesUpdate(Box::new(proto::MovementStatesUpdate {
        movement_states: proto::MovementStates {
            idle: true,
            flying,
            ..Default::default()
        },
    }))
}

/// Where a projectile is: its body turned as it flies, its look as it was
/// launched.
fn shot_transform(s: &Shot) -> proto::ComponentUpdate {
    let r = s.flight.rot;
    proto::ComponentUpdate::TransformUpdate(Box::new(proto::TransformUpdate {
        transform: proto::ModelTransform {
            position: Some(proto::Position {
                x: s.flight.pos[0],
                y: s.flight.pos[1],
                z: s.flight.pos[2],
            }),
            body_orientation: Some(proto::Direction {
                yaw: r[0],
                pitch: r[1],
                roll: r[2],
            }),
            look_orientation: Some(proto::Direction {
                yaw: s.head[0],
                pitch: s.head[1],
                roll: s.head[2],
            }),
        },
    }))
}

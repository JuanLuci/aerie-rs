//! What a melee hit does besides the health it takes (spec 39, "Hit
//! effects"): the step's particles and sound, the reports to the players
//! involved (the hit indicator, the reticle, the damage numbers), the wear
//! of the target's armor, the knockback, and effects put on entities other
//! than the one running a chain (the red flash of a hit).

use aerie_protocol::proto;

use super::{Hub, Inner, Packet, StatWho, dist2, packet};
use crate::damage::{self, Damage, Hit, Pushed, Source};

const DAMAGE_INFO: u32 = 112;
const RETICLE_EVENT: u32 = 113;
const CHANGE_VELOCITY: u32 = 163;
pub(super) const SPAWN_MODEL_PARTICLES: u32 = 165;
const PLAY_SOUND_LOCAL_PLAYER: u32 = 362;

type Sends = Vec<(i32, Packet)>;

impl Hub {
    /// Where an entity stands and where its head turns (yaw).
    pub(super) fn standing(&self, g: &Inner, id: i32) -> Option<([f64; 3], f32)> {
        if let Some(e) = g.players.get(&id) {
            let p = e.position.as_ref()?;
            return Some(([p.x, p.y, p.z], e.look.as_ref().map_or(0.0, |l| l.yaw)));
        }
        g.npcs.get(&id).map(|c| (c.position, c.look.yaw))
    }

    /// What an entity wears: (item, broken) per armor piece.
    pub(super) fn worn(&self, g: &Inner, id: i32) -> Vec<(String, bool)> {
        if let Some(e) = g.players.get(&id) {
            return (0..4)
                .filter_map(|s| e.inv.get(crate::inventory::ARMOR, s))
                .map(|st| {
                    let b = st.broken();
                    (st.item, b)
                })
                .collect();
        }
        g.npcs.get(&id).map_or(Vec::new(), |c| {
            c.equipment
                .0
                .iter()
                .filter(|i| !i.is_empty())
                .map(|i| (i.clone(), false))
                .collect()
        })
    }

    /// A hit's amount once the target's resistances (its armor's, its
    /// effects') and the attacker's effects have changed it, before it is
    /// rounded (spec 39).
    pub(super) fn filtered(&self, g: &Inner, target: i32, d: &Damage) -> f32 {
        let book = &self.stat_types.damage;
        let worn = self.worn(g, target);
        let pieces: Vec<damage::Piece> = worn
            .iter()
            .filter_map(|(item, broken)| {
                let armor = self.book.item_stats(item)?.armor_damage.as_deref()?;
                Some(damage::Piece {
                    armor,
                    broken: *broken,
                })
            })
            .collect();
        // A creative player's items take no penalties.
        let penalties = g.players.get(&target).is_none_or(|e| !e.creative);
        let none = crate::effects::Controller::default();
        let effects = match (g.players.get(&target), g.npcs.get(&target)) {
            (Some(e), _) => &e.effects,
            (None, Some(c)) => &c.effects,
            _ => &none,
        };
        let a = damage::resisted(
            book,
            &d.cause,
            d.amount,
            &pieces,
            penalties,
            self.gather.broken_weapon_penalty,
            effects.resistances(&self.effects, false),
        );
        let Source::Entity(by) = d.source else {
            return a;
        };
        let theirs = match (g.players.get(&by), g.npcs.get(&by)) {
            (Some(e), _) => &e.effects,
            (None, Some(c)) => &c.effects,
            _ => &none,
        };
        damage::dealt(book, &d.cause, a, theirs.resistances(&self.effects, true))
    }

    /// The step's particles and sound for a hit that landed on `target`,
    /// before its hurt animation: the particles for every player within
    /// the step's view distance of the hit, the sound for those within
    /// its range; never for the attacker, which shows its own.
    pub(super) fn hit_show(&self, g: &Inner, target: i32, d: &Damage, sends: &mut Sends) {
        let Some(hit) = d.hit.as_deref() else {
            return;
        };
        let Some(fx) = hit.effects.as_deref() else {
            return;
        };
        let attacker = match d.source {
            Source::Entity(a) => Some(a),
            _ => None,
        };
        let Some((pos, _)) = self.standing(g, target) else {
            return;
        };
        let at = hit.at.unwrap_or(pos);
        let near = |r: f64| -> Vec<i32> {
            g.players
                .iter()
                .filter(|(id, e)| {
                    Some(**id) != attacker
                        && e.in_world
                        && e.position
                            .as_ref()
                            .is_some_and(|q| dist2([q.x, q.y, q.z], at) <= r * r)
                })
                .map(|(id, _)| *id)
                .collect()
        };
        if !fx.world_particles.is_empty() {
            // Turned to face the attacker.
            let yaw =
                crate::trig::atan2((hit.from[0] - at[0]) as f32, (hit.from[2] - at[2]) as f32);
            let who = near(fx.view_distance);
            for w in &fx.world_particles {
                let Some(id) = &w.system_id else {
                    continue;
                };
                let mut p = at;
                if let Some(o) = &w.position_offset {
                    let o = damage::turn_y([o[0] as f64, o[1] as f64, o[2] as f64], yaw as f64);
                    p = [p[0] + o[0], p[1] + o[1], p[2] + o[2]];
                }
                let (mut yw, mut pitch, mut roll) = (yaw, 0.0f32, 0.0f32);
                if let Some(r) = &w.rotation_offset {
                    yw += (r.yaw as f64).to_radians() as f32;
                    pitch += (r.pitch as f64).to_radians() as f32;
                    roll += (r.roll as f64).to_radians() as f32;
                }
                let rotation =
                    (yw != 0.0 || pitch != 0.0 || roll != 0.0).then_some(proto::Direction {
                        yaw: yw,
                        pitch,
                        roll,
                    });
                if let Ok(pk) = packet(
                    super::id::SPAWN_PARTICLE_SYSTEM,
                    &proto::SpawnParticleSystem {
                        particle_system_id: Some(id.clone()),
                        position: Some(proto::Position {
                            x: p[0],
                            y: p[1],
                            z: p[2],
                        }),
                        rotation,
                        scale: w.scale,
                        color: w.color.clone(),
                        max_duration: 0.0,
                    },
                ) {
                    for &v in &who {
                        sends.push((v, pk.clone()));
                    }
                }
            }
        }
        if !fx.model_particles.is_empty()
            && let Ok(pk) = packet(
                SPAWN_MODEL_PARTICLES,
                &proto::SpawnModelParticles {
                    entity_id: target,
                    model_particles: Some(fx.model_particles.clone()),
                },
            )
        {
            for v in near(fx.view_distance) {
                sends.push((v, pk.clone()));
            }
        }
        let world = fx
            .world_sound
            .as_deref()
            .map_or(0, |n| self.rules.sound_index(n));
        let own = fx
            .player_sound
            .as_deref()
            .map_or(0, |n| self.rules.sound_index(n));
        let player = g.players.contains_key(&target);
        let own = if player { own } else { 0 };
        if world != 0 {
            let reach = self.rules.sound_distance(world) as f64;
            if let Ok(pk) = super::sound_3d_packet(world, proto::SoundCategory::SFX, at) {
                for v in near(reach) {
                    // The player hit hears its own sound instead.
                    if own != 0 && v == target {
                        continue;
                    }
                    sends.push((v, pk.clone()));
                }
            }
        }
        if own != 0
            && let Ok(pk) = packet(
                PLAY_SOUND_LOCAL_PLAYER,
                &proto::PlaySoundEventLocalPlayer {
                    local_sound_event_index: own,
                    world_sound_event_index: world,
                    category: proto::SoundCategory::SFX,
                    volume_modifier: 1.0,
                    pitch_modifier: 1.0,
                },
            )
        {
            sends.push((target, pk));
        }
    }

    /// A hit's wear on the armor of the player it landed on: one piece
    /// that is not broken yet, at random, loses what a hit takes from it.
    pub(super) fn hit_wears_armor(&self, g: &mut Inner, pid: i32, sends: &mut Sends) {
        use crate::inventory::ARMOR;
        use rand::Rng;
        let Some(e) = g.players.get_mut(&pid) else {
            return;
        };
        if e.creative {
            return;
        }
        let pieces: Vec<i32> = (0..4)
            .filter(|&s| e.inv.get(ARMOR, s).is_some_and(|st| !st.broken()))
            .collect();
        if pieces.is_empty() {
            return;
        }
        let slot = pieces[rand::thread_rng().gen_range(0..pieces.len())];
        let Some(st) = e.inv.get(ARMOR, slot) else {
            return;
        };
        let Some(loss) = self.gather.armor_wear(&st.item) else {
            return;
        };
        if st.unbreakable() {
            return;
        }
        let worn = st.worn(-loss);
        e.inv.set(ARMOR, slot, Some(worn.clone()));
        e.armor_worn = true;
        if worn.broken() {
            // Its modifiers are worth less now.
            e.mods_dirty = true;
            for p in self.broken_notice(&st) {
                sends.push((pid, p));
            }
        }
    }

    /// Armor and weapons that hits wore last tick go out to their players
    /// now; the armor is shown again to those who see them the tick after.
    pub(super) fn worn_armor_step(&self, g: &mut Inner) {
        for e in g.players.values_mut() {
            if std::mem::take(&mut e.armor_worn) {
                e.inv_dirty.insert(crate::inventory::ARMOR);
                e.equipment_outdated = true;
            }
            if std::mem::take(&mut e.weapon_worn) {
                e.inv_dirty.insert(crate::inventory::HOTBAR);
            }
        }
    }

    /// What the players involved are told of a hit that landed: the one
    /// hit where it came from (its hit indicator); a player that dealt it
    /// its reticle's hit or kill event and the damage number over the
    /// target; the one hit its camera shake.
    pub(super) fn hit_reports(
        &self,
        g: &mut Inner,
        target: i32,
        d: &Damage,
        amount: f32,
        killed: bool,
        sends: &mut Sends,
    ) {
        let book = &self.stat_types.damage;
        let attacker = match d.source {
            Source::Entity(a) => Some(a),
            _ => None,
        };
        let from = attacker.and_then(|a| self.standing(g, a));
        if g.players.contains_key(&target)
            && let Some((at, _)) = from
            && let Ok(p) = packet(
                DAMAGE_INFO,
                &proto::DamageInfo {
                    damage_source_position: Some(proto::Vector3d {
                        x: at[0],
                        y: at[1],
                        z: at[2],
                    }),
                    damage_amount: amount,
                    damage_cause: Some(proto::DamageCause {
                        id: Some(d.cause.clone()),
                        damage_text_color: book.cause(&d.cause).text_color,
                    }),
                },
            )
        {
            sends.push((target, p));
        }
        if amount > 0.0
            && let Some(a) = attacker.filter(|a| g.players.contains_key(a))
        {
            let tag = book.tag(if killed { "OnKill" } else { "OnHit" });
            if let Some(i) = tag
                && let Ok(p) = packet(RETICLE_EVENT, &proto::ReticleEvent { event_index: i })
            {
                sends.push((a, p));
            }
            // The damage number, turned to where the hit landed.
            let angle = d.hit.as_deref().and_then(|h| {
                let at = h.at?;
                let a = crate::trig::atan2((h.from[0] - at[0]) as f32, (h.from[2] - at[2]) as f32);
                Some(wrap_angle(a - h.yaw).to_degrees())
            });
            let color = book
                .text_color(&d.cause)
                .and_then(|c| aerie_assets::values::parse_color(&c));
            g.only_for.push((
                a,
                target,
                proto::ComponentUpdate::CombatTextUpdate(Box::new(proto::CombatTextUpdate {
                    hit_angle_deg: angle.unwrap_or(0.0),
                    text: (amount.floor() as i32).to_string(),
                    color,
                })),
            ));
        }
    }

    /// A knockback `target` takes; it replaces one still running.
    pub(super) fn push(&self, g: &mut Inner, target: i32, p: Pushed) {
        g.pushes.insert(target, p);
    }

    /// The knockbacks of the tick (its damage stage): a player is told its
    /// new velocity, a creature's body takes it, once or each tick for the
    /// knockback's duration.
    pub(super) fn pushes_step(&self, g: &mut Inner, dt: f32, sends: &mut Sends) {
        let ids: Vec<i32> = g.pushes.keys().copied().collect();
        for id in ids {
            let Some(mut p) = g.pushes.remove(&id) else {
                continue;
            };
            // Without a velocity configuration of its own the push is
            // scaled the way clients expect (each tick it runs).
            if p.config.is_none() {
                p.velocity[0] *= damage::KNOCKBACK_SCALE;
                p.velocity[2] *= damage::KNOCKBACK_SCALE;
            }
            if g.players.contains_key(&id)
                && let Ok(pk) = packet(
                    CHANGE_VELOCITY,
                    &proto::ChangeVelocity {
                        x: p.velocity[0] as f32,
                        y: p.velocity[1] as f32,
                        z: p.velocity[2] as f32,
                        change_type: if p.set {
                            proto::ChangeVelocityType::SET
                        } else {
                            proto::ChangeVelocityType::ADD
                        },
                        config: p.config.clone(),
                    },
                )
            {
                sends.push((id, pk));
            }
            if let Some(ai) = g.npcs.get_mut(&id).and_then(|c| c.ai.as_mut()) {
                let linear = proto::VelocityThresholdStyle::from_name("Linear");
                let r = p.config.as_ref().map(|c| crate::walk::Resistance {
                    ground: c.ground_resistance,
                    ground_max: c.ground_resistance_max,
                    air: c.air_resistance,
                    air_max: c.air_resistance_max,
                    threshold: c.threshold,
                    squared: Some(c.style) != linear,
                });
                if p.set {
                    ai.walk.set_velocity(p.velocity, r);
                } else {
                    ai.walk.add_velocity(p.velocity, r);
                }
            }
            if p.duration > 0.0 {
                p.timer += dt;
                if p.timer <= p.duration {
                    g.pushes.insert(id, p);
                }
            }
        }
    }

    /// Puts an effect on any entity (a player or a creature) when its
    /// conditions hold (`None`: for the effect's own time).
    pub(super) fn effect_on(&self, g: &mut Inner, id: i32, effect: i32, duration: Option<f32>) {
        let (book, types) = (&self.effects, &self.stat_types);
        let Some(x) = book.get(effect) else {
            return;
        };
        if let Some(e) = g.players.get_mut(&id) {
            let who = StatWho {
                creative: e.creative,
                sprinting: e.sprinting,
                gliding: e.gliding,
                alive: e.life.dead.is_none(),
                since_damage: e.life.since_damage,
            };
            let ok = e.stats.met(types, &who, &x.conditions);
            if e.effects.add(book, effect, duration, ok) {
                e.mods_dirty = true;
            }
        } else if let Some(c) = g.npcs.get_mut(&id) {
            let who = npc_who(c);
            let ok = c.stats.met(types, &who, &x.conditions);
            c.effects.add(book, effect, duration, ok);
        }
    }

    pub(super) fn has_effect_on(&self, g: &Inner, id: i32, effect: i32) -> bool {
        match (g.players.get(&id), g.npcs.get(&id)) {
            (Some(e), _) => e.effects.has(effect),
            (None, Some(c)) => c.effects.has(effect),
            _ => false,
        }
    }

    /// Takes an effect off any entity, the way the effect's removal
    /// behaviour says.
    pub(super) fn clear_effect_on(&self, g: &mut Inner, id: i32, effect: i32) {
        let Some(how) = self.effects.get(effect).map(|x| x.removal) else {
            return;
        };
        if let Some(e) = g.players.get_mut(&id) {
            e.effects.remove(effect, how);
            e.mods_dirty = true;
        } else if let Some(c) = g.npcs.get_mut(&id) {
            c.effects.remove(effect, how);
        }
    }

    /// Every creature's effects run one tick: their stat changes, and the
    /// ones that end (their updates go out with the creature's stats).
    pub(super) fn npc_effects_step(&self, g: &mut Inner, dt: f32) {
        use crate::stats::Predictable::None as Unpredicted;
        let types = &self.stat_types;
        for c in g.npcs.values_mut() {
            if c.effects.is_empty() {
                continue;
            }
            let who = npc_who(c);
            let crate::npc::Npc { effects, stats, .. } = c;
            let mut changes = Vec::new();
            effects.tick(
                &self.effects,
                dt,
                |x| stats.met(types, &who, &x.conditions),
                |list, percent| changes.push((list.to_vec(), percent)),
            );
            for (list, percent) in changes {
                for (i, amount) in list {
                    let Ok(i) = usize::try_from(i) else { continue };
                    let amount = match (percent, stats.max(i), stats.min(i)) {
                        (true, Some(max), Some(min)) => amount * (max - min) / 100.0,
                        _ => amount,
                    };
                    stats.add(types, i, amount, Unpredicted);
                }
            }
        }
    }

    /// The step's camera effect for the player hit, else its cause's: a
    /// shake as strong as the share of its health the hit took.
    pub(super) fn hit_shake(
        &self,
        g: &Inner,
        pid: i32,
        d: &Damage,
        amount: f32,
        sends: &mut Sends,
    ) {
        let book = &self.stat_types.damage;
        let named = d
            .hit
            .as_deref()
            .and_then(|h| h.effects.as_deref())
            .and_then(|fx| fx.camera_effect.as_deref());
        let shake = match named {
            Some(n) => book.effect_shake(n),
            None => book.shake(&d.cause),
        };
        let (Some(s), Some(h), Some(e)) =
            (shake, self.stat_types.index("Health"), g.players.get(&pid))
        else {
            return;
        };
        let range = e.stats.max(h).unwrap_or(0.0) - e.stats.min(h).unwrap_or(0.0);
        if range <= 0.0 {
            return;
        }
        let share = (amount / range).clamp(0.0, 1.0);
        if let Ok(p) = packet(
            super::hurt::CAMERA_SHAKE_EFFECT,
            &proto::CameraShakeEffect {
                camera_shake_id: s.index,
                intensity: s.intensity(share),
                mode: s.mode,
            },
        ) {
            sends.push((pid, p));
        }
    }
}

/// A creature as effect conditions ask about it.
fn npc_who(c: &crate::npc::Npc) -> StatWho {
    StatWho {
        creative: false,
        sprinting: false,
        gliding: false,
        alive: c.corpse.is_none(),
        since_damage: None,
    }
}

/// An angle brought within (-π, π] (in single precision, as the official
/// maths does).
fn wrap_angle(a: f32) -> f32 {
    let tau = std::f64::consts::TAU as f32;
    let pi = std::f64::consts::PI as f32;
    let mut a = a % tau;
    if a <= -pi {
        a += tau;
    } else if a > pi {
        a -= tau;
    }
    a
}

/// A hit's knockback on its way: from the step's knockback, the attacker
/// and the target where they stand, multiplied as the target's effects
/// say.
pub(super) fn pushed(
    k: &damage::Knockback,
    hit: &Hit,
    target: [f64; 3],
    multiplier: f64,
) -> Pushed {
    let v = k.vector(hit.from, hit.yaw, target);
    Pushed {
        velocity: v.map(|x| x * multiplier),
        set: k.set,
        config: k.config.clone(),
        duration: k.duration,
        timer: 0.0,
    }
}

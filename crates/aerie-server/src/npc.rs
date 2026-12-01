//! Creatures made from NPC roles (spec 37): what clients are told about
//! one. The roles and models come from the assets (`aerie-assets`
//! `npc_roles`); the behaviour of a creature (its instructions, how it
//! moves) is not here.
//!
//! A creature that stands still is sent to a player once, when it comes into
//! view, with every component it has: model, active animations, a marker
//! while it is new, equipment, interactions, interface components, movement
//! states, stats, effects and transform. What it holds in its hands is sent
//! again one tick later.

use std::collections::HashMap;

use aerie_protocol::proto;
use serde_json::Value;

use crate::stats;

pub const TABLE: &str = "npc";
pub const MODELS: &str = "npc_models";

/// The animation slots an entity has.
const ANIMATION_SLOTS: usize = 6;

/// What a role gives a creature that clients can see.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Role {
    pub key: String,
    pub model: String,
    pub health: f64,
    /// Seconds a creature is "new" after it is made.
    pub lock: f32,
    pub hotbar: Vec<String>,
    pub offhand: Vec<String>,
    pub armor: Vec<String>,
    pub offhand_slot: i32,
    /// Interface components shown above it, by index.
    pub ui: Vec<i32>,
    pub invulnerable: bool,
    pub death: Option<String>,
    pub names: Vec<String>,
    /// Its drop list, rolled when it dies (spec 39).
    pub drops: Option<String>,
    /// Seconds its corpse stays (its death animation's time).
    pub corpse: f32,
    /// Its drops come when it dies, not when its corpse goes.
    pub drop_now: bool,
    /// The particles shown when its corpse goes, if any.
    pub particles: Option<String>,
}

/// One entry of a random attachment set.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Choice {
    pub id: String,
    pub weight: f64,
    pub model: Option<String>,
    pub texture: Option<String>,
    pub gradient_set: Option<String>,
    pub gradient_id: Option<String>,
}

/// A model asset's numbers that depend on the scale it is made at.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Facts {
    pub min: f32,
    pub max: f32,
    /// Hit box as the asset writes it: min x y z, max x y z.
    pub hitbox: Option<[f64; 6]>,
    pub details: Vec<(String, Vec<([f64; 3], Option<[f64; 6]>)>)>,
    pub sets: Vec<(String, Vec<Choice>)>,
    /// The model's physics: mass and drag coefficient.
    pub mass: f64,
    pub drag: f64,
}

#[derive(Default)]
pub struct Book {
    roles: HashMap<String, Role>,
    facts: HashMap<String, Facts>,
    models: HashMap<String, proto::Model>,
    /// The root interaction every creature is used with.
    use_npc: Option<i32>,
    /// Behaviour trees by role (lowercase key), as their JSON text: most
    /// roles never spawn, and the parsed trees of all of them take over a
    /// hundred megabytes. A tree is parsed when its role first spawns.
    brains: HashMap<String, Box<str>>,
    /// The trees parsed so far.
    parsed_brains: std::sync::Mutex<HashMap<String, std::sync::Arc<Value>>>,
    /// Target memory seconds by combat balance asset.
    memory: HashMap<String, f32>,
    /// The attack tags' indexes.
    pub combat_tags: crate::chains::CombatTags,
    /// The player's hit box from its feet up (min, max y).
    pub player_box_y: [f64; 2],
    /// NPC groups: their roles (and `$player`, `$self`).
    groups: HashMap<String, std::collections::HashSet<String>>,
    /// Attitude groups: role (or `$player`, `$self`) → attitude.
    attitudes: HashMap<String, HashMap<String, crate::sense::Attitude>>,
}

fn f6(v: &Value) -> Option<[f64; 6]> {
    let a = v.as_array()?;
    let mut o = [0.0; 6];
    for (i, x) in a.iter().take(6).enumerate() {
        o[i] = x.as_f64()?;
    }
    Some(o)
}

fn f3(v: &Value) -> [f64; 3] {
    let mut o = [0.0; 3];
    for (i, x) in v.as_array().into_iter().flatten().take(3).enumerate() {
        o[i] = x.as_f64().unwrap_or(0.0);
    }
    o
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|x| x.as_str().map(str::to_owned))
        .collect()
}

fn opt_str(v: &Value) -> Option<String> {
    v.as_str().map(str::to_owned)
}

impl Book {
    /// The `npc` table (`X`, `R` and `M` lines) and the packed models.
    pub fn parse(table: &str, blob: &[u8]) -> Self {
        let mut b = Book::default();
        for l in table.lines() {
            let mut p = l.splitn(3, ' ');
            match (p.next(), p.next(), p.next()) {
                (Some("X"), Some("use"), Some(i)) => b.use_npc = i.trim().parse().ok(),
                (Some("X"), Some("playerbox"), Some(rest)) => {
                    let v: Vec<f64> = rest
                        .split(' ')
                        .filter_map(|x| x.trim().parse().ok())
                        .collect();
                    if let [lo, hi] = v[..] {
                        b.player_box_y = [lo, hi];
                    }
                }
                (Some("X"), Some("tag"), Some(rest)) => {
                    if let Some((name, i)) = rest.split_once(' ')
                        && let Ok(i) = i.trim().parse()
                    {
                        match name {
                            "Attack" => b.combat_tags.attack = Some(i),
                            "Attack=Melee" => b.combat_tags.melee = Some(i),
                            "Attack=Ranged" => b.combat_tags.ranged = Some(i),
                            "Attack=Block" => b.combat_tags.block = Some(i),
                            _ => {}
                        }
                    }
                }
                (Some("G"), Some(key), Some(j)) => {
                    if let Ok(v) = serde_json::from_str::<Vec<String>>(j) {
                        b.groups.insert(key.to_owned(), v.into_iter().collect());
                    }
                }
                (Some("A"), Some(key), Some(j)) => {
                    if let Ok(Value::Object(m)) = serde_json::from_str::<Value>(j) {
                        let map = m
                            .iter()
                            .filter_map(|(r, a)| {
                                Some((r.clone(), crate::sense::Attitude::parse(a.as_str()?)?))
                            })
                            .collect();
                        b.attitudes.insert(key.to_owned(), map);
                    }
                }
                (Some("T"), Some(key), Some(d)) => {
                    if let Ok(d) = d.trim().parse() {
                        b.memory.insert(key.to_owned(), d);
                    }
                }
                (Some("B"), Some(key), Some(j)) => {
                    b.brains.insert(key.to_lowercase(), j.into());
                }
                (Some("R"), Some(key), Some(j)) => {
                    let Ok(v) = serde_json::from_str::<Value>(j) else {
                        continue;
                    };
                    b.roles.insert(
                        key.to_lowercase(),
                        Role {
                            key: key.to_owned(),
                            model: v["model"].as_str().unwrap_or_default().to_owned(),
                            health: v["health"].as_f64().unwrap_or(0.0),
                            lock: v["lock"].as_f64().unwrap_or(1.5) as f32,
                            hotbar: strings(&v["hotbar"]),
                            offhand: strings(&v["offhand"]),
                            armor: strings(&v["armor"]),
                            offhand_slot: v["offhand_slot"].as_i64().unwrap_or(-1) as i32,
                            ui: v["ui"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .filter_map(|x| x.as_i64().map(|x| x as i32))
                                .collect(),
                            invulnerable: v["invulnerable"].as_bool().unwrap_or(false),
                            death: opt_str(&v["death"]),
                            names: strings(&v["names"]),
                            drops: opt_str(&v["drops"]),
                            corpse: v["corpse"].as_f64().unwrap_or(1.5) as f32,
                            drop_now: v["drop_now"].as_bool().unwrap_or(false),
                            particles: v["particles"]
                                .as_str()
                                .map_or(Some(crate::damage::CORPSE_PARTICLES.to_owned()), |s| {
                                    (!s.is_empty()).then(|| s.to_owned())
                                }),
                        },
                    );
                }
                (Some("M"), Some(key), Some(j)) => {
                    let Ok(v) = serde_json::from_str::<Value>(j) else {
                        continue;
                    };
                    let details = v["details"]
                        .as_object()
                        .into_iter()
                        .flatten()
                        .map(|(n, l)| {
                            (
                                n.clone(),
                                l.as_array()
                                    .into_iter()
                                    .flatten()
                                    .map(|d| (f3(&d["offset"]), f6(&d["box"])))
                                    .collect(),
                            )
                        })
                        .collect();
                    let sets = v["sets"]
                        .as_object()
                        .into_iter()
                        .flatten()
                        .map(|(n, l)| {
                            (
                                n.clone(),
                                l.as_array()
                                    .into_iter()
                                    .flatten()
                                    .map(|c| Choice {
                                        id: c["id"].as_str().unwrap_or_default().to_owned(),
                                        weight: c["weight"].as_f64().unwrap_or(1.0),
                                        model: opt_str(&c["model"]),
                                        texture: opt_str(&c["texture"]),
                                        gradient_set: opt_str(&c["gradient_set"]),
                                        gradient_id: opt_str(&c["gradient_id"]),
                                    })
                                    .collect(),
                            )
                        })
                        .collect();
                    b.facts.insert(
                        key.to_lowercase(),
                        Facts {
                            min: v["min"].as_f64().unwrap_or(0.95) as f32,
                            max: v["max"].as_f64().unwrap_or(1.05) as f32,
                            hitbox: f6(&v["box"]),
                            details,
                            sets,
                            mass: v["mass"].as_f64().unwrap_or(68.0),
                            drag: v["drag"].as_f64().unwrap_or(0.5),
                        },
                    );
                }
                _ => {}
            }
        }
        // The models: `u32 len, key, u32 len, packet`, repeated.
        let mut at = 0usize;
        let take = |at: &mut usize| -> Option<&[u8]> {
            let n = u32::from_le_bytes(blob.get(*at..*at + 4)?.try_into().ok()?) as usize;
            let s = blob.get(*at + 4..*at + 4 + n)?;
            *at += 4 + n;
            Some(s)
        };
        while let (Some(k), Some(m)) = (take(&mut at), take(&mut at)) {
            if let Ok((m, _)) = <proto::Model as aerie_protocol::wire::Wire>::decode(m, 0) {
                b.models
                    .insert(String::from_utf8_lossy(k).to_lowercase(), m);
            }
        }
        b
    }

    /// A role by name (any letter case).
    pub fn role(&self, name: &str) -> Option<&Role> {
        self.roles.get(&name.to_lowercase())
    }

    /// The attitude an attitude group has towards a player (`role` None)
    /// or an NPC of `role` (`own` being the asking NPC's role).
    pub fn attitude(
        &self,
        group: &str,
        role: Option<&str>,
        own: &str,
    ) -> Option<crate::sense::Attitude> {
        let map = self.attitudes.get(group)?;
        let key = match role {
            None => "$player",
            Some(r) if r == own => "$self",
            Some(r) => r,
        };
        map.get(key).copied()
    }

    /// Whether a player (`role` None) or an NPC of `role` is in an NPC
    /// group (`own`, the asking NPC's role, counts as `$self`).
    pub fn in_group(&self, group: &str, role: Option<&str>, own: &str) -> bool {
        let Some(set) = self.groups.get(group) else {
            return false;
        };
        match role {
            None => set.contains("$player"),
            Some(r) => (r == own && set.contains("$self")) || set.contains(r),
        }
    }

    /// How long a combat balance asset keeps targets in memory.
    pub fn memory_duration(&self, asset: &str) -> Option<f32> {
        self.memory.get(asset).copied()
    }

    /// A role's behaviour tree.
    pub fn brain(&self, name: &str) -> Option<std::sync::Arc<Value>> {
        let key = name.to_lowercase();
        let mut parsed = self.parsed_brains.lock().unwrap();
        if let Some(v) = parsed.get(&key) {
            return Some(v.clone());
        }
        let v = std::sync::Arc::new(serde_json::from_str::<Value>(self.brains.get(&key)?).ok()?);
        parsed.insert(key, v.clone());
        Some(v)
    }

    /// What world spawning needs of a role's behaviour (its motion
    /// controllers and breathing), read without keeping the tree.
    pub fn brain_facts(&self, name: &str) -> Option<crate::spawning::Facts> {
        let key = name.to_lowercase();
        if let Some(v) = self.parsed_brains.lock().unwrap().get(&key) {
            return Some(crate::spawning::Facts::from_tree(v));
        }
        let v: Value = serde_json::from_str(self.brains.get(&key)?).ok()?;
        Some(crate::spawning::Facts::from_tree(&v))
    }

    /// The names of the roles that can be spawned.
    pub fn role_keys(&self) -> Vec<String> {
        let mut v: Vec<String> = self.roles.values().map(|r| r.key.clone()).collect();
        v.sort();
        v
    }

    pub fn use_root(&self) -> Option<i32> {
        self.use_npc
    }

    /// A model's hit box at a scale, in double precision as its asset
    /// gives it (what hit volumes test against).
    pub fn hitbox(&self, model: &str, scale: f32) -> Option<[f64; 6]> {
        let b = self.facts.get(&model.to_lowercase())?.hitbox?;
        Some(b.map(|v| v * scale as f64))
    }

    /// The scale range of a role's model, for `--scale`.
    pub fn scale_range(&self, role: &Role) -> Option<(f32, f32)> {
        let f = self.facts.get(&role.model.to_lowercase())?;
        Some((f.min, f.max))
    }

    /// Which entry of each random attachment set a model of the role
    /// shows, in the order `model` picks them: given back to `model`, they
    /// make the same model again (a creature loaded with its chunk).
    pub fn picks(&self, role: &Role, m: &proto::Model) -> Vec<usize> {
        let Some(f) = self.facts.get(&role.model.to_lowercase()) else {
            return Vec::new();
        };
        let shown = m.attachments.as_deref().unwrap_or(&[]);
        let mut sets: Vec<&(String, Vec<Choice>)> = f.sets.iter().collect();
        sets.sort_by(|a, b| a.0.cmp(&b.0));
        sets.into_iter()
            .filter(|(_, list)| !list.is_empty())
            .map(|(_, list)| {
                list.iter()
                    .position(|c| {
                        c.model.is_some()
                            && c.texture.is_some()
                            && shown.iter().any(|a| {
                                a.model == c.model
                                    && a.texture == c.texture
                                    && a.gradient_set == c.gradient_set
                                    && a.gradient_id == c.gradient_id
                            })
                    })
                    .or_else(|| {
                        list.iter()
                            .position(|c| c.model.is_none() || c.texture.is_none())
                    })
                    .unwrap_or(0)
            })
            .collect()
    }

    /// A model's mass and drag coefficient at a scale.
    pub fn physics(&self, model: &str, scale: f32) -> (f64, f64) {
        let s = scale as f64;
        self.facts
            .get(&model.to_lowercase())
            .map_or((68.0 * s, 0.5 * s), |f| (f.mass * s, f.drag * s))
    }

    /// The role's model at a scale, with its random attachments picked by
    /// `pick` (given the weights of a set, the index chosen).
    pub fn model(
        &self,
        role: &Role,
        scale: f32,
        pick: &mut dyn FnMut(&[f64]) -> usize,
    ) -> Option<proto::Model> {
        let key = role.model.to_lowercase();
        let (mut m, f) = (self.models.get(&key)?.clone(), self.facts.get(&key)?);
        m.scale = scale;
        if scale != 1.0 {
            let s = scale as f64;
            let bx = |b: &[f64; 6]| proto::Hitbox {
                min_x: (b[0] * s) as f32,
                min_y: (b[1] * s) as f32,
                min_z: (b[2] * s) as f32,
                max_x: (b[3] * s) as f32,
                max_y: (b[4] * s) as f32,
                max_z: (b[5] * s) as f32,
            };
            if let Some(b) = &f.hitbox {
                m.hitbox = Some(bx(b));
            }
            m.eye_height *= scale;
            m.crouch_offset *= scale;
            m.sitting_offset *= scale;
            m.sleeping_offset *= scale;
            if let Some(c) = m.camera.as_mut()
                && let Some(o) = c.position_offset.as_mut()
            {
                o.iter_mut().for_each(|x| *x *= scale);
            }
            for p in m.particles.iter_mut().flatten() {
                p.scale *= scale;
                if let Some(o) = p.position_offset.as_mut() {
                    o.iter_mut().for_each(|x| *x *= scale);
                }
            }
            for t in m.trails.iter_mut().flatten() {
                if let Some(o) = t.position_offset.as_mut() {
                    o.iter_mut().for_each(|x| *x *= scale);
                }
            }
            m.detail_boxes = Some(
                f.details
                    .iter()
                    .map(|(n, l)| {
                        (
                            n.clone(),
                            l.iter()
                                .map(|(o, b)| proto::DetailBox {
                                    offset: [
                                        (o[0] * s) as f32,
                                        (o[1] * s) as f32,
                                        (o[2] * s) as f32,
                                    ],
                                    r#box: b.as_ref().map(bx),
                                })
                                .collect(),
                        )
                    })
                    .collect(),
            );
        }
        // One entry of each random set joins the default attachments.
        let mut chosen = Vec::new();
        let mut sets: Vec<&(String, Vec<Choice>)> = f.sets.iter().collect();
        sets.sort_by(|a, b| a.0.cmp(&b.0));
        for (_, list) in sets {
            if list.is_empty() {
                continue;
            }
            let w: Vec<f64> = list.iter().map(|c| c.weight).collect();
            let c = &list[pick(&w).min(list.len() - 1)];
            if c.model.is_some() && c.texture.is_some() {
                chosen.push(proto::ModelAttachment {
                    model: c.model.clone(),
                    texture: c.texture.clone(),
                    gradient_set: c.gradient_set.clone(),
                    gradient_id: c.gradient_id.clone(),
                });
            }
        }
        if !chosen.is_empty() {
            m.attachments.get_or_insert_with(Vec::new).extend(chosen);
        }
        Some(m)
    }
}

/// A creature in the world.
#[derive(Clone, Debug)]
pub struct Npc {
    pub role: Role,
    pub uuid: uuid::Uuid,
    pub position: [f64; 3],
    pub body: proto::Direction,
    pub look: proto::Direction,
    pub model: proto::Model,
    pub stats: stats::StatMap,
    /// Armor by slot, the right hand, the left hand.
    pub equipment: (Vec<String>, String, String),
    pub use_root: Option<i32>,
    /// The root interaction run when it dies, if its role has one.
    pub death_root: Option<i32>,
    /// Seconds left of its "new" period.
    pub new_for: f32,
    /// Its equipment is sent again at the next tick.
    pub resend_equipment: bool,
    /// Ticks since it was made.
    pub age: u32,
    pub frozen: bool,
    /// Its behaviour, when its role has one.
    pub ai: Option<Box<crate::npc_ai::Ai>>,
    /// The last hit it took (attacker, cause, amount, tick), for its
    /// behaviour's damage sensor (spec 39).
    pub last_damage: Option<crate::damage::Hurt>,
    /// Dead: seconds until its corpse is removed.
    pub corpse: Option<f32>,
    /// The entity effects on it (spec 19).
    pub effects: crate::effects::Controller,
}

impl Npc {
    /// The largest side of its hit box, for the size rule of the entity
    /// tracker (spec 34).
    pub fn thickness(&self) -> f64 {
        self.model.hitbox.as_ref().map_or(1.0, |h| {
            [h.max_x - h.min_x, h.max_y - h.min_y, h.max_z - h.min_z]
                .into_iter()
                .fold(0.0f32, f32::max) as f64
        })
    }

    pub fn equipment_update(&self) -> proto::ComponentUpdate {
        proto::ComponentUpdate::EquipmentUpdate(Box::new(proto::EquipmentUpdate {
            armor_ids: Some(self.equipment.0.clone()),
            right_hand_item_id: Some(self.equipment.1.clone()),
            left_hand_item_id: Some(self.equipment.2.clone()),
        }))
    }

    /// The creature as a player first sees it, components in the order the
    /// official entity tracker sends them.
    pub fn full(&self, id: i32, types: &stats::Types) -> proto::EntityUpdate {
        use proto::ComponentUpdate as C;
        let mut u = vec![
            C::ModelUpdate(Box::new(proto::ModelUpdate {
                model: Some(self.model.clone()),
                entity_scale: 0.0,
            })),
            C::ActiveAnimationsUpdate(Box::new(proto::ActiveAnimationsUpdate {
                active_animations: vec![None; ANIMATION_SLOTS],
            })),
        ];
        if self.new_for > 0.0 {
            u.push(C::NewSpawnUpdate(Box::default()));
        }
        u.push(self.equipment_update());
        let mut roots = Vec::new();
        if let Some(root) = self.use_root {
            roots.push((proto::InteractionType::USE, root));
        }
        if let Some(root) = self.death_root {
            roots.push((proto::InteractionType::DEATH, root));
        }
        if !roots.is_empty() {
            u.push(C::InteractionsUpdate(Box::new(proto::InteractionsUpdate {
                interactions: roots,
                interaction_hint: None,
                override_all: false,
            })));
        }
        u.push(C::UIComponentsUpdate(Box::new(proto::UIComponentsUpdate {
            components: self.role.ui.clone(),
        })));
        u.push(C::MovementStatesUpdate(Box::default()));
        u.push(C::EntityStatsUpdate(Box::new(
            self.stats.init(types, false),
        )));
        u.push(C::EntityEffectsUpdate(Box::new(self.effects.init())));
        u.push(C::TransformUpdate(Box::new(proto::TransformUpdate {
            transform: proto::ModelTransform {
                position: Some(proto::Position {
                    x: self.position[0],
                    y: self.position[1],
                    z: self.position[2],
                }),
                body_orientation: Some(self.body.clone()),
                look_orientation: Some(self.look.clone()),
            },
        })));
        proto::EntityUpdate {
            network_id: id,
            removed: None,
            updates: Some(u),
        }
    }
}

/// The words of `/npc spawn ROLE [options]` that Aerie reads.
#[derive(Debug, Default, PartialEq)]
pub struct Spawn {
    pub role: String,
    #[allow(dead_code)] // read by the behaviour (issue 24)
    pub frozen: bool,
    pub scale: Option<f32>,
    pub bypass_scale_limits: bool,
    pub position: Option<[f64; 3]>,
    pub pos_offset: Option<[f64; 3]>,
    pub head_rotation: Option<[f32; 3]>,
    pub body_rotation: Option<[f32; 3]>,
    pub facing_rotation: bool,
    pub random_rotation: bool,
    pub non_random: bool,
    /// How many (`--count`, 1 by default), and how far apart on x and z
    /// when more than one (`--radius`, 8 by default).
    pub count: i32,
    pub radius: f64,
    /// Several are put on the ground rather than dropped (`--spawnOnGround`).
    pub on_ground: bool,
}

fn vec3<T: std::str::FromStr + Copy + Default>(s: &str) -> Option<[T; 3]> {
    let s = s
        .trim_matches(|c| c == '"' || c == '\'')
        .replace("\\,", ",");
    let p: Vec<&str> = s.split(',').collect();
    if p.len() != 3 {
        return None;
    }
    let mut o = [T::default(); 3];
    for (i, x) in p.iter().enumerate() {
        o[i] = x.trim().parse().ok()?;
    }
    Some(o)
}

impl Spawn {
    /// Reads the words after `spawn`; the error is the reply to give.
    pub fn parse(words: &[&str]) -> Result<Spawn, String> {
        let mut s = Spawn {
            count: 1,
            radius: 8.0,
            ..Default::default()
        };
        let mut it = words.iter();
        let next_value = |it: &mut std::slice::Iter<&str>, inline: Option<&str>| {
            inline
                .map(str::to_owned)
                .or_else(|| it.next().map(|w| (*w).to_owned()))
        };
        while let Some(w) = it.next() {
            let Some(opt) = w.strip_prefix("--") else {
                if s.role.is_empty() {
                    s.role = (*w).to_owned();
                }
                continue;
            };
            let (name, inline) = match opt.split_once('=') {
                Some((n, v)) => (n, Some(v)),
                None => (opt, None),
            };
            match name.to_lowercase().as_str() {
                "frozen" => s.frozen = true,
                "nonrandom" => s.non_random = true,
                "facingrotation" => s.facing_rotation = true,
                "randomrotation" => s.random_rotation = true,
                "bypassscalelimits" => s.bypass_scale_limits = true,
                "spawnonground" => s.on_ground = true,
                "count" => {
                    s.count = next_value(&mut it, inline)
                        .and_then(|v| v.parse().ok())
                        .ok_or("Invalid count: must be a whole number")?
                }
                "radius" => {
                    s.radius = next_value(&mut it, inline)
                        .and_then(|v| v.parse().ok())
                        .ok_or("Invalid radius: must be a number")?
                }
                "scale" => s.scale = next_value(&mut it, inline).and_then(|v| v.parse().ok()),
                "position" => {
                    s.position =
                        Some(next_value(&mut it, inline).and_then(|v| vec3(&v)).ok_or(
                            "Invalid Vector3d format: must be three comma-separated doubles",
                        )?)
                }
                "posoffset" => {
                    s.pos_offset =
                        Some(next_value(&mut it, inline).and_then(|v| vec3(&v)).ok_or(
                            "Invalid Vector3d format: must be three comma-separated doubles",
                        )?)
                }
                "headrotation" => {
                    s.head_rotation =
                        Some(next_value(&mut it, inline).and_then(|v| vec3(&v)).ok_or(
                            "Invalid Vector3f format: must be three comma-separated floats",
                        )?)
                }
                "bodyrotation" => {
                    s.body_rotation =
                        Some(next_value(&mut it, inline).and_then(|v| vec3(&v)).ok_or(
                            "Invalid Vector3f format: must be three comma-separated floats",
                        )?)
                }
                _ => {}
            }
        }
        Ok(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_spawn_words() {
        let s =
            Spawn::parse(&["Pig", "--frozen", "--scale=1.5", "--position=\"1,2.5,-3\""]).unwrap();
        assert_eq!(s.role, "Pig");
        assert!(s.frozen);
        assert_eq!(s.scale, Some(1.5));
        assert_eq!(s.position, Some([1.0, 2.5, -3.0]));
        assert_eq!((s.count, s.radius, s.on_ground), (1, 8.0, false));
        let s = Spawn::parse(&["Pig", "--count=3", "--radius", "2.5", "--spawnOnGround"]).unwrap();
        assert_eq!((s.count, s.radius, s.on_ground), (3, 2.5, true));
        let bad = Spawn::parse(&["Pig", "--position=1,2"]);
        assert!(bad.unwrap_err().starts_with("Invalid Vector3d"));
    }

    fn book() -> Book {
        let table = concat!(
            "X use 4\n",
            "R Pig {\"model\":\"Pig\",\"health\":38.0,\"lock\":1.5,\"hotbar\":[],\"offhand\":[],",
            "\"armor\":[],\"offhand_slot\":-1,\"ui\":[0,1],\"invulnerable\":false,\"death\":null,\"names\":[]}\n",
            "M Pig {\"key\":\"Pig\",\"min\":0.9,\"max\":1.1,\"box\":[-0.4,0,-0.4,0.4,0.8,0.4],",
            "\"details\":{},\"sets\":{}}\n",
        );
        let mut b = Book::parse(table, &[]);
        b.models.insert(
            "pig".into(),
            proto::Model {
                scale: 1.0,
                eye_height: 0.5,
                hitbox: Some(proto::Hitbox {
                    min_x: -0.4,
                    min_y: 0.0,
                    min_z: -0.4,
                    max_x: 0.4,
                    max_y: 0.8,
                    max_z: 0.4,
                }),
                ..Default::default()
            },
        );
        b
    }

    #[test]
    fn a_model_scales_with_the_creature() {
        let b = book();
        let role = b.role("pig").unwrap();
        assert_eq!(role.ui, vec![0, 1]);
        assert_eq!(b.scale_range(role), Some((0.9, 1.1)));
        let m = b.model(role, 0.5, &mut |_| 0).unwrap();
        assert_eq!(m.scale, 0.5);
        assert_eq!(m.eye_height, 0.25);
        assert_eq!(m.hitbox.unwrap().max_y, 0.4);
    }
}

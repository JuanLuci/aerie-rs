//! Joining the world after setup (spec 05).
//!
//! The order is the official server's: packets before `JoinWorld` on the game
//! stream, then the two server-opened streams (Chunks, WorldMap), `JoinWorld`,
//! and the world once the client says it is ready for chunks.
//!
//! What the world holds comes from one of two places:
//! - **replay** (test only): everything the official server sent after setup
//!   in a `probe` capture, each packet on the stream its channel names;
//! - **built**: Aerie's own minimal world. The block data inside `SetChunk`
//!   is not decoded yet, so sections are sent without data (empty).

use std::collections::BTreeMap;
use std::time::Duration;

use aerie_protocol::packets::Outgoing;
use aerie_protocol::packets::WorldLoadFinished;
use aerie_protocol::proto;
use aerie_protocol::table::{self, Channel};
use aerie_protocol::wire::Wire;
use aerie_protocol::{Frame, frame};
use anyhow::{Context, Result};
use tracing::{debug, info, warn};

use crate::chunk;
use crate::login::{Game, Player, Settings};
use crate::world::{self, Hub};

/// Packet ids used here (gen/packets.tsv).
mod id {
    pub const DISCONNECT: u32 = 1;
    pub const SERVER_DISCONNECT: u32 = 2;
    pub const PING: u32 = 3;
    pub const PONG: u32 = 4;
    pub const NETWORK_TICK: u32 = 5;
    pub const SET_CLIENT_ID: u32 = 100;
    pub const SET_GAME_MODE: u32 = 101;
    pub const BUILDER_TOOLS_SET_SOUND_SET: u32 = 418;
    pub const JOIN_WORLD: u32 = 104;
    pub const CLIENT_READY: u32 = 105;
    pub const SET_CHUNK: u32 = 131;
    pub const VIEW_RADIUS: u32 = 32;
    pub const ENTITY_UPDATES: u32 = 161;
    pub const SET_CHUNK_ENVIRONMENTS: u32 = 134;
    pub const SET_FLUIDS: u32 = 136;
    pub const SET_COLUMN: u32 = 138;
    pub const UNLOAD_CHUNKS: u32 = 182;
    pub const ADD_TO_PLAYER_LIST: u32 = 224;
    pub const PLAYER_LIST_PING: u32 = 227;
    pub const CLEAR_WORLD_MAP: u32 = 242;
    pub const UPDATE_ENTITY_STAT_TYPES: u32 = 72;
    pub const STREAM_OPEN: u32 = 460;
    pub const STREAM_OPEN_RESPONSE: u32 = 461;
}

/// How long to wait for `ClientReady` before sending the world anyway.
const READY_TIMEOUT: Duration = Duration::from_secs(30);

/// The spawn area made ahead at start-up, so the first joins find it made:
/// the columns within 7 of the spawn's (a client asks for a view radius of
/// 224 blocks, 7 chunks). Players are then sent terrain by their own view
/// radius (spec 43).
const WARM_RADIUS: i32 = 7;
/// The column a position is in.
fn column_of(p: (f64, f64, f64)) -> (i32, i32) {
    ((p.0 / 32.0).floor() as i32, (p.2 / 32.0).floor() as i32)
}

const BUILT_SECTIONS: i32 = 10;
/// The built world's terrain, bottom up: (blocks tried in order, layers).
/// Without block ids (no `Assets.zip`) the world stays empty.
const TERRAIN: &[(&[&str], usize)] = &[
    (&["Rock_Bedrock", "Rock_Stone"], 1),
    (&["Rock_Stone"], 56),
    (&["Soil_Dirt", "Rock_Stone"], 6),
    (&["Soil_Grass", "Soil_Dirt", "Rock_Stone"], 1),
];

/// Block ids of the terrain layers, bottom up; empty without block ids.
pub fn terrain_layers(block_id: impl Fn(&str) -> Option<i32>) -> Vec<i32> {
    let mut out = Vec::new();
    for (names, n) in TERRAIN {
        let Some(b) = names.iter().find_map(|k| block_id(k)) else {
            return Vec::new();
        };
        out.extend(std::iter::repeat_n(b, *n));
    }
    out
}

/// Name of the player's model among the things built from the assets.
pub const PLAYER_MODEL: &str = "player_model";
/// `WorldGameplayConfig` and `UpdateTimeSettings` built from the gameplay
/// configuration asset.
pub const WORLD_GAMEPLAY: &str = "world_gameplay_config";
pub const TIME_SETTINGS: &str = "time_settings";
/// `UpdateMovementSettings` from the movement configuration asset.
pub const MOVEMENT_SETTINGS: &str = "movement_settings";
/// `BuilderToolsSetSoundSet` from the gameplay configuration's creative play
/// sound set.
pub const CREATIVE_SOUND_SET: &str = "creative_sound_set";

/// Packet ids of the world settings sent with the player.
pub(crate) mod settings_id {
    pub const NETWORK_TICK: u32 = 5;
    pub const UPDATE_MOVEMENT_SETTINGS: u32 = 110;
    pub const SET_UPDATE_RATE: u32 = 29;
    pub const SET_TIME_DILATION: u32 = 30;
    pub const SERVER_TAGS: u32 = 34;
    pub const UPDATE_FEATURES: u32 = 31;
    pub const SET_MOVEMENT_STATES: u32 = 102;
    pub const UPDATE_TIME_SETTINGS: u32 = 145;
    pub const UPDATE_TIME: u32 = 146;
    pub const SET_ENTITY_SEED: u32 = 160;
    pub const WORLD_GAMEPLAY_CONFIG: u32 = 185;
    pub const UPDATE_KNOWN_RECIPES: u32 = 228;
    pub const UPDATE_VISIBLE_HUD: u32 = 230;
    pub const UPDATE_SUN_SETTINGS: u32 = 360;
    pub const UPDATE_POST_FX: u32 = 361;
    pub const SET_BLOCK_PLACEMENT_OVERRIDE: u32 = 103;
    pub const MEMORIES_STATUS: u32 = 118;
    pub const MEMORIES_COUNT: u32 = 120;
    pub const ARG_CACHE_INVALIDATION: u32 = 248;
    pub const WORLD_MAP_SETTINGS: u32 = 240;
    pub const VOICE_CONFIG: u32 = 452;
    pub const UPDATE_CLIENT_RULE_VOLUMES: u32 = 473;
}

/// What the player's own entity is built from: the `Player` model (from the
/// assets) and the initial value of each entity stat type (from the built
/// `UpdateEntityStatTypes` registry).
#[derive(Clone, Default)]
pub struct PlayerParts {
    model: Option<proto::Model>,
    stats: Vec<(i32, f32)>,
    /// Encoded `WorldGameplayConfig` and `UpdateTimeSettings`, when built.
    gameplay: Option<Vec<u8>>,
    time: Option<Vec<u8>>,
    movement: Option<Vec<u8>>,
    /// Encoded `BuilderToolsSetSoundSet`, sent to every player.
    sound_set: Option<Vec<u8>>,
    /// Joining in creative: the entity carries the invulnerable marker.
    invulnerable: bool,
    /// A player that was here before (its saved data was read) has its name
    /// plate in the first entity update already.
    nameplate: Option<String>,
    /// Encoded `UpdateKnownRecipes` of this player, when it knows any.
    known: Option<Vec<u8>>,
    /// The way it faced when it left, and its saved effects (spec 35).
    facing: Option<(proto::Direction, proto::Direction)>,
    effects: Vec<proto::EntityEffectUpdate>,
    /// The world clock as it is now: game time (epoch seconds, nanos) and
    /// the dilation of its tick (spec 36). Unset: the start of a world.
    clock: Option<((i64, i64), f32)>,
}

impl PlayerParts {
    /// The gameplay, time and movement settings of the configuration the
    /// world is set to now (it can change while the world runs).
    /// The world's gameplay configuration, with the movement settings of
    /// the player's game mode (fly allowed only in creative, spec 30).
    pub fn with_gameplay(&mut self, c: crate::gameplay::Config, creative: bool) {
        self.gameplay = c.gameplay.or(self.gameplay.take());
        self.time = c.time.or(self.time.take());
        let movement = if creative {
            c.creative_movement
        } else {
            c.adventure_movement
        };
        self.movement = movement.or(self.movement.take());
        self.sound_set = c.creative_sound_set.or(self.sound_set.take());
    }

    /// The world clock now: the time settings (the configuration's, with
    /// the world's pause), the game time and the tick's dilation.
    pub fn with_clock(&mut self, settings: Vec<u8>, game_time: (i64, i64), dilation: f32) {
        self.time = Some(settings);
        self.clock = Some((game_time, dilation));
    }

    pub fn new(registries: &[(u32, Vec<u8>)], extras: &[(String, Vec<u8>)]) -> Self {
        let model = extras
            .iter()
            .find(|(n, _)| n == PLAYER_MODEL)
            .and_then(|(_, b)| match proto::Model::decode(b, 0) {
                Ok((m, _)) => Some(m),
                Err(e) => {
                    warn!("the cached Player model does not decode: {e}");
                    None
                }
            });
        // An entity's model lists its animation sets in the official
        // server's map order (spec 17).
        let model = model.map(|mut m: proto::Model| {
            if let Some(sets) = m.animation_sets.take() {
                let keys: Vec<String> = sets.iter().map(|(k, _)| k.clone()).collect();
                let mut sets: Vec<Option<_>> = sets.into_iter().map(Some).collect();
                m.animation_sets = Some(
                    crate::changes::string_map_order(&keys)
                        .into_iter()
                        .filter_map(|i| sets[i].take())
                        .collect(),
                );
            }
            m
        });
        let stats = registries
            .iter()
            .find(|(i, _)| *i == id::UPDATE_ENTITY_STAT_TYPES)
            .and_then(|(_, b)| proto::UpdateEntityStatTypes::decode(b, 0).ok())
            .and_then(|(u, _)| u.types)
            .map(|t| t.into_iter().map(|(i, s)| (i, s.value)).collect())
            .unwrap_or_default();
        let extra = |name: &str| {
            extras
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, b)| b.clone())
        };
        Self {
            model,
            stats,
            gameplay: extra(WORLD_GAMEPLAY),
            time: extra(TIME_SETTINGS),
            movement: extra(MOVEMENT_SETTINGS),
            sound_set: extra(CREATIVE_SOUND_SET),
            invulnerable: false,
            nameplate: None,
            known: None,
            facing: None,
            effects: Vec::new(),
            clock: None,
        }
    }

    /// With what the player's saved data says (spec 35).
    fn joined(&self, j: Option<&crate::world::JoinData>) -> PlayerParts {
        let mut p = self.clone();
        if let Some(j) = j {
            p.facing = j.facing.clone();
            p.effects = j.effects.clone();
            p.invulnerable = j.creative;
        }
        p
    }
}

/// World settings before the player's entity, in the official order. The
/// gameplay configuration comes from the assets; the rest are Aerie's own
/// choices: normal time, every client feature on, sun overhead, 30 updates
/// per second, not flying.
fn world_settings(parts: &PlayerParts) -> Result<Vec<Out>> {
    let mut v = vec![
        Out::new(
            settings_id::SET_TIME_DILATION,
            &proto::SetTimeDilation {
                time_dilation: parts.clock.map_or(1.0, |c| c.1),
            },
        )?,
        Out::new(
            settings_id::UPDATE_FEATURES,
            &proto::UpdateFeatures {
                features: Some((0..5).map(|f| (proto::ClientFeature(f), true)).collect()),
            },
        )?,
        Out::new(
            settings_id::UPDATE_SUN_SETTINGS,
            &proto::UpdateSunSettings {
                height_percentage: 100.0,
                angle_radians: 0.0,
            },
        )?,
        Out::new(
            settings_id::UPDATE_POST_FX,
            &proto::UpdatePostFxSettings {
                global_intensity: 0.3,
                power: 8.0,
                sunshaft_scale: 4.0,
                sun_intensity: 0.25,
                sunshaft_intensity: 0.3,
            },
        )?,
    ];
    if let Some(b) = &parts.gameplay {
        v.push(Out {
            id: settings_id::WORLD_GAMEPLAY_CONFIG,
            payload: b.clone(),
        });
    }
    v.push(Out::new(
        settings_id::SET_UPDATE_RATE,
        &proto::SetUpdateRate {
            updates_per_second: 30,
        },
    )?);
    v.push(Out::new(
        settings_id::SET_MOVEMENT_STATES,
        &proto::SetMovementStates {
            movement_states: Some(proto::SavedMovementStates { flying: false }),
        },
    )?);
    Ok(v)
}

/// The client tags the server announces before `JoinWorld`. The movement
/// abilities (crouch slide, mantling, safety roll) each register
/// "Allows=Movement"; as the first tag ever registered it has index 0. The
/// five client features themselves go out later, in `world_settings`.
fn client_tags() -> Result<Vec<Out>> {
    Ok(vec![Out::new(
        settings_id::SERVER_TAGS,
        &proto::ServerTags {
            tags: Some(vec![("Allows=Movement".to_string(), 0)]),
        },
    )?])
}

/// What follows the join message: the command argument types whose cached
/// answers the client must drop (the list of players changed), and the world
/// map settings, sent twice.
fn map_and_args() -> Result<Vec<Out>> {
    let settings = || {
        Out::new(
            settings_id::WORLD_MAP_SETTINGS,
            &proto::UpdateWorldMapSettings {
                enabled: true,
                allow_teleport_to_coordinates: false,
                allow_teleport_to_markers: false,
                allow_show_on_map_toggle: true,
                allow_compass_tracking_toggle: true,
                allow_creating_map_markers: true,
                allow_removing_other_players_markers: true,
                default_scale: 128.0,
                min_scale: 32.0,
                max_scale: 175.0,
            },
        )
    };
    Ok(vec![
        Out::new(
            settings_id::ARG_CACHE_INVALIDATION,
            &proto::ArgCacheInvalidation {
                arg_type_ids: Some(vec!["player_ref".to_string()]),
            },
        )?,
        settings()?,
        settings()?,
    ])
}

/// After the player: the HUD, known recipes, time settings and the time
/// (noon of the first day), then a network tick.
fn hud_and_time(parts: &PlayerParts) -> Result<Vec<Out>> {
    use proto::HudComponent as H;
    // Everything a player normally sees; the player list, pending requests
    // and the builder tools' material slot appear on demand.
    let hidden = [
        H::REQUESTS,
        H::PLAYER_LIST,
        H::BUILDER_TOOLS_MATERIAL_SLOT_SELECTOR,
    ];
    let visible = (0..=25).map(H).filter(|h| !hidden.contains(h)).collect();
    // Block placement restrictions kept, then the memories feature locked
    // with nothing collected.
    let mut v = vec![
        Out::new(
            settings_id::SET_BLOCK_PLACEMENT_OVERRIDE,
            &proto::SetBlockPlacementOverride { enabled: false },
        )?,
        Out::new(
            settings_id::MEMORIES_STATUS,
            &proto::UpdateMemoriesFeatureStatus {
                is_feature_unlocked: false,
            },
        )?,
        Out::new(
            settings_id::MEMORIES_COUNT,
            &proto::UpdateMemoriesCount { count: 0 },
        )?,
    ];
    if let Some(b) = &parts.movement {
        v.push(Out {
            id: settings_id::UPDATE_MOVEMENT_SETTINGS,
            payload: b.clone(),
        });
    }
    v.extend([Out::new(
        settings_id::UPDATE_VISIBLE_HUD,
        &proto::UpdateVisibleHudComponents {
            visible_components: Some(visible),
        },
    )?]);
    v.push(match &parts.known {
        Some(b) => Out {
            id: settings_id::UPDATE_KNOWN_RECIPES,
            payload: b.clone(),
        },
        None => Out::new(
            settings_id::UPDATE_KNOWN_RECIPES,
            &proto::UpdateKnownRecipes {
                known: Some(Vec::new()),
            },
        )?,
    });
    if let Some(b) = &parts.time {
        v.push(Out {
            id: settings_id::UPDATE_TIME_SETTINGS,
            payload: b.clone(),
        });
    }
    // Game time counts from 0001-01-01 00:00 UTC (spec 36); a world that
    // has no clock yet is at the start of a new one.
    let (seconds, nanos) = parts
        .clock
        .map_or((crate::worldtime::START_OF_WORLD, 0), |c| c.0);
    v.push(Out::new(
        settings_id::UPDATE_TIME,
        &proto::UpdateTime {
            game_time: Some(proto::InstantData {
                seconds,
                nanos: nanos as i32,
            }),
        },
    )?);
    v.push(Out::new(
        settings_id::NETWORK_TICK,
        &proto::NetworkTick {
            tick_duration_micros: 1_000_000 / 30,
            server_tick: 0,
        },
    )?);
    Ok(v)
}

/// The player's own entity, as the official server sends it after
/// `JoinWorld`: model, no skin, empty equipment, where it stands, no
/// effects, every stat at its initial value.
/// How other players see this one: its own entity plus a name plate, the
/// default hitbox collision, the UI components (health bar, name) and
/// movement states, in the official server's component order.
fn seen_by_others(
    client_id: i32,
    parts: &PlayerParts,
    name: &str,
    at: (f64, f64, f64),
) -> Result<proto::EntityUpdate> {
    use proto::ComponentUpdate as C;
    let own = player_entity(client_id, parts, at)?;
    let (mut u, _) = proto::EntityUpdates::decode(&own.payload, 0)?;
    let mut e = u
        .updates
        .take()
        .and_then(|mut v| v.pop())
        .unwrap_or_default();
    let mut out = Vec::new();
    for c in e.updates.take().unwrap_or_default() {
        // The first update's own marker and name plate are placed again
        // here, in the order of the tracker's view.
        if matches!(c, C::InvulnerableUpdate(_) | C::NameplateUpdate(_)) {
            continue;
        }
        let after_model = matches!(c, C::ModelUpdate(_));
        let after_equipment = matches!(c, C::EquipmentUpdate(_));
        out.push(c);
        if after_model {
            out.push(C::NameplateUpdate(Box::new(proto::NameplateUpdate {
                text: name.to_owned(),
            })));
            if parts.invulnerable {
                out.push(C::InvulnerableUpdate(Box::default()));
            }
            out.push(C::HitboxCollisionUpdate(Box::new(
                proto::HitboxCollisionUpdate {
                    hitbox_collision_config_index: 0,
                },
            )));
        }
        if after_equipment {
            out.push(C::UIComponentsUpdate(Box::new(proto::UIComponentsUpdate {
                components: vec![0, 1],
            })));
            out.push(C::MovementStatesUpdate(Box::new(
                proto::MovementStatesUpdate::default(),
            )));
        }
    }
    e.updates = Some(out);
    Ok(e)
}

pub fn player_entity_packet_for_check(client_id: i32, parts: &PlayerParts) -> Result<Vec<u8>> {
    Ok(player_entity(client_id, parts, spawn())?.payload)
}

fn player_entity(client_id: i32, parts: &PlayerParts, at: (f64, f64, f64)) -> Result<Out> {
    use proto::ComponentUpdate as C;
    let (body, look) = parts.facing.clone().unwrap_or_else(|| {
        let none = proto::Direction {
            yaw: 0.0,
            pitch: 0.0,
            roll: 0.0,
        };
        (none.clone(), none)
    });
    let stats = parts
        .stats
        .iter()
        .map(|&(i, value)| {
            (
                i,
                vec![proto::EntityStatUpdate {
                    op: proto::EntityStatOp(0),
                    predictable: false,
                    value,
                    modifiers: None,
                    modifier_key: None,
                    modifier: None,
                }],
            )
        })
        .collect();
    let mut updates = Vec::new();
    if parts.invulnerable {
        updates.push(C::InvulnerableUpdate(Box::default()));
    }
    if let Some(name) = &parts.nameplate {
        updates.push(C::NameplateUpdate(Box::new(proto::NameplateUpdate {
            text: name.clone(),
        })));
    }
    updates.extend([
        C::ModelUpdate(Box::new(proto::ModelUpdate {
            model: parts.model.clone(),
            entity_scale: 0.0,
        })),
        C::PlayerSkinUpdate(Box::new(proto::PlayerSkinUpdate { skin: None })),
        C::EquipmentUpdate(Box::new(proto::EquipmentUpdate {
            armor_ids: Some(vec![String::new(); 4]),
            right_hand_item_id: Some("Empty".into()),
            left_hand_item_id: Some("Empty".into()),
        })),
        C::TransformUpdate(Box::new(proto::TransformUpdate {
            transform: proto::ModelTransform {
                position: Some(proto::Position {
                    x: at.0,
                    y: at.1,
                    z: at.2,
                }),
                body_orientation: Some(body),
                look_orientation: Some(look),
            },
        })),
        C::EntityEffectsUpdate(Box::new(proto::EntityEffectsUpdate {
            entity_effect_updates: parts.effects.clone(),
        })),
        C::EntityStatsUpdate(Box::new(proto::EntityStatsUpdate {
            entity_stat_updates: stats,
        })),
    ]);
    Out::new(
        id::ENTITY_UPDATES,
        &proto::EntityUpdates {
            removed: None,
            updates: Some(vec![proto::EntityUpdate {
                network_id: client_id,
                removed: None,
                updates: Some(updates),
            }]),
        },
    )
}

/// The world Aerie builds.
pub const WORLD_UUID: uuid::Uuid = uuid::Uuid::from_u128(0xae1e_0000_0000_4000_8000_0000_0000_0001);
/// Above the terrain (64 layers) or, without it, in the air.
const SPAWN: (f64, f64, f64) = (16.0, 66.0, 16.0);

/// Where a new player appears: the world's first spawn point when the
/// game's world generator makes the terrain, else the stand-in spawn.
fn spawn() -> (f64, f64, f64) {
    crate::terrain::real().map_or(SPAWN, |r| (r.spawn.0[0], r.spawn.0[1], r.spawn.0[2]))
}

/// One packet to send, already serialized.
#[derive(Clone)]
struct Out {
    id: u32,
    payload: Vec<u8>,
}

impl Out {
    fn new<T: Wire>(id: u32, p: &T) -> Result<Self> {
        let mut payload = Vec::new();
        p.encode(&mut payload)?;
        Ok(Self { id, payload })
    }
    fn channel(&self) -> Channel {
        table::info(self.id).map_or(Channel::Default, |i| i.channel)
    }
}

/// What goes out before the client answers `JoinWorld`: the game stream
/// packets that precede it, and `JoinWorld` itself. Cheap to make, so it can
/// leave at once while the rest of the world is still being built.
struct Head {
    before: Vec<Out>,
    /// After the player list, still before `JoinWorld`.
    late: Vec<Out>,
    join: Out,
}

/// What the server sends to put the player in the world, once the client is
/// ready for chunks.
struct World {
    /// The player's own entity and state on the game stream, in the order
    /// the official server sends them (spec 05).
    player: Vec<Out>,
    /// Sent after the join message and the world map clear, before the
    /// network tick.
    map: Vec<Out>,
    /// Everything sent once the client is ready for chunks, in order, on
    /// every stream.
    after: Vec<Out>,
}

/// The part of a `probe` capture that follows setup: everything after
/// `WorldLoadFinished`, split around `JoinWorld`. `None` if the capture has
/// no join.
fn from_capture(capture: &[(u32, Vec<u8>)]) -> Option<(Head, World)> {
    let start = capture
        .iter()
        .position(|(i, _)| *i == WorldLoadFinished::ID)?
        + 1;
    let rest = &capture[start..];
    let j = rest.iter().position(|(i, _)| *i == id::JOIN_WORLD)?;
    // Pings are the server's own (sent live, with live times); a captured
    // disconnect is the end of the probe's visit, not part of the world.
    let keep = |(i, _): &&(u32, Vec<u8>)| !matches!(*i, id::PING | id::SERVER_DISCONNECT);
    let out = |(i, p): &(u32, Vec<u8>)| Out {
        id: *i,
        payload: p.clone(),
    };
    Some((
        Head {
            before: rest[..j].iter().filter(keep).map(out).collect(),
            late: Vec::new(),
            join: out(&rest[j]),
        },
        World {
            player: Vec::new(),
            map: Vec::new(),
            after: rest[j + 1..].iter().filter(keep).map(out).collect(),
        },
    ))
}

/// Test only: the player packets of a capture (game stream, from
/// `JoinWorld` to the first `SetColumn`), for a built world that cannot make
/// the player's entity yet. The player is moved to the built spawn.
fn captured_player(capture: &[(u32, Vec<u8>)]) -> Option<(Vec<Out>, Vec<Out>)> {
    let (head, w) = from_capture(capture)?;
    let player_list = |p: &Out| matches!(p.id, id::ADD_TO_PLAYER_LIST | id::PLAYER_LIST_PING);
    let before = head
        .before
        .into_iter()
        .filter(|p| !player_list(p))
        .collect();
    let mut player = Vec::new();
    for p in w.after {
        if p.id == id::SET_COLUMN {
            break;
        }
        if p.channel() != Channel::Default || player_list(&p) {
            continue;
        }
        player.push(if p.id == id::ENTITY_UPDATES {
            at_spawn(p).ok()?
        } else {
            p
        });
    }
    Some((before, player))
}

/// Test only (`--captured-player IDS`): the built player plus the captured
/// player packets whose ids are listed (`all` for every one), to find out
/// one by one which ones the client needs. The captured entity, client id
/// and game mode are always the built ones.
fn built_player_with(capture: &[(u32, Vec<u8>)], keep: &str) -> Option<(Vec<Out>, Vec<Out>)> {
    let (before, player) = captured_player(capture)?;
    let all = keep.split(',').any(|k| k.trim() == "all");
    let ids: Vec<u32> = keep
        .split(',')
        .filter_map(|k| k.trim().parse().ok())
        .collect();
    let own = [id::ENTITY_UPDATES, id::SET_CLIENT_ID, id::SET_GAME_MODE];
    let player = player
        .into_iter()
        .filter(|p| !own.contains(&p.id) && (all || ids.contains(&p.id)))
        .collect();
    Some((before, player))
}

/// Puts every transform of an `EntityUpdates` at the built spawn.
fn at_spawn(p: Out) -> Result<Out> {
    let (mut u, _) = proto::EntityUpdates::decode(&p.payload, 0)?;
    for e in u.updates.iter_mut().flatten() {
        for c in e.updates.iter_mut().flatten() {
            if let proto::ComponentUpdate::TransformUpdate(t) = c {
                let at = spawn();
                t.transform.position = Some(proto::Position {
                    x: at.0,
                    y: at.1,
                    z: at.2,
                });
            }
        }
    }
    Out::new(id::ENTITY_UPDATES, &u)
}

/// A uniform tint for a column. `SetColumn.tintmap` is an i16 number of
/// colours, the RGBA colours, an i32 bitfield length (always 1280: 1024
/// columns × 10 bits) and the bitfield of colour indices (spec 08).
fn uniform_tint(rgba: [u8; 4]) -> Vec<i8> {
    let mut t = Vec::with_capacity(2 + 4 + 4 + 1280);
    t.extend_from_slice(&1i16.to_le_bytes());
    t.extend_from_slice(&rgba);
    t.extend_from_slice(&1280i32.to_le_bytes());
    t.resize(t.len() + 1280, 0);
    t.into_iter().map(|b| b as i8).collect()
}

/// Grass green, as the captured columns' tints.
const GRASS_TINT: [u8; 4] = [0x28, 0x95, 0x5b, 0xff];

/// Block changes inside a section: (x, y, z within it, block id,
/// rotation, filler).
pub type Changes = Vec<(usize, usize, usize, i32, i32, i32)>;
pub type Overlay<'a> = &'a dyn Fn(i32, i32, i32) -> Changes;

/// One column of the built world, as the official server sends it: its
/// `SetColumn`, then each section with its environment and fluids. The
/// overlay puts changed blocks into the sections.
fn column(
    cx: i32,
    cz: i32,
    layers: &[i32],
    generator: Option<&crate::terrain::Generator>,
    overlay: Overlay,
    opaque: &dyn Fn(i32) -> bool,
    light: &dyn crate::light::Source,
) -> Result<Vec<Out>> {
    let changes: Vec<_> = (0..BUILT_SECTIONS).map(|cy| overlay(cx, cy, cz)).collect();
    encode_column(cx, cz, layers, generator, changes, opaque, light)
}

fn encode_column(
    cx: i32,
    cz: i32,
    layers: &[i32],
    generator: Option<&crate::terrain::Generator>,
    changes: Vec<Vec<(usize, usize, usize, i32, i32, i32)>>,
    opaque: &dyn Fn(i32) -> bool,
    light: &dyn crate::light::Source,
) -> Result<Vec<Out>> {
    // The game's generator's tints, environments, fluids and heightmap,
    // when it makes the terrain.
    let extras = generator.and_then(|g| crate::terrain::extras(g.seed, cx, cz));
    // A generated column nobody changed or lit: the bytes the generator's
    // cache holds, as they are (the same the sections encode to), without
    // decoding them.
    if let (Some(g), Some(x)) = (generator, &extras)
        && changes.iter().all(Vec::is_empty)
        && (0..BUILT_SECTIONS).all(|cy| !light.lit(cx, cy, cz))
        && let Some(data) = (0..BUILT_SECTIONS)
            .map(|cy| g.encoded(cx, cy, cz))
            .collect::<Option<Vec<_>>>()
    {
        let sections = data.into_iter().map(|d| (d, vec![0])).collect();
        return column_packets(cx, cz, x.heightmap.clone(), Some(x), sections);
    }
    let unchanged: Vec<bool> = changes.iter().map(Vec::is_empty).collect();
    let mut sections = Vec::new();
    for (cy, changes) in (0..BUILT_SECTIONS).zip(changes) {
        let mut section = match generator {
            Some(g) => g.section(cx, cy, cz),
            None => chunk::flat(cy, layers),
        };
        for (x, y, z, b, r, f) in changes {
            section.set(x, y, z, b);
            section.rotations[crate::chunk::index(x, y, z)] = r;
            section.fillers[crate::chunk::index(x, y, z)] = f;
        }
        sections.push(section);
    }
    let heightmap = chunk::heightmap(&sections, opaque);
    let mut encoded = Vec::with_capacity(sections.len());
    for (cy, section) in sections.iter().enumerate() {
        let cy = cy as i32;
        // A section nobody changed: the generator's bytes when it has them.
        let data = match generator {
            Some(g) if unchanged[cy as usize] => g.encoded(cx, cy, cz),
            _ => None,
        }
        .unwrap_or_else(|| section.encode());
        // One zero byte, unless a block changed in or above the section
        // (spec 37).
        let local_light = if light.lit(cx, cy, cz) {
            let fluids = light.fluids(cx, cy, cz);
            crate::light::section_light(&section.blocks, fluids.as_deref(), &heightmap, cy, light)
        } else {
            vec![0]
        };
        encoded.push((data, local_light));
    }
    column_packets(cx, cz, heightmap, extras.as_deref(), encoded)
}

/// A column's packets: its `SetColumn`, then per section (its data and
/// local light) a `SetChunk`, its environments and its fluids.
fn column_packets(
    cx: i32,
    cz: i32,
    heightmap: Vec<i32>,
    extras: Option<&crate::terrain::Extras>,
    sections: Vec<(Option<Vec<u8>>, Vec<u8>)>,
) -> Result<Vec<Out>> {
    let mut out = Vec::with_capacity(1 + 3 * sections.len());
    out.push(head_packet(cx, cz, heightmap, extras)?);
    for (cy, (data, local_light)) in sections.into_iter().enumerate() {
        out.extend(section_out(
            cx,
            cy as i32,
            cz,
            data,
            local_light,
            extras,
            None,
        )?);
    }
    Ok(out)
}

/// A column's `SetColumn`.
fn head_packet(
    cx: i32,
    cz: i32,
    heightmap: Vec<i32>,
    extras: Option<&crate::terrain::Extras>,
) -> Result<Out> {
    Out::new(
        id::SET_COLUMN,
        &proto::SetColumn {
            x: cx,
            z: cz,
            heightmap,
            tintmap: match extras {
                Some(x) => x.tint.iter().map(|&b| b as i8).collect(),
                None => uniform_tint(GRASS_TINT),
            },
        },
    )
}

/// One section's packets: its `SetChunk`, its environments and its fluids
/// (`changed`: the section's fluids when they changed from the generated
/// ones, spec 45).
fn section_out(
    cx: i32,
    cy: i32,
    cz: i32,
    data: Option<Vec<u8>>,
    local_light: Vec<u8>,
    extras: Option<&crate::terrain::Extras>,
    changed: Option<Vec<u8>>,
) -> Result<[Out; 3]> {
    let set_chunk = Out::new(
        id::SET_CHUNK,
        &proto::SetChunk {
            x: cx,
            y: cy,
            z: cz,
            local_light: Some(local_light.into_iter().map(|b| b as i8).collect()),
            global_light: None,
            data: data.map(|d| d.into_iter().map(|b| b as i8).collect()),
        },
    )?;
    // The generator's environments and fluids, else the empty forms the
    // official server sends.
    let (envs, fluids) = match extras {
        Some(x) => (
            x.envs[cy as usize].iter().map(|&b| b as i8).collect(),
            x.fluids[cy as usize].iter().map(|&b| b as i8).collect(),
        ),
        None => (vec![0, 0], vec![0, 0]),
    };
    let fluids = match changed {
        Some(f) => f.into_iter().map(|b| b as i8).collect(),
        None => fluids,
    };
    Ok([
        set_chunk,
        Out::new(
            id::SET_CHUNK_ENVIRONMENTS,
            &proto::SetChunkEnvironments {
                x: cx,
                y: cy,
                z: cz,
                environments: envs,
            },
        )?,
        Out::new(
            id::SET_FLUIDS,
            &proto::SetFluids {
                x: cx,
                y: cy,
                z: cz,
                data: Some(fluids),
            },
        )?,
    ])
}

/// What a streamed column or section is made from.
struct Terrain<'a> {
    layers: &'a [i32],
    generator: Option<&'a crate::terrain::Generator>,
    overlay: Overlay<'a>,
    /// A section's fluids when they changed (spec 45).
    fluids: &'a dyn Fn(i32, i32, i32) -> Option<Vec<u8>>,
    opaque: &'a dyn Fn(i32) -> bool,
    light: &'a dyn crate::light::Source,
}

impl Terrain<'_> {
    /// Section (cx, cy, cz) with the changed blocks in it.
    fn section(&self, cx: i32, cy: i32, cz: i32, changes: &Changes) -> chunk::Section {
        let mut section = match self.generator {
            Some(g) => g.section(cx, cy, cz),
            None => chunk::flat(cy, self.layers),
        };
        for &(x, y, z, b, r, f) in changes {
            section.set(x, y, z, b);
            section.rotations[crate::chunk::index(x, y, z)] = r;
            section.fillers[crate::chunk::index(x, y, z)] = f;
        }
        section
    }

    /// The column's heightmap: the generator's for a column nobody
    /// changed, else worked out from its blocks.
    fn heightmap(&self, cx: i32, cz: i32, extras: Option<&crate::terrain::Extras>) -> Vec<i32> {
        let changes: Vec<Changes> = (0..BUILT_SECTIONS)
            .map(|cy| (self.overlay)(cx, cy, cz))
            .collect();
        if let Some(x) = extras
            && changes.iter().all(Vec::is_empty)
        {
            return x.heightmap.clone();
        }
        let sections: Vec<chunk::Section> = (0..BUILT_SECTIONS)
            .zip(&changes)
            .map(|(cy, c)| self.section(cx, cy, cz, c))
            .collect();
        chunk::heightmap(&sections, self.opaque)
    }

    /// A column's `SetColumn` (spec 43: it goes before any of its
    /// sections).
    fn head(&self, cx: i32, cz: i32) -> Result<Out> {
        let extras = self
            .generator
            .and_then(|g| crate::terrain::extras(g.seed, cx, cz));
        head_packet(
            cx,
            cz,
            self.heightmap(cx, cz, extras.as_deref()),
            extras.as_deref(),
        )
    }

    /// One section's packets. A generated section nobody changed or lit is
    /// sent as the bytes the generator's cache holds, without decoding
    /// them.
    fn section_packets(&self, cx: i32, cy: i32, cz: i32) -> Result<[Out; 3]> {
        let extras = self
            .generator
            .and_then(|g| crate::terrain::extras(g.seed, cx, cz));
        let changes = (self.overlay)(cx, cy, cz);
        let lit = self.light.lit(cx, cy, cz);
        let kept = match self.generator {
            Some(g) if changes.is_empty() => g.encoded(cx, cy, cz),
            _ => None,
        };
        let (data, local_light) = match kept {
            Some(data) if !lit => (data, vec![0]),
            kept => {
                let section = self.section(cx, cy, cz, &changes);
                // One zero byte, unless a block changed in or above the
                // section (spec 38); its fluids give light too.
                let local_light = if lit {
                    let heightmap = self.heightmap(cx, cz, extras.as_deref());
                    let fluids = self.light.fluids(cx, cy, cz);
                    crate::light::section_light(
                        &section.blocks,
                        fluids.as_deref(),
                        &heightmap,
                        cy,
                        self.light,
                    )
                } else {
                    vec![0]
                };
                (kept.unwrap_or_else(|| section.encode()), local_light)
            }
        };
        section_out(
            cx,
            cy,
            cz,
            data,
            local_light,
            extras.as_deref(),
            (self.fluids)(cx, cy, cz),
        )
    }
}

/// The play loop's terrain source: columns of the game's generator are
/// made on its threads and only looked at here; the stand-in and the flat
/// world are made on the spot.
struct Ground(Option<&'static std::sync::Arc<crate::terrain::Real>>);

impl crate::streaming::Ground for Ground {
    fn request(&mut self, cx: i32, cz: i32) {
        if let Some(r) = self.0 {
            r.prefetch(&[(cx, cz)]);
        }
    }
    fn ready(&mut self, cx: i32, cz: i32) -> bool {
        self.0.is_none_or(|r| r.ready(cx, cz))
    }
}

/// Aerie's own world: the server's game mode (adventure unless
/// `--game-mode creative`) on Aerie's terrain (spec 08), sent in the
/// official server's order: per column a `SetColumn`, then each section with
/// its environment and fluids. `player` comes from a capture when one is
/// given (see `captured_player`); otherwise only the client id and game mode.
/// Test only: player packets taken from a capture for the built world.
enum Captured {
    /// The whole captured player (`captured_player`).
    Player(Vec<Out>, Vec<Out>),
    /// Some captured packets added to the built player (`built_player_with`).
    Extras(Vec<Out>, Vec<Out>),
}

/// What precedes the built world's `JoinWorld`: the client tags (or the
/// captured packets, test only) and `JoinWorld`.
fn built_head(captured: &Option<Captured>) -> Result<Head> {
    let before = match captured {
        Some(Captured::Player(before, _) | Captured::Extras(before, _)) => before
            .iter()
            .map(|p| Out {
                id: p.id,
                payload: p.payload.clone(),
            })
            .collect(),
        None => client_tags()?,
    };
    let late = match captured {
        Some(_) => Vec::new(),
        None => vec![
            Out::new(
                settings_id::VOICE_CONFIG,
                &proto::VoiceConfig {
                    voice_enabled: true,
                    codec: proto::VoiceCodec::OPUS,
                    sample_rate: 48000,
                    channels: 1,
                    max_hearing_distance: 32.0,
                    reference_distance: 4.0,
                    supports_voice_stream: true,
                    max_packets_per_second: 60,
                },
            )?,
            Out::new(
                settings_id::UPDATE_CLIENT_RULE_VOLUMES,
                &proto::UpdateClientRuleVolumes {
                    volumes: Some(Vec::new()),
                },
            )?,
        ],
    };
    let join = Out::new(
        id::JOIN_WORLD,
        &proto::JoinWorld {
            clear_world: false,
            fade_in_out: false,
            world_uuid: WORLD_UUID,
            min_section_y: Some(0),
            max_section_y: Some(9),
        },
    )?;
    Ok(Head { before, late, join })
}

fn built(
    client_id: i32,
    parts: &PlayerParts,
    captured: Option<Captured>,
    start: (f64, f64, f64),
    creative: bool,
    view_radius: i32,
) -> Result<World> {
    let own = || -> Result<Vec<Out>> {
        let mut v = vec![
            Out::new(
                settings_id::SET_ENTITY_SEED,
                &proto::SetEntitySeed {
                    entity_seed: rand::random(),
                },
            )?,
            Out::new(id::SET_CLIENT_ID, &proto::SetClientId { client_id })?,
        ];
        v.extend(world_settings(parts)?);
        v.push(player_entity(client_id, parts, start)?);
        v.push(Out::new(
            id::SET_GAME_MODE,
            &proto::SetGameMode {
                game_mode: if creative {
                    proto::GameMode::CREATIVE
                } else {
                    proto::GameMode::ADVENTURE
                },
            },
        )?);
        // The builder tools' sound set follows the game mode for every
        // player, adventure ones too (spec 05).
        if let Some(b) = &parts.sound_set {
            v.push(Out {
                id: id::BUILDER_TOOLS_SET_SOUND_SET,
                payload: b.clone(),
            });
        }
        v.extend(hud_and_time(parts)?);
        Ok(v)
    };
    let (player, map) = match captured {
        Some(Captured::Player(_, player)) => (player, Vec::new()),
        Some(Captured::Extras(_, extras)) => {
            let mut p = own()?;
            p.extend(extras);
            (p, map_and_args()?)
        }
        None => (own()?, map_and_args()?),
    };
    let mut after = vec![Out::new(
        id::VIEW_RADIUS,
        &proto::ViewRadius {
            value: view_radius * 32,
        },
    )?];
    after.push(Out {
        id: id::CLEAR_WORLD_MAP,
        payload: Vec::new(),
    });
    Ok(World { player, map, after })
}

/// Makes the built terrain around the spawn once, so joins find it in the
/// cache (spec 05).
pub fn warm_terrain(generator: &crate::terrain::Generator, opaque: &dyn Fn(i32) -> bool) {
    let area = terrain_area(spawn());
    if let Some(r) = crate::terrain::real() {
        r.prefetch(&area);
    }
    for (cx, cz) in area {
        if let Err(e) = column(
            cx,
            cz,
            &[],
            Some(generator),
            &|_, _, _| Vec::new(),
            opaque,
            &crate::light::Dark,
        ) {
            tracing::warn!("terrain not made ahead: {e}");
            return;
        }
    }
}

/// The spawn area made ahead: the columns within `WARM_RADIUS` of the
/// column `start` is in, nearest first.
fn terrain_area(start: (f64, f64, f64)) -> Vec<(i32, i32)> {
    let (ccx, ccz) = column_of(start);
    let r = WARM_RADIUS;
    let mut area: Vec<(i32, i32)> = (ccx - r..=ccx + r)
        .flat_map(|x| (ccz - r..=ccz + r).map(move |z| (x, z)))
        .filter(|(x, z)| (x - ccx).pow(2) + (z - ccz).pow(2) <= r * r)
        .collect();
    area.sort_by_key(|(x, z)| (x - ccx).pow(2) + (z - ccz).pow(2));
    area
}

/// Whether a column is in the spawn area made ahead (kept in memory for
/// the next joins).
fn in_warm_area(cx: i32, cz: i32) -> bool {
    let (sx, sz) = column_of(spawn());
    (cx - sx).pow(2) + (cz - sz).pow(2) <= WARM_RADIUS * WARM_RADIUS
}

/// The two streams the server opens before `JoinWorld`, Chunks first. QUIC
/// numbers streams in the order they are opened and the client accepts them
/// in that order, whichever one carries data first.
struct Streams {
    chunks: quinn::SendStream,
    world_map: quinn::SendStream,
}

/// `ClientReady` flags (spec 05): bit 0 chunks, bit 1 gameplay.
#[derive(Default)]
struct Ready {
    chunks: bool,
    gameplay: bool,
    /// Where the spawn teleport goes, until it is sent.
    spawn: Option<proto::Position>,
}

/// Writes one packet on the stream its channel names.
async fn write_out(g: &mut Game, streams: &mut Streams, id: u32, payload: &[u8]) -> Result<()> {
    let mut wire = Vec::new();
    frame::encode(id, payload, &mut wire)?;
    match table::info(id).map_or(Channel::Default, |i| i.channel) {
        Channel::Chunks => streams.chunks.write_all(&wire).await?,
        Channel::WorldMap => streams.world_map.write_all(&wire).await?,
        _ => g.send.write_all(&wire).await?,
    }
    Ok(())
}

/// Sends what the hub has queued for this player so far, in order.
async fn flush_outbox(
    g: &mut Game,
    streams: &mut Streams,
    outbox: &mut tokio::sync::mpsc::UnboundedReceiver<world::Packet>,
) -> Result<()> {
    while let Ok((id, payload)) = outbox.try_recv() {
        write_out(g, streams, id, &payload).await?;
    }
    Ok(())
}

/// Counts client packets by id, so movement does not flood the log, and
/// with `--record DIR` saves the first few of each kind for study (the
/// same layout as a `probe` capture: `index.tsv` and one file per packet).
#[derive(Default)]
struct Seen(BTreeMap<u32, u32>, Option<Recorder>);

struct Recorder {
    dir: std::path::PathBuf,
    seq: u32,
    kept: BTreeMap<u32, u32>,
    start: std::time::Instant,
}

/// Packets of each kind kept by `--record`.
const RECORD_EACH: u32 = 40;

impl Seen {
    fn record(&mut self, f: &Frame) {
        let Some(r) = &mut self.1 else { return };
        let n = r.kept.entry(f.id).or_default();
        // Interactions come in hundreds per action: keep more of them.
        let limit = if f.id == world::id::SYNC_INTERACTION_CHAINS {
            RECORD_EACH * 10
        } else {
            RECORD_EACH
        };
        // Never cut: windows and inventory actions, and interaction chains
        // that start something other than a left click (using a bench,
        // eating, placing), which the official comparison needs.
        // Every interaction chain packet, so a recording can be replayed
        // whole (with its timing) against the official server.
        let always = (172..=176).contains(&f.id)
            || (202..=204).contains(&f.id)
            || f.id == world::id::SYNC_INTERACTION_CHAINS;
        if *n >= limit && !always {
            return;
        }
        *n += 1;
        let name = table::info(f.id).map_or("?", |i| i.name);
        let file = format!("{:04}-{}-{name}.bin", r.seq, f.id);
        let line = format!(
            "{}\t{}\t{name}\t{}\tfrom-client\t{}\n",
            r.seq,
            f.id,
            f.payload.len(),
            r.start.elapsed().as_millis()
        );
        r.seq += 1;
        let ok = std::fs::write(r.dir.join(&file), &f.payload).and_then(|_| {
            use std::io::Write;
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(r.dir.join("index.tsv"))?
                .write_all(line.as_bytes())
        });
        if let Err(e) = ok {
            warn!("recording a packet failed: {e}");
            self.1 = None;
        }
    }

    fn add(&mut self, id: u32) {
        *self.0.entry(id).or_default() += 1;
    }
    fn flush(&mut self) {
        if self.0.is_empty() {
            return;
        }
        let s: Vec<String> = self
            .0
            .iter()
            .map(|(i, n)| format!("{} ×{n}", table::info(*i).map_or("?", |x| x.name)))
            .collect();
        info!("← {}", s.join(", "));
        self.0.clear();
    }
}

pub async fn run(
    g: &mut Game,
    conn: &quinn::Connection,
    settings: &Settings,
    player: &Player,
    view_blocks: Option<i32>,
) -> Result<()> {
    let (client_id, mut outbox) = settings.hub.join(&player.username, player.uuid);
    if let Some(b) = view_blocks {
        settings.hub.set_view_radius(client_id, b);
    }
    let streams = tokio::spawn(client_streams(conn.clone(), player.username.clone()));
    let result = in_world(g, conn, settings, player, client_id, &mut outbox).await;
    streams.abort();
    settings.hub.leave(client_id);
    result
}

/// Streams the client opens itself (the official server's
/// `PendingStreamHandler`): the first packet is a `StreamOpen` naming the
/// stream type, answered on the same stream with a `StreamOpenResponse`.
/// Only Voice exists besides Game (stream 0, never opened this way). Voice is
/// accepted and what comes on it is read and dropped; without an answer the
/// client waits 5 s and retries 5 times, which delays loading.
async fn client_streams(conn: quinn::Connection, name: String) {
    while let Ok((send, recv)) = conn.accept_bi().await {
        let name = name.clone();
        tokio::spawn(async move {
            if let Err(e) = client_stream(send, recv).await {
                debug!("{name}: client stream ended: {e:#}");
            }
        });
    }
}

async fn client_stream(mut send: quinn::SendStream, mut recv: quinn::RecvStream) -> Result<()> {
    let mut dec = aerie_protocol::frame::FrameDecoder::new(true);
    let mut buf = vec![0u8; 16 * 1024];
    let mut opened = false;
    loop {
        while let Some(f) = dec.next()? {
            if opened {
                // VoiceData: not routed (no voice chat yet).
                continue;
            }
            anyhow::ensure!(
                f.id == id::STREAM_OPEN,
                "first packet {} is not StreamOpen",
                f.id
            );
            let (open, _) = proto::StreamOpen::decode(&f.payload, 0)?;
            let accepted = open.r#type == proto::StreamType::VOICE;
            let reply = proto::StreamOpenResponse {
                r#type: open.r#type,
                accepted,
                rejection_reason: (!accepted).then(|| "Stream type not supported".to_string()),
            };
            let mut payload = Vec::new();
            reply.encode(&mut payload)?;
            let mut wire = Vec::new();
            frame::encode(id::STREAM_OPEN_RESPONSE, &payload, &mut wire)?;
            send.write_all(&wire).await?;
            info!(
                "client stream {:?}: {}",
                open.r#type,
                if accepted { "accepted" } else { "refused" }
            );
            if !accepted {
                let _ = send.finish();
                return Ok(());
            }
            opened = true;
        }
        let Some(n) = recv.read(&mut buf).await? else {
            return Ok(());
        };
        dec.push(&buf[..n]);
    }
}

async fn in_world(
    g: &mut Game,
    conn: &quinn::Connection,
    settings: &Settings,
    player: &Player,
    client_id: i32,
    outbox: &mut tokio::sync::mpsc::UnboundedReceiver<world::Packet>,
) -> Result<()> {
    let hub = &settings.hub;
    let replay = if settings.built_world {
        None
    } else {
        settings.replay.as_deref().and_then(from_capture)
    };
    let layers = terrain_layers(|k| hub.block_id(k));
    // Generated terrain unless `--flat`.
    let generator = (!settings.flat)
        .then(|| crate::terrain::Palette::new(|k| hub.block_id(k)))
        .flatten()
        .map(|palette| crate::terrain::Generator {
            seed: settings.seed,
            palette,
        });
    // Where the player starts: where it left, else the spawn.
    let start = hub
        .saved_position(player.uuid)
        .filter(|p| p.y > 0.0)
        .map_or_else(spawn, |p| (p.x, p.y, p.z));
    let overlay = |x, y, z| hub.changes_in(x, y, z);
    hub.set_ground(layers.clone(), generator.clone());
    let mut pending = None;
    let (head, mut world, replayed) = match replay {
        Some((head, world)) => {
            info!(
                "join: replaying the captured world ({} + {} packets, test only)",
                head.before.len() + 1,
                world.after.len()
            );
            (head, Some(world), true)
        }
        None => {
            if layers.is_empty() {
                warn!("no block ids (no Assets.zip?): the built world has no terrain");
            }
            let captured =
                settings
                    .replay
                    .as_deref()
                    .and_then(|c| match &settings.captured_player {
                        Some(keep) => {
                            info!("join: built player with captured packets {keep} (test only)");
                            built_player_with(c, keep).map(|(b, p)| Captured::Extras(b, p))
                        }
                        None => {
                            info!("join: built world with the captured player (test only)");
                            captured_player(c).map(|(b, p)| Captured::Player(b, p))
                        }
                    });
            let head = built_head(&captured)?;
            pending = Some(captured);
            (head, None, false)
        }
    };

    // The official server sends the packets before `JoinWorld` and
    // `JoinWorld` at once; the world follows only when the client is ready
    // for chunks (spec 05).
    // The list of commands the player may run comes first, as the official
    // server sends it when the player enters play (spec 28).
    if !replayed && let Some((id, payload)) = hub.command_tree_packet(client_id) {
        g.send_raw(id, &payload).await?;
    }
    for p in &head.before {
        g.send_raw(p.id, &p.payload).await?;
    }
    if !replayed {
        // The player list the hub queued at connect comes right after the
        // tags (spec 27).
        while let Ok((id, payload)) = outbox.try_recv() {
            g.send_raw(id, &payload).await?;
        }
    }
    for p in &head.late {
        g.send_raw(p.id, &p.payload).await?;
    }
    let mut streams = Streams {
        chunks: conn.open_uni().await.context("opening the Chunks stream")?,
        world_map: conn
            .open_uni()
            .await
            .context("opening the WorldMap stream")?,
    };
    g.send_raw(head.join.id, &head.join.payload).await?;
    info!("→ JoinWorld to {}", player.username);
    let joined_at = std::time::Instant::now();
    if replayed {
        hub.announce_join(client_id);
    }
    let joined = hub.join_data(client_id);
    let world = match world.take() {
        Some(w) => w,
        None => {
            let captured = pending.take().flatten();
            let w = built(
                client_id,
                &{
                    // The player's own stats as saved (spec 17).
                    let mut p = settings.player.clone();
                    let (settings, at, dilation) = hub.clock_for_join();
                    p.with_clock(settings, at, dilation);
                    if let Some(s) = hub.stat_values(client_id) {
                        p.stats = s;
                    }
                    p.known = hub.known_recipes_payload(client_id);
                    p.facing = joined.as_ref().and_then(|j| j.facing.clone());
                    p.effects = joined.as_ref().map_or_else(Vec::new, |j| j.effects.clone());
                    p.invulnerable = joined
                        .as_ref()
                        .map_or(hub.default_creative(), |j| j.creative);
                    p.with_gameplay(hub.gameplay_config(), p.invulnerable);
                    p.nameplate = joined
                        .as_ref()
                        .filter(|j| j.returning)
                        .map(|_| player.username.clone());
                    p
                },
                captured,
                start,
                joined
                    .as_ref()
                    .map_or(hub.default_creative(), |j| j.creative),
                settings.max_view_radius,
            )?;
            w
        }
    };

    let mut ready = Ready::default();
    let mut seen = Seen::default();
    if let Some(dir) = &settings.record {
        let dir = dir.join(&player.username);
        match std::fs::create_dir_all(&dir) {
            Ok(()) => {
                info!("recording client packets into {}", dir.display());
                seen.1 = Some(Recorder {
                    dir,
                    seq: 0,
                    kept: BTreeMap::new(),
                    start: std::time::Instant::now(),
                });
            }
            Err(e) => warn!("cannot record into {}: {e}", dir.display()),
        }
    }
    // The player and the chunks go once the client is ready for chunks, as
    // the official server does (it waits up to 30 s).
    let deadline = tokio::time::Instant::now() + READY_TIMEOUT;
    while !ready.chunks {
        let f = match tokio::time::timeout_at(deadline, g.next()).await {
            Ok(f) => f?,
            Err(_) => {
                warn!("no ClientReady after {READY_TIMEOUT:?}: sending the world anyway");
                break;
            }
        };
        if !client_packet(&f, hub, client_id, &mut ready, &mut seen) {
            return Ok(());
        }
    }

    let mut sent = [0usize; 4];
    let mut after = world.after;
    if replayed {
        for p in &after {
            write_out(g, &mut streams, p.id, &p.payload).await?;
            sent[p.channel() as usize] += 1;
        }
        after.clear();
        hub.send_inventory(client_id)?;
        hub.send_active_slots(client_id)?;
        hub.enter_world(
            client_id,
            seen_by_others(
                client_id,
                &settings.player.joined(joined.as_ref()),
                &player.username,
                start,
            )?,
        )?;
    } else {
        // The view radius first, then the player up to its game mode, its
        // inventory and active slots, the rest of the settings and the
        // time, the join message, the world map, a network tick; the
        // chunks follow (spec 05).
        let mut chunks = after.into_iter();
        if let Some(v) = chunks.next() {
            write_out(g, &mut streams, v.id, &v.payload).await?;
        }
        let mut player_packets = world.player;
        let split = player_packets
            .iter()
            .position(|p| p.id == id::SET_GAME_MODE)
            .map_or(player_packets.len(), |i| i + 1);
        // The builder tools' sound set follows the game mode packet, before the
        // inventory.
        let split = if player_packets
            .get(split)
            .is_some_and(|p| p.id == id::BUILDER_TOOLS_SET_SOUND_SET)
        {
            split + 1
        } else {
            split
        };
        let rest = player_packets.split_off(split);
        for p in &player_packets {
            write_out(g, &mut streams, p.id, &p.payload).await?;
        }
        hub.send_inventory(client_id)?;
        hub.send_active_slots(client_id)?;
        flush_outbox(g, &mut streams, outbox).await?;
        let mut rest: Vec<Out> = rest;
        let tick = rest.pop_if(|p| p.id == id::NETWORK_TICK);
        for p in &rest {
            write_out(g, &mut streams, p.id, &p.payload).await?;
        }
        hub.announce_join(client_id);
        flush_outbox(g, &mut streams, outbox).await?;
        for clear in chunks {
            write_out(g, &mut streams, clear.id, &clear.payload).await?;
        }
        for p in &world.map {
            write_out(g, &mut streams, p.id, &p.payload).await?;
            if p.id == settings_id::ARG_CACHE_INVALIDATION {
                // The official server tells everyone, once the player is in.
                hub.send_others(client_id, &(p.id, p.payload.clone()));
            }
        }
        if let Some(t) = tick {
            write_out(g, &mut streams, t.id, &t.payload).await?;
        }
        hub.send_changed_inventory(client_id)?;
        hub.enter_world(
            client_id,
            seen_by_others(
                client_id,
                &settings.player.joined(joined.as_ref()),
                &player.username,
                start,
            )?,
        )?;
        // The spawn teleport goes out when the client says it is ready for
        // gameplay: now if it already did, else with that packet.
        ready.spawn = Some(proto::Position {
            x: start.0,
            y: start.1,
            z: start.2,
        });
        if ready.gameplay
            && let Some(at) = ready.spawn.take()
        {
            hub.spawn_teleport(client_id, at)?;
        }
        // The terrain follows in the play loop, by the view radius
        // (spec 43).
    }
    info!(
        "world sent: {} game, {} chunk and {} map packets (client ready after {:?})",
        sent[0],
        sent[1],
        sent[2],
        joined_at.elapsed()
    );

    // In the world: ping, deliver what other players cause, and read the client.
    let mut report = tokio::time::interval(Duration::from_secs(10));
    // The terrain this client has, and the rate it gets more at (spec 43).
    let per_second = crate::streaming::rate_for(conn.remote_address().ip());
    let mut tracker = crate::streaming::Tracker::new(per_second);
    let mut ground = Ground(generator.as_ref().and(crate::terrain::real()));
    let mut stream_tick = tokio::time::interval(Duration::from_secs_f64(
        1.0 / crate::streaming::TICKS_PER_SECOND as f64,
    ));
    stream_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut last_tick = std::time::Instant::now();
    let terrain_started = last_tick;
    let mut terrain_done = false;
    let mut last_pos = None;
    loop {
        tokio::select! {
            f = g.next() => {
                if !client_packet(&f?, hub, client_id, &mut ready, &mut seen) {
                    break;
                }
            }
            Some((id, payload)) = outbox.recv() => {
                write_out(g, &mut streams, id, &payload).await?;
                // A disconnect (a kick, spec 25) ends the visit.
                if id == aerie_protocol::packets::ServerDisconnect::ID {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    conn.close(0u32.into(), b"");
                    break;
                }
            }
            _ = stream_tick.tick(), if !replayed => {
                let now = std::time::Instant::now();
                let dt = (now - last_tick).as_secs_f32();
                last_tick = now;
                // Where it starts until its first move or the spawn
                // teleport: the official server streams from the moment
                // the client is ready for chunks.
                let p = hub.position(client_id).map_or(start, |p| (p.x, p.y, p.z));
                let radius = hub
                    .view_chunks(client_id)
                    .unwrap_or(crate::visibility::DEFAULT_CLIENT_CHUNKS);
                let sphere = crate::streaming::Sphere::shared(hub.max_view_radius());
                let events = tracker.tick([p.0, p.1, p.2], radius, dt, &sphere, &mut ground);
                // Made into bytes first: nothing that cannot cross threads
                // is kept across the write.
                let wire = {
                    let terrain = Terrain {
                        layers: &layers,
                        generator: generator.as_ref(),
                        overlay: &overlay,
                        fluids: &|x, y, z| hub.fluids_in(x, y, z),
                        opaque: &|b| hub.opaque(b),
                        light: hub,
                    };
                    let mut wire = Vec::new();
                    for e in events {
                        use crate::streaming::Event;
                        match e {
                            Event::Column(cx, cz) => {
                                // Its changes come from the chunk store
                                // first (spec 49).
                                hub.load_columns(&[(cx, cz)]);
                                let p = terrain.head(cx, cz)?;
                                frame::encode(p.id, &p.payload, &mut wire)?;
                                hub.columns_sent(client_id, [(cx, cz)]);
                            }
                            Event::Section(cx, cy, cz) => {
                                for p in terrain.section_packets(cx, cy, cz)? {
                                    frame::encode(p.id, &p.payload, &mut wire)?;
                                }
                                for (id, payload) in hub.damage_packets(cx, cy, cz) {
                                    frame::encode(id, &payload, &mut wire)?;
                                }
                            }
                            Event::Unload { sections, columns } => {
                                let gone: Vec<(i32, i32)> = columns
                                    .iter()
                                    .flatten()
                                    .collect::<Vec<_>>()
                                    .chunks(2)
                                    .map(|c| (*c[0], *c[1]))
                                    .collect();
                                let mut payload = Vec::new();
                                proto::UnloadChunks { sections, columns }.encode(&mut payload)?;
                                frame::encode(id::UNLOAD_CHUNKS, &payload, &mut wire)?;
                                // What no player has any more leaves memory
                                // too, but the spawn area.
                                if let Some(made) = &generator {
                                    for (cx, cz) in hub.columns_unloaded(client_id, &gone) {
                                        if !in_warm_area(cx, cz) {
                                            crate::terrain::forget(made.seed, cx, cz);
                                        }
                                    }
                                } else {
                                    hub.columns_unloaded(client_id, &gone);
                                }
                            }
                        }
                    }
                    wire
                };
                if !wire.is_empty() {
                    streams.chunks.write_all(&wire).await?;
                }
                if !terrain_done && tracker.sections() > 0 && tracker.done() {
                    terrain_done = true;
                    info!(
                        "{}: terrain in view sent in {:?} ({} columns, {} sections)",
                        player.username,
                        terrain_started.elapsed(),
                        tracker.columns(),
                        tracker.sections()
                    );
                }
            }
            _ = report.tick() => {
                seen.flush();
                let pos = hub.position(client_id);
                if pos != last_pos {
                    if let Some(p) = &pos {
                        info!("{} at {:.1} {:.1} {:.1}", player.username, p.x, p.y, p.z);
                    }
                    last_pos = pos;
                }
            }
        }
    }
    seen.flush();
    info!("{} left the world", player.username);
    Ok(())
}

/// Handles one client packet in the world. `false` when the client left.
fn client_packet(f: &Frame, hub: &Hub, client_id: i32, ready: &mut Ready, seen: &mut Seen) -> bool {
    seen.record(f);
    let handled = match f.id {
        world::id::VIEW_RADIUS => Some(match proto::ViewRadius::decode(&f.payload, 0) {
            Ok((m, _)) => Ok(hub.set_view_radius(client_id, m.value)),
            Err(e) => Err(e.into()),
        }),
        world::id::CLIENT_MOVEMENT => Some(hub.movement(client_id, &f.payload)),
        world::id::CHAT_MESSAGE => Some(hub.chat(client_id, &f.payload)),
        world::id::MOVE_ITEM_STACK
        | world::id::SMART_MOVE_ITEM_STACK
        | world::id::INVENTORY_ACTION
        | world::id::DROP_ITEM_STACK
        | world::id::DROP_CREATIVE_ITEM => Some(hub.inventory_action(client_id, f.id, &f.payload)),
        world::id::CLIENT_OPEN_WINDOW => Some(hub.client_open_window(client_id, &f.payload)),
        world::id::SEND_WINDOW_ACTION => Some(hub.window_action(client_id, &f.payload)),
        world::id::CLOSE_WINDOW => Some(hub.close_window(client_id, &f.payload)),
        world::id::ARG_VALUES_REQUEST => Some(hub.arg_values(client_id, &f.payload)),
        world::id::CUSTOM_PAGE_EVENT => {
            hub.custom_page_event(client_id, &f.payload);
            Some(Ok(()))
        }
        world::id::SET_CREATIVE_ITEM | world::id::SMART_GIVE_CREATIVE_ITEM => {
            Some(hub.creative_item(client_id, f.id, &f.payload))
        }
        world::id::SYNC_INTERACTION_CHAINS => Some(hub.interactions(client_id, &f.payload)),
        world::id::SYNC_PLAYER_PREFERENCES => Some(hub.player_preferences(client_id, &f.payload)),
        world::id::SET_ACTIVE_SLOT => Some(hub.set_active_slot(client_id, &f.payload)),
        _ => None,
    };
    if let Some(r) = handled {
        if let Err(e) = r {
            warn!("cannot read {}: {e:#}", f.id);
        }
        seen.add(f.id);
        return true;
    }
    match f.id {
        id::CLIENT_READY => {
            let flags = f.payload.first().copied().unwrap_or(0);
            if flags & 1 != 0 && !ready.chunks {
                ready.chunks = true;
                info!("← ClientReady: ready for chunks");
            }
            if flags & 2 != 0 && !ready.gameplay {
                ready.gameplay = true;
                hub.player_ready(client_id);
                if let Some(at) = ready.spawn.take()
                    && let Err(e) = hub.spawn_teleport(client_id, at)
                {
                    warn!("cannot send the spawn teleport: {e:#}");
                }
                info!("← ClientReady: ready for gameplay");
            }
        }
        id::DISCONNECT => {
            info!("← ClientDisconnect");
            return false;
        }
        id::PONG => hub.pong(client_id, &f.payload),
        other => seen.add(other),
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unchanged_columns_come_from_the_cache_changed_ones_do_not() {
        let g = crate::terrain::Generator {
            seed: 7,
            palette: crate::terrain::Palette {
                bedrock: 1,
                stone: 2,
                dirt: 3,
                grass: 4,
                trunk: 5,
                leaves: 6,
            },
        };
        let opaque = |b: i32| b != 0;
        let none = |_: i32, _: i32, _: i32| Vec::new();
        let bytes = |o: Vec<Out>| o.into_iter().map(|p| p.payload).collect::<Vec<_>>();
        let first =
            bytes(column(3, 4, &[], Some(&g), &none, &opaque, &crate::light::Dark).unwrap());
        let again =
            bytes(column(3, 4, &[], Some(&g), &none, &opaque, &crate::light::Dark).unwrap());
        assert_eq!(first, again);
        let one = |_: i32, cy: i32, _: i32| {
            if cy == 9 {
                vec![(1, 2, 3, 2, 0, 0)]
            } else {
                Vec::new()
            }
        };
        let changed =
            bytes(column(3, 4, &[], Some(&g), &one, &opaque, &crate::light::Dark).unwrap());
        assert_ne!(first, changed);
        let after =
            bytes(column(3, 4, &[], Some(&g), &none, &opaque, &crate::light::Dark).unwrap());
        assert_eq!(first, after);
    }

    #[test]
    fn built_world_encodes() {
        let w = built(1, &PlayerParts::default(), None, SPAWN, false, 32).unwrap();
        let layers = terrain_layers(|k| Some(k.len() as i32));
        let area = terrain_area(SPAWN);
        // A circle of radius 7: 149 columns.
        assert_eq!(area.len(), 149);
        let terrain: Vec<Out> = area
            .iter()
            .flat_map(|&(cx, cz)| {
                column(
                    cx,
                    cz,
                    &layers,
                    None,
                    &|_, _, _| Vec::new(),
                    &|_| true,
                    &crate::light::Dark,
                )
                .unwrap()
            })
            .collect();
        let solid = terrain
            .iter()
            .filter(|p| p.id == id::SET_CHUNK && p.payload.len() > 100)
            .count();
        assert_eq!(solid, area.len() * 2, "two solid sections per column");
        for p in std::iter::once(&built_head(&None).unwrap().join)
            .chain(&w.after)
            .chain(&terrain)
        {
            let mut wire = Vec::new();
            frame::encode(p.id, &p.payload, &mut wire).unwrap();
        }
        assert!(terrain.iter().any(|p| p.channel() == Channel::Chunks));
        // The tintmap layout matches the captured sizes (51 colours: 1490
        // bytes) at one colour.
        assert_eq!(uniform_tint(GRASS_TINT).len(), 2 + 4 + 4 + 1280);
    }

    #[test]
    fn capture_is_split_around_join_world() {
        let c = vec![
            (40, vec![1]),
            (22, vec![]),
            (238, vec![2]),
            (3, vec![0; 28]),
            (104, vec![3]),
            (131, vec![4]),
            (100, vec![5]),
            (2, vec![]),
        ];
        let (head, w) = from_capture(&c).unwrap();
        assert_eq!(head.before.iter().map(|p| p.id).collect::<Vec<_>>(), [238]);
        assert_eq!(head.join.payload, [3]);
        assert_eq!(w.after.iter().map(|p| p.id).collect::<Vec<_>>(), [131, 100]);
    }

    #[test]
    fn a_creative_join_carries_the_marker_and_a_returning_one_its_name() {
        use proto::ComponentUpdate as C;
        let names = |parts: &PlayerParts, own: bool| -> Vec<&'static str> {
            let out = if own {
                player_entity(7, parts, SPAWN).unwrap()
            } else {
                let e = seen_by_others(7, parts, "Ann", SPAWN).unwrap();
                Out::new(
                    id::ENTITY_UPDATES,
                    &proto::EntityUpdates {
                        removed: None,
                        updates: Some(vec![e]),
                    },
                )
                .unwrap()
            };
            let (u, _) = proto::EntityUpdates::decode(&out.payload, 0).unwrap();
            u.updates.unwrap()[0]
                .updates
                .iter()
                .flatten()
                .map(|c| match c {
                    C::InvulnerableUpdate(_) => "invulnerable",
                    C::NameplateUpdate(_) => "nameplate",
                    C::ModelUpdate(_) => "model",
                    C::HitboxCollisionUpdate(_) => "hitbox",
                    _ => "other",
                })
                .collect()
        };
        let mut p = PlayerParts::default();
        assert_eq!(&names(&p, true)[..1], ["model"]);
        p.invulnerable = true;
        assert_eq!(&names(&p, true)[..2], ["invulnerable", "model"]);
        p.nameplate = Some("Ann".into());
        assert_eq!(
            &names(&p, true)[..3],
            ["invulnerable", "nameplate", "model"]
        );
        // Others see the marker after the name plate, once.
        assert_eq!(
            &names(&p, false)[..4],
            ["model", "nameplate", "invulnerable", "hitbox"]
        );
    }
}

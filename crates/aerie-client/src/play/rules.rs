//! Rules the client must keep, checked against the game's own assets:
//! the registries Aerie builds from the player's Assets.zip (named by
//! `AERIE_ASSETS`) go through the same code as the server's packets. With
//! no assets the tests say so and pass.

use std::path::PathBuf;
use std::sync::OnceLock;

use aerie_assets::{ctx::Ctx, pack::Pack, registries};
use aerie_protocol::proto;
use aerie_protocol::wire::Wire;
use glam::Vec3;

use super::{Play, outline};
use crate::input::Controls;
use crate::particles::{Incoming, Particles, event};
use crate::play::items::{HOTBAR, Section as Slots, Stack};
use crate::world::{Section, World};
use aerie_game::interaction::InteractionType;

struct Game {
    path: PathBuf,
    regs: Vec<(u32, Vec<u8>)>,
}

fn game() -> Option<&'static Game> {
    static G: OnceLock<Option<Game>> = OnceLock::new();
    let g = G.get_or_init(|| {
        let path = PathBuf::from(std::env::var_os("AERIE_ASSETS")?);
        let ctx = Ctx::new(Pack::open(&path).ok()?);
        let regs = registries::build_all(&ctx)
            .into_iter()
            .filter_map(|(id, _, r)| r.ok().map(|b| (id, b)))
            .collect();
        Some(Game { path, regs })
    });
    if g.is_none() {
        eprintln!("AERIE_ASSETS is not set: the rules against the assets are skipped");
    }
    g.as_ref()
}

impl Game {
    fn bytes(&self, id: u32) -> &[u8] {
        &self
            .regs
            .iter()
            .find(|(i, _)| *i == id)
            .expect("registry")
            .1
    }
    fn get<T: Wire>(&self, id: u32) -> T {
        T::decode(self.bytes(id), 0).expect("decodes").0
    }
    fn types(&self) -> Vec<(u16, proto::BlockType)> {
        let m: proto::UpdateBlockTypes = self.get(40);
        m.block_types
            .into_iter()
            .flatten()
            .map(|(i, b)| (i as u16, b))
            .collect()
    }
    fn pack(&self) -> Pack {
        Pack::open(&self.path).unwrap()
    }
    /// A Play that was sent every registry.
    fn play(&self) -> (Play, tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let mut p = Play::new(tx, None, Some(self.pack()), [0.0; 3]);
        for (id, b) in &self.regs {
            p.packet(*id, b);
        }
        (p, rx)
    }
    fn named(&self, f: impl Fn(&str) -> bool) -> u16 {
        self.types()
            .into_iter()
            .find(|(_, b)| b.name.as_deref().is_some_and(&f))
            .map(|(i, _)| i)
            .expect("block type")
    }
}

/// Waits (for real) until the interaction chains are built.
fn ready(p: &mut Play) {
    let t = std::time::Instant::now();
    while !p.actor.ready() {
        assert!(t.elapsed().as_secs() < 120, "chains not built");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// A flat stone floor at y = 0 around the origin's section, `put` on it.
fn floor(stone: u16, put: &[([i32; 3], u16)]) -> World {
    let mut w = World::default();
    for (sx, sz) in [(0, 0), (-1, 0), (0, -1), (-1, -1)] {
        w.sections.insert((sx, 0, sz), Section::of(None));
        w.sections.insert((sx, -1, sz), Section::of(None));
    }
    for x in -16..16 {
        for z in -16..16 {
            w.set_block(x, 0, z, stone);
        }
    }
    for (at, id) in put {
        w.set_block(at[0], at[1], at[2], *id);
    }
    w
}

/// Stands the player at (0.5, 1, 0.5) and turns them to aim at `cell`.
fn aim_at(p: &mut Play, c: &mut Controls, w: &World, cell: [i32; 3]) {
    p.placed = true;
    p.teleport([0.5, 1.0, 0.5], None, c);
    look_at(p, c, cell);
    p.update(0.0, c, w, (1280.0, 720.0));
    assert_eq!(p.target.map(|t| t.cell), Some(cell), "aimed at");
}

/// Turns the player to look at the middle of `cell`.
fn look_at(p: &Play, c: &mut Controls, cell: [i32; 3]) {
    let eye = p.eye_of(p.body.feet);
    let to = Vec3::new(
        cell[0] as f32 + 0.5,
        cell[1] as f32 + 0.5,
        cell[2] as f32 + 0.5,
    ) - Vec3::new(eye[0] as f32, eye[1] as f32, eye[2] as f32);
    c.yaw = (-to.x).atan2(-to.z);
    c.pitch = (to.y / to.length()).asin();
}

// client-05, check 7 (and client-01's Use button): a door.
#[test]
fn a_door_shows_use_and_using_it_asks_the_server() {
    let Some(g) = game() else { return };
    let (mut p, mut rx) = g.play();
    let stone = g.named(|n| n == "Rock_Stone");
    let door = g
        .types()
        .into_iter()
        .find(|(_, b)| {
            b.name.as_deref().is_some_and(|n| n.contains("Door"))
                && b.interactions
                    .iter()
                    .flatten()
                    .any(|(t, _)| *t == proto::InteractionType::USE)
        })
        .map(|(i, _)| i)
        .expect("a door");
    let cell = [0, 1, 2];
    let w = floor(stone, &[(cell, door)]);
    let mut c = Controls::new();
    aim_at(&mut p, &mut c, &w, cell);
    // The Use prompt (a button on a touch screen).
    assert!(p.hint.is_some(), "no Use prompt for the door");
    c.touch_seen = true;
    p.update(0.0, &mut c, &w, (1280.0, 720.0));
    assert!(
        p.hint.as_deref().is_some_and(|h| h.contains("Use")),
        "{:?}",
        p.hint
    );
    // Using it sends a Use chain on the door.
    ready(&mut p);
    while rx.try_recv().is_ok() {}
    p.use_tapped = true;
    p.update(1.0 / 60.0, &mut c, &w, (1280.0, 720.0));
    let mut used = false;
    while let Ok(bytes) = rx.try_recv() {
        let mut d = aerie_protocol::frame::FrameDecoder::new(true);
        d.push(&bytes);
        let f = d.next().unwrap().unwrap();
        if f.id != 290 {
            continue;
        }
        let m = proto::SyncInteractionChains::decode(&f.payload, 0)
            .unwrap()
            .0;
        used |= m.updates.iter().any(|u| {
            u.interaction_type == proto::InteractionType::USE
                && u.data
                    .as_ref()
                    .and_then(|d| d.block_position.as_ref())
                    .is_some_and(|b| [b.x, b.y, b.z] == cell)
        });
    }
    assert!(used, "no Use chain on the door");
}

impl Game {
    fn items(&self) -> Vec<(String, proto::ItemBase)> {
        let m: proto::UpdateItems = self.get(54);
        m.items.unwrap_or_default()
    }
    /// An item `f` picks.
    fn item(&self, f: impl Fn(&proto::ItemBase) -> bool) -> String {
        self.items()
            .into_iter()
            .find(|(_, i)| f(i))
            .map(|(n, _)| n)
            .expect("an item")
    }
    fn gather_type(&self, id: u16) -> Option<String> {
        self.types()
            .into_iter()
            .find(|(i, _)| *i == id)?
            .1
            .gathering?
            .breaking?
            .gather_type
    }
    /// A sword: a weapon that shows no outline.
    fn sword(&self) -> String {
        self.item(|i| {
            i.weapon.is_some()
                && i.interaction_config
                    .as_ref()
                    .is_some_and(|c| !c.display_outlines)
        })
    }
    /// A tool that gathers `block`.
    fn tool_for(&self, block: u16) -> String {
        let ty = self.gather_type(block).expect("a gather type");
        self.item(|i| {
            i.weapon.is_none()
                && i.tool
                    .iter()
                    .flat_map(|t| t.specs.iter().flatten())
                    .any(|s| s.gather_type.as_deref() == Some(&ty))
        })
    }
}

/// Puts `item` (or nothing) in the player's hand.
fn hold(p: &mut Play, item: Option<&str>) {
    let mut slots = Slots {
        capacity: 9,
        slots: Default::default(),
    };
    if let Some(id) = item {
        slots.slots.insert(
            0,
            Stack {
                id: id.to_owned(),
                quantity: 1,
                durability: 0.0,
                max_durability: 0.0,
            },
        );
    }
    p.items.sections.insert(HOTBAR, slots);
    p.items.set_active(HOTBAR, 0);
}

/// The bounds of boxes in a cell turned by `rot`, worked out here.
fn turned_bounds(boxes: &[[f32; 6]], rot: u16) -> [f32; 6] {
    let m = crate::mesh::rotation(rot);
    let mut b = [f32::MAX, f32::MAX, f32::MAX, f32::MIN, f32::MIN, f32::MIN];
    for x in boxes {
        for corner in 0..8 {
            let p: [f32; 3] =
                std::array::from_fn(|k| (if corner >> k & 1 == 0 { x[k] } else { x[k + 3] }) - 0.5);
            for r in 0..3 {
                let v = (0..3).map(|k| m[r][k] as f32 * p[k]).sum::<f32>() + 0.5;
                b[r] = b[r].min(v);
                b[r + 3] = b[r + 3].max(v);
            }
        }
    }
    b
}

fn raw_boxes(g: &Game, index: i32) -> Vec<[f32; 6]> {
    let raw: proto::UpdateBlockHitboxes = g.get(41);
    raw.block_base_hitboxes
        .iter()
        .flatten()
        .find(|(k, _)| *k == index)
        .map(|(_, hs)| {
            hs.iter()
                .map(|h| [h.min_x, h.min_y, h.min_z, h.max_x, h.max_y, h.max_z])
                .collect()
        })
        .filter(|v: &Vec<_>| !v.is_empty())
        .unwrap_or_else(|| vec![[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]])
}

fn close(a: [f32; 6], b: [f32; 6]) -> bool {
    (0..6).all(|k| (a[k] - b[k]).abs() < 1e-4)
}

// client-01, check 1: the outline box is the bounds of the block's
// collision hitbox after rotation, for every type and rotation.
#[test]
fn the_outline_is_the_bounds_of_the_turned_hitbox() {
    let Some(g) = game() else { return };
    let (p, _rx) = g.play();
    let mut checked = 0;
    for (id, b) in g.types() {
        let raw = raw_boxes(g, b.hitbox);
        for rot in [0u16, 1, 2, 3, 4, 8, 16, 21] {
            let want = turned_bounds(&raw, rot);
            let got = outline::bounds(&p.shapes.boxes(id, rot));
            assert!(
                close(got, want),
                "{:?} rot {rot}: {got:?} != {want:?}",
                b.name
            );
        }
        checked += 1;
    }
    assert!(checked > 100, "{checked} block types");
}

// client-01, check 2 (and client-05, check 5): aiming at the upper cell
// of a door outlines the door from its own cell.
#[test]
fn a_door_is_outlined_from_its_own_cell() {
    let Some(g) = game() else { return };
    let (mut p, _rx) = g.play();
    let stone = g.named(|n| n == "Rock_Stone");
    let (door, info) = g
        .types()
        .into_iter()
        .find(|(_, b)| {
            b.name.as_deref().is_some_and(|n| n.contains("Door"))
                && raw_boxes(g, b.hitbox).iter().any(|x| x[4] > 1.5)
        })
        .expect("a two-cell door");
    let base = [0, 1, 3];
    let mut w = floor(stone, &[(base, door)]);
    // The upper cell: a filler one block up (y in bits 10 to 14).
    w.set_cell(0, 2, 3, door, 1 << 10, 0);
    let mut c = Controls::new();
    p.placed = true;
    p.teleport([0.5, 1.0, 0.5], None, &mut c);
    look_at(&p, &mut c, [0, 2, 3]);
    p.update(0.0, &mut c, &w, (1280.0, 720.0));
    let (cell, boxes) = p.target_boxes.clone().expect("an outline");
    assert_eq!(cell, base, "{:?}", info.name);
    let b = outline::bounds(&boxes);
    assert!(b[4] - b[1] > 1.5, "{b:?}");
}

// client-01, check 8: who sees the outline.
#[test]
fn the_outline_shows_by_mode_and_item() {
    let Some(g) = game() else { return };
    let (mut p, _rx) = g.play();
    let stone = g.named(|n| n == "Rock_Stone");
    let cell = [0, 1, 2];
    let w = floor(stone, &[(cell, stone)]);
    let mut c = Controls::new();
    let sword = g.sword();
    let pick = g.tool_for(stone);
    let mut shown = |p: &mut Play, creative: bool, item: Option<&str>| {
        p.creative = creative;
        hold(p, item);
        aim_at(p, &mut c, &w, cell);
        p.target_boxes.is_some()
    };
    assert!(!shown(&mut p, false, Some(&sword)), "adventure, {sword}");
    assert!(shown(&mut p, false, Some(&pick)), "adventure, {pick}");
    assert!(shown(&mut p, true, Some(&sword)), "creative, {sword}");
}

// client-02, check 9: the particles' colour.
#[test]
fn block_particles_take_the_biome_or_their_colour() {
    let Some(g) = game() else { return };
    let types = g.types();
    let get = |n: &str| {
        types
            .iter()
            .find(|(_, b)| b.name.as_deref() == Some(n))
            .unwrap()
    };
    let (_, grass) = get("Soil_Grass");
    let share = grass.biome_tint.as_ref().map_or(0, |t| t.top);
    assert_eq!(share, 100, "grass is tinted by its biome on top");
    let biome = [70, 160, 60];
    let c = Particles::biome_tint([255; 3], share as u8, Some(biome), Some([0.9; 3])).unwrap();
    for k in 0..3 {
        assert!((c[k] - biome[k] as f32 / 255.0).abs() < 1e-3, "{c:?}");
    }
    // Stone: no biome share, its own colour.
    let (_, stone) = get("Rock_Stone");
    assert!(Particles::biome_tint([255; 3], 0, Some(biome), None).is_none());
    assert!(
        stone.particle_color.is_some(),
        "stone has a particle colour"
    );
}

/// How many particles an effect started over its life.
fn count(g: &Game, f: impl FnOnce(&mut Particles) -> bool) -> u64 {
    let mut fx = Particles::new(Some(g.pack()));
    for id in Incoming::IDS {
        if let Some(b) = g.regs.iter().find(|(i, _)| *i == id)
            && let Some(m) = Incoming::decode(id, &b.1)
        {
            fx.packet(m);
        }
    }
    let types: proto::UpdateBlockTypes = g.get(40);
    fx.lib.update_blocks(&types);
    let eye = Vec3::new(0.0, 0.0, 3.0);
    fx.update(0.0, eye, &|_, _, _| false);
    assert!(f(&mut fx), "the effect started");
    for _ in 0..600 {
        fx.update(1.0 / 60.0, eye, &|_, _, _| false);
    }
    fx.spawned
}

// client-02, checks 7 and 8; client-03, check 3: what a hit and a break
// of stone start.
#[test]
fn stone_hit_and_break_particle_counts() {
    let Some(g) = game() else { return };
    let stone = g.named(|n| n == "Rock_Stone");
    let hit = count(g, |fx| fx.block_hit(stone, Vec3::ZERO, None));
    let brk = count(g, |fx| {
        fx.block_event(stone, event::BREAK, Vec3::ZERO, None)
    });
    assert_eq!(hit, 30, "Block_Hit_Stone");
    assert_eq!(brk, 102, "Block_Break_Stone");
}

// client-02, check 7: a blow the server reports starts the hit effect; a
// heal does not.
#[test]
fn a_damage_update_going_down_is_a_hit() {
    let Some(g) = game() else { return };
    let (mut p, _rx) = g.play();
    let send = |p: &mut Play, delta: f32| {
        let m = proto::UpdateBlockDamage {
            block_position: Some(proto::BlockPosition { x: 1, y: 2, z: 3 }),
            damage: 0.5,
            delta,
        };
        let mut b = Vec::new();
        m.encode(&mut b).unwrap();
        p.packet(144, &b);
    };
    send(&mut p, -0.5);
    assert_eq!(p.damage_hits, vec![[1, 2, 3]]);
    p.damage_hits.clear();
    send(&mut p, 0.1);
    assert!(p.damage_hits.is_empty());
}

/// Breaks (for up to `secs`) with `item` in hand what `cell` holds;
/// returns what showed: (the cell's block afterwards, hit effects, the
/// frame the block went).
fn break_with(
    g: &Game,
    creative: bool,
    item: Option<&str>,
    block: u16,
    secs: f32,
) -> (u16, usize, Option<usize>) {
    let (mut p, _rx) = g.play();
    ready(&mut p);
    let stone = g.named(|n| n == "Rock_Stone");
    let cell = [0, 1, 2];
    let mut w = floor(stone, &[(cell, block)]);
    let mut c = Controls::new();
    p.creative = creative;
    hold(&mut p, item);
    aim_at(&mut p, &mut c, &w, cell);
    c.intent.breaking = true;
    let (mut hits, mut gone) = (0, None);
    for frame in 0..(secs * 60.0) as usize {
        p.update(1.0 / 60.0, &mut c, &w, (1280.0, 720.0));
        hits += p.fx.iter().filter(|f| f.1 == event::HIT).count();
        p.fx.clear();
        for ch in p.predict.out.drain(..) {
            w.set_cell(ch.at[0], ch.at[1], ch.at[2], ch.to.0, ch.to.1, ch.to.2);
            gone.get_or_insert(frame);
        }
        assert!(p.cracks.health.is_empty(), "no health guessed");
        if gone.is_some() {
            break;
        }
    }
    (w.block(cell[0], cell[1], cell[2]).unwrap(), hits, gone)
}

// client-04, checks 1 to 4: what a blow does before the server answers.
#[test]
fn breaking_before_the_server_answers() {
    let Some(g) = game() else { return };
    let stone = g.named(|n| n == "Rock_Stone");
    // Creative: gone at once, with no server.
    let (b, _, gone) = break_with(g, true, None, stone, 2.0);
    assert_eq!(b, 0, "creative break");
    assert!(gone.is_some_and(|f| f < 30), "{gone:?}");
    // Adventure, a pickaxe: the block stays, its hit effect plays.
    let pick = g.tool_for(stone);
    let (b, hits, _) = break_with(g, false, Some(&pick), stone, 2.0);
    assert_eq!(b, stone, "adventure keeps the block for the server");
    assert!(hits >= 1, "hit effects with {pick}");
    // Adventure, a sword: nothing.
    let sword = g.sword();
    let (b, hits, _) = break_with(g, false, Some(&sword), stone, 2.0);
    assert_eq!((b, hits), (stone, 0), "{sword} does nothing");
    // Adventure, empty hand on a soft block: gone at once, no hit effect.
    // (Crops, which are harvested, are left out: their primary chain
    // strikes nothing on the client.)
    let soft = g
        .types()
        .into_iter()
        .find(|(_, b)| {
            b.gathering
                .as_ref()
                .is_some_and(|g| g.soft.is_some() && g.harvest.is_none())
                && b.draw_type != proto::DrawType::EMPTY
        })
        .map(|(i, _)| i)
        .expect("a soft block");
    let (b, hits, _) = break_with(g, false, None, soft, 2.0);
    assert_eq!((b, hits), (0, 0), "soft block {soft}");
}

// client-05, check 1: how far the player reaches.
#[test]
fn reach_is_five_in_adventure_and_ten_in_creative() {
    let Some(g) = game() else { return };
    let (mut p, _rx) = g.play();
    let stone = g.named(|n| n == "Rock_Stone");
    // A wall at z = -6 (its face at z = -5).
    let mut w = floor(stone, &[]);
    for x in -3..3 {
        for y in 1..5 {
            w.set_block(x, y, -6, stone);
        }
    }
    let mut c = Controls::new();
    p.placed = true;
    hold(&mut p, None);
    let mut hits = |p: &mut Play, creative: bool, eye_to_face: f64| {
        p.creative = creative;
        let eye_y = p.eye_of([0.5, 1.0, 0.5])[1];
        p.teleport([0.5, 1.0, -5.0 + eye_to_face], None, &mut c);
        c.yaw = 0.0;
        c.pitch = 0.0;
        let _ = eye_y;
        p.update(0.0, &mut c, &w, (1280.0, 720.0));
        p.target.is_some()
    };
    assert!(hits(&mut p, false, 4.9));
    assert!(!hits(&mut p, false, 5.1));
    assert!(hits(&mut p, true, 9.9));
    assert!(!hits(&mut p, true, 10.1));
}

// Players: the default pieces (no skin sent) are found, open and are
// coloured.
#[test]
fn a_player_without_a_skin_wears_the_default_pieces() {
    let Some(g) = game() else { return };
    let mut blocks = crate::blocks::Blocks::new(Some(g.pack()));
    let mut c = crate::skin::Cosmetics::default();
    let d = c.dress(&blocks, None);
    let body = d.body.clone().expect("a skin colour");
    assert_eq!(body.0, "Skin");
    assert!(d.parts.len() >= 4, "{:?}", d.parts);
    for p in &d.parts {
        let bytes = blocks
            .read(&p.model)
            .unwrap_or_else(|| panic!("{}", p.model));
        crate::rig::Rig::parse(&bytes).unwrap();
        let t = p.texture.as_deref().expect("a texture");
        let got = match &p.gradient {
            Some((set, id)) => blocks.tinted_texture(t, set, id),
            None => blocks.entity_texture(t),
        };
        assert!(got.is_some(), "{t}");
    }
    // A named piece with a colour.
    let skin = proto::PlayerSkin {
        haircut: Some("Morning.Brown".into()),
        ..Default::default()
    };
    let d = c.dress(&blocks, Some(&skin));
    let hair = d
        .parts
        .iter()
        .find(|p| p.model.contains("Morning"))
        .expect("the haircut");
    assert_eq!(hair.gradient, Some(("Hair".into(), "Brown".into())));
}

/// The chain syncs sent since the last look: one entry per packet.
fn sent_chains(
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>,
) -> Vec<proto::SyncInteractionChains> {
    let mut out = Vec::new();
    while let Ok(bytes) = rx.try_recv() {
        let mut d = aerie_protocol::frame::FrameDecoder::new(true);
        d.push(&bytes);
        while let Ok(Some(f)) = d.next() {
            if f.id == 290 {
                out.push(
                    proto::SyncInteractionChains::decode(&f.payload, 0)
                        .unwrap()
                        .0,
                );
            }
        }
    }
    out
}

// client-09 (issue #191): Use on a berry bush with an empty hand starts a
// Use chain (type 6) of the unarmed Use root, numbered from 1, the
// bush's cell as its block, one packet per tick.
#[test]
fn use_on_a_berry_bush_starts_the_empty_hands_use_chain() {
    let Some(g) = game() else { return };
    let (mut p, mut rx) = g.play();
    let stone = g.named(|n| n == "Rock_Stone");
    let bush = g.named(|n| n == "*Plant_Crop_Berry_Block_State_Definitions_StageFinal");
    let cell = [0, 1, 2];
    let w = floor(stone, &[(cell, bush)]);
    let mut c = Controls::new();
    hold(&mut p, None);
    aim_at(&mut p, &mut c, &w, cell);
    ready(&mut p);
    let unarmed = p
        .actor
        .root_for(proto::InteractionType::USE, None, None)
        .expect("an unarmed Use root");
    sent_chains(&mut rx);
    c.intent.use_block = true;
    p.update(1.0 / 60.0, &mut c, &w, (1280.0, 720.0));
    let sent = sent_chains(&mut rx);
    assert_eq!(sent.len(), 1, "one packet in the tick");
    let first = &sent[0].updates[0];
    assert_eq!(first.interaction_type, proto::InteractionType::USE);
    assert_eq!(first.chain_id, 1);
    assert!(first.initial);
    let at = first.data.as_ref().and_then(|d| d.block_position.as_ref());
    assert_eq!(at.map(|b| [b.x, b.y, b.z]), Some(cell));
    let root = first
        .interaction_data
        .iter()
        .flatten()
        .flatten()
        .next()
        .map(|d| d.root_interaction);
    assert_eq!(root, Some(unarmed));
}

// client-09: the root lookup order. The entity's own map wins, then
// overrideAll stops, then the held item (no fall back to the empty hand),
// then the empty hand.
#[test]
fn the_root_comes_from_the_entity_then_the_item_then_the_hand() {
    let Some(g) = game() else { return };
    let (mut p, _rx) = g.play();
    ready(&mut p);
    let a = &p.actor;
    let use_ = proto::InteractionType::USE;
    let unarmed = a.root_for(use_, None, None).expect("unarmed Use");
    // An item with no Use of its own: no root, not the empty hand's.
    let book_items = g.items();
    let plain = book_items
        .iter()
        .map(|(n, _)| n.as_str())
        .find(|n| a.root_for(use_, Some(n), None).is_none())
        .expect("an item without Use");
    assert_eq!(a.root_for(use_, Some(plain), None), None);
    // The entity's map comes first, for any item.
    let own = super::act::OwnInteractions {
        map: vec![(use_, 4242)],
        override_all: false,
    };
    assert_eq!(a.root_for(use_, Some(plain), Some(&own)), Some(4242));
    // No entry for the type: on to the item or the hand...
    let other = super::act::OwnInteractions {
        map: vec![(proto::InteractionType::PICK, 7)],
        override_all: false,
    };
    assert_eq!(a.root_for(use_, None, Some(&other)), Some(unarmed));
    // ...unless overrideAll.
    let all = super::act::OwnInteractions {
        override_all: true,
        ..other
    };
    assert_eq!(a.root_for(use_, None, Some(&all)), None);
}

// client-09: a held break button retriggers once the chain ended; a new
// press is needed after the item changed.
#[test]
fn holding_break_retriggers_until_the_item_changes() {
    let Some(g) = game() else { return };
    let (mut p, mut rx) = g.play();
    let stone = g.named(|n| n == "Rock_Stone");
    let cell = [0, 0, 2];
    let w = floor(stone, &[]);
    let mut c = Controls::new();
    let pick = g.item(|i| i.id.as_deref().is_some_and(|n| n.contains("Pickaxe")));
    hold(&mut p, Some(&pick));
    aim_at(&mut p, &mut c, &w, cell);
    ready(&mut p);
    sent_chains(&mut rx);
    c.intent.breaking = true;
    let mut ids = std::collections::BTreeSet::new();
    for _ in 0..240 {
        p.update(1.0 / 60.0, &mut c, &w, (1280.0, 720.0));
        for m in sent_chains(&mut rx) {
            ids.extend(m.updates.iter().map(|u| u.chain_id));
        }
    }
    assert!(ids.len() >= 2, "held: chain after chain, {ids:?}");
    // Another item while still holding: nothing new starts.
    let last = *ids.last().unwrap();
    hold(&mut p, None);
    for _ in 0..240 {
        p.update(1.0 / 60.0, &mut c, &w, (1280.0, 720.0));
        for m in sent_chains(&mut rx) {
            assert!(m.updates.iter().all(|u| u.chain_id <= last), "a new chain");
        }
    }
    assert!(
        p.interaction
            .type_state(InteractionType::Primary)
            .need_new_click
    );
}

// A door three blocks away, aimed at its middle, is the target.
#[test]
fn a_door_three_blocks_away_is_aimed_at() {
    let Some(g) = game() else { return };
    let (mut p, _rx) = g.play();
    let stone = g.named(|n| n == "Rock_Stone");
    let door = g.named(|n| n == "Furniture_Ancient_Door");
    let cell = [0, 1, -3];
    let w = floor(stone, &[(cell, door)]);
    let mut c = Controls::new();
    p.placed = true;
    p.body.feet = [0.5, 1.0, 0.5];
    p.prev_feet = p.body.feet;
    c.yaw = 0.0;
    c.pitch = -0.35;
    p.update(0.0, &mut c, &w, (1280.0, 720.0));
    assert_eq!(p.target.map(|t| t.cell), Some(cell));
}

// Faces drawn one-sided (closed boxes) wind toward where they face, so
// back-face culling keeps them; a face winding the other way vanishes
// when seen from the front.
#[test]
fn closed_model_faces_wind_outward() {
    let Some(g) = game() else { return };
    let blocks = crate::blocks::Blocks::new(Some(g.pack()));
    let mut bad = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (_, b) in g.types() {
        let Some(m) = b.model.clone() else { continue };
        if !seen.insert(m.clone()) {
            continue;
        }
        let Some(bytes) = blocks.read(&m) else {
            continue;
        };
        let Ok(shape) = crate::model::parse(&bytes) else {
            continue;
        };
        for q in shape.quads.iter().filter(|q| q.closed) {
            let n = (q.pos[1] - q.pos[0]).cross(q.pos[3] - q.pos[0]);
            if n.dot(q.normal) <= 0.0 {
                bad.push(m.clone());
                break;
            }
        }
    }
    assert!(
        bad.is_empty(),
        "{} models: {:?}",
        bad.len(),
        &bad[..bad.len().min(20)]
    );
}

// Spec client-03's "small things drawn only near" are grass, flowers and
// pebbles; a pot turned at random is furniture and is drawn as far as the
// world (it lost its body at a distance).
#[test]
fn pots_turned_at_random_are_not_small_details() {
    let Some(g) = game() else { return };
    let blocks = crate::blocks::Blocks::new(Some(g.pack()));
    let types = g.types();
    let small = |name: &str| {
        let (_, b) = types
            .iter()
            .find(|(_, b)| b.name.as_deref() == Some(name))
            .unwrap_or_else(|| panic!("{name}"));
        let path = b.model.clone().expect("a model");
        let shape = crate::model::parse(&blocks.read(&path).expect("read")).expect("parse");
        let look = crate::blocks::ModelLook {
            shape: std::sync::Arc::new(shape),
            textures: Vec::new(),
            scale: if b.model_scale > 0.0 {
                b.model_scale
            } else {
                1.0
            },
            random: b.random_rotation,
            tint: [255; 3],
            opaque: std::sync::Arc::new(Vec::new()),
        };
        crate::mesh::small(&look)
    };
    for pot in [
        "Furniture_Village_Pot",
        "Furniture_Goblin_Pot_Loot",
        "Furniture_Human_Ruins_Pot",
        "Furniture_Jungle_Pot",
    ] {
        assert!(!small(pot), "{pot}");
    }
    for little in [
        "Plant_Grass_Lush_Short",
        "Rubble_Stone",
        "Deco_Pot_Clay_Broken",
    ] {
        assert!(small(little), "{little}");
    }
}

// client-04 with client-09: the empty hand's Use root ends in a harvest
// step. Tall grass is not harvested (only gathered soft), so Use on it
// shows nothing gone: the grass, a pot or rubble no longer vanish for the
// second and a half until the server's silence puts them back.
#[test]
fn use_on_grass_with_an_empty_hand_predicts_no_break() {
    let Some(g) = game() else { return };
    let (mut p, _rx) = g.play();
    let stone = g.named(|n| n == "Rock_Stone");
    let grass = g.named(|n| n == "Plant_Grass_Lush_Tall");
    let cell = [0, 1, 2];
    let w = floor(stone, &[(cell, grass)]);
    let mut c = Controls::new();
    p.creative = false;
    hold(&mut p, None);
    aim_at(&mut p, &mut c, &w, cell);
    ready(&mut p);
    c.intent.use_block = true;
    for _ in 0..60 {
        p.update(1.0 / 60.0, &mut c, &w, (1280.0, 720.0));
        c.intent.use_block = false;
        assert!(p.predict.out.is_empty(), "{:?}", p.predict.out);
    }
}

// First person plays the animation the running step names (its effects'
// itemAnimationId), as the official client picks it: mining stone with a
// pickaxe names one while the chain runs.
#[test]
fn a_running_chain_names_its_first_person_animation() {
    let Some(g) = game() else { return };
    let (mut p, _rx) = g.play();
    ready(&mut p);
    let stone = g.named(|n| n == "Rock_Stone");
    let cell = [0, 1, 2];
    let w = floor(stone, &[(cell, stone)]);
    let mut c = Controls::new();
    p.creative = false;
    let pick = g.tool_for(stone);
    hold(&mut p, Some(&pick));
    aim_at(&mut p, &mut c, &w, cell);
    c.intent.breaking = true;
    let mut named = Vec::new();
    for _ in 0..60 {
        p.update(1.0 / 60.0, &mut c, &w, (1280.0, 720.0));
        if let Some(a) = p
            .running_effects()
            .and_then(|fx| fx.item_animation_id.clone())
        {
            named.push(a);
        }
    }
    assert!(!named.is_empty(), "no step named an animation");
}

// client-05, check 6 and client-09's chain data: an entity between the
// eye and the block aimed at is the target (no outline on the block), and
// a primary chain names it with where the ray met it; one behind the
// block is not.
#[test]
fn an_entity_in_front_of_the_block_is_the_target() {
    let Some(g) = game() else { return };
    let (mut p, mut rx) = g.play();
    ready(&mut p);
    let stone = g.named(|n| n == "Rock_Stone");
    let cell = [0, 1, -4];
    let w = floor(stone, &[(cell, stone)]);
    let mut c = Controls::new();
    hold(&mut p, None);
    aim_at(&mut p, &mut c, &w, cell);
    // A creature two blocks in front, astride the line of sight.
    p.entity_boxes = vec![(42, [0.1, 1.0, -2.3, 0.9, 2.0, -1.7])];
    p.update(0.0, &mut c, &w, (1280.0, 720.0));
    let (id, at, _) = p.target_entity.expect("the entity is aimed at");
    assert_eq!(id, 42);
    assert!((at[2] + 1.7).abs() < 1e-3, "met on its near side: {at:?}");
    assert!(p.target.is_none(), "the block behind it is not the target");
    sent_chains(&mut rx);
    c.intent.break_pressed = true;
    c.intent.breaking = true;
    p.update(1.0 / 60.0, &mut c, &w, (1280.0, 720.0));
    let sent = sent_chains(&mut rx);
    let data = sent
        .iter()
        .flat_map(|s| &s.updates)
        .find_map(|u| u.data.clone())
        .expect("a primary chain");
    assert_eq!(data.entity_id, 42);
    assert!(data.hit_location.is_some());
    // Behind the block: the block again.
    p.entity_boxes = vec![(42, [0.1, 1.0, -6.3, 0.9, 2.0, -5.7])];
    c.intent.breaking = false;
    p.update(0.0, &mut c, &w, (1280.0, 720.0));
    assert!(p.target_entity.is_none());
    assert_eq!(p.target.map(|t| t.cell), Some(cell));
}

/// The chains sent over `ticks` ticks of standing still, by type.
fn chain_types(
    p: &mut Play,
    c: &mut Controls,
    w: &World,
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>,
    ticks: usize,
) -> Vec<i32> {
    let mut out = Vec::new();
    for _ in 0..ticks {
        p.update(1.0 / 60.0, c, w, (1280.0, 720.0));
        for s in sent_chains(rx) {
            out.extend(
                s.updates
                    .iter()
                    .filter(|u| u.initial)
                    .map(|u| u.interaction_type.0),
            );
        }
    }
    out
}

// client-09: Q starts the held weapon's first ability (Ability1, type 2).
#[test]
fn the_ability_key_starts_the_weapons_first_ability() {
    let Some(g) = game() else { return };
    let (mut p, mut rx) = g.play();
    ready(&mut p);
    let stone = g.named(|n| n == "Rock_Stone");
    let w = floor(stone, &[]);
    let mut c = Controls::new();
    p.placed = true;
    p.teleport([0.5, 1.0, 0.5], None, &mut c);
    hold(&mut p, Some("Weapon_Staff_Crystal_Flame"));
    chain_types(&mut p, &mut c, &w, &mut rx, 2);
    c.intent.ability1 = true;
    let sent = chain_types(&mut p, &mut c, &w, &mut rx, 3);
    assert!(sent.contains(&2), "{sent:?}");
}

// client-09: the passive types need no button. A held item with a Held
// root starts it on its own (type 21); a plain one starts nothing.
#[test]
fn a_held_item_with_a_held_root_starts_it_without_a_button() {
    let Some(g) = game() else { return };
    let (mut p, mut rx) = g.play();
    ready(&mut p);
    let stone = g.named(|n| n == "Rock_Stone");
    let w = floor(stone, &[]);
    let mut c = Controls::new();
    p.placed = true;
    p.teleport([0.5, 1.0, 0.5], None, &mut c);
    hold(&mut p, Some("Weapon_Staff_Crystal_Flame"));
    let plain = chain_types(&mut p, &mut c, &w, &mut rx, 5);
    assert!(plain.is_empty(), "{plain:?}");
    hold(&mut p, Some("Weapon_Bomb_Continuous"));
    let sent = chain_types(&mut p, &mut c, &w, &mut rx, 5);
    assert!(sent.contains(&21), "{sent:?}");
}

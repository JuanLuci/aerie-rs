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
use crate::world::{Section, World};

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
    p.body.feet = [0.5, 1.0, 0.5];
    let eye = p.eye_of(p.body.feet);
    let to = Vec3::new(
        cell[0] as f32 + 0.5,
        cell[1] as f32 + 0.5,
        cell[2] as f32 + 0.5,
    ) - Vec3::new(eye[0] as f32, eye[1] as f32, eye[2] as f32);
    c.yaw = (-to.x).atan2(-to.z);
    c.pitch = (to.y / to.length()).asin();
    p.update(0.0, c, w, (1280.0, 720.0));
    assert_eq!(p.target.map(|t| t.cell), Some(cell), "aimed at");
}

#[test]
fn the_outline_is_the_hitbox_of_every_block_type() {
    let Some(g) = game() else { return };
    let (p, _rx) = g.play();
    let raw: proto::UpdateBlockHitboxes = g.get(41);
    let boxes = |i: i32| -> Vec<[f32; 6]> {
        raw.block_base_hitboxes
            .iter()
            .flatten()
            .find(|(k, _)| *k == i)
            .map(|(_, hs)| {
                hs.iter()
                    .map(|h| [h.min_x, h.min_y, h.min_z, h.max_x, h.max_y, h.max_z])
                    .collect()
            })
            .filter(|v: &Vec<_>| !v.is_empty())
            .unwrap_or_else(|| vec![[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]])
    };
    let mut checked = 0;
    for (id, b) in g.types() {
        let want_index = if b.interaction_hitbox >= 0 {
            b.interaction_hitbox
        } else {
            b.hitbox
        };
        let want = boxes(want_index);
        let got = p.shapes.boxes(id, 0);
        assert_eq!(got.len(), want.len(), "{:?}", b.name);
        for (a, w) in got.iter().zip(&want) {
            for k in 0..6 {
                assert!((a[k] - w[k]).abs() < 1e-4, "{:?}: {a:?} != {w:?}", b.name);
            }
        }
        // Twelve edges a box, each on the box's corners.
        let strips = outline::strips(&got, Vec3::new(3.0, 3.0, 3.0), 2.0, 720.0, 1.2);
        assert_eq!(strips.len(), got.len() * 48);
        checked += 1;
    }
    assert!(checked > 100, "{checked} block types");
}

/// What the particles of one effect look like after a moment.
struct Look {
    count: usize,
    size: f32,
    color: [f32; 3],
}

fn spawned(g: &Game, block: u16, f: impl FnOnce(&mut Particles) -> bool) -> Look {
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
    let mut blocks = crate::blocks::Blocks::new(Some(g.pack()));
    blocks.update(&types);
    blocks.load(&[block]);
    if let Some(d) = blocks.dust(block) {
        fx.dust.insert(block, d);
    }
    let eye = Vec3::new(0.0, 0.0, 3.0);
    fx.update(0.0, eye, &|_, _, _| false);
    assert!(f(&mut fx), "the effect started");
    let mut most = Look {
        count: 0,
        size: 0.0,
        color: [0.0; 3],
    };
    for _ in 0..30 {
        fx.update(1.0 / 60.0, eye, &|_, _, _| false);
        fx.build(eye);
        let n = fx.instances.len();
        if n >= most.count && n > 0 {
            let inv = 1.0 / n as f32;
            most = Look {
                count: n,
                size: fx
                    .instances
                    .iter()
                    .map(|i| i.size_mode[0].max(i.size_mode[1]))
                    .sum::<f32>()
                    * inv,
                color: std::array::from_fn(|c| {
                    fx.instances
                        .iter()
                        .map(|i| i.color[c] as f32 / 255.0)
                        .sum::<f32>()
                        * inv
                }),
            };
        }
    }
    most
}

#[test]
fn grass_chips_are_tinted_and_a_blow_is_not_the_break() {
    let Some(g) = game() else { return };
    let grass = g.named(|n| n == "Soil_Grass");
    let hit = spawned(g, grass, |fx| fx.block_hit(grass, Vec3::ZERO));
    let brk = spawned(g, grass, |fx| {
        fx.block_event(grass, event::BREAK, Vec3::ZERO)
    });
    eprintln!(
        "grass: blow {} chips of {:.3} {:?}, break {} of {:.3}",
        hit.count, hit.size, hit.color, brk.count, brk.size
    );
    // Tinted: green, not white.
    for c in [hit.color, brk.color] {
        assert!(c[1] > c[0] && c[1] > c[2], "not green: {c:?}");
        assert!(c.iter().any(|v| *v < 0.8), "white: {c:?}");
    }
    // A blow: a few small chips, not the break's burst.
    assert!(hit.count * 4 <= brk.count, "{} vs {}", hit.count, brk.count);
    assert!(hit.size < brk.size * 0.8, "{} vs {}", hit.size, brk.size);
}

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

#[test]
fn a_finishing_blow_breaks_the_block_in_the_same_frame() {
    let Some(g) = game() else { return };
    let (mut p, _rx) = g.play();
    ready(&mut p);
    let stone = g.named(|n| n == "Rock_Stone");
    let grass = g.named(|n| n == "Soil_Grass");
    let cell = [0, 1, 2];
    let mut w = floor(stone, &[(cell, grass)]);
    let mut c = Controls::new();
    aim_at(&mut p, &mut c, &w, cell);
    c.intent.breaking = true;
    // The server takes a third off a blow: told after the first one, the
    // client knows which blow finishes the block.
    let mut health = 1.0f32;
    let mut told = false;
    for frame in 0..1200 {
        p.update(1.0 / 60.0, &mut c, &w, (1280.0, 720.0));
        if !p.predict.out.is_empty() {
            // Shown at once: the same frame, no word from the server.
            for ch in p.predict.out.drain(..) {
                w.set_cell(ch.at[0], ch.at[1], ch.at[2], ch.to.0, ch.to.1, ch.to.2);
            }
            assert_eq!(w.block(cell[0], cell[1], cell[2]), Some(0));
            assert!(health <= 0.34, "broken too soon at {health}");
            return;
        }
        if !p.fx.is_empty() {
            p.fx.clear();
            if !told || health > 0.34 {
                health -= 1.0 / 3.0;
                told = true;
                let m = proto::UpdateBlockDamage {
                    block_position: Some(proto::BlockPosition {
                        x: cell[0],
                        y: cell[1],
                        z: cell[2],
                    }),
                    damage: health,
                    delta: -1.0 / 3.0,
                };
                let mut b = Vec::new();
                m.encode(&mut b).unwrap();
                p.packet(144, &b);
            }
        }
        assert!(frame < 1199, "never broke (health {health})");
    }
}

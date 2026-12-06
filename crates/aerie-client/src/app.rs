//! The client's main loop: the window (and its comings and goings on
//! Android), what the connection says, the meshes, and the frame.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

use aerie_assets::pack::Pack;
use anyhow::{Context, Result, anyhow};
use winit::{
    application::ApplicationHandler,
    event::{DeviceEvent, ElementState, MouseButton, MouseScrollDelta, TouchPhase, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    keyboard::{Key, KeyCode, NamedKey, PhysicalKey},
    window::{CursorGrabMode, Window, WindowId},
};

use crate::blocks::Blocks;
use crate::config::{Config, default_data_dir};
use crate::device;
use crate::fluids::{Envs, FluidTable, Fluids};
use crate::gfx::{Gfx, Renderer, render_to_pixels};
use crate::input::{Controls, TOUCH_FILE};
use crate::menu::{Action, Dest, Menu, Screen, with_port};
use crate::mesh::{Mesh, Snapshot};
use crate::meshjobs::MeshJobs;
use crate::net::{self, Event, Pose};
use crate::platform;
use crate::play::Play;
use crate::setup::{self, Setup};
use crate::touch::{ButtonArt, Settings, bedrock};
use crate::world::{Dirty, Section, World, with_neighbours};

/// The camera is this far above the position the server gives (feet).
const EYE_HEIGHT: f64 = crate::play::EYE_HEIGHT;

/// Everything the client knows, apart from the GPU.
pub struct Session {
    pub world: World,
    pub blocks: Blocks,
    dirty: Dirty,
    /// Meshing on the worker pool.
    jobs: MeshJobs,
    /// `blocks.info` as the workers read it, made again when it changes.
    info: Arc<HashMap<u16, crate::blocks::BlockInfo>>,
    /// The fluid types, their effects and the water tints (shared with the
    /// workers; copied on change).
    pub fluids: Arc<FluidTable>,
    /// The newest request for each section's mesh, to drop answers to old ones.
    wanted: HashMap<(i32, i32, i32), u64>,
    next_gen: u64,
    pub controls: Controls,
    rx: mpsc::Receiver<Event>,
    pose: Arc<Mutex<Pose>>,
    /// Meshes built and not yet given to the renderer (`None`: remove).
    pub ready: Vec<((i32, i32, i32), Option<Mesh>)>,
    /// Each meshed section's light at half resolution (entities take the
    /// light they stand in from it).
    light: HashMap<(i32, i32, i32), Arc<crate::mesh::Coarse>>,
    pub atlas_changed: bool,
    /// The size of the picture last drawn, in pixels.
    view_px: (f32, f32),
    pub joined: bool,
    pub closed: Option<String>,
    pub chunks: usize,
    pub last_chunk: Instant,
    /// The action first person shows (a swing, a placement), and the
    /// bindings as last seen, to catch presses.
    fp: FpAction,
    /// The weather's particles running now, and where they were last put.
    weather_fx: Option<(String, glam::Vec3)>,
    follow_spawn: bool,
    /// The player in the world: body, items, actions, HUD.
    pub play: Play,
    /// Walking and acting (off: the free camera of the screenshots).
    pub playing: bool,
    /// The particle effects in the world.
    pub particles: crate::particles::Particles,
    /// The effects placed blocks run (torch flames).
    pub block_fx: crate::blockfx::BlockFxs,
    /// The effects of blocks held (a torch's flame in a hand).
    pub held_fx: crate::blockfx::HeldFxs,
    pub audio: crate::audio::Audio,
    pub entities: crate::entities::Entities,
    /// The third-person camera's distance behind the shoulder (eased out)
    /// and when it was last worked out.
    cam_back: std::cell::Cell<(f32, Option<Instant>)>,
    /// `AERIE_UPLOAD_PROF`: the time each part of `upload` took, summed.
    prof: ProfSums,
}

impl Session {
    pub fn start(cfg: &Config, assets: Option<Pack>) -> Result<Self> {
        let server = std::net::ToSocketAddrs::to_socket_addrs(cfg.server.as_str())
            .with_context(|| format!("the server address {}", cfg.server))?
            .next()
            .ok_or_else(|| anyhow!("no address for {}", cfg.server))?;
        let mut controls = Controls::new();
        // The touch settings and the button art (icons from Assets.zip, read
        // before the blocks take the pack).
        controls.setup_touch(&data_dir(cfg), assets.as_ref());
        if let Some((p, yaw, pitch)) = cfg.at {
            controls.pos = p;
            controls.yaw = yaw;
            controls.pitch = pitch;
            controls.moved = true;
        }
        let feet = [
            controls.pos[0],
            controls.pos[1] - EYE_HEIGHT,
            controls.pos[2],
        ];
        let pose = Arc::new(Mutex::new(Pose {
            pos: feet,
            yaw: controls.yaw,
            pitch: controls.pitch,
            ..Pose::default()
        }));
        // The signed-in account's name and id, so that the server knows the
        // player again (what they carry, where they were).
        let profile = std::fs::read(crate::setup::account_file(&data_dir(cfg)))
            .ok()
            .and_then(|b| serde_json::from_slice::<aerie_auth::account::Saved>(&b).ok())
            .map(|s| s.profile);
        let profile_name = profile
            .as_ref()
            .map_or_else(|| cfg.name.clone(), |p| p.username.clone());
        let (rx, out) = net::start(
            net::Options {
                server,
                name: profile
                    .as_ref()
                    .map_or_else(|| cfg.name.clone(), |p| p.username.clone()),
                uuid: cfg.uuid.or(profile.map(|p| p.uuid)),
                view_radius: cfg.view,
            },
            pose.clone(),
        );
        // Item icons come from the game files too (a handle of their own).
        let icons = assets
            .as_ref()
            .and_then(|_| open_assets(cfg, &data_dir(cfg)));
        // And the interface documents (a third handle).
        let ui_pack = assets
            .as_ref()
            .and_then(|_| open_assets(cfg, &data_dir(cfg)));
        // And the particle textures (a fourth).
        let fx_pack = assets
            .as_ref()
            .and_then(|_| open_assets(cfg, &data_dir(cfg)));
        // And the sounds (a fifth, read on the sound thread).
        let sound_pack = assets
            .as_ref()
            .and_then(|_| open_assets(cfg, &data_dir(cfg)));
        let mut play = Play::new(out, icons, ui_pack, feet);
        // The official client's interface, when the setup kept it (or
        // AERIE_CLIENT_DATA names one): its documents under `@client/`.
        let client = crate::setup::client_data(&data_dir(cfg));
        if let Some(c) = &client {
            log::info!("the official interface from {}", c.display());
        }
        play.ui =
            std::mem::replace(&mut play.ui, crate::uidoc::Library::new(None)).with_client(client);
        play.name = profile_name.clone();
        // `--at`: the body starts there, before the server says anything.
        play.placed = cfg.at.is_some();
        Ok(Self {
            world: World::default(),
            blocks: Blocks::new(assets),
            dirty: Dirty::default(),
            jobs: MeshJobs::new(),
            info: Arc::default(),
            fluids: Arc::default(),
            wanted: HashMap::new(),
            next_gen: 0,
            view_px: (1280.0, 720.0),
            follow_spawn: cfg.at.is_none(),
            controls,
            rx,
            pose,
            ready: Vec::new(),
            light: HashMap::new(),
            atlas_changed: false,
            joined: false,
            closed: None,
            chunks: 0,
            last_chunk: Instant::now(),
            fp: FpAction::default(),
            weather_fx: None,
            play,
            playing: cfg.shot.is_none() || !cfg.steps.is_empty(),
            particles: crate::particles::Particles::new(fx_pack),
            block_fx: Default::default(),
            held_fx: Default::default(),
            audio: crate::audio::Audio::new(sound_pack),
            entities: crate::entities::Entities::named(profile_name.clone()),
            cam_back: std::cell::Cell::new((0.0, None)),
            prof: ProfSums::default(),
        })
    }

    /// Takes in what the connection has said.
    pub fn pump(&mut self) {
        while let Ok(e) = self.rx.try_recv() {
            match e {
                Event::BlockTypes(b) => {
                    self.particles.lib.update_blocks(&b);
                    self.blocks.update(&b);
                    self.atlas_changed |= self.blocks.build_atlas();
                    self.info = Arc::new(self.blocks.info.clone());
                    let keys: Vec<_> = self.world.sections.keys().copied().collect();
                    for k in keys {
                        self.dirty.add(k);
                    }
                }
                Event::Chunk(c) => match Section::decode(c.data.as_ref().map(|d| as_bytes(d))) {
                    Ok(mut s) => {
                        let k = (c.x, c.y, c.z);
                        // A section sent again keeps its fluids until new ones come.
                        if let Some(old) = self.world.sections.remove(&k) {
                            s.fluids = old.fluids;
                            s.envs = old.envs;
                        }
                        self.world.sections.insert(k, s);
                        for n in with_neighbours(k) {
                            if self.world.sections.contains_key(&n) {
                                self.dirty.add(n);
                            }
                        }
                        self.chunks += 1;
                        self.last_chunk = Instant::now();
                    }
                    Err(e) => log::warn!("section {},{},{}: {e}", c.x, c.y, c.z),
                },
                Event::UnloadColumn { x, z } => {
                    self.world.tints.remove(&(x, z));
                    let gone = self.world.remove_where(|k| k.0 == x && k.2 == z);
                    self.forget(gone);
                }
                Event::UnloadSection { x, y, z } => {
                    let gone = self.world.remove_where(|k| *k == (x, y, z));
                    self.forget(gone);
                }
                Event::Column { x, z, tints } => {
                    self.world.tints.insert((x, z), Arc::new(tints));
                    // Sections already here take the column's colours.
                    let here: Vec<_> = self
                        .world
                        .sections
                        .keys()
                        .filter(|k| k.0 == x && k.2 == z)
                        .copied()
                        .collect();
                    for k in here {
                        self.dirty.add(k);
                    }
                }
                Event::Unload { sections, columns } => {
                    for c in &columns {
                        self.world.tints.remove(c);
                    }
                    let sections: std::collections::HashSet<_> = sections.into_iter().collect();
                    let columns: std::collections::HashSet<_> = columns.into_iter().collect();
                    let gone = self
                        .world
                        .remove_where(|k| sections.contains(k) || columns.contains(&(k.0, k.2)));
                    log::debug!("unloaded {} sections", gone.len());
                    self.drop_far(gone);
                }
                Event::Clear => {
                    self.world.tints.clear();
                    self.entities.clear();
                    let gone = self.world.remove_where(|_| true);
                    self.forget(gone);
                }
                Event::SetBlock(b) => {
                    log::debug!("block {},{},{} is now {}", b.x, b.y, b.z, b.block_id);
                    self.play.predict.server_set([b.x, b.y, b.z]);
                    let (filler, rot) = (b.filler as u16 & 0x7fff, b.rotation as u16 & 63);
                    if let Some(k) =
                        self.world
                            .set_cell(b.x, b.y, b.z, b.block_id as u16, filler, rot)
                    {
                        for n in with_neighbours(k) {
                            self.dirty.add(n);
                        }
                    }
                }
                Event::SetBlocks(b) => {
                    for c in &b.cmds {
                        let i = c.index as u16 as i32;
                        let (x, z, y) = (i & 31, (i >> 5) & 31, i >> 10);
                        let at = (b.x * 32 + x, b.y * 32 + y, b.z * 32 + z);
                        let (filler, rot) = (c.filler as u16 & 0x7fff, c.rotation as u16 & 63);
                        self.play.predict.server_set([at.0, at.1, at.2]);
                        if let Some(k) =
                            self.world
                                .set_cell(at.0, at.1, at.2, c.block_id as u16, filler, rot)
                        {
                            for n in with_neighbours(k) {
                                self.dirty.add(n);
                            }
                        }
                    }
                }
                Event::FluidTypes(u) => {
                    let t = Arc::make_mut(&mut self.fluids);
                    t.update(&u);
                    if self.blocks.fluid_textures(t) {
                        self.atlas_changed |= self.blocks.build_atlas();
                    }
                    self.redraw_fluids();
                }
                Event::FluidEffects(u) => Arc::make_mut(&mut self.fluids).update_fx(&u),
                Event::EnvTypes(u) => {
                    Arc::make_mut(&mut self.fluids).update_environments(&u);
                    self.redraw_fluids();
                }
                Event::Fluids(c) => {
                    let k = (c.x, c.y, c.z);
                    let data = c.data.as_ref().map_or(&[][..], |d| as_bytes(d));
                    match Fluids::decode(if data.is_empty() { &[0, 0] } else { data }) {
                        Ok(f) => {
                            if let Some(s) = self.world.sections.get_mut(&k) {
                                let had = s.fluids.is_some();
                                s.fluids = f.map(Arc::new);
                                if had || s.fluids.is_some() {
                                    for n in with_neighbours(k) {
                                        if self.world.sections.contains_key(&n) {
                                            self.dirty.add(n);
                                        }
                                    }
                                }
                            }
                        }
                        Err(e) => log::warn!("fluids of {},{},{}: {e}", c.x, c.y, c.z),
                    }
                }
                Event::SectionEnvs(c) => {
                    let k = (c.x, c.y, c.z);
                    match Envs::decode(as_bytes(&c.environments)) {
                        Ok(e) => {
                            if let Some(s) = self.world.sections.get_mut(&k) {
                                s.envs = Some(Arc::new(e));
                                if s.fluids.is_some() {
                                    self.dirty.add(k);
                                }
                            }
                        }
                        Err(e) => log::warn!("environments of {},{},{}: {e}", c.x, c.y, c.z),
                    }
                }
                Event::SetFluid(f) => {
                    let level = f.fluid_level as u8 & 15;
                    if let Some(k) = self
                        .world
                        .set_fluid(f.x, f.y, f.z, f.fluid_id as u16, level)
                    {
                        for n in with_neighbours(k) {
                            self.dirty.add(n);
                        }
                    }
                }
                Event::SetFluids(b) => {
                    let mut changed = None;
                    for c in &b.cmds {
                        let (x, y, z) = crate::fluids::cell_of(c.index);
                        let at = (b.x * 32 + x, b.y * 32 + y, b.z * 32 + z);
                        let level = c.fluid_level as u8 & 15;
                        changed = changed.or(self.world.set_fluid(
                            at.0,
                            at.1,
                            at.2,
                            c.fluid_id as u16,
                            level,
                        ));
                    }
                    if let Some(k) = changed {
                        for n in with_neighbours(k) {
                            self.dirty.add(n);
                        }
                    }
                }
                Event::Teleport(p, look) => {
                    if self.playing && (self.follow_spawn || self.play.placed) {
                        log::info!(
                            "the server put the player at {:.1} {:.1} {:.1}",
                            p[0],
                            p[1],
                            p[2]
                        );
                        self.play.teleport(p, look, &mut self.controls);
                    } else if self.follow_spawn && !self.controls.moved {
                        self.controls.pos = [p[0], p[1] + EYE_HEIGHT, p[2]];
                    }
                }
                Event::Fx(crate::particles::Incoming::SpawnBlock(m)) => {
                    // A block's effect (a break, a placement): its colour
                    // from the block and the biome where it is.
                    let at = m.position.as_ref().map_or(glam::Vec3::ZERO, |p| {
                        glam::Vec3::new(p.x as f32, p.y as f32, p.z as f32)
                    });
                    let block = m.block_id as u16;
                    let tint = self.particle_tint(block, at);
                    self.particles
                        .block_event(block, m.particle_type.0 as usize, at, tint);
                }
                Event::Fx(m) => self.particles.packet(m),
                Event::Packet(id, p) if crate::audio::IDS.contains(&id) => {
                    let ents = &self.entities;
                    let at = |n: i32| ents.list.get(&n).map(|e| e.at);
                    self.audio.packet(id, &p, &at);
                }
                Event::Packet(id, p) => {
                    if id == 161 {
                        match <aerie_protocol::proto::EntityUpdates as aerie_protocol::wire::Wire>::decode(&p, 0) {
                            Ok((m, _)) => self.entities.update(&m),
                            Err(e) => log::warn!("entity updates ({} bytes): {e}", p.len()),
                        }
                    }
                    if id == 162
                        && let Ok((m, _)) = <aerie_protocol::proto::PlayAnimation as aerie_protocol::wire::Wire>::decode(&p, 0)
                    {
                        self.entities.play_animation(&m);
                    }
                    self.play.packet(id, &p);
                    self.entities.own = self.play.network_id();
                }
                Event::Joined => self.joined = true,
                Event::Closed(why) => self.closed = Some(why),
            }
        }
    }

    /// Every section with fluids, and those next to one, needs a new mesh.
    fn redraw_fluids(&mut self) {
        let keys: Vec<_> = self
            .world
            .sections
            .iter()
            .filter(|(_, s)| s.fluids.is_some())
            .map(|(k, _)| *k)
            .collect();
        for k in keys {
            for n in with_neighbours(k) {
                if self.world.sections.contains_key(&n) {
                    self.dirty.add(n);
                }
            }
        }
    }

    /// The colour of the fluid the camera is in, if it is in one.
    pub fn underwater(&self) -> Option<crate::fluids::Under> {
        let e = self.controls.eye();
        let (x, y, z) = (e.x.floor() as i32, e.y.floor() as i32, e.z.floor() as i32);
        let (id, level) = self.world.fluid(x, y, z)?;
        let above = self
            .world
            .fluid(x, y + 1, z)
            .is_some_and(|(a, _)| self.fluids.kinds.get(&a).is_some_and(|f| f.drawn));
        let h = self.fluids.height(id, level, above);
        if e.y - y as f32 >= h {
            return None;
        }
        self.fluids.under(id, self.world.env(x, y, z))
    }

    /// Sections that left the view: their meshes and what is kept about
    /// them go. Their neighbours keep their meshes (the faces toward the
    /// edge of the view are not worth meshing again).
    fn drop_far(&mut self, gone: Vec<(i32, i32, i32)>) {
        let set: std::collections::HashSet<_> = gone.iter().copied().collect();
        for k in gone {
            self.wanted.remove(&k);
            self.ready.push((k, None));
        }
        let in_gone = |c: &[i32; 3]| {
            set.contains(&(
                c[0].div_euclid(32),
                c[1].div_euclid(32),
                c[2].div_euclid(32),
            ))
        };
        self.play.cracks.health.retain(|c, _| !in_gone(c));
    }

    fn forget(&mut self, gone: Vec<(i32, i32, i32)>) {
        for k in gone {
            self.wanted.remove(&k);
            self.ready.push((k, None));
            for n in with_neighbours(k) {
                if self.world.sections.contains_key(&n) {
                    self.dirty.add(n);
                }
            }
        }
    }

    /// Hands the nearest dirty sections to the workers (as many as they have
    /// room for) and takes what they finished. With a `budget` of a second or
    /// more it waits until nothing is left, for a screenshot.
    pub fn mesh_for(&mut self, budget: Duration) {
        let t = Instant::now();
        loop {
            self.collect();
            let mut room = self.jobs.room();
            let mut snaps = Vec::new();
            while room > 0 {
                let Some(k) = self.dirty.take_nearest(self.controls.pos) else {
                    break;
                };
                let Some(snap) = Snapshot::take(&self.world, k) else {
                    // Gone or air: nothing to show there.
                    self.wanted.remove(&k);
                    if self.world.sections.contains_key(&k) {
                        self.ready.push((k, None));
                    }
                    continue;
                };
                snaps.push((k, snap));
                room -= 1;
            }
            // Textures and models of blocks seen for the first time.
            let mut loaded = false;
            for (_, s) in &snaps {
                loaded |= self.blocks.load(s.ids());
            }
            if loaded {
                self.info = Arc::new(self.blocks.info.clone());
                self.atlas_changed = true;
            }
            for (k, snap) in snaps {
                self.next_gen += 1;
                self.wanted.insert(k, self.next_gen);
                let d = |s: i32, f: f64| (s as f64 * 32.0 + 16.0 - f).powi(2);
                let p = self.controls.pos;
                let dist = (d(k.0, p[0]) + d(k.1, p[1]) + d(k.2, p[2])) as i64;
                self.jobs
                    .submit(k, self.next_gen, dist, snap, &self.info, &self.fluids);
            }
            let waiting = !self.dirty.is_empty() || self.jobs.pending() > 0;
            if !waiting || budget < Duration::from_secs(1) || t.elapsed() >= budget {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Moves the finished meshes that are still wanted to `ready`.
    fn collect(&mut self) {
        for d in self.jobs.take_done() {
            if !d.failed && self.wanted.get(&d.key) == Some(&d.seq) {
                self.ready.push((d.key, d.mesh));
            }
        }
    }

    pub fn idle(&self) -> bool {
        self.dirty.is_empty() && self.jobs.pending() == 0
    }

    /// How far along `way` from `from` before a solid block, up to `far`
    /// (less a margin, so the camera's near plane does not cut into it).
    fn clear_reach(&self, from: glam::Vec3, way: glam::Vec3, far: f32) -> f32 {
        const STEP: f32 = 0.05;
        const MARGIN: f32 = 0.25;
        let mut d = 0.0;
        while d < far {
            let p = from + way * (d + STEP);
            let solid = self
                .world
                .block(p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32)
                .and_then(|b| self.blocks.info.get(&b))
                .is_some_and(|i| {
                    // Leaves and glass too: whole cubes the camera would sit in.
                    matches!(
                        i.kind,
                        crate::blocks::Kind::Solid | crate::blocks::Kind::Cutout
                    )
                });
            if solid {
                return (d - MARGIN).max(0.0);
            }
            d += STEP;
        }
        far
    }

    /// In third person, the point over the right shoulder the camera looks
    /// past (the aim's ray starts there, so it meets what the crosshair
    /// shows); none in first person.
    pub fn shoulder(&self) -> Option<glam::Vec3> {
        let c = &self.controls;
        if !c.third_person || !self.playing {
            return None;
        }
        let eye = c.eye();
        let dir = crate::gfx::look_dir(c.yaw, c.pitch);
        let right = dir.cross(glam::Vec3::Y).normalize_or_zero();
        Some(eye + right * self.clear_reach(eye, right, 0.7))
    }

    /// Where the camera is and where it looks: the eyes, or in third
    /// person behind them, drawn in short of the first solid block.
    pub fn camera(&self) -> (glam::Vec3, f32, f32) {
        let c = &self.controls;
        let Some(shoulder) = self.shoulder() else {
            if self.playing {
                return self.play.bob.apply(c.eye(), c.yaw, c.pitch);
            }
            return (c.eye(), c.yaw, c.pitch);
        };
        let dir = crate::gfx::look_dir(c.yaw, c.pitch);
        // In at once when something comes between (never through a wall),
        // back out smoothly when it is gone.
        let want = self.clear_reach(shoulder, -dir, 4.0);
        let (last, at) = self.cam_back.get();
        let now = Instant::now();
        let dt = at.map_or(1.0, |t| (now - t).as_secs_f32().min(0.25));
        let back = if want <= last {
            want
        } else {
            last + (want - last) * (1.0 - (-dt * 6.0).exp())
        };
        self.cam_back.set((back, Some(now)));
        (shoulder - dir * back, c.yaw, c.pitch)
    }

    /// Rocks the first-person camera by the view bobbing profile for how
    /// the player moves (spec client-13).
    fn bob_view(&mut self, dt: f32) {
        let i = &self.controls.intent;
        let s = self.play.states(i);
        let moving = aerie_game::anim::Moving {
            idle: s.idle,
            horizontal_idle: s.horizontal_idle,
            jumping: s.jumping,
            flying: s.flying,
            sprinting: s.sprinting,
            falling: s.falling,
            on_ground: s.on_ground,
            // No walk key: moving is running (`walking` in the states
            // only means "not sprinting").
            ..Default::default()
        };
        let on = !self.controls.third_person;
        self.play.bob.update(dt, &moving, false, on);
    }

    /// Tells the connection where the player is.
    pub fn publish_pose(&self) {
        let (pos, states) = if self.playing {
            (self.play.body.feet, self.play.states(&self.controls.intent))
        } else {
            let p = self.controls.pos;
            ([p[0], p[1] - EYE_HEIGHT, p[2]], Default::default())
        };
        *self.pose.lock().unwrap() = Pose {
            pos,
            yaw: self.controls.yaw,
            pitch: self.controls.pitch,
            states,
            by_game: self.playing && self.play.placed,
        };
    }

    /// One frame of play: the controls move the body, aim and act.
    pub fn step(&mut self, dt: f32, size: (f32, f32)) {
        if self.playing {
            self.play.entity_boxes = self.entities.boxes();
            self.controls.aim_from = self
                .shoulder()
                .map(|p| [p.x as f64, p.y as f64, p.z as f64]);
            self.play.update(dt, &mut self.controls, &self.world, size);
            self.bob_view(dt);
            // Breaks and placements shown before the server answers (or
            // put back when it refused them).
            for c in self.play.predict.out.drain(..) {
                let [x, y, z] = c.at;
                if let Some(k) = self.world.set_cell(x, y, z, c.to.0, c.to.1, c.to.2) {
                    for n in with_neighbours(k) {
                        self.dirty.add(n);
                    }
                }
            }
            // What the player did that shows: hits, steps, landings.
            use crate::particles::event::{HIT, RUN, SPRINT};
            let fx: Vec<_> = self.play.fx.drain(..).collect();
            for (block, ev, at) in fx {
                let tint = self.particle_tint(block, at);
                if ev == HIT {
                    self.particles.block_hit(block, at, tint);
                    continue;
                }
                // A set without a sprint effect may have one for running.
                if !self.particles.block_event(block, ev, at, tint) && ev == SPRINT {
                    self.particles.block_event(block, RUN, at, tint);
                }
            }
            // Blows the server reports (anyone's): their hit effect.
            let seen: Vec<_> = self.play.damage_hits.drain(..).collect();
            for [x, y, z] in seen {
                let Some(block) = self.world.block(x, y, z).filter(|b| *b != 0) else {
                    continue;
                };
                let at = glam::Vec3::new(x as f32 + 0.5, y as f32 + 0.5, z as f32 + 0.5);
                let tint = self.particle_tint(block, at);
                self.particles.block_hit_seen(block, at, tint);
            }
        }
        self.entities.tick(dt);
        self.audio.low_health(self.play.feedback.audio_cut_db);
        self.audio
            .update(dt, self.controls.eye(), self.controls.yaw);
        self.weather_particles();
        self.block_fx.update(
            dt,
            self.controls.eye(),
            &mut self.world,
            &self.blocks,
            &mut self.particles,
        );
        let (world, play) = (&self.world, &self.play);
        let solid = |x, y, z| play.is_solid(world, x, y, z);
        self.particles.update(dt, self.controls.eye(), &solid);
    }

    /// What is drawn over the world: the HUD under the touch controls.
    pub fn ui(&mut self, size: (f32, f32)) -> Vec<crate::gfx::UiVertex> {
        self.view_px = size;
        if crate::play::hud_hidden() {
            return Vec::new();
        }
        self.play.camera = Some(self.camera());
        // Damage numbers, rising over what was hit.
        let life = crate::entities::COMBAT_TEXT_SECONDS;
        self.play.combat_texts = self
            .entities
            .combat_texts
            .iter()
            // The own player's only in third person (over the camera else).
            .filter(|t| t.entity != self.entities.own || self.controls.third_person)
            .filter_map(|t| {
                let e = self.entities.list.get(&t.entity)?;
                let top = e.look.as_ref().map_or(1.0, |l| l.hitbox[4]);
                let k = t.age / life;
                // Up, and away from where the hit came from.
                let away = (t.angle.to_radians() + e.yaw).sin_cos();
                let side = glam::Vec3::new(away.0, 0.0, away.1) * 0.4 * k;
                let at = e.at + glam::Vec3::Y * (top + 0.3 + 0.8 * k) + side;
                Some((at, t.text.clone(), t.color, k))
            })
            .collect();
        // Names over the entities near.
        self.play.nameplates = self
            .entities
            .list
            .iter()
            .filter(|(id, e)| **id != self.entities.own && e.name.is_some())
            .map(|(_, e)| {
                // Over the top of its hitbox (spec client-11), in its pose.
                let pose = if e.states.crouching {
                    crate::entities::HitboxPose::Crouching
                } else if e.states.sitting {
                    crate::entities::HitboxPose::Sitting
                } else if e.states.sleeping {
                    crate::entities::HitboxPose::Sleeping
                } else {
                    crate::entities::HitboxPose::Standing
                };
                let top = e.look.as_ref().map_or(1.0, |l| l.hitbox_in(pose)[4]);
                (
                    e.at + glam::Vec3::Y * (top + 0.35),
                    e.name.clone().unwrap_or_default(),
                )
            })
            .collect();
        if self.play.perf.screen {
            self.play.debug_lines = self.debug_lines();
        }
        let mut ui = if self.playing {
            self.play.hud(size, &self.controls)
        } else {
            Vec::new()
        };
        // A screen over the world (inventory, a page) hides the touch
        // controls; it takes the taps itself.
        if !(self.playing && self.play.wants_pointer()) {
            ui.extend(self.controls.ui(size));
        }
        ui
    }

    /// The debug screen (F3): where the player is and looks, what it aims
    /// at, the time, and what the client holds and draws.
    fn debug_lines(&self) -> Vec<String> {
        use crate::play::debug::facing;
        let p = self.play.body.feet;
        let (bx, by, bz) = (
            p[0].floor() as i32,
            p[1].floor() as i32,
            p[2].floor() as i32,
        );
        let f = &self.play.perf;
        let mut l = vec![
            format!(
                "Aerie {} · {:.0} fps · render {}%",
                env!("CARGO_PKG_VERSION"),
                f.fps,
                f.render_scale
            ),
            format!("XYZ {:.3} / {:.3} / {:.3}", p[0], p[1], p[2]),
            format!(
                "Block {bx} {by} {bz} · section {} {} {} · column {} {}",
                bx.div_euclid(32),
                by.div_euclid(32),
                bz.div_euclid(32),
                bx.div_euclid(32),
                bz.div_euclid(32)
            ),
            format!(
                "Facing {} · yaw {:.1}° pitch {:.1}°",
                facing(self.controls.yaw),
                self.controls.yaw.to_degrees(),
                self.controls.pitch.to_degrees()
            ),
        ];
        if let Some(t) = self.play.target {
            let [x, y, z] = t.cell;
            let id = self.world.block(x, y, z).unwrap_or(0);
            let name = self.blocks.name(id).unwrap_or("?").to_owned();
            l.push(format!(
                "Target {x} {y} {z}: {name} (#{id}, rotation {}, filler {}) at {:.1} m",
                self.world.rotation(x, y, z),
                self.world.filler(x, y, z),
                t.distance
            ));
        }
        if let Some(c) = self.world.biome(bx, bz) {
            l.push(format!(
                "Biome colour #{:02x}{:02x}{:02x} · environment {}",
                c[0],
                c[1],
                c[2],
                self.world.env(bx, by, bz)
            ));
        }
        let clock = &self.play.clock;
        let h = clock.secs / 3600.0;
        l.push(format!(
            "Time {:02}:{:02} · sun {:.2}{} · {}",
            h as u32,
            ((h.fract()) * 60.0) as u32,
            clock.sun_y(),
            if clock.paused { " (paused)" } else { "" },
            if self.play.creative {
                "creative"
            } else {
                "adventure"
            }
        ));
        l.push(format!(
            "Sections {} loaded · {} meshed · {} drawn · {} waiting",
            self.world.sections.len(),
            f.sections_meshed,
            f.sections_drawn,
            self.jobs.pending()
        ));
        let drawn = self
            .entities
            .list
            .values()
            .filter(|e| e.at.distance(self.controls.eye()) < crate::entities::DRAW_DISTANCE)
            .count();
        l.push(format!(
            "Entities {} ({} near) · particles {} · cracks {} · sounds {}",
            self.entities.list.len(),
            drawn,
            f.particles,
            self.play.cracks.health.len(),
            self.audio.events()
        ));
        l.push(format!(
            "Frame {:.1} ms (worst {:.0}) · cpu {:.1} ms · gpu {}",
            f.frames.back().copied().unwrap_or(0.0),
            f.worst(),
            f.cpu_ms,
            f.gpu_ms.map_or("–".to_owned(), |g| format!("{g:.1} ms"))
        ));
        l
    }

    /// The colour a block's particles take at `at` when the biome sets it
    /// (a block tinted by its biome on top): its top tint moved toward the
    /// biome's colour by its biome share, times its `ParticleColor` when
    /// the share is not whole. `None`: the particles' own rule (the
    /// block's `ParticleColor`, else the set's colour).
    fn particle_tint(&self, block: u16, at: glam::Vec3) -> Option<[f32; 3]> {
        let info = self.blocks.info.get(&block)?;
        crate::particles::Particles::biome_tint(
            info.tint[2],
            info.biome[2],
            self.world.biome(at.x.floor() as i32, at.z.floor() as i32),
            self.particles.lib.blocks.get(&block).and_then(|b| b.1),
        )
    }

    /// The outline of the block aimed at, as strips in the world.
    fn outline_strips(&self) -> Vec<crate::mesh::Vertex> {
        if !self.playing || self.play.wants_pointer() || crate::play::hud_hidden() {
            return Vec::new();
        }
        let Some((cell, boxes)) = &self.play.target_boxes else {
            return Vec::new();
        };
        crate::play::outline::outline(boxes, *cell, self.controls.eye())
    }

    /// The quads of the cracks on damaged blocks near the camera.
    fn crack_quads(&mut self) -> Vec<crate::mesh::Vertex> {
        let eye = self.controls.eye();
        let mut near: Vec<([i32; 3], f32)> = self
            .play
            .cracks
            .health
            .iter()
            .map(|(c, h)| (*c, *h))
            .filter(|(c, _)| {
                glam::Vec3::new(c[0] as f32, c[1] as f32, c[2] as f32).distance(eye) < 48.0
            })
            .collect();
        near.sort_by(|a, b| a.1.total_cmp(&b.1));
        near.truncate(crate::play::cracks::MAX_SHOWN);
        let mut out = Vec::new();
        let mut gone = Vec::new();
        for (cell, health) in near {
            let [x, y, z] = cell;
            let id = self.world.block(x, y, z).unwrap_or(0);
            if id == 0 {
                gone.push(cell);
                continue;
            }
            if self.play.cracks.uncracked(id) {
                continue;
            }
            let Some(path) = self.play.cracks.stage(id, health).map(str::to_owned) else {
                continue;
            };
            let (spot, new) = self.blocks.extra_tile(&path);
            self.atlas_changed |= new;
            let rot = self.world.rotation(x, y, z);
            // A wobbling block's crack moves with it.
            let wobble = self.wobble(cell, id);
            for b in self.play.shapes.boxes(id, rot) {
                let w = [
                    b[0] + x as f32,
                    b[1] + y as f32,
                    b[2] + z as f32,
                    b[3] + x as f32,
                    b[4] + y as f32,
                    b[5] + z as f32,
                ];
                for (pos, uv) in crate::play::cracks::faces(w, spot) {
                    let pos = wobble.map_or(pos, |m| {
                        m.transform_point3(glam::Vec3::from(pos)).to_array()
                    });
                    out.push(crate::mesh::Vertex {
                        pos,
                        uv,
                        color: [255; 4],
                        light: crate::mesh::FULL_SKY,
                    });
                }
            }
        }
        for c in gone {
            self.play.cracks.health.remove(&c);
        }
        out
    }

    /// How a block just hit is drawn now (spec client-02's wobble), for a
    /// cube block far enough into its wobble to be seen over itself.
    fn wobble(&self, cell: [i32; 3], id: u16) -> Option<glam::Mat4> {
        let info = self.blocks.info.get(&id)?;
        if info.cube.is_empty() || info.model.is_some() {
            return None;
        }
        let m = self.play.cracks.wobble(cell)?;
        let corner = glam::Vec3::new(cell[0] as f32, cell[1] as f32, cell[2] as f32);
        let centre = corner + glam::Vec3::splat(0.5);
        let grown = m.transform_point3(corner).distance(centre) / corner.distance(centre);
        (grown > 1.005).then_some(m)
    }

    /// The copies drawn over the blocks that are wobbling.
    fn wobbling_blocks(&self, out: &mut Vec<crate::mesh::Vertex>) {
        for &cell in self.play.cracks.hit.keys() {
            let [x, y, z] = cell;
            let Some(id) = self.world.block(x, y, z).filter(|&b| b != 0) else {
                continue;
            };
            if let Some(m) = self.wobble(cell, id) {
                let centre = glam::Vec3::new(x as f32 + 0.5, y as f32 + 0.5, z as f32 + 0.5);
                // Turned as the world's mesh turns it.
                let r = crate::mesh::rotation(self.world.rotation(x, y, z));
                let col =
                    |k: usize| glam::Vec3::new(r[0][k] as f32, r[1][k] as f32, r[2][k] as f32);
                let turn = glam::Mat3::from_cols(col(0), col(1), col(2));
                let start = out.len();
                crate::entities::cube(
                    &self.blocks,
                    id,
                    m * glam::Mat4::from_translation(centre) * glam::Mat4::from_mat3(turn),
                    out,
                );
                let l = light_at(&self.light, centre);
                for v in &mut out[start..] {
                    v.light = l;
                }
            }
        }
    }

    /// Gives the renderer the atlas and the meshes that are ready.
    pub fn upload(&mut self, g: &Gfx, r: &mut Renderer) {
        let mut prof = Prof::start();
        // The meshes first: the entities take their light from them.
        for (k, m) in self.ready.drain(..) {
            match m.as_ref().and_then(|m| m.light.clone()) {
                Some(l) => self.light.insert(k, l),
                None => self.light.remove(&k),
            };
            r.set_mesh(&g.device, k, m.as_ref());
        }
        prof.mark("meshes");
        // Blocks shown only as items (held, dropped): their textures and
        // models are read when the world first shows them, and these may
        // not be in it yet.
        let types = &self.play.items.types;
        let block_of = |id: &str| types.get(id).and_then(|t| t.block).map(|b| b as u16);
        let mut ids: Vec<u16> = self
            .play
            .items
            .held()
            .and_then(|s| block_of(&s.id))
            .into_iter()
            .collect();
        for e in self.entities.list.values() {
            ids.extend(e.item.as_deref().and_then(block_of));
            ids.extend(e.hands.iter().flatten().filter_map(|h| block_of(h)));
        }
        ids.retain(|&b| self.blocks.unread(b));
        if !ids.is_empty() && self.blocks.load(&ids) {
            self.info = Arc::new(self.blocks.info.clone());
            self.atlas_changed = true;
        }
        prof.mark("item blocks");
        // Creatures, players, dropped items.
        let item_look = |id: &str| {
            let t = types.get(id)?;
            Some(crate::entities::ItemLook {
                model: t.model.clone(),
                texture: t.texture.clone(),
                scale: t.scale,
                block: t.block.map(|b| b as u16),
                anims: t.animations.clone(),
                particles: t.particles.clone(),
            })
        };
        if !Arc::ptr_eq(&self.entities.item_third, &self.play.item_anims_third) {
            self.entities.item_third = self.play.item_anims_third.clone();
        }
        // In third person the own player too, as the game has it now.
        let pose = self.playing.then(|| {
            let b = &self.play.body;
            crate::entities::OwnPose {
                at: glam::Vec3::new(b.feet[0] as f32, b.feet[1] as f32, b.feet[2] as f32),
                yaw: self.controls.yaw,
                pitch: self.controls.pitch,
                speed: (b.vel[0].hypot(b.vel[2])) as f32,
                states: self.play.states(&self.controls.intent),
                held: self.own_held(),
                action: self.fp.third.clone(),
            }
        });
        let third = self.controls.third_person;
        let own = pose.as_ref().filter(|_| third);
        // In first person the player is not drawn, but casts its shadow.
        let mut shadow = Vec::new();
        if !third
            && crate::gfx::shadows_on()
            && let Some(o) = &pose
        {
            self.atlas_changed |= self.entities.own_model(&mut self.blocks, o, &mut shadow);
        }
        prof.mark("own model");
        r.set_own_shadow(&g.device, &g.queue, &shadow);
        prof.mark("own shadow");
        let (ents, new) = self.entities.quads(
            &mut self.blocks,
            self.controls.eye(),
            &item_look,
            &|p| light_at(&self.light, p),
            own,
        );
        self.atlas_changed |= new;
        prof.mark("entity quads");
        let mut ents = ents;
        self.wobbling_blocks(&mut ents);
        prof.mark("wobble");
        r.set_entities(&g.device, &g.queue, &ents);
        prof.mark("entities");
        let (fp, new) = self.first_person_quads();
        self.atlas_changed |= new;
        r.set_first_person(&g.device, &g.queue, &fp);
        let held = std::mem::take(&mut self.entities.held_fx);
        self.held_fx.update(held, &mut self.particles);
        prof.mark("first person");
        let (pv, new, at) = self.preview_quads();
        self.atlas_changed |= new;
        r.set_preview(&g.device, &g.queue, &pv, at);
        prof.mark("preview");
        if self.atlas_changed {
            self.blocks.build_atlas();
        }
        if self.atlas_changed && !self.blocks.levels.is_empty() {
            r.set_atlas_levels(
                &g.device,
                &g.queue,
                &self.blocks.levels,
                self.blocks.atlas_size,
            );
            self.atlas_changed = false;
        }
        prof.mark("atlas");
        // The cracks on the blocks being broken.
        let cracks = self.crack_quads();
        r.set_decals(&g.device, &g.queue, &cracks);
        r.set_outline(&g.device, &g.queue, &self.outline_strips());
        if self.atlas_changed {
            // A crack stage went into the atlas: up again next frame.
            self.blocks.build_atlas();
        }
        prof.mark("cracks, outline");
        // The particles as this frame's camera sees them.
        self.particles.build(self.controls.eye());
        r.fx.upload(&g.queue, &mut self.particles);
        prof.mark("particles");
        r.underwater = self.underwater();
        // The sky light where the eye is (the scene's brightness, below).
        r.eye_sky = light_at(&self.light, self.controls.eye())[3] as f32 / 255.0;
        r.lights = self.point_lights();
        prof.mark("lights");
        // The time of day: the sun's light and the sky.
        let y = self.play.clock.sun_y();
        r.sun = crate::play::time::sunlight(y);
        r.sky = crate::play::time::sky(y);
        // The weather's light, once the server has sent the weathers.
        let clock = &self.play.clock;
        // `AERIE_HOUR`: a fixed hour of day, for looking at the sky.
        let hour = std::env::var("AERIE_HOUR")
            .ok()
            .and_then(|h| h.parse().ok())
            .unwrap_or((clock.secs / 3600.0) as f32);
        let paused = clock.paused;
        r.light = if self.play.weathers.defs.is_empty() {
            None
        } else {
            Some(self.play.weathers.frame_now(hour, r.fog.1, paused))
        };
        prof.mark("weather");
        self.sky_pictures(g, r, hour);
        prof.mark("sky");
        prof.done(&mut self.prof);
    }
}

impl Session {
    /// The weather's particles (rain, snow, fireflies; spec client-21): its
    /// effect runs around the camera and follows it, while the camera is
    /// under the open sky for weathers that ask for it; a new weather's
    /// replaces the old one's.
    fn weather_particles(&mut self) {
        let eye = self.controls.eye();
        let want = self.play.weathers.particles().cloned().filter(|w| {
            !w.overground_only || {
                // Under the open sky: nothing solid above, as far as looked.
                let (x, z) = (eye.x.floor() as i32, eye.z.floor() as i32);
                let y0 = eye.y.floor() as i32 + 1;
                !(y0..y0 + 64).any(|y| self.play.is_solid(&self.world, x, y, z))
            }
        });
        if let (Some((name, at)), Some(w)) = (&self.weather_fx, &want)
            && *name == w.system
            && self.particles.running(name)
        {
            let by = eye - *at;
            self.particles.shift_effect(&w.system, by);
            self.weather_fx = Some((w.system.clone(), eye));
            return;
        }
        if let Some((name, _)) = self.weather_fx.take() {
            self.particles.stop_effect(&name);
        }
        if let Some(w) = want {
            let mut place = crate::particles::Place::at(eye);
            place.tint = w.color;
            place.scale = w.scale;
            if self.particles.spawn(&w.system, place) {
                self.weather_fx = Some((w.system, eye));
            }
        }
    }

    /// This frame's moving lights: what the player holds, if it gives
    /// light (a held torch lights around the hand), what other players and
    /// creatures hold, and the entities the server gave a light
    /// (`DynamicLightUpdate`: glowing dropped items).
    fn point_lights(&self) -> Vec<crate::gfx::PointLight> {
        let mut out = Vec::new();
        // The light an item gives held: its block's, else its own.
        let item_light = |id: &str| {
            let t = self.play.items.types.get(id)?;
            match t.block {
                Some(b) => self
                    .blocks
                    .info
                    .get(&(b as u16))
                    .map(|i| i.light)
                    .filter(|l| l.iter().any(|c| *c > 0)),
                None => t.light,
            }
        };
        if let Some(color) = self.play.items.held().and_then(|s| item_light(&s.id)) {
            out.push(crate::gfx::PointLight {
                at: self.controls.eye() - glam::Vec3::Y * 0.4,
                color,
            });
        }
        for e in self.entities.list.values() {
            if let Some(color) = e.light {
                out.push(crate::gfx::PointLight {
                    at: e.at + glam::Vec3::Y * 0.5,
                    color,
                });
            }
            // Others' held torches, at about hand height.
            for color in e.hands.iter().flatten().filter_map(|h| item_light(h)) {
                out.push(crate::gfx::PointLight {
                    at: e.at + glam::Vec3::Y * 1.2,
                    color,
                });
            }
        }
        out
    }
}

/// Shown while the hosted world starts.
const HOST_WAIT: &str = "Getting the world ready (the first time takes longer).";

/// Where the camera sits above the first-person model's feet (metres).
/// The game's first-person animations move the shoulders 30 to 55 units
/// down and about 60 forward (a sword's hand ends ~1.5 m ahead and ~1 m
/// below the model's eye), so with the camera at the eye (1.6) the hands
/// sit on or below the bottom edge and only the blade shows. Lower, the
/// empty hands come in at the bottom corners and a held item's hand shows
/// with it, about a quarter of the view below the centre.
const MODEL_EYE: f32 = 1.2;

/// First person's current action animation.
#[derive(Default)]
struct FpAction {
    /// Animation name, when it started (seconds), whether it loops.
    now: Option<(String, f32, bool)>,
    /// The animation the running interaction asked for (its set and
    /// name), and whether it clears when the chain ends.
    from_chain: Option<(Option<String>, String, bool)>,
    place_held: bool,
    use_held: bool,
    /// The action's third-person file, speed and seconds into it.
    third: Option<(String, f32, f32)>,
    /// The last frame's look (yaw, pitch, seconds) and the arms' lag
    /// behind it (yaw, pitch).
    last_look: Option<(f32, f32, f32)>,
    sway: (f32, f32),
    /// The movement animation shown and when it started (seconds), so a
    /// new one (a jump) plays from its start.
    motion: Option<(&'static str, f32)>,
}

/// The first-person movement animations for how the own player moves,
/// best first (the item sets name them like the third-person ones; a set
/// without the first falls back to the next).
fn fp_motion(
    s: &aerie_protocol::proto::MovementStates,
    moving: bool,
    sprint: bool,
    back: bool,
) -> &'static [&'static str] {
    if s.flying {
        match (moving, back, sprint) {
            (false, _, _) => &["FlyIdle", "Idle"],
            (true, true, _) => &["FlyBackward", "Fly", "Idle"],
            (true, false, true) => &["FlyFast", "Fly", "Idle"],
            (true, false, false) => &["Fly", "Idle"],
        }
    } else if !s.on_ground && s.jumping {
        match (moving, sprint) {
            (false, _) => &["Jump", "Idle"],
            (true, true) => &["JumpRun", "Jump", "Idle"],
            (true, false) => &["JumpWalk", "Jump", "Idle"],
        }
    } else if !s.on_ground && s.falling {
        &["Fall", "Idle"]
    } else if moving {
        match (back, sprint) {
            (true, _) => &["RunBackward", "Run", "Idle"],
            (false, true) => &["Sprint", "Run", "Idle"],
            (false, false) => &["Run", "Idle"],
        }
    } else {
        &["Idle"]
    }
}

/// The first of `names` that the set has.
fn first_of<'a>(
    set: &'a HashMap<String, (String, f32, bool)>,
    names: &[&str],
) -> Option<(&'a str, &'a (String, f32, bool))> {
    names
        .iter()
        .find_map(|n| set.get_key_value(*n).map(|(k, v)| (k.as_str(), v)))
}

impl Session {
    /// The own arms and what they hold, in first person: the player model
    /// posed by the held item's first-person animation for how the player
    /// moves (or the empty hand's, `Default`), placed so the model's eye is
    /// the camera and turned with the look.
    /// The own player for the inventory's character panel: its quads, and
    /// where and how they show (the panel's rectangle in pixels, its
    /// camera); nothing while the panel is closed.
    #[allow(clippy::type_complexity)]
    fn preview_quads(
        &mut self,
    ) -> (
        Vec<crate::mesh::Vertex>,
        bool,
        Option<([u32; 4], glam::Mat4)>,
    ) {
        let none = (Vec::new(), false, None);
        let Some([x, y, w, h]) = self.play.preview else {
            return none;
        };
        if w < 8.0 || h < 8.0 {
            return none;
        }
        let held = self.own_held();
        // The player stands at the origin, turned a little from the camera
        // (a yaw of 0 looks toward -Z, where the camera is).
        let mut out = Vec::new();
        let new = self
            .entities
            .preview(&mut self.blocks, glam::Vec3::ZERO, 0.4, &held, &mut out);
        if out.is_empty() {
            return (out, new, None);
        }
        // Framed by the body (a player's height and reach), not by what
        // it holds: a spear does not shrink the player.
        let (lo, hi) = (
            glam::Vec3::new(-0.6, 0.0, -0.6),
            glam::Vec3::new(0.6, 1.95, 0.6),
        );
        let centre = (lo + hi) * 0.5;
        let aspect = w / h;
        let half = 15f32.to_radians();
        let tall = (hi.y - lo.y) * 0.5 * 1.1;
        let wide = (hi.x - lo.x).max(hi.z - lo.z) * 0.5 * 1.1;
        let d = (tall / half.tan()).max(wide / (half.tan() * aspect)) + wide;
        let view = glam::Mat4::look_at_rh(
            centre + glam::Vec3::new(0.0, 0.0, -d),
            centre,
            glam::Vec3::Y,
        );
        let vp = glam::Mat4::perspective_rh(2.0 * half, aspect, 0.05, d * 3.0) * view;
        let rect = [x.max(0.0) as u32, y.max(0.0) as u32, w as u32, h as u32];
        (out, new, Some((rect, vp)))
    }

    /// Whether an item of animation set `anims` is held in the left hand:
    /// its set's animations are the off-handed ones (a shield, a torch).
    fn off_handed(&self, anims: Option<&str>) -> bool {
        anims
            .and_then(|id| self.play.item_anims.get(id))
            .and_then(|s| s.get("Idle"))
            .is_some_and(|(p, _, _)| p.contains("/Off_Handed/"))
    }

    /// What the own player holds, as the models draw it.
    fn own_held(&self) -> Vec<crate::entities::Held> {
        self.play
            .items
            .held()
            .and_then(|s| self.play.items.types.get(&s.id))
            .map(|t| crate::entities::Held {
                model: t.model.clone(),
                texture: t.texture.clone(),
                scale: t.scale,
                block: t.block.map(|b| b as u16),
                left: self.off_handed(t.animations.as_deref()),
                anims: t.animations.clone(),
                particles: t.particles.clone(),
            })
            .into_iter()
            .collect()
    }

    fn first_person_quads(&mut self) -> (Vec<crate::mesh::Vertex>, bool) {
        // `AERIE_FIRST_PERSON=0` leaves the arms out.
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if !*ON.get_or_init(|| std::env::var("AERIE_FIRST_PERSON").as_deref() != Ok("0")) {
            return (Vec::new(), false);
        }
        let c = &self.controls;
        let moving = c.intent.forward.abs() + c.intent.right.abs() > 0.1;
        let motion = fp_motion(
            &self.play.states(&c.intent),
            moving,
            c.intent.sprint,
            c.intent.forward < -0.1,
        );
        let held = self
            .play
            .items
            .held()
            .and_then(|s| self.play.items.types.get(&s.id));
        let anims_id = held.and_then(|t| t.animations.clone());
        // The running interaction's animation (the official pick): its
        // own set when it names one.
        let chain = self.play.running_effects().and_then(|fx| {
            let name = fx.item_animation_id.clone()?;
            Some((
                fx.item_player_animations_id.clone(),
                name,
                fx.clear_animation_on_finish,
            ))
        });
        let anims_id = chain.as_ref().and_then(|c| c.0.clone()).or(anims_id);
        let anims = anims_id
            .as_deref()
            .and_then(|id| self.play.item_anims.get(id))
            .or_else(|| self.play.item_anims.get("Default"));
        // Seconds since the process started: the animations run on it.
        static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        let clock = START.get_or_init(Instant::now).elapsed().as_secs_f32();
        // Actions over the movement: breaking swings (mines with a pick)
        // for as long as it is held; a placement or a use plays once.
        let placed = c.intent.place_held && !self.fp.place_held;
        let used = c.intent.use_held && !self.fp.use_held;
        self.fp.place_held = c.intent.place_held;
        self.fp.use_held = c.intent.use_held;
        if let Some(a) = anims {
            let pick = |names: &[&str], looping: bool| {
                first_of(a, names).map(|(n, _)| (n.to_string(), clock, looping))
            };
            match (&chain, &self.fp.from_chain) {
                // A step that names an animation (the official pick): a new
                // one starts it; it plays out as a one-shot.
                (Some(c), last) => {
                    if last.as_ref() != Some(c) && a.contains_key(&c.1) {
                        self.fp.now = Some((c.1.clone(), clock, false));
                    }
                }
                // No step names one: guessed from the bindings. A chain
                // that ended clears its animation when it asked to.
                (None, last) => {
                    if last.as_ref().is_some_and(|l| l.2) {
                        self.fp.now = None;
                    }
                    if c.intent.breaking {
                        let keep = self.fp.now.as_ref().is_some_and(|n| n.2);
                        if !keep {
                            self.fp.now =
                                pick(&["Mine", "SwingDown", "SwingRight", "SwingLeft"], true);
                        }
                    } else if self.fp.now.as_ref().is_some_and(|n| n.2) {
                        self.fp.now = None;
                    }
                    if placed {
                        self.fp.now = pick(&["Build", "Interact", "SwingRight"], false);
                    } else if used {
                        self.fp.now = pick(&["Interact", "SwingRight"], false);
                    }
                }
            }
        }
        self.fp.from_chain = chain.clone();
        // A one-shot action ends with its animation.
        if let Some((name, start, false)) = &self.fp.now {
            let done = anims
                .and_then(|a| a.get(name))
                .and_then(|(p, speed, _)| {
                    let len = self.entities.anim_seconds(&self.blocks, p)?;
                    Some((clock - start) * speed >= len)
                })
                .unwrap_or(true);
            if done {
                self.fp.now = None;
            }
        }
        let action = self
            .fp
            .now
            .as_ref()
            .and_then(|(n, start, _)| Some((anims?.get(n)?, *start)));
        // The same action in third person: its set's third-person file
        // (the whole body swinging), and how far into it.
        self.fp.third = self.fp.now.as_ref().and_then(|(n, start, _)| {
            let (p, speed, _) = self
                .play
                .item_anims_third
                .get(anims_id.as_deref()?)?
                .get(n)?;
            Some((p.clone(), *speed, clock - start))
        });
        if self.controls.third_person {
            return (Vec::new(), false);
        }
        let (anim, clock) = match action {
            Some((a, start)) => (Some(a), clock - start),
            None => match anims.and_then(|a| first_of(a, motion)) {
                Some((name, a)) => {
                    let name: &'static str = motion.iter().find(|n| **n == name).unwrap();
                    let since = match self.fp.motion {
                        Some((n, t)) if n == name => t,
                        _ => clock,
                    };
                    self.fp.motion = Some((name, since));
                    (Some(a), clock - since)
                }
                None => (None, clock),
            },
        };
        let look = crate::entities::Held {
            model: held.and_then(|t| t.model.clone()),
            texture: held.and_then(|t| t.texture.clone()),
            scale: held.map_or(1.0, |t| t.scale),
            block: held.and_then(|t| t.block).map(|b| b as u16),
            left: self.off_handed(held.and_then(|t| t.animations.as_deref())),
            anims: None,
            // Its first-person effects when it has some.
            particles: held.map_or_else(Default::default, |t| {
                if t.fp_particles.is_empty() {
                    t.particles.clone()
                } else {
                    t.fp_particles.clone()
                }
            }),
        };
        // The arms ride with the camera, its view bobbing included.
        let (eye, yaw, pitch) = self.camera();
        // The arms lag a little behind the turning camera and swing back
        // (a damped follow of the turn's speed).
        let now = START.get_or_init(Instant::now).elapsed().as_secs_f32();
        if let Some((ly, lp, lt)) = self.fp.last_look {
            let dt = (now - lt).clamp(1e-4, 0.1);
            let wrap = |a: f32| {
                (a + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI
            };
            const LAG: f32 = 0.04;
            const MAX: f32 = 0.12;
            let target = (
                (wrap(yaw - ly) / dt * LAG).clamp(-MAX, MAX),
                ((pitch - lp) / dt * LAG).clamp(-MAX, MAX),
            );
            let k = 1.0 - (-dt * 10.0).exp();
            self.fp.sway.0 += (target.0 - self.fp.sway.0) * k;
            self.fp.sway.1 += (target.1 - self.fp.sway.1) * k;
        }
        self.fp.last_look = Some((yaw, pitch, now));
        let place = glam::Mat4::from_translation(eye)
            * glam::Mat4::from_rotation_y(yaw - self.fp.sway.0 + std::f32::consts::PI)
            * glam::Mat4::from_rotation_x(-(pitch - self.fp.sway.1))
            * glam::Mat4::from_translation(glam::Vec3::new(0.0, -MODEL_EYE, 0.0));
        let mut out = Vec::new();
        let new = self.entities.first_person(
            &mut self.blocks,
            place,
            anim.map(|(p, s, l)| (p.as_str(), *s, *l)),
            clock,
            held.map(|_| &look),
            &mut out,
        );
        // Lit by where the eye is, like the entities by their feet.
        let l = light_at(&self.light, eye);
        for v in &mut out {
            v.light = l;
        }
        if std::env::var_os("AERIE_FP_DEBUG").is_some() {
            let own = self
                .entities
                .list
                .get(&self.entities.own)
                .map(|e| e.look.is_some());
            let near = out
                .iter()
                .map(|v| glam::Vec3::from(v.pos).distance(eye))
                .fold(f32::MAX, f32::min);
            eprintln!(
                "fp: own {own:?} anims {} {:?} quads {} nearest {near:.2}",
                self.play.item_anims.len(),
                anim.map(|a| &a.0),
                out.len() / 4
            );
        }
        (out, new)
    }

    /// The sky's pictures for this frame: the sun, the moon of the phase,
    /// the stars and the clouds of the weather shown, loaded when they
    /// change; and their colours and places (spec client-21).
    fn sky_pictures(&mut self, g: &Gfx, r: &mut Renderer, hour: f32) {
        use crate::sky::{CLOUDS, MOON, STARS, SUN, SUN_TEXTURE};
        let w = &self.play.weathers;
        let def = w.run.shown().and_then(|i| w.defs.get(i));
        let phases = w.day_night.moon_phases;
        let day = self.play.clock.day.rem_euclid(365) as u32;
        let phase = aerie_game::weather::moon_phase(day, hour, phases) as i32;
        let mut want: [Option<String>; crate::sky::SLOTS] = Default::default();
        want[SUN] = def.map(|_| SUN_TEXTURE.to_string());
        if let Some(d) = def {
            want[MOON] = d
                .moons
                .iter()
                .find(|(p, _)| *p == phase)
                .or(d.moons.first())
                .map(|(_, t)| t.clone());
            want[STARS] = d.stars.clone();
            for (i, c) in d.clouds.iter().enumerate() {
                want[CLOUDS + i] = c.texture.clone();
            }
        }
        for (i, name) in want.iter().enumerate() {
            if r.sky_tex.name(i) == name.as_deref() {
                continue;
            }
            let px = name.as_ref().and_then(|n| {
                let bytes = self.blocks.read(n)?;
                let img = image::load_from_memory(&bytes).ok()?.to_rgba8();
                Some((img.width(), img.height(), img.into_raw()))
            });
            if name.is_some() && px.is_none() {
                log::warn!("sky picture {name:?} not found");
            }
            r.sky_tex.set(&g.device, &g.queue, i, name.clone(), px);
        }
        let s = &w.run.blended;
        let mut look = crate::gfx::SkyLook {
            cloud_offsets: w.run.cloud_offsets,
            moon_color: s.moon_color,
            stars: want[STARS].is_some(),
            ..Default::default()
        };
        // Layers in use: up to the last with a picture.
        look.cloud_count = (0..4)
            .rev()
            .find(|i| want[CLOUDS + i].is_some())
            .map_or(0, |i| i as u32 + 1);
        for i in 0..4 {
            let mut c = s.cloud_colors[i];
            c[3] *= w.run.cloud_opacity;
            look.cloud_colors[i] = c;
        }
        r.sky_look = look;
    }
}

fn as_bytes(v: &[i8]) -> &[u8] {
    bytemuck::cast_slice(v)
}

/// Where `Assets.zip` may be: named by the person, in the app's folder (where
/// the download puts it), in an installed game, or next to the program.
fn asset_candidates(cfg: &Config, data: &Path) -> Vec<PathBuf> {
    let mut c: Vec<PathBuf> = Vec::new();
    c.extend(cfg.assets.clone());
    c.push(setup::assets_file(data));
    c.extend(Pack::default_path());
    c.push("Assets.zip".into());
    c
}

pub fn open_assets(cfg: &Config, data: &Path) -> Option<Pack> {
    for c in asset_candidates(cfg, data) {
        match Pack::open(&c) {
            Ok(p) => {
                log::info!("block textures from {}", c.display());
                return Some(p);
            }
            Err(e) => log::debug!("{}: {e}", c.display()),
        }
    }
    log::error!(
        "no Assets.zip found: blocks will show the missing-texture pattern (--assets FILE)"
    );
    None
}

fn data_dir(cfg: &Config) -> PathBuf {
    cfg.data.clone().unwrap_or_else(default_data_dir)
}

/// A menu screen with sample text, for `--screenshot --screen NAME` on a
/// screen of `size` pixels.
fn demo_menu(name: &str, size: (f32, f32)) -> Result<Menu> {
    let mut m = Menu::new(Screen::SignIn);
    m.touch = false;
    // `-dark`: the same screen in the dark look.
    let name = match name.strip_suffix("-dark") {
        Some(base) => {
            m.dark = true;
            base
        }
        None => name,
    };
    let code = |m: &mut Menu| {
        m.apply(Setup::Code {
            code: "ABCD-1234".into(),
            link: "https://oauth.example.invalid/device".into(),
            open_link: "https://oauth.example.invalid/device?user_code=ABCD-1234".into(),
            minutes: 15,
            browser: Some("https://oauth.example.invalid/auth".into()),
        })
    };
    match name {
        "signin" => {
            code(&mut m);
            // The phone's buttons, so the layout can be looked at on a desktop.
            m.can_copy = true;
        }
        "retrying" => {
            m.apply(Setup::SignedIn("Player".into()));
            m.apply(Setup::Progress {
                done: 640_000_000,
                total: Some(1_900_000_000),
            });
            m.apply(Setup::Retrying);
        }
        "download" | "unpacking" | "download-popup" | "unpacking-popup" => {
            m.apply(Setup::SignedIn("Player".into()));
            m.apply(Setup::Progress {
                done: 640_000_000,
                total: Some(1_900_000_000),
            });
            if name.starts_with("unpacking") {
                m.apply(Setup::Unpacking);
            }
        }
        "server" | "keys" | "server-popup" | "server-empty" | "server-error" | "local"
        | "hosting" | "keyboard" => {
            m.apply(Setup::Ready);
            m.user = Some("Player".into());
            if name != "server-empty" {
                m.address = "play.example.org:5540".into();
                m.last = Some((
                    m.address.clone(),
                    std::time::SystemTime::now() - Duration::from_secs(2 * 3600 + 60),
                ));
            }
            m.cursor = m.address.len();
            m.touch = matches!(name, "keys" | "keyboard");
            match name {
                "server-error" => {
                    m.error = Some(
                        "Disconnected: the server closed the connection (timed out)".into(),
                    )
                }
                "local" => m.dest = Dest::Local,
                "hosting" => {
                    m.dest = Dest::Local;
                    m.hosting = Some(
                        "Getting the world ready. The first time takes a minute or two.".into(),
                    );
                }
                "keyboard" => {
                    // The system keyboard up over the lower part.
                    m.editing = true;
                    m.insets = [0.0, 0.0, 0.0, size.1 * 0.55];
                }
                _ => {}
            }
        }
        "failed" => m.apply(Setup::Failed(
            "http: error sending request for url (https://account-data.example.invalid/): connection refused".into(),
        )),
        other => anyhow::bail!("no screen named {other}"),
    }
    if name.ends_with("-popup") {
        // On a phone, Bedrock's buttons not asked about yet.
        m.touch = true;
        m.ask_buttons = true;
    }
    Ok(m)
}

/// The touch controls for `--screenshot --screen touch[-dpad|-held|-popup|-settings]`,
/// drawn with the art the app's folder and Assets.zip give (`--dp`: the density).
fn demo_touch(
    name: &str,
    cfg: &Config,
    data: &Path,
    size: (f32, f32),
) -> Result<Vec<crate::gfx::UiVertex>> {
    use crate::touch::{Control, Mode, popup::Panel};
    let pack = open_assets(cfg, data);
    let mut c = Controls::new();
    c.setup_touch(data, pack.as_ref());
    c.touch_seen = true;
    let dp = cfg.dp.unwrap_or(2.625);
    c.wait_for_buttons(Duration::from_secs(60));
    match name {
        // As saved: not asked yet stays so (the game asks nothing; the
        // setup screens do).
        "touch" | "touch-held" | "touch-dpad" => {
            if name == "touch-dpad" {
                c.touch.settings.mode = Mode::Dpad;
            }
        }
        "touch-popup" => c.open_panel(Panel::Consent),
        "touch-settings" => {
            // No window, so no surface to ask: a sample of all three.
            c.pacings = crate::touch::Pacing::ALL.to_vec();
            c.open_panel(Panel::Settings)
        }
        other => anyhow::bail!("no screen named {other}"),
    }
    c.update(0.0, size, dp);
    if name != "touch" {
        // Fingers on the stick (forward and right) and on the up button.
        let px = |p: [f32; 2]| (p[0] * size.0, p[1] * size.1);
        let home = c.touch.placement(Control::Move);
        let side = c.touch.side(home);
        let pushed = [
            home.center[0] + side * 0.3 / size.0,
            home.center[1] - side * 0.3 / size.1,
        ];
        c.touch(0, 1, px(home.center), size);
        c.touch(1, 1, px(pushed), size);
        c.touch(0, 2, px(c.touch.placement(Control::Up).center), size);
    }
    log::info!("touch controls drawn with {:?}", c.art_style());
    Ok(c.ui(size))
}

/// `--screenshot`: no window, one frame.
pub fn screenshot(cfg: &Config) -> Result<()> {
    let shot = cfg.shot.as_ref().unwrap();
    let data = data_dir(cfg);
    if let Some(name) = cfg.screen.as_ref().filter(|n| n.starts_with("touch")) {
        let size = (shot.size.0 as f32, shot.size.1 as f32);
        let ui = demo_touch(name, cfg, &data, size)?;
        let g = Gfx::headless()?;
        let mut r = Renderer::new(&g.device, wgpu::TextureFormat::Rgba8UnormSrgb);
        let eye = glam::Vec3::new(0.0, 100.0, 0.0);
        let px = render_to_pixels(&g, &mut r, shot.size, eye, 0.0, -0.3, &ui)?;
        image::save_buffer(
            &shot.file,
            &px,
            shot.size.0,
            shot.size.1,
            image::ColorType::Rgba8,
        )?;
        return Ok(());
    }
    // `--screen ui-inventory`: the inventory screen with sample items.
    if cfg.screen.as_deref() == Some("ui-inventory") {
        let size = (shot.size.0 as f32, shot.size.1 as f32);
        let lib = crate::uidoc::Library::new(open_assets(cfg, &data));
        let mut page = crate::uidoc::inventory::page(&lib, 36, 9, 9, 4, 3)
            .context("the inventory document")?;
        crate::uidoc::inventory::set_text(&mut page, "Name", "AerieClient");
        let sample = |section: i32, i: i32| -> crate::uidoc::view::SlotView {
            const HOT: [(&str, i32); 9] = [
                ("Wood_Oak_Trunk", 6),
                ("Ingredient_Stick", 73),
                ("Rock_Stone", 18),
                ("Soil_Dirt", 6),
                ("", 0),
                ("Furniture_Crude_Torch", 4),
                ("Tool_Hatchet_Crude", 1),
                ("Tool_Pickaxe_Crude", 1),
                ("Weapon_Sword_Crude", 1),
            ];
            const RECIPES: [&str; 9] = [
                "Bench_Campfire",
                "Furniture_Crude_Torch",
                "Tool_Pickaxe_Crude",
                "Tool_Hatchet_Crude",
                "Weapon_Sword_Crude",
                "Bench_Anvil",
                "Ingredient_Stick",
                "Bench_Alchemy",
                "",
            ];
            let icon =
                |n: &str| (!n.is_empty()).then(|| format!("Common/Icons/ItemsGenerated/{n}.png"));
            match section {
                -1 => crate::uidoc::view::SlotView {
                    icon: icon(HOT[i as usize].0),
                    quantity: HOT[i as usize].1,
                    lit: i == 4,
                    wear: (i == 7).then_some(0.6),
                    ..Default::default()
                },
                -2 if i < 3 => crate::uidoc::view::SlotView {
                    icon: icon(["Rubble_Basalt", "Wood_Oak_Trunk", "Rock_Stone"][i as usize]),
                    quantity: [3, 61, 12][i as usize],
                    ..Default::default()
                },
                crate::uidoc::inventory::RECIPES => crate::uidoc::view::SlotView {
                    icon: icon(RECIPES[i as usize]),
                    lit: i == 0,
                    ..Default::default()
                },
                _ => Default::default(),
            }
        };
        let mut ui: crate::ui::Ui<()> = crate::ui::Ui::new(size, false);
        crate::uidoc::view::draw(&lib, &mut ui, &page.roots, size, None, &sample);
        let (ui, _) = ui.finish();
        let g = Gfx::headless()?;
        let mut r = Renderer::new(&g.device, wgpu::TextureFormat::Rgba8UnormSrgb);
        let eye = glam::Vec3::new(0.0, 100.0, 0.0);
        let px = render_to_pixels(&g, &mut r, shot.size, eye, 0.0, -0.3, &ui)?;
        image::save_buffer(
            &shot.file,
            &px,
            shot.size.0,
            shot.size.1,
            image::ColorType::Rgba8,
        )?;
        return Ok(());
    }
    // `--screen ui:Pages/X.ui`: one of the game's interface documents.
    if let Some(doc) = cfg.screen.as_ref().and_then(|n| n.strip_prefix("ui:")) {
        let size = (shot.size.0 as f32, shot.size.1 as f32);
        // `ui:@client/InGame/Hud/Hotbar.ui`: one of the official client's own.
        let lib = crate::uidoc::Library::new(open_assets(cfg, &data))
            .with_client(crate::setup::client_data(&data));
        let mut page = crate::uidoc::page::Page::default();
        page.demo(&lib, doc);
        let mut ui: crate::ui::Ui<()> = crate::ui::Ui::new(size, false);
        let drawn = crate::uidoc::view::draw(&lib, &mut ui, &page.roots, size, None, &|_, _| {
            Default::default()
        });
        // `AERIE_UI_DUMP=1`: the document's controls and where the named
        // ones were laid out, to see why a document draws what it draws.
        if std::env::var_os("AERIE_UI_DUMP").is_some() {
            fn walk(n: &crate::uidoc::eval::Node, depth: usize) {
                let prop = |k: &str| n.get(k).map(|v| format!(" {k}={v:?}")).unwrap_or_default();
                println!(
                    "{}{}{}{}{}{}",
                    "  ".repeat(depth),
                    n.kind,
                    n.id.as_ref().map(|i| format!(" #{i}")).unwrap_or_default(),
                    prop("Anchor"),
                    prop("LayoutMode"),
                    prop("Visible"),
                );
                for c in &n.children {
                    walk(c, depth + 1);
                }
            }
            for r in &page.roots {
                walk(r, 0);
            }
            for (b, id) in &drawn.boxes {
                println!("box #{id}: {:.0} {:.0} {:.0}x{:.0}", b.x, b.y, b.w, b.h);
            }
        }
        let (ui, _) = ui.finish();
        let g = Gfx::headless()?;
        let mut r = Renderer::new(&g.device, wgpu::TextureFormat::Rgba8UnormSrgb);
        let eye = glam::Vec3::new(0.0, 100.0, 0.0);
        let px = render_to_pixels(&g, &mut r, shot.size, eye, 0.0, -0.3, &ui)?;
        image::save_buffer(
            &shot.file,
            &px,
            shot.size.0,
            shot.size.1,
            image::ColorType::Rgba8,
        )?;
        return Ok(());
    }
    if let Some(name) = &cfg.screen {
        let mut menu = demo_menu(name, (shot.size.0 as f32, shot.size.1 as f32))?;
        let g = Gfx::headless()?;
        let mut r = Renderer::new(&g.device, wgpu::TextureFormat::Rgba8UnormSrgb);
        let ui = menu.draw((shot.size.0 as f32, shot.size.1 as f32));
        let eye = glam::Vec3::new(0.0, 100.0, 0.0);
        let px = render_to_pixels(&g, &mut r, shot.size, eye, 0.0, -0.3, &ui)?;
        image::save_buffer(
            &shot.file,
            &px,
            shot.size.0,
            shot.size.1,
            image::ColorType::Rgba8,
        )?;
        return Ok(());
    }
    let mut s = Session::start(cfg, open_assets(cfg, &data))?;
    let g = Gfx::headless()?;
    let mut r = Renderer::new(&g.device, wgpu::TextureFormat::Rgba8UnormSrgb);
    r.fog = (cfg.view as f32 * 0.6, cfg.view as f32);
    let began = Instant::now();
    // The terrain is here when nothing new has arrived for a while and
    // every section that arrived has its mesh.
    let quiet = Duration::from_secs(4);
    loop {
        s.pump();
        s.mesh_for(Duration::from_millis(50));
        s.publish_pose();
        if let Some(why) = &s.closed {
            if s.chunks == 0 {
                anyhow::bail!("connection ended before any terrain: {why}");
            }
            break;
        }
        if s.chunks > 0 && s.idle() && s.last_chunk.elapsed() > quiet {
            break;
        }
        if began.elapsed() > Duration::from_secs(120) {
            log::warn!("giving up waiting for the terrain; drawing what there is");
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    s.pump();
    s.mesh_for(Duration::from_secs(60));
    s.upload(&g, &mut r);
    log::info!(
        "{} sections received, {} meshes, after {:.1}s",
        s.chunks,
        r.mesh_count(),
        began.elapsed().as_secs_f32()
    );
    if !cfg.steps.is_empty() {
        // The player acts first; the last frame shows the HUD too.
        let mut run = crate::play::script::Runner::new(&mut s, &g, &mut r, shot.size);
        for step in &cfg.steps {
            run.step(step)?;
        }
        return run.shot(&shot.file);
    }
    // `--at`, or where the server put the player.
    let (eye, yaw, pitch) = (s.controls.eye(), s.controls.yaw, s.controls.pitch);
    let px = render_to_pixels(&g, &mut r, shot.size, eye, yaw, pitch, &[])?;
    image::save_buffer(
        &shot.file,
        &px,
        shot.size.0,
        shot.size.1,
        image::ColorType::Rgba8,
    )?;
    log::info!("saved {}", shot.file.display());
    Ok(())
}

pub fn run_window(cfg: Config, event_loop: EventLoop<()>) -> Result<()> {
    event_loop.set_control_flow(ControlFlow::Poll);
    let data = data_dir(&cfg);
    let mut menu = Menu::new(Screen::SignIn);
    // `--phone`: the menus as a phone draws them.
    menu.touch = cfg.phone.is_some();
    // Bedrock's buttons: asked about on the setup screens if never asked;
    // when chosen and missing or damaged, fetched again alongside the setup.
    let touch = Settings::load(&data.join(TOUCH_FILE));
    menu.ask_buttons = touch.button_art == ButtonArt::Ask && !cfg.direct;
    if touch.button_art == ButtonArt::Bedrock
        && !bedrock::installed(&data, &bedrock::Manifest::builtin())
    {
        drop(bedrock::start(data.clone()));
    }
    let (mut session, mut setup_rx, mut ui_rx) = (None, None, None);
    if cfg.direct {
        session = Some(Session::start(&cfg, open_assets(&cfg, &data))?);
    } else if asset_candidates(&cfg, &data)
        .iter()
        .any(|p| Pack::open(p).is_ok())
    {
        menu.screen = Screen::Server;
        if setup::client_data(&data).is_none() && setup::account_file(&data).is_file() {
            ui_rx = Some(setup::start_client_data(data.clone()));
        }
    } else {
        menu.apply(Setup::Status("Starting...".into()));
        setup_rx = Some(setup::start(data.clone()));
    }
    menu.address = std::fs::read_to_string(data.join(SERVER_FILE))
        .map(|t| t.trim().to_owned())
        .unwrap_or_default();
    menu.cursor = menu.address.len();
    menu.last = std::fs::metadata(data.join(SERVER_FILE))
        .and_then(|m| m.modified())
        .ok()
        .filter(|_| !menu.address.is_empty())
        .map(|when| (menu.address.clone(), when));
    menu.user = saved_user(&data);
    let failures = platform::startup_failures();
    if failures > 0 {
        log::warn!("the last {failures} start(s) were cut short before the first frame");
        menu.notice = Some(if failures == 1 {
            "The last start did not finish. If it keeps happening, restart the phone or reinstall the app.".into()
        } else {
            format!(
                "The last {failures} starts did not finish. Restart the phone or reinstall the app."
            )
        });
    }
    let cfg_phone = cfg.phone.is_some();
    let mut app = App {
        cfg,
        data,
        display: event_loop.owned_display_handle(),
        window: None,
        gfx: None,
        renderer: None,
        format: None,
        session,
        menu,
        setup_rx,
        official_rx: None,
        official_waiting: false,
        browser_opened: false,
        ui_rx,
        ui_progress: 0,
        cursor: (0.0, 0.0),
        frames: 0,
        fps_at: Instant::now(),
        worst: 0.0,
        last: Instant::now(),
        grabbed: false,
        error: None,
        shown: false,
        working: None,
        host: None,
        working_host: false,
        phone: cfg_phone.then(crate::phone::Phone::default),
    };
    event_loop.run_app(&mut app)?;
    match app.error {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// The last server joined, in the app's folder.
const SERVER_FILE: &str = "server.txt";

/// The player name of the account saved in the app's folder, if any.
fn saved_user(data: &Path) -> Option<String> {
    let text = std::fs::read(setup::account_file(data)).ok()?;
    let v: serde_json::Value = serde_json::from_slice(&text).ok()?;
    v["profile"]["username"].as_str().map(str::to_owned)
}

struct App {
    cfg: Config,
    data: PathBuf,
    display: winit::event_loop::OwnedDisplayHandle,
    window: Option<Arc<Window>>,
    gfx: Option<Gfx>,
    renderer: Option<Renderer>,
    format: Option<wgpu::TextureFormat>,
    /// `None` while the menus are up.
    session: Option<Session>,
    menu: Menu,
    setup_rx: Option<mpsc::Receiver<Setup>>,
    /// The official client being got ready (download, game session).
    official_rx: Option<mpsc::Receiver<Setup>>,
    /// The official client is ready and waits for the hosted world to take connections.
    official_waiting: bool,
    /// The browser sign-in page was opened for this sign-in (once: the
    /// person may come back to the app without finishing it).
    browser_opened: bool,
    /// The background download of the official interface data, for an
    /// install made before the setup kept it.
    ui_rx: Option<mpsc::Receiver<Setup>>,
    /// The last tenth of that download logged.
    ui_progress: u64,
    cursor: (f32, f32),
    frames: u32,
    fps_at: Instant,
    /// The longest frame since the last report, in milliseconds.
    worst: f32,
    last: Instant,
    grabbed: bool,
    error: Option<anyhow::Error>,
    /// The first frame was drawn (`platform::first_frame` told).
    shown: bool,
    /// The line the background-service notification shows, while the app holds it.
    working: Option<&'static str>,
    /// The world hosted on this device, once started (it runs until the app ends).
    host: Option<crate::host::Host>,
    /// The background service is held for the hosted world.
    working_host: bool,
    /// `--phone`: the mouse acts as fingers.
    phone: Option<crate::phone::Phone>,
}

impl App {
    /// A finger went down (`phase` 0), moved (1) or up (2) at `at` pixels: a
    /// touch, or the mouse standing in for one (`--phone`).
    fn finger(&mut self, phase: u8, id: u64, at: (f32, f32)) {
        let size = self
            .window
            .as_ref()
            .map(|w| w.inner_size())
            .unwrap_or_default();
        match self.session.as_mut() {
            Some(s) => {
                let size = (size.width as f32, size.height as f32);
                // The hotbar and the inventory take their own taps.
                if phase == 0 && s.playing && !s.controls.panel_open() && s.play.press(at) {
                    s.controls.touch_seen = true;
                    s.controls.touch.ignore(id);
                    return;
                }
                if let Some(link) = s.controls.touch(phase, id, at, size) {
                    self.act(Action::OpenLink(link));
                }
            }
            None if phase == 0 => {
                self.menu.touch = true;
                if let Some(a) = self.menu.press(at) {
                    self.act(a);
                }
            }
            None => {}
        }
    }

    fn grab(&mut self, on: bool) {
        let Some(w) = &self.window else { return };
        if on {
            let ok = w.set_cursor_grab(CursorGrabMode::Locked).is_ok()
                || w.set_cursor_grab(CursorGrabMode::Confined).is_ok();
            w.set_cursor_visible(!ok);
            self.grabbed = ok;
        } else {
            let _ = w.set_cursor_grab(CursorGrabMode::None);
            w.set_cursor_visible(true);
            self.grabbed = false;
        }
    }

    /// Takes in what the setup worker says: the menu shows it, and the
    /// browser sign-in page opens by itself the first time it is offered.
    fn take_setup(&mut self, e: Setup) {
        if let Setup::Code {
            browser: Some(link),
            ..
        } = &e
            && !std::mem::replace(&mut self.browser_opened, true)
            && self.cfg.shot.is_none()
        {
            self.act(Action::OpenLink(link.clone()));
        }
        self.menu.apply(e);
    }

    /// What the menus asked for.
    fn act(&mut self, a: Action) {
        match a {
            Action::Retry => {
                self.browser_opened = false;
                self.menu.restart();
                self.setup_rx = Some(setup::start(self.data.clone()));
            }
            Action::OpenLink(link) => {
                if let Err(e) = platform::open_link(&link) {
                    log::warn!("could not open {link}: {e}");
                    let why: String = e.chars().take(120).collect();
                    self.menu.say(format!(
                        "Could not open the browser ({why}): open the page above by hand."
                    ));
                }
            }
            Action::CopyCode(code) => match platform::copy_text(&code) {
                Ok(()) => self.menu.say("Code copied."),
                Err(e) => {
                    log::warn!("could not copy the code: {e}");
                    self.menu.say("Could not copy the code.");
                }
            },
            Action::BedrockButtons(yes) => self.choose_buttons(yes),
            Action::EditAddress => {
                self.menu.editing = true;
                self.menu.generation += 1;
                platform::show_text(&self.menu.field());
            }
            Action::Join(address) => {
                self.stop_editing();
                if self.join(&with_port(&address)) {
                    if let Err(e) = std::fs::write(self.data.join(SERVER_FILE), &address) {
                        log::warn!("could not remember the server: {e}");
                    }
                    self.menu.last = Some((address, std::time::SystemTime::now()));
                }
            }
            Action::Official => {
                self.stop_editing();
                self.menu.error = None;
                if self.official_rx.is_none() {
                    let assets = asset_candidates(&self.cfg, &self.data)
                        .into_iter()
                        .find(|p| Pack::open(p).is_ok())
                        .unwrap_or_else(|| setup::assets_file(&self.data));
                    self.menu.apply(Setup::Status("Getting the official client ready...".into()));
                    self.menu.official = Some("Getting the official client ready...".into());
                    self.official_rx = Some(crate::official::start(self.data.clone(), assets));
                }
            }
            Action::Host => {
                self.stop_editing();
                self.menu.error = None;
                if self.host.as_ref().is_some_and(|h| h.ended.is_some()) {
                    self.host = None;
                }
                if self.host.is_none() {
                    // The same Assets.zip the client found (`--assets` on a desktop).
                    let assets = asset_candidates(&self.cfg, &self.data)
                        .into_iter()
                        .find(|p| Pack::open(p).is_ok())
                        .unwrap_or_else(|| setup::assets_file(&self.data));
                    match crate::host::Host::start(&self.data, &assets) {
                        Ok(h) => self.host = Some(h),
                        Err(e) => {
                            self.menu.error = Some(format!("Could not start the world: {e:#}"));
                            return;
                        }
                    }
                }
                self.menu.hosting = Some(HOST_WAIT.into());
            }
        }
    }

    /// Joins the server at `address` (host:port); false (with the reason on
    /// the menu) when it cannot.
    fn join(&mut self, address: &str) -> bool {
        let mut cfg = self.cfg.clone();
        cfg.server = address.to_owned();
        match Session::start(&cfg, open_assets(&cfg, &self.data)) {
            Ok(s) => {
                self.session = Some(s);
                // A new renderer: nothing of an earlier visit stays.
                self.renderer = None;
                true
            }
            Err(e) => {
                self.menu.error = Some(format!("{e:#}"));
                false
            }
        }
    }

    /// The official client's worker: its download shows on the menu; once
    /// ready, the game activity starts with the arguments it wrote.
    fn watch_official(&mut self) {
        if self.official_waiting {
            match self.host.as_ref() {
                Some(h) if h.ready() => {
                    self.official_waiting = false;
                    self.menu.official = None;
                    let args = crate::official::args_file(&self.data);
                    if let Err(why) = platform::start_official(&args) {
                        self.menu.error = Some(format!("The official client could not start: {why}"));
                    }
                }
                Some(_) => {}
                // The world stopped (watch_host says why).
                None => {
                    self.official_waiting = false;
                    self.menu.official = None;
                }
            }
        }
        let Some(rx) = self.official_rx.as_ref() else { return };
        let mut done = None;
        while let Ok(e) = rx.try_recv() {
            match e {
                Setup::Ready => done = Some(Ok(())),
                Setup::Failed(why) => done = Some(Err(why)),
                Setup::Status(t) => {
                    self.menu.official = Some(t.clone());
                    self.menu.apply(Setup::Status(t));
                }
                e => self.menu.apply(e),
            }
        }
        let Some(r) = done else { return };
        self.official_rx = None;
        // Back to the home, whatever the worker showed.
        self.menu.apply(Setup::Ready);
        if let Err(why) = r {
            self.menu.official = None;
            self.menu.error = Some(format!("The official client could not start: {why}"));
            return;
        }
        // The client goes straight into the world hosted here: start it
        // first (with the server's own login, now there is one).
        if self.host.as_ref().is_some_and(|h| h.ended.is_some()) {
            self.host = None;
        }
        if self.host.is_none() {
            let assets = asset_candidates(&self.cfg, &self.data)
                .into_iter()
                .find(|p| Pack::open(p).is_ok())
                .unwrap_or_else(|| setup::assets_file(&self.data));
            match crate::host::Host::start(&self.data, &assets) {
                Ok(h) => self.host = Some(h),
                Err(e) => {
                    self.menu.official = None;
                    self.menu.error = Some(format!("Could not start the world: {e:#}"));
                    return;
                }
            }
        }
        self.official_waiting = true;
        // The world takes a while on a phone; say so, or the tap seems lost.
        self.menu.official = Some("Starting the world on this device...".into());
    }

    /// The hosted world: joined once it takes connections; its end, if it
    /// stops on its own, said on the menu.
    fn watch_host(&mut self) {
        let Some(h) = self.host.as_mut() else { return };
        if h.poll() {
            // It stopped by itself (an error at start-up): back to the choice.
            self.menu.hosting = None;
            if let Some(Err(e)) = &h.ended {
                self.menu.error = Some(format!("The world stopped: {e}"));
            }
            self.host = None;
            if self.working_host {
                platform::keep_working("host", "", false);
                self.working_host = false;
            }
            return;
        }
        // The world keeps running while the app is in the background.
        if !self.working_host {
            platform::keep_working("host", "Hosting a world", true);
            self.working_host = true;
        }
        if self.menu.hosting.is_some() && h.ready() {
            self.menu.hosting = None;
            self.join(&format!("127.0.0.1:{}", crate::host::PORT));
        } else if self.menu.hosting.is_some() {
            // What the server is doing, so a long first start shows progress.
            let stage = aerie_server::stage();
            let text = if stage.is_empty() {
                HOST_WAIT.to_owned()
            } else {
                format!("{stage}... {HOST_WAIT}")
            };
            if self.menu.hosting.as_deref() != Some(text.as_str()) {
                self.menu.hosting = Some(text);
            }
        }
    }

    /// Saves the answer to "Download Bedrock buttons?" and, on a yes, fetches
    /// them now, beside the game files (the game finds them, or the download
    /// still under way, when it starts).
    fn choose_buttons(&mut self, yes: bool) {
        let file = self.data.join(TOUCH_FILE);
        let mut s = Settings::load(&file);
        s.button_art = if yes {
            ButtonArt::Bedrock
        } else {
            ButtonArt::Game
        };
        if let Err(e) = std::fs::create_dir_all(&self.data).and_then(|_| s.save(&file)) {
            log::warn!("could not save the touch settings: {e}");
        }
        if yes && !bedrock::installed(&self.data, &bedrock::Manifest::builtin()) {
            drop(bedrock::start(self.data.clone()));
        }
    }

    fn stop_editing(&mut self) {
        if self.menu.editing {
            self.menu.editing = false;
            platform::hide_text();
        }
    }

    /// What the phone needs to know each turn: the service that keeps the sign-in and the
    /// download alive in the background, and what the keyboard's editor said.
    fn sync_platform(&mut self) {
        let want = match (
            self.session.is_some(),
            self.setup_rx.is_some(),
            self.menu.screen,
        ) {
            (false, true, Screen::SignIn) => Some("Waiting for the sign-in"),
            (false, true, Screen::Download) => Some("Downloading the game files"),
            _ => None,
        };
        if want != self.working {
            match want {
                Some(line) => platform::keep_working("setup", line, true),
                None => platform::keep_working("setup", "", false),
            }
            self.working = want;
        }
        if self.menu.editing && (self.session.is_some() || self.menu.screen != Screen::Server) {
            self.stop_editing();
        }
        // The chat on a phone: the system keyboard opens and closes with it.
        if let Some(s) = self.session.as_mut().filter(|s| s.playing) {
            let open = s.play.chat_input.is_some();
            if open != s.play.chat_shown {
                s.play.chat_shown = open;
                if open && s.controls.touch_seen {
                    let text = s.play.chat_input.clone().unwrap_or_default();
                    platform::show_text(&platform::TextField {
                        text: &text,
                        cursor: text.chars().count(),
                        anchor: text.chars().count(),
                        max: 256,
                        suggest: true,
                        generation: 0,
                    });
                } else if !open {
                    platform::hide_text();
                }
            }
            if open {
                for e in platform::take_text_events() {
                    match e {
                        platform::TextEvent::Edit { text, .. } => s.play.chat_input = Some(text),
                        platform::TextEvent::Action => s.play.send_chat(),
                        platform::TextEvent::Key(_) => {}
                    }
                }
                return;
            }
        }
        for e in platform::take_text_events() {
            if !self.menu.editing {
                continue;
            }
            match e {
                platform::TextEvent::Edit { text, cursor, .. } => {
                    if self.menu.set_address(&text, cursor) {
                        // What the field kept is not what the editor holds: tell it.
                        self.menu.generation += 1;
                        platform::update_text(&self.menu.field());
                    }
                }
                platform::TextEvent::Action => {
                    if let Some(a) = self.menu.enter() {
                        self.act(a);
                    }
                }
                platform::TextEvent::Key(_) => {}
            }
        }
    }

    /// Takes in what the background interface download says (only logged:
    /// the game is playable without it).
    fn watch_ui_download(&mut self) {
        while let Some(e) = self.ui_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            match e {
                Setup::Progress {
                    done,
                    total: Some(total),
                } if total > 0 => {
                    let tenth = done * 10 / total;
                    if tenth > self.ui_progress {
                        self.ui_progress = tenth;
                        log::info!("official interface download: {}%", tenth * 10);
                    }
                }
                Setup::Ready => {
                    log::info!("official interface data kept");
                    self.ui_rx = None;
                    return;
                }
                Setup::Failed(_) => {
                    self.ui_rx = None;
                    return;
                }
                _ => {}
            }
        }
    }

    fn frame(&mut self, event_loop: &ActiveEventLoop) {
        let cpu_start = Instant::now();
        // The sign-in and the download run on their own thread and go on
        // while the app is in the background; what they say is taken in
        // here, whether or not there is a window to draw it in.
        while let Some(e) = self.setup_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.take_setup(e);
        }
        self.watch_ui_download();
        self.watch_host();
        self.watch_official();
        let (Some(window), Some(g)) = (self.window.clone(), self.gfx.as_mut()) else {
            return;
        };
        let now = Instant::now();
        let dt = (now - self.last).as_secs_f32().min(0.25);
        self.worst = self.worst.max(dt * 1000.0);
        self.last = now;
        let size = window.inner_size();
        let fsize = (size.width as f32, size.height as f32);
        let mut insets = platform::safe_insets();
        // The keyboard covers the bottom: the menus keep above it.
        insets[3] = insets[3].max(platform::ime_height());
        self.menu.insets = insets;
        if let Some(s) = self.session.as_mut() {
            s.controls.touch.set_insets(insets);
            s.pump();
        }
        // The pause menu's choices the app carries out.
        if let Some(s) = self.session.as_mut() {
            if std::mem::take(&mut s.play.touch_settings) {
                s.controls.open_panel(crate::touch::popup::Panel::Settings);
            }
            if s.play.leave {
                if self.cfg.direct {
                    event_loop.exit();
                    return;
                }
                log::info!("leaving the world");
                self.session = None;
                self.renderer = None;
                self.menu.screen = Screen::Server;
                let _ = window.set_cursor_grab(CursorGrabMode::None);
                window.set_cursor_visible(true);
                self.grabbed = false;
            }
        }
        if let Some(why) = self.session.as_ref().and_then(|s| s.closed.clone()) {
            if self.cfg.direct {
                self.error = Some(anyhow!("disconnected: {why}"));
                event_loop.exit();
                return;
            }
            // Back to the server choice, with the reason.
            self.session = None;
            self.renderer = None;
            self.menu.screen = Screen::Server;
            self.menu.error = Some(format!("Disconnected: {why}"));
        }
        let (eye, yaw, pitch, ui) = match self.session.as_mut() {
            Some(s) => {
                if self.phone.is_some() {
                    s.controls.touch_seen = true;
                }
                if s.controls.pacings.is_empty() {
                    s.controls.pacings = g.pacings();
                }
                g.set_pacing(s.controls.touch.settings.pacing);
                crate::gfx::set_full_effects(
                    s.controls.touch.settings.effects == crate::touch::Effects::Full,
                );
                s.controls.update(dt, fsize, window.scale_factor() as f32);
                s.step(dt, fsize);
                let want = s.play.wants_pointer();
                if want != s.play.pointer_shown && !s.controls.touch_seen {
                    // The inventory or a page wants the pointer; closing it
                    // gives the mouse back to the camera.
                    let close = !want;
                    s.play.pointer_shown = want;
                    let w = window.clone();
                    if close {
                        let ok = w.set_cursor_grab(CursorGrabMode::Locked).is_ok()
                            || w.set_cursor_grab(CursorGrabMode::Confined).is_ok();
                        w.set_cursor_visible(!ok);
                        self.grabbed = ok;
                    } else {
                        let _ = w.set_cursor_grab(CursorGrabMode::None);
                        w.set_cursor_visible(true);
                        self.grabbed = false;
                    }
                }
                s.publish_pose();
                s.mesh_for(Duration::from_millis(6));
                let ui = s.ui(fsize);
                let (eye, yaw, pitch) = s.camera();
                (eye, yaw, pitch, ui)
            }
            None => (
                glam::Vec3::new(0.0, 100.0, 0.0),
                0.0,
                -0.3,
                self.menu.draw(fsize),
            ),
        };
        let mut ui = ui;
        if let Some(p) = &self.phone {
            p.draw(fsize, &mut ui);
        }
        let Some(surface) = g.surface.as_ref() else {
            return;
        };
        let format = surface.config.format;
        if self.format != Some(format) || self.renderer.is_none() {
            let mut r = Renderer::new(&g.device, format);
            r.fog = (self.cfg.view as f32 * 0.6, self.cfg.view as f32);
            self.renderer = Some(r);
            self.format = Some(format);
            // New renderer: every mesh and the atlas go in again.
            if let Some(s) = self.session.as_mut() {
                s.atlas_changed = true;
                let keys: Vec<_> = s.world.sections.keys().copied().collect();
                for k in keys {
                    s.dirty.add(k);
                }
            }
        }
        let r = self.renderer.as_mut().unwrap();
        if let Some(s) = self.session.as_mut() {
            // Fewer particles while the GPU is short of time (the world is
            // drawn at a lower resolution then).
            s.particles.set_quality(r.render_scale() as f32 / 100.0);
            s.upload(g, r);
        }
        if let Some(frame) = g.next_frame() {
            let view = frame.texture.create_view(&Default::default());
            r.render(
                &g.device,
                &g.queue,
                &view,
                (size.width.max(1), size.height.max(1)),
                eye,
                yaw,
                pitch,
                &ui,
            );
            window.pre_present_notify();
            g.queue.present(frame);
            self.frames += 1;
            if let Some(s) = self.session.as_mut() {
                let pf = &mut s.play.perf;
                pf.frame(dt * 1000.0);
                pf.cpu_ms = cpu_start.elapsed().as_secs_f32() * 1000.0;
                pf.gpu_ms = r.gpu_ms;
                pf.sections_drawn = r.drawn;
                pf.sections_meshed = r.mesh_count();
                pf.render_scale = r.render_scale();
                pf.particles = s.particles.live();
            }
            if !self.shown {
                self.shown = true;
                platform::first_frame();
            }
            device::frame_hint(cpu_start.elapsed(), device::cap_from_arg(self.cfg.fps));
        }
        if self.fps_at.elapsed() >= Duration::from_secs(2) {
            if let Some(s) = &self.session {
                let fps = self.frames as f32 / self.fps_at.elapsed().as_secs_f32();
                let p = s.controls.pos;
                let text = format!(
                    "{fps:.0} fps (worst frame {:.0} ms), {} sections drawn of {}, {} particles ({} us), at {:.0} {:.0} {:.0}",
                    self.worst,
                    r.drawn,
                    r.mesh_count(),
                    s.particles.live(),
                    s.particles.cost_us.0 + s.particles.cost_us.1,
                    p[0],
                    p[1],
                    p[2]
                );
                let thermal = device::thermal_status()
                    .map(|t| format!(", thermal {}", device::thermal_name(t)))
                    .unwrap_or_default();
                log::info!("{text}{thermal}");
                window.set_title(&format!("Aerie - {text}"));
            }
            self.frames = 0;
            self.worst = 0.0;
            self.fps_at = Instant::now();
        }
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        // Android: the window is new every time the app comes back.
        log::info!("back in the foreground");
        let mut attributes = Window::default_attributes().with_title("Aerie");
        if let Some((w, h)) = self.cfg.phone {
            attributes = attributes.with_inner_size(winit::dpi::LogicalSize::new(w, h));
        }
        let window = match event_loop.create_window(attributes) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                self.error = Some(anyhow!("window: {e}"));
                event_loop.exit();
                return;
            }
        };
        let r = match self.gfx.as_mut() {
            Some(g) => g.resume(&window),
            None => Gfx::for_window(self.display.clone(), window.clone()).map(|g| {
                self.gfx = Some(g);
            }),
        };
        if let Err(e) = r {
            self.error = Some(e);
            event_loop.exit();
            return;
        }
        self.menu.dark = window.theme() == Some(winit::window::Theme::Dark);
        window.request_redraw();
        self.window = Some(window);
    }

    fn suspended(&mut self, _: &ActiveEventLoop) {
        log::info!("in the background: the sign-in and the download go on");
        // The surface goes with the window; the device stays.
        if let Some(g) = self.gfx.as_mut() {
            g.suspend();
        }
        self.window = None;
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::ThemeChanged(theme) => {
                self.menu.dark = theme == winit::window::Theme::Dark;
            }
            WindowEvent::Resized(size) => {
                if let Some(g) = self.gfx.as_mut() {
                    g.resize(size);
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.cursor = (position.x as f32, position.y as f32);
                if let Some(p) = self.phone.as_mut() {
                    for (phase, id, at) in p.moved(self.cursor) {
                        self.finger(phase, id, at);
                    }
                }
            }
            WindowEvent::MouseInput { state, button, .. } if self.phone.is_some() => {
                let down = state == ElementState::Pressed;
                let events = self
                    .phone
                    .as_mut()
                    .unwrap()
                    .button(button, down, self.cursor);
                for (phase, id, at) in events {
                    self.finger(phase, id, at);
                }
            }
            WindowEvent::CursorLeft { .. } if self.phone.is_some() => {
                for (phase, id, at) in self.phone.as_mut().unwrap().lift_all() {
                    self.finger(phase, id, at);
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                let down = event.state == ElementState::Pressed;
                // Typing in the chat takes every key.
                if let Some(s) = self.session.as_mut()
                    && s.playing
                    && let Some(line) = s.play.chat_input.as_mut()
                {
                    if down {
                        match event.logical_key {
                            Key::Named(NamedKey::Enter) => s.play.send_chat(),
                            Key::Named(NamedKey::Escape) => s.play.chat_input = None,
                            Key::Named(NamedKey::Backspace) => {
                                line.pop();
                            }
                            _ => {
                                for c in event.text.iter().flat_map(|t| t.chars()) {
                                    if !c.is_control() && line.chars().count() < 256 {
                                        line.push(c);
                                    }
                                }
                            }
                        }
                    }
                    return;
                }
                if let Some(s) = self.session.as_mut() {
                    if down
                        && s.playing
                        && !s.play.wants_pointer()
                        && let Key::Named(NamedKey::Enter) | Key::Character(_) = &event.logical_key
                        && matches!(
                            event.physical_key,
                            PhysicalKey::Code(KeyCode::Enter | KeyCode::KeyT | KeyCode::Slash)
                        )
                    {
                        let start = if event.physical_key == PhysicalKey::Code(KeyCode::Slash) {
                            "/"
                        } else {
                            ""
                        };
                        s.play.open_chat(start);
                        s.controls.release_keys();
                        return;
                    }
                    if let PhysicalKey::Code(code) = event.physical_key {
                        if code == KeyCode::Escape && down && s.play.page.is_some() {
                            s.play.dismiss_page();
                        } else if code == KeyCode::Escape && down && s.play.inventory_open {
                            s.play.inventory_open = false;
                            s.play.picked = None;
                        } else if code == KeyCode::Escape && down && s.playing {
                            // The pause menu, or back to the game from it.
                            s.play.paused = !s.play.paused;
                            s.controls.release_keys();
                        } else if code == KeyCode::Escape && down {
                            self.grab(false);
                            if let Some(p) = self.phone.as_mut() {
                                for (phase, id, at) in p.lift_all() {
                                    self.finger(phase, id, at);
                                }
                            }
                        } else {
                            s.controls.key(code, down);
                        }
                    }
                } else if down {
                    let mut action = None;
                    match event.logical_key {
                        Key::Named(NamedKey::Enter) => action = self.menu.enter(),
                        Key::Named(NamedKey::Backspace) => self.menu.backspace(),
                        _ => {
                            for c in event.text.iter().flat_map(|t| t.chars()) {
                                self.menu.type_char(c);
                            }
                        }
                    }
                    if let Some(a) = action {
                        self.act(a);
                    }
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let down = state == ElementState::Pressed;
                let left = button == MouseButton::Left;
                if let Some(s) = self.session.as_mut() {
                    if self.grabbed && s.playing && !s.play.inventory_open {
                        // Left breaks while held, right places, middle picks.
                        match button {
                            MouseButton::Left | MouseButton::Right => {
                                s.controls.mouse_button(left, down)
                            }
                            MouseButton::Middle => s.controls.mouse_pick(down),
                            _ => {}
                        }
                        return;
                    }
                    if !down {
                        s.controls.release_mouse();
                        return;
                    }
                    // A panel over the controls takes the click, then the HUD.
                    let (taken, link) = s.controls.click(self.cursor);
                    if let Some(link) = link {
                        self.act(Action::OpenLink(link));
                    } else if !taken && !(s.playing && s.play.press(self.cursor)) {
                        self.grab(true);
                    }
                } else if !down {
                } else if let Some(a) = self.menu.press(self.cursor) {
                    self.act(a);
                }
            }
            WindowEvent::MouseWheel { delta, .. } if self.session.is_some() => {
                let l = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y,
                    MouseScrollDelta::PixelDelta(p) => p.y as f32 / 40.0,
                };
                if let Some(s) = self.session.as_mut() {
                    s.controls.scroll(l);
                }
            }
            WindowEvent::Touch(t) => {
                let phase = match t.phase {
                    TouchPhase::Started => 0,
                    TouchPhase::Moved => 1,
                    _ => 2,
                };
                self.finger(phase, t.id, (t.location.x as f32, t.location.y as f32));
            }
            WindowEvent::RedrawRequested => self.frame(event_loop),
            _ => {}
        }
    }

    fn device_event(&mut self, _: &ActiveEventLoop, _: winit::event::DeviceId, event: DeviceEvent) {
        if let DeviceEvent::MouseMotion { delta } = event
            && self.grabbed
            && let Some(s) = self.session.as_mut()
        {
            s.controls.mouse(delta.0 as f32, delta.1 as f32);
        }
    }

    fn about_to_wait(&mut self, _: &ActiveEventLoop) {
        if self.window.is_none() {
            while let Some(e) = self.setup_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
                self.take_setup(e);
            }
        }
        self.sync_platform();
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }
}

/// The light at `p` as vertex light: its section's, or full sky where no
/// section was meshed (open air).
fn light_at(light: &HashMap<(i32, i32, i32), Arc<crate::mesh::Coarse>>, p: glam::Vec3) -> [u8; 4] {
    let c = p.floor().as_ivec3();
    let k = (c.x.div_euclid(32), c.y.div_euclid(32), c.z.div_euclid(32));
    match light.get(&k) {
        Some(l) => crate::mesh::coarse_vertex(
            l,
            c.x.rem_euclid(32),
            c.y.rem_euclid(32),
            c.z.rem_euclid(32),
        ),
        None => crate::mesh::FULL_SKY,
    }
}

/// The time each part of a frame's upload takes, summed over frames and
/// logged every 120 (`AERIE_UPLOAD_PROF`).
#[derive(Default)]
struct ProfSums {
    frames: u32,
    parts: Vec<(&'static str, f64)>,
}

struct Prof {
    on: bool,
    last: Instant,
    parts: Vec<(&'static str, f64)>,
}

impl Prof {
    fn start() -> Self {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        Prof {
            on: *ON.get_or_init(|| std::env::var_os("AERIE_UPLOAD_PROF").is_some()),
            last: Instant::now(),
            parts: Vec::new(),
        }
    }

    fn mark(&mut self, name: &'static str) {
        if self.on {
            let now = Instant::now();
            self.parts
                .push((name, (now - self.last).as_secs_f64() * 1000.0));
            self.last = now;
        }
    }

    fn done(self, sums: &mut ProfSums) {
        if !self.on {
            return;
        }
        for (name, ms) in self.parts {
            match sums.parts.iter_mut().find(|p| p.0 == name) {
                Some(p) => p.1 += ms,
                None => sums.parts.push((name, ms)),
            }
        }
        sums.frames += 1;
        if sums.frames == 120 {
            let n = sums.frames as f64;
            let line: Vec<String> = sums
                .parts
                .iter()
                .map(|(k, v)| format!("{k} {:.3}", v / n))
                .collect();
            log::info!("upload ms/frame: {}", line.join(", "));
            *sums = ProfSums::default();
        }
    }
}

//! The client's main loop: the window (and its comings and goings on
//! Android), what the connection says, the meshes, and the frame.

use std::{
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

use aerie_assets::pack::Pack;
use anyhow::{Context, Result, anyhow};
use winit::{
    application::ApplicationHandler,
    event::{DeviceEvent, ElementState, MouseScrollDelta, TouchPhase, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    keyboard::{KeyCode, PhysicalKey},
    window::{CursorGrabMode, Window, WindowId},
};

use crate::blocks::Blocks;
use crate::config::Config;
use crate::gfx::{Gfx, Renderer, render_to_pixels};
use crate::input::Controls;
use crate::mesh::{self, Mesh};
use crate::net::{self, Event, Pose};
use crate::world::{Dirty, Section, World, with_neighbours};

/// The camera is this far above the position the server gives (feet).
const EYE_HEIGHT: f64 = 1.6;

/// Everything the client knows, apart from the GPU.
pub struct Session {
    pub world: World,
    pub blocks: Blocks,
    dirty: Dirty,
    pub controls: Controls,
    rx: mpsc::Receiver<Event>,
    pose: Arc<Mutex<Pose>>,
    /// Meshes built and not yet given to the renderer (`None`: remove).
    pub ready: Vec<((i32, i32, i32), Option<Mesh>)>,
    pub atlas_changed: bool,
    pub joined: bool,
    pub closed: Option<String>,
    pub chunks: usize,
    pub last_chunk: Instant,
    follow_spawn: bool,
}

impl Session {
    pub fn start(cfg: &Config, assets: Option<Pack>) -> Result<Self> {
        let server = std::net::ToSocketAddrs::to_socket_addrs(cfg.server.as_str())
            .with_context(|| format!("the server address {}", cfg.server))?
            .next()
            .ok_or_else(|| anyhow!("no address for {}", cfg.server))?;
        let mut controls = Controls::new();
        if let Some((p, yaw, pitch)) = cfg.at {
            controls.pos = p;
            controls.yaw = yaw;
            controls.pitch = pitch;
            controls.moved = true;
        }
        let pose = Arc::new(Mutex::new(Pose {
            pos: controls.pos,
            yaw: controls.yaw,
            pitch: controls.pitch,
        }));
        let rx = net::start(
            net::Options {
                server,
                name: cfg.name.clone(),
                view_radius: cfg.view,
            },
            pose.clone(),
        );
        Ok(Self {
            world: World::default(),
            blocks: Blocks::new(assets),
            dirty: Dirty::default(),
            follow_spawn: cfg.at.is_none(),
            controls,
            rx,
            pose,
            ready: Vec::new(),
            atlas_changed: false,
            joined: false,
            closed: None,
            chunks: 0,
            last_chunk: Instant::now(),
        })
    }

    /// Takes in what the connection has said.
    pub fn pump(&mut self) {
        while let Ok(e) = self.rx.try_recv() {
            match e {
                Event::BlockTypes(b) => {
                    self.blocks.update(&b);
                    self.atlas_changed |= self.blocks.build_atlas();
                    let keys: Vec<_> = self.world.sections.keys().copied().collect();
                    for k in keys {
                        self.dirty.add(k);
                    }
                }
                Event::Chunk(c) => match Section::decode(c.data.as_ref().map(|d| as_bytes(d))) {
                    Ok(s) => {
                        let k = (c.x, c.y, c.z);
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
                    let gone = self.world.remove_where(|k| k.0 == x && k.2 == z);
                    self.forget(gone);
                }
                Event::UnloadSection { x, y, z } => {
                    let gone = self.world.remove_where(|k| *k == (x, y, z));
                    self.forget(gone);
                }
                Event::Clear => {
                    let gone = self.world.remove_where(|_| true);
                    self.forget(gone);
                }
                Event::SetBlock(b) => {
                    if let Some(k) = self.world.set_block(b.x, b.y, b.z, b.block_id as u16) {
                        for n in with_neighbours(k) {
                            self.dirty.add(n);
                        }
                    }
                }
                Event::Teleport(p) => {
                    if self.follow_spawn && !self.controls.moved {
                        self.controls.pos = [p[0], p[1] + EYE_HEIGHT, p[2]];
                    }
                }
                Event::Joined => self.joined = true,
                Event::Closed(why) => self.closed = Some(why),
            }
        }
    }

    fn forget(&mut self, gone: Vec<(i32, i32, i32)>) {
        for k in gone {
            self.ready.push((k, None));
            for n in with_neighbours(k) {
                if self.world.sections.contains_key(&n) {
                    self.dirty.add(n);
                }
            }
        }
    }

    /// Builds meshes for at most `budget`; the nearest sections first.
    pub fn mesh_for(&mut self, budget: Duration) {
        let t = Instant::now();
        while t.elapsed() < budget {
            let Some(k) = self.dirty.take_nearest(self.controls.pos) else {
                break;
            };
            self.ready
                .push((k, mesh::build(&self.world, &self.blocks, k)));
        }
    }

    pub fn idle(&self) -> bool {
        self.dirty.is_empty()
    }

    /// Tells the connection where the camera is.
    pub fn publish_pose(&self) {
        *self.pose.lock().unwrap() = Pose {
            pos: self.controls.pos,
            yaw: self.controls.yaw,
            pitch: self.controls.pitch,
        };
    }

    /// Gives the renderer the atlas and the meshes that are ready.
    pub fn upload(&mut self, g: &Gfx, r: &mut Renderer) {
        if self.atlas_changed && !self.blocks.atlas.is_empty() {
            r.set_atlas(
                &g.device,
                &g.queue,
                &self.blocks.atlas,
                self.blocks.atlas_size,
            );
            self.atlas_changed = false;
        }
        for (k, m) in self.ready.drain(..) {
            r.set_mesh(&g.device, k, m.as_ref());
        }
    }
}

fn as_bytes(v: &[i8]) -> &[u8] {
    bytemuck::cast_slice(v)
}

pub fn open_assets(cfg: &Config) -> Option<Pack> {
    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    candidates.extend(cfg.assets.clone());
    candidates.extend(Pack::default_path());
    candidates.push("Assets.zip".into());
    for c in candidates {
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

/// `--screenshot`: no window, one frame.
pub fn screenshot(cfg: &Config) -> Result<()> {
    let shot = cfg.shot.as_ref().unwrap();
    let mut s = Session::start(cfg, open_assets(cfg))?;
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
    // `--at`, or where the server put the player.
    let (eye, yaw, pitch) = (s.controls.eye(), s.controls.yaw, s.controls.pitch);
    let px = render_to_pixels(&g, &mut r, shot.size, eye, yaw, pitch)?;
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
    let assets = open_assets(&cfg);
    let session = Session::start(&cfg, assets)?;
    let mut app = App {
        cfg,
        display: event_loop.owned_display_handle(),
        window: None,
        gfx: None,
        renderer: None,
        format: None,
        session,
        frames: 0,
        fps_at: Instant::now(),
        last: Instant::now(),
        grabbed: false,
        error: None,
    };
    event_loop.run_app(&mut app)?;
    match app.error {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

struct App {
    cfg: Config,
    display: winit::event_loop::OwnedDisplayHandle,
    window: Option<Arc<Window>>,
    gfx: Option<Gfx>,
    renderer: Option<Renderer>,
    format: Option<wgpu::TextureFormat>,
    session: Session,
    frames: u32,
    fps_at: Instant,
    last: Instant,
    grabbed: bool,
    error: Option<anyhow::Error>,
}

impl App {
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

    fn frame(&mut self, event_loop: &ActiveEventLoop) {
        let (Some(window), Some(g)) = (self.window.clone(), self.gfx.as_mut()) else {
            return;
        };
        let now = Instant::now();
        let dt = (now - self.last).as_secs_f32().min(0.25);
        self.last = now;
        let size = window.inner_size();
        let fsize = (size.width as f32, size.height as f32);
        let s = &mut self.session;
        s.pump();
        if let Some(why) = &s.closed {
            self.error = Some(anyhow!("disconnected: {why}"));
            event_loop.exit();
            return;
        }
        s.controls.update(dt, fsize);
        s.publish_pose();
        s.mesh_for(Duration::from_millis(6));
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
            s.atlas_changed = true;
            let keys: Vec<_> = s.world.sections.keys().copied().collect();
            for k in keys {
                s.dirty.add(k);
            }
        }
        let r = self.renderer.as_mut().unwrap();
        s.upload(g, r);
        if let Some(frame) = g.next_frame() {
            let view = frame.texture.create_view(&Default::default());
            let ui = s.controls.ui(fsize);
            r.render(
                &g.device,
                &g.queue,
                &view,
                (size.width.max(1), size.height.max(1)),
                s.controls.eye(),
                s.controls.yaw,
                s.controls.pitch,
                &ui,
            );
            window.pre_present_notify();
            g.queue.present(frame);
            self.frames += 1;
        }
        if self.fps_at.elapsed() >= Duration::from_secs(2) {
            let fps = self.frames as f32 / self.fps_at.elapsed().as_secs_f32();
            let p = s.controls.pos;
            let text = format!(
                "{fps:.0} fps, {} sections drawn of {}, at {:.0} {:.0} {:.0}",
                r.drawn,
                r.mesh_count(),
                p[0],
                p[1],
                p[2]
            );
            log::info!("{text}");
            window.set_title(&format!("Aerie - {text}"));
            self.frames = 0;
            self.fps_at = Instant::now();
        }
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        // Android: the window is new every time the app comes back.
        let window =
            match event_loop.create_window(Window::default_attributes().with_title("Aerie")) {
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
        window.request_redraw();
        self.window = Some(window);
    }

    fn suspended(&mut self, _: &ActiveEventLoop) {
        // The surface goes with the window; the device stays.
        if let Some(g) = self.gfx.as_mut() {
            g.suspend();
        }
        self.window = None;
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                if let Some(g) = self.gfx.as_mut() {
                    g.resize(size);
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if let PhysicalKey::Code(code) = event.physical_key {
                    let down = event.state == ElementState::Pressed;
                    if code == KeyCode::Escape && down {
                        self.grab(false);
                    }
                    self.session.controls.key(code, down);
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                ..
            } => self.grab(true),
            WindowEvent::MouseWheel { delta, .. } => {
                let l = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y,
                    MouseScrollDelta::PixelDelta(p) => p.y as f32 / 40.0,
                };
                self.session.controls.scroll(l);
            }
            WindowEvent::Touch(t) => {
                let size = self
                    .window
                    .as_ref()
                    .map(|w| w.inner_size())
                    .unwrap_or_default();
                let phase = match t.phase {
                    TouchPhase::Started => 0,
                    TouchPhase::Moved => 1,
                    _ => 2,
                };
                self.session.controls.touch(
                    phase,
                    t.id,
                    (t.location.x as f32, t.location.y as f32),
                    (size.width as f32, size.height as f32),
                );
            }
            WindowEvent::RedrawRequested => self.frame(event_loop),
            _ => {}
        }
    }

    fn device_event(&mut self, _: &ActiveEventLoop, _: winit::event::DeviceId, event: DeviceEvent) {
        if let DeviceEvent::MouseMotion { delta } = event
            && self.grabbed
        {
            self.session.controls.mouse(delta.0 as f32, delta.1 as f32);
        }
    }

    fn about_to_wait(&mut self, _: &ActiveEventLoop) {
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }
}

//! The GPU: finding a device (Vulkan first, OpenGL ES as the fallback), the
//! surface that comes and goes with an Android window, and the renderer that
//! draws the terrain into any colour target.

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::{Result, anyhow, bail};
use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec3, Vec4};
use winit::event_loop::OwnedDisplayHandle;
use winit::window::Window;

use crate::dynres::{DynamicResolution, Pace};
use crate::gputime::GpuTimer;
use crate::mesh::{Mesh, Vertex};
use crate::upload::Uploads;

pub const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
const SKY: [f64; 3] = [0.45, 0.65, 0.95];

/// The backends to try, in order. Vulkan leads on every platform that has
/// it; OpenGL ES covers phones whose Vulkan driver does not work out.
fn backend_order() -> Vec<wgpu::Backends> {
    if let Ok(v) = std::env::var("AERIE_BACKEND") {
        let b = match v.to_ascii_lowercase().as_str() {
            "vulkan" => wgpu::Backends::VULKAN,
            "gl" | "gles" => wgpu::Backends::GL,
            _ => wgpu::Backends::all(),
        };
        return vec![b];
    }
    if cfg!(target_os = "android") {
        vec![wgpu::Backends::VULKAN, wgpu::Backends::GL]
    } else {
        vec![wgpu::Backends::PRIMARY, wgpu::Backends::GL]
    }
}

/// Android: the GPU the Vulkan driver would give, asked before any device or surface exists.
/// Adapted from the MIT snapshot's renderer (THIRD_PARTY_NOTICES.md).
#[cfg(target_os = "android")]
fn vulkan_gpu_name(display: &OwnedDisplayHandle) -> Option<String> {
    let mut desc = wgpu::InstanceDescriptor::new_with_display_handle(Box::new(display.clone()));
    desc.backends = wgpu::Backends::VULKAN;
    let instance = wgpu::Instance::new(desc);
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .ok()?;
    Some(adapter.get_info().name)
}

/// PowerVR Rogue GPUs (GE8320 and the like) have Vulkan drivers that die on the first submit or
/// draw terrain in pieces; OpenGL ES works on them. Idea and device family from the MIT snapshot
/// (THIRD_PARTY_NOTICES.md), rewritten here.
#[cfg(target_os = "android")]
fn rogue_vulkan_is_broken(gpu: &str) -> bool {
    gpu.contains("PowerVR Rogue")
}

/// The device, and the surface of the window when there is one.
pub struct Gfx {
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub surface: Option<Surface>,
}

pub struct Surface {
    surface: wgpu::Surface<'static>,
    pub config: wgpu::SurfaceConfiguration,
    /// The present modes the surface can do.
    modes: Vec<wgpu::PresentMode>,
}

fn limits_for(adapter: &wgpu::Adapter) -> wgpu::Limits {
    // What a phone's OpenGL ES can give is the floor.
    wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits())
}

fn open_device(adapter: &wgpu::Adapter) -> Result<(wgpu::Device, wgpu::Queue)> {
    log::info!(
        "GPU timestamps: {}",
        if GpuTimer::features(adapter).is_empty() {
            "not offered"
        } else {
            "offered"
        }
    );
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("aerie"),
        required_features: GpuTimer::features(adapter),
        required_limits: limits_for(adapter),
        ..Default::default()
    }))
    .map_err(|e| anyhow!("opening the device: {e}"))
}

impl Gfx {
    /// A device that presents to `window`, on the first backend that works.
    pub fn for_window(display: OwnedDisplayHandle, window: Arc<Window>) -> Result<Self> {
        let mut why = Vec::new();
        #[allow(unused_mut)]
        let mut order = backend_order();
        #[cfg(target_os = "android")]
        if std::env::var_os("AERIE_BACKEND").is_none()
            && vulkan_gpu_name(&display).is_some_and(|n| rogue_vulkan_is_broken(&n))
        {
            log::warn!("a PowerVR Rogue GPU: OpenGL ES first");
            order = vec![wgpu::Backends::GL, wgpu::Backends::VULKAN];
        }
        for backends in order {
            match Self::try_window(&display, &window, backends) {
                Ok(g) => return Ok(g),
                Err(e) => {
                    log::warn!("{backends:?}: {e}");
                    why.push(format!("{backends:?}: {e}"));
                }
            }
        }
        bail!("no graphics driver worked ({})", why.join("; "))
    }

    fn try_window(
        display: &OwnedDisplayHandle,
        window: &Arc<Window>,
        backends: wgpu::Backends,
    ) -> Result<Self> {
        let mut desc = wgpu::InstanceDescriptor::new_with_display_handle(Box::new(display.clone()));
        desc.backends = backends;
        let instance = wgpu::Instance::new(desc);
        let surface = instance.create_surface(window.clone())?;
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: Some(&surface),
            ..Default::default()
        }))
        .map_err(|e| anyhow!("no adapter: {e}"))?;
        let info = adapter.get_info();
        log::info!("GPU: {} ({:?})", info.name, info.backend);
        let (device, queue) = open_device(&adapter)?;
        let mut g = Self {
            instance,
            adapter,
            device,
            queue,
            surface: None,
        };
        g.attach(surface, window.inner_size())?;
        Ok(g)
    }

    /// A device without a window, for screenshots; software adapters count.
    pub fn headless() -> Result<Self> {
        let mut why = Vec::new();
        for backends in backend_order() {
            let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
            desc.backends = backends;
            let instance = wgpu::Instance::new(desc);
            let adapters = pollster::block_on(instance.enumerate_adapters(backends));
            let best = adapters
                .into_iter()
                .min_by_key(|a| match a.get_info().device_type {
                    wgpu::DeviceType::DiscreteGpu => 0,
                    wgpu::DeviceType::IntegratedGpu => 1,
                    wgpu::DeviceType::Cpu => 2,
                    _ => 3,
                });
            let Some(adapter) = best else {
                why.push(format!("{backends:?}: no adapter"));
                continue;
            };
            let info = adapter.get_info();
            log::info!("GPU: {} ({:?})", info.name, info.backend);
            match open_device(&adapter) {
                Ok((device, queue)) => {
                    return Ok(Self {
                        instance,
                        adapter,
                        device,
                        queue,
                        surface: None,
                    });
                }
                Err(e) => why.push(format!("{backends:?}: {e}")),
            }
        }
        bail!("no graphics device ({})", why.join("; "))
    }

    /// A new surface for a window (again, after Android took the old one).
    pub fn resume(&mut self, window: &Arc<Window>) -> Result<()> {
        let surface = self.instance.create_surface(window.clone())?;
        self.attach(surface, window.inner_size())
    }

    /// The window is gone: let go of its surface.
    pub fn suspend(&mut self) {
        self.surface = None;
    }

    fn attach(
        &mut self,
        surface: wgpu::Surface<'static>,
        size: winit::dpi::PhysicalSize<u32>,
    ) -> Result<()> {
        let caps = surface.get_capabilities(&self.adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(wgpu::TextureFormat::is_srgb)
            .or_else(|| caps.formats.first().copied())
            .ok_or_else(|| anyhow!("the surface has no format"))?;
        let present_mode = first_present_mode(&caps.present_modes);
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode,
            desired_maximum_frame_latency: 2,
            color_space: Default::default(),
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
        };
        surface.configure(&self.device, &config);
        self.surface = Some(Surface {
            surface,
            config,
            modes: caps.present_modes,
        });
        Ok(())
    }

    /// The frame pacings the surface offers (Fifo first).
    pub fn pacings(&self) -> Vec<crate::touch::Pacing> {
        let Some(s) = &self.surface else {
            return Vec::new();
        };
        crate::touch::Pacing::ALL
            .into_iter()
            .filter(|p| s.modes.contains(&present_mode(*p)))
            .collect()
    }

    /// Hands frames to the screen as `p` says, when the surface can (else
    /// as before).
    pub fn set_pacing(&mut self, p: crate::touch::Pacing) {
        let Some(s) = &mut self.surface else { return };
        let mode = present_mode(p);
        if s.config.present_mode == mode || !s.modes.contains(&mode) {
            return;
        }
        log::info!("frame pacing: {mode:?}");
        s.config.present_mode = mode;
        s.surface.configure(&self.device, &s.config);
    }

    pub fn resize(&mut self, size: winit::dpi::PhysicalSize<u32>) {
        if let Some(s) = &mut self.surface
            && size.width > 0
            && size.height > 0
        {
            s.config.width = size.width;
            s.config.height = size.height;
            s.surface.configure(&self.device, &s.config);
        }
    }

    /// The next frame to draw to, or `None` when there is nothing to draw to
    /// now (the window is hidden, the surface is being replaced).
    pub fn next_frame(&mut self) -> Option<wgpu::SurfaceTexture> {
        let s = self.surface.as_mut()?;
        match s.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t) => Some(t),
            wgpu::CurrentSurfaceTexture::Suboptimal(t) => {
                drop(t);
                s.surface.configure(&self.device, &s.config);
                None
            }
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                s.surface.configure(&self.device, &s.config);
                None
            }
            _ => None,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Globals {
    view_proj: [[f32; 4]; 4],
    inv_view_proj: [[f32; 4]; 4],
    atlas: [f32; 4],
    cam: [f32; 4],
    // The scene lighting (`shader.wgsl`), colours sRGB.
    sun_dir: [f32; 4],
    sunlight: [f32; 4],
    amb_front: [f32; 4],
    amb_back: [f32; 4],
    fog_top: [f32; 4],
    fog_front: [f32; 4],
    fog_back: [f32; 4],
    fog: [f32; 4],
    sky_top: [f32; 4],
    sky_sunset: [f32; 4],
    sun_glow: [f32; 4],
    moon_glow: [f32; 4],
    sky_misc: [f32; 4],
    cloud_colors: [[f32; 4]; 4],
    cloud_offsets: [f32; 4],
    moon_color: [f32; 4],
    sun_color: [f32; 4],
    // Cloud layers in use, stars shown (0/1).
    sky_flags: [f32; 4],
    // World to the sun's shadow map (clip space).
    shadow_vp: [[f32; 4]; 4],
    // On (0/1), one texel in uv, strength, unused.
    shadow: [f32; 4],
    // World to clip for first person: the view with its own projection.
    fp_vp: [[f32; 4]; 4],
    // The point lights: place (xyz), then colour (rgb, block light levels).
    lights: [[f32; 4]; 2 * MAX_LIGHTS],
    // How many lights.
    light_count: [f32; 4],
    // The weather's colour filter (rgb).
    color_filter: [f32; 4],
    // World to clip for the character preview (the inventory's panel).
    preview_vp: [[f32; 4]; 4],
    // The mood fog: height falloff, global density (0: none), its density
    // at the viewer, unused.
    mood_fog: [f32; 4],
    // World to the far shadow cascade (`shadow_vp` is the near one).
    shadow_vp1: [[f32; 4]; 4],
}

/// The most point lights drawn (the nearest to the eye).
pub const MAX_LIGHTS: usize = 8;

/// A light that moves: a held torch, a glowing dropped item.
#[derive(Clone, Copy, Debug)]
pub struct PointLight {
    pub at: Vec3,
    /// Block light levels, 0..=15 each.
    pub color: [u8; 3],
}

/// First person's vertical field of view, in degrees (its own projection,
/// independent of the world's): the world's default, so the arms keep the
/// proportions they have in the animations (a wider one stretches the
/// forearm across the corner of the screen).
const FP_FOV: f32 = 70.0;

/// The sun's shadow map: one square covering this far around the eye
/// (each way), in blocks, and its size in texels.
const SHADOW_REACH: f32 = 80.0;
/// The near cascade's reach (each way): the same texels over a smaller
/// square, for sharp shadows close by (spec client-24 3.2).
const SHADOW_NEAR_REACH: f32 = 24.0;
const SHADOW_SIZE: u32 = if cfg!(target_os = "android") {
    1024
} else {
    2048
};
/// How much of all the light a full shadow takes away (the official
/// client leaves a floor of light in shadow, spec client-24 3.2).
const SHADOW_STRENGTH: f32 = 0.6;

/// Sun shadows on unless `AERIE_NO_SHADOWS` is set.
pub fn shadows_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    full_effects() && *ON.get_or_init(|| std::env::var_os("AERIE_NO_SHADOWS").is_none())
}

static FULL_EFFECTS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// Draws the costly parts of the world look (bloom, sunshafts, shadows) or
/// not: the player's "Effects" setting.
pub fn set_full_effects(on: bool) {
    FULL_EFFECTS.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn full_effects() -> bool {
    FULL_EFFECTS.load(std::sync::atomic::Ordering::Relaxed)
}

/// The sky's pictures' colours and places this frame (spec client-21).
#[derive(Clone, Copy, Debug, Default)]
pub struct SkyLook {
    /// Each layer's colour (sRGB), alpha times the layer's fade.
    pub cloud_colors: [[f32; 4]; 4],
    pub cloud_offsets: [f32; 4],
    pub cloud_count: u32,
    pub moon_color: [f32; 4],
    pub stars: bool,
}

fn v4(v: [f32; 3], w: f32) -> [f32; 4] {
    [v[0], v[1], v[2], w]
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct UiVertex {
    pub pos: [f32; 2],
    /// Where in the UI atlas (`ui::atlas`) the coverage comes from.
    pub uv: [f32; 2],
    pub color: [f32; 4],
}

impl UiVertex {
    /// A point of a flat shape: the solid block of the atlas.
    #[allow(dead_code)]
    pub fn flat(pos: [f32; 2], color: [f32; 4]) -> Self {
        Self {
            pos,
            uv: crate::ui::atlas::WHITE_UV,
            color,
        }
    }
}

struct GpuMesh {
    vb: wgpu::Buffer,
    ib: wgpu::Buffer,
    count: u32,
    /// The first `opaque` indices are drawn without the alpha test, the
    /// ones up to `cutout` with it, then small details only near up to
    /// `fluid`, then fluid faces (blended, last).
    opaque: u32,
    cutout: u32,
    fluid: u32,
    center: Vec3,
}

/// The cracks' blend: src x dst + dst x (1 - src alpha), the target's
/// alpha kept (see `fs_decal`).
const OVERLAY_BLEND: wgpu::BlendState = wgpu::BlendState {
    color: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::Dst,
        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
        operation: wgpu::BlendOperation::Add,
    },
    alpha: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::Zero,
        dst_factor: wgpu::BlendFactor::One,
        operation: wgpu::BlendOperation::Add,
    },
};

/// Alpha blending that leaves the target's alpha alone: the scene's alpha
/// is the bloom's mask (see `bloom.wgsl`).
pub const KEEP_ALPHA: wgpu::BlendState = wgpu::BlendState {
    color: wgpu::BlendState::ALPHA_BLENDING.color,
    alpha: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::Zero,
        dst_factor: wgpu::BlendFactor::One,
        operation: wgpu::BlendOperation::Add,
    },
};

/// How far (to a section's middle) the small details are drawn, in blocks.
const DETAIL_DISTANCE: f32 = 56.0;

/// What it takes to draw the world into a colour target of one format.
pub struct Renderer {
    pipeline: wgpu::RenderPipeline,
    /// The same with the alpha test, for faces with transparent parts.
    cutout_pipeline: wgpu::RenderPipeline,
    /// The two above, also writing the occlusion's mask.
    pipeline_ao: wgpu::RenderPipeline,
    cutout_ao: wgpu::RenderPipeline,
    /// Fluid faces: blended over what is drawn, without writing depth.
    fluid_pipeline: wgpu::RenderPipeline,
    /// Marks the glowing fluids in the bloom's mask (alpha only).
    fluid_glow_pipeline: wgpu::RenderPipeline,
    /// Cracks over blocks being broken, and this frame's quads of them.
    decal_pipeline: wgpu::RenderPipeline,
    decals: QuadStream,
    outline_pipeline: wgpu::RenderPipeline,
    outline: QuadStream,
    /// Creatures, players, dropped items: drawn like cutout terrain.
    entities: QuadStream,
    /// The own arms and held item in first person, over everything.
    first_person: QuadStream,
    fp_pipeline: wgpu::RenderPipeline,
    /// The own player in the inventory's character panel: drawn last, over
    /// the interface, in its rectangle (pixels: x, y, width, height) with
    /// its own camera and depth.
    preview: QuadStream,
    preview_pipeline: wgpu::RenderPipeline,
    /// The own player in first person: only its shadow is cast.
    own_shadow: QuadStream,
    /// Frames drawn, and where the last shadow map was drawn from.
    shadow_tick: u32,
    /// Where each cascade was last drawn from.
    last_shadow_vp: [Option<Mat4>; 2],
    preview_at: Option<([u32; 4], Mat4)>,
    preview_depth: Option<(wgpu::TextureView, (u32, u32))>,
    ui_pipeline: wgpu::RenderPipeline,
    /// The UI atlas: its texture, the group it is bound in and the version
    /// of the pixels that went up.
    ui_tex: wgpu::Texture,
    ui_bind: wgpu::BindGroup,
    ui_version: u64,
    /// The touch controls' pictures and the version that went up.
    icon_tex: wgpu::Texture,
    icon_version: u64,
    /// The interface documents' pictures (uidoc) and the version that went up.
    doc_tex: wgpu::Texture,
    doc_version: u64,
    layout: wgpu::BindGroupLayout,
    globals: wgpu::Buffer,
    sampler: wgpu::Sampler,
    bind: Option<wgpu::BindGroup>,
    atlas_dims: (u32, u32),
    atlas_tex: Option<wgpu::Texture>,
    meshes: HashMap<(i32, i32, i32), GpuMesh>,
    depth: Option<(wgpu::TextureView, (u32, u32))>,
    ui_buf: wgpu::Buffer,
    pub fog: (f32, f32),
    /// The colour of the fluid the camera is in (sRGB): the fog closes in
    /// and takes it.
    pub underwater: Option<crate::fluids::Under>,
    /// The sky light where the eye is, 0..1 (set by the game each frame).
    pub eye_sky: f32,
    /// The scene's brightness (spec client-24 1.5), ours: the eye's sky
    /// light smoothed over about half a second, and when it was last moved.
    scene_bright: f32,
    bright_at: Option<std::time::Instant>,
    /// The sky's colour (sRGB) and the sun's light (linear), from the time
    /// of day: used while the server has sent no weathers.
    pub sky: [f32; 3],
    pub sun: [f32; 3],
    /// The scene lighting from the weather and time of day (spec client-21).
    pub light: Option<aerie_game::weather::SceneLight>,
    /// The sky, drawn first over the whole frame.
    sky_pipeline: wgpu::RenderPipeline,
    /// The sun's shadow map: its depth view, the group the terrain reads
    /// it through, and the depth-only pipelines that draw it.
    shadow_views: [wgpu::TextureView; 2],
    cascade_binds: [wgpu::BindGroup; 2],
    shadow_bind: wgpu::BindGroup,
    shadow_pipeline: wgpu::RenderPipeline,
    shadow_cutout_pipeline: wgpu::RenderPipeline,
    /// The sky's pictures, and their colours and places.
    pub sky_tex: crate::sky::SkyTextures,
    pub sky_look: SkyLook,
    /// When the renderer was made: the fluids' textures drift with time.
    born: std::time::Instant,
    /// Sections drawn in the last frame.
    pub drawn: usize,
    format: wgpu::TextureFormat,
    /// Uploads of meshes and the atlas go through one reused staging belt, recorded into
    /// `upload_enc` and submitted at the start of the next frame.
    uploads: Uploads,
    upload_enc: Option<wgpu::CommandEncoder>,
    timer: Option<GpuTimer>,
    timer_tried: bool,
    /// The scale of the world's resolution when it is below 100%: the world is drawn into a
    /// smaller target, then stretched onto the frame.
    dynres: DynamicResolution,
    /// `(floor percent, target fps)` when dynamic resolution is on.
    dynres_on: Option<(u32, u32)>,
    /// `AERIE_RENDER_SCALE`: a fixed scale in percent, for looking at the stretched frame.
    fixed_scale: Option<u32>,
    scale: u32,
    scaled: Option<Scaled>,
    blit: Blit,
    /// The glow around bright things (when on, the world is drawn into it).
    bloom: crate::bloom::Bloom,
    ssao: crate::ssao::Ssao,
    water: crate::water::Water,
    /// This frame's point lights (set by the game).
    pub lights: Vec<PointLight>,
    ui_flat: wgpu::RenderPipeline,
    last_frame: Option<std::time::Instant>,
    /// The GPU time of the world pass, from the newest timestamps that came back.
    pub gpu_ms: Option<f32>,
    stats_at: std::time::Instant,
    /// The particles, drawn after the terrain.
    pub fx: crate::particles::gpu::FxGpu,
}

/// The smaller target the world is drawn into while the scale is under 100%.
struct Scaled {
    size: (u32, u32),
    color: wgpu::TextureView,
    bind: wgpu::BindGroup,
}

/// Stretches the scaled world onto the frame.
struct Blit {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
}

/// What `AERIE_DYNRES` asks for: `off`, or `FLOOR[:FPS]` (the lowest scale in percent, and the
/// frame rate to hold). Without it, phones get 50 percent and 60 fps, desktops nothing.
fn dynres_setting() -> Option<(u32, u32)> {
    match std::env::var("AERIE_DYNRES") {
        Ok(v) if v.eq_ignore_ascii_case("off") => None,
        Ok(v) => {
            let mut it = v.split(':');
            let floor = it.next()?.trim().parse::<u32>().ok()?.clamp(25, 100);
            let fps = it.next().and_then(|f| f.trim().parse().ok()).unwrap_or(60);
            Some((floor, fps))
        }
        Err(_) => cfg!(target_os = "android").then_some((50, 60)),
    }
}

/// Room for the touch controls and a screenful of text.
const UI_MAX: u64 = 1 << 16;

impl Renderer {
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("terrain"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shader.wgsl").into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("globals"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let ui_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ui atlas"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                // The touch controls' pictures (touch::art).
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                // The interface documents' pictures (uidoc).
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let ui_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&layout), Some(&ui_layout)],
            immediate_size: 0,
        });
        let ui_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ui atlas"),
            size: wgpu::Extent3d {
                width: crate::ui::atlas::SIZE,
                height: crate::ui::atlas::SIZE,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let icon_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("touch icons"),
            size: wgpu::Extent3d {
                width: crate::touch::art::SIZE,
                height: crate::touch::art::SIZE,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let doc_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("interface pictures"),
            size: wgpu::Extent3d {
                width: crate::uidoc::SHEET,
                height: crate::uidoc::SHEET,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let ui_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let ui_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ui atlas"),
            layout: &ui_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(
                        &ui_tex.create_view(&Default::default()),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&ui_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(
                        &icon_tex.create_view(&Default::default()),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(
                        &doc_tex.create_view(&Default::default()),
                    ),
                },
            ],
        });
        let attrs = wgpu::vertex_attr_array![
            0 => Float32x3, 1 => Float32x2, 2 => Unorm8x4, 3 => Unorm8x4
        ];
        // Cutouts are drawn from both sides (plants, leaves, model faces).
        // and pulled a little toward the eye, so a flat plant lying on the
        // ground (moss, petals) does not flicker against it.
        // The sun's shadow map, read by the terrain through group 3.
        let shadow_map = |label| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: SHADOW_SIZE,
                    height: SHADOW_SIZE,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: DEPTH_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
        };
        // Two cascades: near and far, each its own map.
        let shadow_views = [
            shadow_map("sun shadow near").create_view(&Default::default()),
            shadow_map("sun shadow far").create_view(&Default::default()),
        ];
        let shadow_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("sun shadow"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let shadow_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("sun shadow"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        let shadow_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("sun shadow"),
            layout: &shadow_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&shadow_views[0]),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&shadow_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&shadow_views[1]),
                },
            ],
        });
        // Which cascade a shadow draw is for (group 1 of the shadow
        // pipelines): 0 or 1, in a buffer each.
        let cascade_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("shadow cascade"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 10,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let cascade_binds = [0.0f32, 1.0].map(|k| {
            let buf = wgpu::util::DeviceExt::create_buffer_init(
                device,
                &wgpu::util::BufferInitDescriptor {
                    label: Some("shadow cascade"),
                    contents: bytemuck::cast_slice(&[k, 0.0, 0.0, 0.0]),
                    usage: wgpu::BufferUsages::UNIFORM,
                },
            );
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("shadow cascade"),
                layout: &cascade_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 10,
                    resource: buf.as_entire_binding(),
                }],
            })
        });
        let pl_shadow = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("sun shadow"),
            bind_group_layouts: &[Some(&layout), Some(&cascade_layout)],
            immediate_size: 0,
        });
        // The sky's pictures (group 2): the sky, and the clouds' shadows on
        // the ground (`cloud_shadow`).
        let sky_tex = crate::sky::SkyTextures::new(device);
        // What the water reads (group 1): the scene behind it.
        let water = crate::water::Water::new(device);
        let pl_terrain = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("terrain"),
            bind_group_layouts: &[
                Some(&layout),
                Some(&water.layout),
                Some(&sky_tex.layout),
                Some(&shadow_layout),
            ],
            immediate_size: 0,
        });
        // Depth only, from the sun: solid faces, and cutouts with their
        // alpha test.
        let shadow = |label, fs: Option<&'static str>| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pl_shadow),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_shadow"),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<Vertex>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &attrs,
                    })],
                },
                primitive: Default::default(),
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::Less),
                    stencil: Default::default(),
                    bias: wgpu::DepthBiasState {
                        constant: 2,
                        slope_scale: 2.0,
                        clamp: 0.0,
                    },
                }),
                multisample: Default::default(),
                fragment: fs.map(|fs| wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(fs),
                    compilation_options: Default::default(),
                    targets: &[],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let shadow_pipeline = shadow("sun shadow", None);
        let shadow_cutout_pipeline = shadow("sun shadow cutout", Some("fs_shadow"));
        // `mask`: also writes the occlusion's mask (`ssao::MASK_FORMAT`).
        let make = |label,
                    vs,
                    fs,
                    cull_mode,
                    bias,
                    blend: Option<wgpu::BlendState>,
                    compare,
                    mask: bool| {
            let targets = [
                Some(wgpu::ColorTargetState {
                    format,
                    blend,
                    write_mask: wgpu::ColorWrites::ALL,
                }),
                Some(wgpu::ColorTargetState {
                    format: crate::ssao::MASK_FORMAT,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                }),
            ];
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pl_terrain),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some(vs),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<Vertex>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &attrs,
                    })],
                },
                primitive: wgpu::PrimitiveState {
                    cull_mode,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(blend.is_none()),
                    depth_compare: Some(compare),
                    stencil: Default::default(),
                    bias,
                }),
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(fs),
                    compilation_options: Default::default(),
                    targets: &targets[..if mask { 2 } else { 1 }],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let terrain = |label, vs, fs, cull_mode, bias, blend, compare| {
            make(label, vs, fs, cull_mode, bias, blend, compare, false)
        };
        // The solid world when the occlusion follows it.
        let pipeline_ao = make(
            "terrain (occlusion mask)",
            "vs_terrain",
            "fs_opaque_ao",
            Some(wgpu::Face::Back),
            wgpu::DepthBiasState::default(),
            None,
            wgpu::CompareFunction::Less,
            true,
        );
        let cutout_ao = make(
            "terrain cutout (occlusion mask)",
            "vs_terrain",
            "fs_cutout_ao",
            None,
            wgpu::DepthBiasState::default(),
            None,
            wgpu::CompareFunction::Less,
            true,
        );
        let pipeline = terrain(
            "terrain",
            "vs_terrain",
            "fs_opaque",
            Some(wgpu::Face::Back),
            wgpu::DepthBiasState::default(),
            None,
            wgpu::CompareFunction::Less,
        );
        let cutout_pipeline = terrain(
            "terrain cutout",
            "vs_terrain",
            "fs_cutout",
            None,
            wgpu::DepthBiasState {
                constant: -2,
                slope_scale: -1.0,
                clamp: 0.0,
            },
            None,
            wgpu::CompareFunction::Less,
        );
        // Both sides, so a surface shows from under it too.
        let fluid_pipeline = terrain(
            "fluids",
            "vs_fluid",
            "fs_fluid",
            None,
            wgpu::DepthBiasState::default(),
            Some(KEEP_ALPHA),
            wgpu::CompareFunction::Less,
        );
        // Writes the alpha alone: the colour is kept as drawn.
        let fluid_glow_pipeline = terrain(
            "fluid glow",
            "vs_fluid",
            "fs_fluid_glow",
            None,
            wgpu::DepthBiasState::default(),
            Some(wgpu::BlendState {
                color: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::Zero,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Add,
                },
                alpha: wgpu::BlendComponent::REPLACE,
            }),
            wgpu::CompareFunction::LessEqual,
        );
        // Cracks over a block being broken: laid over the surface (the
        // overlay mode, `fs_decal`), drawn a little toward the eye so they
        // win over the faces they lie on.
        let decal_pipeline = terrain(
            "decals",
            "vs_main",
            "fs_decal",
            None,
            wgpu::DepthBiasState {
                constant: -8,
                slope_scale: -1.0,
                clamp: 0.0,
            },
            Some(OVERLAY_BLEND),
            wgpu::CompareFunction::Less,
        );
        // The outline of the block aimed at (spec client-01): faint, over
        // the surfaces it lies on (less or equal), writing no depth.
        let outline_pipeline = terrain(
            "outline",
            "vs_main",
            "fs_decal",
            None,
            wgpu::DepthBiasState::default(),
            Some(KEEP_ALPHA),
            wgpu::CompareFunction::LessEqual,
        );
        // The sky: one triangle over the frame, behind everything (depth 1,
        // no test, no write).
        let sky_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("sky"),
            bind_group_layouts: &[Some(&layout), None, Some(&sky_tex.layout)],
            immediate_size: 0,
        });
        let ssao = crate::ssao::Ssao::new(device, &module, &layout, format);
        let sky_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("sky"),
            layout: Some(&sky_pl),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("sky_vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                // Drawn after the solid world: only where nothing is.
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("sky_fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        // First person: cutout faces from both sides, their depth squeezed
        // to the front so walls never cover them (`vs_fp`).
        let fp_pipeline = terrain(
            "first person",
            "vs_fp",
            "fs_cutout",
            None,
            wgpu::DepthBiasState::default(),
            None,
            wgpu::CompareFunction::Less,
        );
        let preview_pipeline = terrain(
            "character preview",
            "vs_preview",
            "fs_preview",
            None,
            wgpu::DepthBiasState::default(),
            None,
            wgpu::CompareFunction::Less,
        );
        let ui_attrs = wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2, 2 => Float32x4];
        let ui_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("controls"),
            layout: Some(&ui_pl),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("ui_vs"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<UiVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &ui_attrs,
                })],
            },
            primitive: Default::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::Always),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("ui_fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        // The same controls drawn over a frame that has no depth (after the world was stretched).
        let ui_flat = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("controls, no depth"),
            layout: Some(&ui_pl),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("ui_vs"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<UiVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &ui_attrs,
                })],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("ui_fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let blit = Blit::new(device, format);
        let bloom = crate::bloom::Bloom::new(device, format);
        let globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("globals"),
            size: std::mem::size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // Nearest within a level, linear between levels: a texel never mixes with the next
        // tile's, whichever level the distance picks.
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let ui_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("controls"),
            size: UI_MAX * std::mem::size_of::<UiVertex>() as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            pipeline,
            cutout_pipeline,
            pipeline_ao,
            cutout_ao,
            fluid_pipeline,
            fluid_glow_pipeline,
            decal_pipeline,
            decals: QuadStream::default(),
            outline_pipeline,
            outline: QuadStream::default(),
            entities: QuadStream::default(),
            first_person: QuadStream::default(),
            fp_pipeline,
            preview: QuadStream::default(),
            preview_pipeline,
            own_shadow: QuadStream::default(),
            shadow_tick: 0,
            last_shadow_vp: [None; 2],
            preview_at: None,
            preview_depth: None,
            ui_pipeline,
            ui_tex,
            ui_bind,
            ui_version: u64::MAX,
            icon_tex,
            icon_version: u64::MAX,
            doc_tex,
            doc_version: u64::MAX,
            layout,
            globals,
            sampler,
            bind: None,
            atlas_dims: (0, 0),
            atlas_tex: None,
            meshes: HashMap::new(),
            depth: None,
            ui_buf,
            fog: (200.0, 300.0),
            underwater: None,
            eye_sky: 1.0,
            scene_bright: 1.0,
            bright_at: None,
            sky: [SKY[0] as f32, SKY[1] as f32, SKY[2] as f32],
            sun: [1.0; 3],
            light: None,
            sky_pipeline,
            sky_tex,
            sky_look: SkyLook::default(),
            shadow_views,
            cascade_binds,
            shadow_bind,
            shadow_pipeline,
            shadow_cutout_pipeline,
            born: std::time::Instant::now(),
            drawn: 0,
            format,
            uploads: Uploads::new(device),
            upload_enc: None,
            timer: None,
            timer_tried: false,
            dynres: DynamicResolution::new(),
            dynres_on: dynres_setting(),
            fixed_scale: std::env::var("AERIE_RENDER_SCALE")
                .ok()
                .and_then(|v| v.parse::<u32>().ok())
                .map(|v| v.clamp(10, 100)),
            scale: 100,
            scaled: None,
            blit,
            bloom,
            ssao,
            water,
            lights: Vec::new(),
            ui_flat,
            last_frame: None,
            gpu_ms: None,
            stats_at: std::time::Instant::now(),
            fx: crate::particles::gpu::FxGpu::new(
                device,
                format,
                crate::particles::sheet_size(),
                crate::particles::default_cap(),
            ),
        }
    }

    /// Uploads the block textures (again when the atlas changed).
    pub fn set_atlas(
        &mut self,
        device: &wgpu::Device,
        _queue: &wgpu::Queue,
        px: &[u8],
        dims: (u32, u32),
    ) {
        // Whole tiles get mip levels (the 1x1 stand-in does not).
        let levels = if dims.0 % crate::blocks::TILE == 0 && dims.1 % crate::blocks::TILE == 0 {
            crate::mips::atlas_levels(px, dims)
        } else {
            vec![px.to_vec()]
        };
        self.set_atlas_levels(device, _queue, &levels, dims);
    }

    /// Uploads the block textures with their mip levels made already.
    pub fn set_atlas_levels(
        &mut self,
        device: &wgpu::Device,
        _queue: &wgpu::Queue,
        levels: &[Vec<u8>],
        dims: (u32, u32),
    ) {
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("atlas"),
            size: wgpu::Extent3d {
                width: dims.0,
                height: dims.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: levels.len() as u32,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let enc = self
            .upload_enc
            .get_or_insert_with(|| device.create_command_encoder(&Default::default()));
        for (level, data) in levels.iter().enumerate() {
            let (w, h) = ((dims.0 >> level).max(1), (dims.1 >> level).max(1));
            let mut dest = tex.as_image_copy();
            dest.mip_level = level as u32;
            self.uploads.texture(enc, dest, w, h, data);
        }
        let view = tex.create_view(&Default::default());
        self.bind = Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("globals"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.globals.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        }));
        self.atlas_tex = Some(tex);
        self.atlas_dims = (dims.0 / crate::blocks::TILE, dims.1 / crate::blocks::TILE);
    }

    /// This frame's decal quads (four corners each), or none.
    pub fn set_decals(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, quads: &[Vertex]) {
        self.decals.set(device, queue, quads);
    }

    /// The entities' faces (four corners each).
    /// The own arms and held item (first person), or none.
    pub fn set_first_person(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        quads: &[Vertex],
    ) {
        self.first_person.set(device, queue, quads);
    }

    /// The own player's model for its shadow only (first person), or none.
    pub fn set_own_shadow(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, quads: &[Vertex]) {
        self.own_shadow.set(device, queue, quads);
    }

    /// The character preview: its quads (world places), the rectangle it
    /// shows in (pixels of the frame) and its camera (world to clip); none
    /// when the panel is closed.
    pub fn set_preview(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        quads: &[Vertex],
        at: Option<([u32; 4], Mat4)>,
    ) {
        self.preview.set(device, queue, quads);
        self.preview_at = at;
    }

    pub fn set_entities(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, quads: &[Vertex]) {
        self.entities.set(device, queue, quads);
    }

    /// The outline's strips (four corners each).
    pub fn set_outline(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, quads: &[Vertex]) {
        self.outline.set(device, queue, quads);
    }
}

/// Quads made again every frame (entities, cracks, the outline): one
/// vertex buffer written in place, grown when too small, and indices
/// made once for as many quads as it holds.
#[derive(Default)]
pub struct QuadStream {
    buffers: Option<(wgpu::Buffer, wgpu::Buffer)>,
    /// Quads the buffers hold, and quads to draw.
    cap: u32,
    count: u32,
}

impl QuadStream {
    pub fn set(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, quads: &[Vertex]) {
        use wgpu::util::DeviceExt;
        let n = (quads.len() / 4) as u32;
        self.count = n;
        if n == 0 {
            return;
        }
        if n > self.cap {
            let cap = n.next_power_of_two().max(64);
            let indices: Vec<u32> = (0..cap)
                .flat_map(|q| [0, 1, 2, 0, 2, 3].map(|i| q * 4 + i))
                .collect();
            let vb = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("quads"),
                size: cap as u64 * 4 * std::mem::size_of::<Vertex>() as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let ib = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("quad indices"),
                contents: bytemuck::cast_slice(&indices),
                usage: wgpu::BufferUsages::INDEX,
            });
            self.buffers = Some((vb, ib));
            self.cap = cap;
        }
        if let Some((vb, _)) = &self.buffers {
            queue.write_buffer(vb, 0, bytemuck::cast_slice(&quads[..n as usize * 4]));
        }
    }

    fn draw(&self, pass: &mut wgpu::RenderPass<'_>, pipeline: &wgpu::RenderPipeline) {
        if self.count == 0 {
            return;
        }
        if let Some((vb, ib)) = &self.buffers {
            pass.set_pipeline(pipeline);
            pass.set_vertex_buffer(0, vb.slice(..));
            pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..self.count * 6, 0, 0..1);
        }
    }
}

impl Renderer {
    pub fn set_mesh(&mut self, device: &wgpu::Device, key: (i32, i32, i32), mesh: Option<&Mesh>) {
        let Some(m) = mesh else {
            self.meshes.remove(&key);
            return;
        };
        let buffer = |bytes: &[u8], usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: bytes.len() as u64,
                usage: usage | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let (vbytes, ibytes) = (
            bytemuck::cast_slice::<_, u8>(&m.vertices),
            bytemuck::cast_slice::<_, u8>(&m.indices),
        );
        let vb = buffer(vbytes, wgpu::BufferUsages::VERTEX);
        let ib = buffer(ibytes, wgpu::BufferUsages::INDEX);
        let enc = self
            .upload_enc
            .get_or_insert_with(|| device.create_command_encoder(&Default::default()));
        self.uploads.buffer(enc, &vb, 0, vbytes);
        self.uploads.buffer(enc, &ib, 0, ibytes);
        let center = Vec3::new(
            key.0 as f32 * 32.0 + 16.0,
            key.1 as f32 * 32.0 + 16.0,
            key.2 as f32 * 32.0 + 16.0,
        );
        self.meshes.insert(
            key,
            GpuMesh {
                vb,
                ib,
                count: m.indices.len() as u32,
                opaque: m.opaque,
                cutout: m.cutout,
                fluid: m.fluid,
                center,
            },
        );
    }

    /// The share of the frame's resolution the world is drawn at, in percent.
    pub fn render_scale(&self) -> u32 {
        self.scale
    }

    pub fn mesh_count(&self) -> usize {
        self.meshes.len()
    }

    /// Draws the world seen from `eye` into `target`, then the controls.
    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target: &wgpu::TextureView,
        size: (u32, u32),
        eye: Vec3,
        yaw: f32,
        pitch: f32,
        ui: &[UiVertex],
    ) {
        let began = std::time::Instant::now();
        let frame_ms = self
            .last_frame
            .replace(began)
            .map_or(16.0, |t| (began - t).as_secs_f32() * 1000.0)
            .min(250.0);
        if !self.timer_tried {
            self.timer_tried = true;
            self.timer = GpuTimer::new(device, queue);
        }
        // Dynamic resolution: the world is drawn at `scale` percent and stretched.
        self.scale = self
            .fixed_scale
            .or(self.dynres_on.map(|(floor, _)| self.dynres.scale(floor)))
            .unwrap_or(100);
        let wsize = if self.scale < 100 {
            (
                (size.0 * self.scale / 100).max(1),
                (size.1 * self.scale / 100).max(1),
            )
        } else {
            size
        };
        // With bloom the world is drawn into the bloom's scene, which also
        // stretches it; else, at a lower resolution, into `scaled`.
        let bloom = crate::bloom::on();
        if bloom {
            self.bloom.prepare(device, wsize);
            self.scaled = None;
        } else if self.scale < 100 && self.scaled.as_ref().is_none_or(|s| s.size != wsize) {
            let t = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("scaled world"),
                size: wgpu::Extent3d {
                    width: wsize.0,
                    height: wsize.1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: self.format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let color = t.create_view(&Default::default());
            let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("scaled world"),
                layout: &self.blit.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&color),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.blit.sampler),
                    },
                ],
            });
            self.scaled = Some(Scaled {
                size: wsize,
                color,
                bind,
            });
        } else if self.scale >= 100 {
            self.scaled = None;
        }
        if self.depth.as_ref().is_none_or(|d| d.1 != wsize) {
            let t = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("depth"),
                size: wgpu::Extent3d {
                    width: wsize.0,
                    height: wsize.1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: DEPTH_FORMAT,
                // The occlusion reads it.
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            self.depth = Some((t.create_view(&Default::default()), wsize));
        }
        if crate::ssao::on() && self.ssao.size() != Some(wsize) {
            self.ssao
                .prepare(device, wsize, &self.depth.as_ref().unwrap().0);
            self.water.drop_copy();
        }
        // The water's copy of the scene: only with the bloom's scene (a
        // texture of ours) and the occlusion's distance.
        match (self.bloom.scene().filter(|_| bloom), self.ssao.dist_view()) {
            (Some(scene), Some(dist)) if crate::ssao::on() => {
                if self.water.size() != Some(wsize) {
                    self.water.prepare(
                        device,
                        wsize,
                        scene,
                        dist,
                        &self.blit.layout,
                        &self.blit.sampler,
                        self.format,
                    );
                }
            }
            _ => self.water.drop_copy(),
        }
        let dir = look_dir(yaw, pitch);
        let view = Mat4::look_to_rh(eye, dir, Vec3::Y);
        let aspect = size.0 as f32 / size.1 as f32;
        let proj = Mat4::perspective_rh(crate::play::fov_y().to_radians(), aspect, 0.1, 2000.0);
        let vp = proj * view;
        // The scene lighting: the weather's, or (before the server sent
        // any weathers) one made from the time-of-day colours.
        let l = self.light.unwrap_or_else(|| {
            let sky = self.sky;
            let sun = self.sun.map(|c| c.powf(1.0 / 2.2));
            aerie_game::weather::SceneLight {
                sun_dir: [0.0, 1.0, 0.0],
                sunlight: [sun[0], sun[1], sun[2], 1.0],
                fog_top: sky,
                fog_front: sky,
                fog_back: sky,
                fog: [self.fog.0, self.fog.1, 0.0, 0.0],
                sky_top: [sky[0], sky[1], sky[2], 1.0],
                sun_scale: 1.0,
                moon_scale: 1.0,
                ..Default::default()
            }
        });
        // Inside a fluid the fog is its colour and close.
        // Inside a fluid: its fog (distance and depth), no mood fog.
        let (fog, l) = match self.underwater {
            Some(u) => {
                let c = u.color.map(|v| v as f32 / 255.0);
                let mut l = l;
                l.fog_top = c;
                l.fog_front = c;
                l.fog_back = c;
                l.fog = u.fog;
                l.mood_fog = [0.0; 2];
                ((u.fog[0], u.fog[1]), l)
            }
            None => ((l.fog[0], l.fog[1]), l),
        };
        let sky = l.fog_back.map(|v| (v as f64).powf(2.2));
        // The sun's shadow map: a square around the eye seen from the sun
        // (pulled 35 % towards straight up, as the official server's light
        // direction is, so low suns do not stretch shadows endlessly),
        // moved in whole texels so its edges do not crawl.
        // At night the moon, opposite the sun, casts them; around sunrise
        // and sunset, when the light swaps sides, they fade out.
        let sun_dir = Vec3::from(l.sun_dir);
        let lit_from = if sun_dir.y >= 0.0 { sun_dir } else { -sun_dir };
        let shadow_fade = (sun_dir.y.abs() / 0.15).clamp(0.0, 1.0);
        let to_sun = lit_from.lerp(Vec3::Y, 0.35).normalize_or(Vec3::Y);
        let up = if to_sun.y.abs() > 0.99 {
            Vec3::Z
        } else {
            Vec3::Y
        };
        let light_view = Mat4::look_to_rh(Vec3::ZERO, -to_sun, up);
        let cascade_vp = |reach: f32| {
            let texel = 2.0 * reach / SHADOW_SIZE as f32;
            let c = light_view.transform_point3(eye);
            let snapped = Vec3::new(
                (c.x / texel).round() * texel,
                (c.y / texel).round() * texel,
                c.z,
            );
            Mat4::orthographic_rh(
                snapped.x - reach,
                snapped.x + reach,
                snapped.y - reach,
                snapped.y + reach,
                -snapped.z - 300.0,
                -snapped.z + 300.0,
            ) * light_view
        };
        // The cascades are drawn in turn, one a frame; between, each is
        // read with the place it was last drawn from (a frame behind: the
        // sun and the creatures move little in one).
        self.shadow_tick = self.shadow_tick.wrapping_add(1);
        let mut drawing = (self.shadow_tick % 2) as usize;
        if self.last_shadow_vp[0].is_none() {
            drawing = 0;
        } else if self.last_shadow_vp[1].is_none() {
            drawing = 1;
        }
        let reaches = [SHADOW_NEAR_REACH, SHADOW_REACH];
        let fresh = cascade_vp(reaches[drawing]);
        self.last_shadow_vp[drawing] = Some(fresh);
        let shadow_vps =
            [0, 1].map(|k| self.last_shadow_vp[k].unwrap_or_else(|| cascade_vp(reaches[k])));
        // The water refracts the scene behind it (`water.rs`) when the world
        // is split for the occlusion and the copy is there.
        let water_active = crate::ssao::on()
            && self.atlas_tex.is_some()
            && self.bind.is_some()
            && self.ssao.size().is_some()
            && self.water.size().is_some();
        // The point lights nearest the eye.
        let mut near_lights = self.lights.clone();
        near_lights.sort_by(|a, b| {
            a.at.distance_squared(eye)
                .total_cmp(&b.at.distance_squared(eye))
        });
        near_lights.truncate(MAX_LIGHTS);
        let n_lights = near_lights.len();
        let mut lights = [[0.0f32; 4]; 2 * MAX_LIGHTS];
        for (k, l) in near_lights.iter().enumerate() {
            lights[2 * k] = [l.at.x, l.at.y, l.at.z, 0.0];
            lights[2 * k + 1] = [l.color[0] as f32, l.color[1] as f32, l.color[2] as f32, 0.0];
        }
        let now = std::time::Instant::now();
        let dt = self
            .bright_at
            .map_or(1.0, |t| (now - t).as_secs_f32().min(1.0));
        self.bright_at = Some(now);
        self.scene_bright += (self.eye_sky - self.scene_bright) * (1.0 - (-dt * 2.0).exp());
        let g = Globals {
            view_proj: vp.to_cols_array_2d(),
            inv_view_proj: vp.inverse().to_cols_array_2d(),
            atlas: [self.atlas_dims.0 as f32, self.atlas_dims.1 as f32, 0.0, 0.0],
            // The seconds wrap now and then, so the drift keeps its precision.
            cam: [
                eye.x,
                eye.y,
                eye.z,
                self.born.elapsed().as_secs_f32() % 1000.0,
            ],
            sun_dir: v4(l.sun_dir, 0.0),
            sunlight: l.sunlight,
            amb_front: v4(l.ambient_front, l.ambient_intensity),
            amb_back: v4(l.ambient_back, 0.0),
            fog_top: v4(l.fog_top, 0.0),
            fog_front: v4(l.fog_front, 0.0),
            fog_back: v4(l.fog_back, 0.0),
            fog: l.fog,
            sky_top: l.sky_top,
            sky_sunset: l.sky_sunset,
            sun_glow: l.sun_glow,
            moon_glow: l.moon_glow,
            sky_misc: [l.sun_scale, l.moon_scale, l.stars_opacity, l.moon_opacity],
            cloud_colors: self.sky_look.cloud_colors,
            cloud_offsets: self.sky_look.cloud_offsets,
            moon_color: self.sky_look.moon_color,
            sun_color: v4(l.sun_color, 1.0),
            shadow_vp: shadow_vps[0].to_cols_array_2d(),
            shadow_vp1: shadow_vps[1].to_cols_array_2d(),
            fp_vp: (Mat4::perspective_rh(FP_FOV.to_radians(), aspect, 0.01, 10.0) * view)
                .to_cols_array_2d(),
            lights,
            light_count: [
                n_lights as f32,
                water_active as u8 as f32,
                wsize.0 as f32,
                wsize.1 as f32,
            ],
            color_filter: v4(
                match (self.underwater, self.light.is_some()) {
                    (Some(u), _) => u.filter,
                    (None, true) => l.color_filter,
                    (None, false) => [1.0; 3],
                },
                self.underwater.map_or(1.0, |u| u.saturation),
            ),
            mood_fog: {
                let [f, d] = l.mood_fog;
                let at = aerie_game::weather::mood_fog_at_viewer(
                    f,
                    eye.y,
                    l.fog_camera_offset,
                    l.fog_camera_fixed,
                );
                // w: the camera is in a fluid (caustics for cloud shadows).
                [f, d, at, self.underwater.is_some() as u8 as f32]
            },
            preview_vp: self
                .preview_at
                .map_or(Mat4::IDENTITY, |p| p.1)
                .to_cols_array_2d(),
            shadow: [
                shadows_on() as u8 as f32,
                1.0 / SHADOW_SIZE as f32,
                SHADOW_STRENGTH * shadow_fade,
                SHADOW_REACH,
            ],
            sky_flags: [
                self.sky_look.cloud_count as f32,
                self.sky_look.stars as u8 as f32,
                bloom as u8 as f32,
                // The mood fog fades out indoors (spec client-24 5.2).
                (-0.2 + 1.4 * (self.scene_bright + 0.1)).clamp(0.0, 1.0),
            ],
        };
        let fog_color = [sky[0] as f32, sky[1] as f32, sky[2] as f32, 1.0];
        if bloom {
            // The sun on screen, for its shafts: only while it is up, in
            // front, near enough the frame, and not under water.
            let sd = Vec3::from(l.sun_dir);
            let c = vp * (eye + sd * 1000.0).extend(1.0);
            let at = [c.x / c.w * 0.5 + 0.5, 0.5 - c.y / c.w * 0.5];
            let up = ((sd.y + 0.05) / 0.15).clamp(0.0, 1.0);
            let near = at.iter().all(|v| (-0.3..1.3).contains(v));
            let strength = if c.w > 0.0 && near && self.underwater.is_none() {
                up
            } else {
                0.0
            };
            self.bloom.set_sun(queue, at, strength, aspect);
            let wobble = self.underwater.map_or([0.0; 2], |u| u.distortion);
            self.bloom
                .set_distortion(queue, wobble, self.born.elapsed().as_secs_f32() % 1000.0);
        }
        queue.write_buffer(&self.globals, 0, bytemuck::bytes_of(&g));
        self.fx.set_camera(queue, vp, eye, dir, fog, fog_color);
        let ui = &ui[..ui.len().min(UI_MAX as usize)];
        // New glyphs and corners since the last frame go up first.
        crate::ui::with_atlas(|version, px| {
            if version != self.ui_version {
                queue.write_texture(
                    self.ui_tex.as_image_copy(),
                    px,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(crate::ui::atlas::SIZE),
                        rows_per_image: Some(crate::ui::atlas::SIZE),
                    },
                    wgpu::Extent3d {
                        width: crate::ui::atlas::SIZE,
                        height: crate::ui::atlas::SIZE,
                        depth_or_array_layers: 1,
                    },
                );
                self.ui_version = version;
            }
        });
        crate::touch::art::with_sheet(|version, px| {
            if version != self.icon_version {
                let size = crate::touch::art::SIZE;
                queue.write_texture(
                    self.icon_tex.as_image_copy(),
                    px,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(size * 4),
                        rows_per_image: Some(size),
                    },
                    wgpu::Extent3d {
                        width: size,
                        height: size,
                        depth_or_array_layers: 1,
                    },
                );
                self.icon_version = version;
            }
        });
        crate::uidoc::with_sheet(|version, px| {
            if version != self.doc_version {
                let size = crate::uidoc::SHEET;
                queue.write_texture(
                    self.doc_tex.as_image_copy(),
                    px,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(size * 4),
                        rows_per_image: Some(size),
                    },
                    wgpu::Extent3d {
                        width: size,
                        height: size,
                        depth_or_array_layers: 1,
                    },
                );
                self.doc_version = version;
            }
        });
        if !ui.is_empty() {
            queue.write_buffer(&self.ui_buf, 0, bytemuck::cast_slice(ui));
        }
        // The controls and menus need the bind group too: until the real
        // atlas comes, a single white pixel stands in (and no terrain is drawn).
        let atlas_ready = self.atlas_tex.is_some();
        if self.bind.is_none() {
            self.set_atlas(device, queue, &[255; 4], (1, 1));
            self.atlas_tex = None;
        }
        let planes = frustum(&vp);
        // Meshes and the atlas that came since the last frame, before anything draws them.
        if let Some(up) = self.upload_enc.take() {
            self.uploads.finish(&up);
            queue.submit([up.finish()]);
        }
        let mut enc = device.create_command_encoder(&Default::default());
        // The sun's shadow map, from the sections near the eye.
        if shadows_on()
            && atlas_ready
            && let Some(bind) = &self.bind
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("sun shadow"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.shadow_views[drawing],
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_bind_group(0, bind, &[]);
            pass.set_bind_group(1, &self.cascade_binds[drawing], &[]);
            let reach = reaches[drawing] * 1.5 + 32.0;
            let near: Vec<&GpuMesh> = self
                .meshes
                .values()
                .filter(|m| (m.center - eye).length() < reach)
                .collect();
            pass.set_pipeline(&self.shadow_pipeline);
            for m in near.iter().filter(|m| m.opaque > 0) {
                pass.set_vertex_buffer(0, m.vb.slice(..));
                pass.set_index_buffer(m.ib.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..m.opaque, 0, 0..1);
            }
            pass.set_pipeline(&self.shadow_cutout_pipeline);
            for m in near.iter().filter(|m| m.cutout > m.opaque) {
                pass.set_vertex_buffer(0, m.vb.slice(..));
                pass.set_index_buffer(m.ib.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(m.opaque..m.cutout, 0, 0..1);
            }
            // Creatures, players and dropped items cast shadows too.
            self.entities.draw(&mut pass, &self.shadow_cutout_pipeline);
            self.own_shadow
                .draw(&mut pass, &self.shadow_cutout_pipeline);
        }
        if let Some(t) = self.timer.as_mut() {
            t.begin();
        }
        let scaled = self.scaled.as_ref().filter(|_| self.scale < 100);
        let world_target = match (bloom, scaled) {
            (true, _) => self.bloom.scene().unwrap_or(target),
            (false, Some(s)) => &s.color,
            (false, None) => target,
        };
        // The UI goes over the finished frame where the world is drawn
        // elsewhere.
        let ui_later = bloom || scaled.is_some();
        // With ambient occlusion the world is drawn in two passes: the solid
        // world (terrain, cutouts, creatures), whose depth the occlusion
        // reads and whose colour it darkens, then the rest over it.
        let split =
            crate::ssao::on() && atlas_ready && self.bind.is_some() && self.ssao.size().is_some();
        // A section's bounding sphere: 16 * sqrt(3), and a little for
        // models that reach past its edge.
        let mut seen: Vec<&GpuMesh> = if atlas_ready {
            self.meshes
                .values()
                .filter(|m| !planes.iter().any(|p| p.dot(m.center.extend(1.0)) < -30.0))
                .collect()
        } else {
            Vec::new()
        };
        // Nearest first: what is in front hides more of what follows.
        seen.sort_by(|a, b| {
            a.center
                .distance_squared(eye)
                .total_cmp(&b.center.distance_squared(eye))
        });
        self.drawn = seen.len();
        let depth = &self.depth.as_ref().unwrap().0;
        // The occlusion's mask, written with the solid world when split.
        let mask_view = if split { self.ssao.mask_view() } else { None };
        let world_pass = |enc: &mut wgpu::CommandEncoder, label, first: bool, timed: bool| {
            let mask = mask_view
                .filter(|_| first)
                .map(|view| wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                });
            let n = 1 + mask.is_some() as usize;
            let colors = [
                Some(wgpu::RenderPassColorAttachment {
                    view: world_target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: if first {
                            wgpu::LoadOp::Clear(wgpu::Color {
                                r: sky[0],
                                g: sky[1],
                                b: sky[2],
                                // Nothing glows (the bloom's mask); else opaque.
                                a: if bloom { 0.0 } else { 1.0 },
                            })
                        } else {
                            wgpu::LoadOp::Load
                        },
                        store: wgpu::StoreOp::Store,
                    },
                }),
                mask,
            ];
            enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some(label),
                color_attachments: &colors[..n],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: depth,
                    depth_ops: Some(wgpu::Operations {
                        load: if first {
                            wgpu::LoadOp::Clear(1.0)
                        } else {
                            wgpu::LoadOp::Load
                        },
                        store: if first && split {
                            wgpu::StoreOp::Store
                        } else {
                            wgpu::StoreOp::Discard
                        },
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: if timed {
                    self.timer.as_ref().and_then(|t| t.pass_writes())
                } else {
                    None
                },
                occlusion_query_set: None,
                multiview_mask: None,
            })
            // Ends before the encoder is used again (checked by wgpu).
            .forget_lifetime()
        };
        // The solid world.
        let (opaque_pl, cutout_pl) = if mask_view.is_some() {
            (&self.pipeline_ao, &self.cutout_ao)
        } else {
            (&self.pipeline, &self.cutout_pipeline)
        };
        let solid = |pass: &mut wgpu::RenderPass<'_>| {
            // Opaque faces first, so the cutouts behind them are not shaded.
            pass.set_pipeline(opaque_pl);
            for m in seen.iter().filter(|m| m.opaque > 0) {
                pass.set_vertex_buffer(0, m.vb.slice(..));
                pass.set_index_buffer(m.ib.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..m.opaque, 0, 0..1);
            }
            pass.set_pipeline(cutout_pl);
            for m in seen.iter() {
                // The details only near the camera.
                let near = m.center.distance(eye) < DETAIL_DISTANCE;
                let end = if near { m.fluid } else { m.cutout };
                if end <= m.opaque {
                    continue;
                }
                pass.set_vertex_buffer(0, m.vb.slice(..));
                pass.set_index_buffer(m.ib.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(m.opaque..end, 0, 0..1);
            }
            self.entities.draw(pass, cutout_pl);
        };
        let bind_scene = |pass: &mut wgpu::RenderPass<'_>, water: bool| {
            if let Some(bind) = &self.bind {
                pass.set_bind_group(0, bind, &[]);
                pass.set_bind_group(1, self.water.bind(water), &[]);
                pass.set_bind_group(2, &self.sky_tex.bind, &[]);
                pass.set_bind_group(3, &self.shadow_bind, &[]);
            }
        };
        // The sky, after the solid world (see below), only where it shows.
        let draw_sky = |pass: &mut wgpu::RenderPass<'_>| {
            if self.bind.is_some() {
                pass.set_pipeline(&self.sky_pipeline);
                pass.set_bind_group(2, &self.sky_tex.bind, &[]);
                pass.draw(0..3, 0..1);
            }
        };
        // Everything after the solid world.
        let rest = |pass: &mut wgpu::RenderPass<'_>| {
            if !atlas_ready {
                draw_sky(pass);
            }
            if atlas_ready {
                // The sky now: the solid world has its depth, so the sky's
                // costly pixels are only worked out where it shows; what
                // blends (fluids, particles) comes after it.
                draw_sky(pass);
                self.decals.draw(pass, &self.decal_pipeline);
                // Fluids last, the farthest sections first, so nearer water
                // blends over farther water.
                let mut fluid: Vec<&&GpuMesh> = seen.iter().filter(|m| m.count > m.fluid).collect();
                if !fluid.is_empty() {
                    fluid.sort_by(|a, b| {
                        b.center
                            .distance_squared(eye)
                            .total_cmp(&a.center.distance_squared(eye))
                    });
                    pass.set_pipeline(&self.fluid_pipeline);
                    for m in &fluid {
                        pass.set_vertex_buffer(0, m.vb.slice(..));
                        pass.set_index_buffer(m.ib.slice(..), wgpu::IndexFormat::Uint32);
                        pass.draw_indexed(m.fluid..m.count, 0, 0..1);
                    }
                    if bloom {
                        pass.set_pipeline(&self.fluid_glow_pipeline);
                        for m in &fluid {
                            pass.set_vertex_buffer(0, m.vb.slice(..));
                            pass.set_index_buffer(m.ib.slice(..), wgpu::IndexFormat::Uint32);
                            pass.draw_indexed(m.fluid..m.count, 0, 0..1);
                        }
                    }
                }
                self.outline.draw(pass, &self.outline_pipeline);
                // Particles last: they test the terrain's depth and write none.
                self.fx.draw(pass);
                // The particles bind their own group 0: the scene's again.
                if let Some(bind) = &self.bind {
                    pass.set_bind_group(0, bind, &[]);
                }
                self.first_person.draw(pass, &self.fp_pipeline);
            }
            // The controls and the menus, with or without terrain under them (at full
            // resolution: over the stretched world, below).
            if !ui.is_empty() && !ui_later {
                pass.set_pipeline(&self.ui_pipeline);
                pass.set_bind_group(1, &self.ui_bind, &[]);
                pass.set_vertex_buffer(0, self.ui_buf.slice(..));
                pass.draw(0..ui.len() as u32, 0..1);
            }
        };
        {
            let mut pass = world_pass(&mut enc, "world", true, true);
            bind_scene(&mut pass, false);
            if atlas_ready {
                solid(&mut pass);
            }
            if !split {
                rest(&mut pass);
            }
        }
        if split {
            if let Some(bind) = &self.bind {
                self.ssao.run(&mut enc, bind, world_target);
            }
            if water_active {
                self.water.copy(&mut enc, &self.blit.pipeline);
            }
            let mut pass = world_pass(&mut enc, "world after occlusion", false, false);
            bind_scene(&mut pass, water_active);
            rest(&mut pass);
        }
        if let Some(t) = self.timer.as_mut() {
            t.resolve(&mut enc);
        }
        if bloom {
            self.bloom.chain(&mut enc);
        }
        if ui_later {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("stretch"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            match scaled {
                Some(s) if !bloom => {
                    pass.set_pipeline(&self.blit.pipeline);
                    pass.set_bind_group(0, &s.bind, &[]);
                    pass.draw(0..3, 0..1);
                }
                _ => self.bloom.composite(&mut pass),
            }
            if !ui.is_empty() {
                pass.set_pipeline(&self.ui_flat);
                if let Some(bind) = &self.bind {
                    pass.set_bind_group(0, bind, &[]);
                }
                // The UI atlas and the touch pictures, as in the pass with depth.
                pass.set_bind_group(1, &self.ui_bind, &[]);
                pass.set_vertex_buffer(0, self.ui_buf.slice(..));
                pass.draw(0..ui.len() as u32, 0..1);
            }
        }
        self.draw_preview(device, &mut enc, target, size);
        queue.submit([enc.finish()]);
        let mut gpu = None;
        if let Some(t) = self.timer.as_mut() {
            t.submitted();
            let mut times = Vec::new();
            t.collect(device, &mut times);
            gpu = times.last().copied();
            self.gpu_ms = gpu.or(self.gpu_ms);
        }
        if let Some((floor, fps)) = self.dynres_on {
            if let Some(next) = self.dynres.observe(gpu, frame_ms, floor, fps, Pace::Quick) {
                log::info!(
                    "dynamic resolution: {} -> {next}% (gpu {:.1} ms)",
                    self.scale,
                    gpu.unwrap_or(0.0)
                );
            }
        }
        if self.stats_at.elapsed() >= std::time::Duration::from_secs(5) {
            self.stats_at = std::time::Instant::now();
            match self.gpu_ms {
                Some(ms) => log::info!("gpu {ms:.1} ms for the world pass, scale {}%", self.scale),
                None => log::info!("no GPU timestamps on this device, scale {}%", self.scale),
            }
        }
    }
}

impl Renderer {
    /// The character preview over the finished frame, in its rectangle.
    fn draw_preview(
        &mut self,
        device: &wgpu::Device,
        enc: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        size: (u32, u32),
    ) {
        let Some(([x, y, w, h], _)) = self.preview_at else {
            return;
        };
        // Inside the frame, or nothing.
        let (x, y) = (x.min(size.0), y.min(size.1));
        let (w, h) = (w.min(size.0 - x), h.min(size.1 - y));
        let Some(bind) = &self.bind else { return };
        if w == 0 || h == 0 || self.preview.count == 0 || self.atlas_tex.is_none() {
            return;
        }
        if self.preview_depth.as_ref().is_none_or(|d| d.1 != size) {
            let t = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("preview depth"),
                size: wgpu::Extent3d {
                    width: size.0,
                    height: size.1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: DEPTH_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
            self.preview_depth = Some((t.create_view(&Default::default()), size));
        }
        let depth = &self.preview_depth.as_ref().unwrap().0;
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("character preview"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Discard,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_viewport(x as f32, y as f32, w as f32, h as f32, 0.0, 1.0);
        pass.set_scissor_rect(x, y, w, h);
        pass.set_bind_group(0, bind, &[]);
        pass.set_bind_group(1, self.water.bind(false), &[]);
        pass.set_bind_group(2, &self.sky_tex.bind, &[]);
        pass.set_bind_group(3, &self.shadow_bind, &[]);
        self.preview.draw(&mut pass, &self.preview_pipeline);
    }
}

impl Blit {
    fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("blit"),
            source: wgpu::ShaderSource::Wgsl(include_str!("blit.wgsl").into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("blit"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("blit"),
            layout: Some(&pl),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(format.into())],
            }),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        Self {
            pipeline,
            layout,
            sampler,
        }
    }
}

/// The direction a camera looks: yaw 0 looks toward -Z, a positive yaw turns
/// left (toward -X); a positive pitch looks up.
pub fn look_dir(yaw: f32, pitch: f32) -> Vec3 {
    Vec3::new(
        -yaw.sin() * pitch.cos(),
        pitch.sin(),
        -yaw.cos() * pitch.cos(),
    )
}

/// The six frustum planes of a view-projection matrix, normalised, pointing in.
fn frustum(m: &Mat4) -> [Vec4; 6] {
    let r = [m.row(0), m.row(1), m.row(2), m.row(3)];
    let mut p = [
        r[3] + r[0],
        r[3] - r[0],
        r[3] + r[1],
        r[3] - r[1],
        r[2],
        r[3] - r[2],
    ];
    for v in &mut p {
        *v /= v.truncate().length();
    }
    p
}

/// Draws one frame into an offscreen texture and gives its pixels back
/// (RGBA, `size.0` x `size.1`).
pub fn render_to_pixels(
    g: &Gfx,
    r: &mut Renderer,
    size: (u32, u32),
    eye: Vec3,
    yaw: f32,
    pitch: f32,
    ui: &[UiVertex],
) -> Result<Vec<u8>> {
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let tex = g.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("shot"),
        size: wgpu::Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = tex.create_view(&Default::default());
    r.render(&g.device, &g.queue, &view, size, eye, yaw, pitch, ui);
    let row = (size.0 * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let buf = g.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("readback"),
        size: (row * size.1) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = g.device.create_command_encoder(&Default::default());
    enc.copy_texture_to_buffer(
        tex.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buf,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: Some(size.1),
            },
        },
        wgpu::Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: 1,
        },
    );
    g.queue.submit([enc.finish()]);
    let slice = buf.slice(..);
    slice.map_async(wgpu::MapMode::Read, |_| {});
    g.device
        .poll(wgpu::PollType::wait_indefinitely())
        .map_err(|e| anyhow!("waiting for the GPU: {e:?}"))?;
    let data = slice
        .get_mapped_range()
        .map_err(|e| anyhow!("reading the frame back: {e:?}"))?;
    let mut out = Vec::with_capacity((size.0 * size.1 * 4) as usize);
    for y in 0..size.1 {
        let s = (y * row) as usize;
        out.extend_from_slice(&data[s..s + (size.0 * 4) as usize]);
    }
    Ok(out)
}

/// The present mode a window's swapchain uses: Fifo whenever the surface offers it, which every
/// conforming one does. Mailbox was seen stalling a Mali driver for seconds inside a present,
/// long enough for Android to report the app as not responding, so it is never chosen; only a
/// surface without Fifo gets whatever it lists first.
pub fn present_mode(p: crate::touch::Pacing) -> wgpu::PresentMode {
    match p {
        crate::touch::Pacing::Fifo => wgpu::PresentMode::Fifo,
        crate::touch::Pacing::Mailbox => wgpu::PresentMode::Mailbox,
        crate::touch::Pacing::Immediate => wgpu::PresentMode::Immediate,
    }
}

pub fn first_present_mode(modes: &[wgpu::PresentMode]) -> wgpu::PresentMode {
    if modes.contains(&wgpu::PresentMode::Fifo) {
        wgpu::PresentMode::Fifo
    } else {
        modes.first().copied().unwrap_or(wgpu::PresentMode::Fifo)
    }
}

#[cfg(test)]
mod present_tests {
    use super::*;
    use wgpu::PresentMode::*;

    #[test]
    fn fifo_first() {
        assert_eq!(first_present_mode(&[Mailbox, Immediate, Fifo]), Fifo);
        assert_eq!(first_present_mode(&[Mailbox]), Mailbox);
        assert_eq!(first_present_mode(&[]), Fifo);
    }
}

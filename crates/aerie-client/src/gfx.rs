//! The GPU: finding a device (Vulkan first, OpenGL ES as the fallback), the
//! surface that comes and goes with an Android window, and the renderer that
//! draws the terrain into any colour target.

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::{Result, anyhow, bail};
use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec3, Vec4};
use wgpu::util::DeviceExt;
use winit::event_loop::OwnedDisplayHandle;
use winit::window::Window;

use crate::mesh::{Mesh, Vertex};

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
}

fn limits_for(adapter: &wgpu::Adapter) -> wgpu::Limits {
    // What a phone's OpenGL ES can give is the floor.
    wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits())
}

fn open_device(adapter: &wgpu::Adapter) -> Result<(wgpu::Device, wgpu::Queue)> {
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("aerie"),
        required_features: wgpu::Features::empty(),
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
        self.surface = Some(Surface { surface, config });
        Ok(())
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
    atlas: [f32; 4],
    cam: [f32; 4],
    fog_color: [f32; 4],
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
    center: Vec3,
}

/// What it takes to draw the world into a colour target of one format.
pub struct Renderer {
    pipeline: wgpu::RenderPipeline,
    ui_pipeline: wgpu::RenderPipeline,
    /// The UI atlas: its texture, the group it is bound in and the version
    /// of the pixels that went up.
    ui_tex: wgpu::Texture,
    ui_bind: wgpu::BindGroup,
    ui_version: u64,
    /// The touch controls' pictures and the version that went up.
    icon_tex: wgpu::Texture,
    icon_version: u64,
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
    /// Sections drawn in the last frame.
    pub drawn: usize,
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
            ],
        });
        let attrs = wgpu::vertex_attr_array![
            0 => Float32x3, 1 => Float32x2, 2 => Uint32, 3 => Unorm8x4
        ];
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("terrain"),
            layout: Some(&pl),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<Vertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &attrs,
                })],
            },
            primitive: wgpu::PrimitiveState {
                cull_mode: Some(wgpu::Face::Back),
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(format.into())],
            }),
            multiview_mask: None,
            cache: None,
        });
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
        let globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("globals"),
            size: std::mem::size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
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
            ui_pipeline,
            ui_tex,
            ui_bind,
            ui_version: u64::MAX,
            icon_tex,
            icon_version: u64::MAX,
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
            drawn: 0,
        }
    }

    /// Uploads the block textures (again when the atlas changed).
    pub fn set_atlas(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        px: &[u8],
        dims: (u32, u32),
    ) {
        let tex = device.create_texture_with_data(
            queue,
            &wgpu::TextureDescriptor {
                label: Some("atlas"),
                size: wgpu::Extent3d {
                    width: dims.0,
                    height: dims.1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8UnormSrgb,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            px,
        );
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

    pub fn set_mesh(&mut self, device: &wgpu::Device, key: (i32, i32, i32), mesh: Option<&Mesh>) {
        let Some(m) = mesh else {
            self.meshes.remove(&key);
            return;
        };
        let vb = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::cast_slice(&m.vertices),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let ib = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::cast_slice(&m.indices),
            usage: wgpu::BufferUsages::INDEX,
        });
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
                center,
            },
        );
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
        if self.depth.as_ref().is_none_or(|d| d.1 != size) {
            let t = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("depth"),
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
            self.depth = Some((t.create_view(&Default::default()), size));
        }
        let dir = look_dir(yaw, pitch);
        let view = Mat4::look_to_rh(eye, dir, Vec3::Y);
        let aspect = size.0 as f32 / size.1 as f32;
        let proj = Mat4::perspective_rh(70f32.to_radians(), aspect, 0.1, 2000.0);
        let vp = proj * view;
        let g = Globals {
            view_proj: vp.to_cols_array_2d(),
            atlas: [
                self.atlas_dims.0 as f32,
                self.atlas_dims.1 as f32,
                self.fog.0,
                self.fog.1,
            ],
            cam: [eye.x, eye.y, eye.z, 0.0],
            fog_color: [
                (SKY[0] as f32).powf(2.2),
                (SKY[1] as f32).powf(2.2),
                (SKY[2] as f32).powf(2.2),
                1.0,
            ],
        };
        queue.write_buffer(&self.globals, 0, bytemuck::bytes_of(&g));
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
        let mut enc = device.create_command_encoder(&Default::default());
        {
            let depth = &self.depth.as_ref().unwrap().0;
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("world"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: SKY[0].powf(2.2),
                            g: SKY[1].powf(2.2),
                            b: SKY[2].powf(2.2),
                            a: 1.0,
                        }),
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
            self.drawn = 0;
            if let Some(bind) = &self.bind {
                pass.set_bind_group(0, bind, &[]);
            }
            if atlas_ready {
                pass.set_pipeline(&self.pipeline);
                for m in self.meshes.values() {
                    // A section's bounding sphere: 16 * sqrt(3).
                    if planes.iter().any(|p| p.dot(m.center.extend(1.0)) < -28.0) {
                        continue;
                    }
                    pass.set_vertex_buffer(0, m.vb.slice(..));
                    pass.set_index_buffer(m.ib.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(0..m.count, 0, 0..1);
                    self.drawn += 1;
                }
            }
            // The controls and the menus, with or without terrain under them.
            if !ui.is_empty() {
                pass.set_pipeline(&self.ui_pipeline);
                pass.set_bind_group(1, &self.ui_bind, &[]);
                pass.set_vertex_buffer(0, self.ui_buf.slice(..));
                pass.draw(0..ui.len() as u32, 0..1);
            }
        }
        queue.submit([enc.finish()]);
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

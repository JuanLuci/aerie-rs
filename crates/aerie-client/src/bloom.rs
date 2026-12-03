//! Bloom: the glow around the sun, the moon and full-bright blocks (the
//! official post effect's bloom, spec client-21). The world is drawn into
//! [`Bloom::scene`]; its alpha marks what glows (see `bloom.wgsl`). The
//! glow is picked out at half resolution, halved down a chain of smaller
//! textures with a blur, added back up, and laid over the scene onto the
//! frame by [`Bloom::composite`].
//!
//! The sunshafts (the official renderer's too) come from the same scene:
//! its light near the sun on screen, smeared towards the sun at a quarter
//! of the resolution, and added where they are brighter than the glow.
//!
//! `AERIE_NO_BLOOM` turns both off.

/// How strongly the glow is added (the official bloom intensity).
pub const INTENSITY: f32 = 0.3;
/// The power the glowing colour is raised to (the official bloom power).
pub const POWER: f32 = 8.0;
/// The most levels below the half-size one.
const LEVELS: usize = 5;
const LEVEL_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// How strongly the sunshafts are added (the official sunshaft intensity).
pub const SHAFT_INTENSITY: f32 = 0.3;

/// Whether the composite smooths edges (FXAA, as the official post effect
/// can): off unless `AERIE_FXAA` is 1, since it also softens the blocks'
/// pixel-art textures.
pub fn fxaa_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("AERIE_FXAA").is_ok_and(|v| v == "1"))
}

pub fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    crate::gfx::full_effects() && *ON.get_or_init(|| std::env::var_os("AERIE_NO_BLOOM").is_none())
}

pub struct Bloom {
    format: wgpu::TextureFormat,
    select: wgpu::RenderPipeline,
    down: wgpu::RenderPipeline,
    up: wgpu::RenderPipeline,
    composite: wgpu::RenderPipeline,
    shaft_mask: wgpu::RenderPipeline,
    shaft_blur: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    params: wgpu::BindGroupLayout,
    /// The sun on screen this frame: its place (0..1), the shafts'
    /// strength (0: none) and the frame's width over its height.
    sun_buf: wgpu::Buffer,
    sun_bind: wgpu::BindGroup,
    shafts: bool,
    sampler: wgpu::Sampler,
    /// Bound where a pass reads no glow (a pass may not read its target).
    blank: wgpu::TextureView,
    targets: Option<Targets>,
}

struct Level {
    view: wgpu::TextureView,
    size: (u32, u32),
}

/// One full-target draw: what it reads, its numbers, where it draws.
struct Step {
    bind: wgpu::BindGroup,
    params: wgpu::BindGroup,
    /// The level drawn into.
    to: usize,
}

struct Targets {
    size: (u32, u32),
    scene: wgpu::TextureView,
    /// The glow's levels, halving from half the scene's size, then the two
    /// sunshaft textures.
    levels: Vec<Level>,
    /// Select, then the downs.
    downs: Vec<Step>,
    /// The ups, smallest first.
    ups: Vec<Step>,
    /// The sunshafts' mask, then their smear.
    shafts: [Step; 2],
    composite: (wgpu::BindGroup, wgpu::BindGroup),
}

fn texture(
    device: &wgpu::Device,
    label: &str,
    size: (u32, u32),
    format: wgpu::TextureFormat,
) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&Default::default())
}

impl Bloom {
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("bloom"),
            source: wgpu::ShaderSource::Wgsl(include_str!("bloom.wgsl").into()),
        });
        let tex = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("bloom"),
            entries: &[
                tex(0),
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                tex(2),
                tex(3),
            ],
        });
        let params = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("bloom params"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let sun_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("bloom sun"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let sun_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("bloom sun"),
            size: 32,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sun_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("bloom sun"),
            layout: &sun_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: sun_buf.as_entire_binding(),
            }],
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("bloom"),
            bind_group_layouts: &[Some(&layout), Some(&params), Some(&sun_layout)],
            immediate_size: 0,
        });
        let pipeline = |label, fs, format, blend| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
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
                    entry_point: Some(fs),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let add = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
        let select = pipeline("bloom select", "select_fs", LEVEL_FORMAT, None);
        let down = pipeline("bloom down", "down_fs", LEVEL_FORMAT, None);
        let up = pipeline(
            "bloom up",
            "up_fs",
            LEVEL_FORMAT,
            Some(wgpu::BlendState {
                color: add,
                alpha: add,
            }),
        );
        let composite = pipeline("bloom composite", "composite_fs", format, None);
        let shaft_mask = pipeline("sunshaft mask", "shaft_mask_fs", LEVEL_FORMAT, None);
        let shaft_blur = pipeline("sunshaft blur", "shaft_blur_fs", LEVEL_FORMAT, None);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("bloom"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let blank = texture(device, "bloom blank", (1, 1), LEVEL_FORMAT);
        Self {
            format,
            select,
            down,
            up,
            composite,
            shaft_mask,
            shaft_blur,
            layout,
            params,
            sun_buf,
            sun_bind,
            shafts: false,
            sampler,
            blank,
            targets: None,
        }
    }

    /// Makes the textures for a scene of `size` (if not made yet).
    pub fn prepare(&mut self, device: &wgpu::Device, size: (u32, u32)) {
        if self.targets.as_ref().is_some_and(|t| t.size == size) {
            return;
        }
        let scene = texture(device, "bloom scene", size, self.format);
        let mut levels = Vec::new();
        let mut s = ((size.0 / 2).max(1), (size.1 / 2).max(1));
        while levels.len() <= LEVELS {
            levels.push(Level {
                view: texture(device, "bloom level", s, LEVEL_FORMAT),
                size: s,
            });
            if s.0 < 16 || s.1 < 16 {
                break;
            }
            s = ((s.0 / 2).max(1), (s.1 / 2).max(1));
        }
        // The sunshafts at a quarter of the scene (or the smallest level).
        let n = levels.len();
        let quarter = levels[1.min(n - 1)].size;
        for _ in 0..2 {
            levels.push(Level {
                view: texture(device, "sunshafts", quarter, LEVEL_FORMAT),
                size: quarter,
            });
        }
        let bind =
            |src: &wgpu::TextureView, glow: &wgpu::TextureView, shaft: &wgpu::TextureView| {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("bloom"),
                    layout: &self.layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(src),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::Sampler(&self.sampler),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(glow),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: wgpu::BindingResource::TextureView(shaft),
                        },
                    ],
                })
            };
        let params_with = |src: (u32, u32), w: f32| {
            use wgpu::util::DeviceExt;
            let k = [1.0 / src.0 as f32, 1.0 / src.1 as f32, INTENSITY, w];
            let buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("bloom params"),
                contents: bytemuck::cast_slice(&k),
                usage: wgpu::BufferUsages::UNIFORM,
            });
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("bloom params"),
                layout: &self.params,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buf.as_entire_binding(),
                }],
            })
        };
        let params = |src: (u32, u32)| params_with(src, POWER);
        let mut downs = vec![Step {
            bind: bind(&scene, &self.blank, &self.blank),
            params: params(size),
            to: 0,
        }];
        for i in 1..n {
            downs.push(Step {
                bind: bind(&levels[i - 1].view, &self.blank, &self.blank),
                params: params(levels[i - 1].size),
                to: i,
            });
        }
        let ups = (0..n.saturating_sub(1))
            .rev()
            .map(|i| Step {
                bind: bind(&levels[i + 1].view, &self.blank, &self.blank),
                params: params(levels[i + 1].size),
                to: i,
            })
            .collect();
        let shafts = [
            Step {
                bind: bind(&scene, &self.blank, &self.blank),
                params: params(size),
                to: n,
            },
            Step {
                bind: bind(&levels[n].view, &self.blank, &self.blank),
                params: params(quarter),
                to: n + 1,
            },
        ];
        let composite = (
            bind(&scene, &levels[0].view, &levels[n + 1].view),
            params_with(size, fxaa_on() as u8 as f32),
        );
        self.targets = Some(Targets {
            size,
            scene,
            levels,
            downs,
            ups,
            shafts,
            composite,
        });
    }

    /// Where the world is drawn (after [`Bloom::prepare`]).
    pub fn scene(&self) -> Option<&wgpu::TextureView> {
        self.targets.as_ref().map(|t| &t.scene)
    }

    /// Where the sun is this frame: its place on screen (0..1, y down),
    /// how strong its shafts are (0: none) and the frame's aspect.
    pub fn set_sun(&mut self, queue: &wgpu::Queue, at: [f32; 2], strength: f32, aspect: f32) {
        self.shafts = strength > 0.0;
        let k = [at[0], at[1], strength * SHAFT_INTENSITY, aspect];
        queue.write_buffer(&self.sun_buf, 0, bytemuck::cast_slice(&k));
    }

    /// The screen's wobble inside a fluid (spec client-06): amplitude in
    /// pixels and frequency (amplitude 0: none), at `time` seconds.
    pub fn set_distortion(&mut self, queue: &wgpu::Queue, wobble: [f32; 2], time: f32) {
        let k = [wobble[0], wobble[1], time, 0.0];
        queue.write_buffer(&self.sun_buf, 16, bytemuck::cast_slice(&k));
    }

    /// Picks the glow and the sunshafts out of the scene and blurs them.
    pub fn chain(&self, enc: &mut wgpu::CommandEncoder) {
        let Some(t) = &self.targets else { return };
        let draw = |enc: &mut wgpu::CommandEncoder, s: &Step, pipeline, load| {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("bloom"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &t.levels[s.to].view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &s.bind, &[]);
            pass.set_bind_group(1, &s.params, &[]);
            pass.set_bind_group(2, &self.sun_bind, &[]);
            pass.draw(0..3, 0..1);
        };
        let clear = wgpu::LoadOp::Clear(wgpu::Color::BLACK);
        for (i, s) in t.downs.iter().enumerate() {
            draw(
                enc,
                s,
                if i == 0 { &self.select } else { &self.down },
                clear,
            );
        }
        for s in &t.ups {
            draw(enc, s, &self.up, wgpu::LoadOp::Load);
        }
        if self.shafts {
            draw(enc, &t.shafts[0], &self.shaft_mask, clear);
            draw(enc, &t.shafts[1], &self.shaft_blur, clear);
        }
    }

    /// Lays the scene and its glow over the whole of `pass`'s target.
    pub fn composite(&self, pass: &mut wgpu::RenderPass<'_>) {
        let Some(t) = &self.targets else { return };
        pass.set_pipeline(&self.composite);
        pass.set_bind_group(0, &t.composite.0, &[]);
        pass.set_bind_group(1, &t.composite.1, &[]);
        pass.set_bind_group(2, &self.sun_bind, &[]);
        pass.draw(0..3, 0..1);
    }
}

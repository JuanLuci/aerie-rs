//! Bloom: the glow around the sun, the moon and full-bright blocks (the
//! official post effect's bloom, spec client-21). The world is drawn into
//! [`Bloom::scene`]; its alpha marks what glows (see `bloom.wgsl`). The
//! glow is picked out at half resolution, halved down a chain of smaller
//! textures with a blur, added back up, and laid over the scene onto the
//! frame by [`Bloom::composite`].
//!
//! `AERIE_NO_BLOOM` turns it off.

/// How strongly the glow is added (the official bloom intensity).
pub const INTENSITY: f32 = 0.3;
/// The power the glowing colour is raised to (the official bloom power).
pub const POWER: f32 = 8.0;
/// The most levels below the half-size one.
const LEVELS: usize = 5;
const LEVEL_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

pub fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("AERIE_NO_BLOOM").is_none())
}

pub struct Bloom {
    format: wgpu::TextureFormat,
    select: wgpu::RenderPipeline,
    down: wgpu::RenderPipeline,
    up: wgpu::RenderPipeline,
    composite: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    params: wgpu::BindGroupLayout,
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
    levels: Vec<Level>,
    /// Select, then the downs.
    downs: Vec<Step>,
    /// The ups, smallest first.
    ups: Vec<Step>,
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
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("bloom"),
            bind_group_layouts: &[Some(&layout), Some(&params)],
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
            layout,
            params,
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
        let bind = |src: &wgpu::TextureView, glow: &wgpu::TextureView| {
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
                ],
            })
        };
        let params = |src: (u32, u32)| {
            use wgpu::util::DeviceExt;
            let k = [1.0 / src.0 as f32, 1.0 / src.1 as f32, INTENSITY, POWER];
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
        let mut downs = vec![Step {
            bind: bind(&scene, &self.blank),
            params: params(size),
            to: 0,
        }];
        for i in 1..levels.len() {
            downs.push(Step {
                bind: bind(&levels[i - 1].view, &self.blank),
                params: params(levels[i - 1].size),
                to: i,
            });
        }
        let ups = (0..levels.len().saturating_sub(1))
            .rev()
            .map(|i| Step {
                bind: bind(&levels[i + 1].view, &self.blank),
                params: params(levels[i + 1].size),
                to: i,
            })
            .collect();
        let composite = (bind(&scene, &levels[0].view), params(size));
        self.targets = Some(Targets {
            size,
            scene,
            levels,
            downs,
            ups,
            composite,
        });
    }

    /// Where the world is drawn (after [`Bloom::prepare`]).
    pub fn scene(&self) -> Option<&wgpu::TextureView> {
        self.targets.as_ref().map(|t| &t.scene)
    }

    /// Picks the glow out of the scene and blurs it.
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
    }

    /// Lays the scene and its glow over the whole of `pass`'s target.
    pub fn composite(&self, pass: &mut wgpu::RenderPass<'_>) {
        let Some(t) = &self.targets else { return };
        pass.set_pipeline(&self.composite);
        pass.set_bind_group(0, &t.composite.0, &[]);
        pass.set_bind_group(1, &t.composite.1, &[]);
        pass.draw(0..3, 0..1);
    }
}

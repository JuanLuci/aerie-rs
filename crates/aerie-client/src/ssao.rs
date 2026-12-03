//! Ambient occlusion (spec client-24 3.3): the darkening in corners, under
//! overhangs and around what stands on the ground. Worked out at half
//! resolution from the depth of the solid world, smoothed keeping edges,
//! and multiplied into the frame before the sky, fluids and particles are
//! drawn. The shaders are `fs_ssao*` in `shader.wgsl`.
//!
//! `AERIE_NO_SSAO` turns it off.

/// The occlusion targets: occlusion and packed distance, 8 bits each.
const AO_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// The solid world's second target: whether a pixel receives the
/// occlusion and its exponent (`ao_info` in the shader).
pub const MASK_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rg8Unorm;

pub fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    crate::gfx::full_effects() && *ON.get_or_init(|| std::env::var_os("AERIE_NO_SSAO").is_none())
}

pub struct Ssao {
    layout: wgpu::BindGroupLayout,
    ssao: wgpu::RenderPipeline,
    blur: wgpu::RenderPipeline,
    apply: wgpu::RenderPipeline,
    targets: Option<Targets>,
}

struct Targets {
    /// The world's size (the depth's).
    size: (u32, u32),
    raw: wgpu::TextureView,
    smooth: wgpu::TextureView,
    /// Full resolution, written by the solid world (`MASK_FORMAT`).
    mask: wgpu::TextureView,
    /// Depth and the smoothed occlusion: for the occlusion pass (which
    /// reads only the depth) and the apply pass.
    read_smooth: wgpu::BindGroup,
    /// Depth and the raw occlusion: for the blur.
    read_raw: wgpu::BindGroup,
}

impl Ssao {
    /// `globals` is the scene's group 0 layout; `format` the frame's.
    pub fn new(
        device: &wgpu::Device,
        module: &wgpu::ShaderModule,
        globals: &wgpu::BindGroupLayout,
        format: wgpu::TextureFormat,
    ) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ssao"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 8,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 9,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 10,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ssao"),
            bind_group_layouts: &[Some(globals), Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = |label, fs, format, blend| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pl),
                vertex: wgpu::VertexState {
                    module,
                    entry_point: Some("sky_vs"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module,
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
        // The frame times the occlusion; its alpha (the bloom's mask) kept.
        let multiply = wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::Dst,
                dst_factor: wgpu::BlendFactor::Zero,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::Zero,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
        };
        Self {
            ssao: pipeline("ssao", "fs_ssao", AO_FORMAT, None),
            blur: pipeline("ssao blur", "fs_ssao_blur", AO_FORMAT, None),
            apply: pipeline("ssao apply", "fs_ssao_apply", format, Some(multiply)),
            layout,
            targets: None,
        }
    }

    /// Makes the targets for a world of `size` whose depth is `depth`
    /// (made with `TEXTURE_BINDING`); call when either changes.
    pub fn prepare(&mut self, device: &wgpu::Device, size: (u32, u32), depth: &wgpu::TextureView) {
        let half = ((size.0 / 2).max(1), (size.1 / 2).max(1));
        let mask = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("ssao mask"),
                size: wgpu::Extent3d {
                    width: size.0.max(1),
                    height: size.1.max(1),
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: MASK_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&Default::default());
        let target = |label| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d {
                        width: half.0,
                        height: half.1,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: AO_FORMAT,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                        | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                })
                .create_view(&Default::default())
        };
        let raw = target("ssao raw");
        let smooth = target("ssao smooth");
        let bind = |label, ao: &wgpu::TextureView| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 8,
                        resource: wgpu::BindingResource::TextureView(depth),
                    },
                    wgpu::BindGroupEntry {
                        binding: 9,
                        resource: wgpu::BindingResource::TextureView(ao),
                    },
                    wgpu::BindGroupEntry {
                        binding: 10,
                        resource: wgpu::BindingResource::TextureView(&mask),
                    },
                ],
            })
        };
        self.targets = Some(Targets {
            size,
            read_smooth: bind("ssao read smooth", &smooth),
            read_raw: bind("ssao read raw", &raw),
            raw,
            smooth,
            mask,
        });
    }

    /// The smoothed occlusion with the packed distance (the water reads
    /// the distance).
    pub fn dist_view(&self) -> Option<&wgpu::TextureView> {
        self.targets.as_ref().map(|t| &t.smooth)
    }

    /// The solid world's second target.
    pub fn mask_view(&self) -> Option<&wgpu::TextureView> {
        self.targets.as_ref().map(|t| &t.mask)
    }

    /// The size the targets were made for.
    pub fn size(&self) -> Option<(u32, u32)> {
        self.targets.as_ref().map(|t| t.size)
    }

    /// The occlusion of the depth so far, multiplied into `frame`.
    /// `globals` is the scene's group 0.
    pub fn run(
        &self,
        enc: &mut wgpu::CommandEncoder,
        globals: &wgpu::BindGroup,
        frame: &wgpu::TextureView,
    ) {
        let Some(t) = &self.targets else {
            return;
        };
        let pass = |enc: &mut wgpu::CommandEncoder,
                    label,
                    view: &wgpu::TextureView,
                    load,
                    pipeline: &wgpu::RenderPipeline,
                    bind: &wgpu::BindGroup| {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some(label),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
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
            pass.set_bind_group(0, globals, &[]);
            pass.set_bind_group(1, bind, &[]);
            pass.draw(0..3, 0..1);
        };
        let clear = wgpu::LoadOp::Clear(wgpu::Color::WHITE);
        // The occlusion pass reads only the depth; the smoothed target in
        // its group is not the one it writes.
        pass(enc, "ssao", &t.raw, clear, &self.ssao, &t.read_smooth);
        pass(enc, "ssao blur", &t.smooth, clear, &self.blur, &t.read_raw);
        pass(
            enc,
            "ssao apply",
            frame,
            wgpu::LoadOp::Load,
            &self.apply,
            &t.read_smooth,
        );
    }
}

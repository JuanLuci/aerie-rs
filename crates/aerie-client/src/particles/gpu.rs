//! Drawing the particles: one instance per particle, six corners made in
//! the vertex shader, one draw. Colours are premultiplied, so blended and
//! additive particles share one pipeline (an additive one writes no alpha);
//! depth is tested and not written. The particle textures live in one sheet
//! (`atlas`), uploaded piece by piece as pictures are first used.

use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec3};

use super::Particles;
use crate::gfx::DEPTH_FORMAT;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct Instance {
    /// Centre, and the turn of the quad in radians.
    pub pos_angle: [f32; 4],
    /// Width, height, additive (1) or not, eroded (1) or faded.
    pub size_mode: [f32; 4],
    /// The frame in the sheet: left, top, right, bottom.
    pub uv: [f32; 4],
    /// sRGB colour and opacity.
    pub color: [u8; 4],
    /// The quad's up direction when `w` is 1, else it faces the camera.
    pub axis: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Frame {
    view_proj: [[f32; 4]; 4],
    cam: [f32; 4],
    right: [f32; 4],
    up: [f32; 4],
    /// Fog start and end.
    fog: [f32; 4],
    fog_color: [f32; 4],
}

pub struct FxGpu {
    pipeline: wgpu::RenderPipeline,
    frame: wgpu::Buffer,
    instances: wgpu::Buffer,
    capacity: usize,
    sheet: wgpu::Texture,
    bind: wgpu::BindGroup,
    count: u32,
    /// Nothing of the sheet has gone up to this renderer yet.
    fresh: bool,
}

impl FxGpu {
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat, sheet: u32, cap: usize) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("particles"),
            source: wgpu::ShaderSource::Wgsl(include_str!("particles.wgsl").into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("particles"),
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
        let attrs = wgpu::vertex_attr_array![
            0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Unorm8x4, 4 => Float32x4
        ];
        let premultiplied = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
            operation: wgpu::BlendOperation::Add,
        };
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("particles"),
            layout: Some(&pl),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("fx_vs"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<Instance>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &attrs,
                })],
            },
            primitive: Default::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fx_fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState {
                        color: premultiplied,
                        alpha: crate::gfx::KEEP_ALPHA.alpha,
                    }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let frame = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("particles frame"),
            size: std::mem::size_of::<Frame>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let instances = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("particles"),
            size: (cap.max(1) * std::mem::size_of::<Instance>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sheet_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("particle sheet"),
            size: wgpu::Extent3d {
                width: sheet,
                height: sheet,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("particles"),
            layout: &layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: frame.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(
                        &sheet_tex.create_view(&Default::default()),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });
        Self {
            pipeline,
            frame,
            instances,
            capacity: cap.max(1),
            sheet: sheet_tex,
            bind,
            count: 0,
            fresh: true,
        }
    }

    /// Takes this frame's particles and any new pictures of the sheet.
    pub fn upload(&mut self, queue: &wgpu::Queue, p: &mut Particles) {
        if self.fresh {
            self.fresh = false;
            if p.atlas.taken {
                p.atlas.reupload();
            }
        }
        for u in p.atlas.pending.drain(..) {
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.sheet,
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: u.at.0,
                        y: u.at.1,
                        z: 0,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                &u.px,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(u.size.0 * 4),
                    rows_per_image: Some(u.size.1),
                },
                wgpu::Extent3d {
                    width: u.size.0,
                    height: u.size.1,
                    depth_or_array_layers: 1,
                },
            );
            p.atlas.taken = true;
        }
        let n = p.instances.len().min(self.capacity);
        if n > 0 {
            queue.write_buffer(&self.instances, 0, bytemuck::cast_slice(&p.instances[..n]));
        }
        self.count = n as u32;
    }

    /// The camera of the frame about to be drawn.
    pub fn set_camera(
        &self,
        queue: &wgpu::Queue,
        vp: Mat4,
        eye: Vec3,
        dir: Vec3,
        fog: (f32, f32),
        fog_color: [f32; 4],
    ) {
        if self.count == 0 {
            return;
        }
        let right = dir.cross(Vec3::Y).normalize_or(Vec3::X);
        let up = right.cross(dir).normalize_or(Vec3::Y);
        let f = Frame {
            view_proj: vp.to_cols_array_2d(),
            cam: [eye.x, eye.y, eye.z, 0.0],
            right: [right.x, right.y, right.z, 0.0],
            up: [up.x, up.y, up.z, 0.0],
            fog: [fog.0, fog.1, 0.0, 0.0],
            fog_color,
        };
        queue.write_buffer(&self.frame, 0, bytemuck::bytes_of(&f));
    }

    /// Draws them into the world pass (after the terrain).
    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>) {
        if self.count == 0 {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bind, &[]);
        pass.set_vertex_buffer(0, self.instances.slice(..));
        pass.draw(0..6, 0..self.count);
    }
}

//! What the water shading reads (spec client-06 and client-24 4.3): a copy
//! of the solid world at half resolution (the refracted scene behind the
//! surface) and the distance to it (the ambient occlusion's packed
//! distance), group 1 of the terrain pipelines. Only where the world is
//! drawn into a texture of ours (with bloom) and the occlusion runs; else
//! a blank group is bound and the water keeps its simpler shading.

pub struct Water {
    pub layout: wgpu::BindGroupLayout,
    blank: wgpu::BindGroup,
    sampler: wgpu::Sampler,
    copy: Option<Copy>,
}

struct Copy {
    /// The world's size it was made for.
    size: (u32, u32),
    view: wgpu::TextureView,
    /// The scene, as the blit's source.
    from: wgpu::BindGroup,
    /// For the fluids: the copy and the distance.
    bind: wgpu::BindGroup,
}

impl Water {
    pub fn new(device: &wgpu::Device) -> Self {
        let texture = |binding, filterable| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("water"),
            entries: &[
                texture(11, true),
                wgpu::BindGroupLayoutEntry {
                    binding: 12,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                texture(13, false),
            ],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("water"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let pixel = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("water blank"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            // Never read meaningfully: the water is told the copy is off.
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let pixel = pixel.create_view(&Default::default());
        let blank = Self::group(device, &layout, &pixel, &sampler, &pixel);
        Self {
            layout,
            blank,
            sampler,
            copy: None,
        }
    }

    fn group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        scene: &wgpu::TextureView,
        sampler: &wgpu::Sampler,
        dist: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("water"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 11,
                    resource: wgpu::BindingResource::TextureView(scene),
                },
                wgpu::BindGroupEntry {
                    binding: 12,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 13,
                    resource: wgpu::BindingResource::TextureView(dist),
                },
            ],
        })
    }

    /// Makes the copy for a world of `size` drawn into `scene`, with the
    /// distance in `dist`. `blit` is the copy pass's source layout and
    /// sampler; `format` the scene's.
    #[allow(clippy::too_many_arguments)]
    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        size: (u32, u32),
        scene: &wgpu::TextureView,
        dist: &wgpu::TextureView,
        blit_layout: &wgpu::BindGroupLayout,
        blit_sampler: &wgpu::Sampler,
        format: wgpu::TextureFormat,
    ) {
        let half = ((size.0 / 2).max(1), (size.1 / 2).max(1));
        let view = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("water scene copy"),
                size: wgpu::Extent3d {
                    width: half.0,
                    height: half.1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&Default::default());
        let from = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("water copy source"),
            layout: blit_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(scene),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(blit_sampler),
                },
            ],
        });
        let bind = Self::group(device, &self.layout, &view, &self.sampler, dist);
        self.copy = Some(Copy {
            size,
            view,
            from,
            bind,
        });
    }

    pub fn size(&self) -> Option<(u32, u32)> {
        self.copy.as_ref().map(|c| c.size)
    }

    /// Forgets the copy (the world is not drawn into a texture of ours).
    pub fn drop_copy(&mut self) {
        self.copy = None;
    }

    /// The group the fluids read: the copy when `active`, else blank.
    pub fn bind(&self, active: bool) -> &wgpu::BindGroup {
        match &self.copy {
            Some(c) if active => &c.bind,
            _ => &self.blank,
        }
    }

    /// Copies the scene so far with `blit` (a full-frame copy pipeline).
    pub fn copy(&self, enc: &mut wgpu::CommandEncoder, blit: &wgpu::RenderPipeline) {
        let Some(c) = &self.copy else {
            return;
        };
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("water scene copy"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &c.view,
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
        pass.set_pipeline(blit);
        pass.set_bind_group(0, &c.from, &[]);
        pass.draw(0..3, 0..1);
    }
}

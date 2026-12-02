//! The sky's pictures (spec client-21): the sun, the moon of the current
//! phase, the stars and up to four cloud layers, each a texture of the
//! assets bound for the sky pass, swapped when the weather changes them.

/// Slots, in binding order after the sampler.
pub const SUN: usize = 0;
pub const MOON: usize = 1;
pub const STARS: usize = 2;
pub const CLOUDS: usize = 3;
pub const SLOTS: usize = 7;

/// The sun's picture (the official sky always draws this one).
pub const SUN_TEXTURE: &str = "Sky/Sun.png";

pub struct SkyTextures {
    pub layout: wgpu::BindGroupLayout,
    pub bind: wgpu::BindGroup,
    views: Vec<wgpu::TextureView>,
    sampler: wgpu::Sampler,
    /// What each slot holds (`None`: nothing, a clear pixel).
    names: [Option<String>; SLOTS],
}

fn texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    w: u32,
    h: u32,
    px: &[u8],
) -> wgpu::TextureView {
    let size = wgpu::Extent3d {
        width: w,
        height: h,
        depth_or_array_layers: 1,
    };
    let t = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("sky"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        t.as_image_copy(),
        px,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(4 * w),
            rows_per_image: Some(h),
        },
        size,
    );
    t.create_view(&Default::default())
}

/// A clear 1x1 picture (new textures start zeroed).
fn clear(device: &wgpu::Device) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("sky clear"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&Default::default())
}

impl SkyTextures {
    pub fn new(device: &wgpu::Device) -> Self {
        let mut entries = vec![wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        }];
        for i in 0..SLOTS {
            entries.push(wgpu::BindGroupLayoutEntry {
                binding: 1 + i as u32,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            });
        }
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("sky textures"),
            entries: &entries,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("sky"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let views: Vec<_> = (0..SLOTS).map(|_| clear(device)).collect();
        let bind = Self::group(device, &layout, &sampler, &views);
        Self {
            layout,
            bind,
            views,
            sampler,
            names: Default::default(),
        }
    }

    fn group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        views: &[wgpu::TextureView],
    ) -> wgpu::BindGroup {
        let mut entries = vec![wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::Sampler(sampler),
        }];
        for (i, v) in views.iter().enumerate() {
            entries.push(wgpu::BindGroupEntry {
                binding: 1 + i as u32,
                resource: wgpu::BindingResource::TextureView(v),
            });
        }
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("sky textures"),
            layout,
            entries: &entries,
        })
    }

    /// What slot `i` holds.
    pub fn name(&self, i: usize) -> Option<&str> {
        self.names[i].as_deref()
    }

    /// Puts picture `px` (RGBA, `w` x `h`), named `name`, in slot `i`;
    /// `None` empties it.
    pub fn set(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        i: usize,
        name: Option<String>,
        px: Option<(u32, u32, Vec<u8>)>,
    ) {
        self.views[i] = match &px {
            Some((w, h, p)) if *w > 0 && *h > 0 => texture(device, queue, *w, *h, p),
            _ => clear(device),
        };
        self.names[i] = name;
        self.bind = Self::group(device, &self.layout, &self.sampler, &self.views);
    }
}

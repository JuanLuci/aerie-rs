//! The particle effects the server defines, turned into what the simulation
//! reads every frame: plain numbers, keyframe tracks sorted by time, and
//! enums as small Rust types. Built once when a registry packet arrives.

use std::collections::HashMap;
use std::sync::Arc;

use aerie_protocol::proto;

/// A value picked between `min` and `max` by a random number in 0..1.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Span {
    pub min: f32,
    pub max: f32,
}

impl Span {
    pub const ZERO: Span = Span { min: 0.0, max: 0.0 };

    pub fn one(v: f32) -> Self {
        Self { min: v, max: v }
    }

    pub fn at(&self, r: f32) -> f32 {
        self.min + (self.max - self.min) * r
    }

    fn of(r: &proto::Rangef) -> Self {
        Self {
            min: r.min,
            max: r.max,
        }
    }

    fn of_int(r: &proto::Range) -> Self {
        Self {
            min: r.min as f32,
            max: r.max as f32,
        }
    }
}

/// How a particle's quad faces the camera.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Facing {
    /// Faces the camera, turned by its own angle.
    Camera,
    /// Stands upright and turns about the vertical only.
    Upright,
    /// Stretched along the way it moves.
    Velocity,
}

/// How a particle is blended over what is behind it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blend {
    Alpha,
    Add,
    /// The opacity eats into the texture's alpha instead of fading it.
    Erode,
    /// Not drawn (screen distortion is not done).
    Hidden,
}

/// What hitting the terrain does to a particle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnHit {
    Expire,
    /// Stops where it hit and stays for the rest of its life.
    Stop,
}

/// A force field acting on the particles of one emitter.
#[derive(Clone, Copy, Debug, Default)]
pub struct Attractor {
    /// Its centre, from the emitter.
    pub pos: [f32; 3],
    /// When not zero, the pull is toward this axis through `pos`.
    pub axis: [f32; 3],
    /// Only particles this close feel it (0: all).
    pub radius: f32,
    pub radial: f32,
    pub tangent: f32,
    pub linear: [f32; 3],
    pub radial_kick: f32,
    pub tangent_kick: f32,
    pub linear_kick: [f32; 3],
    /// The share of the velocity kept after a second, per axis (0: none set).
    pub damping: [f32; 3],
}

impl Attractor {
    fn of(a: &proto::ParticleAttractor) -> Self {
        Self {
            pos: a.position.unwrap_or_default(),
            axis: a.radial_axis.unwrap_or_default(),
            radius: a.radius,
            radial: a.radial_acceleration,
            tangent: a.radial_tangent_acceleration,
            linear: a.linear_acceleration.unwrap_or_default(),
            radial_kick: a.radial_impulse,
            tangent_kick: a.radial_tangent_impulse,
            linear_kick: a.linear_impulse.unwrap_or_default(),
            damping: a.damping_multiplier.unwrap_or_default(),
        }
    }
}

/// Initial direction (degrees) and speed of what is emitted.
#[derive(Clone, Copy, Debug, Default)]
pub struct Launch {
    pub yaw: Span,
    pub pitch: Span,
    pub speed: Span,
}

impl Launch {
    fn of(v: &proto::InitialVelocity) -> Self {
        Self {
            yaw: v.yaw.as_ref().map_or(Span::ZERO, Span::of),
            pitch: v.pitch.as_ref().map_or(Span::ZERO, Span::of),
            speed: v.speed.as_ref().map_or(Span::ZERO, Span::of),
        }
    }
}

/// A track of keyframes over a particle's life (time 0..1).
pub type Track = Vec<(f32, Span)>;

/// One emitter's description.
#[derive(Debug)]
pub struct SpawnerDef {
    pub texture: Option<String>,
    /// Frame size in pixels (0: the whole texture).
    pub frame: (u32, u32),
    /// Flips: random U, random V, always U, always V.
    pub flips: [bool; 4],
    /// The height follows the width (one to one), or the frame's shape.
    pub square: bool,
    pub keep_aspect: bool,
    pub start_scale: [Span; 2],
    pub start_angle: Span,
    pub start_opacity: f32,
    pub start_frame: Option<Span>,
    pub start_color: Option<[f32; 3]>,
    pub scale: [Track; 2],
    pub angle: Track,
    pub opacity: Vec<(f32, f32)>,
    pub color: Vec<(f32, [f32; 3])>,
    pub frames: Track,
    pub cube: bool,
    pub emit_offset: Option<[Span; 3]>,
    pub emit_direction: bool,
    pub camera_offset: f32,
    pub life: f32,
    pub rate: Span,
    pub burst: bool,
    pub wave_delay: Option<Span>,
    pub total: Option<Span>,
    pub max_live: u32,
    pub launch: Option<Launch>,
    pub stretch: f32,
    pub facing: Facing,
    /// Collides with solid blocks (true) or with air (false).
    pub collide: Option<(bool, OnHit)>,
    pub blend: Blend,
    pub particle_life: Span,
    pub attractors: Vec<Attractor>,
}

fn color3(c: &proto::Color) -> [f32; 3] {
    [
        c.red as u8 as f32 / 255.0,
        c.green as u8 as f32 / 255.0,
        c.blue as u8 as f32 / 255.0,
    ]
}

pub fn tint(c: Option<&proto::Color>) -> [f32; 3] {
    c.map_or([1.0; 3], color3)
}

fn push(track: &mut Track, t: f32, v: Option<Span>) {
    if let Some(v) = v {
        track.push((t, v));
    }
}

impl SpawnerDef {
    /// `None` for a spawner with no particle to draw.
    pub fn of(s: &proto::ParticleSpawner) -> Option<Self> {
        let p = s.particle.as_ref()?;
        let uv = p.uv_option.0;
        let init = p.initial_animation_frame.as_ref();
        let mut scale: [Track; 2] = [Vec::new(), Vec::new()];
        let mut angle = Track::new();
        let mut opacity = Vec::new();
        let mut color = Vec::new();
        let mut frames = Track::new();
        let mut keys: Vec<(i32, &proto::ParticleAnimationFrame)> = p
            .animation_frames
            .iter()
            .flatten()
            .map(|(k, f)| (*k, f))
            .collect();
        keys.sort_by_key(|k| k.0);
        for (k, f) in keys {
            let t = (k as f32 / 100.0).clamp(0.0, 1.0);
            if let Some(sc) = &f.scale {
                push(&mut scale[0], t, sc.x.as_ref().map(Span::of));
                push(&mut scale[1], t, sc.y.as_ref().map(Span::of));
            }
            if let Some(r) = &f.rotation {
                push(&mut angle, t, r.z.as_ref().map(Span::of));
            }
            if f.opacity >= 0.0 {
                opacity.push((t, f.opacity));
            }
            if let Some(c) = &f.color {
                color.push((t, color3(c)));
            }
            push(&mut frames, t, f.frame_index.as_ref().map(Span::of_int));
        }
        let start_scale = init.and_then(|f| f.scale.as_ref());
        let sx = start_scale
            .and_then(|s| s.x.as_ref())
            .map_or(Span::one(1.0), Span::of);
        let sy = start_scale.and_then(|s| s.y.as_ref()).map_or(sx, Span::of);
        let ratio = p.scale_ratio_constraint.0;
        let collide = s.particle_collision.as_ref().and_then(|c| {
            let solid = match c.block_type.0 {
                1 => false,
                2 | 3 => true,
                _ => return None,
            };
            let on = if c.action.0 == 0 {
                OnHit::Expire
            } else {
                OnHit::Stop
            };
            Some((solid, on))
        });
        Some(Self {
            texture: p.texture_path.clone(),
            frame: p
                .frame_size
                .as_ref()
                .map_or((0, 0), |s| (s.width.max(0) as u32, s.height.max(0) as u32)),
            flips: [
                matches!(uv, 1 | 3),
                matches!(uv, 2 | 3),
                matches!(uv, 4 | 6),
                matches!(uv, 5 | 6),
            ],
            square: ratio == 0,
            keep_aspect: ratio == 1,
            start_scale: [sx, sy],
            start_angle: init
                .and_then(|f| f.rotation.as_ref())
                .and_then(|r| r.z.as_ref())
                .map_or(Span::ZERO, Span::of),
            start_opacity: init.map_or(1.0, |f| if f.opacity >= 0.0 { f.opacity } else { 1.0 }),
            start_frame: init.and_then(|f| f.frame_index.as_ref()).map(Span::of_int),
            start_color: init.and_then(|f| f.color.as_ref()).map(color3),
            scale,
            angle,
            opacity,
            color,
            frames,
            cube: s.shape.0 == 1,
            emit_offset: s.emit_offset.as_ref().map(span3),
            emit_direction: s.use_emit_direction,
            camera_offset: s.camera_offset,
            life: s.life_span,
            rate: s.spawn_rate.as_ref().map_or(Span::ZERO, Span::of),
            burst: s.spawn_burst,
            wave_delay: s.wave_delay.as_ref().map(Span::of),
            // Negative (-1): no total, it keeps spawning.
            total: s
                .total_particles
                .as_ref()
                .filter(|r| r.max >= 0)
                .map(Span::of_int),
            max_live: s.max_concurrent_particles.max(0) as u32,
            launch: s.initial_velocity.as_ref().map(Launch::of),
            stretch: s.velocity_stretch_multiplier,
            facing: match s.particle_rotation_influence.0 {
                2 => Facing::Upright,
                3 | 4 => Facing::Velocity,
                _ => Facing::Camera,
            },
            collide,
            blend: match s.render_mode.0 {
                1 => Blend::Add,
                2 => Blend::Erode,
                3 => Blend::Hidden,
                _ => Blend::Alpha,
            },
            particle_life: s
                .particle_life_span
                .as_ref()
                .map_or(Span::one(1.0), Span::of),
            attractors: s.attractors.iter().flatten().map(Attractor::of).collect(),
        })
    }
}

fn span3(r: &proto::RangeVector3f) -> [Span; 3] {
    [
        r.x.as_ref().map_or(Span::ZERO, Span::of),
        r.y.as_ref().map_or(Span::ZERO, Span::of),
        r.z.as_ref().map_or(Span::ZERO, Span::of),
    ]
}

/// One emitter of an effect, as the effect places and overrides it.
#[derive(Debug)]
pub struct GroupDef {
    pub spawner: String,
    pub offset: [f32; 3],
    /// Yaw, pitch, roll in degrees.
    pub rotation: [f32; 3],
    /// The effect's own rotation does not turn it.
    pub fixed: bool,
    pub delay: f32,
    pub rate: Option<Span>,
    pub wave_delay: Option<Span>,
    pub copies: u32,
    pub max_live: u32,
    /// The emitter itself moves.
    pub launch: Option<Launch>,
    pub emit_offset: Option<[Span; 3]>,
    pub life: Option<Span>,
    pub attractors: Vec<Attractor>,
}

/// An effect: emitters started together.
#[derive(Debug)]
pub struct SystemDef {
    pub groups: Vec<GroupDef>,
    pub life: f32,
    pub cull: f32,
    pub important: bool,
}

impl SystemDef {
    pub fn of(s: &proto::ParticleSystem) -> Self {
        Self {
            groups: s
                .spawners
                .iter()
                .flatten()
                .filter_map(|g| {
                    Some(GroupDef {
                        spawner: g.spawner_id.clone()?,
                        offset: g.position_offset.unwrap_or_default(),
                        rotation: g
                            .rotation_offset
                            .as_ref()
                            .map_or([0.0; 3], |d| [d.yaw, d.pitch, d.roll]),
                        fixed: g.fixed_rotation,
                        delay: g.start_delay.max(0.0),
                        rate: g.spawn_rate.as_ref().map(Span::of),
                        wave_delay: g.wave_delay.as_ref().map(Span::of),
                        copies: g.total_spawners.clamp(1, 16) as u32,
                        max_live: g.max_concurrent.max(0) as u32,
                        launch: g.initial_velocity.as_ref().map(Launch::of),
                        emit_offset: g.emit_offset.as_ref().map(span3),
                        life: g.life_span.as_ref().map(Span::of),
                        attractors: g.attractors.iter().flatten().map(Attractor::of).collect(),
                    })
                })
                .collect(),
            life: s.life_span,
            cull: s.cull_distance,
            important: s.is_important,
        }
    }
}

/// The block events a particle set has an effect for.
pub const BLOCK_EVENTS: usize = 10;

/// A block's particle set: the effect of each event, and how it is placed.
#[derive(Debug, Default)]
pub struct SetDef {
    pub color: Option<[f32; 3]>,
    pub scale: f32,
    pub offset: [f32; 3],
    pub systems: [Option<String>; BLOCK_EVENTS],
}

impl SetDef {
    pub fn of(s: &proto::BlockParticleSet) -> Self {
        let mut systems: [Option<String>; BLOCK_EVENTS] = Default::default();
        for (e, id) in s.particle_system_ids.iter().flatten() {
            if let Some(slot) = systems.get_mut(e.0 as usize) {
                *slot = Some(id.clone());
            }
        }
        Self {
            color: s.color.as_ref().map(color3),
            scale: if s.scale > 0.0 { s.scale } else { 1.0 },
            offset: s.position_offset.unwrap_or_default(),
            systems,
        }
    }
}

/// Everything the server defined, by name.
#[derive(Default)]
pub struct Library {
    pub systems: HashMap<String, Arc<SystemDef>>,
    pub spawners: HashMap<String, Arc<SpawnerDef>>,
    pub sets: HashMap<String, SetDef>,
    /// Block id: its particle set and its particle colour.
    pub blocks: HashMap<u16, (Option<String>, Option<[f32; 3]>)>,
}

impl Library {
    pub fn update_systems(&mut self, m: &proto::UpdateParticleSystems) {
        if m.r#type == proto::UpdateType::INIT {
            self.systems.clear();
        }
        for (k, s) in m.particle_systems.iter().flatten() {
            self.systems.insert(k.clone(), Arc::new(SystemDef::of(s)));
        }
        for k in m.removed_particle_systems.iter().flatten() {
            self.systems.remove(k);
        }
    }

    pub fn update_spawners(&mut self, m: &proto::UpdateParticleSpawners) {
        if m.r#type == proto::UpdateType::INIT {
            self.spawners.clear();
        }
        for (k, s) in m.particle_spawners.iter().flatten() {
            match SpawnerDef::of(s) {
                Some(d) => {
                    self.spawners.insert(k.clone(), Arc::new(d));
                }
                None => {
                    self.spawners.remove(k);
                }
            }
        }
        for k in m.removed_particle_spawners.iter().flatten() {
            self.spawners.remove(k);
        }
    }

    pub fn update_sets(&mut self, m: &proto::UpdateBlockParticleSets) {
        if m.r#type == proto::UpdateType::INIT {
            self.sets.clear();
        }
        for (k, s) in m.block_particle_sets.iter().flatten() {
            self.sets.insert(k.clone(), SetDef::of(s));
        }
    }

    pub fn update_blocks(&mut self, m: &proto::UpdateBlockTypes) {
        if m.r#type == proto::UpdateType::INIT {
            self.blocks.clear();
        }
        for (i, b) in m.block_types.iter().flatten() {
            if b.block_particle_set_id.is_some() || b.particle_color.is_some() {
                self.blocks.insert(
                    *i as u16,
                    (
                        b.block_particle_set_id.clone(),
                        b.particle_color.as_ref().map(color3),
                    ),
                );
            }
        }
    }
}

//! Weather, time of day and the scene lighting they make (spec client-21,
//! with the lighting inputs of client-07).
//!
//! [`WeatherDef`] is a weather as the client keeps it: every time-keyed list
//! sorted by hour, with a default when the server sends none.
//! [`Sample`] is a weather sampled at an hour. [`Weather`] runs the
//! current weather, transitions, the sun and moon and the cloud scroll, and
//! gives the [`SceneLight`] the shaders use.

use std::f32::consts::{FRAC_PI_2, PI, TAU};

/// An sRGB colour with alpha, 0..=255.
pub type Rgba8 = [u8; 4];

/// Time-keyed values, sorted by hour (0..24).
pub type Keys<T> = Vec<(f32, T)>;

/// One cloud layer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CloudDef {
    pub texture: Option<String>,
    pub speeds: Keys<f32>,
    pub colors: Keys<Rgba8>,
}

/// A weather as received (`Weather`), keys sorted, defaults filled in.
#[derive(Clone, Debug, PartialEq)]
pub struct WeatherDef {
    pub id: String,
    pub stars: Option<String>,
    /// Moon texture by phase.
    pub moons: Vec<(i32, String)>,
    pub clouds: [CloudDef; 4],
    pub sunlight_damping: Keys<f32>,
    pub sunlight_colors: Keys<Rgba8>,
    pub sky_top: Keys<Rgba8>,
    pub sky_bottom: Keys<Rgba8>,
    pub sky_sunset: Keys<Rgba8>,
    pub sun_colors: Keys<Rgba8>,
    pub sun_scales: Keys<f32>,
    pub sun_glow: Keys<Rgba8>,
    pub moon_colors: Keys<Rgba8>,
    pub moon_scales: Keys<f32>,
    pub moon_glow: Keys<Rgba8>,
    pub fog_colors: Keys<Rgba8>,
    pub fog_height_falloffs: Keys<f32>,
    pub fog_densities: Keys<f32>,
    pub screen_effect: Option<String>,
    pub screen_effect_colors: Keys<Rgba8>,
    pub color_filters: Keys<Rgba8>,
    pub water_tints: Keys<Rgba8>,
    /// Fog near and far distance.
    pub fog: (f32, f32),
    /// The mood fog's camera height: added to the camera's (`FogOptions`
    /// `FogHeightCameraOffset`), or its density at the viewer given
    /// outright (`FogHeightCameraFixed`).
    pub fog_camera_offset: f32,
    pub fog_camera_fixed: Option<f32>,
}

const WHITE: Rgba8 = [255; 4];
const WHITE_CLEAR: Rgba8 = [255, 255, 255, 0];

impl Default for WeatherDef {
    fn default() -> Self {
        Self::build(Default::default())
    }
}

/// Raw lists, as the packet has them (any order, possibly empty).
#[derive(Clone, Debug, Default)]
pub struct WeatherLists {
    pub id: String,
    pub stars: Option<String>,
    pub moons: Vec<(i32, String)>,
    pub clouds: Vec<CloudDef>,
    pub sunlight_damping: Keys<f32>,
    pub sunlight_colors: Keys<Rgba8>,
    pub sky_top: Keys<Rgba8>,
    pub sky_bottom: Keys<Rgba8>,
    pub sky_sunset: Keys<Rgba8>,
    pub sun_colors: Keys<Rgba8>,
    pub sun_scales: Keys<f32>,
    pub sun_glow: Keys<Rgba8>,
    pub moon_colors: Keys<Rgba8>,
    pub moon_scales: Keys<f32>,
    pub moon_glow: Keys<Rgba8>,
    pub fog_colors: Keys<Rgba8>,
    pub fog_height_falloffs: Keys<f32>,
    pub fog_densities: Keys<f32>,
    pub screen_effect: Option<String>,
    pub screen_effect_colors: Keys<Rgba8>,
    pub color_filters: Keys<Rgba8>,
    /// None: the sky-top keys are used.
    pub water_tints: Option<Keys<Rgba8>>,
    pub fog: Option<(f32, f32)>,
    pub fog_camera_offset: f32,
    pub fog_camera_fixed: Option<f32>,
}

fn keys<T: Copy>(mut k: Keys<T>, default: T) -> Keys<T> {
    if k.is_empty() {
        return vec![(0.0, default)];
    }
    k.sort_by(|a, b| a.0.total_cmp(&b.0));
    k
}

impl WeatherDef {
    pub fn build(l: WeatherLists) -> Self {
        let mut clouds: [CloudDef; 4] = Default::default();
        for (i, c) in l.clouds.into_iter().take(4).enumerate() {
            clouds[i] = c;
        }
        for c in &mut clouds {
            c.speeds.sort_by(|a, b| a.0.total_cmp(&b.0));
            c.colors = keys(std::mem::take(&mut c.colors), WHITE);
        }
        let sky_top = keys(l.sky_top, WHITE);
        Self {
            id: l.id,
            stars: l.stars,
            moons: l.moons,
            clouds,
            sunlight_damping: keys(l.sunlight_damping, 1.0),
            sunlight_colors: keys(l.sunlight_colors, WHITE),
            water_tints: match l.water_tints {
                Some(k) if !k.is_empty() => keys(k, WHITE),
                _ => sky_top.clone(),
            },
            sky_top,
            sky_bottom: keys(l.sky_bottom, WHITE),
            sky_sunset: keys(l.sky_sunset, WHITE),
            sun_colors: keys(l.sun_colors, WHITE),
            sun_scales: keys(l.sun_scales, 1.0),
            sun_glow: keys(l.sun_glow, WHITE_CLEAR),
            moon_colors: keys(l.moon_colors, WHITE),
            moon_scales: keys(l.moon_scales, 1.0),
            moon_glow: keys(l.moon_glow, WHITE_CLEAR),
            fog_colors: keys(l.fog_colors, WHITE),
            fog_height_falloffs: keys(l.fog_height_falloffs, 1.5),
            fog_densities: keys(l.fog_densities, 0.0),
            screen_effect: l.screen_effect,
            screen_effect_colors: keys(l.screen_effect_colors, WHITE),
            color_filters: keys(l.color_filters, WHITE),
            fog: l.fog.unwrap_or((0.0, 0.0)),
            fog_camera_offset: l.fog_camera_offset,
            fog_camera_fixed: l.fog_camera_fixed,
        }
    }
}

/// The two keys around `h` and how far between them (wrapping at 24).
fn around<T>(k: &Keys<T>, h: f32) -> (usize, usize, f32) {
    let n = k.len();
    let mut i = n - 1;
    for (j, (kh, _)) in k.iter().enumerate() {
        if *kh <= h {
            i = j;
        }
    }
    let j = (i + 1) % n;
    let (h0, mut h1, mut h) = (k[i].0, k[j].0, h);
    if h1 < h0 {
        h1 += 24.0;
        if h < h0 {
            h += 24.0;
        }
    }
    let t = if h1 != h0 { (h - h0) / (h1 - h0) } else { 0.0 };
    (i, j, t)
}

pub fn sample_f32(k: &Keys<f32>, h: f32) -> f32 {
    if k.len() == 1 {
        return k[0].1;
    }
    let (i, j, t) = around(k, h);
    k[i].1 * (1.0 - t) + k[j].1 * t
}

pub fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

pub fn linear_to_srgb(c: f32) -> f32 {
    if c < 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// A colour at `h` as sRGB 0..1 (alpha too): the keys are blended in linear
/// light and rounded back to bytes, as the official client does.
pub fn sample_color(k: &Keys<Rgba8>, h: f32) -> [f32; 4] {
    if k.len() == 1 {
        return k[0].1.map(|b| b as f32 / 255.0);
    }
    let (i, j, t) = around(k, h);
    let (a, b) = (k[i].1, k[j].1);
    std::array::from_fn(|c| {
        let la = srgb_to_linear(a[c] as f32 / 255.0);
        let lb = srgb_to_linear(b[c] as f32 / 255.0);
        let s = linear_to_srgb(la + (lb - la) * t);
        (s * 255.0).round().clamp(0.0, 255.0) / 255.0
    })
}

/// A weather sampled at an hour; colours are sRGB 0..1.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sample {
    pub cloud_colors: [[f32; 4]; 4],
    pub cloud_speeds: [f32; 4],
    pub sunlight_damping: f32,
    pub sun_scale: f32,
    pub moon_scale: f32,
    pub fog_height_falloff: f32,
    pub fog_density: f32,
    /// The weather's mood fog camera height offset, or fixed density at
    /// the viewer (taken from the weather blended towards, not mixed).
    pub fog_camera_offset: f32,
    pub fog_camera_fixed: Option<f32>,
    pub fog_near: f32,
    pub fog_far: f32,
    pub sunlight_color: [f32; 3],
    pub sun_color: [f32; 3],
    pub moon_color: [f32; 4],
    pub sun_glow: [f32; 4],
    pub moon_glow: [f32; 4],
    pub color_filter: [f32; 3],
    pub screen_effect_color: [f32; 4],
    pub sky_top: [f32; 4],
    pub sky_bottom: [f32; 4],
    pub sky_sunset: [f32; 4],
    pub water_tint: [f32; 3],
    pub fog_color: [f32; 3],
}

fn rgb(c: [f32; 4]) -> [f32; 3] {
    [c[0], c[1], c[2]]
}

impl Sample {
    /// `w` at hour `h`; `view` is the view distance in blocks.
    pub fn of(w: &WeatherDef, h: f32, view: f32) -> Self {
        let mut s = Self {
            sunlight_damping: sample_f32(&w.sunlight_damping, h),
            sunlight_color: rgb(sample_color(&w.sunlight_colors, h)),
            sun_color: rgb(sample_color(&w.sun_colors, h)),
            moon_color: sample_color(&w.moon_colors, h),
            sun_glow: sample_color(&w.sun_glow, h),
            moon_glow: sample_color(&w.moon_glow, h),
            sun_scale: sample_f32(&w.sun_scales, h),
            moon_scale: sample_f32(&w.moon_scales, h),
            color_filter: rgb(sample_color(&w.color_filters, h)),
            screen_effect_color: sample_color(&w.screen_effect_colors, h),
            sky_top: sample_color(&w.sky_top, h),
            sky_bottom: sample_color(&w.sky_bottom, h),
            sky_sunset: sample_color(&w.sky_sunset, h),
            fog_height_falloff: sample_f32(&w.fog_height_falloffs, h),
            fog_density: sample_f32(&w.fog_densities, h),
            fog_camera_offset: w.fog_camera_offset,
            fog_camera_fixed: w.fog_camera_fixed,
            water_tint: rgb(sample_color(&w.water_tints, h)),
            fog_color: rgb(sample_color(&w.fog_colors, h)),
            ..Default::default()
        };
        for (i, c) in w.clouds.iter().enumerate() {
            s.cloud_colors[i] = sample_color(&c.colors, h);
            // Steps, not blended: the last key strictly before the hour.
            s.cloud_speeds[i] = c
                .speeds
                .iter()
                .filter(|(kh, _)| *kh < h)
                .last()
                .map_or(0.0, |(_, v)| v.trunc());
        }
        // The fog ends at the view's edge at the farthest; its start moves
        // in by as much (the weathers' ranges, often [-256, 1024], are for
        // a far view: cutting only the end left the fog thick at the
        // player's feet).
        s.fog_far = w.fog.1.min(view.max(48.0));
        let k = if w.fog.1 > 0.0 {
            s.fog_far / w.fog.1
        } else {
            1.0
        };
        s.fog_near = (w.fog.0 * k).min(s.fog_far);
        s
    }

    /// Plain linear blend towards `b` by `t` (the fog values too).
    pub fn lerp(&self, b: &Self, t: f32) -> Self {
        let f = |x: f32, y: f32| x + (y - x) * t;
        let v3 = |x: [f32; 3], y: [f32; 3]| std::array::from_fn(|i| f(x[i], y[i]));
        let v4 = |x: [f32; 4], y: [f32; 4]| std::array::from_fn(|i| f(x[i], y[i]));
        Self {
            cloud_colors: std::array::from_fn(|i| v4(self.cloud_colors[i], b.cloud_colors[i])),
            cloud_speeds: std::array::from_fn(|i| f(self.cloud_speeds[i], b.cloud_speeds[i])),
            sunlight_damping: f(self.sunlight_damping, b.sunlight_damping),
            sun_scale: f(self.sun_scale, b.sun_scale),
            moon_scale: f(self.moon_scale, b.moon_scale),
            fog_height_falloff: f(self.fog_height_falloff, b.fog_height_falloff),
            fog_density: f(self.fog_density, b.fog_density),
            fog_camera_offset: b.fog_camera_offset,
            fog_camera_fixed: b.fog_camera_fixed,
            fog_near: f(self.fog_near, b.fog_near),
            fog_far: f(self.fog_far, b.fog_far),
            sunlight_color: v3(self.sunlight_color, b.sunlight_color),
            sun_color: v3(self.sun_color, b.sun_color),
            moon_color: v4(self.moon_color, b.moon_color),
            sun_glow: v4(self.sun_glow, b.sun_glow),
            moon_glow: v4(self.moon_glow, b.moon_glow),
            color_filter: v3(self.color_filter, b.color_filter),
            screen_effect_color: v4(self.screen_effect_color, b.screen_effect_color),
            sky_top: v4(self.sky_top, b.sky_top),
            sky_bottom: v4(self.sky_bottom, b.sky_bottom),
            sky_sunset: v4(self.sky_sunset, b.sky_sunset),
            water_tint: v3(self.water_tint, b.water_tint),
            fog_color: v3(self.fog_color, b.fog_color),
        }
    }
}

/// Day and night lengths from `UpdateTimeSettings`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DayNight {
    pub day_seconds: f32,
    pub night_seconds: f32,
    pub moon_phases: u8,
}

impl Default for DayNight {
    fn default() -> Self {
        Self {
            day_seconds: 1728.0,
            night_seconds: 1152.0,
            moon_phases: 6,
        }
    }
}

impl DayNight {
    /// Length of the day part, in hours.
    pub fn day_hours(&self) -> f32 {
        let total = self.day_seconds + self.night_seconds;
        if total <= 0.0 {
            12.0
        } else {
            24.0 * self.day_seconds / total
        }
    }

    /// The sun's angle at hour `h`: 0 at sunrise, π/2 at the top of the
    /// day, π at sunset; day and night each half a turn at their own speed.
    pub fn sun_angle(&self, h: f32) -> f32 {
        let day = self.day_hours();
        let night = 24.0 - day;
        let a = if h < night / 2.0 {
            (h - night / 2.0) / (2.0 * night) * TAU
        } else if h > 24.0 - night / 2.0 {
            (h - (night / 2.0 + 24.0)) / (2.0 * night) * TAU
        } else {
            (h - (12.0 - day / 2.0)) / (2.0 * day) * TAU
        };
        wrap(a)
    }
}

/// An angle in (−π, π].
pub fn wrap(a: f32) -> f32 {
    let mut a = a % TAU;
    if a > PI {
        a -= TAU;
    } else if a <= -PI {
        a += TAU;
    }
    a
}

/// The direction towards the sun for angle `a` (unit length): the arc is
/// lifted (2 on y) and tilted towards +z.
pub fn sun_direction(a: f32) -> [f32; 3] {
    let v = [a.cos(), 2.0 * a.sin(), a.sin()];
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    v.map(|c| c / l)
}

/// The sunlight strength for angle `a` and the sunlight damping `w`:
/// never under 0.125.
pub fn sunlight_strength(a: f32, w: f32) -> f32 {
    let w = w.max(0.125);
    ((a.sin() * 2.0 + 0.2) * w).clamp(0.125, w)
}

/// The moon phase on 0-based day of year `day` at hour `h`: it changes at
/// noon.
pub fn moon_phase(day: u32, h: f32, phases: u8) -> u32 {
    let n = phases.max(1) as u32;
    let p = day % n;
    if h < 12.0 { (p + n - 1) % n } else { p }
}

/// What the shaders need (client-07 and the sky): colours sRGB 0..1.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SceneLight {
    /// Towards the sun, unit length.
    pub sun_dir: [f32; 3],
    /// Sunlight colour and strength.
    pub sunlight: [f32; 4],
    pub sun_color: [f32; 3],
    pub fog_top: [f32; 3],
    /// Fog towards the sun and away from it.
    pub fog_front: [f32; 3],
    pub fog_back: [f32; 3],
    pub ambient_front: [f32; 3],
    pub ambient_back: [f32; 3],
    pub ambient_intensity: f32,
    /// Distance fog start and end, depth fog start and falloff.
    pub fog: [f32; 4],
    pub sky_top: [f32; 4],
    pub sky_sunset: [f32; 4],
    pub sun_glow: [f32; 4],
    pub moon_glow: [f32; 4],
    pub sun_scale: f32,
    pub moon_scale: f32,
    pub stars_opacity: f32,
    pub moon_opacity: f32,
    /// What the finished picture is multiplied by (sRGB 0..1).
    pub color_filter: [f32; 3],
    /// The mood fog (client-07): height falloff (per block) and global
    /// density, both 0 for none; and how its density at the viewer is
    /// found (`mood_fog_at_viewer`).
    pub mood_fog: [f32; 2],
    pub fog_camera_offset: f32,
    pub fog_camera_fixed: Option<f32>,
}

/// The mood fog of a weather sample: the height falloff the shaders use
/// (the weather's × 0.01) and the global density
/// e^((falloff − 1.5) × density) − 1 (none under water). As the official
/// client works them out.
pub fn mood_fog(falloff: f32, density: f32, underwater: bool) -> [f32; 2] {
    let f = falloff * 0.01;
    let d = if underwater || density <= 0.0 {
        0.0
    } else {
        ((falloff - 1.5) * density).exp() - 1.0
    };
    [f, d.max(0.0)]
}

/// The mood fog's density where the camera is (at height `camera_y`):
/// the weather's fixed value, or e^(−f × max(y + offset + ln 5 / f, 0)).
pub fn mood_fog_at_viewer(f: f32, camera_y: f32, offset: f32, fixed: Option<f32>) -> f32 {
    if let Some(v) = fixed {
        return v;
    }
    let h = offset + -(0.2f32.ln()) / f.max(1e-4) + camera_y;
    (-f * h.max(0.0)).exp()
}

/// Ambient intensity at night and towards the horizon.
pub const AMBIENT: f32 = 0.12;

fn mix3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

impl SceneLight {
    /// From a blended sample and the sun angle. `underwater` gives the
    /// fluid's fog colour and distances, which replace the weather's.
    pub fn of(s: &Sample, sun_angle: f32, underwater: Option<([f32; 3], [f32; 4])>) -> Self {
        let dir = sun_direction(sun_angle);
        // Towards the horizon (1) or straight up or down (0).
        let h = (1.0 - dir[1].abs()).powf(2.5);
        let (fog_color, fog) = match underwater {
            Some((c, f)) => (c, f),
            None => (s.fog_color, [s.fog_near, s.fog_far, 0.0, 0.0]),
        };
        let top = rgb(s.sky_top);
        let front = if underwater.is_some() {
            fog_color
        } else {
            mix3(fog_color, rgb(s.sky_sunset), h)
        };
        let back = fog_color;
        let k = if dir[1] < 0.0 { 1.0 } else { h };
        Self {
            sun_dir: dir,
            sunlight: [
                s.sunlight_color[0],
                s.sunlight_color[1],
                s.sunlight_color[2],
                sunlight_strength(sun_angle, s.sunlight_damping),
            ],
            sun_color: s.sun_color,
            fog_top: if underwater.is_some() { fog_color } else { top },
            fog_front: front,
            fog_back: back,
            ambient_front: mix3(top, front, h),
            ambient_back: mix3(top, back, h),
            ambient_intensity: AMBIENT * k,
            fog,
            sky_top: s.sky_top,
            sky_sunset: s.sky_sunset,
            sun_glow: s.sun_glow,
            moon_glow: s.moon_glow,
            sun_scale: s.sun_scale,
            moon_scale: s.moon_scale,
            stars_opacity: 1.0,
            moon_opacity: 1.0,
            mood_fog: mood_fog(s.fog_height_falloff, s.fog_density, underwater.is_some()),
            fog_camera_offset: s.fog_camera_offset,
            fog_camera_fixed: s.fog_camera_fixed,
            color_filter: s.color_filter,
        }
    }
}

/// Elements that fade out and back in during a transition, instead of
/// blending, when they differ between the two weathers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Fades {
    pub clouds: bool,
    pub moon: bool,
    pub stars: bool,
    pub screen_effect: bool,
}

/// The fade of a transition at progress `p`: out by 0.45, in from 0.55.
pub fn fade_factor(p: f32) -> f32 {
    if p < 0.45 {
        1.0 - p / 0.45
    } else if p > 0.55 {
        (p - 0.55) / 0.45
    } else {
        0.0
    }
}

/// The current weather, a transition to the next one, and the cloud scroll.
#[derive(Clone, Debug, Default)]
pub struct Weather {
    pub current: Option<usize>,
    pub next: Option<usize>,
    pub duration: f32,
    pub timer: f32,
    pub fades: Fades,
    /// The "from" sample of a running transition.
    from: Sample,
    /// The blended sample of the last update.
    pub blended: Sample,
    /// Opacities of the elements that may fade.
    pub cloud_opacity: f32,
    pub moon_opacity: f32,
    pub stars_opacity: f32,
    pub screen_effect_opacity: f32,
    /// Set once the next weather's textures are in use (progress 0.5).
    pub swapped: bool,
    pub cloud_offsets: [f32; 4],
    cloud_clock: f32,
    started: bool,
}

impl Weather {
    pub fn progress(&self) -> f32 {
        if self.duration > 0.0 {
            1.0 - self.timer / self.duration
        } else {
            1.0
        }
    }

    /// The weather whose textures show (the next one after the swap).
    pub fn shown(&self) -> Option<usize> {
        if self.next.is_some() && self.swapped {
            self.next
        } else {
            self.current
        }
    }

    /// Starts a change to weather `to` over `seconds`.
    pub fn set(&mut self, defs: &[WeatherDef], to: usize, seconds: f32) {
        if self.current.is_none() {
            self.current = Some(to);
            self.next = None;
            return;
        }
        if self.next.is_none() && self.current == Some(to) {
            return;
        }
        let mut d = seconds.max(0.0);
        if self.next.is_some() {
            d *= self.progress();
        }
        let from = self.shown().unwrap_or(to);
        self.next = Some(to);
        self.duration = d;
        self.timer = d;
        self.swapped = false;
        self.from = self.blended;
        if let (Some(a), Some(b)) = (defs.get(from), defs.get(to)) {
            self.fades = Fades {
                clouds: a
                    .clouds
                    .iter()
                    .zip(&b.clouds)
                    .any(|(x, y)| x.texture != y.texture),
                moon: a.moons != b.moons,
                stars: a.stars != b.stars,
                screen_effect: a.screen_effect != b.screen_effect,
            };
        }
    }

    /// One frame. `hour` is the hour of day, `view` the view distance,
    /// `cloud_rate` the cloud clock's speed while time is paused
    /// ((day + night seconds) / 86400 per second), `paused` whether the
    /// game time is paused.
    pub fn update(
        &mut self,
        defs: &[WeatherDef],
        hour: f32,
        view: f32,
        dt: f32,
        paused: bool,
        cloud_rate: f32,
    ) {
        let fallback = WeatherDef::default();
        let def = |i: Option<usize>| i.and_then(|i| defs.get(i)).unwrap_or(&fallback);
        let mut speeds_from = None;
        if let Some(next) = self.next {
            self.timer = (self.timer - dt).max(0.0);
            let p = self.progress();
            let to = Sample::of(def(Some(next)), hour, view);
            self.blended = self.from.lerp(&to, p);
            let f = fade_factor(p);
            let pick = |on: bool| if on { f } else { 1.0 };
            self.cloud_opacity = pick(self.fades.clouds);
            self.moon_opacity = pick(self.fades.moon);
            self.stars_opacity = pick(self.fades.stars);
            self.screen_effect_opacity = pick(self.fades.screen_effect);
            if p >= 0.5 && !self.swapped {
                self.swapped = true;
                if self.fades.clouds {
                    let first = self.cloud_offsets[0];
                    self.cloud_offsets = [first; 4];
                }
            }
            if self.fades.clouds {
                speeds_from = Some(if p < 0.5 {
                    self.from.cloud_speeds
                } else {
                    to.cloud_speeds
                });
            }
            if p >= 1.0 {
                self.current = Some(next);
                self.next = None;
                self.swapped = false;
            }
        } else {
            self.blended = Sample::of(def(self.current), hour, view);
            self.cloud_opacity = 1.0;
            self.moon_opacity = 1.0;
            self.stars_opacity = 1.0;
            self.screen_effect_opacity = 1.0;
        }
        // Cloud scroll.
        let prev = self.cloud_clock;
        self.cloud_clock = if paused {
            (prev + dt * cloud_rate).rem_euclid(1.0)
        } else {
            hour.rem_euclid(1.0)
        };
        if !self.started {
            self.started = true;
            return;
        }
        let d = (self.cloud_clock - prev).rem_euclid(1.0);
        let speeds = speeds_from.unwrap_or(self.blended.cloud_speeds);
        for i in 0..4 {
            self.cloud_offsets[i] = (self.cloud_offsets[i] + speeds[i] * d).rem_euclid(1.0);
        }
    }
}

/// Half a turn: the sun's angle at the top of the night is −π/2.
pub const NIGHT_TOP: f32 = -FRAC_PI_2;

#[cfg(test)]
mod tests {
    use super::*;

    fn keys_rgb(v: &[(f32, [u8; 3])]) -> Keys<Rgba8> {
        v.iter()
            .map(|(h, c)| (*h, [c[0], c[1], c[2], 255]))
            .collect()
    }

    #[test]
    fn sunrise_noon_sunset() {
        let d = DayNight::default();
        assert!(d.sun_angle(4.8).abs() < 1e-4);
        assert!((d.sun_angle(12.0) - FRAC_PI_2).abs() < 1e-4);
        assert!((d.sun_angle(19.2) - PI).abs() < 1e-3 || (d.sun_angle(19.2) + PI).abs() < 1e-3);
        assert!((d.sun_angle(0.0) - NIGHT_TOP).abs() < 1e-4);
    }

    #[test]
    fn sun_direction_is_unit_and_high_at_noon() {
        let s = sun_direction(FRAC_PI_2);
        assert!((s[0] * s[0] + s[1] * s[1] + s[2] * s[2] - 1.0).abs() < 1e-5);
        assert!(s[1] > 0.89 && s[0].abs() < 1e-5 && s[2] > 0.4);
        assert_eq!(sun_direction(0.0), [1.0, 0.0, 0.0]);
    }

    #[test]
    fn sunlight_floor() {
        assert_eq!(sunlight_strength(NIGHT_TOP, 1.0), 0.125);
        assert_eq!(sunlight_strength(FRAC_PI_2, 1.0), 1.0);
        assert!((sunlight_strength(0.0, 1.0) - 0.2).abs() < 1e-6);
    }

    #[test]
    fn moon_changes_at_noon() {
        assert_eq!(moon_phase(10, 13.0, 6), 4);
        assert_eq!(moon_phase(10, 11.0, 6), 3);
        assert_eq!(moon_phase(0, 1.0, 6), 5);
    }

    #[test]
    fn keys_wrap_around_midnight() {
        let k: Keys<f32> = vec![(6.0, 0.0), (18.0, 1.0)];
        assert!((sample_f32(&k, 12.0) - 0.5).abs() < 1e-6);
        // 18 -> 6 (next day) passes midnight at the middle.
        assert!((sample_f32(&k, 0.0) - 0.5).abs() < 1e-6);
        assert!((sample_f32(&k, 3.0) - 0.25).abs() < 1e-6);
    }

    #[test]
    fn colours_blend_in_linear_light() {
        let k = keys_rgb(&[(0.0, [0, 0, 0]), (12.0, [255, 255, 255])]);
        let c = sample_color(&k, 6.0);
        // Half of linear light is about 188 in sRGB, not 128.
        assert!((c[0] * 255.0 - 188.0).abs() < 1.0, "{}", c[0] * 255.0);
    }

    #[test]
    fn defaults_fill_missing_lists() {
        let w = WeatherDef::default();
        assert_eq!(w.sunlight_damping, vec![(0.0, 1.0)]);
        assert_eq!(w.sun_glow, vec![(0.0, WHITE_CLEAR)]);
        assert_eq!(w.fog_height_falloffs, vec![(0.0, 1.5)]);
        assert_eq!(w.water_tints, w.sky_top);
    }

    #[test]
    fn fog_far_is_capped_by_the_view_distance() {
        let w = WeatherDef::build(WeatherLists {
            fog: Some((100.0, 1000.0)),
            ..Default::default()
        });
        // The start moves in with the end (ours, see docs/differences.md).
        let s = Sample::of(&w, 12.0, 200.0);
        assert_eq!((s.fog_near, s.fog_far), (20.0, 200.0));
        let s = Sample::of(&w, 12.0, 10.0);
        assert_eq!(s.fog_far, 48.0);
    }

    #[test]
    fn fades() {
        assert_eq!(fade_factor(0.0), 1.0);
        assert_eq!(fade_factor(0.5), 0.0);
        assert!((fade_factor(1.0) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn a_transition_blends_and_ends() {
        let a = WeatherDef::build(WeatherLists {
            fog_colors: keys_rgb(&[(0.0, [0, 0, 0])]),
            ..Default::default()
        });
        let b = WeatherDef::build(WeatherLists {
            fog_colors: keys_rgb(&[(0.0, [255, 255, 255])]),
            stars: Some("other".into()),
            ..Default::default()
        });
        let defs = [a, b];
        let mut w = Weather::default();
        w.set(&defs, 0, 0.0);
        w.update(&defs, 12.0, 100.0, 0.1, false, 0.0);
        w.set(&defs, 1, 10.0);
        assert!(w.fades.stars && !w.fades.clouds);
        w.update(&defs, 12.0, 100.0, 5.0, false, 0.0);
        assert!((w.blended.fog_color[0] - 0.5).abs() < 1e-5);
        assert_eq!(w.stars_opacity, 0.0);
        assert_eq!(w.shown(), Some(1));
        w.update(&defs, 12.0, 100.0, 5.0, false, 0.0);
        assert_eq!((w.current, w.next), (Some(1), None));
    }

    #[test]
    fn horizon_mixes_sunset_into_the_front_fog() {
        let mut s = Sample::of(&WeatherDef::default(), 12.0, 100.0);
        s.fog_color = [0.0; 3];
        s.sky_sunset = [1.0, 0.0, 0.0, 1.0];
        let dawn = SceneLight::of(&s, 0.0, None);
        assert!((dawn.fog_front[0] - 1.0).abs() < 1e-5);
        assert_eq!(dawn.fog_back, [0.0; 3]);
        let noon = SceneLight::of(&s, FRAC_PI_2, None);
        assert!(noon.fog_front[0] < 0.01);
    }
}

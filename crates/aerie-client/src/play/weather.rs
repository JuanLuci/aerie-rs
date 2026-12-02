//! The weathers the server defines (`UpdateWeathers`), the one in use
//! (`UpdateWeather`) and the scene lighting they make (specs client-21 and
//! client-07). The logic is `aerie_game::weather`; this is the glue.

use aerie_game::weather::{
    CloudDef, DayNight, Keys, Rgba8, SceneLight, Weather, WeatherDef, WeatherLists,
};
use aerie_protocol::proto;

fn rgb(c: &proto::Color) -> Rgba8 {
    [c.red as u8, c.green as u8, c.blue as u8, 255]
}

fn rgba(c: &proto::ColorAlpha) -> Rgba8 {
    [c.red as u8, c.green as u8, c.blue as u8, c.alpha as u8]
}

fn floats(v: &Option<Vec<(f32, f32)>>) -> Keys<f32> {
    v.clone().unwrap_or_default()
}

fn colors(v: &Option<Vec<(f32, proto::Color)>>) -> Keys<Rgba8> {
    v.iter().flatten().map(|(h, c)| (*h, rgb(c))).collect()
}

fn colors_a(v: &Option<Vec<(f32, proto::ColorAlpha)>>) -> Keys<Rgba8> {
    v.iter().flatten().map(|(h, c)| (*h, rgba(c))).collect()
}

/// A protocol weather as the client keeps it.
pub fn def(w: &proto::Weather) -> WeatherDef {
    WeatherDef::build(WeatherLists {
        id: w.id.clone().unwrap_or_default(),
        stars: w.stars.clone(),
        moons: w.moons.clone().unwrap_or_default(),
        clouds: w
            .clouds
            .iter()
            .flatten()
            .map(|c| CloudDef {
                texture: c.texture.clone(),
                speeds: floats(&c.speeds),
                colors: colors_a(&c.colors),
            })
            .collect(),
        sunlight_damping: floats(&w.sunlight_damping_multiplier),
        sunlight_colors: colors(&w.sunlight_colors),
        sky_top: colors_a(&w.sky_top_colors),
        sky_bottom: colors_a(&w.sky_bottom_colors),
        sky_sunset: colors_a(&w.sky_sunset_colors),
        sun_colors: colors(&w.sun_colors),
        sun_scales: floats(&w.sun_scales),
        sun_glow: colors_a(&w.sun_glow_colors),
        moon_colors: colors_a(&w.moon_colors),
        moon_scales: floats(&w.moon_scales),
        moon_glow: colors_a(&w.moon_glow_colors),
        fog_colors: colors(&w.fog_colors),
        fog_height_falloffs: floats(&w.fog_height_falloffs),
        fog_densities: floats(&w.fog_densities),
        screen_effect: w.screen_effect.clone(),
        screen_effect_colors: colors_a(&w.screen_effect_colors),
        color_filters: colors(&w.color_filters),
        water_tints: w.water_tints.as_ref().map(|_| colors(&w.water_tints)),
        fog: w.fog.as_ref().map(|f| (f.near, f.far)),
        fog_camera_offset: w
            .fog_options
            .as_ref()
            .map_or(0.0, |o| o.fog_height_camera_offset),
        fog_camera_fixed: w
            .fog_options
            .as_ref()
            .filter(|o| o.fog_height_camera_overriden)
            .map(|o| o.fog_height_camera_fixed),
    })
}

fn forced(defs: &[WeatherDef]) -> Option<usize> {
    static NAME: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    let name = NAME
        .get_or_init(|| std::env::var("AERIE_WEATHER").ok())
        .as_deref()?;
    defs.iter()
        .position(|d| d.id == name)
        .or_else(|| defs.iter().position(|d| d.id.contains(name)))
}

/// A weather's particles (rain, snow, fireflies): an effect that follows
/// the camera.
#[derive(Clone, Debug, PartialEq)]
pub struct WeatherFx {
    pub system: String,
    /// Tint, sRGB 0..1.
    pub color: [f32; 3],
    pub scale: f32,
    /// Only shown while the camera is under the open sky.
    pub overground_only: bool,
}

fn weather_fx(w: &proto::Weather) -> Option<WeatherFx> {
    let p = w.particle.as_ref()?;
    Some(WeatherFx {
        system: p.system_id.clone().filter(|s| !s.is_empty())?,
        color: p.color.as_ref().map_or([1.0; 3], |c| {
            [c.red, c.green, c.blue].map(|v| v as u8 as f32 / 255.0)
        }),
        scale: if p.scale > 0.0 { p.scale } else { 1.0 },
        overground_only: p.is_overground_only,
    })
}

/// The weathers by index and the running weather.
#[derive(Default)]
pub struct Weathers {
    pub defs: Vec<WeatherDef>,
    /// Each weather's particles, by index.
    pub fx: Vec<Option<WeatherFx>>,
    pub run: Weather,
    pub day_night: DayNight,
    /// Asked for before the definitions came.
    pending: Option<(usize, f32)>,
    /// The last frame, for its length.
    last: Option<std::time::Instant>,
}

impl Weathers {
    pub fn update_types(&mut self, u: &proto::UpdateWeathers) {
        if u.r#type == proto::UpdateType::INIT {
            self.defs.clear();
            self.fx.clear();
        }
        for (i, w) in u.weathers.iter().flatten() {
            let Ok(i) = usize::try_from(*i) else { continue };
            if self.defs.len() <= i {
                self.defs.resize_with(i + 1, WeatherDef::default);
                self.fx.resize(i + 1, None);
            }
            let remove = u.r#type == proto::UpdateType::REMOVE;
            self.defs[i] = if remove {
                WeatherDef::default()
            } else {
                def(w)
            };
            self.fx[i] = if remove { None } else { weather_fx(w) };
        }
        if let Some((i, s)) = self.pending.take() {
            self.set(i, s);
        }
    }

    pub fn set(&mut self, index: usize, seconds: f32) {
        // `AERIE_WEATHER` holds its weather whatever the server says.
        if forced(&self.defs).is_some() {
            return;
        }
        if index >= self.defs.len() {
            self.pending = Some((index, seconds));
            return;
        }
        self.run.set(&self.defs, index, seconds);
    }

    pub fn on_packet(&mut self, m: &proto::UpdateWeather) {
        if let Ok(i) = usize::try_from(m.weather_index) {
            self.set(i, m.transition_seconds);
        }
    }

    pub fn settings(&mut self, m: &proto::UpdateTimeSettings) {
        if m.daytime_duration_seconds > 0 {
            self.day_night.day_seconds = m.daytime_duration_seconds as f32;
        }
        if m.nighttime_duration_seconds > 0 {
            self.day_night.night_seconds = m.nighttime_duration_seconds as f32;
        }
        if m.total_moon_phases > 0 {
            self.day_night.moon_phases = m.total_moon_phases as u8;
        }
    }

    /// The weather shown before the server names one: a sunny one if the
    /// list has it.
    fn fallback(&self) -> Option<usize> {
        let find = |p: &str| self.defs.iter().position(|d| d.id.contains(p));
        find("Zone1_Sunny")
            .or_else(|| find("Sunny"))
            .or(if self.defs.len() > 1 { Some(1) } else { None })
            .or(if self.defs.is_empty() { None } else { Some(0) })
    }

    /// The particles of the weather shown now.
    pub fn particles(&self) -> Option<&WeatherFx> {
        self.fx.get(self.run.current?)?.as_ref()
    }

    /// `frame` with the time since the last call.
    pub fn frame_now(&mut self, hour: f32, view: f32, paused: bool) -> SceneLight {
        let now = std::time::Instant::now();
        let dt = self
            .last
            .replace(now)
            .map_or(0.0, |t| (now - t).as_secs_f32().min(0.25));
        if self.run.current.is_none() && self.pending.is_none() {
            if let Some(i) = self.fallback() {
                self.run.set(&self.defs, i, 0.0);
            }
        }
        // `AERIE_WEATHER`: the weather of this id, or else the first whose id
        // has this in it, held
        // whatever the server says (for looking at the sky).
        if forced(&self.defs).is_some() {
            // Held: what the server asks for does not come in.
            self.pending = None;
        }
        if let Some(i) = forced(&self.defs)
            && self.run.current != Some(i)
        {
            log::info!("weather held at {}", self.defs[i].id);
            // At once, no transition (a screenshot draws one frame).
            self.run.current = Some(i);
            self.run.next = None;
        }
        self.frame(hour, view, dt, paused, None)
    }

    /// One frame at hour `hour`; returns the scene lighting. `underwater`
    /// is the fluid fog colour (sRGB 0..1) and distances when the camera is
    /// in a fluid.
    pub fn frame(
        &mut self,
        hour: f32,
        view: f32,
        dt: f32,
        paused: bool,
        underwater: Option<([f32; 3], [f32; 4])>,
    ) -> SceneLight {
        let d = self.day_night;
        let rate = (d.day_seconds + d.night_seconds) / 86400.0;
        self.run.update(&self.defs, hour, view, dt, paused, rate);
        let mut l = SceneLight::of(&self.run.blended, d.sun_angle(hour), underwater);
        l.stars_opacity = self.run.stars_opacity;
        // The moon shows as much as its colour's alpha (none by day), times
        // its fade in a transition.
        l.moon_opacity = self.run.blended.moon_color[3] * self.run.moon_opacity;
        l
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_weather_set_before_the_list_waits_for_it() {
        let mut w = Weathers::default();
        w.on_packet(&proto::UpdateWeather {
            weather_index: 2,
            transition_seconds: 0.0,
        });
        assert_eq!(w.run.current, None);
        w.update_types(&proto::UpdateWeathers {
            r#type: proto::UpdateType::INIT,
            max_id: 3,
            weathers: Some(vec![(2, proto::Weather::default())]),
        });
        assert_eq!(w.run.current, Some(2));
    }
}

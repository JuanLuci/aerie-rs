//! Weather in the hub (spec 36, "Weather"): each tick the hour's weathers
//! are drawn when the hour changed, and once a second every player in the
//! world is told the weather of the environment it stands in, when that is
//! not what it was last told. The draw and the trackers are `weather`.

use aerie_protocol::proto;

use super::{Ground, Hub, Inner, Outgoing, packet, pos_of};
use crate::messages::Msg;

/// The world's name in messages (Aerie has one world).
const WORLD_NAME: &str = "default";
use crate::weather::{Book, Tracker};

/// `UpdateWeather`.
const UPDATE_WEATHER: u32 = 149;

/// The environment of a cell, from its column's generated data (`None`
/// without a generator or outside the world).
pub(super) fn env_of(ground: &Ground, x: i32, y: i32, z: i32) -> Option<i32> {
    let seed = match ground {
        Some((_, Some(gen_))) => gen_.seed,
        _ => return None,
    };
    if !(0..crate::terrain::SECTIONS * 32).contains(&y) {
        return None;
    }
    let ex = crate::terrain::extras(seed, x.div_euclid(32), z.div_euclid(32))?;
    let data = ex.envs.get((y / 32) as usize)?;
    crate::weather::env_in_section(
        data,
        x.rem_euclid(32) as usize,
        (y % 32) as usize,
        z.rem_euclid(32) as usize,
    )
}

impl Hub {
    /// The weather over a cell now: the forced one, else its environment's
    /// (0: none).
    pub(super) fn weather_at(&self, g: &Inner, ground: &Ground, x: i32, y: i32, z: i32) -> i32 {
        if g.weather.forced != 0 {
            return g.weather.forced;
        }
        env_of(ground, x, y, z)
            .and_then(|e| g.weather.weather.get(&e).copied())
            .unwrap_or(0)
    }

    /// The weather forecasts (aerie-assets `weather_forecasts`) and the
    /// world seed the draws are seeded with.
    pub fn with_weather(mut self, table: &str, world_seed: i64) -> Self {
        self.weather_book = Book::parse(table);
        self.world_seed = world_seed;
        self
    }

    /// `/weather set W`, `/weather get`, `/weather reset` (or `clear`): the
    /// world's forced weather, which every player in it is sent at once
    /// whatever its environment, until reset.
    pub(super) fn weather_command(&self, id: i32, args: &[&str]) {
        let args: Vec<&str> = args
            .iter()
            .copied()
            .filter(|a| !a.starts_with("--"))
            .collect();
        match args.as_slice() {
            ["set", name, ..] => {
                let Some(i) = self.weather_book.index_of(name) else {
                    let keys: Vec<String> = self
                        .weather_book
                        .names
                        .iter()
                        .map(|(_, k)| k.clone())
                        .collect();
                    for m in crate::commands::not_found("Weather", name, &keys) {
                        self.tell_msg(id, m);
                    }
                    return;
                };
                let key = self.weather_book.name_of(i).unwrap_or(name).to_owned();
                self.inner.lock().unwrap().weather.force(i);
                self.tell_msg(
                    id,
                    Msg::key("server.commands.weather.set.forcedWeatherSet")
                        .text("worldName", WORLD_NAME)
                        .text("weather", &key),
                );
            }
            ["get", ..] => {
                let forced = self.inner.lock().unwrap().weather.forced;
                let name = match forced {
                    0 => "not locked".to_owned(),
                    i => self.weather_book.name_of(i).unwrap_or("").to_owned(),
                };
                self.tell_msg(
                    id,
                    Msg::key("server.commands.weather.get.getForcedWeather")
                        .text("worldName", WORLD_NAME)
                        .text("weather", &name),
                );
            }
            ["reset" | "clear", ..] => {
                self.inner.lock().unwrap().weather.force(0);
                self.tell_msg(
                    id,
                    Msg::key("server.commands.weather.reset.forcedWeatherReset")
                        .text("worldName", WORLD_NAME),
                );
            }
            _ => self.tell(id, "Usage: /weather set <weather> | get | reset"),
        }
    }

    /// One tick of the weather: the draw when the hour changed, then, once
    /// a second, a look at every player in the world.
    pub(super) fn weather_step(&self, g: &mut Inner, ground: &Ground, dt: f32, out: &mut Outgoing) {
        let at = self.time.lock().unwrap().date();
        if !g.weather.tick(&self.weather_book, self.world_seed, &at, dt) {
            return;
        }
        let env_at = |x: i32, y: i32, z: i32| env_of(ground, x, y, z);
        let Inner {
            players, weather, ..
        } = g;
        weather.trackers.retain(|id, _| players.contains_key(id));
        for (id, e) in players.iter() {
            if !e.in_world {
                continue;
            }
            let t = weather.trackers.entry(*id).or_insert_with(Tracker::default);
            let Some((index, transition)) =
                t.look(&weather.weather, weather.forced, pos_of(e), env_at)
            else {
                continue;
            };
            if let Ok(p) = packet(
                UPDATE_WEATHER,
                &proto::UpdateWeather {
                    weather_index: index,
                    transition_seconds: transition,
                },
            ) {
                out.to.push((*id, p));
            }
        }
    }
}

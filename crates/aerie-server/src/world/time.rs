//! The world clock in the hub (spec 36): what the tick sends of it, what a
//! joining player is told, and the `/time` and `/world settings timepaused`
//! commands. The clock itself is `worldtime`; the words were checked by
//! `commands` before they get here.

use aerie_protocol::proto;
use aerie_protocol::wire::Wire;

use super::{Hub, Inner, Outgoing, packet};
use crate::join::settings_id;
use crate::messages::Msg;
use crate::worldtime::{Period, Send, Settings, hour_fraction, ordinal};

/// The lengths a world without gameplay settings uses: day, night, moons.
const DEFAULT_LENGTHS: (i32, i32, i32) = (1728, 1151, 5);
/// The world's name in messages (Aerie has one).
const WORLD_NAME: &str = "default";

fn settings_packet(s: Settings) -> Option<super::Packet> {
    packet(
        settings_id::UPDATE_TIME_SETTINGS,
        &proto::UpdateTimeSettings {
            daytime_duration_seconds: s.day_seconds,
            nighttime_duration_seconds: s.night_seconds,
            total_moon_phases: s.moon_phases as i8,
            time_paused: s.paused,
        },
    )
    .ok()
}

fn time_packet(at: (i64, i64)) -> Option<super::Packet> {
    packet(
        settings_id::UPDATE_TIME,
        &proto::UpdateTime {
            game_time: Some(proto::InstantData {
                seconds: at.0,
                nanos: at.1 as i32,
            }),
        },
    )
    .ok()
}

/// Reads a float as the official command parser does: surrounding blanks
/// and a trailing type letter are allowed.
fn parse_float(s: &str) -> Option<f32> {
    let t = s.trim().trim_end_matches(['f', 'F', 'd', 'D']);
    t.parse::<f32>().ok()
}

impl Hub {
    /// The day, night and moon phases the gameplay configuration gives.
    pub(super) fn time_lengths(&self) -> (i32, i32, i32) {
        self.gameplay
            .lock()
            .unwrap()
            .config()
            .time
            .and_then(|b| proto::UpdateTimeSettings::decode(&b, 0).ok())
            .map_or(DEFAULT_LENGTHS, |(s, _)| {
                (
                    s.daytime_duration_seconds,
                    s.nighttime_duration_seconds,
                    i32::from(s.total_moon_phases),
                )
            })
    }

    /// The factor the world's tick is scaled by.
    pub(super) fn time_scale(&self) -> f32 {
        self.time.lock().unwrap().dilation()
    }

    /// Every player in the world, to send each a packet.
    fn time_to_all(&self, g: &Inner, out: &mut Outgoing, p: super::Packet) {
        for (pid, e) in g.players.iter() {
            if e.in_world {
                out.to.push((*pid, p.clone()));
            }
        }
    }

    /// One tick of the clock: it advances, and what it asks for goes to
    /// every player (changed settings, then the time).
    pub(super) fn time_step(&self, g: &Inner, dt: f32, out: &mut Outgoing) {
        let lengths = self.time_lengths();
        let sends = self.time.lock().unwrap().tick(dt, lengths);
        for s in sends {
            let p = match s {
                Send::Settings(s) => settings_packet(s),
                Send::Time(at) => time_packet(at),
            };
            if let Some(p) = p {
                self.time_to_all(g, out, p);
            }
        }
    }

    /// Sets the game time and tells everyone in the world at once (a night
    /// slept through, spec 39).
    pub(super) fn time_jump(&self, g: &Inner, out: &mut Outgoing, at: (i64, i64)) {
        self.time.lock().unwrap().set_instant(at.0, at.1);
        if let Some(p) = time_packet(at) {
            self.time_to_all(g, out, p);
        }
    }

    /// What a player joining now is told of the clock: the encoded time
    /// settings, the game time and the tick's dilation.
    pub fn clock_for_join(&self) -> (Vec<u8>, (i64, i64), f32) {
        let lengths = self.time_lengths();
        let t = self.time.lock().unwrap();
        let s = t.settings(lengths.0, lengths.1, lengths.2);
        let bytes = settings_packet(s).map(|p| p.1).unwrap_or_default();
        (bytes, t.instant(), t.dilation())
    }

    /// The game time to everyone in the world, at once (a command changed
    /// it).
    fn time_now_to_all(&self) {
        let at = self.time.lock().unwrap().instant();
        let Some(p) = time_packet(at) else { return };
        let ids: Vec<i32> = {
            let g = self.inner.lock().unwrap();
            g.players
                .iter()
                .filter(|(_, e)| e.in_world)
                .map(|(i, _)| *i)
                .collect()
        };
        for i in ids {
            self.send(i, p.clone());
        }
    }

    fn time_text(&self) -> String {
        self.time.lock().unwrap().date().iso()
    }

    /// `/time ...`: the words after `time`.
    pub(super) fn time_command(&self, id: i32, args: &[&str]) {
        match args {
            [] => self.time_info(id),
            ["pause"] => self.time_pause(id),
            ["dilation", d] => self.time_dilation(id, d),
            ["set", rest @ ..] => self.time_set(id, rest),
            rest => self.time_set(id, rest),
        }
    }

    fn time_info(&self, id: i32) {
        let (d, phase, paused) = {
            let t = self.time.lock().unwrap();
            let moons = self.time_lengths().2;
            (t.date(), t.moon_phase(moons), t.paused())
        };
        let key = if paused {
            "server.commands.time.info"
        } else {
            "server.commands.time.infoUnpaused"
        };
        self.tell_msg(
            id,
            Msg::key(key)
                .text("worldName", WORLD_NAME)
                .text("time", &d.iso())
                .text("dayOfWeek", &ordinal(d.day_of_week as i32))
                .text("weekOfMonth", &ordinal(d.week_of_month()))
                .text("weekOfYear", &ordinal(d.week_of_year()))
                .text("dayOfYear", &ordinal(d.day_of_year))
                .text("moonPhase", &ordinal(phase + 1)),
        );
    }

    /// `/time pause`: pauses the clock, or lets it run again. The players
    /// are told at the next tick.
    fn time_pause(&self, id: i32) {
        let paused = {
            let mut t = self.time.lock().unwrap();
            let p = !t.paused();
            t.set_paused(p);
            p
        };
        let key = if paused {
            "server.commands.pausetime.timeInfo"
        } else {
            "server.commands.pausetime.timeInfoResumed"
        };
        self.tell_msg(
            id,
            Msg::key(key)
                .text("worldName", WORLD_NAME)
                .text("time", &self.time_text()),
        );
    }

    /// `/time dilation F`: scales the world's tick (already checked to be
    /// above 0.01 and at most 4).
    fn time_dilation(&self, id: i32, word: &str) {
        let Some(d) = parse_float(word) else { return };
        self.time.lock().unwrap().set_dilation(d);
        if let Some(p) = packet(
            settings_id::SET_TIME_DILATION,
            &proto::SetTimeDilation { time_dilation: d },
        )
        .ok()
        {
            let ids: Vec<i32> = self.inner.lock().unwrap().players.keys().copied().collect();
            for i in ids {
                self.send(i, p.clone());
            }
        }
        self.tell_msg(
            id,
            Msg::key("server.commands.time.dilation.set.success").double("timeDilation", d as f64),
        );
    }

    /// `/time set X`, `/time X` (an hour) and the periods of the day.
    fn time_set(&self, id: i32, words: &[&str]) {
        let [word] = words else { return };
        if let Some(period) = Period::parse(word) {
            self.time
                .lock()
                .unwrap()
                .set_day_time(hour_fraction(period.hour()));
            self.time_now_to_all();
            self.tell_msg(
                id,
                Msg::key(&format!("server.commands.time.setPeriod.{}", period.name()))
                    .text("worldName", WORLD_NAME)
                    .text("time", &self.time_text()),
            );
            return;
        }
        let Some(hour) = parse_float(word) else {
            return;
        };
        self.time.lock().unwrap().set_day_time(hour_fraction(hour));
        self.time_now_to_all();
        self.tell_msg(
            id,
            Msg::key("server.commands.time.set")
                .text("worldName", WORLD_NAME)
                .text("time", &self.time_text()),
        );
    }

    /// `/world settings timepaused [set VALUE | reset]`.
    pub(super) fn time_paused_setting(&self, id: i32, args: &[&str]) {
        let now = self.time.lock().unwrap().paused();
        let text = |b: bool| if b { "true" } else { "false" };
        let display = Msg::key("server.commands.world.settings.timepaused.name");
        let reply = match args {
            [] => Msg::key("server.commands.world.settings.currentValue")
                .msg("display", display)
                .text("worldName", WORLD_NAME)
                .text("currentValue", text(now)),
            ["set", v] => {
                // Anything but "true" reads as false, as for every
                // true/false setting.
                let new = v.eq_ignore_ascii_case("true");
                self.time.lock().unwrap().set_paused(new);
                Msg::key("server.commands.world.settings.displaySet")
                    .msg("display", display)
                    .text("worldName", WORLD_NAME)
                    .text("newValue", text(new))
                    .text("oldValue", text(now))
            }
            ["reset"] => {
                self.time.lock().unwrap().set_paused(false);
                Msg::key("server.commands.world.settings.displaySetDefault")
                    .msg("display", display)
                    .text("worldName", WORLD_NAME)
                    .text("newValue", text(false))
                    .text("oldValue", text(now))
            }
            _ => return,
        };
        self.tell_msg(id, reply);
    }
}

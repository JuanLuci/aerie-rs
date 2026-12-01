//! What one layer of a sound event plays this time (spec client-18):
//! the probability roll, the file chosen with the round-robin history,
//! and the random volume, pitch and start offset.

use aerie_protocol::proto::{SoundEvent, SoundEventLayer};

use crate::rng::Rng;

/// The volume a layer can end up with, after all factors.
pub const MIN_VOLUME: f32 = 0.001;
pub const MAX_VOLUME: f32 = 2.0;

/// The outcome of one try of a layer.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    /// Play this file.
    Play(Play),
    /// The probability roll failed; a looping layer tries again after
    /// this many seconds.
    Retry(f32),
    /// The probability roll failed; nothing plays.
    Silent,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Play {
    pub file: String,
    pub volume: f32,
    pub pitch: f32,
    /// Seconds into the file.
    pub start_offset: f32,
    /// Seconds before the layer starts.
    pub start_delay: f32,
    /// Seconds of fade-in.
    pub fade_in: f32,
    pub looping: bool,
}

/// The files a layer played last, oldest first (one per event and layer).
#[derive(Clone, Debug, Default)]
pub struct History {
    recent: Vec<String>,
}

impl History {
    fn remember(&mut self, file: &str, size: usize) {
        if size == 0 {
            return;
        }
        self.recent.push(file.to_string());
        if self.recent.len() > size {
            let extra = self.recent.len() - size;
            self.recent.drain(..extra);
        }
    }

    pub fn contains(&self, file: &str) -> bool {
        self.recent.iter().any(|f| f == file)
    }
}

/// Picks a file: uniformly, or uniformly among the files not played
/// recently when the layer keeps a round-robin history.
pub fn choose_file<'a>(
    layer: &'a SoundEventLayer,
    history: &mut History,
    rng: &mut Rng,
) -> Option<&'a str> {
    let files = &layer.files;
    if files.is_empty() {
        return None;
    }
    let size = layer.round_robin_history_size.max(0) as usize;
    if size < 1 || files.len() < 2 {
        return Some(&files[rng.below(files.len())]);
    }
    let fresh: Vec<&String> = files.iter().filter(|f| !history.contains(f)).collect();
    let pick: &str = if fresh.is_empty() {
        &files[rng.below(files.len())]
    } else {
        fresh[rng.below(fresh.len())]
    };
    history.remember(pick, size);
    Some(pick)
}

/// One try of `layer` of `event`. `category_volume` is the current volume
/// of the event's audio category. `retrying` is true when a looping layer
/// tries again after a failed roll.
pub fn try_layer(
    event: &SoundEvent,
    layer: &SoundEventLayer,
    category_volume: f32,
    history: &mut History,
    rng: &mut Rng,
) -> Outcome {
    // Probability in percent against a roll in [0, 100).
    let roll = rng.unit() * 100.0;
    if (layer.probability as f32) < roll {
        return if layer.looping {
            Outcome::Retry(layer.probability_reroll_delay.max(0.0))
        } else {
            Outcome::Silent
        };
    }
    let Some(file) = choose_file(layer, history, rng) else {
        return Outcome::Silent;
    };
    let r = &layer.random_settings;
    let volume =
        (rng.range(r.min_volume, r.max_volume) * layer.volume * category_volume * event.volume)
            .clamp(MIN_VOLUME, MAX_VOLUME);
    let pitch = event.pitch * rng.range(r.min_pitch, r.max_pitch);
    let start_offset = rng.range(0.0, r.max_start_offset.max(0.0));
    Outcome::Play(Play {
        file: file.to_string(),
        volume,
        pitch,
        start_offset,
        start_delay: layer.start_delay.max(0.0),
        fade_in: layer.fade_in.max(0.0),
        looping: layer.looping,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use aerie_protocol::proto::SoundEventLayerRandomSettings;

    fn layer(files: &[&str], probability: i32, history: i32, looping: bool) -> SoundEventLayer {
        SoundEventLayer {
            volume: 1.0,
            start_delay: 0.0,
            fade_in: 0.0,
            looping,
            probability,
            probability_reroll_delay: 1.5,
            round_robin_history_size: history,
            random_settings: SoundEventLayerRandomSettings {
                min_volume: 1.0,
                max_volume: 1.0,
                min_pitch: 1.0,
                max_pitch: 1.0,
                max_start_offset: 0.0,
            },
            files: files.iter().map(|s| s.to_string()).collect(),
        }
    }

    fn event() -> SoundEvent {
        SoundEvent {
            id: Some("E".into()),
            volume: 1.0,
            pitch: 1.0,
            max_instance: 50,
            prevent_sound_interruption: false,
            start_attenuation_distance: 2.0,
            max_distance: 16.0,
            spatial_blend: 0.6,
            layers: None,
            audio_category: 0,
            state_bindings: None,
            ducking_rules: None,
            bypass_ducking: false,
        }
    }

    #[test]
    fn probability_100_always_plays() {
        let (e, l) = (event(), layer(&["a"], 100, 0, false));
        let mut rng = Rng::new(7);
        for _ in 0..1000 {
            assert!(matches!(
                try_layer(&e, &l, 1.0, &mut History::default(), &mut rng),
                Outcome::Play(_)
            ));
        }
    }

    #[test]
    fn probability_is_a_percentage() {
        let (e, l) = (event(), layer(&["a"], 25, 0, false));
        let mut rng = Rng::new(11);
        let plays = (0..10_000)
            .filter(|_| {
                matches!(
                    try_layer(&e, &l, 1.0, &mut History::default(), &mut rng),
                    Outcome::Play(_)
                )
            })
            .count();
        assert!((2200..2800).contains(&plays), "{plays}");
    }

    #[test]
    fn a_failed_looping_layer_retries_after_the_delay() {
        let (e, l) = (event(), layer(&["a"], 0, 0, true));
        let mut rng = Rng::new(3);
        assert_eq!(
            try_layer(&e, &l, 1.0, &mut History::default(), &mut rng),
            Outcome::Retry(1.5)
        );
        let once = layer(&["a"], 0, 0, false);
        assert_eq!(
            try_layer(&e, &once, 1.0, &mut History::default(), &mut rng),
            Outcome::Silent
        );
    }

    #[test]
    fn round_robin_avoids_recent_files() {
        let l = layer(&["a", "b", "c", "d"], 100, 3, false);
        let mut rng = Rng::new(5);
        let mut h = History::default();
        let mut last: Vec<String> = Vec::new();
        for _ in 0..200 {
            let f = choose_file(&l, &mut h, &mut rng).unwrap().to_string();
            assert!(
                !last.contains(&f),
                "{f} repeated within the last 3: {last:?}"
            );
            last.push(f);
            if last.len() > 3 {
                last.remove(0);
            }
        }
    }

    #[test]
    fn without_history_every_file_is_possible() {
        let l = layer(&["a", "b"], 100, 0, false);
        let mut rng = Rng::new(9);
        let mut h = History::default();
        let a = (0..1000)
            .filter(|_| choose_file(&l, &mut h, &mut rng) == Some("a"))
            .count();
        assert!((400..600).contains(&a), "{a}");
    }

    #[test]
    fn volume_is_clamped() {
        let mut l = layer(&["a"], 100, 0, false);
        l.volume = 10.0;
        let e = event();
        let mut rng = Rng::new(1);
        let Outcome::Play(p) = try_layer(&e, &l, 1.0, &mut History::default(), &mut rng) else {
            panic!()
        };
        assert_eq!(p.volume, MAX_VOLUME);
        l.volume = 0.0;
        let Outcome::Play(p) = try_layer(&e, &l, 1.0, &mut History::default(), &mut rng) else {
            panic!()
        };
        assert_eq!(p.volume, MIN_VOLUME);
    }

    #[test]
    fn random_ranges_are_respected() {
        let mut l = layer(&["a"], 100, 0, false);
        l.random_settings.min_pitch = 0.9;
        l.random_settings.max_pitch = 1.1;
        l.random_settings.max_start_offset = 0.5;
        let e = event();
        let mut rng = Rng::new(2);
        for _ in 0..1000 {
            let Outcome::Play(p) = try_layer(&e, &l, 1.0, &mut History::default(), &mut rng) else {
                panic!()
            };
            assert!((0.9..=1.1).contains(&p.pitch));
            assert!((0.0..=0.5).contains(&p.start_offset));
        }
    }
}

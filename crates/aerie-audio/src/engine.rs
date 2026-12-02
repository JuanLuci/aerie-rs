//! The audio engine: plays sound events at positions, keeps the
//! per-layer histories and retries, enforces `maxInstance`, and fills the
//! output buffer.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use aerie_protocol::proto::{AudioCategory, SoundEvent};

use crate::decode::{self, Clip};
use crate::ducking::{self, Ducking};
use crate::mixer::{self, Ear, Spatial, Voice};
use crate::plan::{self, History, Outcome};
use crate::rng::Rng;

/// Where an event is played from.
#[derive(Clone, Copy, Debug)]
pub enum SoundSource {
    /// Not positioned (interface sounds, the player's own sounds).
    Flat,
    /// A point in the world.
    At([f32; 3]),
}

/// The listener: the camera position and its right vector.
pub type Listener = Ear;

/// Reads a sound file by its asset path.
pub type Loader = Box<dyn FnMut(&str) -> Option<Vec<u8>> + Send>;

struct Retry {
    event: usize,
    layer: usize,
    source: SoundSource,
    wait: f32,
}

pub struct Engine {
    rate: u32,
    events: Vec<SoundEvent>,
    category_volume: Vec<f32>,
    clips: HashMap<String, Option<Arc<Clip>>>,
    loader: Loader,
    histories: HashMap<(usize, usize), History>,
    retries: Vec<Retry>,
    voices: Vec<Voice>,
    serial: u64,
    rng: Rng,
    pub listener: Listener,
    pub ducking: Ducking,
    /// Sources ducking others while their sounds play.
    ducks: HashSet<ducking::Source>,
    /// Category ids (`AudioCat_Music`) to their index.
    category_ids: HashMap<String, usize>,
}

impl Engine {
    /// `rate` is the output sample rate in Hz.
    pub fn new(rate: u32, loader: Loader) -> Self {
        Self {
            rate,
            events: Vec::new(),
            category_volume: Vec::new(),
            clips: HashMap::new(),
            loader,
            histories: HashMap::new(),
            retries: Vec::new(),
            voices: Vec::new(),
            serial: 0,
            rng: Rng::default(),
            listener: Listener::default(),
            ducking: Ducking::default(),
            ducks: HashSet::new(),
            category_ids: HashMap::new(),
        }
    }

    /// Replaces the sound event table (index = the server's event index).
    pub fn set_events(&mut self, events: Vec<SoundEvent>) {
        self.events = events;
    }

    /// The audio categories (`UpdateAudioCategories`): their volumes,
    /// parents and ducking.
    pub fn set_categories(&mut self, list: &[(usize, AudioCategory)]) {
        for (i, c) in list {
            self.set_category_volume(*i, c.volume);
            if let Some(id) = &c.id {
                self.category_ids.insert(id.clone(), *i);
            }
        }
        self.ducking.set_categories(list);
    }

    /// A category's index by its id.
    pub fn category(&self, id: &str) -> Option<usize> {
        self.category_ids.get(id).copied()
    }

    /// Turns `category` down by `db` straight away (a damage effect, spec
    /// client-22's direct duck), source `slot`; 0 dB or more lets it go.
    pub fn duck_direct(&mut self, slot: u32, category: usize, db: f32) {
        let s = ducking::Source::Damage(slot);
        if db < -0.01 {
            self.ducking
                .set_direct(s, category, ducking::db_gain(db), 0);
        } else {
            self.ducking
                .release_direct(s, 0.0, aerie_protocol::proto::FadeCurve::LINEAR);
        }
    }

    fn category_of(&self, event: usize) -> usize {
        self.events
            .get(event)
            .map_or(0, |e| e.audio_category.max(0) as usize)
    }

    /// Sets an audio category's volume (1 by default).
    pub fn set_category_volume(&mut self, category: usize, volume: f32) {
        if self.category_volume.len() <= category {
            self.category_volume.resize(category + 1, 1.0);
        }
        self.category_volume[category] = volume;
    }

    pub fn seed(&mut self, seed: u64) {
        self.rng = Rng::new(seed);
    }

    pub fn playing(&self) -> usize {
        self.voices.iter().filter(|v| !v.done).count()
    }

    fn clip(&mut self, path: &str) -> Option<Arc<Clip>> {
        if let Some(c) = self.clips.get(path) {
            return c.clone();
        }
        let clip = (self.loader)(path).and_then(|bytes| match decode::ogg(&bytes) {
            Ok(c) => Some(Arc::new(c)),
            Err(e) => {
                log::warn!("cannot decode sound {path}: {e}");
                None
            }
        });
        if clip.is_none() {
            log::warn!("Missing sound asset {path}");
        }
        self.clips.insert(path.to_string(), clip.clone());
        clip
    }

    /// Plays event `index` from `source`. Returns false when nothing could
    /// start (unknown event, or `maxInstance` reached with
    /// `preventSoundInterruption`).
    pub fn play(&mut self, index: usize, source: SoundSource) -> bool {
        let Some(event) = self.events.get(index).cloned() else {
            return false;
        };
        let layers = event.layers.clone().unwrap_or_default();
        if layers.is_empty() {
            return false;
        }
        let running = self
            .voices
            .iter()
            .filter(|v| !v.done && v.event == index)
            .count();
        if event.max_instance > 0 && running >= event.max_instance as usize {
            if event.prevent_sound_interruption {
                return false;
            }
            // Make room: stop the oldest voice of the event.
            if let Some(v) = self
                .voices
                .iter_mut()
                .filter(|v| !v.done && v.event == index)
                .min_by_key(|v| v.serial)
            {
                v.done = true;
            }
        }
        for l in 0..layers.len() {
            self.try_layer(index, l, source);
        }
        // Its ducking rules, and its category's, while it plays.
        if let Some(rules) = event.ducking_rules.as_deref().filter(|r| !r.is_empty()) {
            let s = ducking::Source::SoundEvent(index as u32);
            self.ducking.start(s, rules);
            self.ducks.insert(s);
        }
        let cat = self.category_of(index);
        let rules = self.ducking.category_rules(cat).to_vec();
        if !rules.is_empty() {
            let s = ducking::Source::Category(cat as u32);
            self.ducking.start(s, &rules);
            self.ducks.insert(s);
        }
        true
    }

    fn try_layer(&mut self, index: usize, l: usize, source: SoundSource) {
        let event = self.events[index].clone();
        let layer = event.layers.as_ref().expect("checked")[l].clone();
        let cat = self
            .category_volume
            .get(event.audio_category.max(0) as usize)
            .copied()
            .unwrap_or(1.0);
        let history = self.histories.entry((index, l)).or_default();
        match plan::try_layer(&event, &layer, cat, history, &mut self.rng) {
            Outcome::Silent => {}
            Outcome::Retry(wait) => self.retries.push(Retry {
                event: index,
                layer: l,
                source,
                wait,
            }),
            Outcome::Play(p) => {
                let Some(clip) = self.clip(&p.file) else {
                    return;
                };
                let spatial = match source {
                    SoundSource::Flat => None,
                    SoundSource::At(position) => Some(Spatial {
                        position,
                        start_distance: event.start_attenuation_distance,
                        max_distance: event.max_distance,
                        blend: event.spatial_blend,
                    }),
                };
                self.serial += 1;
                self.voices.push(Voice {
                    cursor: (p.start_offset * clip.rate as f32) as f64,
                    clip,
                    pitch: p.pitch,
                    volume: p.volume,
                    duck: self.ducking.gain(event.audio_category.max(0) as usize),
                    looping: p.looping,
                    delay: (p.start_delay * self.rate as f32) as usize,
                    fade_in: (p.fade_in * self.rate as f32) as usize,
                    faded: 0,
                    spatial,
                    event: index,
                    serial: self.serial,
                    done: false,
                });
            }
        }
    }

    /// Stops every voice of an event (for looping sounds the server ends).
    pub fn stop(&mut self, index: usize) {
        for v in self.voices.iter_mut().filter(|v| v.event == index) {
            v.done = true;
        }
        self.retries.retain(|r| r.event != index);
    }

    /// Advances layer retries by `dt` seconds.
    pub fn update(&mut self, dt: f32) {
        let mut due = Vec::new();
        self.retries.retain_mut(|r| {
            r.wait -= dt;
            if r.wait <= 0.0 {
                due.push((r.event, r.layer, r.source));
                false
            } else {
                true
            }
        });
        for (e, l, s) in due {
            self.try_layer(e, l, s);
        }
        // A source whose sounds all ended lets its ducks go.
        let ended: Vec<_> = self
            .ducks
            .iter()
            .copied()
            .filter(|s| {
                !self.voices.iter().any(|v| {
                    !v.done
                        && match s {
                            ducking::Source::SoundEvent(e) => v.event == *e as usize,
                            ducking::Source::Category(c) => {
                                self.category_of(v.event) == *c as usize
                            }
                            _ => true,
                        }
                })
            })
            .collect();
        for s in ended {
            self.ducks.remove(&s);
            self.ducking.stop(s);
        }
        self.ducking.update(dt);
        for i in 0..self.voices.len() {
            let g = self.ducking.gain(self.category_of(self.voices[i].event));
            self.voices[i].duck = g;
        }
    }

    /// Fills `out` (interleaved stereo) with the mix and drops finished
    /// voices.
    pub fn render(&mut self, out: &mut [f32]) {
        out.iter_mut().for_each(|s| *s = 0.0);
        mixer::mix(&mut self.voices, &self.listener, self.rate, out);
        self.voices.retain(|v| !v.done);
        for s in out.iter_mut() {
            *s = s.clamp(-1.0, 1.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aerie_protocol::proto::{SoundEventLayer, SoundEventLayerRandomSettings};

    fn event(max_instance: i32, prevent: bool, probability: i32, looping: bool) -> SoundEvent {
        SoundEvent {
            id: Some("E".into()),
            volume: 1.0,
            pitch: 1.0,
            max_instance,
            prevent_sound_interruption: prevent,
            start_attenuation_distance: 2.0,
            max_distance: 16.0,
            spatial_blend: 0.6,
            layers: Some(vec![SoundEventLayer {
                volume: 1.0,
                start_delay: 0.0,
                fade_in: 0.0,
                looping,
                probability,
                probability_reroll_delay: 0.5,
                round_robin_history_size: 0,
                random_settings: SoundEventLayerRandomSettings {
                    min_volume: 1.0,
                    max_volume: 1.0,
                    min_pitch: 1.0,
                    max_pitch: 1.0,
                    max_start_offset: 0.0,
                },
                files: vec!["s.ogg".into()],
            }]),
            audio_category: 0,
            state_bindings: None,
            ducking_rules: None,
            bypass_ducking: false,
        }
    }

    /// An engine whose loader returns no bytes; clips are injected.
    fn engine(events: Vec<SoundEvent>) -> Engine {
        let mut e = Engine::new(48_000, Box::new(|_| None));
        e.clips.insert(
            "s.ogg".into(),
            Some(Arc::new(Clip {
                rate: 48_000,
                samples: vec![0.1; 96_000],
            })),
        );
        e.set_events(events);
        e
    }

    #[test]
    fn max_instance_replaces_the_oldest() {
        let mut e = engine(vec![event(2, false, 100, false)]);
        for _ in 0..3 {
            assert!(e.play(0, SoundSource::Flat));
        }
        let mut out = vec![0.0; 64];
        e.render(&mut out);
        assert_eq!(e.playing(), 2);
    }

    #[test]
    fn prevent_interruption_refuses_new_instances() {
        let mut e = engine(vec![event(1, true, 100, false)]);
        assert!(e.play(0, SoundSource::Flat));
        assert!(!e.play(0, SoundSource::Flat));
        assert_eq!(e.playing(), 1);
    }

    #[test]
    fn a_failed_looping_layer_tries_again() {
        let mut e = engine(vec![event(10, false, 0, true)]);
        assert!(e.play(0, SoundSource::Flat));
        assert_eq!(e.playing(), 0);
        assert_eq!(e.retries.len(), 1);
        e.update(0.6);
        assert_eq!(e.retries.len(), 1, "still failing, queued again");
    }

    #[test]
    fn an_event_with_a_rule_ducks_another_category_while_it_plays() {
        use aerie_protocol::proto::{AudioCategoryDuckingRule, FadeCurve};
        let mut music = event(10, false, 100, true);
        music.audio_category = 1;
        let mut shout = event(10, false, 100, false);
        shout.ducking_rules = Some(vec![AudioCategoryDuckingRule {
            target_audio_category_index: 1,
            ducking_volume_db: -100.0,
            attack_ms: 0.0,
            hold_ms: 0.0,
            release_ms: 0.0,
            curve: FadeCurve::LINEAR,
            release_curve: FadeCurve::LINEAR,
            priority: 0,
        }]);
        let mut e = engine(vec![music, shout]);
        let cat = |parent| AudioCategory {
            volume: 1.0,
            parent_audio_category_index: parent,
            max_ducking_db: -100.0,
            ..Default::default()
        };
        e.set_categories(&[(0, cat(-1)), (1, cat(0))]);
        e.play(0, SoundSource::Flat);
        e.play(1, SoundSource::Flat);
        e.update(0.01);
        let music_duck = |e: &Engine| e.voices.iter().find(|v| v.event == 0).unwrap().duck;
        assert_eq!(music_duck(&e), 0.0, "ducked while the shout plays");
        // The shout ends (2 s clip): the music comes back.
        let mut out = vec![0.0; 48_000 * 2 * 3];
        e.render(&mut out);
        e.update(0.01);
        assert_eq!(music_duck(&e), 1.0);
    }

    #[test]
    fn missing_files_play_nothing() {
        let mut e = Engine::new(48_000, Box::new(|_| None));
        e.set_events(vec![event(10, false, 100, false)]);
        e.play(0, SoundSource::Flat);
        assert_eq!(e.playing(), 0);
    }
}

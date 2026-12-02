//! Sound (spec client-18): the server's sound event table and the sounds
//! it asks for (in the interface, at a point, on an entity, the player's
//! own), played through `aerie-audio` on the system's output. The
//! listener follows the camera. Without the `audio` feature, or with no
//! output device, everything here is silent and costs nothing.

use aerie_assets::pack::Pack;
use aerie_protocol::proto;
use aerie_protocol::wire::Wire;
use glam::Vec3;

/// The packets this listens to.
pub const IDS: [u32; 6] = [65, 80, 154, 155, 156, 362];

pub struct Audio {
    #[cfg(feature = "audio")]
    out: Option<aerie_audio::device::Output>,
    /// The sound event table, by the server's index.
    events: Vec<proto::SoundEvent>,
}

impl Audio {
    pub fn new(pack: Option<Pack>) -> Self {
        #[cfg(feature = "audio")]
        let out = pack.and_then(|pack| {
            let loader: aerie_audio::engine::Loader =
                Box::new(move |path: &str| pack.read(&format!("Common/{path}")).ok());
            match aerie_audio::device::open(loader) {
                Ok(o) => Some(o),
                Err(e) => {
                    log::warn!("no sound: {e}");
                    None
                }
            }
        });
        #[cfg(not(feature = "audio"))]
        let _ = pack;
        Self {
            #[cfg(feature = "audio")]
            out,
            events: Vec::new(),
        }
    }

    #[cfg(feature = "audio")]
    fn engine(&self) -> Option<std::sync::MutexGuard<'_, aerie_audio::Engine>> {
        self.out.as_ref().and_then(|o| o.engine.lock().ok())
    }

    /// A packet of `IDS`; `entity` gives an entity's position.
    pub fn packet(&mut self, id: u32, p: &[u8], entity: &dyn Fn(i32) -> Option<Vec3>) {
        match id {
            65 => {
                let Ok((m, _)) = proto::UpdateSoundEvents::decode(p, 0) else {
                    return;
                };
                if m.r#type == proto::UpdateType::INIT {
                    self.events.clear();
                }
                for (i, e) in m.sound_events.into_iter().flatten() {
                    let i = i.max(0) as usize;
                    if self.events.len() <= i {
                        self.events.resize(i + 1, proto::SoundEvent::default());
                    }
                    self.events[i] = e;
                }
                #[cfg(feature = "audio")]
                if let Some(mut e) = self.engine() {
                    e.set_events(self.events.clone());
                }
            }
            80 => {
                // Volumes, parents and ducking (spec client-22).
                let Ok((m, _)) = proto::UpdateAudioCategories::decode(p, 0) else {
                    return;
                };
                let list: Vec<(usize, proto::AudioCategory)> = m
                    .categories
                    .into_iter()
                    .flatten()
                    .map(|(i, c)| (i.max(0) as usize, c))
                    .collect();
                #[cfg(feature = "audio")]
                if let Some(mut e) = self.engine() {
                    e.set_categories(&list);
                }
                #[cfg(not(feature = "audio"))]
                let _ = list;
            }
            154 => {
                if let Ok((m, _)) = proto::PlaySoundEvent2D::decode(p, 0) {
                    self.play(m.sound_event_index, None);
                }
            }
            155 => {
                if let Ok((m, _)) = proto::PlaySoundEvent3D::decode(p, 0) {
                    let at = m
                        .position
                        .map(|p| Vec3::new(p.x as f32, p.y as f32, p.z as f32));
                    self.play(m.sound_event_index, at);
                }
            }
            156 => {
                if let Ok((m, _)) = proto::PlaySoundEventEntity::decode(p, 0) {
                    self.play(m.sound_event_index, entity(m.network_id));
                }
            }
            362 => {
                // The player's own: the local event, heard as from inside.
                if let Ok((m, _)) = proto::PlaySoundEventLocalPlayer::decode(p, 0) {
                    let i = if m.local_sound_event_index > 0 {
                        m.local_sound_event_index
                    } else {
                        m.world_sound_event_index
                    };
                    self.play(i, None);
                }
            }
            _ => {}
        }
    }

    /// The low-health cut (spec client-20): the music and the ambience
    /// turned down by `db` (the spec leaves the two categories open; these
    /// are its best guess).
    pub fn low_health(&mut self, db: [f32; 2]) {
        #[cfg(feature = "audio")]
        if let Some(mut e) = self.engine() {
            for (k, (id, d)) in ["AudioCat_Music", "AudioCat_Ambient"]
                .into_iter()
                .zip(db)
                .enumerate()
            {
                if let Some(c) = e.category(id) {
                    let d = if d.is_finite() { d } else { 0.0 };
                    e.duck_direct(k as u32, c, d);
                }
            }
        }
        #[cfg(not(feature = "audio"))]
        let _ = db;
    }

    /// Plays event `index` (0: none) at `at` (`None`: not positioned).
    pub fn play(&mut self, index: i32, at: Option<Vec3>) {
        if index <= 0 {
            return;
        }
        #[cfg(feature = "audio")]
        if let Some(mut e) = self.engine() {
            let source = match at {
                Some(p) => aerie_audio::SoundSource::At(p.to_array()),
                None => aerie_audio::SoundSource::Flat,
            };
            e.play(index as usize, source);
        }
        #[cfg(not(feature = "audio"))]
        let _ = at;
    }

    /// The listener at the camera, `dt` seconds on.
    pub fn update(&mut self, dt: f32, eye: Vec3, yaw: f32) {
        #[cfg(feature = "audio")]
        if let Some(mut e) = self.engine() {
            // Right of a camera looking along `yaw` (0: toward -Z).
            let right = Vec3::new(yaw.cos(), 0.0, -yaw.sin());
            e.listener = aerie_audio::Listener {
                position: eye.to_array(),
                right: right.to_array(),
            };
            e.update(dt);
        }
        #[cfg(not(feature = "audio"))]
        let _ = (dt, eye, yaw);
    }

    /// How many sound events the server described.
    pub fn events(&self) -> usize {
        self.events.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_event_table_follows_the_server() {
        let mut a = Audio {
            #[cfg(feature = "audio")]
            out: None,
            events: Vec::new(),
        };
        let m = proto::UpdateSoundEvents {
            r#type: proto::UpdateType::INIT,
            max_id: 3,
            sound_events: Some(vec![(2, proto::SoundEvent::default())]),
        };
        let mut b = Vec::new();
        m.encode(&mut b).unwrap();
        a.packet(65, &b, &|_| None);
        assert_eq!(a.events(), 3);
        // Playing with no output does nothing (and does not panic).
        a.play(2, Some(Vec3::ZERO));
        a.update(0.016, Vec3::ZERO, 0.0);
    }
}

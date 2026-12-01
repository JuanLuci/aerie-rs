//! Ogg Vorbis files to interleaved stereo `f32` samples.

use std::io::Cursor;

use lewton::inside_ogg::OggStreamReader;

/// A decoded sound: interleaved stereo samples at `rate` Hz.
#[derive(Clone, Debug)]
pub struct Clip {
    pub rate: u32,
    /// Left and right, one pair per frame.
    pub samples: Vec<f32>,
}

impl Clip {
    pub fn frames(&self) -> usize {
        self.samples.len() / 2
    }

    pub fn seconds(&self) -> f32 {
        self.frames() as f32 / self.rate.max(1) as f32
    }
}

/// Decodes an Ogg Vorbis file. Mono files are duplicated to both
/// channels; files with more than two channels keep the first two.
pub fn ogg(bytes: &[u8]) -> Result<Clip, String> {
    let mut r = OggStreamReader::new(Cursor::new(bytes)).map_err(|e| e.to_string())?;
    let channels = r.ident_hdr.audio_channels as usize;
    let rate = r.ident_hdr.audio_sample_rate;
    if channels == 0 {
        return Err("no channels".into());
    }
    let mut samples = Vec::new();
    while let Some(packet) = r.read_dec_packet_itl().map_err(|e| e.to_string())? {
        for frame in packet.chunks_exact(channels) {
            let l = frame[0] as f32 / 32768.0;
            let rgt = if channels > 1 {
                frame[1] as f32 / 32768.0
            } else {
                l
            };
            samples.push(l);
            samples.push(rgt);
        }
    }
    Ok(Clip { rate, samples })
}

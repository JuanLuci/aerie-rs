//! Real audio output: runs the engine on the system's default output
//! device (feature `device`).

use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use crate::engine::{Engine, Loader};

/// Keeps the output stream alive; the engine is shared with the game.
pub struct Output {
    _stream: cpal::Stream,
    pub engine: Arc<Mutex<Engine>>,
}

/// Opens the default output device in stereo `f32` and starts playing.
pub fn open(loader: Loader) -> Result<Output, String> {
    let host = cpal::default_host();
    let device = host.default_output_device().ok_or("no output device")?;
    let config = device.default_output_config().map_err(|e| e.to_string())?;
    let rate = config.sample_rate().0;
    let channels = config.channels() as usize;
    let engine = Arc::new(Mutex::new(Engine::new(rate, loader)));
    let shared = engine.clone();
    let mut stereo: Vec<f32> = Vec::new();
    let stream = device
        .build_output_stream(
            &cpal::StreamConfig {
                channels: channels as u16,
                sample_rate: config.sample_rate(),
                buffer_size: cpal::BufferSize::Default,
            },
            move |data: &mut [f32], _| {
                let frames = data.len() / channels.max(1);
                stereo.resize(frames * 2, 0.0);
                if let Ok(mut e) = shared.lock() {
                    e.render(&mut stereo);
                } else {
                    stereo.iter_mut().for_each(|s| *s = 0.0);
                }
                for (f, out) in data.chunks_mut(channels.max(1)).enumerate() {
                    for (c, s) in out.iter_mut().enumerate() {
                        *s = match c {
                            0 => stereo[2 * f],
                            1 => stereo[2 * f + 1],
                            _ => 0.0,
                        };
                    }
                }
            },
            |e| log::warn!("audio output: {e}"),
            None,
        )
        .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    Ok(Output {
        _stream: stream,
        engine,
    })
}

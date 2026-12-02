//! Aerie client audio.
//!
//! Sound events (spec client-18) are played layer by layer: each layer
//! rolls its probability, picks a file (with round-robin history), and
//! gets a random volume, pitch and start offset. Voices are mixed in
//! software and attenuated with the linear, clamped distance model.
//!
//! - [`plan`] decides what a layer plays (pure, testable).
//! - [`attenuation`] is the distance model.
//! - [`decode`] turns Ogg Vorbis files into samples.
//! - [`mixer`] mixes the playing voices into an output buffer.
//! - [`ducking`] turns categories down while other sounds play (spec
//!   client-22).
//! - [`engine`] ties them together: play an event at a position, update
//!   the listener, fill the output.
//! - `device` (feature `device`) feeds the engine to the system's sound
//!   output.

pub mod attenuation;
pub mod decode;
pub mod ducking;
pub mod engine;
pub mod mixer;
pub mod plan;
pub mod rng;

#[cfg(feature = "device")]
pub mod device;

pub use engine::{Engine, Listener, SoundSource};

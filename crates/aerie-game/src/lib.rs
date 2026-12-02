//! The game side of the Aerie client, independent of any platform.
//!
//! This crate holds the game session skeleton of spec client-08: the
//! session, its modules in creation order and the frame loop (fixed 60 Hz
//! ticks, per-frame pre-update and update, scene data and the render order
//! as hooks). Spec client-09's interaction input is modelled at the data
//! level in [`interaction`].
//!
//! Windowing, the GPU device, networking and menus stay in the client
//! shell, which drives a [`GameSession`] once per displayed frame.

pub mod anim;
pub mod bobbing;
pub mod damage;
pub mod interaction;
pub mod interp;
pub mod look;
pub mod markup;
pub mod modules;
pub mod movement;
pub mod noise;
pub mod profiling;
pub mod render;
pub mod session;
pub mod weather;

pub use movement::{MovementPacket, MovementSender, MovementSnapshot};
pub use render::{RenderHooks, RenderPass};
pub use session::{FixedTicker, GameSession, MAX_ACCUMULATED, TICK_LENGTH};

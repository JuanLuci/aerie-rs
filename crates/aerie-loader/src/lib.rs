//! Runs the official macOS arm64 game client on Android arm64: maps its
//! Mach-O images, binds what they import to our own implementations and
//! starts it. Nothing of the game ships with this; the player's own copy
//! is loaded.

pub mod fixups;
pub mod macho;
pub mod opcodes;
#[cfg(unix)]
pub mod map;
#[cfg(unix)]
pub mod stubs;

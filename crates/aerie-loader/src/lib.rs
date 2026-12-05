//! Runs the official macOS arm64 game client on Android arm64: maps its
//! Mach-O images, binds what they import to our own implementations and
//! starts it. Nothing of the game ships with this; the player's own copy
//! is loaded.

#[cfg(all(unix, target_arch = "aarch64"))]
pub mod darwin;
pub mod fixups;
#[cfg(unix)]
pub mod launch;
pub mod macho;
#[cfg(unix)]
pub mod map;
pub mod opcodes;
#[cfg(unix)]
pub mod stubs;

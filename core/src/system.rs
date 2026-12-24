//! What differs by operating system: typing keys, the window in front, opening apps and links,
//! the clipboard, notifications, sound, start at login, lock state, the terminal, files' owners
//! and processes. Plain functions, chosen when VibeConsole is compiled. Another system gets a
//! module of its own beside `linux` with the same names; `tests/system_layer.rs` keeps Linux
//! calls from being written anywhere else.
//!
//! Passwords need nothing here: the `keyring` crate chooses the system's own store.
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::*;

//! Linux. A feature first uses what every desktop shares (uinput, logind, the freedesktop bus
//! names), then a desktop's own way.
pub mod button_devices;
pub mod clock;
pub mod desktop;
pub mod files;
pub mod flow;
pub mod lights;
pub mod lock;
pub mod owner;
pub mod process;
pub mod recording;
pub mod service;
pub mod sound;
pub mod terminal;
pub mod typing;
pub mod uinput;
pub mod usb;
pub mod wake;
pub mod xbox;

/// Where the kernel describes devices and their drivers.
pub const SYS: &str = "/sys";
/// Local connections between programs of one computer.
pub mod sockets {
    pub use std::os::unix::net::{UnixDatagram, UnixListener, UnixStream};
}

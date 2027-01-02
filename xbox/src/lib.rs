//! v9 ticket 02: VibeConsole's own Xbox controller driver, a normal program. Written from
//! Microsoft's published protocol, [MS-GIPUSB] v20240916 (Gaming Input Protocol, USB
//! extension), and our own recordings; no code from xone, xpad, xpadneo or xow.
pub mod choice;
pub mod ff;
pub mod gip;
pub mod pad;
pub mod service;
pub mod triggers;

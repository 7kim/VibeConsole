//! VibeConsole core: devices, the keyboard state machine, mappings and config, actions,
//! status sources and Akai feedback. Both editions (cli, app) call it.
pub mod actions;
pub mod agent_change;
pub mod answer;
pub mod app_server;
pub mod bots;
pub mod button_devices;
pub mod chat_apps;
pub mod closing;
pub mod codex_probe;
pub mod config;
pub mod context;
pub mod exchange;
pub mod feedback;
pub mod flow;
pub mod front;
pub mod gamepad;
pub mod herdr;
pub mod key;
pub mod keyboard;
pub mod last_reply;
pub mod listen_probe;
pub mod mappings;
pub mod midi;
pub mod motion;
pub mod needs;
pub mod numbers;
pub mod own_terminal;
pub mod passwords;
pub mod projects;
pub mod replay;
pub mod report;
pub mod rex;
pub mod screen;
pub mod session;
pub mod skills;
pub mod speed;
pub mod status;
pub mod system;
pub mod t3;
pub mod usage;
pub mod varlock;
pub mod why;

pub use system::{owner, recording, sound, uinput, usb, wake};

// v7.9 ticket 255: tests only: a stand-in desktop for this thread. While set, every
// `program` is the script `<root>/bin/<name>` run by sh, the configuration is under
// `<root>/config` and the runtime directory is `<root>/runtime`. Cleared on drop.
#[cfg(test)]
thread_local! {
    static STAND_IN: std::cell::RefCell<Option<std::path::PathBuf>> =
        const { std::cell::RefCell::new(None) };
}
#[cfg(test)]
pub(crate) fn stand_in() -> Option<std::path::PathBuf> {
    STAND_IN.with(|root| root.borrow().clone())
}
#[cfg(test)]
pub(crate) struct StandIn;
#[cfg(test)]
impl StandIn {
    pub(crate) fn set(root: &std::path::Path) -> Self {
        STAND_IN.with(|r| *r.borrow_mut() = Some(root.to_owned()));
        StandIn
    }
}
#[cfg(test)]
impl Drop for StandIn {
    fn drop(&mut self) {
        STAND_IN.with(|r| *r.borrow_mut() = None);
    }
}

/// v7.8 ticket 01: the folder of an emulated run (`vibeconsole --emulated <dir>`), set once
/// at startup. While set, only emulator devices are picked, keys, clicks and scrolls go to
/// `<dir>/output.log`, external programs are recorded in `<dir>/tools.log` instead of run,
/// journal lines are kept in `<dir>/journal.log`,
/// and nothing is written to a real device.
static EMULATED: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
pub fn set_emulated(dir: std::path::PathBuf) {
    let _ = EMULATED.set(dir);
}
pub fn emulated() -> Option<&'static std::path::Path> {
    EMULATED.get().map(std::path::PathBuf::as_path)
}
/// The name every emulated device carries (an ALSA port, a uinput gamepad).
pub const EMULATOR: &str = "VibeConsole emulator";
pub fn is_emulator(name: &str) -> bool {
    name.to_lowercase().contains(&EMULATOR.to_lowercase())
}
/// A device this run may use: emulators in an emulated run, never one otherwise.
pub fn ours(name: &str) -> bool {
    emulated().is_some() == is_emulator(name)
}
/// v7.8 ticket 01: every external program VibeConsole starts. In an emulated run it is this
/// binary's own recorder (`emulated-tool`), which writes the call to `<dir>/tools.log` and
/// runs nothing.
pub fn program(name: impl AsRef<std::ffi::OsStr>) -> Command {
    #[cfg(test)]
    if let Some(root) = stand_in() {
        // A script read by sh (never exec'd itself: no "text file busy" while tests fork).
        let mut command = Command::new("/bin/sh");
        command.arg(root.join("bin").join(name.as_ref()));
        return command;
    }
    match emulated() {
        None => Command::new(name),
        Some(dir) => {
            let mut command = Command::new(system::process::THIS_PROGRAM);
            command.arg("emulated-tool").arg(dir).arg(name);
            command
        }
    }
}
/// Tests: the programs [`installed`] finds on this thread, until it is dropped.
#[cfg(any(test, feature = "fakes"))]
pub struct FakeInstalled;
#[cfg(any(test, feature = "fakes"))]
thread_local! {
    static FAKE_INSTALLED: std::cell::RefCell<&'static [&'static str]> =
        const { std::cell::RefCell::new(&[]) };
}
#[cfg(any(test, feature = "fakes"))]
impl FakeInstalled {
    pub fn set(names: &'static [&'static str]) -> Self {
        FAKE_INSTALLED.with(|there| *there.borrow_mut() = names);
        Self
    }
}
#[cfg(any(test, feature = "fakes"))]
impl Drop for FakeInstalled {
    fn drop(&mut self) {
        FAKE_INSTALLED.with(|there| *there.borrow_mut() = &[]);
    }
}
/// `name` as a program to start: on PATH, or where installers put it for one user (the login
/// service's PATH is short). None: it isn't installed.
pub fn installed(name: &str) -> Option<String> {
    #[cfg(test)]
    if let Some(root) = stand_in() {
        return (root.join("bin").join(name).is_file()).then(|| name.into());
    }
    if emulated().is_some() {
        return Some(name.into());
    }
    // A test never finds, or starts, a program of the user's.
    #[cfg(any(test, feature = "fakes"))]
    let faked = FAKE_INSTALLED.with(|names| names.borrow().contains(&name));
    #[cfg(not(any(test, feature = "fakes")))]
    let faked = false;
    if cfg!(any(test, feature = "fakes")) {
        return faked.then(|| name.into());
    }
    if let Some(found) = mappings::executable_path(&mappings::path_var(), name) {
        // A folder that isn't UTF-8 can't be named here; its program starts by name.
        let found = found.into_os_string().into_string();
        return Some(found.unwrap_or_else(|_| name.into()));
    }
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from)?;
    [".local/bin", ".cargo/bin"]
        .map(|dir| home.join(dir).join(name))
        .into_iter()
        .find(|p| system::files::is_program(p))
        .and_then(|p| p.into_os_string().into_string().ok())
}
/// One emulated-run output line appended to `<dir>/<file>`; outside an emulated run, nothing.
pub fn emulated_log(file: &str, line: &str) {
    use std::io::Write;
    if let Some(dir) = emulated() {
        let written = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join(file))
            // One write: two stand-ins may log at once (v9 ticket 128).
            .and_then(|mut f| f.write_all(format!("{line}\n").as_bytes()));
        if let Err(error) = written {
            note(format_args!("emulated run: {file}: {error}"));
        }
    }
}

/// v8 ticket 203: a line on stderr that never panics. `eprintln!` panics when the terminal is
/// gone (closed window: EIO); in a cleanup that panic aborts the run before held keys are
/// released, owned lights restored or the login service started again. Cleanup and session
/// notes use this instead: on a closed terminal they are simply not shown.
pub fn note(line: impl std::fmt::Display) {
    use std::io::Write;
    let _ = writeln!(std::io::stderr(), "{line}");
}

use std::{collections::HashSet, process::Command};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

thread_local!(static CATCHING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });
/// Runs `work` and catches its panic, which is then its caller's error and no crash (v9
/// ticket 12: the session's panic hook asks [`caught`]).
pub fn catching<T>(work: impl FnOnce() -> T) -> std::thread::Result<T> {
    let before = CATCHING.replace(true);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work));
    CATCHING.set(before);
    result
}
/// This thread's panic is caught by [`catching`].
pub fn caught() -> bool {
    CATCHING.get()
}

pub mod stage;
pub use stage::{Stage, split_stage, staged, unstaged};

pub const PAD_CHANNEL: u8 = 10;
pub const DEVICE: &str = "09e8:1049";

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Message {
    Note,
    Cc,
    Bend,
    /// An Xbox controller button (v7 ticket 07); `id` indexes `gamepad::BUTTONS`.
    Button,
    /// v7.9 ticket 41: a button-device key, by its Linux key code. The channel is the device's
    /// place in the saved list plus one; a combo keeps its second key in `id` and `direction`.
    Key(u16),
}
impl Message {
    pub fn text(self) -> &'static str {
        match self {
            Self::Note => "note",
            Self::Cc => "cc",
            Self::Bend => "bend",
            Self::Button => "button",
            Self::Key(_) => "key",
        }
    }
    /// The message a saved field names (see [`Message::field`]).
    pub(crate) fn parse(field: &str) -> Result<Self> {
        Ok(match field {
            "note" => Self::Note,
            "cc" => Self::Cc,
            "bend" => Self::Bend,
            "button" => Self::Button,
            _ => match field.strip_prefix("key:").map(str::parse) {
                Some(Ok(code)) => Self::Key(code),
                _ => return Err("unsupported MIDI message type".into()),
            },
        })
    }
    /// The saved message field: a key keeps its code ("key:71").
    pub fn field(self) -> String {
        match self {
            Self::Key(code) => format!("key:{code}"),
            _ => self.text().into(),
        }
    }
}
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Control {
    pub channel: u8,
    pub id: u8,
    pub message: Message,
    pub direction: i8,
}

impl Control {
    pub fn from_note(channel: u8, note: u8) -> Option<Self> {
        (channel == PAD_CHANNEL && (36..=51).contains(&note)).then_some(Self {
            channel,
            id: note,
            message: Message::Note,
            direction: 0,
        })
    }
    pub fn note(channel: u8, note: u8) -> Option<Self> {
        ((1..=16).contains(&channel) && note <= 127).then_some(Self {
            channel,
            id: note,
            message: Message::Note,
            direction: 0,
        })
    }
    /// An Xbox controller button (channel 1, no direction).
    pub fn button(id: u8) -> Self {
        Self {
            channel: 1,
            id,
            message: Message::Button,
            direction: 0,
        }
    }
    /// v7.9 ticket 41: key `code` on the button device saved at `slot` (0–3), or on the user's
    /// own keyboard (`button_devices::KEYBOARD`, ticket 333).
    pub fn key(slot: u8, code: u16) -> Self {
        Self {
            channel: slot + 1,
            id: 0,
            message: Message::Key(code),
            direction: 0,
        }
    }
    pub fn validate(self) -> Result<()> {
        // Xbox controls are bounded by `gamepad::CONTROLS` (gestures go past 127, v7 ticket
        // 76); MIDI ids are 7-bit.
        let pressed = self.direction == 0 || gamepad::press_of(self).is_some();
        let combo = gamepad::combo_buttons(self).is_some();
        let wrong = match self.message {
            _ if !(1..=16).contains(&self.channel) => Some("channel"),
            Message::Note | Message::Cc if self.id > 127 => Some("id"),
            // 1: hard press (ticket 32); 2, 3: hold, double-tap (ticket 28)
            Message::Note => (!(0..=3).contains(&self.direction)).then_some("direction"),
            Message::Button if self.channel != 1 => Some("channel"),
            Message::Button if usize::from(self.id) >= gamepad::CONTROLS => Some("id"),
            Message::Button => {
                let known = pressed || gamepad::is_hard_trigger(self) || combo;
                (!known).then_some("direction")
            }
            // 2, 3: hold, double-tap; 4–6: a combo with a second key on the same device
            Message::Key(_) if self.channel > button_devices::KEYBOARD + 1 => Some("channel"),
            Message::Key(code) if !(1..=button_devices::KEY_MAX).contains(&code) => Some("message"),
            Message::Key(_) if combo => None,
            Message::Key(_) if !pressed => Some("direction"),
            Message::Key(_) => (self.id != 0).then_some("id"),
            // 2, 3: a pedal's hold, double-tap (ticket 272)
            Message::Cc => (!matches!(self.direction, -1 | 1..=3)).then_some("direction"),
            Message::Bend if self.id != 0 => Some("id"),
            Message::Bend => (![-1, 1].contains(&self.direction)).then_some("direction"),
        };
        match wrong {
            Some(field) => Err(config::place::at(field)("invalid control identity")),
            None => Ok(()),
        }
    }
    pub fn label(self) -> String {
        if self.message == Message::Button {
            if let Some([first, second]) = gamepad::combo_buttons(self) {
                return format!(
                    "Xbox {} + {}",
                    gamepad::button_name(first.id),
                    gamepad::button_name(second.id)
                );
            }
            let press = if gamepad::is_hard_trigger(self) {
                " hard press"
            } else {
                match gamepad::press_of(self) {
                    Some(gamepad::Press::Hold) => " hold",
                    Some(gamepad::Press::Double) => " double-tap",
                    _ => "",
                }
            };
            return format!("Xbox {}{press}", gamepad::button_name(self.id));
        }
        if let Message::Key(code) = self.message {
            // Keys on a second device and later name it, so two numpads stay apart.
            let device = match self.channel {
                1 => String::new(),
                n if n == button_devices::KEYBOARD + 1 => "Keyboard ".into(),
                n => format!("Device {n} "),
            };
            let key = button_devices::key_name(code);
            if let Some(
                [
                    _,
                    Self {
                        message: Message::Key(other),
                        ..
                    },
                ],
            ) = gamepad::combo_buttons(self)
            {
                return format!("{device}{key} + {}", button_devices::key_name(other));
            }
            let press = match gamepad::press_of(self) {
                Some(gamepad::Press::Hold) => " hold",
                Some(gamepad::Press::Double) => " double-tap",
                _ => "",
            };
            return format!("{device}{key}{press}");
        }
        if self.message != Message::Note {
            return format!(
                "{} channel {} id {} direction {}",
                self.message.text(),
                self.channel,
                self.id,
                self.direction
            );
        }
        let hard = match (self.direction, gamepad::press_of(self)) {
            (1, _) => " hard press",
            (_, Some(gamepad::Press::Hold)) => " hold",
            (_, Some(gamepad::Press::Double)) => " double-tap",
            _ => "",
        };
        if Self::from_note(self.channel, self.id).is_some() {
            let bank = if self.id < 44 { 'A' } else { 'B' };
            format!("Bank {bank} Pad {}{hard}", (self.id - 36) % 8 + 1)
        } else {
            format!("Note channel {} note {}{hard}", self.channel, self.id)
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Press(Control),
    Release(Control, ReleaseType),
    DuplicatePress(Control),
    UnmatchedRelease(Control),
    Pressure(Control),
    Pulse(Control),
}

#[derive(Clone, Debug, PartialEq)]
pub enum ReleaseType {
    NoteOff,
    NoteOnVelocityZero,
    Neutral,
    PulseComplete,
    /// An Xbox button let go.
    ButtonUp,
}

/// v7.9 ticket 32: a pad or key's hard press: the same note with direction 1, saved, listed
/// and looked up like any other control (as an Xbox trigger's hard press is).
pub fn hard_press(note: Control) -> Control {
    Control {
        direction: 1,
        ..note
    }
}
/// The default hard-press level of a MIDI device (velocity 1–127).
pub const HARD_LEVEL: u8 = 100;

#[derive(Default)]
pub struct Detector {
    pub down: HashSet<Control>,
    pressure_seen: HashSet<Control>,
    /// v7.9 ticket 32: the hard-press level and the notes with a hard mapping; a press at or
    /// above the level on one of them is its hard press, and its release ends that.
    pub hard: Option<(u8, HashSet<Control>)>,
    hard_down: HashSet<Control>,
    /// The last press and how hard it was (velocity), for Detect and the level meter.
    pub velocity: Option<(Control, u8)>,
}

impl Detector {
    pub fn observe(&mut self, bytes: [u8; 3]) -> Option<Event> {
        let [status, note, value] = bytes;
        let kind = status & 0xF0;
        let channel = (status & 0x0F) + 1;
        let pad = Control::note(channel, note)?;

        match kind {
            0x90 if value > 0 => {
                if !self.down.insert(pad) {
                    return Some(Event::DuplicatePress(pad));
                }
                self.velocity = Some((pad, value));
                let hard = (self.hard.as_ref())
                    .is_some_and(|(level, mapped)| value >= *level && mapped.contains(&pad));
                if hard {
                    self.hard_down.insert(pad);
                    return Some(Event::Press(hard_press(pad)));
                }
                Some(Event::Press(pad))
            }
            0x80 | 0x90 => {
                let kind = match kind {
                    0x80 => ReleaseType::NoteOff,
                    _ => ReleaseType::NoteOnVelocityZero,
                };
                self.pressure_seen.remove(&pad);
                if !self.down.remove(&pad) {
                    return Some(Event::UnmatchedRelease(pad));
                }
                // The release ends whichever the press started.
                let pressed = match self.hard_down.remove(&pad) {
                    true => hard_press(pad),
                    false => pad,
                };
                Some(Event::Release(pressed, kind))
            }
            0xA0 if self.down.contains(&pad) && self.pressure_seen.insert(pad) => {
                Some(Event::Pressure(pad))
            }
            _ => None,
        }
    }
}

/// The Akai is on USB (`lsusb -d 09e8:1049`), checked before any MIDI port is opened.
pub fn akai_connected() -> Result<()> {
    midi::real_midi()?; // v7.7 ticket 258: not even lsusb in tests
    akai_connected_with(system::desktop::usb_list)
}

fn akai_connected_with(
    run_lsusb: impl FnOnce(&[&str]) -> std::io::Result<std::process::Output>,
) -> Result<()> {
    if emulated().is_some() {
        return Ok(()); // v7.8 ticket 01: the emulator's port is found by name below
    }
    check_akai_usb(run_lsusb(&["-d", DEVICE]))
}

fn check_akai_usb(output: std::io::Result<std::process::Output>) -> Result<()> {
    let device = "AKAI MPK mini 3 (USB 09e8:1049)";
    let usb = output.map_err(|e| {
        format!("{device} can't be checked: lsusb could not run ({e}); is usbutils installed?")
    })?;
    if !usb.status.success() {
        return Err(midi::Absent::new(
            "AKAI MPK mini 3 (USB 09e8:1049) is unavailable; check lsusb",
        ));
    }
    let listing = std::str::from_utf8(&usb.stdout)
        .map_err(|e| format!("{device} can't be checked: lsusb output is not UTF-8 ({e})"))?;
    if listing.trim().is_empty() {
        return Err(midi::Absent::new(
            "AKAI MPK mini 3 (USB 09e8:1049) is not connected",
        ));
    }
    Ok(())
}

/// The Akai's MIDI port name, without opening it (`doctor`). v7.9 ticket 208: its MIDI
/// failures name the "MIDI input" stage, as the session's open does (ticket 175).
pub fn input_port() -> Result<String> {
    midi::real_midi()?;
    input_port_with(system::desktop::usb_list, || {
        let midi = midir::MidiInput::new("VibeConsole probe")?;
        Ok(midi::akai_port(&midi)?.1)
    })
}

/// Run the input-port checks with a supplied lsusb runner and MIDI port probe.
pub fn input_port_with(
    run_lsusb: impl FnOnce(&[&str]) -> std::io::Result<std::process::Output>,
    probe: impl FnOnce() -> Result<String>,
) -> Result<String> {
    akai_connected_with(run_lsusb)
        .and_then(|()| probe())
        .map_err(staged(crate::Stage::MidiInput))
}

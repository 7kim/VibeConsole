//! Physical input used for enrollment and exclusive button-device ownership.
use crate::Result;
use crate::config::place::{at, clash};
use evdev::{EventType, InputEvent, KeyCode, raw_stream::RawDevice}; // Linux only: gate with the port
use std::fs::{self, OpenOptions};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

pub const LIMIT: usize = 4;
/// The highest Linux key code (`KEY_MAX`).
pub const KEY_MAX: u16 = 0x2ff;
/// v7.9 ticket 333: the `Control::key` slot of keys picked on the user's own keyboard, after
/// the button devices'. That keyboard is never grabbed: the window extension catches only the
/// picked keys.
pub const KEYBOARD: u8 = LIMIT as u8;

/// v7.9 ticket 333: why key `code` can't be picked on the user's own keyboard, if it can't.
pub fn unpickable(code: u16) -> Option<&'static str> {
    Some(match code {
        29 | 42 | 54 | 56 | 97 | 100 | 125 | 126 => "Ctrl, Shift, Alt and Super stay as they are",
        58 | 69 | 70 => "the lock keys stay as they are",
        1 | 15 | 28 | 96 | 103 | 105 | 106 | 108 => {
            "VibeConsole's menus need Esc, Tab, Enter and the arrows"
        }
        0 | 248.. => "the desktop can't catch this key", // past XKB's 8-bit keycodes
        _ => return None,
    })
}

/// v7.9 ticket 333: a key ordinary typing needs (letters, digits, signs, Space, Backspace,
/// Delete), so picking it is confirmed first.
pub fn types_text(code: u16) -> bool {
    matches!(code, 2..=14 | 16..=27 | 30..=41 | 43..=53 | 57 | 86 | 111)
}

/// v7.9 ticket 333: reads the user's own keyboards while a key is being picked. Nothing is
/// grabbed, so every key still reaches the desktop.
pub struct Keyboards(Vec<Device>);

impl Keyboards {
    pub fn new(devices: Vec<Device>) -> Result<Self> {
        let boards: Vec<_> = (devices.iter().filter(|d| d.keyboard))
            .map(|d| d.physical.clone())
            .collect();
        let mut devices = devices;
        devices.retain(|d| boards.contains(&d.physical));
        if devices.is_empty() {
            return Err("validation: no readable keyboard found".into());
        }
        let mut found = Self(devices);
        found.poll()?; // what was typed before doesn't count
        Ok(found)
    }

    /// The keys pressed and let go since the last call, as (key code, down). A keyboard that
    /// can't be read (unplugged, or busy past what one read drains) is dropped and the others
    /// keep going; the read fails only when no readable keyboard is left.
    pub fn poll(&mut self) -> Result<Vec<(u16, bool)>> {
        let mut keys = Vec::new();
        let mut failed = None;
        self.0.retain_mut(|device| match device.input.read() {
            Ok(events) => {
                for event in events {
                    if event.event_type() == EventType::KEY && matches!(event.value(), 0 | 1) {
                        keys.push((event.timestamp(), event.code(), event.value() == 1));
                    }
                }
                true
            }
            Err(error) => {
                failed = Some(format!("{}: {error}", device.identity.name));
                false
            }
        });
        if self.0.is_empty() {
            let why = failed.map_or(String::new(), |why| format!(" ({why})"));
            return Err(format!("input: no readable keyboard left{why}").into());
        }
        keys.sort_by_key(|(time, ..)| *time);
        Ok(keys
            .into_iter()
            .map(|(_, code, down)| (code, down))
            .collect())
    }
}

/// v7.9 ticket 333: whether the input device at `node` (`/dev/input/event…`) is VibeConsole's
/// own virtual keyboard, whose keys never fire a picked key. A key remapper's still do.
pub fn own_output(node: &str) -> bool {
    own_output_in(Path::new("/sys/class/input"), node)
}

fn own_output_in(sys: &Path, node: &str) -> bool {
    Path::new(node)
        .file_name()
        .and_then(|name| fs::read_to_string(sys.join(name).join("device/name")).ok())
        .is_some_and(|name| name.trim_end() == crate::keyboard::OUTPUT_NAME)
}

/// v7.9 ticket 41: a key's name as the user reads it: `KEY_KP7` is "Numpad 7".
pub fn key_name(code: u16) -> String {
    let raw = format!("{:?}", crate::key::Key(code));
    let Some(name) = raw
        .strip_prefix("KEY_")
        .or_else(|| raw.strip_prefix("BTN_"))
    else {
        return format!("Key {code}");
    };
    let (numpad, name) = match name.strip_prefix("KP") {
        Some(rest) if !rest.is_empty() => ("Numpad ", rest),
        _ => ("", name),
    };
    let mut chars = name.chars();
    let first = chars.next().map(|c| c.to_ascii_uppercase());
    let rest = chars.as_str().to_ascii_lowercase();
    format!(
        "{numpad}{}{rest}",
        first.map(String::from).unwrap_or_default()
    )
}

#[derive(Clone, Debug, serde::Deserialize, Eq, PartialEq, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Identity {
    pub name: String,
    pub bus: u16,
    pub vendor: u16,
    pub product: u16,
    #[serde(deserialize_with = "crate::config::files::nullable")]
    pub serial: Option<String>,
}

impl Identity {
    pub fn label(&self) -> String {
        let link = match self.bus {
            3 => "USB",
            5 => "Bluetooth",
            _ => "input",
        };
        let serial = self
            .serial
            .as_deref()
            .map_or(String::new(), |s| format!(" · {s}"));
        format!(
            "{} · {link} {:04x}:{:04x}{serial}",
            self.name, self.vendor, self.product
        )
    }
}

pub fn validate(devices: &[Identity]) -> Result<()> {
    if devices.len() > LIMIT {
        return Err(format!("at most {LIMIT} button devices can be added").into());
    }
    let valid_text = |s: &str, limit| {
        !s.trim().is_empty() && s.len() <= limit && !s.chars().any(char::is_control)
    };
    for (i, id) in devices.iter().enumerate() {
        let serial = id.serial.as_ref();
        for (field, valid) in [
            ("bus", matches!(id.bus, 3 | 5)),
            ("name", valid_text(&id.name, 200)),
            ("serial", serial.is_none_or(|s| valid_text(s, 200))),
        ] {
            if !valid {
                return Err(at(format!("[{i}].{field}"))(
                    "invalid button device identity",
                ));
            }
        }
        if let Some(first) = devices[..i].iter().position(|other| {
            same_model(other, id)
                && (other.serial.is_none() || id.serial.is_none() || other.serial == id.serial)
        }) {
            let what = format!("can't tell a second {} from the one already added", id.name);
            return Err(clash(format!("[{first}]"), format!("[{i}]"), what));
        }
    }
    Ok(())
}

fn same_model(a: &Identity, b: &Identity) -> bool {
    (a.bus, a.vendor, a.product, &a.name) == (b.bus, b.vendor, b.product, &b.name)
}

trait Input {
    fn keys_up(&self) -> io::Result<bool>;
    fn read(&mut self) -> io::Result<Vec<InputEvent>>;
    fn grab(&mut self) -> io::Result<()>;
}

impl Input for RawDevice {
    fn keys_up(&self) -> io::Result<bool> {
        Ok(self.get_key_state()?.iter().next().is_none())
    }

    fn read(&mut self) -> io::Result<Vec<InputEvent>> {
        let mut pending = Vec::new();
        for _ in 0..16 {
            match self.fetch_events() {
                Ok(events) => {
                    let before = pending.len();
                    pending.extend(events);
                    if pending.len() == before {
                        return Ok(pending);
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(pending),
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::other("input did not go idle while draining"))
    }

    fn grab(&mut self) -> io::Result<()> {
        RawDevice::grab(self)
    }
}

pub struct Device {
    identity: Identity,
    physical: PathBuf,
    node: PathBuf,
    letters: bool,
    keyboard: bool,
    gamepad: bool,
    button_device: bool,
    input: Box<dyn Input>,
}

pub type Source = Box<dyn FnMut() -> Result<Vec<Device>>>;

impl Device {
    pub fn matches(&self, id: &Identity) -> bool {
        self.button_device && self.identity == *id
    }
}

pub fn scan() -> Result<Vec<Device>> {
    if crate::emulated().is_some() {
        return Ok(Vec::new());
    }
    let mut devices = Vec::new();
    for entry in fs::read_dir("/sys/class/input")? {
        let entry = entry?;
        let name = entry.file_name();
        if !name.to_str().is_some_and(|n| {
            n.strip_prefix("event")
                .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        }) {
            continue;
        }
        let Ok(path) = fs::canonicalize(entry.path().join("device")) else {
            continue;
        };
        // uinput, including VibeConsole's keyboard, has no physical input parent.
        if path.starts_with("/sys/devices/virtual/input") {
            continue;
        }
        let node = Path::new("/dev/input").join(name);
        let Ok(fd) = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
            .open(&node)
        else {
            continue;
        };
        let Ok(input) = RawDevice::from_fd(fd.into()) else {
            continue;
        };
        let Some(keys) = input.supported_keys() else {
            continue;
        };
        let Some(name) = input.name().filter(|s| !s.starts_with("VibeConsole")) else {
            continue;
        };
        if keys.iter().next().is_none() || crate::is_emulator(name) {
            continue;
        }
        let id = input.input_id();
        let usb = (id.bus_type() == evdev::BusType::BUS_USB)
            .then(|| {
                path.ancestors()
                    .find(|p| p.join("idVendor").is_file() && p.join("idProduct").is_file())
            })
            .flatten();
        let physical = usb
            .or_else(|| {
                path.parent()
                    .filter(|p| p.ends_with("input"))
                    .and_then(Path::parent)
            })
            .unwrap_or(&path)
            .to_owned();
        let gamepad = keys.contains(KeyCode::BTN_SOUTH);
        let pointer =
            input.supported_relative_axes().is_some() || input.supported_absolute_axes().is_some();
        let letters = keys
            .iter()
            .any(|code| matches!(code.0, 16..=25 | 30..=38 | 44..=50));
        let keyboard = [KeyCode::KEY_A, KeyCode::KEY_Z, KeyCode::KEY_ENTER]
            .iter()
            .all(|k| keys.contains(*k));
        let serial = fs::read_to_string(physical.join("serial"))
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                input
                    .unique_name()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            });
        let identity = Identity {
            name: name.into(),
            bus: id.bus_type().0,
            vendor: id.vendor(),
            product: id.product(),
            serial,
        };
        let button_device =
            !gamepad && !pointer && validate(std::slice::from_ref(&identity)).is_ok();
        devices.push(Device {
            identity,
            physical,
            node,
            letters,
            keyboard,
            gamepad,
            button_device,
            input: Box::new(input),
        });
    }
    // Do not enroll the auxiliary keyboard interface of an existing gamepad.
    let controllers = devices
        .iter()
        .filter(|d| d.gamepad)
        .map(|d| d.physical.clone())
        .collect::<Vec<_>>();
    for device in &mut devices {
        if controllers.contains(&device.physical) {
            device.button_device = false;
        }
    }
    Ok(devices)
}

fn fallback(devices: &[Device], target: &Device, saved: &[Identity]) -> bool {
    let target_has_letters = devices
        .iter()
        .any(|d| d.physical == target.physical && d.letters);
    !target_has_letters
        || devices.iter().any(|keyboard| {
            keyboard.physical != target.physical
                && keyboard.keyboard
                && !devices
                    .iter()
                    .any(|d| d.physical == keyboard.physical && saved.contains(&d.identity))
        })
}

fn is_unique(devices: &[Device], i: usize) -> bool {
    let device = &devices[i];
    devices.iter().enumerate().all(|(j, other)| {
        i == j
            || !other.button_device
            || !same_model(&device.identity, &other.identity)
            || (device.identity.serial.is_some()
                && other.identity.serial.is_some()
                && device.identity.serial != other.identity.serial)
    })
}

/// v7.9 ticket 41: whether added device `id` is connected and would be taken over (Ok(true)),
/// is not connected (Ok(false)), or is connected but never taken over (Err: why).
pub fn connection(
    devices: &[Device],
    id: &Identity,
    saved: &[Identity],
) -> std::result::Result<bool, &'static str> {
    let Some(i) = devices.iter().position(|d| d.matches(id)) else {
        return Ok(false);
    };
    if !is_unique(devices, i) {
        return Err("can't tell it from an identical device");
    }
    if !fallback(devices, &devices[i], saved) {
        return Err("it is the only readable letter keyboard, so it is never taken over");
    }
    Ok(true)
}

pub struct Enrollment {
    devices: Vec<Device>,
    selected: Option<usize>,
    confirming: Option<(usize, KeyCode)>,
}

pub enum Selection {
    Waiting,
    Cancelled,
    Picked(String),
    Refused(String),
    Confirmed(Identity),
}

impl Enrollment {
    pub fn new(devices: Vec<Device>) -> Result<Self> {
        if !devices.iter().any(|d| d.button_device) {
            return Err("no readable USB or Bluetooth button device found".into());
        }
        let mut setup = Self {
            devices,
            selected: None,
            confirming: None,
        };
        setup.clear_pending()?;
        Ok(setup)
    }

    pub fn available(&self) -> impl Iterator<Item = String> + '_ {
        self.devices
            .iter()
            .filter(|d| d.button_device)
            .map(|d| d.identity.label())
    }

    fn key_events(&mut self) -> Result<Vec<(usize, KeyCode, i32)>> {
        let mut presses = Vec::new();
        let mut gone = Vec::new();
        for (i, device) in self.devices.iter_mut().enumerate() {
            let events = match device.input.read() {
                Ok(events) => events,
                // Unplugged: dropped, as `Owned::drain` does; enrollment goes on with the rest.
                Err(error) if matches!(error.raw_os_error(), Some(libc::ENODEV | libc::ENXIO)) => {
                    gone.push(i);
                    continue;
                }
                Err(error) => {
                    return Err(format!(
                        "button device selection: read {}: {error}",
                        device.identity.name
                    )
                    .into());
                }
            };
            for event in events {
                if event.event_type() == EventType::SYNCHRONIZATION && event.code() == 3 {
                    return Err(
                        "button device selection: input overflow; reopen Add a button device"
                            .into(),
                    );
                }
                if event.event_type() == EventType::KEY && matches!(event.value(), 0 | 1) {
                    presses.push((event.timestamp(), i, KeyCode(event.code()), event.value()));
                }
            }
        }
        presses.sort_by_key(|(time, ..)| *time);
        self.forget(&gone)?;
        let moved = |i: usize| i - gone.iter().filter(|&&g| g < i).count();
        Ok(presses
            .into_iter()
            .map(|(_, i, code, value)| (moved(i), code, value))
            .collect())
    }

    /// Drops the unplugged devices at `gone` (ascending), keeping the selection and the
    /// confirmation on the devices they named. The selected device gone, or every button
    /// device, ends enrollment with a message that says so.
    fn forget(&mut self, gone: &[usize]) -> Result<()> {
        if gone.is_empty() {
            return Ok(());
        }
        if let Some(selected) = self.selected
            && gone.contains(&selected)
        {
            return Err(format!(
                "button device selection: {} was unplugged; reopen Add a button device",
                self.devices[selected].identity.name
            )
            .into());
        }
        let moved = |i: usize| i - gone.iter().filter(|&&g| g < i).count();
        self.selected = self.selected.map(moved);
        self.confirming = (self.confirming)
            .filter(|(i, _)| !gone.contains(i))
            .map(|(i, key)| (moved(i), key));
        for &i in gone.iter().rev() {
            self.devices.remove(i);
        }
        if self.selected.is_none() && !self.devices.iter().any(|d| d.button_device) {
            return Err(
                "button device selection: no button device is left; reopen Add a button device"
                    .into(),
            );
        }
        Ok(())
    }

    pub fn clear_pending(&mut self) -> Result<()> {
        self.key_events().map(drop)
    }

    pub fn poll(&mut self, saved: &[Identity]) -> Result<Selection> {
        for (i, key, value) in self.key_events()? {
            let device = &self.devices[i];
            if value == 1
                && ((device.keyboard && key == KeyCode::KEY_ESC)
                    || (device.gamepad && key == KeyCode::BTN_EAST))
            {
                return Ok(Selection::Cancelled);
            }
            if let Some(confirm) = self.confirming {
                if value == 0 && confirm == (i, key) {
                    let selected = self.selected.expect("confirmation follows selection");
                    return Ok(Selection::Confirmed(
                        self.devices[selected].identity.clone(),
                    ));
                }
                continue;
            }
            if value != 1 {
                continue;
            }
            let Some(selected) = self.selected else {
                if !device.button_device {
                    continue;
                }
                if !is_unique(&self.devices, i) {
                    return Ok(Selection::Refused(format!(
                        "Can't tell {} from an identical device",
                        device.identity.name
                    )));
                }
                let mut next = saved.to_vec();
                next.push(device.identity.clone());
                if let Err(error) = validate(&next) {
                    return Ok(Selection::Refused(error.to_string()));
                }
                if !fallback(&self.devices, device, &next) {
                    return Ok(Selection::Refused(
                        "The only readable letter keyboard cannot be taken over".into(),
                    ));
                }
                self.selected = Some(i);
                return Ok(Selection::Picked(device.identity.label()));
            };
            let target = &self.devices[selected];
            if device.physical == target.physical {
                return Ok(Selection::Refused(
                    "Confirm from a different physical device".into(),
                ));
            }
            if (device.keyboard && matches!(key, KeyCode::KEY_ENTER | KeyCode::KEY_KPENTER))
                || (device.gamepad && key == KeyCode::BTN_SOUTH)
            {
                self.confirming = Some((i, key));
            }
        }
        Ok(Selection::Waiting)
    }
}

#[derive(Default)]
pub struct Owned(Vec<Device>);

impl Owned {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn contains(&self, id: &Identity) -> bool {
        self.0.iter().any(|d| *id == d.identity)
    }

    pub fn clear(&mut self) {
        self.0.clear(); // Dropping the sole owning fd gives the device back to the kernel.
    }

    pub fn remove(&mut self, id: &Identity) {
        self.0.retain(|d| d.identity != *id);
    }

    /// v7.9 ticket 41: the key presses and releases read since the last call, as (the device's
    /// place in `saved`, key code, down). Auto-repeats are skipped. A device that is gone or
    /// lost events is a transition, and everything read in that batch is dropped.
    pub fn drain(
        &mut self,
        saved: &[Identity],
        mut transition: impl FnMut() -> Result<()>,
    ) -> Result<Vec<(u8, u16, bool)>> {
        let mut gone = Vec::new();
        let mut lost = false;
        let mut keys = Vec::new();
        for (i, device) in self.0.iter_mut().enumerate() {
            let events = match device.input.read() {
                Ok(events) => events,
                Err(error) if matches!(error.raw_os_error(), Some(libc::ENODEV | libc::ENXIO)) => {
                    gone.push(i);
                    continue;
                }
                Err(error) => return Err(format!("read {}: {error}", device.identity.name).into()),
            };
            let Some(slot) = saved.iter().position(|id| *id == device.identity) else {
                continue;
            };
            for event in events {
                match (event.event_type(), event.code(), event.value()) {
                    (EventType::SYNCHRONIZATION, 3, _) => lost = true, // SYN_DROPPED
                    (EventType::KEY, code, value @ (0 | 1)) => {
                        keys.push((event.timestamp(), u8::try_from(slot)?, code, value == 1))
                    }
                    _ => {}
                }
            }
        }
        if !gone.is_empty() || lost {
            transition()?;
            for i in gone.into_iter().rev() {
                self.0.remove(i);
            }
            return Ok(Vec::new());
        }
        keys.sort_by_key(|(time, ..)| *time);
        Ok(keys
            .into_iter()
            .map(|(_, slot, code, down)| (slot, code, down))
            .collect())
    }

    /// v7.9 ticket 41: a transition drops whatever the devices queued before it.
    pub fn discard(&mut self) {
        for device in &mut self.0 {
            // A read error here is the device going away: the next `drain` reports it.
            let _ = device.input.read();
        }
    }

    pub fn sync(
        &mut self,
        saved: &[Identity],
        mut devices: Vec<Device>,
        mut transition: impl FnMut() -> Result<()>,
    ) -> Result<()> {
        let mut wanted = Vec::new();
        for id in saved {
            if connection(&devices, id, saved) == Ok(true)
                && let Some(device) = devices.iter().find(|d| d.matches(id))
            {
                wanted.push(device.node.clone());
            }
        }
        let keep = |d: &Device| {
            wanted.contains(&d.node)
                && devices.iter().any(|now| {
                    now.node == d.node && now.physical == d.physical && now.identity == d.identity
                })
        };
        if self.0.iter().any(|d| !keep(d)) {
            transition()?;
            self.0.retain(keep);
        }
        for mut device in devices.drain(..).filter(|d| wanted.contains(&d.node)) {
            if self.0.iter().any(|d| d.node == device.node) {
                continue;
            }
            let ready = |device: &mut Device| -> io::Result<bool> {
                Ok(device
                    .input
                    .read()?
                    .iter()
                    .all(|e| e.event_type() != EventType::KEY)
                    && device.input.keys_up()?)
            };
            let name = device.identity.name.clone();
            let stage = |e| format!("take over {name}: {e}");
            if !ready(&mut device).map_err(stage)? {
                continue;
            }
            transition()?;
            if !device.input.keys_up().map_err(stage)? {
                continue;
            }
            device.input.grab().map_err(stage)?;
            if ready(&mut device).map_err(stage)? {
                self.0.push(device);
            }
        }
        Ok(())
    }
}

#[cfg(any(test, feature = "fakes"))]
pub mod stand_in {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[derive(Default)]
    struct State {
        down: bool,
        events: Vec<InputEvent>,
        transitions: Vec<bool>,
        disconnected: bool,
    }

    #[derive(Clone)]
    pub struct Fixture {
        pub identity: Identity,
        group: String,
        node: String,
        keyboard: bool,
        state: Rc<RefCell<State>>,
    }

    impl Fixture {
        pub fn new(name: &str, group: &str, node: &str, keyboard: bool) -> Self {
            Self {
                identity: Identity {
                    name: name.into(),
                    bus: 3,
                    vendor: 1,
                    product: 2,
                    serial: None,
                },
                group: group.into(),
                node: node.into(),
                keyboard,
                state: Default::default(),
            }
        }

        pub fn open(&self) -> Device {
            Device {
                identity: self.identity.clone(),
                physical: self.group.clone().into(),
                node: self.node.clone().into(),
                letters: self.keyboard,
                keyboard: self.keyboard,
                gamepad: false,
                button_device: true,
                input: Box::new(Fake {
                    state: Rc::clone(&self.state),
                    grabbed: false,
                }),
            }
        }

        pub fn key(&self, key: crate::key::Key, down: bool) {
            let mut state = self.state.borrow_mut();
            state.down = down;
            state
                .events
                .push(InputEvent::new(EventType::KEY.0, key.0, i32::from(down)));
        }

        pub fn unplug(&self) {
            self.state.borrow_mut().disconnected = true;
        }

        pub fn transitions(&self) -> Vec<bool> {
            self.state.borrow().transitions.clone()
        }
    }

    struct Fake {
        state: Rc<RefCell<State>>,
        grabbed: bool,
    }

    impl Input for Fake {
        fn keys_up(&self) -> io::Result<bool> {
            Ok(!self.state.borrow().down)
        }

        fn read(&mut self) -> io::Result<Vec<InputEvent>> {
            let mut state = self.state.borrow_mut();
            if state.disconnected {
                return Err(io::Error::from_raw_os_error(libc::ENODEV));
            }
            Ok(std::mem::take(&mut state.events))
        }

        fn grab(&mut self) -> io::Result<()> {
            assert!(!self.grabbed);
            assert!(!self.state.borrow().down);
            self.grabbed = true;
            self.state.borrow_mut().transitions.push(true);
            Ok(())
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            if self.grabbed {
                self.state.borrow_mut().transitions.push(false);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{stand_in::Fixture, *};
    use crate::key::Key;

    /// v7.9 ticket 333: what VibeConsole presses never fires a picked key; a real keyboard's
    /// and a key remapper's keys do.
    #[test]
    fn only_vibeconsoles_own_keyboard_is_ignored() {
        let sys = std::env::temp_dir().join(format!("vibeconsole-own-{}", std::process::id()));
        for (event, name) in [
            ("event1", crate::keyboard::OUTPUT_NAME),
            ("event2", "keyd virtual keyboard"),
            ("event3", "Razer BlackWidow"),
        ] {
            let device = sys.join(event).join("device");
            fs::create_dir_all(&device).unwrap();
            fs::write(device.join("name"), format!("{name}\n")).unwrap();
        }
        for (node, own) in [
            ("/dev/input/event1", true),
            ("/dev/input/event2", false),
            ("/dev/input/event3", false),
            ("/dev/input/event9", false),
            ("-", false),
        ] {
            assert_eq!(own_output_in(&sys, node), own, "{node}");
        }
        fs::remove_dir_all(sys).unwrap();
    }

    /// Learning a key on your own keyboard goes on when one keyboard can't be read: that one
    /// is dropped, a key on the other still counts, and only losing every keyboard fails.
    #[test]
    fn picking_a_key_skips_a_keyboard_that_cannot_be_read() {
        let gone = Fixture::new("Unplugged keyboard", "usb1", "event1", true);
        let working = Fixture::new("Keyboard", "usb2", "event2", true);
        gone.unplug();
        let mut boards = Keyboards::new(vec![gone.open(), working.open()]).unwrap();
        working.key(Key::KEY_KP7, true);
        assert_eq!(boards.poll().unwrap(), [(Key::KEY_KP7.0, true)]);
        working.key(Key::KEY_KP7, false);
        assert_eq!(boards.poll().unwrap(), [(Key::KEY_KP7.0, false)]);
        working.unplug();
        let error = boards.poll().unwrap_err().to_string();
        assert!(error.contains("no readable keyboard left"), "{error}");
        assert!(Keyboards::new(vec![gone.open()]).is_err());
    }

    #[test]
    fn enrollment_refuses_the_same_physical_device_and_the_only_letter_keyboard() {
        let pad = Fixture::new("Numpad", "usb1", "event1", false);
        let sibling = Fixture::new("Numpad interface", "usb1", "event2", true);
        let keyboard = Fixture::new("Keyboard", "usb2", "event3", true);
        let mut setup = Enrollment::new(vec![pad.open(), sibling.open()]).unwrap();
        pad.key(Key::KEY_KP7, true);
        assert!(
            matches!(setup.poll(&[]).unwrap(), Selection::Refused(reason) if reason.contains("letter keyboard"))
        );
        let mut setup = Enrollment::new(vec![pad.open(), sibling.open(), keyboard.open()]).unwrap();
        pad.key(Key::KEY_KP7, true);
        assert!(
            matches!(setup.poll(&[]).unwrap(), Selection::Picked(name) if name.contains("Numpad"))
        );
        sibling.key(Key::KEY_ENTER, true);
        assert!(
            matches!(setup.poll(&[]).unwrap(), Selection::Refused(reason) if reason.contains("different physical"))
        );
        keyboard.key(Key::KEY_ENTER, true);
        assert!(matches!(setup.poll(&[]).unwrap(), Selection::Waiting));
        keyboard.key(Key::KEY_ENTER, false);
        assert!(matches!(setup.poll(&[]).unwrap(), Selection::Confirmed(id) if id == pad.identity));
        assert!(pad.transitions().is_empty());
    }

    /// An unrelated device unplugged mid-enrollment is dropped and enrollment goes on with the
    /// right devices; the selected device unplugged ends it with a message that says so.
    #[test]
    fn enrollment_survives_an_unrelated_device_unplugging() {
        let other = Fixture::new("Macro pad", "usb0", "event0", false);
        let pad = Fixture::new("Numpad", "usb1", "event1", false);
        let keyboard = Fixture::new("Keyboard", "usb2", "event2", true);
        let mut setup = Enrollment::new(vec![other.open(), pad.open(), keyboard.open()]).unwrap();
        pad.key(Key::KEY_KP7, true);
        assert!(
            matches!(setup.poll(&[]).unwrap(), Selection::Picked(name) if name.contains("Numpad"))
        );
        other.unplug();
        keyboard.key(Key::KEY_ENTER, true);
        assert!(matches!(setup.poll(&[]).unwrap(), Selection::Waiting));
        keyboard.key(Key::KEY_ENTER, false);
        assert!(matches!(setup.poll(&[]).unwrap(), Selection::Confirmed(id) if id == pad.identity));

        let other = Fixture::new("Macro pad", "usb0", "event0", false);
        let mut setup = Enrollment::new(vec![other.open(), pad.open(), keyboard.open()]).unwrap();
        pad.key(Key::KEY_KP7, true);
        assert!(matches!(setup.poll(&[]).unwrap(), Selection::Picked(_)));
        pad.unplug();
        let error = setup.poll(&[]).err().unwrap().to_string();
        assert!(error.contains("Numpad was unplugged"), "{error}");
    }

    #[test]
    fn duplicate_devices_without_serials_and_a_lost_fallback_are_given_back() {
        let pad = Fixture::new("Keyboard A", "usb1", "event1", true);
        let other = Fixture::new("Keyboard A", "usb2", "event2", true);
        let fallback = Fixture::new("Keyboard B", "usb3", "event3", true);
        let saved = [pad.identity.clone()];
        let mut owned = Owned::default();
        owned
            .sync(&saved, vec![pad.open(), fallback.open()], || Ok(()))
            .unwrap();
        assert_eq!(pad.transitions(), [true]);
        owned
            .sync(
                &saved,
                vec![pad.open(), other.open(), fallback.open()],
                || Ok(()),
            )
            .unwrap();
        assert_eq!(pad.transitions(), [true, false]);
        assert!(other.transitions().is_empty());
        owned
            .sync(&saved, vec![pad.open(), fallback.open()], || Ok(()))
            .unwrap();
        owned.sync(&saved, vec![pad.open()], || Ok(())).unwrap();
        assert_eq!(pad.transitions(), [true, false, true, false]);
    }
}

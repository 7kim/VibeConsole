use crate::actions::{MAX_SEQUENCE_STEPS, Step};
use crate::key::Key;
use crate::{Result, keyboard, mappings};
use evdev::{EventType, raw_stream::RawDevice}; // Linux only: gate with the port
use std::collections::HashSet;
use std::os::fd::AsRawFd;
use std::time::{Duration, Instant};

const QUIET: Duration = Duration::from_secs(2);

pub struct Typing {
    down: HashSet<(usize, Key)>,
    activity: Option<Instant>,
    steps: Vec<Step>,
    ending_on_release: Option<(usize, Key)>,
}

impl Typing {
    pub fn new(down: HashSet<(usize, Key)>, now: Instant) -> Self {
        Self {
            activity: down.is_empty().then_some(now),
            down,
            steps: Vec::new(),
            ending_on_release: None,
        }
    }

    pub fn event(
        &mut self,
        device: usize,
        code: Key,
        value: i32,
        now: Instant,
    ) -> Result<Option<Vec<Step>>> {
        let identity = (device, code);
        if let Some(ending) = self.ending_on_release {
            // Let the second Enter come up before the review can receive terminal input.
            return if identity == ending && value == 0 {
                self.finish().map(Some)
            } else {
                Ok(None)
            };
        }

        match value {
            0 if self.down.remove(&identity) => {
                if self.activity.is_some() || self.down.is_empty() {
                    self.activity = Some(now);
                }
            }
            1 if self.down.insert(identity) && self.activity.is_some() => {
                self.activity = Some(now);
                if !keyboard::modifier(code) {
                    self.press(code, identity)?;
                }
            }
            _ => {} // Ignore autorepeat and unmatched releases.
        }
        Ok(None)
    }

    fn press(&mut self, code: Key, identity: (usize, Key)) -> Result<()> {
        let mut groups = mappings::key_groups().into_iter();
        let mut keys = groups.next().unwrap().1;
        keys.retain(|name| {
            keyboard::key_code(name)
                .is_ok_and(|modifier| self.down.iter().any(|&(_, key)| key == modifier))
        });
        let name = groups
            .flat_map(|(_, keys)| keys)
            .find(|name| keyboard::key_code(name).ok() == Some(code))
            .ok_or_else(|| format!("unsupported physical key {code:?}; use Select keys"))?;
        let bare_enter = keys.is_empty() && code == Key::KEY_ENTER;
        if bare_enter && matches!(self.steps.last(), Some(Step::Keys(keys)) if keys == &["Enter"]) {
            self.steps.pop();
            self.ending_on_release = Some(identity);
            return Ok(());
        }
        // Allow a pending Enter beyond the limit so it can still become the stop gesture.
        if self.steps.len() >= MAX_SEQUENCE_STEPS + usize::from(bare_enter) {
            return Err(
                format!("a recording can hold at most {MAX_SEQUENCE_STEPS} keystrokes").into(),
            );
        }
        keys.push(name);
        self.steps.push(Step::Keys(keys));
        Ok(())
    }

    pub fn preview(&self) -> &[Step] {
        match self.steps.split_last() {
            // A bare Enter may still be the first half of the stop gesture.
            Some((Step::Keys(keys), before)) if keys == &["Enter"] => before,
            _ => &self.steps,
        }
    }

    pub fn idle(&mut self, now: Instant) -> Result<Option<Vec<Step>>> {
        if self.ending_on_release.is_none()
            && self
                .activity
                .is_some_and(|last| now.duration_since(last) >= QUIET)
        {
            return self.finish().map(Some);
        }
        Ok(None)
    }

    fn finish(&mut self) -> Result<Vec<Step>> {
        if self.steps.is_empty() {
            return Err("no keys recorded; type a key or use Select keys".into());
        }
        if self.steps.len() > MAX_SEQUENCE_STEPS {
            return Err(
                format!("a recording can hold at most {MAX_SEQUENCE_STEPS} keystrokes").into(),
            );
        }
        Ok(std::mem::take(&mut self.steps))
    }
}

fn physical_path(path: &std::path::Path) -> bool {
    !path.starts_with("/sys/devices/virtual")
}

fn has_key(bits: &str, code: Key) -> bool {
    let width = std::mem::size_of::<libc::c_ulong>() * 8;
    bits.split_whitespace()
        .rev()
        .nth(code.0 as usize / width)
        .and_then(|word| u64::from_str_radix(word, 16).ok())
        .is_some_and(|word| word & (1 << (code.0 as usize % width)) != 0)
}

fn devices() -> Result<Vec<RawDevice>> {
    let mut devices = Vec::new();
    for entry in std::fs::read_dir("/sys/class/input")? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str().filter(|name| name.starts_with("event")) else {
            continue;
        };
        let path = std::fs::canonicalize(entry.path().join("device"))?;
        // Physical Linux input paths exclude uinput, including VibeConsole and other virtual keyboards.
        if !physical_path(&path) {
            continue;
        }
        let bits = std::fs::read_to_string(path.join("capabilities/key"))?;
        if ![Key::KEY_A, Key::KEY_Z, Key::KEY_LEFTSHIFT]
            .iter()
            .all(|code| has_key(&bits, *code))
        {
            continue;
        }
        let node = format!("/dev/input/{name}");
        let device = RawDevice::open(&node).map_err(|error| format!("cannot record from physical keyboard {node}: {error}; grant input read access or use Select keys"))?;
        if device.name() == Some(crate::keyboard::OUTPUT_NAME) {
            continue;
        }
        // SAFETY: borrowed device fd; only change its nonblocking status.
        unsafe {
            let flags = libc::fcntl(device.as_raw_fd(), libc::F_GETFL);
            if flags < 0
                || libc::fcntl(device.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) < 0
            {
                return Err(std::io::Error::last_os_error().into());
            }
        }
        devices.push(device);
    }
    if devices.is_empty() {
        return Err("no readable physical keyboard found; use Select keys".into());
    }
    Ok(devices)
}
pub fn permissions() -> Result<usize> {
    Ok(devices()?.len())
}

pub struct Capture {
    devices: Vec<RawDevice>,
    typing: Typing,
    deadline: Instant,
}
impl Capture {
    pub fn open() -> Result<Self> {
        let mut devices = devices()?;
        let mut down = HashSet::new();
        for (index, device) in devices.iter_mut().enumerate() {
            // Discard pre-recording traffic before the current-key snapshot.
            loop {
                match device.fetch_events() {
                    Ok(events) => {
                        if events.count() == 0 {
                            break;
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(error) => return Err(error.into()),
                }
            }
            down.extend(
                device
                    .get_key_state()?
                    .iter()
                    .map(|key| (index, Key(key.0))),
            );
        }
        let now = Instant::now();
        Ok(Self {
            devices,
            typing: Typing::new(down, now),
            deadline: now + Duration::from_secs(60),
        })
    }
    pub fn preview(&self) -> &[Step] {
        self.typing.preview()
    }

    pub fn poll(&mut self) -> Result<Option<Vec<Step>>> {
        let now = Instant::now();
        if now >= self.deadline {
            return Err(
                "recording timed out (60 seconds); mapping unchanged; use Select keys or retry"
                    .into(),
            );
        }
        let mut pending = Vec::new();
        for (index, device) in self.devices.iter_mut().enumerate() {
            match device.fetch_events() {
                Ok(events) => pending.extend(events.map(|event| (index, event))),
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(error) => {
                    return Err(format!("physical keyboard capture ended: {error}").into());
                }
            }
        }
        // Linux evdev timestamps order a chord spanning more than one physical keyboard.
        pending.sort_by_key(|(_, event)| event.timestamp());
        for (index, event) in pending {
            if event.event_type() == EventType::SYNCHRONIZATION && event.code() == 3 {
                return Err("physical input overflowed; retry recording".into());
            }
            if event.event_type() == EventType::KEY
                && let Some(steps) =
                    self.typing
                        .event(index, Key(event.code()), event.value(), now)?
            {
                return Ok(Some(steps));
            }
        }
        self.typing.idle(now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn typing_ignores_starting_keys_and_records_a_single_enter() {
        let now = Instant::now();
        let enter = Key::KEY_ENTER;
        let mut typing = Typing::new(HashSet::from([(0, enter)]), now);
        assert!(typing.event(0, enter, 2, now).unwrap().is_none());
        assert!(typing.event(0, enter, 0, now).unwrap().is_none());
        assert!(typing.event(0, enter, 1, now).unwrap().is_none());
        assert!(typing.event(0, enter, 0, now).unwrap().is_none());
        assert_eq!(
            typing.idle(now + QUIET).unwrap().unwrap(),
            [Step::Keys(vec!["Enter".into()])]
        );
        let mut typing = Typing::new(HashSet::new(), now);
        assert!(typing.event(0, Key::KEY_VOLUMEUP, 1, now).is_err());
    }

    #[test]
    fn a_full_recording_still_accepts_the_stop_gesture() {
        let now = Instant::now();
        let mut typing = Typing::new(HashSet::new(), now);
        for _ in 0..MAX_SEQUENCE_STEPS {
            typing.event(0, Key::KEY_A, 1, now).unwrap();
            typing.event(0, Key::KEY_A, 0, now).unwrap();
        }
        for value in [1, 0, 1] {
            assert!(
                typing
                    .event(0, Key::KEY_ENTER, value, now)
                    .unwrap()
                    .is_none()
            );
        }
        let steps = typing.event(0, Key::KEY_ENTER, 0, now).unwrap().unwrap();
        assert_eq!(
            steps,
            vec![Step::Keys(vec!["A".into()]); MAX_SEQUENCE_STEPS]
        );
    }

    #[test]
    fn input_selection_excludes_virtual_devices() {
        assert!(!physical_path(std::path::Path::new(
            "/sys/devices/virtual/input/input99"
        )));
        assert!(physical_path(std::path::Path::new(
            "/sys/devices/pci0000:00/usb3/input4"
        )));
        assert!(has_key("1", Key(0)));
        assert!(!has_key("1", Key(1)));
    }
}

//! Keys and clicks typed on the Linux desktop, through uinput: the only place a `Key` becomes an
//! evdev key on its way out.
use crate::Result;
use crate::key::Key;
use evdev::{AttributeSet, EventType, InputEvent, uinput::VirtualDevice};
use std::io;
use std::time::Duration;

/// A key as evdev names it.
pub(crate) fn linux(key: Key) -> evdev::KeyCode {
    evdev::KeyCode(key.0)
}
/// What the desktop sees VibeConsole's own keyboard as.
pub(crate) const OUTPUT_NAME: &str = "VibeConsole virtual keyboard";
pub(crate) fn create_output() -> Result<VirtualDevice> {
    // Advertise a standard keyboard range so modifier-only mappings are classified as keyboards.
    let mut supported = AttributeSet::<evdev::KeyCode>::new();
    for code in 1..=Key::KEY_RIGHTMETA.0 {
        supported.insert(linux(Key(code)));
    }
    // v7.8 ticket 10: the media keys Music & Sound taps.
    for media in crate::actions::Media::ALL {
        supported.insert(linux(media.key()));
    }
    let output = VirtualDevice::builder()
        .and_then(|builder| builder.name(OUTPUT_NAME).with_keys(&supported)?.build())
        .map_err(|error| {
            // wispr-flow ticket 01: why, when it is the device that doesn't open.
            match crate::uinput::check(std::path::Path::new("/")) {
                None => format!("cannot create keyboard through /dev/uinput: {error}"),
                Some(access) => format!(
                    "cannot create keyboard through /dev/uinput: {}; fix it in 8 System › Problems, then Resume",
                    access.explain()
                ),
            }
        })?;
    Ok(output)
}
/// v7.8 ticket 11: a key the pointer sends (mouse buttons, and the wheel's scroll keys).
pub(crate) fn pointer_key(key: Key) -> bool {
    matches!(
        key,
        Key::BTN_LEFT | Key::BTN_RIGHT | Key::BTN_MIDDLE | Key::KEY_SCROLLUP | Key::KEY_SCROLLDOWN
    )
}
/// The pointer's events for a mouse key: a button follows the key; a scroll key's press is one
/// wheel step (in hi-res units too), its release nothing.
pub(crate) fn pointer_events(key: Key, down: bool) -> Vec<InputEvent> {
    use evdev::RelativeAxisCode as Rel;
    let step = match key {
        Key::KEY_SCROLLUP => 1,
        Key::KEY_SCROLLDOWN => -1,
        _ => return vec![InputEvent::new(EventType::KEY.0, key.0, i32::from(down))],
    };
    match down {
        true => vec![
            InputEvent::new(EventType::RELATIVE.0, Rel::REL_WHEEL.0, step),
            InputEvent::new(EventType::RELATIVE.0, Rel::REL_WHEEL_HI_RES.0, 120 * step),
        ],
        false => Vec::new(),
    }
}
pub(crate) fn create_pointer() -> io::Result<VirtualDevice> {
    use evdev::RelativeAxisCode as Rel;
    let buttons =
        AttributeSet::from_iter([Key::BTN_LEFT, Key::BTN_RIGHT, Key::BTN_MIDDLE].map(linux));
    let axes = AttributeSet::from_iter([
        Rel::REL_X,
        Rel::REL_Y,
        Rel::REL_WHEEL,
        Rel::REL_WHEEL_HI_RES,
    ]);
    VirtualDevice::builder()?
        .name("VibeConsole mouse buttons")
        .with_keys(&buttons)?
        .with_relative_axes(&axes)?
        .build()
}

/// VibeConsole's own keyboard on the desktop, and its mouse from the first mouse key on.
pub struct Typing {
    keyboard: VirtualDevice,
    /// v7.8 ticket 11: the mouse buttons and wheel.
    mouse: Option<VirtualDevice>,
    /// Where the desktop reads the keyboard.
    pub node: std::path::PathBuf,
}
impl Typing {
    /// Ready once the desktop can read it.
    pub fn open() -> Result<Self> {
        // v7.9 ticket 206: the virtual keyboard's errors are staged "keyboard output".
        let mut keyboard = create_output().map_err(crate::staged(crate::Stage::KeyboardOutput))?;
        let started = std::time::Instant::now();
        let node = loop {
            match keyboard.enumerate_dev_nodes_blocking() {
                Ok(mut nodes) => {
                    if let Some(path) = nodes
                        .next()
                        .transpose()
                        .map_err(crate::staged(crate::Stage::KeyboardOutput))?
                        && path.exists()
                    {
                        break path;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(crate::staged(crate::Stage::KeyboardOutput)(e)),
            }
            if started.elapsed() > Duration::from_secs(2) {
                return Err("keyboard output: keyboard registration timed out".into());
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        Ok(Self {
            keyboard,
            mouse: None,
            node,
        })
    }
    /// One key or mouse button down or up, or one step of the wheel.
    pub fn send(&mut self, key: Key, down: bool) -> io::Result<()> {
        if !pointer_key(key) {
            let event = InputEvent::new(EventType::KEY.0, key.0, i32::from(down));
            return self.keyboard.emit(&[event]);
        }
        if self.mouse.is_none() {
            self.mouse = Some(create_pointer()?);
        }
        let events = pointer_events(key, down);
        match (events.is_empty(), &mut self.mouse) {
            (false, Some(mouse)) => mouse.emit(&events),
            _ => Ok(()),
        }
    }
}

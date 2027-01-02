//! A keyboard's own lights: its lock LEDs, and where OpenRazer's driver keeps a Razer's.
use super::flow::quoted;
use super::typing::linux;
use crate::Result;
use crate::key::Key;
use crate::keyboard::Led;
use evdev::{EventType, InputEvent, LedCode};
use std::path::{Path, PathBuf};

/// OpenRazer's keyboard driver in sysfs (v7 ticket 128).
pub const RAZER: &str = "/sys/bus/hid/drivers/razerkbd";
pub(crate) fn led_name(led: evdev::LedCode) -> &'static str {
    match led {
        evdev::LedCode::LED_CAPSL => "Caps Lock",
        evdev::LedCode::LED_NUML => "Num Lock",
        _ => "Scroll Lock",
    }
}
/// v7.7 ticket 189: OpenRazer's driver for speakers, mousepads and other accessories.
pub const RAZER_ACCESSORY: &str = "/sys/bus/hid/drivers/razeraccessory";
/// The lock LEDs `chosen` (Scroll, Caps, Num) on every keyboard that can be written to, or,
/// with nothing chosen (its fourth is the M light), each keyboard's Scroll Lock, else its Caps
/// Lock; and which of the three were found. Nothing is sent yet.
pub(crate) fn lock_leds(chosen: [bool; 4]) -> (Vec<Led>, [bool; 3]) {
    let auto = chosen == [false; 4];
    let codes = [LedCode::LED_SCROLLL, LedCode::LED_CAPSL, LedCode::LED_NUML];
    let mut leds = Vec::new();
    let mut found = [false; 3];
    for (path, device) in evdev::enumerate() {
        let Some(supported) = device.supported_leds() else {
            continue;
        };
        let wanted = if auto {
            codes[..2]
                .iter()
                .find(|c| supported.contains(**c))
                .into_iter()
                .copied()
                .collect::<Vec<_>>()
        } else {
            codes
                .iter()
                .zip(chosen)
                .filter(|(c, on)| *on && supported.contains(**c))
                .map(|(c, _)| *c)
                .collect()
        };
        let typing = device
            .supported_keys()
            .is_some_and(|k| k.contains(linux(Key::KEY_A)));
        let writable = std::fs::OpenOptions::new().write(true).open(&path).is_ok();
        if wanted.is_empty() || !typing || !writable {
            continue;
        }
        for led in wanted {
            let Ok(mut device) = evdev::Device::open(&path) else {
                continue;
            };
            let was = device.get_led_state().is_ok_and(|s| s.contains(led));
            let name = device.name().unwrap_or("keyboard").to_owned();
            if let Some(i) = codes.iter().position(|c| *c == led) {
                found[i] = true;
            }
            leds.push(Led::new(
                &format!("{name}: {}", led_name(led)),
                was,
                Box::new(move |on| {
                    device.send_events(&[InputEvent::new(EventType::LED.0, led.0, i32::from(on))])
                }),
            ));
        }
    }
    (leds, found)
}

/// Where the kernel shows each keyboard's lock lights; nowhere in a test or an emulated run.
pub fn leds_dir() -> PathBuf {
    match crate::emulated().is_some() || cfg!(any(test, feature = "fakes")) {
        true => PathBuf::new(),
        false => "/sys/class/leds".into(),
    }
}
/// The xkb options that change what Shift does to a letter while Caps Lock is on: it turns the
/// lock off, or no longer gives the other case. From xkeyboard-config 2.47's rules/evdev,
/// symbols/shift, symbols/capslock and types/caps.
const SHIFT_CHANGED: [&str; 5] = [
    "caps:internal_nocancel",
    "caps:shift_nocancel",
    "caps:shiftlock",
    "shift:breaks_caps",
    "shift:both_capslock_cancel",
];
/// Whether Caps Lock is on, from every keyboard's Caps Lock light under `leds`
/// (`input<N>::capslock`, the kernel's input-leds); None: no keyboard has one. The desktop
/// holds the lock and writes it to every keyboard's light (mutter's
/// `meta_seat_impl_sync_leds_in_impl`), so lights that differ say nothing.
/// `options`: `XKB_OPTIONS`' output, None when it couldn't be read. An error, too, when it is
/// on and Shift can't be trusted to swap a letter's case.
pub fn caps_lock(leds: &Path, options: Option<&str>) -> Result<Option<bool>> {
    let options = options.filter(|o| o.contains('[')); // `@as []` when none is set
    let set = |name: &str| options.is_some_and(|o| quoted(o).any(|o| o == name));
    if set("grp_led:caps") {
        return Err("keyboard output: the Caps Lock light shows the keyboard layout; disable the grp_led:caps option and press again".into());
    }
    let mut on = None;
    for light in std::fs::read_dir(leds).into_iter().flatten().flatten() {
        let name = light.file_name().to_string_lossy().into_owned();
        if !name.starts_with("input") || !name.ends_with("::capslock") {
            continue;
        }
        let lit = std::fs::read_to_string(light.path().join("brightness"))
            .map_err(|e| format!("keyboard output: Caps Lock's light can't be read: {e}"))?
            .trim()
            != "0";
        if on.is_some_and(|on| on != lit) {
            return Err("keyboard output: Caps Lock is on or off depending on the keyboard: their lights disagree; press Caps Lock twice, then try again".into());
        }
        on = Some(lit);
    }
    on.map(|on| caps_lock_for_typing(on, options)).transpose()
}

/// Check whether Shift can compensate for a known Caps Lock state.
pub fn caps_lock_for_typing(on: bool, options: Option<&str>) -> Result<bool> {
    if !on {
        return Ok(false);
    }
    let why = match options.filter(|o| o.contains('[')) {
        Some(options) => match quoted(options).find(|option| SHIFT_CHANGED.contains(option)) {
            None => return Ok(true),
            Some(name) => format!("the xkb option {name} changes what Shift does then"),
        },
        None => "the keyboard's xkb options couldn't be read".to_owned(),
    };
    Err(format!("keyboard output: Caps Lock is on and {why}, so the case could be wrong; turn Caps Lock off and press again").into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caps_lock_is_what_every_keyboards_light_agrees_on() {
        let dir = std::env::temp_dir().join(format!("vibeconsole-caps-{}", std::process::id()));
        let light = |name: &str, text: &str| {
            std::fs::create_dir_all(dir.join(name)).unwrap();
            std::fs::write(dir.join(name).join("brightness"), text).unwrap();
        };
        assert_eq!(
            caps_lock(&dir, Some("@as []")).unwrap(),
            None,
            "no lights at all"
        );
        light("input3::numlock", "1\n");
        light("asus::capslock", "1\n"); // not a keyboard's lock light
        assert_eq!(
            caps_lock(&dir, Some("@as []")).unwrap(),
            None,
            "no Caps Lock light"
        );
        light("input3::capslock", "0\n");
        assert_eq!(caps_lock(&dir, Some("@as []")).unwrap(), Some(false));
        light("input12::capslock", "1\n");
        let error = caps_lock(&dir, Some("@as []")).unwrap_err().to_string();
        assert!(error.contains("disagree"), "{error}");
        light("input3::capslock", "1\n");
        assert_eq!(caps_lock(&dir, Some("@as []")).unwrap(), Some(true));
        std::fs::remove_file(dir.join("input3::capslock/brightness")).unwrap();
        assert!(
            caps_lock(&dir, Some("@as []")).is_err(),
            "a light that can't be read"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The options of xkeyboard-config 2.47 that change what Shift does while Caps Lock is on,
    /// found by typing every layout's characters with each option through libxkbcommon.
    #[test]
    fn options_that_change_shift_under_caps_lock_refuse_only_while_it_is_on() {
        let dir = std::env::temp_dir().join(format!("vibeconsole-xkb-{}", std::process::id()));
        let light = dir.join("input3::capslock");
        std::fs::create_dir_all(&light).unwrap();
        let set = |on: &str| std::fs::write(light.join("brightness"), on).unwrap();
        for option in [
            "caps:internal_nocancel",
            "caps:shift_nocancel",
            "caps:shiftlock",
            "shift:breaks_caps",
            "shift:both_capslock_cancel",
        ] {
            let options = format!("['compose:ralt', '{option}']");
            set("1\n");
            let error = caps_lock(&dir, Some(&options)).unwrap_err().to_string();
            assert!(error.contains(option), "{error}");
            assert!(
                error.contains("turn Caps Lock off and press again"),
                "{error}"
            );
            set("0\n");
            assert_eq!(caps_lock(&dir, Some(&options)).unwrap(), Some(false));
        }
        // Unread options: only an unlit Caps Lock is sure.
        assert_eq!(caps_lock(&dir, None).unwrap(), Some(false));
        set("1\n");
        let error = caps_lock(&dir, None).unwrap_err().to_string();
        assert!(error.contains("turn Caps Lock off"), "{error}");
        // These leave Shift alone.
        for options in ["@as []", "['shift:both_capslock', 'caps:internal']"] {
            assert_eq!(caps_lock(&dir, Some(options)).unwrap(), Some(true));
        }
        // The light shows the layout then, never the lock.
        for on in ["0\n", "1\n"] {
            set(on);
            let error = caps_lock(&dir, Some("['grp_led:caps']"))
                .unwrap_err()
                .to_string();
            assert!(error.contains("shows the keyboard layout"), "{error}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}

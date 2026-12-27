//! A keyboard's own lights: its lock LEDs, and where OpenRazer's driver keeps a Razer's.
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
/// Whether Caps Lock is on, from every keyboard's Caps Lock light under `leds`
/// (`input<N>::capslock`, the kernel's input-leds); None: no keyboard has one. The desktop
/// holds the lock and writes it to every keyboard's light (mutter's
/// `meta_seat_impl_sync_leds_in_impl`), so lights that differ say nothing.
pub fn caps_lock(leds: &Path) -> Result<Option<bool>> {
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
    Ok(on)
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
        assert_eq!(caps_lock(&dir).unwrap(), None, "no lights at all");
        light("input3::numlock", "1\n");
        light("asus::capslock", "1\n"); // not a keyboard's lock light
        assert_eq!(caps_lock(&dir).unwrap(), None, "no Caps Lock light");
        light("input3::capslock", "0\n");
        assert_eq!(caps_lock(&dir).unwrap(), Some(false));
        light("input12::capslock", "1\n");
        let error = caps_lock(&dir).unwrap_err().to_string();
        assert!(error.contains("disagree"), "{error}");
        light("input3::capslock", "1\n");
        assert_eq!(caps_lock(&dir).unwrap(), Some(true));
        std::fs::remove_file(dir.join("input3::capslock/brightness")).unwrap();
        assert!(caps_lock(&dir).is_err(), "a light that can't be read");
        std::fs::remove_dir_all(dir).unwrap();
    }
}

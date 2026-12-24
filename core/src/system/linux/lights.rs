//! A keyboard's own lights: its lock LEDs, and where OpenRazer's driver keeps a Razer's.
use super::typing::linux;
use crate::key::Key;
use crate::keyboard::Led;
use evdev::{EventType, InputEvent, LedCode};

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

//! The virtual controller's side: GIP input as Linux gamepad events, and Linux rumble as GIP
//! motors. The codes and ranges are what xone's own device showed on 22 Dec 2026
//! (/proc/bus/input/devices and EVIOCGABS on a Series X|S), so games and Steam map it the same.

use crate::gip::{Button, Input, Rumble};
use evdev::{AbsInfo, AbsoluteAxisCode as Abs, EventType, InputEvent, KeyCode as Key};

/// The buttons in GIP's bit order, each as the key xone's device sends.
const KEYS: [(Button, Key); 10] = [
    (Button::A, Key::BTN_SOUTH),
    (Button::B, Key::BTN_EAST),
    (Button::X, Key::BTN_NORTH),
    (Button::Y, Key::BTN_WEST),
    (Button::LeftBumper, Key::BTN_TL),
    (Button::RightBumper, Key::BTN_TR),
    (Button::View, Key::BTN_SELECT),
    (Button::Menu, Key::BTN_START),
    (Button::LeftStick, Key::BTN_THUMBL),
    (Button::RightStick, Key::BTN_THUMBR),
];

/// Every key the virtual controller can send: the buttons, Guide and Share.
pub fn keys() -> impl Iterator<Item = Key> {
    KEYS.iter()
        .map(|(_, key)| *key)
        .chain([Key::BTN_MODE, Key::KEY_RECORD])
}

/// Each axis with the range, fuzz and flat xone's device reports.
pub fn axes() -> [(Abs, AbsInfo); 8] {
    let stick = AbsInfo::new(0, -32768, 32767, 16, 128, 0);
    let trigger = AbsInfo::new(0, 0, 1023, 0, 0, 0);
    let hat = AbsInfo::new(0, -1, 1, 0, 0, 0);
    [
        (Abs::ABS_X, stick),
        (Abs::ABS_Y, stick),
        (Abs::ABS_RX, stick),
        (Abs::ABS_RY, stick),
        (Abs::ABS_Z, trigger),
        (Abs::ABS_RZ, trigger),
        (Abs::ABS_HAT0X, hat),
        (Abs::ABS_HAT0Y, hat),
    ]
}

/// One report as one frame: the whole state, then a sync. The kernel drops values that didn't
/// change, so only the changes reach a game.
pub fn events(input: &Input) -> Vec<InputEvent> {
    let key = |key: Key, down: bool| InputEvent::new(EventType::KEY.0, key.0, i32::from(down));
    let abs = |axis: Abs, value: i32| InputEvent::new(EventType::ABSOLUTE.0, axis.0, value);
    let hat = |minus: Button, plus: Button| {
        i32::from(input.pressed(plus)) - i32::from(input.pressed(minus))
    };
    // GIP's Y is up-positive, Linux's down-positive; `!` flips it with no overflow at -32768.
    let (lx, ly) = input.left_stick;
    let (rx, ry) = input.right_stick;
    let mut events = KEYS
        .iter()
        .map(|(button, k)| key(*k, input.pressed(*button)))
        .collect::<Vec<_>>();
    events.extend(input.share.map(|down| key(Key::KEY_RECORD, down)));
    events.extend([
        abs(Abs::ABS_X, lx.into()),
        abs(Abs::ABS_Y, (!ly).into()),
        abs(Abs::ABS_RX, rx.into()),
        abs(Abs::ABS_RY, (!ry).into()),
        abs(Abs::ABS_Z, input.left_trigger.into()),
        abs(Abs::ABS_RZ, input.right_trigger.into()),
        abs(Abs::ABS_HAT0X, hat(Button::DpadLeft, Button::DpadRight)),
        abs(Abs::ABS_HAT0Y, hat(Button::DpadUp, Button::DpadDown)),
        InputEvent::new(EventType::SYNCHRONIZATION.0, 0, 0),
    ]);
    events
}

/// The Guide button, which GIP sends as its own message.
pub fn guide(pressed: bool) -> InputEvent {
    InputEvent::new(EventType::KEY.0, Key::BTN_MODE.0, i32::from(pressed))
}

/// A Linux rumble (strong = left motor, weak = right) as GIP's motors, playing until it is
/// stopped. Silence stops every motor.
pub fn rumble(strong: u16, weak: u16) -> Rumble {
    if (strong, weak) == (0, 0) {
        return Rumble::default();
    }
    let percent = |m: u16| (u32::from(m) * 100 / 0xFFFF) as u8;
    rumble_until_stopped(Rumble {
        left: percent(strong),
        right: percent(weak),
        ..Rumble::default()
    })
}

/// The longest duration, repeated as often as GIP allows.
pub fn rumble_until_stopped(rumble: Rumble) -> Rumble {
    Rumble {
        duration: 0xFF,
        repeat: 0xFF,
        ..rumble
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gip::{Input, Rumble};
    use evdev::{AbsoluteAxisCode as Abs, EventType, KeyCode as Key};

    fn value(events: &[InputEvent], kind: EventType, code: u16) -> i32 {
        let found = events
            .iter()
            .filter(|e| e.event_type() == kind && e.code() == code);
        found
            .map(|e| e.value())
            .next_back()
            .unwrap_or_else(|| panic!("no {kind:?} {code}"))
    }

    #[test]
    fn every_button_is_the_key_xone_gives_it() {
        let all = [
            (0x0010, Key::BTN_SOUTH),
            (0x0020, Key::BTN_EAST),
            (0x0040, Key::BTN_NORTH),
            (0x0080, Key::BTN_WEST),
            (0x1000, Key::BTN_TL),
            (0x2000, Key::BTN_TR),
            (0x0008, Key::BTN_SELECT),
            (0x0004, Key::BTN_START),
            (0x4000, Key::BTN_THUMBL),
            (0x8000, Key::BTN_THUMBR),
        ];
        for (bit, key) in all {
            let pressed = events(&Input {
                buttons: bit,
                share: Some(false),
                ..Input::default()
            });
            for (_, other) in all {
                assert_eq!(
                    value(&pressed, EventType::KEY, other.0),
                    i32::from(other == key)
                );
            }
            assert_eq!(value(&pressed, EventType::KEY, Key::KEY_RECORD.0), 0);
        }
        let share = events(&Input {
            share: Some(true),
            ..Input::default()
        });
        assert_eq!(value(&share, EventType::KEY, Key::KEY_RECORD.0), 1, "Share");
        let no_share_byte = events(&Input::default());
        assert!(
            !no_share_byte
                .iter()
                .any(|e| e.code() == Key::KEY_RECORD.0 && e.event_type() == EventType::KEY)
        );
        assert_eq!(guide(true).code(), Key::BTN_MODE.0);
        assert_eq!((guide(true).value(), guide(false).value()), (1, 0));
    }

    #[test]
    fn sticks_triggers_and_dpad_use_xones_axes_and_ranges() {
        let input = Input {
            buttons: 0x0100 | 0x0400, // up and left
            left_trigger: 1023,
            right_trigger: 7,
            left_stick: (-32768, 32767),
            right_stick: (32767, -32768),
            share: None,
        };
        let e = events(&input);
        let abs = |code: Abs| value(&e, EventType::ABSOLUTE, code.0);
        // GIP's Y is up-positive; Linux's is down-positive.
        assert_eq!((abs(Abs::ABS_X), abs(Abs::ABS_Y)), (-32768, -32768));
        assert_eq!((abs(Abs::ABS_RX), abs(Abs::ABS_RY)), (32767, 32767));
        assert_eq!((abs(Abs::ABS_Z), abs(Abs::ABS_RZ)), (1023, 7));
        assert_eq!((abs(Abs::ABS_HAT0X), abs(Abs::ABS_HAT0Y)), (-1, -1));
        let down_right = events(&Input {
            buttons: 0x0200 | 0x0800,
            ..Input::default()
        });
        let hat = |code: Abs| value(&down_right, EventType::ABSOLUTE, code.0);
        assert_eq!((hat(Abs::ABS_HAT0X), hat(Abs::ABS_HAT0Y)), (1, 1));
        assert_eq!(
            e.last().unwrap().event_type(),
            EventType::SYNCHRONIZATION,
            "one frame per report"
        );
        for (code, info) in axes() {
            let (min, max) = (info.minimum(), info.maximum());
            assert!(
                min <= abs(code) && abs(code) <= max,
                "{code:?} in {min}..={max}"
            );
        }
    }

    #[test]
    fn linux_rumble_becomes_both_motors_until_stopped() {
        let full = rumble(u16::MAX, 0x8000);
        assert_eq!(
            (full.left, full.right, full.left_trigger, full.right_trigger),
            (100, 50, 0, 0)
        );
        assert_eq!(
            (full.duration, full.repeat),
            (0xFF, 0xFF),
            "runs until the stop"
        );
        assert_eq!(
            rumble(0, 0),
            Rumble::default(),
            "nothing to play stops every motor"
        );
    }
}

//! Xbox controllers over USB through gilrs (v7 ticket 07). Buttons become `Control`s with
//! `Message::Button`, so the keyboard state machine, transitions and /configure treat them
//! like pads. Their mappings live in `Context::Xbox`, active alongside any MIDI context.
use crate::mappings::{Context, Mapping};
use crate::{Control, Event, ReleaseType};
use std::collections::HashSet;

/// Every mappable button, in id order. gilrs calls the bumpers `LeftTrigger`/`RightTrigger`
/// and the triggers `LeftTrigger2`/`RightTrigger2`; `Mode` is the Xbox button.
/// Share isn't here: gilrs 0.11 has no name for it; it is [`SHARE`], read through evdev.
pub const BUTTONS: [(gilrs::Button, &str); 17] = [
    (gilrs::Button::South, "A"),
    (gilrs::Button::East, "B"),
    (gilrs::Button::West, "X"),
    (gilrs::Button::North, "Y"),
    (gilrs::Button::LeftTrigger, "LB"),
    (gilrs::Button::RightTrigger, "RB"),
    (gilrs::Button::LeftTrigger2, "LT"),
    (gilrs::Button::RightTrigger2, "RT"),
    (gilrs::Button::Select, "View"),
    (gilrs::Button::Start, "Menu"),
    (gilrs::Button::Mode, "Xbox"),
    (gilrs::Button::LeftThumb, "Left stick press"),
    (gilrs::Button::RightThumb, "Right stick press"),
    (gilrs::Button::DPadUp, "D-pad up"),
    (gilrs::Button::DPadDown, "D-pad down"),
    (gilrs::Button::DPadLeft, "D-pad left"),
    (gilrs::Button::DPadRight, "D-pad right"),
];

/// Stick directions (v7 ticket 08) follow the buttons: left up/down/left/right, then
/// right up/down/left/right.
pub const STICK_BASE: u8 = 17;
const STICKS: [&str; 8] = [
    "Left stick up",
    "Left stick down",
    "Left stick left",
    "Left stick right",
    "Right stick up",
    "Right stick down",
    "Right stick left",
    "Right stick right",
];
/// v7 ticket 75: a stick in angle mode fires one control per range: the left stick's from
/// here, the right stick's [`MAX_RANGES`] later.
pub const ANGLE_BASE: u8 = STICK_BASE + 8;
const MAX_RANGES: u8 = crate::mappings::MAX_RANGES as u8;
/// v7 ticket 76: stick gestures in angle mode follow the ranges. Each stick has the six
/// turns, then a flick into each range, then a hold in each range.
pub const GESTURE_BASE: u8 = ANGLE_BASE + 2 * MAX_RANGES;
/// The turns, in id order: degrees, clockwise, name.
pub const TURNS: [(u16, bool, &str); 6] = [
    (90, true, "quarter turn clockwise"),
    (90, false, "quarter turn counterclockwise"),
    (180, true, "half circle clockwise"),
    (180, false, "half circle counterclockwise"),
    (360, true, "full circle clockwise"),
    (360, false, "full circle counterclockwise"),
];
const PER_STICK: u8 = TURNS.len() as u8 + 2 * MAX_RANGES;
/// v7.9 ticket 18: Share, after every older control so saved ids keep their meaning. gilrs
/// doesn't name it; it is read from the controller's own input device ([`ShareKeys`]).
pub const SHARE: u8 = GESTURE_BASE + 2 * PER_STICK;
/// Every control an Xbox controller has: buttons, stick directions, angle ranges, gestures,
/// Share.
pub const CONTROLS: usize = SHARE as usize + 1;

/// A stick gesture (v7 ticket 76), each its own control.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Gesture {
    /// One of [`TURNS`], from any start.
    Turn(usize),
    /// A quick push into a range and straight back.
    Flick(usize),
    /// Resting in a range for [`HOLD_MS`].
    Hold(usize),
}
impl Gesture {
    pub fn control(self, side: usize) -> Control {
        let at = match self {
            Self::Turn(t) => t as u8,
            Self::Flick(r) => TURNS.len() as u8 + r as u8,
            Self::Hold(r) => TURNS.len() as u8 + MAX_RANGES + r as u8,
        };
        Control::button(GESTURE_BASE + side as u8 * PER_STICK + at)
    }
    /// The stick and gesture a control id stands for.
    pub fn of(id: u8) -> Option<(usize, Self)> {
        let at = id.checked_sub(GESTURE_BASE)?;
        if at >= 2 * PER_STICK {
            return None;
        }
        let (side, at) = (usize::from(at / PER_STICK), at % PER_STICK);
        let turns = TURNS.len() as u8;
        Some((
            side,
            if at < turns {
                Self::Turn(usize::from(at))
            } else if at < turns + MAX_RANGES {
                Self::Flick(usize::from(at - turns))
            } else {
                Self::Hold(usize::from(at - turns - MAX_RANGES))
            },
        ))
    }
    fn name(self) -> String {
        match self {
            Self::Turn(t) => TURNS[t].2.into(),
            Self::Flick(r) => format!("flick into range {}", r + 1),
            Self::Hold(r) => format!("hold in range {}", r + 1),
        }
    }
}

pub fn control(button: gilrs::Button) -> Option<Control> {
    let id = BUTTONS.iter().position(|(b, _)| *b == button)?;
    Some(Control::button(u8::try_from(id).ok()?))
}
pub fn trigger_side(control: Control) -> Option<usize> {
    (control.message == crate::Message::Button && matches!(control.id, 6 | 7))
        .then(|| usize::from(control.id - 6))
}
/// v7.9 ticket 27: a button's press kinds. The tap is the button itself; its hold and its
/// double-tap are the same button with direction 2 and 3 (as a trigger's hard press is 1),
/// so each is a control of its own: saved, listed and looked up like any other.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Press {
    Tap,
    Hold,
    Double,
}
impl Press {
    fn direction(self) -> i8 {
        match self {
            Self::Tap => 0,
            Self::Hold => 2,
            Self::Double => 3,
        }
    }
}
/// v7.9 ticket 27: a button that takes a hold and a double-tap. Not the triggers (their second
/// action is the hard press) or View and Menu (held, they pick programs; they fire on
/// release). Ticket 31: Share and the Xbox button do (its lock hold until a hold is mapped). Layer buttons are refused with the config.
/// Ticket 28: an Akai pad or piano key (a note) too. Ticket 272: a sustain pedal, a CC whose
/// press is direction 1. A knob's or joystick's CC press is too, but only a pedal may save a
/// hold or double-tap (`Mapping::validate`, `presses_fit`), so theirs pass through unchanged.
pub fn takes_presses(button: Control) -> bool {
    use gilrs::Button::*;
    match button.message {
        crate::Message::Note => return button.direction == 0,
        crate::Message::Cc => return button.direction == 1,
        // v7.9 ticket 41: a button-device key.
        crate::Message::Key(_) => return button.direction == 0 && button.id == 0,
        _ => {}
    }
    button.message == crate::Message::Button
        && button.direction == 0
        && (button.id == SHARE
            || BUTTONS
                .get(usize::from(button.id))
                .is_some_and(|(b, _)| !matches!(b, LeftTrigger2 | RightTrigger2 | Select | Start)))
}
/// The press kind of a button's hold or double-tap control; None for anything else.
pub fn press_of(control: Control) -> Option<Press> {
    let press = match control.direction {
        2 => Press::Hold,
        3 => Press::Double,
        _ => return None,
    };
    takes_presses(with_press(control, Press::Tap)).then_some(press)
}
/// `button`'s control for `press` (ticket 272: a pedal's tap is direction 1, its press).
pub fn with_press(button: Control, press: Press) -> Control {
    let direction = match (press, button.message) {
        (Press::Tap, crate::Message::Cc) => 1,
        _ => press.direction(),
    };
    Control {
        direction,
        ..button
    }
}
/// Digital Xbox buttons that may form a combo. View and Menu have their own combo,
/// Xbox has its own gestures, and triggers decide between normal and hard pulls.
pub fn takes_combo(button: Control) -> bool {
    match button.message {
        // v7.9 ticket 41: any button-device key, paired with a key on the same device.
        crate::Message::Key(_) => button.direction == 0 && button.id == 0,
        _ => {
            button.message == crate::Message::Button
                && button.channel == 1
                && button.direction == 0
                && matches!(button.id, 0..=5 | 11..=16 | SHARE)
        }
    }
}

// A combo is a button mapping with the lower id in `id` and the other in
// `direction` starting at 4. Share uses the slot after the last digital button.
const COMBO_DIRECTION: i8 = 4;
pub fn button_combo(a: Control, b: Control) -> Option<Control> {
    if !takes_combo(a) || !takes_combo(b) || a == b {
        return None;
    }
    // v7.9 ticket 41: keys keep the lower code and put the higher one in `id` (its low byte)
    // and `direction` (4 plus its high byte).
    if let (crate::Message::Key(x), crate::Message::Key(y)) = (a.message, b.message) {
        if a.channel != b.channel {
            return None;
        }
        let [low, high] = (x.max(y)).to_le_bytes();
        return Some(Control {
            id: low,
            direction: COMBO_DIRECTION + i8::try_from(high).ok()?,
            message: crate::Message::Key(x.min(y)),
            channel: a.channel,
        });
    }
    if a.message != b.message {
        return None;
    }
    let (first, second) = if a < b { (a, b) } else { (b, a) };
    let slot = if second.id == SHARE {
        STICK_BASE
    } else {
        second.id
    };
    Some(Control {
        direction: COMBO_DIRECTION + i8::try_from(slot).ok()?,
        ..first
    })
}

pub fn combo_buttons(combo: Control) -> Option<[Control; 2]> {
    let slot = u8::try_from(combo.direction.checked_sub(COMBO_DIRECTION)?).ok()?;
    if let crate::Message::Key(low) = combo.message {
        let high = u16::from_le_bytes([combo.id, slot]);
        let device = combo.channel.checked_sub(1)?;
        let keys = [Control::key(device, low), Control::key(device, high)];
        return ((1..=crate::button_devices::KEY_MAX).contains(&high)
            && button_combo(keys[0], keys[1]) == Some(combo))
        .then_some(keys);
    }
    if slot > STICK_BASE {
        return None;
    }
    let first = Control::button(combo.id);
    let second = Control::button(if slot == STICK_BASE { SHARE } else { slot });
    (button_combo(first, second) == Some(combo)).then_some([first, second])
}

type TimedEvent = (Event, std::time::Instant);

struct ComboWait {
    since: std::time::Instant,
    released: Option<TimedEvent>,
}
impl ComboWait {
    fn into_events(self, button: Control) -> impl Iterator<Item = TimedEvent> {
        std::iter::once((Event::Press(button), self.since)).chain(self.released)
    }
}

/// The time a session decides button gestures by: the system clocks, or in tests a stopped
/// clock that moves only when the test moves it, so a slow test machine can't stretch a tap
/// into a hold. Clones share the same time.
#[derive(Clone, Debug, Default)]
pub struct Clock(Option<std::sync::Arc<Stopped>>);
#[derive(Debug)]
struct Stopped {
    instant: std::time::Instant,
    wall: std::time::SystemTime,
    ms: std::sync::atomic::AtomicU64,
}
impl Clock {
    pub fn now(&self) -> std::time::Instant {
        match &self.0 {
            None => std::time::Instant::now(),
            Some(stopped) => stopped.instant + stopped.moved(),
        }
    }
    /// The wall time that goes with [`Clock::now`], as a controller report carries it.
    pub fn wall(&self) -> std::time::SystemTime {
        match &self.0 {
            None => std::time::SystemTime::now(),
            Some(stopped) => stopped.wall + stopped.moved(),
        }
    }
    /// v9 ticket 04: waits `by`; a stopped clock moves on by it instead, so a test runs the
    /// login service's real 5 s / 60 s Flow retry at once.
    pub fn sleep(&self, by: std::time::Duration) {
        match &self.0 {
            None => std::thread::sleep(by),
            Some(stopped) => {
                let ms = u64::try_from(by.as_millis()).unwrap_or(u64::MAX);
                stopped
                    .ms
                    .fetch_add(ms, std::sync::atomic::Ordering::Relaxed);
            }
        }
    }
    /// A clock stopped at the current time.
    #[cfg(any(test, feature = "fakes"))]
    pub fn stopped() -> Self {
        Self(Some(std::sync::Arc::new(Stopped {
            instant: std::time::Instant::now(),
            wall: std::time::SystemTime::now(),
            ms: Default::default(),
        })))
    }
    /// Moves a stopped clock (and its clones) on by `by`.
    #[cfg(any(test, feature = "fakes"))]
    pub fn advance(&self, by: std::time::Duration) {
        let stopped = self.0.as_ref().expect("a stopped clock");
        let ms = u64::try_from(by.as_millis()).expect("a test's time");
        stopped
            .ms
            .fetch_add(ms, std::sync::atomic::Ordering::Relaxed);
    }
}
impl Stopped {
    fn moved(&self) -> std::time::Duration {
        std::time::Duration::from_millis(self.ms.load(std::sync::atomic::Ordering::Relaxed))
    }
}

/// Recognizes two physical presses before their individual gesture decisions. After
/// recognition either release ends the combo, and both individual releases are swallowed.
#[derive(Default)]
pub struct ButtonCombos {
    waiting: std::collections::BTreeMap<Control, ComboWait>,
    matched: std::collections::BTreeMap<Control, Control>,
    cleared_at: Option<std::time::Instant>,
}
impl ButtonCombos {
    pub fn event(
        &mut self,
        event: Event,
        now: std::time::Instant,
        ms: u16,
        pairs: &[Control],
    ) -> Vec<TimedEvent> {
        let window = std::time::Duration::from_millis(ms.into());
        match event {
            Event::Press(button) if takes_combo(button) => {
                if self.matched.contains_key(&button) {
                    return Vec::new();
                }
                let mut events = self
                    .waiting
                    .remove(&button)
                    .into_iter()
                    .flat_map(|wait| wait.into_events(button))
                    .collect::<Vec<_>>();
                let assigned = pairs.iter().any(|&pair| {
                    combo_buttons(pair).is_some_and(|buttons| buttons.contains(&button))
                });
                if assigned && self.cleared_at.is_some_and(|cleared| now < cleared) {
                    return events;
                }
                let partner = self
                    .waiting
                    .iter()
                    .filter_map(|(&other, wait)| {
                        if wait.released.is_some() || now.duration_since(wait.since) > window {
                            return None;
                        }
                        let combo = button_combo(button, other)?;
                        pairs.contains(&combo).then_some((wait.since, other, combo))
                    })
                    .min();
                if let Some((_, other, combo)) = partner {
                    self.waiting.remove(&other);
                    self.matched.insert(button, combo);
                    self.matched.insert(other, combo);
                    events.push((Event::Press(combo), now));
                } else if assigned {
                    self.waiting.insert(
                        button,
                        ComboWait {
                            since: now,
                            released: None,
                        },
                    );
                } else {
                    events.push((event, now));
                }
                events
            }
            Event::Release(button, _) | Event::UnmatchedRelease(button) => {
                if let Some(combo) = self.matched.remove(&button) {
                    if self.matched.values().any(|&held| held == combo) {
                        return vec![(Event::Release(combo, ReleaseType::ButtonUp), now)];
                    }
                    return Vec::new();
                }
                if let Some(wait) = self.waiting.get_mut(&button) {
                    // Never before its press, whose time is when it was read if its stamp was
                    // wrong: `tick` puts them in order of time.
                    let at = now.max(wait.since);
                    wait.released.get_or_insert((event, at));
                    return Vec::new();
                }
                vec![(event, now)]
            }
            Event::DuplicatePress(button)
                if self.waiting.contains_key(&button) || self.matched.contains_key(&button) =>
            {
                Vec::new()
            }
            _ => vec![(event, now)],
        }
    }

    pub fn tick(&mut self, now: std::time::Instant, ms: u16) -> Vec<TimedEvent> {
        let mut events = Vec::new();
        for (button, wait) in std::mem::take(&mut self.waiting) {
            if now.duration_since(wait.since) >= std::time::Duration::from_millis(ms.into()) {
                events.extend(wait.into_events(button));
            } else {
                self.waiting.insert(button, wait);
            }
        }
        events.sort_by_key(|(_, at)| *at);
        events
    }

    pub fn cancel(&mut self) {
        self.cancel_at(std::time::Instant::now());
    }

    /// [`ButtonCombos::cancel`] at the session's time `now`.
    pub fn cancel_at(&mut self, now: std::time::Instant) {
        self.waiting.clear();
        self.matched.clear();
        self.cleared_at = Some(now);
    }

    pub fn deciding(&self, button: Control) -> bool {
        self.waiting.contains_key(&button)
    }

    pub fn cleared_at(&self) -> Option<std::time::Instant> {
        self.cleared_at
    }
}

/// v7.9 ticket 27: where a button with a hold or double-tap mapped is in deciding.
#[derive(Clone, Copy, Debug)]
enum Deciding {
    /// Down since, waiting: the hold fires at the hold time; with a double-tap mapped, letting
    /// go waits for a second press.
    /// `tap`: what its tap fires (ticket 28: a pad's hard press, hit hard).
    Down {
        since: std::time::Instant,
        hold: bool,
        double: bool,
        tap: Control,
    },
    /// Let go, waiting for a second press until the double-tap time.
    Up {
        at: std::time::Instant,
        tap: Control,
    },
    /// Its hold or double-tap control is down; the button's release lets it go.
    Fired(Control),
    /// A transition cut it: its release does nothing.
    Inert,
}
/// v7.9 ticket 27: tap, hold and double-tap on one button. A button with only a tap fires on
/// the press, as always. One with a hold or double-tap decides after the press (the press-rule
/// exception agreed on 15 Nov 2026): held to the hold time, its hold control goes down (up on
/// release); let go sooner, its tap (press and release), or with a double-tap mapped, a second
/// press within the double-tap time is its double-tap control (up on that release), and none
/// is the tap. A transition drops what is deciding; nothing replays.
#[derive(Default)]
pub struct Taps {
    buttons: std::collections::BTreeMap<Control, Deciding>,
}
impl Taps {
    /// The events `event` stands for now. `mapped(button)`: whether its (hold, double-tap) is
    /// mapped where it was pressed; asked on a fresh press only.
    pub fn event(
        &mut self,
        event: &Event,
        now: std::time::Instant,
        mapped: impl FnOnce(Control) -> (bool, bool),
    ) -> Vec<Event> {
        let up = |c| Event::Release(c, ReleaseType::ButtonUp);
        match event {
            Event::Press(tap) if takes_presses(decides_as(*tap)) => {
                let c = decides_as(*tap);
                match self.buttons.get(&c) {
                    Some(Deciding::Up { .. }) => {
                        let double = with_press(c, Press::Double);
                        self.buttons.insert(c, Deciding::Fired(double));
                        vec![Event::Press(double)]
                    }
                    Some(_) => Vec::new(),
                    None => match mapped(c) {
                        (false, false) => vec![event.clone()],
                        (hold, double) => {
                            let (since, tap) = (now, *tap);
                            let down = Deciding::Down {
                                since,
                                hold,
                                double,
                                tap,
                            };
                            self.buttons.insert(c, down);
                            Vec::new()
                        }
                    },
                }
            }
            Event::Release(c, _) | Event::UnmatchedRelease(c)
                if self.buttons.contains_key(&decides_as(*c)) =>
            {
                let c = decides_as(*c);
                match self.buttons.remove(&c) {
                    Some(Deciding::Down {
                        double: true, tap, ..
                    }) => {
                        self.buttons.insert(c, Deciding::Up { at: now, tap });
                        Vec::new()
                    }
                    Some(Deciding::Down { tap, .. }) => vec![Event::Press(tap), up(tap)],
                    Some(Deciding::Fired(fired)) => vec![up(fired)],
                    _ => Vec::new(),
                }
            }
            Event::DuplicatePress(c) if self.buttons.contains_key(&decides_as(*c)) => Vec::new(),
            _ => vec![event.clone()],
        }
    }
    /// What the times decided by `now`: holds that went down, double-tap waits that ended (taps).
    pub fn tick(
        &mut self,
        now: std::time::Instant,
        hold_ms: u16,
        double_ms: u16,
        defer: impl Fn(Control) -> bool,
    ) -> Vec<Event> {
        let after = |at: std::time::Instant, ms: u16| {
            now.duration_since(at) >= std::time::Duration::from_millis(ms.into())
        };
        let mut events = Vec::new();
        self.buttons.retain(|c, deciding| match *deciding {
            _ if defer(*c) => true,
            Deciding::Down {
                since, hold: true, ..
            } if after(since, hold_ms) => {
                let hold = with_press(*c, Press::Hold);
                *deciding = Deciding::Fired(hold);
                events.push(Event::Press(hold));
                true
            }
            Deciding::Up { at, tap } if after(at, double_ms) => {
                events.push(Event::Press(tap));
                events.push(Event::Release(tap, ReleaseType::ButtonUp));
                false
            }
            _ => true,
        });
        events
    }

    /// v7.9 ticket 31: `button` did something else (the Xbox button's lock or cycle): what is
    /// still deciding fires nothing. A hold or double-tap already down is let go on release.
    pub fn cut(&mut self, button: Control) {
        if let Some(deciding) = self.buttons.get_mut(&button)
            && !matches!(deciding, Deciding::Fired(_))
        {
            *deciding = Deciding::Inert;
        }
    }
    /// A transition: a button still down does nothing more until let go; a double-tap wait
    /// ends with nothing fired.
    pub fn cancel(&mut self) {
        self.buttons
            .retain(|_, d| !matches!(d, Deciding::Up { .. }));
        for deciding in self.buttons.values_mut() {
            *deciding = Deciding::Inert;
        }
    }
}
/// v7.9 ticket 28: the control a press decides its hold and double-tap on: a pad's hard press
/// is the pad's (they ignore how hard it was); only its tap stays the hard press.
pub fn decides_as(control: Control) -> Control {
    match control.message == crate::Message::Note && control.direction == 1 {
        true => Control {
            direction: 0,
            ..control
        },
        false => control,
    }
}
pub fn is_hard_trigger(control: Control) -> bool {
    control.direction == 1 && trigger_side(control).is_some()
}
pub fn button_name(id: u8) -> String {
    if id == SHARE {
        return "Share".into();
    }
    if let Some((side, gesture)) = Gesture::of(id) {
        let side = if side == 0 { "Left" } else { "Right" };
        return format!("{side} stick {}", gesture.name());
    }
    if let Some(range) = id.checked_sub(ANGLE_BASE).filter(|r| *r < 2 * MAX_RANGES) {
        let side = if range < MAX_RANGES { "Left" } else { "Right" };
        return format!("{side} stick angle range {}", range % MAX_RANGES + 1);
    }
    let id = usize::from(id);
    BUTTONS
        .get(id)
        .map(|(_, name)| *name)
        .or_else(|| STICKS.get(id.wrapping_sub(BUTTONS.len())).copied())
        .unwrap_or("unknown")
        .into()
}
/// v7 ticket 110: the kind of Xbox control an id is, shown wherever Xbox controls are
/// listed instead of "pad": button, trigger, D-pad or stick (its press, directions, angle
/// ranges and gestures).
pub fn kind(id: u8) -> &'static str {
    match id {
        6 | 7 => "Xbox trigger",
        SHARE => "Xbox button",
        13..=16 => "Xbox D-pad",
        11 | 12 => "Xbox stick",
        id if id >= STICK_BASE => "Xbox stick",
        _ => "Xbox button",
    }
}
/// v7.9 ticket 06: whether a control is a direction, angle range or gesture of the mouse
/// stick, which moves the pointer instead of firing (its press still fires).
pub fn moves_mouse(control: Control, mouse: crate::mappings::MouseStick) -> bool {
    mouse.side().is_some()
        && control.message == crate::Message::Button
        && stick_of(control) == mouse.side()
}
/// Which stick (0 left, 1 right) a direction or angle range belongs to.
fn stick_of(control: Control) -> Option<usize> {
    match control.id {
        id if (STICK_BASE..ANGLE_BASE).contains(&id) => Some(usize::from((id - STICK_BASE) / 4)),
        id if id >= GESTURE_BASE => Gesture::of(id).map(|(side, _)| side),
        id if id >= ANGLE_BASE => Some(usize::from((id - ANGLE_BASE) / MAX_RANGES)),
        _ => None,
    }
}
/// A stick's angle in degrees: 0 = up, clockwise (gilrs: up is positive y).
pub fn angle_of(x: f32, y: f32) -> f32 {
    (x.atan2(y).to_degrees() + 360.0) % 360.0
}

/// The default layout, so a new controller is useful before anything is configured.
pub fn default_layout() -> Vec<Mapping> {
    [
        (gilrs::Button::South, "Enter"),
        (gilrs::Button::East, "Escape"),
        (gilrs::Button::West, "Backspace"),
        (gilrs::Button::North, "Tab"),
        (gilrs::Button::RightTrigger, "Ctrl+Tab"),
        (gilrs::Button::DPadUp, "Up"),
        (gilrs::Button::DPadDown, "Down"),
        (gilrs::Button::DPadLeft, "Left"),
        (gilrs::Button::DPadRight, "Right"),
    ]
    .into_iter()
    .map(|(button, keys)| {
        let control = control(button).expect("listed button");
        let mut mapping = Mapping::new(control, keys, "hold").expect("valid default");
        mapping.context = Context::xbox(1, 1);
        mapping.label = control.label();
        mapping
    })
    .collect()
}
/// v7.9 ticket 36: the answer layer as shipped, from Claude Code's keybindings and Codex's
/// approval list (both read 11 Dec 2026): arrows move, Enter accepts, Escape cancels,
/// Shift+Tab allows for the session where Claude Code offers it; Y goes to the next waiting
/// agent. No digits: Claude Code sends them to a question's "Other" row.
pub fn answer_defaults() -> Vec<Mapping> {
    use gilrs::Button::*;
    let keys = [
        (DPadUp, "Up"),
        (DPadDown, "Down"),
        (DPadLeft, "Left"),
        (DPadRight, "Right"),
        (South, "Enter"),
        (East, "Escape"),
        (West, "Shift+Tab"),
    ]
    .map(|(button, keys)| {
        let control = control(button).expect("listed button");
        Mapping::new(control, keys, "tap").expect("valid default")
    });
    let next = control(North).expect("listed button");
    let next = Mapping::new_action(
        next,
        crate::mappings::Input::Pad,
        crate::actions::Action::Answer,
    )
    .expect("valid default");
    let mut layer = keys.to_vec();
    layer.push(next);
    for m in &mut layer {
        m.context = crate::mappings::Context::Answer;
    }
    layer
}
/// v7.9 ticket 36: the answer layer in use: each saved answer-layer button replaces its
/// default.
pub fn answer_layer(saved: &[Mapping]) -> Vec<Mapping> {
    let context = crate::mappings::Context::Answer;
    let saved = saved.iter().filter(|m| m.context == context);
    let mut layer = answer_defaults();
    layer.retain(|d| !saved.clone().any(|m| m.control == d.control));
    layer.extend(saved.cloned());
    layer
}
/// v7.8 ticket 24: what a rumble pattern plays with Xbox tuning: the strong motor's
/// magnitude for the strength, and the length (a long pattern three times it, as v7 ticket
/// 86's 300/900 ms). None: no rumble.
pub fn rumble_effect(
    rumble: crate::status::Rumble,
    tuning: &crate::mappings::Tuning,
) -> Option<(u16, u64)> {
    let ms = u64::from(tuning.rumble_ms);
    let ms = match rumble {
        crate::status::Rumble::Off => return None,
        crate::status::Rumble::Short => ms,
        crate::status::Rumble::Long => ms * 3,
    };
    Some((tuning.rumble_strength.magnitude(), ms))
}
/// v9 ticket 68: where VibeConsole's own Xbox driver listens while it holds a controller
/// (`xbox/src/triggers.rs`, which reads what [`ask_triggers`] sends; the two programs share no
/// code).
const DRIVER_SOCKET: &str = "/run/vibeconsole-xbox.sock";
/// Asks the driver at `socket` for both triggers at `percent` for `ms`; false: not running.
fn ask_triggers(socket: &std::path::Path, percent: u8, ms: u64) -> std::io::Result<bool> {
    use std::io::ErrorKind::{ConnectionRefused, NotFound};
    let client = std::os::unix::net::UnixDatagram::unbound()?;
    client.set_nonblocking(true)?;
    match client.send_to(format!("triggers {percent} {ms}").as_bytes(), socket) {
        Ok(_) => Ok(true),
        Err(e) if matches!(e.kind(), NotFound | ConnectionRefused) => Ok(false),
        Err(e) => Err(e),
    }
}
/// The layer key's default, LB (v7 ticket 09), as a [`BUTTONS`] index.
pub const LAYER_DEFAULT: u8 = 4;
/// v7.9 ticket 11: the layer (2–8) `control` switches to while held, from Xbox tuning's
/// layer buttons (`BUTTONS` indexes, index 0 for layer 2), if it is one.
pub fn layer_of(control: Control, layers: &[u8]) -> Option<u8> {
    (control.message == crate::Message::Button)
        .then(|| layers.iter().position(|b| *b == control.id))
        .flatten()
        .and_then(|i| u8::try_from(i + 2).ok())
}
/// The layer keys (v7 ticket 09; v7.8 ticket 23: chosen in Xbox tuning; v7.9 ticket 11: one
/// per layer 2–8): held, every other button uses that layer.
pub fn is_layer_key(control: Control, layers: &[u8]) -> bool {
    layer_of(control, layers).is_some()
}
/// v7.9 ticket 11: one layer at a time. `holder` is the layer button holding a layer now;
/// `control` (a layer button) was just pressed (`held`) or let go. The first held one wins;
/// another pressed meanwhile does nothing, and stays ignored until it is let go and pressed
/// again; letting go of the holder goes back to layer 1 (None).
pub fn layer_holder(
    holder: Option<Control>,
    control: Control,
    held: bool,
    layers: &[u8],
) -> Option<Control> {
    match holder {
        None if held && is_layer_key(control, layers) => Some(control),
        Some(key) if key == control && !held => None,
        holder => holder,
    }
}
/// The Xbox button (v7 ticket 13): held with the D-pad it cycles profiles; held alone
/// for a second it toggles the lock, unless it is mapped (v7.9 ticket 19).
pub fn is_guide(control: Control) -> bool {
    Some(control) == guide()
}
/// The Xbox button's control.
pub fn guide() -> Option<Control> {
    self::control(gilrs::Button::Mode)
}
/// v7.9 ticket 31: the Xbox button's tap, hold or double-tap.
pub fn is_guide_press(control: Control) -> bool {
    matches!(control.direction, 0 | 2 | 3) && is_guide(with_press(control, Press::Tap))
}
/// Buttons VibeConsole keeps for itself; they can't be mapped. v7.9 ticket 19: only the
/// layer buttons; the Xbox button is mappable.
pub fn is_reserved(control: Control, layers: &[u8]) -> bool {
    is_layer_key(control, layers)
}
#[derive(Debug, PartialEq)]
pub enum GuideAction {
    Cycle { forward: bool },
    ToggleLock,
}
/// The Xbox-button gesture: D-pad presses while it's held cycle (right/down forward,
/// left/up back) and are swallowed; holding it alone for one second toggles the lock,
/// once. Letting go early, a pause or a clear cancels.
#[derive(Default)]
pub struct Guide {
    /// Held now, mapped or not: the D-pad cycles (v7.9 ticket 63: the way out of a lock).
    held: bool,
    /// The lock timer: a built-in press only.
    since: Option<std::time::Instant>,
    used: bool,
    /// v7.9 ticket 19: the last Xbox-button press went to its mapping, so its release does too.
    passed: bool,
}
impl Guide {
    /// The action for `event`, and whether the event is the gesture's (not for mappings).
    /// `mapped`: the Xbox button has a tap, hold or double-tap here (v7.9 tickets 19, 31): its
    /// press and release go to the mappings. `lock`: no hold is mapped, so held alone for a
    /// second it toggles the lock. The D-pad still cycles while it's held (ticket 63).
    pub fn event(
        &mut self,
        event: &Event,
        now: std::time::Instant,
        mapped: bool,
        lock: bool,
    ) -> (Option<GuideAction>, bool) {
        let dpad = |c: &Control, buttons: [gilrs::Button; 2]| {
            buttons.iter().any(|b| control(*b) == Some(*c))
        };
        match event {
            Event::Press(c) if is_guide(*c) => {
                self.held = true;
                self.since = lock.then_some(now);
                self.used = false;
                self.passed = mapped;
                (None, !mapped)
            }
            Event::Release(c, _) | Event::UnmatchedRelease(c) if is_guide(*c) => {
                self.held = false;
                self.since = None;
                (None, !std::mem::take(&mut self.passed))
            }
            Event::DuplicatePress(c) if is_guide(*c) => {
                self.held = false;
                self.since = None;
                (None, !self.passed)
            }
            Event::Press(c) if self.held => {
                let forward = dpad(c, [gilrs::Button::DPadRight, gilrs::Button::DPadDown]);
                if forward || dpad(c, [gilrs::Button::DPadLeft, gilrs::Button::DPadUp]) {
                    self.used = true;
                    (Some(GuideAction::Cycle { forward }), true)
                } else {
                    (None, false)
                }
            }
            _ => (None, false),
        }
    }
    pub fn tick(&mut self, now: std::time::Instant) -> Option<GuideAction> {
        let since = self.since?;
        if self.used || now.duration_since(since) < std::time::Duration::from_secs(1) {
            return None;
        }
        self.used = true;
        Some(GuideAction::ToggleLock)
    }
    pub fn cancel(&mut self) {
        self.held = false;
        self.since = None;
    }
}

/// The mappings for a layer: layer 1 is the layout (defaults plus saved), layers 2–8 only
/// what was saved for them. Xbox program 1.
pub fn layer(saved: &[Mapping], layer: u8) -> Vec<Mapping> {
    layer_in(saved, 1, layer)
}
/// v7 ticket 115: a layer (v7.9 ticket 11: 1–8) of one Xbox program (1–8).
pub fn layer_in(saved: &[Mapping], program: u8, layer: u8) -> Vec<Mapping> {
    if layer > 1 {
        let context = crate::mappings::Context::xbox(program, layer);
        saved
            .iter()
            .filter(|m| m.context == context)
            .cloned()
            .collect()
    } else {
        layout_in(saved, program)
    }
}
/// The layout in use for Xbox program 1: each saved Xbox mapping replaces that button's
/// default.
pub fn layout(saved: &[Mapping]) -> Vec<Mapping> {
    layout_in(saved, 1)
}
/// v7 ticket 115: an Xbox program's layer-1 layout; the built-in defaults apply in every
/// program until a button is saved there.
pub fn layout_in(saved: &[Mapping], program: u8) -> Vec<Mapping> {
    let context = crate::mappings::Context::xbox(program, 1);
    let saved = saved
        .iter()
        .filter(|m| m.context == context)
        .cloned()
        .collect::<Vec<_>>();
    let mut layout = default_layout()
        .into_iter()
        .filter(|d| !saved.iter().any(|m| m.control == d.control))
        .map(|mut d| {
            d.context = context;
            d
        })
        .collect::<Vec<_>>();
    layout.extend(saved);
    layout
}

/// v7 ticket 115: what View and Menu do. Held, LB, LT, RB or RT picks an Xbox program
/// (View: 1–4, Menu: 5–8) and nothing else fires; let go without a pick, View or Menu fires
/// its own mapping then (fire on release: an exception the user agreed to on 12 Nov 2026).
/// v7.9 ticket 25: View and Menu held together are the VibeConsole combo (see `event`).
#[derive(Default)]
pub struct ProgramKeys {
    /// View or Menu held, and whether it picked a program (or joined the combo).
    held: Option<(Control, bool)>,
    /// The combo: when the second of View and Menu went down, and whether it panicked.
    combo: Option<(std::time::Instant, bool)>,
}
/// v7.9 ticket 25: the combo held this long is the panic hold.
pub const PANIC_HOLD: std::time::Duration = std::time::Duration::from_secs(2);
#[derive(Debug, PartialEq)]
pub enum ProgramStep {
    /// Not ours: handle the event as usual.
    Pass,
    /// Taken: nothing fires.
    Swallow,
    /// Switch to this Xbox program (1–8).
    Select(u8),
    /// View or Menu tapped alone: fire its own mapping now.
    Tap(Control),
    /// v7.9 ticket 25: View and Menu let go together before two seconds: pause or resume.
    TogglePause,
}
impl ProgramKeys {
    pub fn held(&self) -> bool {
        self.held.is_some()
    }

    /// v7.9 ticket 25: the other of View and Menu pressed while one is held starts the combo;
    /// the first release ends it (`TogglePause`, unless `tick` already panicked). Neither
    /// button's own mapping fires after it.
    pub fn event(&mut self, event: &Event, now: std::time::Instant) -> ProgramStep {
        let view = control(gilrs::Button::Select);
        let menu = control(gilrs::Button::Start);
        let picks = [
            gilrs::Button::LeftTrigger,
            gilrs::Button::LeftTrigger2,
            gilrs::Button::RightTrigger,
            gilrs::Button::RightTrigger2,
        ]
        .map(control);
        let key = |c: &Control| Some(*c) == view || Some(*c) == menu;
        match event {
            Event::Press(c) if key(c) => {
                match &mut self.held {
                    None => self.held = Some((*c, false)),
                    Some((held, used)) if held != c => {
                        *used = true;
                        self.combo = Some((now, false));
                    }
                    Some(_) => {}
                }
                ProgramStep::Swallow
            }
            Event::DuplicatePress(c) if key(c) => ProgramStep::Swallow,
            Event::Release(c, _) | Event::UnmatchedRelease(c) if key(c) && self.combo.is_some() => {
                if self.held.is_some_and(|(held, _)| held == *c) {
                    self.held = None;
                }
                match self.combo.take() {
                    Some((_, false)) => ProgramStep::TogglePause,
                    _ => ProgramStep::Swallow,
                }
            }
            Event::Release(c, _) | Event::UnmatchedRelease(c) if key(c) => match self.held {
                Some((held, used)) if held == *c => {
                    self.held = None;
                    if used || matches!(event, Event::UnmatchedRelease(_)) {
                        ProgramStep::Swallow
                    } else {
                        ProgramStep::Tap(*c)
                    }
                }
                _ => ProgramStep::Swallow,
            },
            Event::Press(c) => match (&mut self.held, picks.iter().position(|p| *p == Some(*c))) {
                (Some((held, used)), Some(at)) => {
                    *used = true;
                    let base = if Some(*held) == view { 0 } else { 4 };
                    ProgramStep::Select(base + at as u8 + 1)
                }
                _ => ProgramStep::Pass,
            },
            _ => ProgramStep::Pass,
        }
    }
    /// v7.9 ticket 25: true once, when the combo has been held for `PANIC_HOLD`.
    pub fn tick(&mut self, now: std::time::Instant) -> bool {
        match &mut self.combo {
            Some((since, panicked)) if !*panicked && now.duration_since(*since) >= PANIC_HOLD => {
                *panicked = true;
                true
            }
            _ => false,
        }
    }
    /// A transition: a View or Menu hold in progress, or the combo, is forgotten (its release
    /// fires nothing).
    pub fn cancel(&mut self) {
        self.held = None;
        self.combo = None;
    }
}

/// After a transition: buttons are forgotten (their release is then unmatched), but a stick
/// or trigger still held past its fire point stays down, so axis jitter can't fire it
/// again; it fires on its next fresh push after it's let go.
pub fn keep_held_analog(down: &mut HashSet<Control>) {
    let lt = control(gilrs::Button::LeftTrigger2);
    let rt = control(gilrs::Button::RightTrigger2);
    // v7.9 ticket 18: stick controls only; Share is a button, forgotten like the others.
    down.retain(|c| Some(*c) == lt || Some(*c) == rt || stick_of(*c).is_some());
}

/// What happened on a controller, already decided against the buttons held.
#[derive(Debug, PartialEq)]
pub enum Change {
    Event(Event),
    /// A decided dual pull goes to its mapping; program combos use the physical press.
    TriggerAction(Event),
    Connected(String),
    Disconnected(String),
}

const SOFT_DELAY: std::time::Duration = std::time::Duration::from_millis(120);

#[derive(Default)]
enum TriggerPull {
    #[default]
    Idle,
    Normal,
    Pending {
        deadline: std::time::Instant,
        value: f32,
        hard_point: f32,
    },
    Decided(Control),
}

impl TriggerPull {
    fn decide(&mut self, control: Control) -> Vec<Change> {
        *self = Self::Decided(control);
        vec![Change::TriggerAction(Event::Press(control))]
    }

    fn start(
        &mut self,
        control: Control,
        value: f32,
        now: std::time::Instant,
        hard_point: Option<u8>,
    ) -> Vec<Change> {
        let Some(hard_point) = hard_point else {
            *self = Self::Normal;
            return vec![Change::Event(Event::Press(control))];
        };
        let hard_point = f32::from(hard_point);
        *self = Self::Pending {
            deadline: now + SOFT_DELAY,
            value,
            hard_point,
        };
        self.update(control, value, now)
    }

    fn update(&mut self, control: Control, next: f32, now: std::time::Instant) -> Vec<Change> {
        let Self::Pending {
            deadline,
            value,
            hard_point,
        } = self
        else {
            return Vec::new();
        };
        // ButtonChanged reports can fluctuate by a small amount while a trigger is held.
        if now >= *deadline || next + 0.01 < *value {
            return self.decide(control);
        }
        if next * 100.0 >= *hard_point {
            return self.decide(Control {
                direction: 1,
                ..control
            });
        }
        *value = value.max(next);
        Vec::new()
    }

    fn tick(&mut self, control: Control, now: std::time::Instant) -> Vec<Change> {
        match self {
            Self::Pending { deadline, .. } if now >= *deadline => self.decide(control),
            _ => Vec::new(),
        }
    }

    fn release(&mut self, control: Control) -> Vec<Change> {
        let up = |c| Event::Release(c, ReleaseType::ButtonUp);
        match std::mem::take(self) {
            Self::Idle => Vec::new(),
            Self::Normal => vec![Change::Event(up(control))],
            Self::Pending { .. } => vec![
                Change::TriggerAction(Event::Press(control)),
                Change::TriggerAction(up(control)),
            ],
            Self::Decided(chosen) => vec![Change::TriggerAction(up(chosen))],
        }
    }

    fn cancel(&mut self) {
        *self = Self::Idle;
    }
}
/// gilrs events reduced to what VibeConsole uses.
#[derive(Clone, Copy, Debug)]
pub enum Kind {
    Pressed(gilrs::Button),
    Released(gilrs::Button),
    /// v7.9 ticket 18: Share down (true) or up, from [`ShareKeys`].
    Share(bool),
    Connected,
    Disconnected,
}
/// A press is new only once; a release counts only for a press that was seen, so a button
/// held through a transition never fires on its release.
pub fn change(down: &mut HashSet<Control>, kind: Kind, name: &str) -> Option<Change> {
    let edge = |down: &mut HashSet<Control>, control, pressed| {
        Change::Event(match (pressed, pressed && down.insert(control)) {
            (true, true) => Event::Press(control),
            (true, false) => Event::DuplicatePress(control),
            _ if down.remove(&control) => Event::Release(control, ReleaseType::ButtonUp),
            _ => Event::UnmatchedRelease(control),
        })
    };
    Some(match kind {
        Kind::Pressed(button) => edge(down, control(button)?, true),
        Kind::Released(button) => edge(down, control(button)?, false),
        Kind::Share(pressed) => edge(down, Control::button(SHARE), pressed),
        Kind::Connected => Change::Connected(name.to_owned()),
        Kind::Disconnected => {
            down.clear();
            Change::Disconnected(name.to_owned())
        }
    })
}

/// Where the triggers (0–1) and sticks (-1–1, x then y) are now, for the hints window.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Analog {
    pub lt: f32,
    pub rt: f32,
    /// Peak travel of each pull, retained after release for Detect.
    pub trigger_peak: [f32; 2],
    pub left: (f32, f32),
    pub right: (f32, f32),
    /// v7 ticket 75: after a stick's mode changes it fires nothing until it's let go.
    pub wait: [bool; 2],
    /// v7 ticket 76: a stick in angle mode with gestures mapped; [`Gestures`] fires its
    /// ranges and gestures instead of [`analog`].
    pub gestures: [bool; 2],
}
/// Analog movement reduced to what VibeConsole uses.
#[derive(Clone, Copy, Debug)]
pub enum Motion {
    Trigger(gilrs::Button, f32),
    Axis(gilrs::Axis, f32),
}

fn trigger_motion(event: gilrs::EventType) -> Option<Motion> {
    use gilrs::{Button, EventType::*};
    let (button, value) = match event {
        ButtonChanged(button, value, _) => (button, value),
        ButtonPressed(button, _) => (button, 1.0),
        ButtonReleased(button, _) => (button, 0.0),
        _ => return None,
    };
    matches!(button, Button::LeftTrigger2 | Button::RightTrigger2)
        .then_some(Motion::Trigger(button, value))
}

/// A trigger presses at the tuned fire point and releases 5% under it, so resting a
/// finger on it doesn't chatter. A stick direction presses at half travel (or the dead
/// zone, if larger) and releases once back inside the dead zone; drift never fires.
pub fn analog(
    down: &mut HashSet<Control>,
    analog: &mut Analog,
    motion: Motion,
    tuning: &crate::mappings::Tuning,
) -> Vec<Change> {
    let mut changes = Vec::new();
    fn set(down: &mut HashSet<Control>, control: Control, on: bool, changes: &mut Vec<Change>) {
        if on && down.insert(control) {
            changes.push(Change::Event(Event::Press(control)));
        } else if !on && down.remove(&control) {
            changes.push(Change::Event(Event::Release(
                control,
                ReleaseType::ButtonUp,
            )));
        }
    }
    match motion {
        Motion::Trigger(button, value) => {
            let Some(control) = control(button) else {
                return changes;
            };
            match button {
                gilrs::Button::LeftTrigger2 => analog.lt = value,
                gilrs::Button::RightTrigger2 => analog.rt = value,
                _ => return changes,
            }
            let percent = value * 100.0;
            let fire = f32::from(tuning.trigger);
            let held = down.contains(&control);
            // Release 5% under the fire point, but above rest: a 1–5% fire point still lets go.
            let on = if held {
                percent >= (fire - 5.0).max(fire / 2.0)
            } else {
                percent >= fire
            };
            if on {
                let peak = &mut analog.trigger_peak[trigger_side(control).expect("known trigger")];
                *peak = if held { peak.max(value) } else { value };
            }
            set(down, control, on, &mut changes);
        }
        Motion::Axis(axis, value) => {
            let (side, y) = match axis {
                gilrs::Axis::LeftStickX => (0, false),
                gilrs::Axis::LeftStickY => (0, true),
                gilrs::Axis::RightStickX => (1, false),
                gilrs::Axis::RightStickY => (1, true),
                _ => return changes,
            };
            let stick = if side == 0 {
                &mut analog.left
            } else {
                &mut analog.right
            };
            if y {
                stick.1 = value;
            } else {
                stick.0 = value;
            }
            let (sx, sy) = *stick;
            // The mouse stick moves the pointer; its directions don't fire.
            if tuning.mouse.side() == Some(side) {
                return changes;
            }
            let dead = f32::from(tuning.dead_zone);
            let press = dead.max(50.0);
            let push = sx.hypot(sy).min(1.0) * 100.0;
            if analog.wait[side] {
                analog.wait[side] = push > dead;
                return changes;
            }
            // Angle mode: the range the stick points into is held; moving to the next range
            // releases the first before pressing the next. Inside the dead zone, none.
            if let mode @ crate::mappings::StickMode::Angle(_) = &tuning.sticks[side] {
                if analog.gestures[side] {
                    return changes;
                }
                let base = ANGLE_BASE + side as u8 * MAX_RANGES;
                let held = (base..base + MAX_RANGES)
                    .map(Control::button)
                    .find(|c| down.contains(c));
                let target = (push > dead)
                    .then(|| mode.range_at(angle_of(sx, sy)))
                    .flatten()
                    .map(|range| Control::button(base + range as u8));
                if held != target {
                    if let Some(held) = held {
                        set(down, held, false, &mut changes);
                    }
                    if let Some(target) = target.filter(|_| push >= press || held.is_some()) {
                        set(down, target, true, &mut changes);
                    }
                }
                return changes;
            }
            let offset = side as u8 * 4;
            // Up/down for y (gilrs: up is positive), right/left for x.
            let (positive, negative) = if y { (0, 1) } else { (3, 2) };
            let at = |n: u8| Control::button(STICK_BASE + offset + n);
            let percent = value.abs() * 100.0;
            // Releases first, so flipping sides never holds both directions.
            for (n, sign) in [(positive, 1.0), (negative, -1.0)] {
                let control = at(n);
                let toward = value * sign > 0.0;
                if !(toward && percent > dead && down.contains(&control)) {
                    set(down, control, false, &mut changes);
                }
            }
            for (n, sign) in [(positive, 1.0), (negative, -1.0)] {
                if value * sign > 0.0 && percent >= press {
                    set(down, at(n), true, &mut changes);
                }
            }
        }
    }
    changes
}

/// v7 ticket 76: gesture timings in milliseconds. ponytail: fixed provisional values; tune
/// them from developer test 76 on the real controller, and move them into Tuning (a config
/// bump) if they need to differ per user.
/// Resting this long in one range makes the stroke plain angle mode (the range is held).
pub const SETTLE_MS: u64 = 250;
/// A flick goes out and back to rest within this.
pub const FLICK_MS: u64 = 250;
/// Resting this long in a range fires its hold gesture.
pub const HOLD_MS: u64 = 700;
/// A turn completes within this, from leaving rest to coming back.
pub const TURN_MS: u64 = 1200;
/// Degrees a quarter, half and full turn must sweep: room for a sloppy thumb.
fn reach(degrees: u16) -> f32 {
    match degrees {
        90 => 70.0,
        180 => 155.0,
        _ => 320.0,
    }
}

/// One stick's movement from leaving rest until it's back at rest.
#[derive(Clone, Copy, Debug, Default)]
struct Stroke {
    /// When it left rest; None at rest.
    start: Option<u64>,
    angle: f32,
    /// Degrees swept so far, clockwise positive.
    travel: f32,
    range: Option<usize>,
    /// When it entered the range it's in.
    since: u64,
    push: f32,
    farthest: f32,
    /// The range it pointed into at its farthest push.
    flick: Option<usize>,
    /// Rested in a range: plain angle mode until let go, no gesture.
    sectors: bool,
    /// A hold fired or a transition cut it: nothing more until let go.
    inert: bool,
}

/// v7 ticket 76: stick gestures, like EA FC's skill moves. Only a stick in angle mode with a
/// gesture mapped uses this; there a gesture fires once when it completes, and the ranges
/// it passes don't fire.
#[derive(Default)]
pub struct Gestures {
    strokes: [Stroke; 2],
    /// The gesture controls mapped on either layer.
    mapped: HashSet<Control>,
}
impl Gestures {
    /// The gestures `mappings` use, and which sticks therefore detect them.
    pub fn set(&mut self, mappings: &[Mapping], analog: &mut Analog) {
        self.mapped = mappings
            .iter()
            .map(|m| m.control)
            .filter(|c| c.message == crate::Message::Button && Gesture::of(c.id).is_some())
            .collect();
        analog.gestures = [0, 1].map(|side| self.mapped.iter().any(|c| stick_of(*c) == Some(side)));
    }
    /// A transition: a stroke in progress fires nothing, now or when it ends.
    pub fn cancel(&mut self) {
        for stroke in &mut self.strokes {
            stroke.inert |= stroke.start.is_some();
        }
    }
    /// After a stick mode change: the stick starts over.
    fn forget(&mut self, side: usize) {
        self.strokes[side] = Stroke::default();
    }
    fn mapped(&self, side: usize, gesture: Gesture) -> bool {
        self.mapped.contains(&gesture.control(side))
    }
    /// A stick with gestures moved to `(x, y)` at `now`.
    pub fn motion(
        &mut self,
        side: usize,
        (x, y): (f32, f32),
        tuning: &crate::mappings::Tuning,
        down: &mut HashSet<Control>,
        now: u64,
    ) -> Vec<Change> {
        let mut changes = Vec::new();
        let mode = &tuning.sticks[side];
        if !matches!(mode, crate::mappings::StickMode::Angle(_)) {
            return changes;
        }
        let dead = f32::from(tuning.dead_zone);
        let push = x.hypot(y).min(1.0) * 100.0;
        let base = ANGLE_BASE + side as u8 * MAX_RANGES;
        let held = (base..base + MAX_RANGES)
            .map(Control::button)
            .find(|c| down.contains(c));
        if push <= dead {
            if let Some(held) = held {
                down.remove(&held);
                changes.push(Change::Event(Event::Release(held, ReleaseType::ButtonUp)));
            }
            let stroke = self.strokes[side];
            if let Some(start) = stroke.start.filter(|_| !stroke.sectors && !stroke.inert) {
                let fired = self.finish(side, &stroke, now.saturating_sub(start), tuning);
                changes.extend(fired.into_iter().flat_map(tap));
            }
            self.strokes[side] = Stroke::default();
            return changes;
        }
        let angle = angle_of(x, y);
        let range = mode.range_at(angle);
        let stroke = &mut self.strokes[side];
        if stroke.start.is_none() {
            *stroke = Stroke {
                start: Some(now),
                angle,
                range,
                since: now,
                ..Stroke::default()
            };
        } else {
            let mut turn = angle - stroke.angle;
            if turn > 180.0 {
                turn -= 360.0;
            } else if turn < -180.0 {
                turn += 360.0;
            }
            stroke.travel += turn;
            stroke.angle = angle;
            if range != stroke.range {
                stroke.range = range;
                stroke.since = now;
            }
        }
        stroke.push = push;
        if push > stroke.farthest {
            stroke.farthest = push;
            stroke.flick = range;
        }
        if stroke.inert {
            return changes;
        }
        if stroke.sectors {
            // Plain angle mode until let go: the range pointed into is held.
            let target = range.map(|r| Control::button(base + r as u8));
            if held != target {
                if let Some(held) = held {
                    down.remove(&held);
                    changes.push(Change::Event(Event::Release(held, ReleaseType::ButtonUp)));
                }
                if let Some(target) = target {
                    down.insert(target);
                    changes.push(Change::Event(Event::Press(target)));
                }
            }
            return changes;
        }
        changes.extend(self.dwell(side, tuning, down, now));
        changes
    }
    /// Time passing with the sticks still: a rest in a range holds it or fires its hold.
    pub fn tick(
        &mut self,
        tuning: &crate::mappings::Tuning,
        down: &mut HashSet<Control>,
        now: u64,
    ) -> Vec<Change> {
        (0..2)
            .flat_map(|side| self.dwell(side, tuning, down, now))
            .collect()
    }
    fn dwell(
        &mut self,
        side: usize,
        tuning: &crate::mappings::Tuning,
        down: &mut HashSet<Control>,
        now: u64,
    ) -> Vec<Change> {
        let stroke = self.strokes[side];
        let (Some(start), Some(range)) = (stroke.start, stroke.range) else {
            return Vec::new();
        };
        let press = f32::from(tuning.dead_zone).max(50.0);
        if stroke.sectors || stroke.inert || stroke.push < press {
            return Vec::new();
        }
        // A turn under way isn't a rest, until it's too late to be a turn.
        let turning = stroke.travel.abs() >= reach(90)
            && now.saturating_sub(start) <= TURN_MS
            && (0..TURNS.len()).any(|t| self.mapped(side, Gesture::Turn(t)));
        let rest = now.saturating_sub(stroke.since);
        if turning {
            return Vec::new();
        }
        if self.mapped(side, Gesture::Hold(range)) {
            // A hold gesture replaces its range's plain press.
            if rest >= HOLD_MS {
                self.strokes[side].inert = true;
                return tap(Gesture::Hold(range).control(side));
            }
            return Vec::new();
        }
        if rest >= SETTLE_MS {
            self.strokes[side].sectors = true;
            let control = Control::button(ANGLE_BASE + side as u8 * MAX_RANGES + range as u8);
            down.insert(control);
            return vec![Change::Event(Event::Press(control))];
        }
        Vec::new()
    }
    /// What a stroke that came back to rest fired: the biggest mapped turn it completed in
    /// time, else a mapped flick, else (a short push that wasn't a turn) its range, once.
    fn finish(
        &self,
        side: usize,
        stroke: &Stroke,
        took: u64,
        tuning: &crate::mappings::Tuning,
    ) -> Option<Control> {
        let turn = (0..TURNS.len())
            .filter(|&t| {
                let (degrees, clockwise, _) = TURNS[t];
                took <= TURN_MS
                    && (stroke.travel > 0.0) == clockwise
                    && stroke.travel.abs() >= reach(degrees)
                    && self.mapped(side, Gesture::Turn(t))
            })
            .max_by_key(|&t| TURNS[t].0);
        if let Some(turn) = turn {
            return Some(Gesture::Turn(turn).control(side));
        }
        let press = f32::from(tuning.dead_zone).max(50.0);
        if stroke.travel.abs() >= reach(90) || stroke.farthest < press {
            return None;
        }
        let range = stroke.flick?;
        if took <= FLICK_MS && self.mapped(side, Gesture::Flick(range)) {
            return Some(Gesture::Flick(range).control(side));
        }
        Some(Control::button(
            ANGLE_BASE + side as u8 * MAX_RANGES + range as u8,
        ))
    }
}
/// A gesture or a quick range: pressed and let go at once.
fn tap(control: Control) -> Vec<Change> {
    vec![
        Change::Event(Event::Press(control)),
        Change::Event(Event::Release(control, ReleaseType::ButtonUp)),
    ]
}

/// v7 ticket 75: a stick whose mode changes forgets its held directions and ranges and, if
/// pushed now, fires nothing until it's let go. True when any stick's mode changed.
pub fn retune(
    down: &mut HashSet<Control>,
    analog: &mut Analog,
    old: &crate::mappings::Tuning,
    new: &crate::mappings::Tuning,
) -> bool {
    // v7.9 ticket 10: a stick that starts or stops moving the pointer (another Xbox program)
    // changes like a mode change: its held directions go, and it waits for the centre.
    let mouse = |t: &crate::mappings::Tuning, s| t.mouse.side() == Some(s);
    let changed = [0, 1].map(|s| old.sticks[s] != new.sticks[s] || mouse(old, s) != mouse(new, s));
    let dead = f32::from(new.dead_zone);
    for (side, (x, y)) in [(0, analog.left), (1, analog.right)] {
        if changed[side] {
            down.retain(|c| stick_of(*c) != Some(side));
            analog.wait[side] = x.hypot(y) * 100.0 > dead;
        }
    }
    changed.contains(&true)
}

/// v7 ticket 27: whether headset audio through the controller's 3.5 mm jack can work, from
/// which driver holds the controller (`bound`: driver names with a device bound) and ALSA's
/// card list. Only `xone` carries controller audio; VibeConsole never loads or unloads a
/// kernel module, it only says what it found. v7 ticket 107: `bluetooth` is a controller on
/// Bluetooth; its firmware carries no headset audio there (github.com/atar-axis/xpadneo README:
/// "the firmware doesn't support audio in Bluetooth mode").
pub fn headset_status(bound: &[&str], cards: &str, bluetooth: bool) -> String {
    let xone = bound.iter().any(|d| d.starts_with("xone"));
    let xpad = bound.contains(&"xpad");
    let audio = headset_card(cards);
    match (xone, xpad, audio) {
        (false, false, _) if bluetooth => "Xbox headset audio: unavailable: the controller is on \
             Bluetooth, and its firmware carries no headset audio over Bluetooth; connect it by \
             USB cable with the xone driver"
            .into(),
        (true, _, true) => "Xbox headset audio: available (xone driver, controller audio device present)".into(),
        (true, _, false) => {
            "Xbox headset audio: unavailable: xone is bound but no controller audio device is present \
             (plug a headset into the controller)"
                .into()
        }
        (false, true, _) => "Xbox headset audio: unavailable: needs the xone driver (the controller \
             uses xpad); install xone yourself (github.com/dlundqvist/xone, its README), then \
             replug the controller"
            .into(),
        (false, false, _) => "Xbox headset audio: no Xbox controller on a USB driver".into(),
    }
}
/// USB drivers in /sys that have a device bound now.
pub fn bound_drivers() -> Vec<&'static str> {
    ["xpad", "xone-wired", "xone-dongle", "xone-gip"]
        .into_iter()
        .filter(|driver| {
            std::fs::read_dir(format!("/sys/bus/usb/drivers/{driver}")).is_ok_and(|entries| {
                entries
                    .flatten()
                    .any(|e| e.file_name().to_string_lossy().contains(':'))
            })
        })
        .collect()
}
/// The real inputs for `headset_status`: drivers in /sys with a device bound,
/// /proc/asound/cards, and whether an Xbox controller is on Bluetooth.
pub fn headset() -> String {
    let cards = std::fs::read_to_string("/proc/asound/cards").unwrap_or_default();
    let bluetooth = bluetooth_xbox(std::path::Path::new("/sys/class/input"));
    headset_status(&bound_drivers(), &cards, bluetooth)
}
/// v7 ticket 107: an input device in `dir` (/sys/class/input) named Xbox on bus 0005
/// (Bluetooth, linux/input.h `BUS_BLUETOOTH`).
pub fn bluetooth_xbox(dir: &std::path::Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|entries| {
        entries.flatten().any(|e| {
            let read = |f: &str| std::fs::read_to_string(e.path().join(f)).unwrap_or_default();
            read("id/bustype").trim() == "0005" && read("name").to_lowercase().contains("xbox")
        })
    })
}
/// v7 ticket 107: how a controller is connected, from its gilrs uuid. On Linux gilrs builds
/// it SDL-style, the bus type first, little-endian (gilrs-core 0.6.8 `create_uuid`).
pub fn connection(uuid: [u8; 16]) -> String {
    match u16::from_le_bytes([uuid[0], uuid[1]]) {
        0x03 => "USB".into(),
        0x05 => "Bluetooth".into(),
        bus => format!("bus {bus:#06x}"),
    }
}

pub use gilrs::MappingSource;

/// A connected controller and its mapping, as reported by the same gilrs handle.
pub struct ControllerConnection {
    pub name: String,
    pub details: String,
    pub mapping_source: MappingSource,
    /// v7.8 ticket 59: the mapping's own name, as gilrs gives it (None: not given).
    pub mapping_name: Option<String>,
    pub uuid: [u8; 16],
    /// v7.8 ticket 82: where its battery comes from, or why there is none.
    pub battery_source: String,
}

impl ControllerConnection {
    /// Its input bus (3 USB, 5 Bluetooth), vendor and product, from the SDL UUID.
    pub fn bus_ids(&self) -> (u16, u16, u16) {
        let [bus, vendor, product] =
            [0, 4, 8].map(|i| u16::from_le_bytes([self.uuid[i], self.uuid[i + 1]]));
        (bus, vendor, product)
    }
    /// The four kernel input IDs the SDL UUID is built from; "unknown" without a UUID.
    fn ids(&self) -> String {
        if self.uuid == [0; 16] {
            return "bus, vendor, product and version unknown".into();
        }
        // The Linux backend builds the SDL UUID from the kernel's input IDs.
        let (bus, vendor, product) = self.bus_ids();
        let version = u16::from_le_bytes([self.uuid[12], self.uuid[13]]);
        format!(
            "bus {bus:04x} · vendor {vendor:04x} · product {product:04x} · version {version:04x}"
        )
    }
    /// v7.8 ticket 59: doctor --all's mapping words for an SDL-mapped controller: its source,
    /// the mapping's name (even when it is the OS name) and the four IDs; None otherwise
    /// (the warning says it).
    pub fn mapping_details(&self) -> Option<String> {
        (self.mapping_source == MappingSource::SdlMappings).then(|| {
            match self.mapping_name.as_deref() {
                // A name unlike the OS name is in the details already ("mapped as …").
                Some(name) if name != self.name => format!("SDL mapping · {}", self.ids()),
                Some(name) => format!("SDL mapping \"{name}\" · {}", self.ids()),
                None => format!("SDL mapping \"name unknown\" · {}", self.ids()),
            }
        })
    }
    pub fn mapping_warning(&self) -> Option<String> {
        let reason = match self.mapping_source {
            MappingSource::SdlMappings => return None,
            // gilrs 0.11.2 returns Driver when mapping.is_default().
            MappingSource::Driver => "gilrs default mapping · LT and RT may not register",
            MappingSource::None => "gilrs mapping source unknown · LT and RT unverified",
        };
        Some(format!("{reason} · {}", self.ids()))
    }
}

/// How an Xbox controller is connected, read from /sys, never guessed (v7.9 ticket 133).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Link {
    Usb,
    UsbDongle,
    Bluetooth,
}
impl Link {
    /// The text shown for it, word for word as before the enum.
    pub fn text(self) -> &'static str {
        match self {
            Link::Usb => "USB",
            Link::UsbDongle => "USB dongle",
            Link::Bluetooth => "Bluetooth",
        }
    }
}
impl std::fmt::Display for Link {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.text())
    }
}
/// v7.8 ticket 06: how a controller is connected and which driver reads it, from its input
/// bus and the drivers bound above its input device (nearest first). Unknown parts are None,
/// never guessed: xone's own bus (0x06) is told apart by its wired or dongle driver.
pub fn link(bus: u16, drivers: &[String]) -> (Option<Link>, Option<String>) {
    let has = |name: &str| drivers.iter().any(|d| d == name);
    if has("xone-dongle") {
        return (Some(Link::UsbDongle), Some("xone".into()));
    }
    if has("xone-wired") {
        return (Some(Link::Usb), Some("xone".into()));
    }
    let connection = match bus {
        0x03 => Some(Link::Usb),
        0x05 => Some(Link::Bluetooth),
        _ => None,
    };
    (connection, drivers.first().cloned())
}
/// The sysfs input folder (canonical) of the controller named `name` with these ids, and its
/// bus. v7.8 tickets 06, 09.
fn input_dir(
    sys: &std::path::Path,
    name: &str,
    vendor: u16,
    product: u16,
) -> Option<(std::path::PathBuf, u16)> {
    let read = |dir: &std::path::Path, file: &str| {
        std::fs::read_to_string(dir.join(file)).map(|s| s.trim().to_owned())
    };
    let hex = |dir: &std::path::Path, file: &str| {
        read(dir, file)
            .ok()
            .and_then(|v| u16::from_str_radix(&v, 16).ok())
    };
    let inputs = std::fs::read_dir(sys.join("class/input"))
        .map(|d| d.flatten().map(|e| e.path()).collect::<Vec<_>>())
        .unwrap_or_default();
    for input in inputs {
        if read(&input, "name").ok().as_deref() != Some(name.trim())
            || hex(&input, "id/vendor") != Some(vendor)
            || hex(&input, "id/product") != Some(product)
        {
            continue;
        }
        let Ok(dir) = std::fs::canonicalize(&input) else {
            continue;
        };
        return Some((dir, hex(&input, "id/bustype").unwrap_or(0)));
    }
    None
}
/// [`link`] for the controller named `name` with these ids, read from `sys` (`/sys`).
pub fn link_at(
    sys: &std::path::Path,
    name: &str,
    vendor: u16,
    product: u16,
) -> (Option<Link>, Option<String>) {
    match input_dir(sys, name, vendor, product) {
        Some((dir, bus)) => {
            let drivers = dir
                .ancestors()
                .filter_map(|a| std::fs::read_link(a.join("driver")).ok())
                .filter_map(|d| d.file_name().map(|n| n.to_string_lossy().into_owned()))
                .filter(|d| !d.starts_with("xone-gip-")) // xone's per-device part, not the link
                .collect::<Vec<_>>();
            link(bus, &drivers)
        }
        None => (None, None),
    }
}
/// v7.9 ticket 16: [`link_at`] for the first Xbox controller in `sys` (`/sys`), for the
/// driver page: on Bluetooth the driver comes from the HID side (xpadneo, microsoft,
/// hid-generic), on USB from the USB side. Its input devices share one parent, so any will do.
pub fn xbox_link(sys: &std::path::Path) -> (Option<Link>, Option<String>) {
    let mut inputs = std::fs::read_dir(sys.join("class/input"))
        .map(|d| d.flatten().map(|e| e.path()).collect::<Vec<_>>())
        .unwrap_or_default();
    inputs.sort();
    for input in inputs {
        let read = |f: &str| {
            std::fs::read_to_string(input.join(f))
                .map(|s| s.trim().to_owned())
                .unwrap_or_default()
        };
        let name = read("name");
        if name.contains("Xbox") && crate::ours(&name) {
            let hex = |f: &str| u16::from_str_radix(&read(f), 16).unwrap_or(0);
            return link_at(sys, &name, hex("id/vendor"), hex("id/product"));
        }
    }
    (None, None)
}
/// The inputs in `sys` (`/sys`), by number: input3 before input10.
fn inputs(sys: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut inputs = std::fs::read_dir(sys.join("class/input"))
        .map(|d| d.flatten().map(|e| e.path()).collect::<Vec<_>>())
        .unwrap_or_default();
    let number = |p: &std::path::PathBuf| {
        let name = p.file_name().unwrap_or_default().to_string_lossy();
        name.strip_prefix("input")
            .and_then(|n| n.parse::<u32>().ok())
            .unwrap_or(u32::MAX)
    };
    inputs.sort_by_key(number);
    inputs
}
fn input_text(input: &std::path::Path, file: &str) -> String {
    std::fs::read_to_string(input.join(file))
        .map(|s| s.trim().to_owned())
        .unwrap_or_default()
}
fn input_id(input: &std::path::Path, file: &str) -> u16 {
    u16::from_str_radix(&input_text(input, file), 16).unwrap_or(0)
}
/// v9 ticket 85: whether an input lists FF_RUMBLE, all VibeConsole's rumble needs. Its
/// force-feedback bits are a sysfs bitmap of hex words, one `long` each, the highest first:
/// xpadneo on Bluetooth has `10000 0` (22 Dec 2026).
// ponytail: assumes a 64-bit kernel; a 32-bit one would need 32-bit words.
fn takes_rumble(input: &std::path::Path) -> bool {
    let bit = usize::from(evdev::FFEffectCode::FF_RUMBLE.0);
    input_text(input, "capabilities/ff")
        .split_whitespace()
        .rev()
        .nth(bit / 64)
        .and_then(|w| u64::from_str_radix(w, 16).ok())
        .is_some_and(|w| w >> (bit % 64) & 1 == 1)
}
/// v9 ticket 85: the event devices of `pads` (name, vendor and product, as gilrs reads them)
/// that take rumble. Two of the same controller are both found.
fn rumble_nodes(sys: &std::path::Path, pads: &[(String, u16, u16)]) -> Vec<std::path::PathBuf> {
    inputs(sys)
        .into_iter()
        .filter(|input| {
            let (name, vendor, product) = (
                input_text(input, "name"),
                input_id(input, "id/vendor"),
                input_id(input, "id/product"),
            );
            pads.iter()
                .any(|(n, v, p)| n.trim() == name && (*v, *p) == (vendor, product))
                && takes_rumble(input)
        })
        .filter_map(|input| {
            std::fs::read_dir(input)
                .ok()?
                .flatten()
                .map(|e| e.file_name())
                .find(|n| n.to_string_lossy().starts_with("event"))
                .map(|event| std::path::Path::new("/dev/input").join(event))
        })
        .collect()
}
/// v9 tickets 54 and 85: whether VibeConsole's rumble reaches an Xbox controller in `sys`
/// (`/sys`), from its force-feedback bits.
pub fn rumble_status(sys: &std::path::Path) -> String {
    // Each controller's own input ("Xbox" or xpad's "X-Box", any case; its Keyboard, Mouse
    // and Consumer Control parts have no rumble).
    let pads = inputs(sys)
        .into_iter()
        .map(|input| (input_text(&input, "name"), input))
        .filter(|(name, _)| {
            let lower = name.to_lowercase();
            (lower.contains("xbox") || lower.contains("x-box"))
                && crate::ours(name)
                && !["Keyboard", "Mouse", "Consumer Control"]
                    .iter()
                    .any(|p| name.ends_with(p))
        })
        .collect::<Vec<_>>();
    // VibeConsole's rumble plays on every controller that takes it: one is enough.
    if pads.iter().any(|(_, input)| takes_rumble(input)) {
        return "Xbox rumble: available".into();
    }
    let Some((name, input)) = pads.first() else {
        return "Xbox rumble: no Xbox controller connected".into();
    };
    let (vendor, product) = (input_id(input, "id/vendor"), input_id(input, "id/product"));
    let driver = link_at(sys, name, vendor, product)
        .1
        .unwrap_or_else(|| "its driver".into());
    format!("Xbox rumble: unavailable: the controller ({driver}) has no force feedback")
}
/// v9 ticket 85: a rumble effect in one controller; dropping it erases it there.
trait Motor {
    fn play(&mut self) -> std::io::Result<()>;
    fn stop(&mut self) -> std::io::Result<()>;
}
impl Motor for evdev::FFEffect {
    fn play(&mut self) -> std::io::Result<()> {
        evdev::FFEffect::play(self, 1)
    }
    fn stop(&mut self) -> std::io::Result<()> {
        evdev::FFEffect::stop(self)
    }
}
/// Puts an effect in the controller at an event device, not yet playing.
type Upload = fn(&std::path::Path, evdev::FFEffectData) -> std::io::Result<Box<dyn Motor>>;
fn upload(node: &std::path::Path, effect: evdev::FFEffectData) -> std::io::Result<Box<dyn Motor>> {
    let mut device = evdev::raw_stream::RawDevice::open(node)?;
    Ok(Box::new(device.upload_ff_effect(effect)?))
}
/// How long Test rumble waits for the controllers to answer, all together: a uinput driver
/// that hangs holds an upload for up to 30 s, in the kernel. Other rumbles never wait.
const RUMBLE_ANSWER: std::time::Duration = std::time::Duration::from_millis(500);
/// v9 ticket 85: one controller's rumble, on its own thread until its length is over or this is
/// dropped; then it is stopped and erased there. Dropping never waits: held keys come first.
struct Playing {
    node: std::path::PathBuf,
    _stop: std::sync::mpsc::Sender<()>,
    /// The thread's word that its rumble plays, or why not.
    told: std::sync::mpsc::Receiver<std::io::Result<()>>,
}
impl Playing {
    fn start(
        upload: Upload,
        node: std::path::PathBuf,
        magnitude: u16,
        ms: u64,
    ) -> std::io::Result<Self> {
        use std::sync::mpsc::{TryRecvError, channel};
        let effect = evdev::FFEffectData {
            direction: 0,
            trigger: evdev::FFTrigger::default(),
            replay: evdev::FFReplay {
                length: u16::try_from(ms).unwrap_or(u16::MAX),
                delay: 0,
            },
            kind: evdev::FFEffectKind::Rumble {
                strong_magnitude: magnitude,
                weak_magnitude: 0,
            },
        };
        let (stop, stopped) = channel::<()>();
        let (tell, told) = channel();
        let at = node.clone();
        std::thread::Builder::new()
            .name("rumble".into())
            .spawn(move || {
                let mut motor = match upload(&at, effect) {
                    Ok(motor) => motor,
                    Err(error) => return drop(tell.send(Err(error))),
                };
                // Ended while the upload hung: it never plays.
                if stopped.try_recv() == Err(TryRecvError::Disconnected) {
                    return;
                }
                let played = motor.play();
                let plays = played.is_ok();
                let _ = tell.send(played);
                if plays {
                    let _ = stopped.recv_timeout(std::time::Duration::from_millis(ms));
                    let _ = motor.stop(); // unplugged: nothing left to stop
                }
            })?;
        Ok(Self {
            node,
            _stop: stop,
            told,
        })
    }
}
/// v7.8 ticket 09: xpadneo's selected profile (`ABS_PROFILE`, its raw value) when the device
/// reports one; read only, from the controller's event device.
pub fn profile_at(sys: &std::path::Path, name: &str, vendor: u16, product: u16) -> Option<i32> {
    const ABS_PROFILE: u16 = 0x21;
    let (dir, _) = input_dir(sys, name, vendor, product)?;
    let event = std::fs::read_dir(&dir)
        .ok()?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .find(|n| n.starts_with("event"))?;
    let device = evdev::Device::open(std::path::Path::new("/dev/input").join(event)).ok()?;
    let reports = device
        .supported_absolute_axes()
        .is_some_and(|a| a.contains(evdev::AbsoluteAxisCode(ABS_PROFILE)));
    let profile = reports
        .then(|| device.get_abs_state().ok())
        .flatten()
        .and_then(|axes| axes.get(usize::from(ABS_PROFILE)).map(|a| a.value));
    // v9 ticket 119: the kernel makes a close wait (`evdev_detach_client`'s `synchronize_rcu`;
    // 8 ms, up to 17, emulated), and the session asks twice a second: presses never wait for it.
    let _ = std::thread::Builder::new().spawn(move || drop(device));
    profile
}
pub use gilrs::PowerInfo;
/// v7.8 ticket 09: what follows the link: the battery (when the driver reports a level) and
/// xpadneo's profile (when there is one). Wired or unknown power says nothing.
pub fn power_parts(power: gilrs::PowerInfo, profile: Option<i32>) -> Vec<String> {
    let battery = match power {
        gilrs::PowerInfo::Discharging(n) => Some(format!("battery {n}%")),
        gilrs::PowerInfo::Charging(n) => Some(format!("battery {n}% charging")),
        gilrs::PowerInfo::Charged => Some("battery full".into()),
        gilrs::PowerInfo::Wired | gilrs::PowerInfo::Unknown => None,
    };
    battery
        .into_iter()
        .chain(profile.map(|p| format!("profile {p}")))
        .collect()
}
/// v7.8 ticket 81: BlueZ's `org.bluez.Battery1` `Percentage` for one device object path,
/// read through `run` (a property read only). None: no level, or the read failed.
fn read_level(run: &mut Runner, path: &str) -> Option<u8> {
    // gdbus prints `(<byte 0x43>,)`; an absent Percentage (level unknown) is an error.
    let reply = run(&[
        "gdbus",
        "call",
        "--system",
        "--timeout",
        "1",
        "--dest",
        "org.bluez",
        "--object-path",
        path,
        "--method",
        "org.freedesktop.DBus.Properties.Get",
        "org.bluez.Battery1",
        "Percentage",
    ]);
    let hex = reply
        .ok()?
        .split_once("<byte 0x")?
        .1
        .split_once('>')?
        .0
        .to_owned();
    u8::from_str_radix(&hex, 16).ok().filter(|n| *n <= 100)
}
/// v7.8 ticket 84: how long a background BlueZ answer counts as current, and how often the
/// header asks again.
pub const FRESH: std::time::Duration = std::time::Duration::from_secs(15);
const ASK_EVERY: std::time::Duration = std::time::Duration::from_secs(5);
type Answers = std::collections::HashMap<String, (std::time::Instant, Option<u8>)>;
/// v7.8 ticket 84: BlueZ levels read on a background thread (one read in flight at a time),
/// so the session loop never waits on BlueZ: the caller gets the last current answer.
pub struct Levels {
    runner: fn() -> Runner,
    answers: std::sync::Arc<std::sync::Mutex<Answers>>,
    asking: std::sync::Arc<std::sync::atomic::AtomicBool>,
}
impl Levels {
    pub fn new(runner: fn() -> Runner) -> Self {
        Self {
            runner,
            answers: Default::default(),
            asking: Default::default(),
        }
    }
    /// The first of `paths` with a level answered within [`FRESH`] of `now` (a stale or
    /// failed answer is none); starts a read when the last is [`ASK_EVERY`] old. Never blocks.
    pub fn level(&self, paths: &[String], now: std::time::Instant) -> Option<u8> {
        use std::sync::atomic::Ordering;
        let answers = self.answers.lock().ok()?;
        let answered = |path: &String| answers.get(path).filter(|(at, _)| now < *at + FRESH);
        let level = paths
            .iter()
            .find_map(|p| answered(p).and_then(|(_, level)| *level));
        let due = paths.iter().any(|p| {
            (answers.get(p)).is_none_or(|(at, _)| now.saturating_duration_since(*at) >= ASK_EVERY)
        });
        drop(answers);
        if due && !self.asking.swap(true, Ordering::AcqRel) {
            let (runner, answers, asking) =
                (self.runner, self.answers.clone(), self.asking.clone());
            let paths = paths.to_vec();
            std::thread::spawn(move || {
                let mut run = runner();
                for path in paths {
                    let level = read_level(&mut run, &path);
                    if let Ok(mut answers) = answers.lock() {
                        answers.insert(path, (std::time::Instant::now(), level));
                    }
                }
                asking.store(false, Ordering::Release);
            });
        }
        level
    }
}
/// The header's background BlueZ reads (v7.8 ticket 84).
static LEVELS: std::sync::LazyLock<Levels> = std::sync::LazyLock::new(|| Levels::new(run_program));
/// v7.8 ticket 81: when the driver reports no level and the controller is on Bluetooth,
/// BlueZ's level for its address (`uniq`), from `level` (given the device's object path on
/// each adapter). A malformed address or no level leaves `power` as it was.
pub fn bluez_power(
    power: PowerInfo,
    sys: &std::path::Path,
    name: &str,
    vendor: u16,
    product: u16,
    level: &mut dyn FnMut(&[String]) -> Option<u8>,
) -> PowerInfo {
    // With no `power_supply` (xpadneo 7), gilrs-core 0.6.8 says Wired, not Unknown
    // (src/platform/linux/gamepad.rs:979); on Bluetooth both mean "no level".
    if !matches!(power, PowerInfo::Unknown | PowerInfo::Wired) || crate::emulated().is_some() {
        return power;
    }
    let Some((dir, 0x05)) = input_dir(sys, name, vendor, product) else {
        return power;
    };
    let address = std::fs::read_to_string(dir.join("uniq"))
        .unwrap_or_default()
        .trim()
        .to_uppercase();
    if !crate::actions::bluetooth_address(&address) {
        return power;
    }
    let mut adapters = std::fs::read_dir(sys.join("class/bluetooth"))
        .map(|d| {
            d.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    adapters.retain(|a| {
        a.strip_prefix("hci")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    });
    adapters.sort();
    let device = address.replace(':', "_");
    let paths = (adapters.iter())
        .map(|adapter| format!("/org/bluez/{adapter}/dev_{device}"))
        .collect::<Vec<_>>();
    level(&paths).map_or(power, PowerInfo::Discharging)
}
/// Each path read now, in turn, through `run`: for one-shot commands (doctor, describe).
fn read_now(mut run: Runner) -> impl FnMut(&[String]) -> Option<u8> {
    move |paths| paths.iter().find_map(|path| read_level(&mut run, path))
}
/// v7.8 ticket 82: where the battery shown (`shown`, after the BlueZ fallback) comes from, or
/// why there is none, for `doctor --all`. `driver` is what gilrs read; never guessed.
pub fn battery_source(driver: PowerInfo, shown: PowerInfo, link: Option<Link>) -> String {
    let level = |power| power_parts(power, None).pop();
    match (level(driver), level(shown), link) {
        (Some(level), _, _) => format!("the driver reports {level}"),
        (None, Some(level), _) => format!(
            "the driver publishes none; BlueZ reports {}",
            level.trim_start_matches("battery ")
        ),
        (None, None, Some(Link::Usb)) => "wired (no battery reported)".into(),
        (None, None, Some(Link::Bluetooth)) if crate::emulated().is_some() => {
            "unavailable: the driver publishes no battery; an emulated run doesn't ask BlueZ".into()
        }
        (None, None, Some(Link::Bluetooth)) => {
            "unavailable: the driver publishes no battery and BlueZ reports none".into()
        }
        (None, None, _) => "unavailable: the driver publishes no battery".into(),
    }
}
/// A controller as `/sys` names it: its kernel name, vendor and product.
#[derive(PartialEq)]
struct Ids(String, u16, u16);
impl Ids {
    fn of(pad: gilrs::Gamepad<'_>) -> Self {
        Self(
            pad.os_name().to_owned(),
            pad.vendor_id().unwrap_or(0),
            pad.product_id().unwrap_or(0),
        )
    }
}
/// v9 ticket 128: the battery from the driver as gilrs-core 0.6.8 reads it (`power_info` in
/// src/platform/linux/gamepad.rs), but by path, so a thread without the controller can.
fn read_driver_power(sys: &std::path::Path, ids: &Ids) -> PowerInfo {
    let supply = input_dir(sys, &ids.0, ids.1, ids.2)
        .and_then(|(dir, _)| std::fs::read_dir(dir.join("device/power_supply")).ok())
        .and_then(|mut supplies| supplies.next()?.ok())
        .map(|supply| supply.path());
    let Some(supply) = supply.filter(|s| s.join("capacity").exists() && s.join("status").exists())
    else {
        return PowerInfo::Wired;
    };
    let Ok(level) = input_text(&supply, "capacity").parse() else {
        return PowerInfo::Unknown;
    };
    match input_text(&supply, "status").as_str() {
        "Charging" => PowerInfo::Charging(level),
        "Discharging" => PowerInfo::Discharging(level),
        "Full" | "Not charging" => PowerInfo::Charged,
        _ => PowerInfo::Unknown,
    }
}
/// A controller's link, driver, battery and profile, as the header and doctor show them, and
/// where its battery comes from (v7.8 ticket 82). `wait`: read BlueZ now (one-shot commands);
/// else its last background answer, so the session loop never waits (v7.8 ticket 84).
/// `driver_power`: the battery as gilrs reads it from the driver.
fn details(ids: &Ids, driver_power: PowerInfo, wait: bool) -> (Vec<String>, String) {
    let sys = std::path::Path::new("/sys");
    let ids = (ids.0.as_str(), ids.1, ids.2);
    let (link, driver) = link_at(sys, ids.0, ids.1, ids.2);
    let profile = profile_at(sys, ids.0, ids.1, ids.2);
    let mut level: Box<dyn FnMut(&[String]) -> Option<u8>> = if wait {
        Box::new(read_now(run_program()))
    } else {
        Box::new(|paths: &[String]| LEVELS.level(paths, std::time::Instant::now()))
    };
    let power = bluez_power(driver_power, sys, ids.0, ids.1, ids.2, &mut level);
    let source = battery_source(driver_power, power, link);
    let parts = [link.map(|l| l.text().to_owned()), driver]
        .into_iter()
        .flatten()
        .chain(power_parts(power, profile))
        .collect();
    (parts, source)
}
/// v7 ticket 129: which driver holds the controller now, from `bound_drivers`.
pub fn driver_in_use(bound: &[&str]) -> Option<&'static str> {
    if bound.iter().any(|d| d.starts_with("xone")) {
        Some("xone")
    } else if bound.contains(&"xpad") {
        Some("xpad")
    } else {
        None
    }
}
/// The ALSA card id of the controller's headset (`Headset` for xone), from
/// /proc/asound/cards; only a plain identifier is accepted.
pub fn headset_card_id(cards: &str) -> Option<String> {
    cards.lines().find_map(|line| {
        let lower = line.to_lowercase();
        if !(lower.contains("xbox") || lower.contains("xone") || lower.contains("gip")) {
            return None;
        }
        let id = line.split_once('[')?.1.split_once(']')?.0.trim();
        (!id.is_empty()
            && id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'))
        .then(|| id.to_owned())
    })
}
/// xone's modules, dependents first (its `dkms.conf`), so `modprobe -r -a` can unload them.
pub const XONE_MODULES: [&str; 9] = [
    "xone_gip_gamepad",
    "xone_gip_headset",
    "xone_gip_chatpad",
    "xone_gip_madcatz_strat",
    "xone_gip_madcatz_glam",
    "xone_gip_pdp_jaguar",
    "xone_wired",
    "xone_dongle",
    "xone_gip",
];
/// VibeConsole's own modprobe file: present only while xpad is chosen over an installed xone.
pub const DRIVER_FILE: &str = "vibeconsole-xbox-driver.conf";
/// xone's blacklist (its `install.sh`), set aside while xpad is chosen.
pub const XONE_FILE: &str = "xone-blacklist.conf";
const XONE_OFF: &str = "xone-blacklist.conf.vibeconsole-off";
/// v7 ticket 129, run as root (`pkexec vibeconsole xbox-driver <xpad|xone>`). First the
/// controller is unbound from the old driver (its sound card goes with it, so PipeWire lets
/// go), then the new driver is loaded and bound to it, and only then is the choice saved so
/// it survives a reboot: modprobe's `blacklist` stops only automatic loading, so xpad writes
/// `DRIVER_FILE` (blacklisting xone) and sets xone's own blacklist of xpad aside; xone undoes
/// both. Unloading the old modules is best effort: one still in use stays loaded, bound to
/// nothing. A failed load binds the controller back to the old driver. `etc` is
/// /etc/modprobe.d, `usb` /sys/bus/usb/drivers, `loaded` the text of /proc/modules. Never
/// installs, builds or signs a driver. Errors name their stage. v7.9 ticket 70: xpad is
/// refused while the xone dongle holds an interface (the dongle works only with xone).
/// v7.9 ticket 279: `log` gets one line per stage before it runs, then the result or error,
/// so after a freeze the journal shows the last stage reached. Lines name the stage and the
/// driver only; `log` can't fail the switch.
pub fn switch_driver(
    driver: &str,
    etc: &std::path::Path,
    usb: &std::path::Path,
    loaded: &str,
    xone_installed: bool,
    run: &mut dyn FnMut(&[&str]) -> crate::Result<String>,
    log: &mut dyn FnMut(&str),
) -> crate::Result<String> {
    if !matches!(driver, "xpad" | "xone") {
        return Err("xbox-driver: choose xpad or xone".into());
    }
    let mut stage = |line: &str| log(&format!("Xbox driver switch to {driver}: {line}"));
    let result = switch_stages(driver, etc, usb, loaded, xone_installed, run, &mut stage);
    match &result {
        Ok(done) => stage(&format!("read back: {done}")),
        Err(error) => stage(&format!("failed: {error}")),
    }
    result
}
fn switch_stages(
    driver: &str,
    etc: &std::path::Path,
    usb: &std::path::Path,
    loaded: &str,
    xone_installed: bool,
    run: &mut dyn FnMut(&[&str]) -> crate::Result<String>,
    stage: &mut dyn FnMut(&str),
) -> crate::Result<String> {
    if driver == "xone" && !xone_installed {
        return Err("xbox-driver: unavailable: xone isn't installed (github.com/dlundqvist/xone; install it yourself)".into());
    }
    let bound = |dir: &str| {
        let mut interfaces = std::fs::read_dir(usb.join(dir))
            .map(|entries| {
                entries
                    .flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .filter(|name| name.contains(':'))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        interfaces.sort();
        interfaces
    };
    // v7.9 ticket 70: the xone dongle has no xpad driver; refuse before anything changes.
    if driver == "xpad" && !bound("xone-dongle").is_empty() {
        return Err("xbox-driver: link: unavailable while the USB dongle is in use: it works only with xone, and xpad would turn it off; nothing changed".into());
    }
    // v7.9 ticket 132: nor xone, when only the dongle is in use: it already runs on xone.
    if driver == "xone" && !bound("xone-dongle").is_empty() && bound("xpad").is_empty() {
        return Err("xbox-driver: link: the USB dongle already runs on xone and no controller is on xpad: nothing to switch; nothing changed".into());
    }
    let (old, from, to, module) = if driver == "xpad" {
        ("xone", "xone-wired", "xpad", "xpad")
    } else {
        ("xpad", "xpad", "xone-wired", "xone_wired")
    };
    let interfaces = bound(from);
    let attach = |dir: &str, file: &str| {
        for interface in &interfaces {
            std::fs::write(usb.join(dir).join(file), interface)?;
        }
        std::io::Result::Ok(())
    };
    let names = interfaces.join(", ");
    stage(&format!("unbind {names} from {from}"));
    attach(from, "unbind").map_err(|e| format!("xbox-driver: unbind: {e}"))?;
    stage(&format!("load {module}"));
    if let Err(e) = run(&["modprobe", module]) {
        stage(&format!("rebind {names} to {from}"));
        let back = match attach(from, "bind") {
            Ok(()) => format!("the controller is back on {old}"),
            Err(_) => "replug the controller".to_owned(),
        };
        return Err(format!("xbox-driver: load: {e}; {back}").into());
    }
    // Loading binds a free controller; an already loaded driver needs telling.
    stage(&format!("bind {names} to {to}"));
    for interface in &interfaces {
        if !usb.join(to).join(interface).exists() {
            let _ = std::fs::write(usb.join(to).join("bind"), interface);
        }
    }
    let loaded = loaded
        .lines()
        .filter_map(|l| l.split_whitespace().next())
        .collect::<Vec<_>>();
    let mut unload = vec!["modprobe", "-r", "-a"];
    if driver == "xpad" {
        unload.extend(XONE_MODULES.iter().filter(|m| loaded.contains(m)));
    } else if loaded.contains(&"xpad") {
        unload.push("xpad");
    }
    if unload.len() > 3 {
        stage(&format!("unload {}", unload[3..].join(" ")));
    }
    let note = if unload.len() > 3 && run(&unload).is_err() {
        format!("; some {old} modules stay loaded until a reboot (they hold nothing)")
    } else {
        String::new()
    };
    let save = |e: std::io::Error| format!("xbox-driver: save: {e}");
    stage(&format!("save in {}", etc.display()));
    if driver == "xpad" {
        if xone_installed {
            crate::actions::write_atomic(
                &etc.join(DRIVER_FILE),
                "# Written by VibeConsole (Settings -> Xbox tuning -> Xbox driver: xpad).\n\
                 blacklist xone_wired\nblacklist xone_dongle\nblacklist xone_gip\n",
            )
            .map_err(|e| format!("xbox-driver: save: {e}"))?;
        }
        if etc.join(XONE_FILE).exists() {
            std::fs::rename(etc.join(XONE_FILE), etc.join(XONE_OFF)).map_err(save)?;
        }
    } else {
        if etc.join(XONE_OFF).exists() {
            std::fs::rename(etc.join(XONE_OFF), etc.join(XONE_FILE)).map_err(save)?;
        }
        match std::fs::remove_file(etc.join(DRIVER_FILE)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(save(e).into()),
            _ => {}
        }
    }
    // v7.9 ticket 243: read back what the new driver holds; never "switched" when it didn't
    // take the controller (seen 10 Dec 2026: xone_wired loaded, no client until a replug).
    let held = bound(to);
    let missing = (interfaces.iter())
        .filter(|i| !held.contains(i))
        .map(String::as_str)
        .collect::<Vec<_>>();
    if held.is_empty() || !missing.is_empty() {
        let holds = if held.is_empty() {
            "nothing".to_owned()
        } else {
            held.join(", ")
        };
        let not = match missing.is_empty() {
            true => String::new(),
            false if held.is_empty() => format!(" (the controller is {})", missing.join(", ")),
            false => format!(", not {}", missing.join(", ")),
        };
        return Ok(format!(
            "Asked for {driver} (saved for the next replug and reboot), but {to} holds {holds}{not}, \
             read back from {}; replug the controller so {driver} picks it up{note}",
            usb.join(to).display()
        ));
    }
    // v7.9 ticket 245: xone bound the interfaces but the controller may not announce itself
    // (no GIP client, seen 10 Dec 2026). Re-enumerate its own USB device, as a replug would.
    if driver == "xone" && !gip_client(usb, to, &held, ANNOUNCE_TRIES) {
        let devices = usb.parent().unwrap_or(usb).join("devices");
        let mut ports = (held.iter())
            .filter_map(|i| i.split(':').next())
            .filter(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit() || "-.".contains(c)))
            .collect::<Vec<_>>();
        ports.dedup();
        let missing = format!(
            "{to} holds {} but no controller announced itself; replug the controller{note}",
            held.join(", ")
        );
        for &port in &ports {
            stage(&format!("re-enumerate USB device {port}"));
            let authorized = devices.join(port).join("authorized");
            let off = std::fs::write(&authorized, "0");
            let _ = run(&["udevadm", "settle", "--timeout=5"]);
            // Always authorized again, even when switching off failed.
            let on = std::fs::write(&authorized, "1");
            if let Err(e) = off.and(on) {
                return Err(format!("xbox-driver: re-enumerate: {e}; {missing}").into());
            }
            let _ = run(&["udevadm", "settle", "--timeout=5"]);
        }
        if gip_client(usb, to, &held, ANNOUNCE_TRIES) {
            return Ok(format!(
                "Xbox driver switched to {driver} (the controller was re-enumerated so {driver} picked it up){note}"
            ));
        }
        // v7.9 ticket 296: re-enumerating wasn't enough (13 Dec 2026, CLI and page): switch the
        // controller's own hub port off and on, as a replug would (the kernel's port `disable`;
        // power too, on hubs that switch it). Always switched on again.
        // Every way out is Ok: xone is loaded, bound and saved by now, so a port that can't
        // be switched is named, never "not switched".
        let asked = format!("Asked for {driver} (saved)");
        let mut cycled = Vec::new();
        for &port in &ports {
            let Some(dir) = hub_port(&devices, port).filter(|d| d.join("disable").exists()) else {
                stage(&format!(
                    "USB port of {port}: no port control here; skipped"
                ));
                continue;
            };
            let name = dir
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let disable = dir.join("disable");
            stage(&format!("switch USB port {name} off and on"));
            if let Err(e) = std::fs::write(&disable, "1") {
                return Ok(format!(
                    "{asked}, re-enumerated the controller, but {missing} (its USB port {name} \
                     couldn't be switched off: {e})"
                ));
            }
            let _ = run(&["udevadm", "settle", "--timeout=5"]);
            // Off long enough for the controller to notice, as a replug would.
            std::thread::sleep(PORT_OFF);
            // Always switched on again: a port left off stays off across a replug.
            let mut on = std::fs::write(&disable, "0");
            for _ in 0..2 {
                if on.is_ok() {
                    break;
                }
                let _ = run(&["udevadm", "settle", "--timeout=5"]);
                on = std::fs::write(&disable, "0");
            }
            if let Err(e) = on {
                stage(&format!("USB port {name} stays off: {e}"));
                return Ok(format!(
                    "{asked}, but its USB port {name} is still switched off ({e}), so a replug \
                     won't bring the controller back: as root, write 0 to {}, or restart the \
                     computer",
                    disable.display()
                ));
            }
            let _ = run(&["udevadm", "settle", "--timeout=5"]);
            cycled.push((port, name));
        }
        if cycled.is_empty() {
            return Ok(format!(
                "{asked}, re-enumerated the controller, but {missing}"
            ));
        }
        stage("wait for the controller to announce itself");
        if !gip_client(usb, to, &held, PORT_TRIES) {
            // A hub that only disconnects (no power switching) may not see it come back.
            let gone = (cycled.iter())
                .filter(|(port, _)| !devices.join(port).exists())
                .map(|(_, name)| name.as_str())
                .collect::<Vec<_>>();
            return Ok(match gone.is_empty() {
                true => format!("{asked}, switched its USB port off and on, but {missing}"),
                false => format!(
                    "{asked}, switched its USB port {} off and on, but the controller didn't \
                     come back on it; replug the controller{note}",
                    gone.join(", ")
                ),
            });
        }
        return Ok(format!(
            "Xbox driver switched to {driver} (its USB port was switched off and on so {driver} picked the controller up){note}"
        ));
    }
    Ok(format!("Xbox driver switched to {driver}{note}"))
}
/// v7.9 ticket 245: tries of 100 ms for the controller to announce itself (2 s); ticket 296:
/// after its port was switched off and on, 8 s (it enumerates again first). Short in tests.
const ANNOUNCE_TRIES: u32 = if cfg!(test) { 2 } else { 20 };
const PORT_TRIES: u32 = if cfg!(test) { 2 } else { 80 };
/// v7.9 ticket 296: how long the controller's port stays off before it is switched on again.
const PORT_OFF: std::time::Duration =
    std::time::Duration::from_millis(if cfg!(test) { 0 } else { 1000 });
/// v7.9 ticket 296: the hub port a USB device (`3-4.1`, or `3-4` on a root hub) is plugged
/// into, under `devices` (/sys/bus/usb/devices): `3-4:1.0/3-4-port1`, `3-0:1.0/usb3-port4`.
pub fn hub_port(devices: &std::path::Path, device: &str) -> Option<std::path::PathBuf> {
    let (hub, port) = match device.rsplit_once('.') {
        Some((hub, port)) => (hub.to_owned(), port),
        None => {
            let (bus, port) = device.split_once('-')?;
            (format!("{bus}-0"), port)
        }
    };
    if !port.chars().all(|c| c.is_ascii_digit()) || port.is_empty() {
        return None;
    }
    let name = match hub.strip_suffix("-0") {
        Some(bus) => format!("usb{bus}-port{port}"),
        None => format!("{hub}-port{port}"),
    };
    Some(devices.join(format!("{hub}:1.0")).join(name))
}
/// v7.9 ticket 245: whether a GIP client (`gip0/gip0.0`) sits under any of these interfaces of
/// `driver` in `usb` (/sys/bus/usb/drivers), waiting up to `tries` × 100 ms to announce.
fn gip_client(usb: &std::path::Path, driver: &str, interfaces: &[String], tries: u32) -> bool {
    let gip = |dir: &std::path::Path| {
        (std::fs::read_dir(dir).into_iter().flatten().flatten())
            .filter(|e| e.file_name().to_string_lossy().starts_with("gip"))
            .map(|e| e.path())
            .collect::<Vec<_>>()
    };
    for _ in 0..tries {
        let found = interfaces.iter().any(|i| {
            gip(&usb.join(driver).join(i)).iter().any(|adapter| {
                (gip(adapter).iter()).any(|c| {
                    c.file_name()
                        .is_some_and(|n| n.to_string_lossy().contains('.'))
                })
            })
        });
        if found {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    false
}
/// v7 ticket 130: VibeConsole's udev rule that lets the `input` group (the user is in it to
/// read controllers) write xone's controller light. udev runs `RUN+=` programs with the
/// device's sysfs path in `%p` (udev(7)); the same pattern as github.com/medusalix/xone's
/// "LED control" rule and ublue-os/bazzite#5315.
pub const LIGHT_RULE_FILE: &str = "70-vibeconsole-xbox-light.rules";
pub const LIGHT_RULE: &str = "# Written by VibeConsole (Settings -> Xbox tuning -> Install the light rule).\n\
ACTION==\"add\", SUBSYSTEM==\"leds\", KERNEL==\"gip*\", \
RUN+=\"/usr/bin/chgrp input /sys%p/mode /sys%p/brightness\", \
RUN+=\"/usr/bin/chmod g+w /sys%p/mode /sys%p/brightness\"\n";
/// v7 ticket 130, run as root (`pkexec vibeconsole xbox-light-rule <install|remove>`): writes
/// or removes only VibeConsole's own rule in `rules` (/etc/udev/rules.d), then reloads udev
/// and replays the `leds` add events so it applies without a replug. Errors name the stage.
pub fn light_rule(
    action: &str,
    rules: &std::path::Path,
    run: &mut dyn FnMut(&[&str]) -> crate::Result<String>,
) -> crate::Result<String> {
    let file = rules.join(LIGHT_RULE_FILE);
    match action {
        "install" => crate::actions::write_atomic(&file, LIGHT_RULE)
            .map_err(|e| format!("xbox-light-rule: save: {e}"))?,
        "remove" => match std::fs::remove_file(&file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(format!("xbox-light-rule: save: {e}").into());
            }
            _ => {}
        },
        _ => return Err("xbox-light-rule: choose install or remove".into()),
    }
    run(&["udevadm", "control", "--reload"])
        .map_err(|e| format!("xbox-light-rule: reload: {e}"))?;
    run(&[
        "udevadm",
        "trigger",
        "--subsystem-match=leds",
        "--action=add",
    ])
    .map_err(|e| format!("xbox-light-rule: apply: {e}"))?;
    Ok(format!(
        "Xbox light rule {}",
        if action == "install" {
            "installed"
        } else {
            "removed"
        }
    ))
}
/// Whether VibeConsole's light rule is installed.
pub fn light_rule_installed() -> bool {
    std::path::Path::new("/etc/udev/rules.d")
        .join(LIGHT_RULE_FILE)
        .exists()
}
/// v7.9 ticket 244: where the password-free driver switch lives: a root-owned folder (the
/// user can't replace what runs as root) and polkit's actions folder.
pub const HELPER_DIR: &str = "/usr/local/libexec/vibeconsole";
pub const HELPER_POLICY: &str = "/usr/share/polkit-1/actions/org.vibeconsole.xbox-driver.policy";
/// The helper pkexec runs without a password: [`HELPER_DIR`]`/xbox-driver`.
pub fn driver_helper_path() -> std::path::PathBuf {
    std::path::Path::new(HELPER_DIR).join("xbox-driver")
}
/// Whether the password-free switch is set up: the policy and its helper are both there.
pub fn driver_helper_installed() -> bool {
    std::path::Path::new(HELPER_POLICY).exists() && driver_helper_path().exists()
}
/// v7.9 ticket 278: whether the helper's copy of VibeConsole in `dir` differs from the
/// `installed` one, read by comparing their contents (never a version string).
pub fn driver_helper_stale(
    installed: &std::path::Path,
    dir: &std::path::Path,
) -> std::io::Result<bool> {
    Ok(std::fs::read(installed)? != std::fs::read(dir.join("vibeconsole"))?)
}
/// v7.9 ticket 290: only the installed VibeConsole sets up, refreshes or removes the helper
/// (each copies or names the running program). Paths are compared resolved (a symlinked home
/// or install). A running file replaced since it started (Linux: "… (deleted)") is refused.
pub fn installed_program(
    running: &std::path::Path,
    installed: &std::path::Path,
) -> std::io::Result<()> {
    if running.to_string_lossy().ends_with(" (deleted)") {
        return Err(std::io::Error::other(
            "this VibeConsole was replaced since it started; restart it, then come back",
        ));
    }
    let resolved = |path: &std::path::Path| std::fs::canonicalize(path).ok();
    if resolved(running).is_none() || resolved(running) != resolved(installed) {
        return Err(std::io::Error::other(format!(
            "this is {}, not the installed {}; open the installed one",
            running.display(),
            installed.display()
        )));
    }
    Ok(())
}
/// v7.9 ticket 278: doctor's line for the password-free driver switch.
pub fn driver_helper_line(
    installed: bool,
    stale: impl FnOnce() -> std::io::Result<bool>,
) -> String {
    if !installed {
        return "Password-free Xbox driver switch: not set up (each switch asks for your password)"
            .into();
    }
    match stale() {
        Ok(false) => {
            "Password-free Xbox driver switch: on (its copy matches this VibeConsole)".into()
        }
        Ok(true) => {
            "Password-free Xbox driver switch: out of date: its copy of VibeConsole differs \
                     from the installed one; refresh it in 7 Xbox › Xbox driver"
                .into()
        }
        Err(e) => format!(
            "Password-free Xbox driver switch: file I/O: its copy couldn't be compared with this \
             VibeConsole: {e}"
        ),
    }
}
/// v7.9 ticket 244, run as root (`pkexec vibeconsole xbox-driver-helper <install|remove>`):
/// install copies `exe` into `dir` with a helper that runs only that copy's `xbox-driver xpad`
/// or `xbox-driver xone`, then writes `policy`: polkit lets an active local session run exactly
/// that helper without a password (pkexec checks no arguments, so the helper checks them).
/// The policy is written last; a failure removes whatever was written, except (ticket 278) on
/// a refresh of a switch already set up: every file is replaced whole, so the old one keeps
/// working. Remove deletes all three. Errors name the stage.
pub fn driver_helper(
    action: &str,
    exe: &std::path::Path,
    dir: &std::path::Path,
    policy: &std::path::Path,
) -> crate::Result<String> {
    use std::os::unix::fs::PermissionsExt;
    let copy = dir.join("vibeconsole");
    let helper = dir.join("xbox-driver");
    // Every file is tried, the policy first; the first error is the one named.
    let remove = || {
        let mut first = Ok(());
        for file in [policy, &helper, &copy] {
            if let Err(e) = std::fs::remove_file(file)
                && e.kind() != std::io::ErrorKind::NotFound
                && first.is_ok()
            {
                first = Err(e);
            }
        }
        let _ = std::fs::remove_dir(dir);
        first
    };
    match action {
        "install" => {}
        "remove" => {
            remove().map_err(|e| format!("xbox-driver-helper: remove: {e}"))?;
            return Ok("Password-free Xbox driver switch removed".into());
        }
        _ => return Err("xbox-driver-helper: choose install or remove".into()),
    }
    let refresh = policy.exists() && helper.exists() && copy.exists();
    let mut staged = copy.as_os_str().to_owned();
    staged.push(".vibeconsole-tmp");
    let executable = |path: &std::path::Path| {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
    };
    let written = (|| -> std::result::Result<(), (&str, std::io::Error)> {
        std::fs::create_dir_all(dir).map_err(|e| ("folder", e))?;
        executable(dir).map_err(|e| ("folder", e))?;
        std::fs::copy(exe, &staged).map_err(|e| ("copy", e))?;
        executable(staged.as_ref()).map_err(|e| ("copy", e))?;
        std::fs::rename(&staged, &copy).map_err(|e| ("copy", e))?;
        let script = format!(
            "#!/bin/sh\n# Written by VibeConsole (7 Xbox › Xbox driver › Switch without a password).\n\
             # pkexec runs it as root without a password, so it takes nothing but xpad or xone.\n\
             case \"$#:$1\" in\n  1:xpad|1:xone) exec '{}' xbox-driver \"$1\" ;;\nesac\n\
             echo 'xbox-driver: choose xpad or xone' >&2\nexit 2\n",
            copy.display()
        );
        crate::actions::write_atomic(&helper, &script)
            .map_err(|e| ("helper", std::io::Error::other(e.to_string())))?;
        executable(&helper).map_err(|e| ("helper", e))?;
        let xml = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE policyconfig PUBLIC\n \
             \"-//freedesktop//DTD PolicyKit Policy Configuration 1.0//EN\"\n \
             \"http://www.freedesktop.org/standards/PolicyKit/1/policyconfig.dtd\">\n\
             <!-- Written by VibeConsole (7 Xbox › Xbox driver › Switch without a password). -->\n\
             <policyconfig>\n  <vendor>VibeConsole</vendor>\n  <action id=\"org.vibeconsole.xbox-driver\">\n    \
             <description>Switch the Xbox controller's driver (xpad or xone)</description>\n    \
             <message>Switching the Xbox controller's driver</message>\n    <defaults>\n      \
             <allow_any>no</allow_any>\n      <allow_inactive>no</allow_inactive>\n      \
             <allow_active>yes</allow_active>\n    </defaults>\n    \
             <annotate key=\"org.freedesktop.policykit.exec.path\">{}</annotate>\n  </action>\n</policyconfig>\n",
            helper.display()
        );
        crate::actions::write_atomic(policy, &xml)
            .map_err(|e| ("policy", std::io::Error::other(e.to_string())))
    })();
    if let Err((stage, e)) = written {
        if refresh {
            let _ = std::fs::remove_file(&staged);
            return Err(format!(
                "xbox-driver-helper: {stage}: {e}; the switch set up before still works"
            )
            .into());
        }
        let _ = remove();
        return Err(format!("xbox-driver-helper: {stage}: {e}; nothing was set up").into());
    }
    Ok(match refresh {
        true => "Password-free Xbox driver switch refreshed",
        false => "Password-free Xbox driver switch installed",
    }
    .into())
}
/// Whether xone's modules are installed for the running kernel (`modinfo` finds them).
pub fn xone_installed(run: &mut dyn FnMut(&[&str]) -> crate::Result<String>) -> bool {
    run(&["modinfo", "-n", "xone_wired"]).is_ok_and(|path| !path.trim().is_empty())
}

/// Runs a program with fixed arguments and returns its output; injected in tests.
pub type Runner = Box<dyn FnMut(&[&str]) -> crate::Result<String> + Send>;
/// The real runner: one argument per value, never a shell. A failure names the program.
pub fn run_program() -> Runner {
    Box::new(|args: &[&str]| run_with_input(args, None))
}
/// [`run_program`]'s runner; `input` goes to the program's standard input, where the process
/// list can't show it (v9 ticket 98).
pub fn run_with_input(args: &[&str], input: Option<&str>) -> crate::Result<String> {
    use std::io::Write;
    use std::process::Stdio;
    let (program, rest) = args.split_first().ok_or("no program")?;
    let mut child = crate::program(program)
        .args(rest)
        .stdin(input.map_or_else(Stdio::null, |_| Stdio::piped()))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{program}: {e}"))?;
    let stdin = child.stdin.take();
    // On its own thread: a program may answer before it has read everything. One that stops
    // reading early says why with its status.
    let output = std::thread::scope(|scope| {
        scope.spawn(move || {
            if let (Some(mut stdin), Some(input)) = (stdin, input) {
                let _ = stdin.write_all(input.as_bytes());
            }
        });
        child.wait_with_output()
    })
    .map_err(|e| format!("{program}: {e}"))?;
    if !output.status.success() {
        // A refusal some programs print on stdout (Orca's JSON) is kept when stderr is empty.
        let err = String::from_utf8_lossy(if output.stderr.is_empty() {
            &output.stdout
        } else {
            &output.stderr
        });
        return Err(format!("{program}: {}", err.trim()).into());
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Run the already-confirmed driver switch, waiting for its authentication agent.
pub fn run_driver_switch(args: &[String], cancelled: &impl Fn() -> bool) -> crate::Result<String> {
    let output = crate::actions::dispatch_bytes(
        crate::program("pkexec"),
        args,
        cancelled,
        65536,
        std::time::Duration::MAX,
    )?;
    Ok(String::from_utf8_lossy(&output).into_owned())
}

/// v7 ticket 108: the controller headset's PipeWire nodes and the configured defaults,
/// read from `pw-dump`. Nodes are found by their ALSA card name (xone's card is "Microsoft
/// Xbox Headset"); ids are only used as `wpctl` arguments.
#[derive(Debug, Default, PartialEq)]
pub struct AudioGraph {
    /// (id, node.name) of the controller's sink, then its source.
    pub headset: [Option<(u32, String)>; 2],
    /// `default.configured.audio.sink` and `.source` node names; None when not configured.
    pub configured: [Option<String>; 2],
    /// Every audio sink and source's (id, node.name), to find a remembered default again.
    pub nodes: Vec<(u32, String)>,
}
pub fn audio_graph(pw_dump: &str) -> AudioGraph {
    let mut graph = AudioGraph::default();
    let Ok(serde_json::Value::Array(objects)) = serde_json::from_str(pw_dump) else {
        return graph;
    };
    for object in &objects {
        let props = &object["info"]["props"];
        let kind = object["type"].as_str().unwrap_or_default();
        if kind.ends_with(":Node") {
            let slot = match props["media.class"].as_str() {
                Some("Audio/Sink") => 0,
                Some("Audio/Source") => 1,
                _ => continue,
            };
            let (Some(id), Some(name)) = (object["id"].as_u64(), props["node.name"].as_str())
            else {
                continue;
            };
            let Ok(id) = u32::try_from(id) else { continue };
            graph.nodes.push((id, name.to_owned()));
            let card = props["alsa.card_name"].as_str().unwrap_or_default();
            if card.to_lowercase().contains("xbox") && graph.headset[slot].is_none() {
                graph.headset[slot] = Some((id, name.to_owned()));
            }
        } else if kind.ends_with(":Metadata") && object["props"]["metadata.name"] == "default" {
            for entry in object["metadata"].as_array().into_iter().flatten() {
                let slot = match entry["key"].as_str() {
                    Some("default.configured.audio.sink") => 0,
                    Some("default.configured.audio.source") => 1,
                    _ => continue,
                };
                graph.configured[slot] = entry["value"]["name"].as_str().map(str::to_owned);
            }
        }
    }
    graph
}

/// v7 ticket 108: "Use the controller headset". While the option is on and the headset's
/// nodes exist, they are the default speaker and mic; the defaults from before come back
/// when it's unplugged, the option goes off, or VibeConsole quits (drop).
pub struct HeadsetAudio {
    run: Runner,
    /// The configured defaults from before; Some while VibeConsole holds the headset.
    previous: Option<[Option<String>; 2]>,
    /// (option, card present) at the last `follow`, so a failure isn't retried each tick.
    seen: Option<(bool, bool)>,
}
impl HeadsetAudio {
    pub fn new(run: Runner) -> Self {
        Self {
            run,
            previous: None,
            seen: None,
        }
    }
    pub fn holding(&self) -> bool {
        self.previous.is_some()
    }
    fn graph(&mut self) -> crate::Result<AudioGraph> {
        let dump = (self.run)(&["pw-dump"]).map_err(|e| format!("headset audio: read: {e}"))?;
        Ok(audio_graph(&dump))
    }
    fn set_default(&mut self, id: u32) -> crate::Result<()> {
        (self.run)(&["wpctl", "set-default", &id.to_string()])
            .map(drop)
            .map_err(|e| format!("headset audio: set default: {e}").into())
    }
    /// Makes the controller's speaker and mic the defaults, remembering the ones before.
    pub fn use_headset(&mut self) -> crate::Result<()> {
        let graph = self.graph()?;
        let [Some(sink), Some(source)] = &graph.headset else {
            return Err(
                "Xbox headset audio: unavailable: no controller audio device in \
                        PipeWire (needs xone and a headset in the controller)"
                    .into(),
            );
        };
        let (sink, source) = (sink.0, source.0);
        if self.previous.is_none() {
            self.previous = Some(graph.configured);
        }
        self.set_default(sink)?;
        self.set_default(source)
    }
    /// Puts back the defaults from before; nothing when VibeConsole holds nothing. A default
    /// that was never configured is cleared; one whose device is gone is left to WirePlumber.
    pub fn restore(&mut self) -> crate::Result<()> {
        let Some(previous) = self.previous.take() else {
            return Ok(());
        };
        let graph = self.graph()?;
        for (slot, name) in previous.into_iter().enumerate() {
            match name {
                None => {
                    (self.run)(&["wpctl", "clear-default", &slot.to_string()])
                        .map_err(|e| format!("headset audio: clear default: {e}"))?;
                }
                Some(name) => {
                    if let Some((id, _)) = graph.nodes.iter().find(|(_, n)| *n == name) {
                        self.set_default(*id)?;
                    }
                }
            }
        }
        Ok(())
    }
    /// Each status refresh: `wanted` is the option, `present` whether the controller's audio
    /// card is listed. Acts only when one of them changes, so a failure isn't repeated.
    pub fn follow(&mut self, wanted: bool, present: bool) -> crate::Result<()> {
        let changed = self.seen != Some((wanted, present));
        self.seen = Some((wanted, present));
        if self.holding() && !(wanted && present) {
            return self.restore();
        }
        if wanted && present && !self.holding() && changed {
            return self.use_headset();
        }
        Ok(())
    }
}
impl Drop for HeadsetAudio {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}
/// Whether ALSA lists the controller's audio card (xone's "Microsoft Xbox Headset").
pub fn headset_card(cards: &str) -> bool {
    cards.lines().any(|line| {
        let line = line.to_lowercase();
        line.contains("xbox") || line.contains("xone") || line.contains("gip")
    })
}

/// v7 ticket 22: how far the pointer moves for one step of `dt` seconds with the mouse
/// stick at `stick` (-1–1, gilrs: up is positive). Inside the dead zone nothing moves; past
/// it, speed scales from 0 to `mouse_speed` × 40 px/s at full push. `carry` keeps the
/// fractions, so slow moves aren't lost.
pub fn pointer_step(
    stick: (f32, f32),
    tuning: &crate::mappings::Tuning,
    dt: f32,
    carry: &mut (f32, f32),
) -> (i32, i32) {
    let dead = f32::from(tuning.dead_zone) / 100.0;
    let push = |v: f32| {
        if v.abs() <= dead {
            0.0
        } else {
            v.signum() * (v.abs() - dead) / (1.0 - dead).max(0.01)
        }
    };
    let speed = f32::from(tuning.mouse_speed) * 40.0 * dt;
    carry.0 += push(stick.0) * speed;
    carry.1 -= push(stick.1) * speed; // screen y grows downward
    let step = (carry.0.trunc() as i32, carry.1.trunc() as i32);
    carry.0 -= step.0 as f32;
    carry.1 -= step.1 as f32;
    step
}
/// The virtual pointer the mouse stick moves (created only when Tuning turns it on).
/// v7.8 ticket 01: None in an emulated run, which records each move in `output.log`.
pub struct Pointer(Option<evdev::uinput::VirtualDevice>);
impl Pointer {
    pub fn new() -> crate::Result<Self> {
        use evdev::{AttributeSet, KeyCode, RelativeAxisCode};
        // v7.9 ticket 57: a test build never moves the real pointer (a stand-in controller's
        // mouse stick, for one).
        if crate::emulated().is_some() || cfg!(any(test, feature = "fakes")) {
            return Ok(Self(None));
        }
        let axes = AttributeSet::from_iter([RelativeAxisCode::REL_X, RelativeAxisCode::REL_Y]);
        // A button makes desktops treat it as a mouse.
        let buttons = AttributeSet::from_iter([KeyCode::BTN_LEFT]);
        let device = evdev::uinput::VirtualDevice::builder()
            .and_then(|b| {
                b.name("VibeConsole pointer")
                    .with_relative_axes(&axes)?
                    .with_keys(&buttons)?
                    .build()
            })
            .map_err(|e| format!("cannot create the pointer through /dev/uinput: {e}"))?;
        Ok(Self(Some(device)))
    }
    pub fn move_by(&mut self, (dx, dy): (i32, i32)) -> crate::Result<()> {
        use evdev::{EventType, InputEvent, RelativeAxisCode};
        if (dx, dy) == (0, 0) {
            return Ok(());
        }
        let Some(device) = &mut self.0 else {
            crate::emulated_log("output.log", &format!("pointer move {dx} {dy}"));
            return Ok(());
        };
        device.emit(&[
            InputEvent::new(EventType::RELATIVE.0, RelativeAxisCode::REL_X.0, dx),
            InputEvent::new(EventType::RELATIVE.0, RelativeAxisCode::REL_Y.0, dy),
        ])?;
        Ok(())
    }
}

/// ponytail: one held-button set for every controller; two pads pressing the same button
/// count as one. Key events by gamepad id if two-controller setups matter.
/// One input `poll` reads: a motion or a button, with its kernel stamp and the controller's
/// name.
struct Input {
    raw: Raw,
    time: std::time::SystemTime,
    name: String,
}
enum Raw {
    Motion(Motion),
    Kind(Kind),
}
/// v7.10 enhancement 18: the axes a recording names, by gilrs's names.
const AXES: [gilrs::Axis; 8] = {
    use gilrs::Axis::*;
    [
        LeftStickX,
        LeftStickY,
        LeftZ,
        RightStickX,
        RightStickY,
        RightZ,
        DPadX,
        DPadY,
    ]
};
impl Raw {
    /// v7.10 enhancement 18: this input as a recording's control and value: a button or Share
    /// 1 down and 0 up, a trigger or axis its position, `connected` 1 or 0.
    fn recorded(&self) -> Option<(String, f32)> {
        let name = |button| {
            BUTTONS
                .iter()
                .find(|(b, _)| *b == button)
                .map(|(_, n)| n.to_string())
        };
        Some(match *self {
            Raw::Motion(Motion::Trigger(button, value)) => (name(button)?, value),
            Raw::Motion(Motion::Axis(axis, value)) if AXES.contains(&axis) => {
                (format!("{axis:?}"), value)
            }
            Raw::Motion(Motion::Axis(..)) => return None,
            Raw::Kind(Kind::Pressed(button)) => (name(button)?, 1.0),
            Raw::Kind(Kind::Released(button)) => (name(button)?, 0.0),
            Raw::Kind(Kind::Share(down)) => ("Share".into(), if down { 1.0 } else { 0.0 }),
            Raw::Kind(Kind::Connected) => ("connected".into(), 1.0),
            Raw::Kind(Kind::Disconnected) => ("connected".into(), 0.0),
        })
    }
    /// A recording's control and value back as the input it was.
    #[cfg(any(test, feature = "fakes"))]
    fn replayed(control: &str, value: f32) -> Option<Raw> {
        let down = value > 0.5;
        if let Some(axis) = AXES.into_iter().find(|a| format!("{a:?}") == control) {
            return Some(Raw::Motion(Motion::Axis(axis, value)));
        }
        Some(match control {
            "Share" => Raw::Kind(Kind::Share(down)),
            "connected" if down => Raw::Kind(Kind::Connected),
            "connected" => Raw::Kind(Kind::Disconnected),
            _ => {
                let (button, _) = *BUTTONS.iter().find(|(_, n)| *n == control)?;
                match button {
                    gilrs::Button::LeftTrigger2 | gilrs::Button::RightTrigger2 => {
                        Raw::Motion(Motion::Trigger(button, value))
                    }
                    _ if down => Raw::Kind(Kind::Pressed(button)),
                    _ => Raw::Kind(Kind::Released(button)),
                }
            }
        })
    }
}
#[cfg(any(test, feature = "fakes"))]
const STAND_IN_NAME: &str = "Stand-in controller";

/// v7.9 ticket 18, from ticket 17's probe (10 Dec 2026): Share is KEY_RECORD on the
/// controller's gamepad device on USB (xpad, xone) and KEY_F12 on its own "… Keyboard" device
/// over Bluetooth (xpadneo), with the key's name as Detect shows it. Linux only: gate with the port.
const SHARE_KEYS: [(evdev::KeyCode, &str); 2] = [
    (evdev::KeyCode::KEY_RECORD, "Record"),
    (evdev::KeyCode::KEY_F12, "F12"),
];
/// Whether an input device (its name and vendor, product ids) is one of `pads`' own (named
/// after it, same ids) and one this run may read: as `crate::ours`, an emulated run reads
/// only emulators and a normal run never reads one.
fn share_device(name: &str, ids: (u16, u16), pads: &[(String, u16, u16)], emulated: bool) -> bool {
    crate::is_emulator(name) == emulated
        && pads.iter().any(|(pad, vendor, product)| {
            (*vendor, *product) == ids && name.starts_with(pad.as_str())
        })
}
/// v7.9 ticket 18: the input devices Share is read from, each with its Share key. Nothing is
/// grabbed, so the key reaches the desktop as well.
#[derive(Default)]
struct ShareKeys(Vec<(evdev::Device, evdev::KeyCode)>);
impl ShareKeys {
    /// The devices of `gilrs`'s controllers (ours only) that have a Share key. Scanned at open,
    /// on each connect or disconnect and, while none is found, as [`ShareLook`] says.
    fn open(gilrs: &gilrs::Gilrs) -> Self {
        let pads = (gilrs.gamepads())
            .filter(|(_, pad)| crate::ours(pad.os_name()))
            .filter_map(|(_, pad)| {
                Some((pad.os_name().into(), pad.vendor_id()?, pad.product_id()?))
            })
            .collect::<Vec<_>>();
        if pads.is_empty() {
            return Self::default();
        }
        let emulated = crate::emulated().is_some();
        Self(
            evdev::enumerate()
                .filter_map(|(_, device)| {
                    let id = device.input_id();
                    let ids = (id.vendor(), id.product());
                    if !share_device(device.name()?, ids, &pads, emulated) {
                        return None;
                    }
                    let keys = device.supported_keys()?;
                    let (key, _) = SHARE_KEYS.iter().find(|(key, _)| keys.contains(*key))?;
                    device.set_nonblocking(true).ok()?;
                    Some((device, *key))
                })
                .collect(),
        )
    }
    /// Share's key, as Detect names it.
    fn key(&self) -> Option<&'static str> {
        let (_, key) = self.0.first()?;
        SHARE_KEYS
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, name)| *name)
    }
    /// Share's presses and releases since the last read (key repeats skipped); a device that
    /// fails to read (unplugged) is dropped.
    fn read(&mut self, into: &mut std::collections::VecDeque<Input>) {
        self.0.retain_mut(|(device, key)| {
            let name = device.name().unwrap_or("Xbox controller").to_owned();
            match device.fetch_events() {
                Ok(events) => {
                    into.extend(
                        events
                            .filter(|e| e.event_type() == evdev::EventType::KEY)
                            .filter(|e| e.code() == key.0 && e.value() != 2)
                            .map(|e| Input {
                                raw: Raw::Kind(Kind::Share(e.value() == 1)),
                                time: e.timestamp(),
                                name: name.clone(),
                            }),
                    );
                    true
                }
                Err(error) => error.kind() == std::io::ErrorKind::WouldBlock,
            }
        });
    }
}

/// v7.9 ticket 247: how often, and how long after a connect, Share's devices are looked for
/// again while a controller is connected and none was found (xpadneo's "… Keyboard" device can
/// appear a moment after its controller; one without a Share key isn't looked for forever).
const SHARE_LOOK_EVERY: std::time::Duration = std::time::Duration::from_secs(2);
const SHARE_LOOK_FOR: std::time::Duration = std::time::Duration::from_secs(30);
/// v7.9 ticket 247: when to look for Share's devices again. A look is not a transition.
struct ShareLook {
    opened: std::time::Instant,
    last: std::time::Instant,
}
impl ShareLook {
    /// Just scanned (at open, connect or disconnect).
    fn opened(now: std::time::Instant) -> Self {
        Self {
            opened: now,
            last: now,
        }
    }
    /// Whether to look again now; when yes, it counts as the latest look.
    fn again(&mut self, now: std::time::Instant, connected: bool, found: bool) -> bool {
        let due = connected
            && !found
            && now.saturating_duration_since(self.opened) < SHARE_LOOK_FOR
            && now.saturating_duration_since(self.last) >= SHARE_LOOK_EVERY;
        if due {
            self.last = now;
        }
        due
    }
}

pub struct Pad {
    /// None only for a stand-in ([`Pad::stand_in`]): no controller is opened.
    gilrs: Option<gilrs::Gilrs>,
    /// v7.9 ticket 57: a stand-in's queued input, read instead of gilrs (test builds only).
    #[cfg(any(test, feature = "fakes"))]
    queued: Option<std::collections::VecDeque<Input>>,
    /// The rumble playing now, one for each controller that took it.
    playing: Vec<Playing>,
    /// v9 ticket 85: how a rumble reaches a controller, and a stand-in's event devices (tests).
    upload: Upload,
    #[cfg(test)]
    rumble_nodes: Option<Vec<std::path::PathBuf>>,
    /// v9 ticket 68: where VibeConsole's own Xbox driver takes trigger pulses (None for a
    /// stand-in: it never reaches a real controller), and when the last one sent is over.
    driver_socket: Option<std::path::PathBuf>,
    pulse_ends: Option<std::time::Instant>,
    /// v7.9 ticket 18: where Share is read, and its reads not yet returned.
    share: ShareKeys,
    share_read: std::collections::VecDeque<Input>,
    share_look: ShareLook,
    /// Buttons whose press was seen since the last transition.
    pub down: HashSet<Control>,
    /// Counts fresh presses, including a trigger crossing its fire point before its
    /// normal/hard action has been decided.
    pub press_serial: u64,
    pub analog: Analog,
    pub tuning: crate::mappings::Tuning,
    hard_triggers: [bool; 2],
    pulls: [TriggerPull; 2],
    trigger_transition: std::time::Instant,
    /// v9 ticket 128: a press reported up to here is dropped when read ([`Pad::drop_queued`]).
    dropped_until: Option<std::time::Instant>,
    /// v9 ticket 118: when a poll last found no report waiting; a later report is no older.
    /// Its kernel stamp can be: gilrs writes the rumble state every 50 ms, and the kernel may
    /// give the next report such a write's time (`input_event_dispose` keeps it until a SYN).
    nothing_waited: std::time::Instant,
    buffered_event: Option<gilrs::Event>,
    pending: std::vec::IntoIter<Change>,
    /// v7 ticket 76: stick gestures, timed from `opened`.
    gestures: Gestures,
    opened: std::time::Instant,
    /// v9 ticket 118: trigger pulls and stick gestures take their time from here, and the
    /// stand-in stamps its reports with it: the session's own [`Clock`].
    pub time: Clock,
    /// The kernel report time for the last edge of each button, None when it was wrong
    /// (`nothing_waited`). Detect takes press times,
    /// and combo decisions also use release times when replaying a solo gesture.
    pub button_reported_at: std::collections::HashMap<Control, Option<std::time::Instant>>,
    /// v7.8 ticket 26: while Detect's speed test runs (Some), each right-stick report's stamp,
    /// read before gilrs's filters drop small moves.
    pub reports: Option<Vec<std::time::SystemTime>>,
}
impl Pad {
    pub fn open() -> crate::Result<Self> {
        // v7.8 ticket 26: gilrs's default filters and state update run in `next_event`, so
        // Detect's speed test can count the raw reports first.
        let gilrs = gilrs::GilrsBuilder::new()
            .with_default_filters(false)
            .set_update_state(false)
            .build()
            .map_err(|e| format!("Xbox controllers unavailable: {e}"))?;
        let mut pad = Self::with(Some(gilrs));
        // An emulated run's sandbox still sees /run: it never reaches the real driver.
        pad.driver_socket = crate::emulated().is_none().then(|| DRIVER_SOCKET.into());
        pad.share = pad.gilrs.as_ref().map(ShareKeys::open).unwrap_or_default();
        Ok(pad)
    }
    fn with(gilrs: Option<gilrs::Gilrs>) -> Self {
        Self {
            gilrs,
            #[cfg(any(test, feature = "fakes"))]
            queued: None,
            playing: Vec::new(),
            upload,
            #[cfg(test)]
            rumble_nodes: None,
            driver_socket: None,
            pulse_ends: None,
            share: ShareKeys::default(),
            share_read: Default::default(),
            share_look: ShareLook::opened(std::time::Instant::now()),
            down: HashSet::new(),
            press_serial: 0,
            analog: Analog::default(),
            tuning: crate::mappings::Tuning::default(),
            hard_triggers: [false; 2],
            pulls: Default::default(),
            trigger_transition: std::time::Instant::now(),
            dropped_until: None,
            nothing_waited: std::time::Instant::now(),
            buffered_event: None,
            pending: Vec::new().into_iter(),
            gestures: Gestures::default(),
            opened: std::time::Instant::now(),
            time: Clock::default(),
            button_reported_at: std::collections::HashMap::new(),
            reports: None,
        }
    }
    /// v7.9 ticket 57: a stand-in controller for session tests. It opens nothing; its buttons
    /// and sticks are what [`Pad::stand_in_button`] and [`Pad::stand_in_axis`] queue, read by
    /// `poll` and `drain` exactly as a real controller's.
    #[cfg(any(test, feature = "fakes"))]
    pub fn stand_in() -> Self {
        let mut pad = Self::with(None);
        pad.queued = Some(Default::default());
        pad
    }
    /// The stand-in's `button` (an Xbox button control; not LT or RT, which are pulls) goes
    /// down or up.
    #[cfg(any(test, feature = "fakes"))]
    pub fn stand_in_button(&mut self, button: Control, down: bool) {
        if button.id == SHARE {
            return self.stand_in_push(Raw::Kind(Kind::Share(down)));
        }
        let (button, _) = BUTTONS[usize::from(button.id)];
        assert!(
            !matches!(
                button,
                gilrs::Button::LeftTrigger2 | gilrs::Button::RightTrigger2
            ),
            "a trigger is a pull"
        );
        let kind = if down {
            Kind::Pressed(button)
        } else {
            Kind::Released(button)
        };
        self.stand_in_push(Raw::Kind(kind));
    }
    /// The stand-in's stick (`side` 0 left, 1 right) moves to `x`, `y` (-1.0 to 1.0, up is
    /// +y).
    #[cfg(any(test, feature = "fakes"))]
    pub fn stand_in_stick(&mut self, side: usize, x: f32, y: f32) {
        use gilrs::Axis::*;
        let [ax, ay] = [[LeftStickX, LeftStickY], [RightStickX, RightStickY]][side];
        self.stand_in_push(Raw::Motion(Motion::Axis(ax, x)));
        self.stand_in_push(Raw::Motion(Motion::Axis(ay, y)));
    }
    /// v7.9 ticket 243: the stand-in disconnects (`false`) or connects again (`true`).
    #[cfg(any(test, feature = "fakes"))]
    pub fn stand_in_link(&mut self, connected: bool) {
        let kind = if connected {
            Kind::Connected
        } else {
            Kind::Disconnected
        };
        self.stand_in_push(Raw::Kind(kind));
    }
    /// v7.10 enhancement 18: one recorded Xbox line (`crate::replay::Input::Xbox`) as the
    /// stand-in's next input.
    #[cfg(any(test, feature = "fakes"))]
    pub fn stand_in_replay(&mut self, control: &str, value: f32) -> crate::Result<()> {
        let raw = Raw::replayed(control, value)
            .ok_or_else(|| format!("replay: no Xbox control {control}"))?;
        self.stand_in_push(raw);
        Ok(())
    }
    #[cfg(any(test, feature = "fakes"))]
    fn stand_in_push(&mut self, raw: Raw) {
        let input = Input {
            raw,
            time: self.time.wall(),
            name: STAND_IN_NAME.into(),
        };
        self.queued.as_mut().expect("a stand-in").push_back(input);
    }
    /// The stand-in's newest report gets a stamp `by` older than now, as a report read late or
    /// one the kernel stamped wrong (`Pad::nothing_waited`).
    #[cfg(any(test, feature = "fakes"))]
    pub fn stand_in_older(&mut self, by: std::time::Duration) {
        let queued = self.queued.as_mut().expect("a stand-in");
        queued.back_mut().expect("a queued report").time -= by;
    }
    /// v7.9 ticket 18: the key Share also sends to the desktop (Record or F12); None when no
    /// Share input was found. The stand-in is a USB controller.
    pub fn share_key(&self) -> Option<&'static str> {
        #[cfg(any(test, feature = "fakes"))]
        if self.queued.is_some() {
            return Some("Record");
        }
        self.share.key()
    }
    /// v7.8 ticket 23: whether `control` is a layer button Xbox tuning names.
    pub fn is_layer_key(&self, control: Control) -> bool {
        is_layer_key(control, &self.tuning.layers)
    }
    /// v7.9 ticket 11: the layer (2–8) `control` holds, if it is a layer button.
    pub fn layer_of(&self, control: Control) -> Option<u8> {
        layer_of(control, &self.tuning.layers)
    }
    /// The gestures the saved mappings use (v7 ticket 76).
    pub fn set_gestures(&mut self, mappings: &[Mapping]) {
        self.gestures.set(mappings, &mut self.analog);
    }
    pub fn set_hard_triggers(&mut self, mappings: &[Mapping]) {
        self.hard_triggers = [6, 7].map(|id| {
            mappings
                .iter()
                .any(|m| m.control.id == id && is_hard_trigger(m.control))
        });
    }
    /// A transition: a trigger pull or stick gesture in progress fires nothing, now or later.
    pub fn cancel_pulls_and_gestures(&mut self) {
        self.trigger_transition = self.time.now();
        self.pulls.iter_mut().for_each(TriggerPull::cancel);
        self.gestures.cancel();
        self.pending = Vec::new().into_iter();
    }
    /// A transition that changes what a press does: presses still unread fire nothing, as a
    /// pad's (`drain_midi`). Layer buttons still count, so the layer follows what is held, and
    /// so does what joins a held View or Menu, whose own mapping would fire without it.
    /// ponytail: a layer button's whole tap left unread still fires its tap; mark its press old
    /// for `layer_key_event` if that is ever seen.
    pub fn drop_queued(&mut self) {
        self.cancel_pulls_and_gestures();
        self.dropped_until = Some(self.trigger_transition);
    }
    /// gilrs's `next_event` with its default filters (dpad axes to buttons, jitter, dead
    /// zone) and state update, as gilrs does them; while a speed test runs, each right-stick
    /// report's stamp is kept first (X and Y of one report share a stamp: kept once).
    fn next_event(&mut self) -> Option<gilrs::Event> {
        use gilrs::EventType::*;
        use gilrs::ev::filter::{Filter, Jitter, axis_dpad_to_button, deadzone};
        let Self {
            gilrs: Some(gilrs),
            buffered_event,
            reports,
            ..
        } = self
        else {
            return None;
        };
        loop {
            let mut raw = buffered_event.take().or_else(|| gilrs.next_event())?;
            if let ButtonPressed(_, code) | ButtonReleased(_, code) = raw.event
                && let Some(Motion::Trigger(button, endpoint)) = trigger_motion(raw.event)
            {
                // gilrs queues the analog value after a digital edge from the same report.
                gilrs.update(&raw);
                let next = std::iter::from_fn(|| gilrs.next_event())
                    .find(|event| !matches!(event.event, ForceFeedbackEffectCompleted));
                if let Some(sample) = next.filter(|sample| {
                    sample.id == raw.id
                        && sample.time == raw.time
                        && matches!(sample.event, ButtonChanged(b, _, c) if b == button && c == code)
                }) {
                    raw = sample;
                } else {
                    *buffered_event = next;
                    raw.event = ButtonChanged(button, endpoint, code);
                }
            }
            if let (
                Some(reports),
                gilrs::EventType::AxisChanged(
                    gilrs::Axis::RightStickX | gilrs::Axis::RightStickY,
                    ..,
                ),
            ) = (reports.as_mut(), raw.event)
                && crate::ours(gilrs.gamepad(raw.id).os_name())
                && reports.last() != Some(&raw.time)
            {
                reports.push(raw.time);
            }
            let event = if matches!(
                trigger_motion(raw.event),
                Some(Motion::Trigger(_, 0.0 | 1.0))
            ) {
                // The edge can seed gilrs's cache with the endpoint before its value arrives.
                raw
            } else {
                Some(raw)
                    .filter_ev(&axis_dpad_to_button, gilrs)
                    .filter_ev(&Jitter::new(), gilrs)
                    .filter_ev(&deadzone, gilrs)?
            };
            if event.is_dropped() {
                continue;
            }
            gilrs.update(&event);
            return Some(event);
        }
    }
    /// An event at a time so a program or layer change takes effect before the next pull.
    pub fn poll(&mut self, selecting_program: bool) -> Option<Change> {
        self.pending.next().or_else(|| {
            self.pending = self.poll_changes(selecting_program).into_iter();
            self.pending.next()
        })
    }

    /// The next input from one of our controllers: gilrs's, or a stand-in's queue.
    fn next_input(&mut self) -> Option<Input> {
        #[cfg(any(test, feature = "fakes"))]
        if let Some(queued) = &mut self.queued {
            return queued.pop_front();
        }
        loop {
            if let Some(input) = self.share_read.pop_front() {
                return Some(input);
            }
            let Some(event) = self.next_event() else {
                // v7.9 ticket 247: a Share device that appeared after its controller.
                if let Some(gilrs) = &self.gilrs {
                    let connected = (gilrs.gamepads()).any(|(_, pad)| crate::ours(pad.os_name()));
                    let found = !self.share.0.is_empty();
                    if self
                        .share_look
                        .again(std::time::Instant::now(), connected, found)
                    {
                        self.share = ShareKeys::open(gilrs);
                    }
                }
                self.share.read(&mut self.share_read);
                return self.share_read.pop_front();
            };
            let gilrs = self.gilrs.as_ref()?;
            let pad = gilrs.gamepad(event.id);
            // v7.8 ticket 01: an emulated run reads only emulators; others never read them.
            // Ticket 02: the kernel's name (`os_name`); `name` is the SDL mapping's when the ids
            // match a known controller, as the emulator's do.
            if !crate::ours(pad.os_name()) {
                continue;
            }
            let raw = match (trigger_motion(event.event), event.event) {
                (Some(motion), _) => Raw::Motion(motion),
                (None, gilrs::EventType::AxisChanged(axis, value, _)) => {
                    Raw::Motion(Motion::Axis(axis, value))
                }
                (None, gilrs::EventType::ButtonPressed(button, _)) => {
                    Raw::Kind(Kind::Pressed(button))
                }
                (None, gilrs::EventType::ButtonReleased(button, _)) => {
                    Raw::Kind(Kind::Released(button))
                }
                (None, gilrs::EventType::Connected) => Raw::Kind(Kind::Connected),
                (None, gilrs::EventType::Disconnected) => Raw::Kind(Kind::Disconnected),
                _ => continue,
            };
            if let Raw::Kind(Kind::Connected | Kind::Disconnected) = raw {
                self.share = ShareKeys::open(gilrs);
                self.share_look = ShareLook::opened(std::time::Instant::now());
            }
            return Some(Input {
                raw,
                time: event.time,
                name: pad.os_name().to_owned(),
            });
        }
    }

    /// How long ago the controller was opened.
    fn open_for(&self) -> std::time::Duration {
        self.time.now().saturating_duration_since(self.opened)
    }

    fn poll_changes(&mut self, selecting_program: bool) -> Vec<Change> {
        let mut changes = Vec::new();
        let began = self.time.now();
        while changes.is_empty() {
            let Some(event) = self.next_input() else {
                self.nothing_waited = began;
                break;
            };
            let read = self.time.now();
            // None: a wrong stamp, or the computer's clock was changed since.
            let stamped = (self.time.wall().duration_since(event.time).ok())
                .and_then(|age| read.checked_sub(age))
                .filter(|at| *at >= self.nothing_waited);
            let reported = stamped.unwrap_or(self.nothing_waited);
            // A button's wrong stamp is none at all: its readers take "now", and Detect measures
            // nothing. One that may be from before a transition stays, so it's dropped.
            // ponytail: the true time is unknown, so two buttons 80 ms apart, read in
            // one go with the first stamp wrong, count as together.
            let button_at = stamped.or(Some(reported).filter(|at| *at <= self.trigger_transition));
            if let Some((control, value)) = event.raw.recorded() {
                // Timed as `poll` times it: gestures when read, triggers when reported, buttons
                // as a combo takes them (v9 ticket 127).
                let at = match event.raw {
                    Raw::Motion(Motion::Axis(..)) => read,
                    Raw::Motion(Motion::Trigger(..)) => reported,
                    Raw::Kind(_) => button_at.unwrap_or(read),
                };
                crate::replay::xbox(control, value, read.saturating_duration_since(at));
            }
            let old = self.dropped_until.is_some_and(|until| reported <= until);
            let kind = match event.raw {
                Raw::Kind(kind) => kind,
                Raw::Motion(motion) => {
                    let mut physical =
                        analog(&mut self.down, &mut self.analog, motion, &self.tuning);
                    if old && matches!(motion, Motion::Axis(..)) {
                        physical.retain(|c| !matches!(c, Change::Event(Event::Press(_))));
                    }
                    if physical
                        .iter()
                        .any(|c| matches!(c, Change::Event(Event::Press(_))))
                    {
                        self.press_serial = self.press_serial.wrapping_add(1);
                    }
                    if let Motion::Trigger(button, value) = motion {
                        let control = control(button).expect("known trigger");
                        let side = trigger_side(control).expect("known trigger");
                        if self.is_layer_key(control) {
                            changes.extend(physical);
                        } else if let Some(Change::Event(Event::Release(..))) = physical.first() {
                            // Always lets go, whatever its time: after a transition the pull is
                            // idle and this sends nothing.
                            changes.extend(self.pulls[side].release(control));
                        } else if reported > self.trigger_transition {
                            // Use report time so a full pull buffered in one poll keeps its timing.
                            let hard = self.hard_triggers[side] && !selecting_program;
                            let pull = &mut self.pulls[side];
                            changes.extend(match physical.first() {
                                Some(Change::Event(Event::Press(_))) => pull.start(
                                    control,
                                    value,
                                    reported,
                                    self.tuning.hard_point.filter(|_| hard),
                                ),
                                _ => pull.update(control, value, reported),
                            });
                        }
                        // Older reports still update travel and the release latch above.
                        continue;
                    }
                    changes.extend(physical);
                    let side = match motion {
                        Motion::Axis(gilrs::Axis::LeftStickX | gilrs::Axis::LeftStickY, _) => 0,
                        Motion::Axis(gilrs::Axis::RightStickX | gilrs::Axis::RightStickY, _) => 1,
                        _ => continue,
                    };
                    if !self.analog.gestures[side] {
                        continue;
                    }
                    if self.analog.wait[side] {
                        self.gestures.forget(side);
                        continue;
                    }
                    let stick = [self.analog.left, self.analog.right][side];
                    let now = self.open_for().as_millis() as u64;
                    let made =
                        (self.gestures).motion(side, stick, &self.tuning, &mut self.down, now);
                    if old {
                        self.gestures.cancel(); // followed, so what it began stays silent
                    } else {
                        changes.extend(made);
                    }
                    continue;
                }
            };
            let before = changes.len();
            let made = change(&mut self.down, kind, &event.name);
            if let Some(Change::Event(Event::Press(control))) = made
                && old
                && !selecting_program
                && !self.is_layer_key(control)
            {
                // Still a press: LB held around it isn't a tap.
                self.press_serial = self.press_serial.wrapping_add(1);
                self.down.remove(&control); // forgotten, as `drain` does: its release is unmatched
                continue;
            }
            changes.extend(made);
            if matches!(kind, Kind::Disconnected) {
                self.playing.retain(|p| p.node.exists()); // the others play on
                self.analog.lt = 0.0;
                self.analog.rt = 0.0;
                self.analog.trigger_peak = [0.0; 2];
                self.cancel_pulls_and_gestures();
            }
            for made in &changes[before..] {
                if matches!(made, Change::Event(Event::Press(_))) {
                    self.press_serial = self.press_serial.wrapping_add(1);
                }
                if let Change::Event(Event::Press(control) | Event::Release(control, _)) = made {
                    self.button_reported_at.insert(*control, button_at);
                }
            }
        }
        if changes.is_empty() {
            let now = self.time.now();
            for (side, pull) in self.pulls.iter_mut().enumerate() {
                changes.extend(pull.tick(Control::button(6 + side as u8), now));
            }
            let ms = self.open_for().as_millis() as u64;
            changes.extend(self.gestures.tick(&self.tuning, &mut self.down, ms));
        }
        changes
    }
    /// New settings; true when a stick's mode changed ([`retune`]): the caller then runs a
    /// transition.
    pub fn set_tuning(&mut self, tuning: crate::mappings::Tuning) -> bool {
        let changed = retune(&mut self.down, &mut self.analog, &self.tuning, &tuning);
        self.tuning = tuning;
        changed
    }
    /// A transition: queued events are dropped and held buttons forgotten, so the next
    /// fresh press fires and nothing replays.
    pub fn drain(&mut self) {
        self.cancel_pulls_and_gestures();
        while let Some(input) = self.next_input() {
            if let Raw::Motion(motion @ Motion::Trigger(..)) = input.raw {
                analog(&mut self.down, &mut self.analog, motion, &self.tuning);
            }
        }
        self.dropped_until = None; // nothing is left unread
        self.button_reported_at.clear();
        keep_held_analog(&mut self.down);
    }
    /// One short rumble on every controller that supports it, when Tuning has it on.
    /// Rumble is hardware feedback: it plays only while VibeConsole owns the controller.
    /// v7 ticket 86: a short (300 ms) or long (900 ms) rumble; Off, or rumble turned off in
    /// Xbox tuning, plays nothing.
    pub fn rumble(&mut self, rumble: crate::status::Rumble) -> crate::Result<()> {
        if !self.tuning.rumble {
            return Ok(());
        }
        match rumble_effect(rumble, &self.tuning) {
            Some((magnitude, ms)) => {
                let motors = self.play(magnitude, ms, false);
                let triggers = self.pulse(ms, &self.tuning.clone());
                motors.and(triggers).map(drop)
            }
            None => Ok(()),
        }
    }
    /// v7.8 ticket 24: Xbox tuning's Test: one short rumble with `tuning`'s strength and
    /// length, even while rumble for agents is off (only while VibeConsole owns the pad).
    /// What took it: the main motors (v9 ticket 54: false when no connected controller takes
    /// rumble) and the trigger motors (v9 ticket 68).
    pub fn test_rumble(&mut self, tuning: &crate::mappings::Tuning) -> crate::Result<(bool, bool)> {
        match rumble_effect(crate::status::Rumble::Short, tuning) {
            Some((magnitude, ms)) => {
                let motors = self.play(magnitude, ms, true);
                let triggers = self.pulse(ms, tuning);
                Ok((motors?, triggers?))
            }
            None => Ok((true, false)),
        }
    }
    /// v9 ticket 68: with Xbox tuning's trigger rumble on, pulses both trigger motors through
    /// VibeConsole's own driver. False: off, or that driver isn't running.
    fn pulse(&mut self, ms: u64, tuning: &crate::mappings::Tuning) -> crate::Result<bool> {
        let Some(socket) = self
            .driver_socket
            .as_ref()
            .filter(|_| tuning.rumble_triggers)
        else {
            return Ok(false);
        };
        let sent = ask_triggers(socket, tuning.rumble_strength.percent(), ms)
            .map_err(|e| format!("Trigger rumble failed: {}: {e}", socket.display()))?;
        if sent {
            let length = std::time::Duration::from_millis(ms);
            self.pulse_ends = Some(std::time::Instant::now() + length);
        }
        Ok(sent)
    }
    /// Whether a controller took it (a stand-in counts as one: it has no rumble to check).
    /// v9 ticket 85: played on each controller's own event device, as FF_RUMBLE; gilrs asks
    /// for effects that xpadneo and VibeConsole's own driver don't list.
    /// Only with `wait` is it known that it plays; without, a failure is the next call's error.
    fn play(&mut self, magnitude: u16, ms: u64, wait: bool) -> crate::Result<bool> {
        let nodes = match &self.gilrs {
            Some(gilrs) => {
                let pads = gilrs
                    .gamepads()
                    .filter(|(_, pad)| crate::ours(pad.os_name()))
                    .filter_map(|(_, pad)| {
                        Some((pad.os_name().into(), pad.vendor_id()?, pad.product_id()?))
                    })
                    .collect::<Vec<_>>();
                rumble_nodes(std::path::Path::new("/sys"), &pads)
            }
            #[cfg(test)]
            None if self.rumble_nodes.is_some() => self.rumble_nodes.clone().unwrap(),
            None => return Ok(true), // a stand-in has no rumble
        };
        let failed = |node: &std::path::Path, why: &dyn std::fmt::Display| {
            format!("Rumble failed: {}: {why}", node.display())
        };
        // One controller that rumbles is enough, as in doctor: an error only when all failed.
        let last = std::mem::take(&mut self.playing)
            .into_iter()
            .map(|p| match p.told.try_recv() {
                Ok(Err(error)) => Err(failed(&p.node, &error)),
                _ => Ok(()),
            })
            .collect::<Vec<_>>();
        let mut errors = Vec::new();
        for node in nodes {
            match Playing::start(self.upload, node.clone(), magnitude, ms) {
                Ok(playing) => self.playing.push(playing),
                Err(error) => errors.push(failed(&node, &error)),
            }
        }
        if wait {
            let deadline = std::time::Instant::now() + RUMBLE_ANSWER;
            self.playing.retain(|playing| {
                let left = deadline.saturating_duration_since(std::time::Instant::now());
                let error = match playing.told.recv_timeout(left) {
                    Ok(Ok(())) => return true,
                    Ok(Err(error)) => failed(&playing.node, &error),
                    Err(_) => failed(&playing.node, &"the controller didn't answer"),
                };
                errors.push(error);
                false
            });
        } else if last.iter().all(Result::is_err) {
            errors.extend(last.into_iter().filter_map(Result::err));
            if let Some(error) = errors.into_iter().next() {
                return Err(error.into());
            }
            return Ok(!self.playing.is_empty());
        }
        match errors.into_iter().next() {
            Some(error) if self.playing.is_empty() => Err(error.into()),
            _ => Ok(!self.playing.is_empty()),
        }
    }
    pub fn stop_rumble(&mut self) {
        self.playing.clear();
        if let (Some(ends), Some(socket)) = (self.pulse_ends.take(), &self.driver_socket)
            && std::time::Instant::now() < ends
        {
            let _ = ask_triggers(socket, 0, 0); // the driver also ends it by itself
        }
    }
    /// v7.8 ticket 60: doctor's fallback-mapping warning for each connected controller that
    /// has one, named (read from gilrs only: no sysfs, no write).
    pub fn mapping_warnings(&self) -> Vec<String> {
        self.gilrs
            .iter()
            .flat_map(gilrs::Gilrs::gamepads)
            .filter(|(_, pad)| crate::ours(pad.os_name()))
            .filter_map(|(_, pad)| {
                let connection = ControllerConnection {
                    name: pad.os_name().into(),
                    details: String::new(),
                    mapping_source: pad.mapping_source(),
                    mapping_name: None,
                    uuid: pad.uuid(),
                    battery_source: String::new(),
                };
                let warning = connection.mapping_warning()?;
                Some(format!("{}: {warning}", connection.name))
            })
            .collect()
    }
    pub fn connected(&self) -> Vec<String> {
        #[cfg(any(test, feature = "fakes"))]
        if self.queued.is_some() {
            return vec![STAND_IN_NAME.into()];
        }
        self.gilrs
            .iter()
            .flat_map(gilrs::Gilrs::gamepads)
            .filter(|(_, pad)| crate::ours(pad.os_name()))
            .map(|(_, pad)| pad.name().to_owned())
            .collect()
    }
    /// Use the OS name in connection notices. Detect's saved measurements keep their names.
    pub fn first_os_name(&self) -> Option<String> {
        #[cfg(any(test, feature = "fakes"))]
        if self.queued.is_some() {
            return Some(STAND_IN_NAME.into());
        }
        self.gilrs
            .iter()
            .flat_map(gilrs::Gilrs::gamepads)
            .find(|(_, pad)| crate::ours(pad.os_name()))
            .map(|(_, pad)| pad.os_name().to_owned())
    }
    /// v7.8 ticket 26: the first controller's USB vendor and product ids, as sysfs writes
    /// them (lowercase hex), when the driver reports them.
    pub fn usb_ids(&self) -> Option<(String, String)> {
        let (_, pad) = (self.gilrs.iter())
            .flat_map(gilrs::Gilrs::gamepads)
            .find(|(_, pad)| crate::ours(pad.os_name()))?;
        Some((
            format!("{:04x}", pad.vendor_id()?),
            format!("{:04x}", pad.product_id()?),
        ))
    }
    /// v7.8 tickets 06, 09: the first controller's connection, driver, battery and profile.
    pub fn details(&self) -> Vec<String> {
        self.ask_details().map_or_else(Vec::new, |read| read())
    }
    /// [`Pad::details`] for another thread to read (v9 ticket 128); None with no controller.
    pub fn ask_details(&self) -> Option<impl FnOnce() -> Vec<String> + Send + 'static> {
        let mut pads = (self.gilrs.iter())
            .flat_map(gilrs::Gilrs::gamepads)
            .map(|(_, pad)| pad)
            .filter(|pad| crate::ours(pad.os_name()));
        let first = pads.next()?;
        let ids = Ids::of(first);
        // ponytail: `/sys` can't tell two of the same controller apart by name, so then gilrs,
        // which holds this one's battery files open, reads them here and now; read by its device
        // path instead if gilrs ever gives it.
        let twin = pads.any(|pad| Ids::of(pad) == ids);
        let power = twin.then(|| first.power_info());
        Some(move || {
            let sys = std::path::Path::new("/sys");
            let power = power.unwrap_or_else(|| read_driver_power(sys, &ids));
            details(&ids, power, false).0
        })
    }
    /// Each controller's name and connection, for `describe`.
    pub fn connections(&self) -> Vec<String> {
        self.connection_info()
            .into_iter()
            .map(|pad| format!("{} ({})", pad.name, pad.details))
            .collect()
    }
    /// Each controller's connection and mapping source, for `doctor`.
    pub fn connection_info(&self) -> Vec<ControllerConnection> {
        self.gilrs
            .iter()
            .flat_map(gilrs::Gilrs::gamepads)
            .filter(|(_, pad)| crate::ours(pad.os_name()))
            .map(|(_, pad)| {
                // v7.8 tickets 08, 09: link, driver, battery, profile; else the bus as before.
                let (mut parts, battery_source) = details(&Ids::of(pad), pad.power_info(), true);
                if parts.is_empty() {
                    parts.push(connection(pad.uuid()));
                }
                // v8 idea 139: the name it gives itself; the mapping's name only if it differs.
                if pad.name() != pad.os_name() {
                    parts.push(format!("mapped as {}", pad.name()));
                }
                ControllerConnection {
                    name: pad.os_name().into(),
                    details: parts.join(" · "),
                    mapping_source: pad.mapping_source(),
                    mapping_name: Some(pad.name().to_owned()).filter(|n| !n.is_empty()),
                    uuid: pad.uuid(),
                    battery_source,
                }
            })
            .collect()
    }
}

impl Drop for Pad {
    /// Quitting (or any error that drops the session) stops a rumble in progress.
    fn drop(&mut self) {
        self.stop_rumble();
    }
}

/// What the Xbox button light shows while VibeConsole owns the controller (v7 ticket 64).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Light {
    /// Output running: steady.
    Running,
    /// Paused, or not running yet: slow blink.
    Paused,
    /// v7 ticket 86: running, showing the most urgent agent state's pattern, at its
    /// brightness (v7 ticket 132: 0–50, xone's range).
    Agent(crate::status::Light, u8),
}

/// Where the kernel lists LEDs; xone's controller lights are the `gip*` folders.
pub const LEDS: &str = "/sys/class/leds";

/// The controller's own Xbox button light (v7 ticket 64), through xone's sysfs files:
/// `mode` (GIP: 0 off, 1 on, 2 fast blink, 3 blink, 4 slow blink, 8/9 fade) and
/// `brightness`. xpad registers a light only for Xbox 360 pads (`xpad_led_probe`), so a
/// Series controller on xpad has none and it's reported unavailable. Whatever the lights
/// showed before comes back on drop: quit, error or a dropped session.
pub struct ButtonLight {
    /// Each light's folder with the mode and brightness it had at open.
    saved: Vec<(std::path::PathBuf, String, String)>,
    shown: Option<Light>,
}
impl ButtonLight {
    /// Finds the lights and checks they can be written, without writing. Err is the reason
    /// the light is unavailable, ready to show.
    pub fn open(leds: &std::path::Path) -> std::result::Result<Self, String> {
        crate::keyboard::off_when_emulated("Xbox light").map_err(|e| e.to_string())?;
        let mut dirs = std::fs::read_dir(leds)
            .map(|entries| {
                entries
                    .flatten()
                    .filter(|e| e.file_name().to_string_lossy().starts_with("gip"))
                    .map(|e| e.path())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if dirs.is_empty() {
            return Err("Xbox button light: unavailable: no xone controller light \
                        (xpad has none for Xbox One/Series controllers; switch to xone in \
                        Settings → Xbox tuning)"
                .into());
        }
        dirs.sort();
        let mut saved = Vec::new();
        for dir in dirs {
            let read =
                |file: &str| std::fs::read_to_string(dir.join(file)).map(|s| s.trim().to_owned());
            // Opening for write sends nothing to the controller; only a write does.
            let writable = |file: &str| {
                std::fs::OpenOptions::new()
                    .write(true)
                    .open(dir.join(file))
                    .is_ok()
            };
            match (read("mode"), read("brightness")) {
                (Ok(mode), Ok(brightness)) if writable("mode") && writable("brightness") => {
                    saved.push((dir, mode, brightness));
                }
                _ => {
                    return Err(format!(
                        "Xbox button light: unavailable: {} is not writable \
                         (Settings → Xbox tuning → Install the light rule gives your user its \
                         mode and brightness)",
                        dir.display()
                    ));
                }
            }
        }
        Ok(Self { saved, shown: None })
    }
    /// After a controller comes or goes: the lights there now, keeping the values found
    /// first for lights already known (they may show VibeConsole's mode by now). None when
    /// no light is left or usable.
    pub fn reopen(old: Option<Self>, leds: &std::path::Path) -> Option<Self> {
        let mut new = Self::open(leds).ok();
        if let Some(mut old) = old {
            if let Some(new) = &mut new {
                for (dir, mode, brightness) in &mut new.saved {
                    if let Some((_, m, b)) = old.saved.iter().find(|(d, ..)| d == dir) {
                        (*mode, *brightness) = (m.clone(), b.clone());
                    }
                }
            }
            // Lights that stay are restored by `new`; unplugged ones can't be.
            old.shown = None;
        }
        new
    }
    /// The line `doctor` and Xbox tuning show: available, or why not.
    pub fn status() -> String {
        Self::open(std::path::Path::new(LEDS)).map_or_else(|why| why, |light| light.describe())
    }
    pub fn describe(&self) -> String {
        let names = self
            .saved
            .iter()
            .filter_map(|(dir, ..)| dir.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        format!("Xbox button light: available ({})", names.join(", "))
    }
    /// Sets every light's mode; writes nothing when it already shows `light`.
    pub fn show(&mut self, light: Light) -> crate::Result<()> {
        if self.shown == Some(light) {
            return Ok(());
        }
        use crate::status::Light as Pattern;
        let (mode, brightness) = match light {
            Light::Running => ("1", None),
            Light::Paused => ("4", None),
            Light::Agent(pattern, brightness) => (
                match pattern {
                    Pattern::Off => "0",
                    Pattern::Steady => "1",
                    Pattern::FastBlink => "2",
                    Pattern::Blink => "3",
                    Pattern::SlowPulse => "8",
                    Pattern::SlowBlink => "4",
                    Pattern::FastPulse => "9",
                    // v7 ticket 134: the session shows these as steady or off at the tempo
                    // (`status::at_tempo`); unresolved, the light just stays on.
                    Pattern::TempoSlow | Pattern::TempoFast => "1",
                },
                Some(brightness.to_string()),
            ),
        };
        // v7 ticket 132: the running and paused lights keep the brightness found at open; a
        // brightness is written only when it changes, so a mode change is one small message.
        let shown_brightness = |shown: Option<Light>| match shown {
            Some(Light::Agent(_, b)) => Some(b.to_string()),
            _ => None,
        };
        let write_brightness = brightness != shown_brightness(self.shown) || self.shown.is_none();
        // v7 ticket 114: every controller's light; one that fails (unplugged) is dropped and
        // the others keep showing. Only when none is left is it an error.
        let mut failed = None;
        self.saved.retain(|(dir, _, found)| {
            let level = brightness.as_deref().unwrap_or(found);
            let result = std::fs::write(dir.join("mode"), mode).and_then(|()| {
                if write_brightness {
                    std::fs::write(dir.join("brightness"), level)
                } else {
                    Ok(())
                }
            });
            match result {
                Ok(()) => true,
                Err(e) => {
                    failed = Some(format!(
                        "Xbox button light: cannot set {}: {e}",
                        dir.display()
                    ));
                    false
                }
            }
        });
        if let (Some(error), true) = (failed, self.saved.is_empty()) {
            return Err(error.into());
        }
        self.shown = Some(light);
        Ok(())
    }
}
impl Drop for ButtonLight {
    /// Puts back the mode and brightness found at open. A light never shown is left alone;
    /// an unplugged one can't be restored and is skipped.
    fn drop(&mut self) {
        if self.shown.is_none() {
            return;
        }
        for (dir, mode, brightness) in &self.saved {
            let _ = std::fs::write(dir.join("mode"), mode);
            let _ = std::fs::write(dir.join("brightness"), brightness);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// v9 ticket 98: a long request goes in and comes back whole, on standard input.
    #[test]
    fn run_with_input_gives_the_program_its_request() {
        let long = "a line of a request\n".repeat(20_000);
        assert_eq!(run_with_input(&["cat"], Some(&long)).unwrap(), long);
        assert!(run_with_input(&["false"], Some(&long)).is_err());
    }

    /// v7.8 ticket 81: gilrs Wired or Unknown over Bluetooth → BlueZ's level through the runner, shown
    /// as `battery 67%`; no answer → no battery part; a malformed address calls nothing.
    #[test]
    fn bluez_level_is_read_off_the_callers_thread() {
        use std::time::{Duration, Instant};
        let quick = Duration::from_millis(50);
        // A BlueZ that answers only after 1.5 s (past gdbus's 1 s timeout).
        let slow = Levels::new(|| {
            Box::new(|_: &[&str]| {
                std::thread::sleep(Duration::from_millis(1500));
                Ok("(<byte 0x43>,)".into())
            })
        });
        let paths = ["/org/bluez/hci0/dev_78_86_2E_B2_7D_D1".to_owned()];
        let asked = Instant::now();
        assert_eq!(
            slow.level(&paths, Instant::now()),
            None,
            "nothing yet: no battery part"
        );
        assert!(
            asked.elapsed() < quick,
            "the caller never waits: {:?}",
            asked.elapsed()
        );
        let deadline = Instant::now() + Duration::from_secs(4);
        let level = loop {
            let at = Instant::now();
            let level = slow.level(&paths, at);
            assert!(at.elapsed() < quick, "{:?}", at.elapsed());
            if level.is_some() || Instant::now() > deadline {
                break level;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(level, Some(67), "the answer lands on a later call");
        // An answer older than FRESH is never shown as current.
        assert_eq!(slow.level(&paths, Instant::now() + FRESH), None);
        // A failed read shows nothing, never an older level.
        let failing = Levels::new(|| Box::new(|_: &[&str]| Err("gdbus: timed out".into())));
        failing.level(&paths, Instant::now());
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(failing.level(&paths, Instant::now()), None);
    }

    /// v9 ticket 128: at a transition what is still unread fires nothing, except what a layer
    /// button or a held View or Menu needs to stay true; the next fresh press fires.
    #[test]
    fn a_transition_drops_unread_presses_but_keeps_layers_and_chords() {
        let mut pad = Pad::stand_in();
        pad.time = Clock::stopped();
        let clock = pad.time.clone();
        let tick = || clock.advance(std::time::Duration::from_millis(1));
        tick();
        let [x, lb, menu] = [2, 4, 9].map(Control::button);
        assert!(pad.is_layer_key(lb));
        let read = |pad: &mut Pad, chord| {
            std::iter::from_fn(|| pad.poll(chord))
                .filter_map(|c| match c {
                    Change::Event(Event::Press(control)) => Some(control),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        pad.stand_in_button(lb, true);
        pad.stand_in_button(x, true);
        pad.drop_queued();
        let serial = pad.press_serial;
        assert_eq!(read(&mut pad, false), [lb], "the layer still follows LB");
        assert_eq!(
            pad.press_serial,
            serial + 2,
            "X was pressed: LB isn't a tap"
        );
        pad.stand_in_button(menu, true);
        pad.drop_queued();
        assert_eq!(read(&mut pad, true), [menu], "it joins the held View");
        tick();
        pad.stand_in_button(x, false);
        pad.stand_in_button(x, true);
        assert_eq!(read(&mut pad, false), [x], "a fresh press fires");
        // A stick direction already pushed waits until it is let go.
        pad.stand_in_stick(0, 1.0, 0.0);
        pad.drop_queued();
        assert_eq!(read(&mut pad, false), []);
        tick();
        pad.stand_in_stick(0, 1.0, 0.0);
        assert_eq!(read(&mut pad, false), []);
        pad.stand_in_stick(0, 0.0, 0.0);
        pad.stand_in_stick(0, 1.0, 0.0);
        assert_eq!(read(&mut pad, false).len(), 1, "a fresh push fires");
    }

    /// v9 ticket 128: the driver's battery is read by path, and its states shown as gilrs names them.
    #[test]
    fn the_drivers_battery_is_read_from_its_power_supply() {
        let root = std::env::temp_dir().join(format!("vibeconsole-supply-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let input = root.join("class/input/input9");
        std::fs::create_dir_all(input.join("id")).unwrap();
        for (file, text) in [
            ("name", "Pad"),
            ("id/vendor", "045e"),
            ("id/product", "0b12"),
        ] {
            std::fs::write(input.join(file), format!("{text}\n")).unwrap();
        }
        let ids = Ids("Pad".into(), 0x045e, 0x0b12);
        let read = || power_parts(read_driver_power(&root, &ids), None).join("");
        assert!(matches!(read_driver_power(&root, &ids), PowerInfo::Wired));
        let supply = input.join("device/power_supply/gip0.0");
        std::fs::create_dir_all(&supply).unwrap();
        for (level, status, shown) in [
            ("62", "Discharging", "battery 62%"),
            ("63", "Charging", "battery 63% charging"),
            ("100", "Full", "battery full"),
            ("62", "Unknown", ""),
            ("", "Discharging", ""),
        ] {
            std::fs::write(supply.join("capacity"), format!("{level}\n")).unwrap();
            std::fs::write(supply.join("status"), format!("{status}\n")).unwrap();
            assert_eq!(read(), shown, "{level} {status}");
        }
        let other = Ids("Pad".into(), 0x045e, 1);
        assert!(matches!(read_driver_power(&root, &other), PowerInfo::Wired));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn battery_comes_from_bluez_when_the_driver_reports_none() {
        let root = std::env::temp_dir().join(format!("vibeconsole-bluez-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let input = |uniq: &str, bus: &str| {
            let dir = root.join("class/input/input347");
            std::fs::create_dir_all(dir.join("id")).unwrap();
            for (file, text) in [
                ("name", "Xbox Wireless Controller"),
                ("uniq", uniq),
                ("id/vendor", "045e"),
                ("id/product", "0b13"),
                ("id/bustype", bus),
            ] {
                std::fs::write(dir.join(file), format!("{text}\n")).unwrap();
            }
        };
        for adapter in ["hci0", "hci0:64"] {
            std::fs::create_dir_all(root.join("class/bluetooth").join(adapter)).unwrap();
        }
        let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let fake = |reply: crate::Result<String>| -> Runner {
            let calls = calls.clone();
            let reply = reply.map_err(|e| e.to_string());
            Box::new(move |args: &[&str]| {
                calls.lock().unwrap().push(args.join(" "));
                reply.clone().map_err(Into::into)
            })
        };
        let header = |power| power_parts(power, Some(0)).join(" · ");
        // v7.8 ticket 82: what doctor --all says the battery came from, for each case below.
        let bt = Some(Link::Bluetooth);
        let source = |driver, shown, link| battery_source(driver, shown, link);
        let read = |run: Runner| {
            bluez_power(
                PowerInfo::Wired, // what gilrs says with no power_supply
                &root,
                "Xbox Wireless Controller",
                0x045e,
                0x0b13,
                &mut read_now(run),
            )
        };

        input("78:86:2e:b2:7d:d1", "0005");
        let power = read(fake(Ok("(<byte 0x43>,)\n".into())));
        assert_eq!(header(power), "battery 67% · profile 0");
        assert_eq!(
            source(PowerInfo::Wired, power, bt),
            "the driver publishes none; BlueZ reports 67%"
        );
        assert_eq!(
            calls.lock().unwrap().as_slice(),
            [
                "gdbus call --system --timeout 1 --dest org.bluez --object-path \
              /org/bluez/hci0/dev_78_86_2E_B2_7D_D1 --method \
              org.freedesktop.DBus.Properties.Get org.bluez.Battery1 Percentage"
            ]
        );
        let run = fake(Ok("(<byte 0x43>,)".into()));
        let unknown = bluez_power(
            PowerInfo::Unknown,
            &root,
            "Xbox Wireless Controller",
            0x045e,
            0x0b13,
            &mut read_now(run),
        );
        assert_eq!(header(unknown), "battery 67% · profile 0");
        // No level (Percentage absent, BlueZ down) → no battery part, never guessed.
        let power = read(fake(Err("gdbus: UnknownProperty".into())));
        assert_eq!(header(power), "profile 0");
        assert_eq!(
            source(PowerInfo::Wired, power, bt),
            "unavailable: the driver publishes no battery and BlueZ reports none"
        );
        // The driver's own level wins; nothing is asked.
        calls.lock().unwrap().clear();
        let run = fake(Ok("(<byte 0x43>,)".into()));
        let charging = bluez_power(
            PowerInfo::Charging(40),
            &root,
            "Xbox Wireless Controller",
            0x045e,
            0x0b13,
            &mut read_now(run),
        );
        assert_eq!(header(charging), "battery 40% charging · profile 0");
        assert_eq!(
            source(PowerInfo::Charging(40), charging, bt),
            "the driver reports battery 40% charging"
        );
        // USB, or a malformed address: refused before any call.
        input("78:86:2e:b2:7d:d1", "0003");
        let usb = read(fake(Ok("(<byte 0x43>,)".into())));
        assert_eq!(header(usb), "profile 0");
        assert_eq!(
            source(PowerInfo::Wired, usb, Some(Link::Usb)),
            "wired (no battery reported)"
        );
        assert_eq!(
            source(PowerInfo::Unknown, usb, Some(Link::UsbDongle)),
            "unavailable: the driver publishes no battery"
        );
        input("78:86:2e:b2:7d:d1; reboot", "0005");
        assert_eq!(header(read(fake(Ok("(<byte 0x43>,)".into())))), "profile 0");
        assert!(calls.lock().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// v7.8 ticket 06: the link and driver from sysfs fixtures shaped like the real trees
    /// (xone wired and dongle, xpadneo over Bluetooth, xpad over USB); unknown is left out.
    #[test]
    fn link_and_driver_come_from_sysfs() {
        let root = std::env::temp_dir().join(format!("vibeconsole-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let device = |name: &str,
                      path: &str,
                      bus: &str,
                      product: &str,
                      drivers: &[(&str, &str)]| {
            let input = root.join("devices").join(path);
            std::fs::create_dir_all(input.join("id")).unwrap();
            std::fs::write(input.join("name"), format!("{name}\n")).unwrap();
            std::fs::write(input.join("id/bustype"), bus).unwrap();
            std::fs::write(input.join("id/vendor"), "045e").unwrap();
            std::fs::write(input.join("id/product"), product).unwrap();
            for (at, driver) in drivers {
                let target = root.join("bus/drivers").join(driver);
                std::fs::create_dir_all(&target).unwrap();
                std::os::unix::fs::symlink(target, root.join("devices").join(at).join("driver"))
                    .unwrap();
            }
            std::fs::create_dir_all(root.join("class/input")).unwrap();
            let link = root.join("class/input").join(input.file_name().unwrap());
            std::os::unix::fs::symlink(&input, link).unwrap();
        };
        device(
            "Wired",
            "usb3/3-4:1.0/gip0/gip0.0/input/input1",
            "0006",
            "0b12",
            &[
                ("usb3/3-4:1.0/gip0/gip0.0", "xone-gip-gamepad"),
                ("usb3/3-4:1.0", "xone-wired"),
            ],
        );
        device(
            "Dongle",
            "usb1/1-2:1.0/gip1/gip1.0/input/input2",
            "0006",
            "0b12",
            &[
                ("usb1/1-2:1.0/gip1/gip1.0", "xone-gip-gamepad"),
                ("usb1/1-2:1.0", "xone-dongle"),
            ],
        );
        device(
            "Wireless",
            "hci0/0005:045E:028E.0001/input/input3",
            "0005",
            "028e",
            &[("hci0/0005:045E:028E.0001", "xpadneo")],
        );
        device(
            "Cable",
            "usb2/2-1:1.0/input/input4",
            "0003",
            "02ea",
            &[("usb2/2-1:1.0", "xpad")],
        );
        device("Odd", "virtual/input/input5", "0006", "0001", &[]);
        let at = |name, product| link_at(&root, name, 0x045e, product);
        assert_eq!(at("Wired", 0x0b12), (Some(Link::Usb), Some("xone".into())));
        assert_eq!(
            at("Dongle", 0x0b12),
            (Some(Link::UsbDongle), Some("xone".into()))
        );
        assert_eq!(
            at("Wireless", 0x028e),
            (Some(Link::Bluetooth), Some("xpadneo".into()))
        );
        assert_eq!(at("Cable", 0x02ea), (Some(Link::Usb), Some("xpad".into())));
        assert_eq!(at("Odd", 0x0001), (None, None));
        assert_eq!(at("Missing", 0x0b12), (None, None));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn buttons_press_once_release_only_when_seen_and_unplug_forgets_held_buttons() {
        let mut down = HashSet::new();
        let a = control(gilrs::Button::South).unwrap();
        assert_eq!(a.label(), "Xbox A");
        assert_eq!(
            change(&mut down, Kind::Pressed(gilrs::Button::South), "pad"),
            Some(Change::Event(Event::Press(a)))
        );
        assert_eq!(
            change(&mut down, Kind::Pressed(gilrs::Button::South), "pad"),
            Some(Change::Event(Event::DuplicatePress(a)))
        );
        assert_eq!(
            change(&mut down, Kind::Disconnected, "Xbox Series"),
            Some(Change::Disconnected("Xbox Series".into()))
        );
        // Held through the unplug: its release is ignored, the next press fires.
        assert_eq!(
            change(&mut down, Kind::Released(gilrs::Button::South), "pad"),
            Some(Change::Event(Event::UnmatchedRelease(a)))
        );
        assert_eq!(
            change(&mut down, Kind::Pressed(gilrs::Button::South), "pad"),
            Some(Change::Event(Event::Press(a)))
        );
        assert_eq!(
            change(&mut down, Kind::Released(gilrs::Button::South), "pad"),
            Some(Change::Event(Event::Release(a, ReleaseType::ButtonUp)))
        );
        assert_eq!(
            change(&mut down, Kind::Pressed(gilrs::Button::C), "pad"),
            None
        );
    }

    /// v7.9 ticket 18: Share, from the stand-in's input source, is a control of its own: mapped,
    /// it fires its key through the keyboard; a transition releases it and nothing replays.
    /// It comes after every older id, so a saved control keeps its meaning.
    #[test]
    fn share_is_a_new_control_that_fires_its_mapping_and_older_ids_keep_their_meaning() {
        use crate::key::Key;
        let share = Control::button(SHARE);
        assert_eq!(share.label(), "Xbox Share");
        assert_eq!(kind(SHARE), "Xbox button");
        assert!(share.validate().is_ok());
        assert!(Control::button(SHARE + 1).validate().is_err());
        // Every id saved before Share keeps its name: the buttons, then the last gesture.
        assert_eq!(button_name(10), "Xbox");
        assert_eq!(button_name(SHARE - 1), "Right stick hold in range 16");
        assert_eq!(Gesture::of(SHARE), None);
        assert_eq!(stick_of(share), None);
        let mut saved = Mapping::new(share, "F3", "hold").unwrap();
        saved.context = crate::mappings::Context::xbox(1, 1);
        let mut keyboard = crate::keyboard::Keyboard::new(&layout(&[saved])).unwrap();
        keyboard.resume();
        let sent = std::cell::RefCell::new(Vec::new());
        let mut emit = |key, down| {
            sent.borrow_mut().push((key, down));
            Ok(())
        };
        let mut pad = Pad::stand_in();
        pad.stand_in_button(share, true);
        let Some(Change::Event(press)) = pad.poll(false) else {
            panic!("Share's press is read");
        };
        assert_eq!(press, Event::Press(share));
        keyboard.observe(press, &mut emit).unwrap();
        assert_eq!(*sent.borrow(), [(Key::KEY_F3, true)]);
        // A transition while held: the key is released, the queued release is drained and
        // Share's next press fires again.
        keyboard.clear(&mut emit).unwrap();
        pad.stand_in_button(share, false);
        pad.drain();
        assert_eq!(pad.poll(false), None, "nothing replays");
        pad.stand_in_button(share, true);
        pad.stand_in_button(share, false);
        while let Some(Change::Event(event)) = pad.poll(false) {
            keyboard.observe(event, &mut emit).unwrap();
        }
        assert_eq!(
            *sent.borrow(),
            [
                (Key::KEY_F3, true),
                (Key::KEY_F3, false),
                (Key::KEY_F3, true),
                (Key::KEY_F3, false),
            ]
        );
    }

    /// v7.9 ticket 18: Share is read only from a connected controller's own input devices
    /// (its name, then " Keyboard" for xpadneo's; the same ids), and as `crate::ours`: an
    /// emulated run never reads a real controller's, a normal run never an emulator's.
    #[test]
    fn share_is_read_only_from_our_controllers_own_devices() {
        let real = ("Xbox Wireless Controller".to_string(), 0x045e, 0x0b13);
        let emulator = (
            format!("{} · Xbox Controller", crate::EMULATOR),
            0x045e,
            0x0b12,
        );
        let normal = [real.clone()];
        assert!(share_device(
            "Xbox Wireless Controller Keyboard",
            (0x045e, 0x0b13),
            &normal,
            false
        ));
        assert!(share_device(
            "Xbox Wireless Controller",
            (0x045e, 0x0b13),
            &normal,
            false
        ));
        assert!(
            !share_device("Microsoft Keyboard", (0x045e, 0x0b13), &normal, false),
            "a device not named after the controller"
        );
        assert!(
            !share_device(
                "Xbox Wireless Controller Keyboard",
                (0x045e, 0x0b12),
                &normal,
                false
            ),
            "other ids"
        );
        // Both controllers connected: each run reads only its own kind.
        let both = [real, emulator.clone()];
        assert!(!share_device(&emulator.0, (0x045e, 0x0b12), &both, false));
        assert!(share_device(&emulator.0, (0x045e, 0x0b12), &both, true));
        assert!(!share_device(
            "Xbox Wireless Controller Keyboard",
            (0x045e, 0x0b13),
            &both,
            true
        ));
    }

    /// v7.9 ticket 247: over Bluetooth xpadneo's "… Keyboard" device can appear a moment after
    /// its controller connects. While a controller is connected and no Share device was found,
    /// the device list is looked at again, at most once per [`SHARE_LOOK_EVERY`], until one is
    /// found or [`SHARE_LOOK_FOR`] after the connect; never with no controller.
    #[test]
    fn a_share_device_that_appears_after_its_controller_is_found_on_a_later_look() {
        let pads = [("Xbox Wireless Controller".to_string(), 0x045e, 0x0b13)];
        let keyboard = ("Xbox Wireless Controller Keyboard", (0x045e, 0x0b13));
        let gamepad_only = ("Xbox Wireless Controller", (0x045e, 0x0b12)); // no Share key
        let start = std::time::Instant::now();
        let at = |ms: u64| start + std::time::Duration::from_millis(ms);
        // The stand-in device list: the Keyboard device appears 2.5 s after the connect.
        let devices = |ms: u64| {
            let mut list = vec![gamepad_only];
            if ms >= 2_500 {
                list.push(keyboard);
            }
            list
        };
        let mut look = ShareLook::opened(at(0));
        let mut found = false;
        let mut looks = Vec::new();
        for ms in (0..10_000).step_by(16) {
            if look.again(at(ms), true, found) {
                looks.push(ms);
                found =
                    (devices(ms).iter()).any(|(name, ids)| share_device(name, *ids, &pads, false));
            }
        }
        let every = SHARE_LOOK_EVERY.as_millis() as u64;
        assert!(found, "looks at {looks:?}");
        assert!(looks.windows(2).all(|w| w[1] - w[0] >= every), "{looks:?}");
        assert!(
            *looks.last().unwrap() < 2_500 + every + 16,
            "found on the next look: {looks:?}"
        );

        // Never found: looking stops SHARE_LOOK_FOR after the connect.
        let mut look = ShareLook::opened(at(0));
        let looks = (0..120_000)
            .step_by(16)
            .filter(|ms| look.again(at(*ms), true, false))
            .collect::<Vec<_>>();
        let limit = SHARE_LOOK_FOR.as_millis() as u64;
        assert!(
            !looks.is_empty() && looks.iter().all(|ms| *ms < limit),
            "{looks:?}"
        );
        // No controller connected, or a Share device already found: no look at all.
        let mut look = ShareLook::opened(at(0));
        assert!(
            (0..10_000)
                .step_by(16)
                .all(|ms| !look.again(at(ms), false, false))
        );
        assert!(
            (0..10_000)
                .step_by(16)
                .all(|ms| !look.again(at(ms), true, true))
        );
    }

    /// A held button drives its key; a transition (unplug, replug, layer or profile change)
    /// releases it, and the button fires again only on its next fresh press.
    #[test]
    fn xbox_buttons_drive_keys_and_a_transition_releases_them_without_replay() {
        use crate::key::Key;
        use std::cell::RefCell;
        let mut keyboard = crate::keyboard::Keyboard::new(&layout(&[])).unwrap();
        let sent = RefCell::new(Vec::new());
        let mut emit = |key, down| {
            sent.borrow_mut().push((key, down));
            Ok(())
        };
        let mut down = HashSet::new();
        let mut step =
            |kind, down: &mut HashSet<Control>, keyboard: &mut crate::keyboard::Keyboard| {
                let Some(Change::Event(event)) = change(down, kind, "pad") else {
                    panic!("no event");
                };
                keyboard.observe(event, &mut emit).unwrap();
            };
        let (press, release) = (
            Kind::Pressed(gilrs::Button::South),
            Kind::Released(gilrs::Button::South),
        );
        step(press, &mut down, &mut keyboard);
        step(release, &mut down, &mut keyboard);
        assert_eq!(
            *sent.borrow(),
            [(Key::KEY_ENTER, true), (Key::KEY_ENTER, false)]
        );
        sent.borrow_mut().clear();
        step(press, &mut down, &mut keyboard);
        // The transition: keys released, then the pad forgets what it saw (Pad::drain).
        keyboard
            .clear(&mut |key, down| {
                sent.borrow_mut().push((key, down));
                Ok(())
            })
            .unwrap();
        down.clear();
        assert_eq!(
            *sent.borrow(),
            [(Key::KEY_ENTER, true), (Key::KEY_ENTER, false)]
        );
        sent.borrow_mut().clear();
        step(release, &mut down, &mut keyboard);
        assert!(
            sent.borrow().is_empty(),
            "a release from before the transition sends nothing"
        );
        step(press, &mut down, &mut keyboard);
        assert_eq!(*sent.borrow(), [(Key::KEY_ENTER, true)]);
    }

    /// v9 ticket 118: the computer's time stepping back (reports then have later stamps than
    /// now) while a trigger is held still lets go of its key, and a report queued before a
    /// transition still fires nothing after it.
    #[test]
    fn a_clock_that_steps_back_neither_sticks_a_trigger_nor_replays_one() {
        let seconds = std::time::Duration::from_secs;
        let mut pad = Pad::stand_in();
        let rt = Control::button(7);
        let push = |pad: &mut Pad, value| {
            let button = gilrs::Button::RightTrigger2;
            pad.stand_in_push(Raw::Motion(Motion::Trigger(button, value)));
            pad.queued.as_mut().unwrap().back_mut().unwrap().time += seconds(60);
        };
        pad.time = Clock::stopped();
        pad.cancel_pulls_and_gestures();
        pad.time.advance(seconds(1));
        assert_eq!(pad.poll(false), None);
        push(&mut pad, 0.6);
        assert_eq!(pad.poll(false), Some(Change::Event(Event::Press(rt))));
        push(&mut pad, 0.0);
        let up = Change::Event(Event::Release(rt, ReleaseType::ButtonUp));
        assert_eq!(pad.poll(false), Some(up));

        assert_eq!(pad.poll(false), None);
        push(&mut pad, 0.6);
        pad.time.advance(seconds(1));
        pad.cancel_pulls_and_gestures();
        assert_eq!(pad.poll(false), None, "queued before the transition");
    }
    /// v9 ticket 118: a first report with an old stamp (`Pad::nothing_waited`).
    #[test]
    fn a_hard_pull_whose_first_report_has_an_old_stamp_stays_hard() {
        let mut pad = Pad::stand_in();
        pad.time = Clock::stopped();
        pad.time.advance(std::time::Duration::from_secs(5));
        pad.tuning.hard_point = Some(90);
        pad.hard_triggers = [true; 2];
        assert_eq!(pad.poll(false), None);
        let pull = |pad: &mut Pad, value, late| {
            pad.stand_in_push(Raw::Motion(Motion::Trigger(
                gilrs::Button::RightTrigger2,
                value,
            )));
            pad.stand_in_older(std::time::Duration::from_millis(late));
            pad.poll(false)
        };
        pad.time.advance(std::time::Duration::from_millis(5));
        assert_eq!(pull(&mut pad, 0.5, 664), None, "still deciding");
        pad.time.advance(std::time::Duration::from_millis(20));
        let hard = Control {
            direction: 1,
            ..Control::button(7)
        };
        assert_eq!(
            pull(&mut pad, 1.0, 0),
            Some(Change::TriggerAction(Event::Press(hard)))
        );
    }
    #[test]
    fn dual_trigger_decides_once_and_cancels_pending_pulls() {
        let rt = Control::button(7);
        let hard = Control { direction: 1, ..rt };
        let start = std::time::Instant::now();
        let at = |ms| start + std::time::Duration::from_millis(ms);
        let press = |c| Change::TriggerAction(Event::Press(c));
        let release = |c| Change::TriggerAction(Event::Release(c, ReleaseType::ButtonUp));
        let mut pull = TriggerPull::default();
        assert!(pull.start(rt, 0.5, at(0), Some(90)).is_empty());
        assert_eq!(pull.update(rt, 0.95, at(50)), [press(hard)]);
        assert!(pull.update(rt, 0.7, at(80)).is_empty());
        assert_eq!(pull.release(rt), [release(hard)]);

        assert!(pull.start(rt, 0.5, at(100), Some(90)).is_empty());
        assert!(pull.tick(rt, at(219)).is_empty());
        assert_eq!(pull.tick(rt, at(220)), [press(rt)]);
        assert!(pull.update(rt, 1.0, at(240)).is_empty());
        assert_eq!(pull.release(rt), [release(rt)]);

        assert!(pull.start(rt, 0.5, at(250), Some(90)).is_empty());
        assert_eq!(pull.update(rt, 0.4, at(260)), [press(rt)]);
        assert_eq!(pull.release(rt), [release(rt)]);
        assert!(pull.start(rt, 0.5, at(270), Some(90)).is_empty());
        assert_eq!(pull.release(rt), [press(rt), release(rt)]);

        assert!(pull.start(rt, 0.5, at(280), Some(90)).is_empty());
        pull.cancel();
        assert!(pull.tick(rt, at(400)).is_empty());
        assert!(pull.update(rt, 1.0, at(401)).is_empty());
        assert!(pull.release(rt).is_empty());
        assert_eq!(pull.start(rt, 1.0, at(410), Some(90)), [press(hard)]);
        assert_eq!(pull.release(rt), [release(hard)]);

        assert_eq!(
            pull.start(rt, 0.5, at(420), None),
            [Change::Event(Event::Press(rt))]
        );
        assert_eq!(
            pull.release(rt),
            [Change::Event(Event::Release(rt, ReleaseType::ButtonUp))]
        );
    }

    #[test]
    fn dual_trigger_holds_only_the_chosen_key_and_transition_releases_it() {
        use crate::key::Key;
        use crate::keyboard::Keyboard;
        let rt = Control::button(7);
        let hard = Control { direction: 1, ..rt };
        let mut keyboard = Keyboard::new(&[
            Mapping::new(rt, "A", "hold").unwrap(),
            Mapping::new(hard, "B", "hold").unwrap(),
        ])
        .unwrap();
        let mut sent = Vec::new();
        let mut emit = |key, on| {
            sent.push((key, on));
            Ok(())
        };
        let now = std::time::Instant::now();
        let mut pull = TriggerPull::default();
        assert!(pull.start(rt, 0.4, now, Some(90)).is_empty());
        let mut send = |keyboard: &mut Keyboard, changes| {
            for change in changes {
                let Change::TriggerAction(event) = change else {
                    panic!("expected a decided pull")
                };
                keyboard.observe_at(event, now, &mut emit).unwrap();
            }
        };
        send(&mut keyboard, pull.update(rt, 1.0, now));
        assert!(keyboard.active(hard));
        assert!(!keyboard.active(rt));
        keyboard.clear(&mut emit).unwrap();
        pull.cancel();
        assert!(pull.release(rt).is_empty());
        assert_eq!(sent, [(Key::KEY_B, true), (Key::KEY_B, false)]);
    }

    /// v7.9 ticket 10: each Xbox program's own mouse stick. In Program 2 (none) the right
    /// stick's directions fire; switching to Program 1 (right) drops the held direction, the
    /// stick fires nothing and moves the pointer; back in Program 2 it waits for the centre,
    /// then fires on a fresh push (nothing replays).
    #[test]
    fn each_xbox_program_has_its_own_mouse_stick() {
        use gilrs::Axis::RightStickY;
        let mut config = crate::mappings::Config::default();
        config.tuning.dead_zone = 15;
        config.tuning.mouse_speed = 10;
        config.xbox_mouse[0] = crate::mappings::MouseStick::Right;
        let (one, two) = (config.tuning_in(1), config.tuning_in(2));
        let up = Control::button(STICK_BASE + 4); // right stick up
        let (mut down, mut pad) = (HashSet::new(), Analog::default());
        let feed = |y: f32,
                    tuning: &crate::mappings::Tuning,
                    down: &mut HashSet<Control>,
                    pad: &mut Analog| {
            analog(down, pad, Motion::Axis(RightStickY, y), tuning)
        };
        assert_eq!(
            feed(0.9, &two, &mut down, &mut pad),
            [Change::Event(Event::Press(up))]
        );
        assert!(retune(&mut down, &mut pad, &two, &one), "a transition");
        assert!(!down.contains(&up), "the held direction is dropped");
        assert!(
            feed(0.95, &one, &mut down, &mut pad).is_empty(),
            "the mouse stick fires nothing"
        );
        let mut carry = (0.0, 0.0);
        let (_, dy) = pointer_step(pad.right, &one, 0.1, &mut carry);
        assert!(dy < 0, "it moves the pointer up: {dy}");
        assert!(retune(&mut down, &mut pad, &one, &two));
        assert!(
            feed(0.9, &two, &mut down, &mut pad).is_empty(),
            "waits for the centre"
        );
        assert!(feed(0.0, &two, &mut down, &mut pad).is_empty());
        assert_eq!(
            feed(0.9, &two, &mut down, &mut pad),
            [Change::Event(Event::Press(up))]
        );
        assert!(
            !retune(&mut down, &mut pad, &two, &config.tuning_in(3)),
            "same stick: no transition"
        );
    }

    #[test]
    fn trigger_edges_without_analog_reports_fire_and_release_once() {
        use gilrs::{Button, EventType::*};
        let tuning = crate::mappings::Tuning {
            trigger: 90,
            ..Default::default()
        };
        let mut down = HashSet::new();
        let mut pad = Analog::default();
        let rt = Button::RightTrigger2;
        let code = rt.to_nec().unwrap();
        let control = control(rt).unwrap();
        let mut feed = |event| {
            trigger_motion(event)
                .map(|motion| analog(&mut down, &mut pad, motion, &tuning))
                .unwrap_or_default()
        };
        assert!(feed(ButtonReleased(rt, code)).is_empty());
        assert_eq!(
            feed(ButtonPressed(rt, code)),
            [Change::Event(Event::Press(control))]
        );
        assert!(feed(ButtonChanged(rt, 1.0, code)).is_empty());
        assert_eq!(
            feed(ButtonReleased(rt, code)),
            [Change::Event(Event::Release(
                control,
                ReleaseType::ButtonUp
            ))]
        );
        assert!(feed(ButtonChanged(rt, 0.0, code)).is_empty());
        assert_eq!(
            feed(ButtonPressed(rt, code)),
            [Change::Event(Event::Press(control))]
        );
        assert_eq!(pad.rt, 1.0);
        assert_eq!(pad.trigger_peak[1], 1.0);
    }

    /// v7 ticket 08: a trigger fires once at the tuned fire point and re-arms only after it
    /// eases off; a stick ignores drift inside the dead zone and reports its direction.
    #[test]
    fn triggers_fire_at_the_tuned_point_and_sticks_ignore_their_dead_zone() {
        let tuning = crate::mappings::Tuning {
            layers: vec![LAYER_DEFAULT],
            rumble_strength: crate::mappings::RumbleStrength::Medium,
            rumble_ms: 300,
            rumble_triggers: false,
            hold_ms: 400,
            double_ms: 300,
            combo_ms: crate::mappings::DEFAULT_COMBO_MS,
            dead_zone: 15,
            trigger: 30,
            ..Default::default()
        };
        let mut pad = Analog::default();
        let mut down = HashSet::new();
        let lt = control(gilrs::Button::LeftTrigger2).unwrap();
        let mut feed = |kind| analog(&mut down, &mut pad, kind, &tuning);
        assert!(feed(Motion::Trigger(gilrs::Button::LeftTrigger2, 0.2)).is_empty());
        assert_eq!(
            feed(Motion::Trigger(gilrs::Button::LeftTrigger2, 0.35)),
            [Change::Event(Event::Press(lt))]
        );
        assert!(feed(Motion::Trigger(gilrs::Button::LeftTrigger2, 0.9)).is_empty());
        // Easing just under the fire point doesn't release (5% hysteresis) ...
        assert!(feed(Motion::Trigger(gilrs::Button::LeftTrigger2, 0.27)).is_empty());
        // ... well under it does, and re-arms.
        assert_eq!(
            feed(Motion::Trigger(gilrs::Button::LeftTrigger2, 0.1)),
            [Change::Event(Event::Release(lt, ReleaseType::ButtonUp))]
        );
        assert_eq!(
            feed(Motion::Trigger(gilrs::Button::LeftTrigger2, 0.31)),
            [Change::Event(Event::Press(lt))]
        );
        // A 3% fire point still releases at rest.
        let low = crate::mappings::Tuning {
            layers: vec![LAYER_DEFAULT],
            rumble_strength: crate::mappings::RumbleStrength::Medium,
            rumble_ms: 300,
            rumble_triggers: false,
            hold_ms: 400,
            double_ms: 300,
            combo_ms: crate::mappings::DEFAULT_COMBO_MS,
            trigger: 3,
            ..Default::default()
        };
        let (mut low_pad, mut low_down) = (Analog::default(), HashSet::new());
        let rt = control(gilrs::Button::RightTrigger2).unwrap();
        let mut pull = |v| {
            analog(
                &mut low_down,
                &mut low_pad,
                Motion::Trigger(gilrs::Button::RightTrigger2, v),
                &low,
            )
        };
        assert_eq!(pull(0.5), [Change::Event(Event::Press(rt))]);
        assert_eq!(
            pull(0.0),
            [Change::Event(Event::Release(rt, ReleaseType::ButtonUp))]
        );
        let up = Control::button(STICK_BASE); // Left stick up
        let down_dir = Control::button(STICK_BASE + 1);
        assert_eq!(up.label(), "Xbox Left stick up");
        assert!(feed(Motion::Axis(gilrs::Axis::LeftStickY, 0.1)).is_empty());
        // A push fires at half travel (or the dead zone, if larger).
        assert!(feed(Motion::Axis(gilrs::Axis::LeftStickY, 0.4)).is_empty());
        assert_eq!(
            feed(Motion::Axis(gilrs::Axis::LeftStickY, 0.6)),
            [Change::Event(Event::Press(up))]
        );
        // Flipping straight to the other side releases first.
        assert_eq!(
            feed(Motion::Axis(gilrs::Axis::LeftStickY, -0.7)),
            [
                Change::Event(Event::Release(up, ReleaseType::ButtonUp)),
                Change::Event(Event::Press(down_dir))
            ]
        );
        assert_eq!(
            feed(Motion::Axis(gilrs::Axis::LeftStickY, -0.05)),
            [Change::Event(Event::Release(
                down_dir,
                ReleaseType::ButtonUp
            ))]
        );
        assert_eq!(pad.left, (0.0, -0.05));
        assert_eq!(pad.lt, 0.31);
    }

    /// v7 ticket 09: holding LB switches to layer 2. The switch is a transition: a button
    /// held across it is released, doesn't fire on release, and fires its layer-2 action on
    /// its next press. LB itself is the layer key, never a mapping.
    /// v7 ticket 75: in angle mode a stick fires the range it points into (0° = up,
    /// clockwise), never its linear directions; moving on releases before pressing; the
    /// dead zone fires nothing; a mode change waits for the stick to be let go.
    #[test]
    fn angle_mode_fires_the_range_the_stick_points_into() {
        use crate::mappings::{StickMode, Tuning};
        let mut tuning = Tuning::default(); // dead zone 15%
        tuning.sticks[0] = StickMode::sectors();
        let (mut down, mut pad) = (HashSet::new(), Analog::default());
        // Moves the left stick to `deg` at `push` (0–1) in one step.
        let push = |deg: f32,
                    push: f32,
                    tuning: &Tuning,
                    down: &mut HashSet<Control>,
                    pad: &mut Analog| {
            let (x, y) = (deg.to_radians().sin() * push, deg.to_radians().cos() * push);
            pad.left = (x, y);
            analog(down, pad, Motion::Axis(gilrs::Axis::LeftStickY, y), tuning)
        };
        let range = |i: u8| Control::button(ANGLE_BASE + i);
        let press = |c| Change::Event(Event::Press(c));
        let release = |c| Change::Event(Event::Release(c, ReleaseType::ButtonUp));
        assert_eq!(angle_of(0.0, 1.0), 0.0);
        assert_eq!(angle_of(1.0, 0.0), 90.0);
        assert_eq!(angle_of(-1.0, 0.0), 270.0);
        // 65° fires the 45°–90° sector, not "left" or "up".
        assert_eq!(
            push(65.0, 0.8, &tuning, &mut down, &mut pad),
            [press(range(1))]
        );
        assert_eq!(down, HashSet::from([range(1)]));
        assert_eq!(
            push(70.0, 0.9, &tuning, &mut down, &mut pad),
            [],
            "same range: held once"
        );
        assert_eq!(
            push(100.0, 0.8, &tuning, &mut down, &mut pad),
            [release(range(1)), press(range(2))]
        );
        // Back inside the dead zone: released; a drift-sized push fires nothing.
        assert_eq!(
            push(100.0, 0.1, &tuning, &mut down, &mut pad),
            [release(range(2))]
        );
        assert_eq!(
            push(300.0, 0.3, &tuning, &mut down, &mut pad),
            [],
            "under half travel"
        );
        assert_eq!(
            push(300.0, 0.6, &tuning, &mut down, &mut pad),
            [press(range(6))]
        );
        push(0.0, 0.0, &tuning, &mut down, &mut pad);
        // The right stick stays linear.
        pad.right = (0.8, 0.0);
        let right = analog(
            &mut down,
            &mut pad,
            Motion::Axis(gilrs::Axis::RightStickX, 0.8),
            &tuning,
        );
        assert_eq!(right, [press(Control::button(STICK_BASE + 7))]);
        // The user's own ranges, one wrapping through 0°; a gap fires nothing.
        tuning.sticks[0] = StickMode::Angle(vec![(50, 80), (330, 30)]);
        assert_eq!(
            push(65.0, 0.8, &tuning, &mut down, &mut pad),
            [press(range(0))]
        );
        assert_eq!(
            push(40.0, 0.8, &tuning, &mut down, &mut pad),
            [release(range(0))]
        );
        assert_eq!(
            push(10.0, 0.8, &tuning, &mut down, &mut pad),
            [press(range(1))]
        );
        assert_eq!(push(345.0, 0.8, &tuning, &mut down, &mut pad), []);
        // Changing the mode while pushed: its held range is forgotten, and nothing fires until
        // the stick is let go and pushed again.
        let mut linear = tuning.clone();
        linear.sticks[0] = StickMode::Linear;
        assert!(retune(&mut down, &mut pad, &tuning, &linear));
        assert!(!down.contains(&range(1)) && down.contains(&Control::button(STICK_BASE + 7)));
        assert_eq!(
            push(270.0, 0.9, &linear, &mut down, &mut pad),
            [],
            "still pushed"
        );
        assert_eq!(push(0.0, 0.0, &linear, &mut down, &mut pad), []);
        pad.left = (-0.9, 0.0);
        let left = analog(
            &mut down,
            &mut pad,
            Motion::Axis(gilrs::Axis::LeftStickX, -0.9),
            &linear,
        );
        assert_eq!(
            left,
            [press(Control::button(STICK_BASE + 2))],
            "fresh push: linear left"
        );
        assert!(
            !retune(&mut down, &mut pad, &linear, &linear.clone()),
            "no mode change"
        );
        assert_eq!(button_name(ANGLE_BASE + 17), "Right stick angle range 2");
    }

    #[test]
    fn holding_lb_switches_layers_as_a_transition() {
        use crate::key::Key;
        use std::cell::RefCell;
        let a = control(gilrs::Button::South).unwrap();
        assert!(is_layer_key(
            control(gilrs::Button::LeftTrigger).unwrap(),
            &[LAYER_DEFAULT]
        ));
        assert!(
            layer(&[], 1)
                .iter()
                .all(|m| !is_layer_key(m.control, &[LAYER_DEFAULT]))
        );
        // v7.8 ticket 23: with RB (index 5) as the layer button, RB is it and LB isn't.
        let (lb, rb) = (Control::button(4), Control::button(5));
        assert!(is_layer_key(rb, &[5]) && !is_layer_key(lb, &[5]) && !is_reserved(lb, &[5]));
        let mut second = Mapping::new(a, "F7", "hold").unwrap();
        second.context = crate::mappings::Context::xbox(1, 2);
        let saved = [second];
        assert_eq!(layer(&saved, 2).len(), 1, "layer 2 has no defaults");
        let sent = RefCell::new(Vec::new());
        let mut emit = |key, down| {
            sent.borrow_mut().push((key, down));
            Ok(())
        };
        let mut keyboard = crate::keyboard::Keyboard::new(&layer(&saved, 1)).unwrap();
        keyboard.resume();
        keyboard.observe(Event::Press(a), &mut emit).unwrap();
        // LB pressed: what the session does on a layer change.
        keyboard.pause(&mut emit).unwrap();
        keyboard.replace(&layer(&saved, 2)).unwrap();
        keyboard.resume();
        assert_eq!(
            *sent.borrow(),
            [(Key::KEY_ENTER, true), (Key::KEY_ENTER, false)]
        );
        sent.borrow_mut().clear();
        keyboard
            .observe(Event::Release(a, ReleaseType::ButtonUp), &mut emit)
            .unwrap();
        assert!(sent.borrow().is_empty());
        keyboard.observe(Event::Press(a), &mut emit).unwrap();
        assert_eq!(*sent.borrow(), [(Key::KEY_F7, true)]);
    }

    /// v7.9 ticket 112: with no layer buttons, LB is an ordinary button: it fires its own
    /// layer 1 assignment and never enters a layer.
    #[test]
    fn with_no_layer_buttons_lb_fires_its_own_assignment() {
        use crate::key::Key;
        use std::cell::RefCell;
        let lb = control(gilrs::Button::LeftTrigger).unwrap();
        let none: &[u8] = &[];
        assert_eq!(layer_of(lb, none), None);
        assert!(!is_reserved(lb, none));
        assert_eq!(layer_holder(None, lb, true, none), None, "no layer entered");
        let mut m = Mapping::new(lb, "F3", "hold").unwrap();
        m.context = crate::mappings::Context::xbox(1, 1);
        let saved = [m];
        let sent = RefCell::new(Vec::new());
        let mut emit = |key, down| {
            sent.borrow_mut().push((key, down));
            Ok(())
        };
        let mut keyboard = crate::keyboard::Keyboard::new(&layer(&saved, 1)).unwrap();
        keyboard.resume();
        keyboard.observe(Event::Press(lb), &mut emit).unwrap();
        keyboard
            .observe(Event::Release(lb, ReleaseType::ButtonUp), &mut emit)
            .unwrap();
        assert_eq!(*sent.borrow(), [(Key::KEY_F3, true), (Key::KEY_F3, false)]);
    }

    /// v7.9 ticket 11: layers 2 to 8 each select their own mappings; with two layer buttons
    /// held the first wins (the second does nothing, even after the first is let go, until
    /// it is pressed again); every layer change releases held keys.
    #[test]
    fn up_to_eight_layers_one_at_a_time() {
        use crate::key::Key;
        use std::cell::RefCell;
        let a = control(gilrs::Button::South).unwrap();
        // LB layer 2, RB layer 3, LT layer 4 … D-pad up layer 8.
        let layers = [4, 5, 6, 7, 11, 12, 13];
        let keys = ["F2", "F3", "F4", "F5", "F6", "F7", "F8"];
        let saved = (2..=8u8)
            .zip(keys)
            .map(|(n, key)| {
                let mut m = Mapping::new(a, key, "hold").unwrap();
                m.context = crate::mappings::Context::xbox(3, n);
                m
            })
            .collect::<Vec<_>>();
        for (n, key) in (2..=8u8).zip(keys) {
            let on = layer_in(&saved, 3, n);
            assert_eq!(on.len(), 1, "layer {n}: only its own");
            assert_eq!(on[0].keys, [key]);
            assert_eq!(
                layer_of(Control::button(layers[usize::from(n) - 2]), &layers),
                Some(n)
            );
        }
        assert_eq!(layer_of(a, &layers), None);
        // One at a time.
        let (lb, rb) = (Control::button(4), Control::button(5));
        let holder = layer_holder(None, rb, true, &layers);
        assert_eq!(holder, Some(rb), "RB first: layer 3");
        assert_eq!(
            layer_holder(holder, lb, true, &layers),
            Some(rb),
            "LB too: still RB"
        );
        let after = layer_holder(holder, rb, false, &layers);
        assert_eq!(
            after, None,
            "RB let go: layer 1, LB still held does nothing"
        );
        assert_eq!(layer_holder(after, lb, false, &layers), None);
        assert_eq!(
            layer_holder(None, lb, true, &layers),
            Some(lb),
            "LB pressed again: layer 2"
        );
        assert_eq!(
            layer_holder(None, a, true, &layers),
            None,
            "A is no layer button"
        );
        // A layer change releases held keys: what the session does on one.
        let sent = RefCell::new(Vec::new());
        let mut emit = |key, down| {
            sent.borrow_mut().push((key, down));
            Ok(())
        };
        let mut keyboard = crate::keyboard::Keyboard::new(&layer_in(&saved, 3, 3)).unwrap();
        keyboard.resume();
        keyboard.observe(Event::Press(a), &mut emit).unwrap();
        keyboard.pause(&mut emit).unwrap();
        keyboard.replace(&layer_in(&saved, 3, 8)).unwrap();
        keyboard.resume();
        assert_eq!(*sent.borrow(), [(Key::KEY_F3, true), (Key::KEY_F3, false)]);
        sent.borrow_mut().clear();
        keyboard
            .observe(Event::Release(a, ReleaseType::ButtonUp), &mut emit)
            .unwrap();
        assert!(
            sent.borrow().is_empty(),
            "the old press's release is ignored"
        );
        keyboard.observe(Event::Press(a), &mut emit).unwrap();
        assert_eq!(
            *sent.borrow(),
            [(Key::KEY_F8, true)],
            "layer 8 on the next press"
        );
    }

    /// v7 ticket 10: Akai pads and Xbox buttons share one keyboard; interleaved presses
    /// each fire once and release their own key.
    #[test]
    fn midi_pads_and_xbox_buttons_interleave_in_one_keyboard() {
        use crate::key::Key;
        let pad = Control::from_note(10, 36).unwrap();
        let a = control(gilrs::Button::South).unwrap();
        let mut all = vec![Mapping::new(pad, "Shift", "hold").unwrap()];
        all.extend(layout(&[]));
        let mut keyboard = crate::keyboard::Keyboard::new(&all).unwrap();
        keyboard.resume();
        let mut sent = Vec::new();
        let mut emit = |key, down| {
            sent.push((key, down));
            Ok(())
        };
        for event in [
            Event::Press(pad),
            Event::Press(a),
            Event::Release(pad, ReleaseType::NoteOff),
            Event::Release(a, ReleaseType::ButtonUp),
        ] {
            keyboard.observe(event, &mut emit).unwrap();
        }
        assert_eq!(
            sent,
            [
                (Key::KEY_LEFTSHIFT, true),
                (Key::KEY_ENTER, true),
                (Key::KEY_LEFTSHIFT, false),
                (Key::KEY_ENTER, false),
            ]
        );
    }

    #[test]
    fn xbox_button_with_the_dpad_cycles_and_a_one_second_hold_toggles_the_lock() {
        use std::time::{Duration, Instant};
        let at = Instant::now();
        let ms = |n| at + Duration::from_millis(n);
        let guide = control(gilrs::Button::Mode).unwrap();
        let right = control(gilrs::Button::DPadRight).unwrap();
        let up = control(gilrs::Button::DPadUp).unwrap();
        let a = control(gilrs::Button::South).unwrap();
        let mut g = Guide::default();
        assert_eq!(
            g.event(&Event::Press(right), ms(0), false, true),
            (None, false),
            "D-pad alone is a mapping"
        );
        assert_eq!(
            g.event(&Event::Press(guide), ms(0), false, true),
            (None, true)
        );
        assert_eq!(
            g.event(&Event::Press(right), ms(100), false, true),
            (Some(GuideAction::Cycle { forward: true }), true)
        );
        assert_eq!(
            g.event(&Event::Press(up), ms(200), false, true),
            (Some(GuideAction::Cycle { forward: false }), true)
        );
        assert_eq!(
            g.event(&Event::Press(a), ms(250), false, true),
            (None, false)
        );
        assert_eq!(g.tick(ms(1500)), None, "used for cycling: no lock toggle");
        g.event(
            &Event::Release(guide, ReleaseType::ButtonUp),
            ms(1600),
            false,
            true,
        );
        g.event(&Event::Press(guide), ms(2000), false, true);
        assert_eq!(g.tick(ms(2900)), None);
        assert_eq!(g.tick(ms(3000)), Some(GuideAction::ToggleLock));
        assert_eq!(g.tick(ms(3500)), None, "once per hold");
        g.event(
            &Event::Release(guide, ReleaseType::ButtonUp),
            ms(3600),
            false,
            true,
        );
        g.event(&Event::Press(guide), ms(4000), false, true);
        g.event(
            &Event::Release(guide, ReleaseType::ButtonUp),
            ms(4500),
            false,
            true,
        );
        assert_eq!(g.tick(ms(5500)), None, "letting go early cancels");
        g.event(&Event::Press(guide), ms(6000), false, true);
        g.cancel();
        assert_eq!(g.tick(ms(7500)), None, "a pause or clear cancels");
    }

    /// v7.9 ticket 19: an Xbox-button assignment replaces the built-in gesture for that
    /// press: the press, the D-pad and the release all pass to the mappings and nothing
    /// cycles or locks. With the assignment gone (restored), the gesture is back. A press
    /// keeps its kind until its release, whatever the assignment does meanwhile.
    #[test]
    fn a_mapped_xbox_button_fires_instead_and_restoring_brings_the_built_in_back() {
        use std::time::{Duration, Instant};
        let at = Instant::now();
        let ms = |n| at + Duration::from_millis(n);
        let guide = control(gilrs::Button::Mode).unwrap();
        let right = control(gilrs::Button::DPadRight).unwrap();
        let up = Event::Release(guide, ReleaseType::ButtonUp);
        let mut g = Guide::default();
        assert!(!is_reserved(guide, &[LAYER_DEFAULT]), "mappable");
        // Mapped: the press and release are the mapping's (ticket 63: the D-pad still cycles).
        assert_eq!(
            g.event(&Event::Press(guide), ms(0), true, false),
            (None, false)
        );
        assert_eq!(g.tick(ms(1500)), None, "no lock toggle");
        assert_eq!(g.event(&up, ms(1600), true, false), (None, false));
        // Restored: the gesture again.
        assert_eq!(
            g.event(&Event::Press(guide), ms(2000), false, true),
            (None, true)
        );
        assert_eq!(
            g.event(&Event::Press(right), ms(2100), false, true),
            (Some(GuideAction::Cycle { forward: true }), true)
        );
        assert_eq!(g.event(&up, ms(2200), false, true), (None, true));
        assert_eq!(
            g.event(&Event::Press(guide), ms(3000), false, true),
            (None, true)
        );
        assert_eq!(g.tick(ms(4000)), Some(GuideAction::ToggleLock));
        // Mapped mid-press: the gesture's press keeps its release; and the other way round.
        assert_eq!(g.event(&up, ms(4100), true, false), (None, true));
        assert_eq!(
            g.event(&Event::Press(guide), ms(5000), true, false),
            (None, false)
        );
        assert_eq!(g.event(&up, ms(5100), false, true), (None, false));
        assert_eq!(
            g.event(&up, ms(5200), false, true),
            (None, true),
            "no press seen"
        );
    }

    /// v7.9 ticket 63: a mapped Xbox button keeps Xbox + D-pad as the way out of a locked
    /// profile: the D-pad cycles and is swallowed, the press and release still go to the
    /// mapping, and held alone it never toggles the lock. A clear (the profile switch's
    /// release of held keys) ends the hold.
    #[test]
    fn a_mapped_xbox_button_still_cycles_with_the_dpad_but_never_locks() {
        use std::time::{Duration, Instant};
        let at = Instant::now();
        let ms = |n| at + Duration::from_millis(n);
        let guide = control(gilrs::Button::Mode).unwrap();
        let left = control(gilrs::Button::DPadLeft).unwrap();
        let up = Event::Release(guide, ReleaseType::ButtonUp);
        let mut g = Guide::default();
        assert_eq!(
            g.event(&Event::Press(guide), ms(0), true, false),
            (None, false)
        );
        assert_eq!(g.tick(ms(2000)), None, "held alone 2 s: no lock toggle");
        assert_eq!(
            g.event(&Event::Press(left), ms(2100), true, false),
            (Some(GuideAction::Cycle { forward: false }), true)
        );
        assert_eq!(g.tick(ms(4000)), None);
        assert_eq!(
            g.event(&up, ms(4100), true, false),
            (None, false),
            "release: the mapping's"
        );
        assert_eq!(
            g.event(&Event::Press(left), ms(4200), true, false),
            (None, false),
            "let go: the D-pad is a mapping again"
        );
        g.event(&Event::Press(guide), ms(5000), true, false);
        g.cancel();
        assert_eq!(
            g.event(&Event::Press(left), ms(5100), true, false),
            (None, false)
        );
        assert_eq!(
            g.event(&up, ms(5200), true, false),
            (None, false),
            "still its release"
        );
    }

    /// v7 ticket 22: the mouse stick moves the pointer by its push past the dead zone, scaled
    /// by speed, keeps fractions, and its directions stop firing.
    #[test]
    fn mouse_stick_moves_by_push_past_the_dead_zone_and_keeps_fractions() {
        let tuning = crate::mappings::Tuning {
            layers: vec![LAYER_DEFAULT],
            rumble_strength: crate::mappings::RumbleStrength::Medium,
            rumble_ms: 300,
            rumble_triggers: false,
            hold_ms: 400,
            double_ms: 300,
            combo_ms: crate::mappings::DEFAULT_COMBO_MS,
            dead_zone: 15,
            mouse_speed: 10,
            mouse: crate::mappings::MouseStick::Left,
            ..Default::default()
        };
        let mut carry = (0.0, 0.0);
        assert_eq!(
            pointer_step((0.1, -0.1), &tuning, 0.1, &mut carry),
            (0, 0),
            "drift"
        );
        // Full right push for 0.1 s at speed 10: 40 px; full up push moves up (negative y).
        assert_eq!(
            pointer_step((1.0, 1.0), &tuning, 0.1, &mut carry),
            (40, -40)
        );
        let mut carry = (0.0, 0.0);
        let mut total = 0;
        for _ in 0..10 {
            total += pointer_step((0.2, 0.0), &tuning, 0.01, &mut carry).0;
        }
        assert_eq!(total, 2, "slow moves add up instead of vanishing");
        let mut down = HashSet::new();
        let mut pad = Analog::default();
        assert!(
            analog(
                &mut down,
                &mut pad,
                Motion::Axis(gilrs::Axis::LeftStickY, 0.9),
                &tuning
            )
            .is_empty()
        );
        assert_eq!(
            pad.left.1, 0.9,
            "the position is still kept for the pointer"
        );
        assert!(
            !analog(
                &mut down,
                &mut pad,
                Motion::Axis(gilrs::Axis::RightStickY, 0.9),
                &tuning
            )
            .is_empty()
        );
    }

    #[test]
    fn headset_audio_is_reported_from_the_driver_and_cards_never_guessed() {
        let cards = " 0 [M3 ]: USB-Audio - MPK mini 3\n";
        let xbox_card = " 5 [Controller ]: XboxGIP - Xbox Wireless Controller audio\n";
        assert!(headset_status(&[], cards, false).contains("no Xbox controller"));
        assert!(headset_status(&["xpad"], cards, false).contains("needs the xone driver"));
        assert!(
            headset_status(&["xone-wired"], cards, false).contains("no controller audio device")
        );
        assert!(
            headset_status(&["xone-wired"], &format!("{cards}{xbox_card}"), false)
                .contains("available")
        );
        assert!(headset_status(&["xpad"], xbox_card, false).contains("needs the xone driver"));
        // v7 ticket 107: on Bluetooth only, never available, and the reason says why.
        let bluetooth = headset_status(&[], cards, true);
        assert!(
            bluetooth.contains("unavailable: the controller is on Bluetooth"),
            "{bluetooth}"
        );
        // A USB controller on xone with its audio card still counts, Bluetooth or not.
        assert!(headset_status(&["xone-wired"], xbox_card, true).contains(": available"),);
    }

    /// v7 ticket 107: `doctor` names each controller's connection from its gilrs uuid, and the
    /// headset check finds a Bluetooth Xbox controller in /sys/class/input (fixture files).
    #[test]
    fn bluetooth_controllers_are_named_and_found_in_sysfs() {
        let uuid = |bus: u8| {
            let mut id = [0; 16];
            id[0] = bus;
            id
        };
        assert_eq!(connection(uuid(0x03)), "USB");
        assert_eq!(connection(uuid(0x05)), "Bluetooth");
        assert_eq!(connection(uuid(0x06)), "bus 0x0006");
        let dir = std::env::temp_dir().join(format!("vibeconsole-input-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let device = |name: &str, bus: &str, label: &str| {
            let id = dir.join(name).join("id");
            std::fs::create_dir_all(&id).unwrap();
            std::fs::write(id.join("bustype"), format!("{bus}\n")).unwrap();
            std::fs::write(dir.join(name).join("name"), format!("{label}\n")).unwrap();
        };
        assert!(!bluetooth_xbox(&dir), "no folder: nothing found");
        device("input3", "0003", "Microsoft X-Box One pad");
        device("input9", "0005", "HyperX Cloud III S");
        assert!(
            !bluetooth_xbox(&dir),
            "USB Xbox and a Bluetooth headset aren't it"
        );
        device("input43", "0005", "Xbox Wireless Controller");
        assert!(bluetooth_xbox(&dir));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// v7 ticket 107: a Bluetooth drop is the same gilrs Disconnected as an unplug: the held
    /// key is released, the release from before the drop sends nothing, and after reconnecting
    /// the first press fires once.
    #[test]
    fn a_bluetooth_drop_releases_held_keys_and_the_first_press_after_reconnect_fires() {
        use crate::key::Key;
        let mut keyboard = crate::keyboard::Keyboard::new(&layout(&[])).unwrap();
        let mut sent = Vec::new();
        let mut down = HashSet::new();
        let a = Kind::Pressed(gilrs::Button::South);
        let up = Kind::Released(gilrs::Button::South);
        let pad = "Xbox Wireless Controller";
        let feed = |kind,
                    down: &mut HashSet<Control>,
                    keyboard: &mut crate::keyboard::Keyboard,
                    sent: &mut Vec<_>| {
            let mut emit = |key, on| {
                sent.push((key, on));
                Ok(())
            };
            match change(down, kind, pad) {
                Some(Change::Event(event) | Change::TriggerAction(event)) => {
                    keyboard.observe(event, &mut emit).unwrap();
                }
                // The session's transition (gamepad_transition): every held key released.
                Some(Change::Disconnected(_) | Change::Connected(_)) => {
                    keyboard.clear(&mut emit).unwrap();
                }
                None => {}
            }
        };
        feed(a, &mut down, &mut keyboard, &mut sent);
        feed(Kind::Disconnected, &mut down, &mut keyboard, &mut sent);
        assert_eq!(sent, [(Key::KEY_ENTER, true), (Key::KEY_ENTER, false)]);
        assert!(down.is_empty());
        sent.clear();
        feed(up, &mut down, &mut keyboard, &mut sent);
        feed(Kind::Connected, &mut down, &mut keyboard, &mut sent);
        assert!(sent.is_empty(), "nothing replays: {sent:?}");
        feed(a, &mut down, &mut keyboard, &mut sent);
        feed(up, &mut down, &mut keyboard, &mut sent);
        assert_eq!(sent, [(Key::KEY_ENTER, true), (Key::KEY_ENTER, false)]);
    }

    /// v7 ticket 108: the controller's speaker and mic are found in `pw-dump` by their card;
    /// using the headset makes them the defaults, and unplug, the option going off or quit
    /// puts the old ones back (a never-configured default is cleared). No node: nothing runs.
    #[test]
    fn controller_headset_becomes_the_default_and_the_old_defaults_come_back() {
        let node = |id: u32, class: &str, name: &str, card: &str| {
            format!(
                r#"{{"id":{id},"type":"PipeWire:Interface:Node","info":{{"props":{{"media.class":"{class}","node.name":"{name}","alsa.card_name":"{card}"}}}}}}"#
            )
        };
        let defaults = |sink: &str| {
            format!(
                r#"{{"id":30,"type":"PipeWire:Interface:Metadata","props":{{"metadata.name":"default"}},"metadata":[{{"subject":0,"key":"default.configured.audio.sink","type":"Spa:String:JSON","value":{{"name":"{sink}"}}}}]}}"#
            )
        };
        let dump = format!(
            "[{},{},{},{}]",
            node(65, "Audio/Sink", "alsa_output.nommo", "Razer Nommo Chroma"),
            node(
                117,
                "Audio/Sink",
                "alsa_output.usb-Microsoft_Controller-00.stereo-fallback",
                "Microsoft Xbox Headset"
            ),
            node(
                71,
                "Audio/Source",
                "alsa_input.usb-Microsoft_Controller-00.mono-fallback",
                "Microsoft Xbox Headset"
            ),
            defaults("alsa_output.nommo"),
        );
        let graph = audio_graph(&dump);
        assert_eq!(graph.headset[0].as_ref().map(|n| n.0), Some(117));
        assert_eq!(graph.headset[1].as_ref().map(|n| n.0), Some(71));
        assert_eq!(
            graph.configured,
            [Some("alsa_output.nommo".to_owned()), None]
        );

        let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let fake = |dump: String, calls: std::sync::Arc<std::sync::Mutex<Vec<String>>>| -> Runner {
            Box::new(move |args: &[&str]| {
                calls.lock().unwrap().push(args.join(" "));
                Ok(if args[0] == "pw-dump" {
                    dump.clone()
                } else {
                    String::new()
                })
            })
        };
        let mut audio = HeadsetAudio::new(fake(dump.clone(), calls.clone()));
        audio.follow(false, true).unwrap(); // option off: nothing
        assert!(calls.lock().unwrap().is_empty());
        audio.follow(true, true).unwrap();
        audio.follow(true, true).unwrap(); // nothing changed: nothing again
        assert_eq!(
            *calls.lock().unwrap(),
            ["pw-dump", "wpctl set-default 117", "wpctl set-default 71"]
        );
        calls.lock().unwrap().clear();
        audio.follow(true, false).unwrap(); // unplugged
        assert_eq!(
            *calls.lock().unwrap(),
            ["pw-dump", "wpctl set-default 65", "wpctl clear-default 1"]
        );
        calls.lock().unwrap().clear();
        audio.follow(true, true).unwrap(); // back: used again, then quit puts it back
        drop(audio);
        assert_eq!(
            *calls.lock().unwrap(),
            [
                "pw-dump",
                "wpctl set-default 117",
                "wpctl set-default 71",
                "pw-dump",
                "wpctl set-default 65",
                "wpctl clear-default 1"
            ]
        );

        // xpad, or no headset node: unavailable with the reason; no default changes.
        calls.lock().unwrap().clear();
        let mut none = HeadsetAudio::new(fake(
            format!(
                "[{}]",
                node(65, "Audio/Sink", "alsa_output.nommo", "Razer Nommo Chroma")
            ),
            calls.clone(),
        ));
        let error = none.follow(true, true).unwrap_err().to_string();
        assert!(
            error.contains("unavailable") && error.contains("xone"),
            "{error}"
        );
        assert!(!none.holding());
        drop(none);
        assert_eq!(*calls.lock().unwrap(), ["pw-dump"]);
        assert!(headset_card(
            " 3 [Headset ]: xone-gip-headse - Microsoft Xbox Headset\n"
        ));
        assert!(!headset_card(
            " 0 [Chroma ]: USB-Audio - Razer Nommo Chroma\n"
        ));
    }

    /// v7.9 ticket 279: a switch writes one journal line per stage, each before the stage
    /// runs (unbind, load, bind, unload, save), then what it read back; a failed load writes
    /// the load stage, the rebind and the error. Lines name the stage and driver only.
    #[test]
    fn a_driver_switch_journals_each_stage_before_it_runs() {
        let root = std::env::temp_dir().join(format!("vibeconsole-stages-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (etc, usb) = (root.join("etc"), root.join("usb"));
        std::fs::create_dir_all(&etc).unwrap();
        for dir in ["xone-wired", "xpad"] {
            std::fs::create_dir_all(usb.join(dir)).unwrap();
        }
        for interface in ["1-1:1.0", "1-1:1.1"] {
            std::fs::write(usb.join("xone-wired").join(interface), "").unwrap();
        }
        let loaded = "xone_wired 24576 0 - Live\nxone_gip 81920 3 - Live\n";
        let seen = std::cell::RefCell::new(Vec::<String>::new());
        let mut run = |args: &[&str]| -> crate::Result<String> {
            seen.borrow_mut().push(format!("ran {}", args.join(" ")));
            if args == ["modprobe", "xpad"] {
                for interface in ["1-1:1.0", "1-1:1.1"] {
                    std::fs::write(usb.join("xpad").join(interface), "").unwrap();
                }
            }
            Ok(String::new())
        };
        let mut log = |line: &str| seen.borrow_mut().push(line.to_owned());
        switch_driver("xpad", &etc, &usb, loaded, true, &mut run, &mut log).unwrap();
        let to = "Xbox driver switch to xpad:";
        assert_eq!(
            *seen.borrow(),
            [
                format!("{to} unbind 1-1:1.0, 1-1:1.1 from xone-wired"),
                format!("{to} load xpad"),
                "ran modprobe xpad".into(),
                format!("{to} bind 1-1:1.0, 1-1:1.1 to xpad"),
                format!("{to} unload xone_wired xone_gip"),
                "ran modprobe -r -a xone_wired xone_gip".into(),
                format!("{to} save in {}", etc.display()),
                format!("{to} read back: Xbox driver switched to xpad"),
            ]
        );

        // A failed load: the load stage, the rebind, then the error naming its stage.
        seen.borrow_mut().clear();
        let mut failing = |args: &[&str]| -> crate::Result<String> {
            seen.borrow_mut().push(format!("ran {}", args.join(" ")));
            Err("modprobe: FATAL: Module xone_wired not found".into())
        };
        let mut log = |line: &str| seen.borrow_mut().push(line.to_owned());
        let error = switch_driver(
            "xone",
            &etc,
            &usb,
            "xpad 1 0 - Live\n",
            true,
            &mut failing,
            &mut log,
        )
        .unwrap_err()
        .to_string();
        let to = "Xbox driver switch to xone:";
        assert_eq!(
            *seen.borrow(),
            [
                format!("{to} unbind 1-1:1.0, 1-1:1.1 from xpad"),
                format!("{to} load xone_wired"),
                "ran modprobe xone_wired".into(),
                format!("{to} rebind 1-1:1.0, 1-1:1.1 to xpad"),
                format!("{to} failed: {error}"),
            ]
        );
        // Another word is refused before any line: only xpad and xone reach the journal.
        seen.borrow_mut().clear();
        let mut log = |line: &str| seen.borrow_mut().push(line.to_owned());
        assert!(
            switch_driver(
                "rm -rf",
                &etc,
                &usb,
                "",
                true,
                &mut |_| Ok(String::new()),
                &mut log
            )
            .is_err()
        );
        assert!(seen.borrow().is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// v7 ticket 129: switching to xpad unloads xone, loads xpad, then writes our blacklist
    /// of xone and sets xone's blacklist of xpad aside; back to xone undoes both. A failed load
    /// leaves every file as it was; xone not installed, or another word, runs nothing.
    #[test]
    fn driver_switch_unloads_loads_then_saves_and_a_failure_changes_no_file() {
        let root =
            std::env::temp_dir().join(format!("vibeconsole-modprobe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (etc, usb) = (root.join("etc"), root.join("usb"));
        std::fs::create_dir_all(&etc).unwrap();
        for dir in ["xone-wired", "xpad"] {
            std::fs::create_dir_all(usb.join(dir)).unwrap();
        }
        for interface in ["1-1:1.0", "1-1:1.1"] {
            std::fs::write(usb.join("xone-wired").join(interface), "").unwrap();
        }
        let wrote = |dir: &str, file: &str| std::fs::read_to_string(usb.join(dir).join(file)).ok();
        std::fs::write(etc.join(XONE_FILE), "blacklist xpad\nblacklist mt76x2u\n").unwrap();
        let loaded = "xone_gip_headset 28672 3 - Live\nxone_gip_gamepad 20480 0 - Live\nxone_wired 24576 0 - Live\nxone_gip 81920 3 xone_gip_gamepad - Live\nsnd 1 0 - Live\n";
        let mut ran = Vec::new();
        // Loading xpad binds the free controller (the stand-in kernel); the switch reads it back.
        let mut run = |args: &[&str]| -> crate::Result<String> {
            ran.push(args.join(" "));
            if args == ["modprobe", "xpad"] {
                for interface in ["1-1:1.0", "1-1:1.1"] {
                    std::fs::write(usb.join("xpad").join(interface), "").unwrap();
                }
            }
            Ok(String::new())
        };
        let done = switch_driver("xpad", &etc, &usb, loaded, true, &mut run, &mut |_| {}).unwrap();
        assert_eq!(done, "Xbox driver switched to xpad");
        // Unbound from xone first, then xpad loaded (binding it), then xone unloaded.
        assert_eq!(wrote("xone-wired", "unbind").as_deref(), Some("1-1:1.1"));
        assert_eq!(wrote("xpad", "bind"), None, "already bound by the load");
        assert_eq!(
            ran,
            [
                "modprobe xpad",
                "modprobe -r -a xone_gip_gamepad xone_gip_headset xone_wired xone_gip"
            ]
        );
        assert!(
            std::fs::read_to_string(etc.join(DRIVER_FILE))
                .unwrap()
                .contains("blacklist xone_wired")
        );
        assert!(!etc.join(XONE_FILE).exists() && etc.join(XONE_OFF).exists());

        // A module still in use (the headset card held open) stays loaded; the switch holds.
        let mut busy = |args: &[&str]| -> crate::Result<String> {
            if args[1] == "-r" {
                Err("modprobe: WARNING: Module xone_gip_headset is in use.".into())
            } else {
                Ok(String::new())
            }
        };
        let done = switch_driver("xpad", &etc, &usb, loaded, true, &mut busy, &mut |_| {}).unwrap();
        assert!(done.contains("stay loaded until a reboot"), "{done}");

        // Back to xone undoes both files.
        std::fs::remove_dir_all(usb.join("xone-wired")).unwrap();
        std::fs::create_dir_all(usb.join("xone-wired")).unwrap();
        for interface in ["1-1:1.0", "1-1:1.1"] {
            std::fs::write(usb.join("xpad").join(interface), "").unwrap();
        }
        ran.clear();
        let mut run = |args: &[&str]| -> crate::Result<String> {
            ran.push(args.join(" "));
            Ok(String::new())
        };
        switch_driver(
            "xone",
            &etc,
            &usb,
            "xpad 61440 0 - Live\n",
            true,
            &mut run,
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(ran, ["modprobe xone_wired", "modprobe -r -a xpad"]);
        assert_eq!(wrote("xone-wired", "bind").as_deref(), Some("1-1:1.1"));
        assert!(!etc.join(DRIVER_FILE).exists());
        assert!(etc.join(XONE_FILE).exists() && !etc.join(XONE_OFF).exists());

        // A failed load binds the controller back and saves nothing.
        let mut failing = |args: &[&str]| -> crate::Result<String> {
            if args == ["modprobe", "xone_wired"] {
                Err("modprobe: FATAL: Module xone_wired not found".into())
            } else {
                Ok(String::new())
            }
        };
        std::fs::remove_file(usb.join("xpad/bind")).ok();
        std::fs::write(etc.join(DRIVER_FILE), "kept\n").unwrap();
        let error = switch_driver(
            "xone",
            &etc,
            &usb,
            "xpad 1 0 - Live\n",
            true,
            &mut failing,
            &mut |_| {},
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.starts_with("xbox-driver: load:")
                && error.ends_with("the controller is back on xpad"),
            "{error}"
        );
        assert_eq!(wrote("xpad", "bind").as_deref(), Some("1-1:1.1"));
        assert_eq!(
            std::fs::read_to_string(etc.join(DRIVER_FILE)).unwrap(),
            "kept\n"
        );

        let mut never = |_: &[&str]| -> crate::Result<String> { panic!("nothing may run") };
        assert!(
            switch_driver("xone", &etc, &usb, "", false, &mut never, &mut |_| {})
                .unwrap_err()
                .to_string()
                .contains("xone isn't installed")
        );
        assert!(switch_driver("rm -rf", &etc, &usb, "", true, &mut never, &mut |_| {}).is_err());

        // v7.9 ticket 70: on the USB dongle xpad is refused before anything is unbound, run
        // or written; the dongle works only with xone.
        std::fs::create_dir_all(usb.join("xone-dongle")).unwrap();
        std::fs::write(usb.join("xone-dongle").join("1-2:1.0"), "").unwrap();
        std::fs::write(usb.join("xone-wired").join("1-1:1.0"), "").unwrap();
        for dir in ["xone-wired", "xpad", "xone-dongle"] {
            std::fs::remove_file(usb.join(dir).join("unbind")).ok();
        }
        let snapshot = || {
            std::fs::read_dir(&etc)
                .unwrap()
                .flatten()
                .map(|e| (e.file_name(), std::fs::read(e.path()).unwrap()))
                .collect::<std::collections::BTreeMap<_, _>>()
        };
        let etc_before = snapshot();
        let error = switch_driver("xpad", &etc, &usb, loaded, true, &mut never, &mut |_| {})
            .unwrap_err()
            .to_string();
        assert!(error.starts_with("xbox-driver: link:"), "{error}");
        assert!(
            error.contains("USB dongle") && error.contains("only with xone"),
            "{error}"
        );
        assert!(error.contains("nothing changed"), "{error}");
        assert_eq!(etc_before, snapshot());
        for dir in ["xone-wired", "xpad", "xone-dongle"] {
            assert!(!usb.join(dir).join("unbind").exists(), "{dir} unbound");
        }
        assert_eq!(
            headset_card_id(
                " 0 [Chroma         ]: USB-Audio - Razer Nommo Chroma\n 3 [Headset        ]: xone-gip-headse - Microsoft Xbox Headset\n"
            ),
            Some("Headset".into())
        );
        assert_eq!(
            headset_card_id(" 3 [Head;set ]: xone-gip-headse - Microsoft Xbox Headset\n"),
            None
        );
        assert_eq!(driver_in_use(&["xone-wired"]), Some("xone"));
        assert_eq!(driver_in_use(&["xpad"]), Some("xpad"));
        assert_eq!(driver_in_use(&[]), None);
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// v7.9 ticket 132: on the USB dongle with nothing on xpad, xone is refused before any
    /// unbind, modprobe or file write; a cabled controller on xpad beside it still switches.
    #[test]
    fn xone_on_the_dongle_alone_is_refused_but_a_cabled_xpad_still_switches() {
        let root =
            std::env::temp_dir().join(format!("vibeconsole-dongle-xone-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (etc, usb) = (root.join("etc"), root.join("usb"));
        std::fs::create_dir_all(&etc).unwrap();
        for dir in ["xone-dongle", "xone-wired", "xpad"] {
            std::fs::create_dir_all(usb.join(dir)).unwrap();
        }
        std::fs::write(usb.join("xone-dongle/1-2:1.0"), "").unwrap();
        std::fs::write(etc.join(DRIVER_FILE), "kept\n").unwrap();
        std::fs::write(etc.join(XONE_OFF), "blacklist xpad\n").unwrap();
        let snapshot = || {
            std::fs::read_dir(&etc)
                .unwrap()
                .flatten()
                .map(|e| (e.file_name(), std::fs::read(e.path()).unwrap()))
                .collect::<std::collections::BTreeMap<_, _>>()
        };
        let before = snapshot();
        let mut never = |_: &[&str]| -> crate::Result<String> { panic!("nothing may run") };
        let error = switch_driver(
            "xone",
            &etc,
            &usb,
            "xpad 1 0 - Live\n",
            true,
            &mut never,
            &mut |_| {},
        )
        .unwrap_err()
        .to_string();
        assert!(error.starts_with("xbox-driver: link:"), "{error}");
        assert!(
            error.contains("already runs on xone") && error.contains("nothing changed"),
            "{error}"
        );
        assert_eq!(before, snapshot());
        for dir in ["xone-dongle", "xone-wired", "xpad"] {
            assert!(!usb.join(dir).join("unbind").exists(), "{dir} unbound");
        }

        // A cabled controller on xpad beside the dongle: xone switches it.
        std::fs::write(usb.join("xpad/1-1:1.0"), "").unwrap();
        let mut ran = Vec::new();
        let mut run = |args: &[&str]| -> crate::Result<String> {
            ran.push(args.join(" "));
            if args == ["modprobe", "xone_wired"] {
                // v7.9 ticket 245: the controller announces itself (a GIP client).
                std::fs::create_dir_all(usb.join("xone-wired/1-1:1.0/gip0/gip0.0")).unwrap();
            }
            Ok(String::new())
        };
        let done = switch_driver(
            "xone",
            &etc,
            &usb,
            "xpad 1 0 - Live\n",
            true,
            &mut run,
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(done, "Xbox driver switched to xone");
        assert_eq!(ran, ["modprobe xone_wired", "modprobe -r -a xpad"]);
        let unbound = std::fs::read_to_string(usb.join("xpad/unbind")).unwrap();
        assert_eq!(unbound, "1-1:1.0");
        assert!(!etc.join(DRIVER_FILE).exists() && etc.join(XONE_FILE).exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// v7.9 ticket 245: xone bound both interfaces but no GIP client appeared (seen 10 Dec
    /// 2026): the controller's own USB device is re-enumerated (`authorized` 0, then 1) and
    /// xone is reported holding it once the client is there. With a client already there,
    /// nothing is written.
    #[test]
    fn xone_without_a_gip_client_re_enumerates_the_controller() {
        let root = std::env::temp_dir().join(format!("vibeconsole-245-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (etc, usb) = (root.join("etc"), root.join("usb"));
        let device = root.join("devices/3-4.1");
        std::fs::create_dir_all(&etc).unwrap();
        std::fs::create_dir_all(&device).unwrap();
        std::fs::write(device.join("authorized"), "1\n").unwrap();
        let other = root.join("devices/3-5");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("authorized"), "1\n").unwrap();
        let interfaces = ["3-4.1:1.0", "3-4.1:1.1"];
        let fresh = || {
            let _ = std::fs::remove_dir_all(&usb);
            for dir in ["xone-wired", "xpad"] {
                std::fs::create_dir_all(usb.join(dir)).unwrap();
            }
            for interface in interfaces {
                std::fs::write(usb.join("xpad").join(interface), "").unwrap();
            }
        };
        // The stand-in kernel: xone_wired takes both interfaces and makes adapter gip0; the
        // controller announces itself (gip0.0) only after it was re-enumerated.
        let run = |client_at_once: bool, ran: &mut Vec<String>| {
            let kernel = usb.clone();
            let authorized = device.join("authorized");
            let mut seen_off = false;
            let mut ran_here = Vec::new();
            let mut stub = move |args: &[&str]| -> crate::Result<String> {
                let now = std::fs::read_to_string(&authorized).unwrap();
                ran_here.push(format!("{} (authorized {})", args.join(" "), now.trim()));
                if args == ["modprobe", "xone_wired"] {
                    for interface in interfaces {
                        std::fs::create_dir_all(kernel.join("xone-wired").join(interface)).unwrap();
                    }
                    std::fs::create_dir_all(kernel.join("xone-wired/3-4.1:1.0/gip0")).unwrap();
                    if client_at_once {
                        std::fs::create_dir_all(kernel.join("xone-wired/3-4.1:1.0/gip0/gip0.0"))
                            .unwrap();
                    }
                }
                if args[0] == "udevadm" {
                    seen_off |= now.trim() == "0";
                    if seen_off && now.trim() == "1" {
                        std::fs::create_dir_all(kernel.join("xone-wired/3-4.1:1.0/gip0/gip0.0"))
                            .unwrap();
                    }
                }
                *ran = ran_here.clone();
                Ok(String::new())
            };
            let done = switch_driver(
                "xone",
                &etc,
                &usb,
                "xpad 1 0 - Live\n",
                true,
                &mut stub,
                &mut |_| {},
            );
            done.unwrap()
        };

        fresh();
        let mut ran = Vec::new();
        let done = run(false, &mut ran);
        assert!(done.starts_with("Xbox driver switched to xone"), "{done}");
        assert!(done.contains("re-enumerated"), "{done}");
        assert_eq!(
            ran,
            [
                "modprobe xone_wired (authorized 1)",
                "modprobe -r -a xpad (authorized 1)",
                "udevadm settle --timeout=5 (authorized 0)",
                "udevadm settle --timeout=5 (authorized 1)",
            ]
        );
        let other_now = std::fs::read_to_string(other.join("authorized")).unwrap();
        assert_eq!(other_now, "1\n", "only the controller's own device");

        // A client already there: nothing is written to authorized.
        fresh();
        std::fs::write(device.join("authorized"), "untouched").unwrap();
        let done = run(true, &mut ran);
        assert_eq!(done, "Xbox driver switched to xone");
        let now = std::fs::read_to_string(device.join("authorized")).unwrap();
        assert_eq!(now, "untouched");
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// v7.9 ticket 296: xone bound both interfaces and the re-enumeration brought no GIP client
    /// (seen 13 Dec 2026, CLI and page). The controller's hub port is switched off and on, as
    /// a replug would; a controller that announces itself only then (late) is reported held,
    /// one that never does says so and asks for a replug. Every stage is logged first.
    #[test]
    fn xone_silent_after_re_enumerating_power_cycles_its_hub_port() {
        let root = std::env::temp_dir().join(format!("vibeconsole-296-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (etc, usb, devices) = (root.join("etc"), root.join("usb"), root.join("devices"));
        std::fs::create_dir_all(&etc).unwrap();
        std::fs::create_dir_all(devices.join("3-4.1")).unwrap();
        std::fs::write(devices.join("3-4.1/authorized"), "1\n").unwrap();
        let port = devices.join("3-4:1.0/3-4-port1");
        let other_port = devices.join("3-4:1.0/3-4-port2");
        for dir in [&port, &other_port] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join("disable"), "0\n").unwrap();
        }
        let interfaces = ["3-4.1:1.0", "3-4.1:1.1"];
        // The stand-in kernel: xone_wired takes both interfaces (adapter gip0); the controller
        // announces itself (gip0.0) only after its port was off, when `announces`. `breaks`:
        // while the port is off, "on" can't be written, or the controller leaves for good.
        let switch = |announces: bool, breaks: Option<&str>| {
            let _ = std::fs::remove_dir_all(&usb);
            for dir in ["xone-wired", "xpad"] {
                std::fs::create_dir_all(usb.join(dir)).unwrap();
            }
            for interface in interfaces {
                std::fs::write(usb.join("xpad").join(interface), "").unwrap();
            }
            let disable = port.join("disable");
            let (kernel, mut was_off, mut ran) = (usb.clone(), false, Vec::new());
            let mut stub = |args: &[&str]| -> crate::Result<String> {
                let now = std::fs::read_to_string(&disable).unwrap_or_default();
                ran.push(format!("{} (port off {})", args.join(" "), now.trim()));
                if args == ["modprobe", "xone_wired"] {
                    for interface in interfaces {
                        std::fs::create_dir_all(kernel.join("xone-wired").join(interface)).unwrap();
                    }
                    std::fs::create_dir_all(kernel.join("xone-wired/3-4.1:1.0/gip0")).unwrap();
                }
                if now.trim() == "1" {
                    match breaks {
                        Some("on") => {
                            std::fs::remove_file(&disable).unwrap();
                            std::fs::create_dir(&disable).unwrap();
                        }
                        Some("gone") => {
                            let _ = std::fs::remove_dir_all(devices.join("3-4.1"));
                        }
                        _ => {}
                    }
                }
                was_off |= now.trim() == "1";
                if announces && was_off && now.trim() == "0" {
                    std::fs::create_dir_all(kernel.join("xone-wired/3-4.1:1.0/gip0/gip0.0"))
                        .unwrap();
                }
                Ok(String::new())
            };
            let mut stages = Vec::new();
            let done = switch_driver(
                "xone",
                &etc,
                &usb,
                "xpad 1 0 - Live\n",
                true,
                &mut stub,
                &mut |line| stages.push(line.to_owned()),
            )
            .unwrap();
            (done, ran, stages)
        };

        // Late: only the port switched off and on brings the controller back.
        let (done, ran, stages) = switch(true, None);
        assert_eq!(
            done,
            "Xbox driver switched to xone (its USB port was switched off and on so xone picked \
             the controller up)"
        );
        assert_eq!(
            ran[ran.len() - 2..],
            [
                "udevadm settle --timeout=5 (port off 1)",
                "udevadm settle --timeout=5 (port off 0)",
            ]
        );
        assert!(
            stages.contains(
                &"Xbox driver switch to xone: switch USB port 3-4-port1 off and on".into()
            ),
            "{stages:?}"
        );
        assert_eq!(
            std::fs::read_to_string(other_port.join("disable")).unwrap(),
            "0\n",
            "only the controller's own port"
        );

        // Times out: still no controller after the port came back; the port is on again.
        let (done, _, stages) = switch(false, None);
        assert!(
            done.starts_with("Asked for xone (saved), switched its USB port off and on, but ")
                && done.contains("no controller announced itself; replug the controller"),
            "{done}"
        );
        assert_eq!(std::fs::read_to_string(port.join("disable")).unwrap(), "0");
        assert!(
            (stages.last().unwrap()).starts_with("Xbox driver switch to xone: read back: Asked"),
            "{stages:?}"
        );

        // The controller doesn't come back on the port (a hub that only disconnects): named.
        let (done, _, _) = switch(false, Some("gone"));
        assert!(
            done.contains("switched its USB port 3-4-port1 off and on, but the controller didn't come back on it; replug the controller"),
            "{done}"
        );
        std::fs::create_dir_all(devices.join("3-4.1")).unwrap();

        // "On" can't be written: still Ok (xone is saved), retried, and the port is named as
        // still off with how to switch it on; never "replug", which wouldn't help.
        let (done, ran, _) = switch(false, Some("on"));
        assert!(
            done.starts_with(
                "Asked for xone (saved), but its USB port 3-4-port1 is still switched off"
            ) && done.contains("write 0 to")
                && !done.contains("replug the controller"),
            "{done}"
        );
        let off = ran
            .iter()
            .position(|r| r.ends_with("(port off 1)"))
            .unwrap();
        let settles = (ran[off..].iter())
            .filter(|r| r.starts_with("udevadm"))
            .count();
        assert_eq!(settles, 3, "one after off, then two retries: {ran:?}");
        std::fs::remove_dir(port.join("disable")).unwrap();
        std::fs::write(port.join("disable"), "0\n").unwrap();

        // "Off" can't be written: still Ok, the port named.
        std::fs::remove_file(port.join("disable")).unwrap();
        std::fs::create_dir(port.join("disable")).unwrap();
        let (done, _, _) = switch(false, None);
        assert!(
            done.starts_with("Asked for xone (saved), re-enumerated the controller, but")
                && done.contains("its USB port 3-4-port1 couldn't be switched off"),
            "{done}"
        );

        // No port control (a hub without it): skipped and named, nothing written.
        std::fs::remove_dir_all(devices.join("3-4:1.0")).unwrap();
        let (done, _, stages) = switch(false, None);
        assert!(done.contains("no controller announced itself"), "{done}");
        assert!(
            stages.contains(
                &"Xbox driver switch to xone: USB port of 3-4.1: no port control here; skipped"
                    .into()
            ),
            "{stages:?}"
        );
        assert!(!devices.join("3-4:1.0").exists(), "nothing created");
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// The hub port behind a USB device: `3-4.1` is port 1 of hub `3-4`; `3-4` is port 4 of
    /// root hub `usb3` (both shapes read from this machine's /sys, 14 Dec 2026).
    #[test]
    fn a_usb_device_names_its_hub_port() {
        let devices = std::path::Path::new("/sys/bus/usb/devices");
        assert_eq!(
            hub_port(devices, "3-4.1"),
            Some(devices.join("3-4:1.0/3-4-port1"))
        );
        assert_eq!(
            hub_port(devices, "3-4"),
            Some(devices.join("3-0:1.0/usb3-port4"))
        );
        assert_eq!(hub_port(devices, "usb3"), None);
    }

    /// v7.9 ticket 243: after a switch the new driver's /sys folder is read back. When it holds
    /// none (or only some) of the controller's interfaces the answer names what it holds and
    /// says to replug; it never says "switched". The choice is still saved.
    #[test]
    fn a_switch_the_new_driver_did_not_take_names_what_was_read_back() {
        let root = std::env::temp_dir().join(format!("vibeconsole-243-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (etc, usb) = (root.join("etc"), root.join("usb"));
        std::fs::create_dir_all(&etc).unwrap();
        for dir in ["xone-wired", "xpad"] {
            std::fs::create_dir_all(usb.join(dir)).unwrap();
        }
        for interface in ["3-4.1:1.0", "3-4.1:1.1"] {
            std::fs::write(usb.join("xpad").join(interface), "").unwrap();
        }
        let mut run = |_: &[&str]| -> crate::Result<String> { Ok(String::new()) };
        // xone_wired loads, but neither interface turns up under it.
        let done = switch_driver(
            "xone",
            &etc,
            &usb,
            "xpad 1 0 - Live\n",
            true,
            &mut run,
            &mut |_| {},
        )
        .unwrap();
        assert!(!done.to_lowercase().contains("switched"), "{done}");
        assert!(done.contains("xone-wired holds nothing"), "{done}");
        assert!(done.contains("3-4.1:1.0, 3-4.1:1.1"), "{done}");
        assert!(done.contains("replug the controller"), "{done}");
        assert!(!etc.join(DRIVER_FILE).exists(), "xone's choice is saved");

        // Only one of two interfaces taken: named, still not "switched".
        std::fs::write(usb.join("xone-wired/3-4.1:1.0"), "").unwrap();
        let done = switch_driver("xone", &etc, &usb, "", true, &mut run, &mut |_| {}).unwrap();
        assert!(!done.to_lowercase().contains("switched"), "{done}");
        assert!(
            done.contains("xone-wired holds 3-4.1:1.0, not 3-4.1:1.1"),
            "{done}"
        );
        let bound = std::fs::read_to_string(usb.join("xone-wired/bind")).unwrap();
        assert_eq!(bound, "3-4.1:1.1", "the one not taken was bound by hand");
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// v7 ticket 130: the light rule is VibeConsole's own file with fixed text; install and
    /// remove reload udev and replay the leds events; a bad word runs nothing.
    #[test]
    fn light_rule_writes_only_its_own_file_and_reloads_udev() {
        let rules = std::env::temp_dir().join(format!("vibeconsole-rules-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&rules);
        std::fs::create_dir_all(&rules).unwrap();
        std::fs::write(rules.join("70-snap.snapd.rules"), "other\n").unwrap();
        let mut ran = Vec::new();
        let mut run = |args: &[&str]| -> crate::Result<String> {
            ran.push(args.join(" "));
            Ok(String::new())
        };
        light_rule("install", &rules, &mut run).unwrap();
        let text = std::fs::read_to_string(rules.join(LIGHT_RULE_FILE)).unwrap();
        assert!(text.contains(r#"KERNEL=="gip*""#) && text.contains("chgrp input /sys%p/mode"));
        light_rule("remove", &rules, &mut run).unwrap();
        assert!(!rules.join(LIGHT_RULE_FILE).exists());
        assert_eq!(
            std::fs::read_to_string(rules.join("70-snap.snapd.rules")).unwrap(),
            "other\n"
        );
        assert_eq!(
            ran,
            [
                "udevadm control --reload",
                "udevadm trigger --subsystem-match=leds --action=add",
                "udevadm control --reload",
                "udevadm trigger --subsystem-match=leds --action=add"
            ]
        );
        let mut never = |_: &[&str]| -> crate::Result<String> { panic!("nothing may run") };
        assert!(light_rule("chmod", &rules, &mut never).is_err());
        std::fs::remove_dir_all(&rules).unwrap();
    }

    /// v7.9 ticket 244: setup writes, in temp folders standing in for /usr/local/libexec and
    /// polkit's actions: a 0755 copy of VibeConsole, a 0755 helper that runs only the copy's
    /// `xbox-driver xpad|xone`, and a policy that lets only an active session run exactly that
    /// helper without a password. Remove deletes all three; a failed write leaves none.
    #[test]
    fn driver_helper_installs_a_helper_that_takes_only_xpad_or_xone() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("vibeconsole-helper-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("actions")).unwrap();
        // The copied program says how it was run.
        let exe = root.join("vibeconsole");
        std::fs::write(&exe, "#!/bin/sh\necho \"ran $*\"\n").unwrap();
        let dir = root.join("libexec/vibeconsole");
        let policy = root.join("actions/org.vibeconsole.xbox-driver.policy");
        let files = [
            dir.join("vibeconsole"),
            dir.join("xbox-driver"),
            policy.clone(),
        ];
        driver_helper("install", &exe, &dir, &policy).unwrap();
        for file in &files[..2] {
            let mode = std::fs::metadata(file).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o755, "{}", file.display());
        }
        let mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o755, "the folder");
        assert_eq!(
            std::fs::read(&files[0]).unwrap(),
            std::fs::read(&exe).unwrap()
        );
        let text = std::fs::read_to_string(&policy).unwrap();
        for line in [
            "<allow_any>no</allow_any>",
            "<allow_inactive>no</allow_inactive>",
            "<allow_active>yes</allow_active>",
            &format!(
                r#"<annotate key="org.freedesktop.policykit.exec.path">{}</annotate>"#,
                files[1].display()
            ),
        ] {
            assert!(text.contains(line), "{line} in {text}");
        }
        let helper = |args: &[&str]| {
            // A child another test thread is spawning holds the just-written files open until
            // it execs: "text file busy" here, or exit 126 when the helper runs its copy.
            let out = (0..40)
                .find_map(|_| {
                    match std::process::Command::new(&files[1]).args(args).output() {
                        Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => {}
                        Ok(out) if out.status.code() == Some(126) => {}
                        done => return Some(done.unwrap()),
                    }
                    std::thread::sleep(std::time::Duration::from_millis(25));
                    None
                })
                .expect("the helper stayed busy");
            (
                out.status.code(),
                String::from_utf8_lossy(&out.stdout).into_owned(),
            )
        };
        assert_eq!(
            helper(&["xone"]),
            (Some(0), "ran xbox-driver xone\n".into())
        );
        assert_eq!(
            helper(&["xpad"]),
            (Some(0), "ran xbox-driver xpad\n".into())
        );
        for refused in [
            &[][..],
            &["xpad", "xone"],
            &["xone; id"],
            &["daemon"],
            &["--help"],
        ] {
            assert_eq!(helper(refused), (Some(2), String::new()), "{refused:?}");
        }
        driver_helper("remove", &exe, &dir, &policy).unwrap();
        assert!(files.iter().all(|f| !f.exists()), "removed");
        // Policy can't be written (its folder is a file): nothing is left behind.
        let blocked = root.join("blocked");
        std::fs::write(&blocked, "").unwrap();
        let error = driver_helper("install", &exe, &dir, &blocked.join("x.policy")).unwrap_err();
        assert!(
            error.to_string().starts_with("xbox-driver-helper: policy:"),
            "{error}"
        );
        assert!(!dir.join("vibeconsole").exists() && !dir.join("xbox-driver").exists());
        assert!(driver_helper("chmod", &exe, &dir, &policy).is_err());
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// v7.9 ticket 278: a helper copy that differs from the installed build is out of date (by
    /// contents); an identical one isn't. A refresh replaces the copy; a failed one keeps the
    /// switch set up before working and names its stage.
    #[test]
    fn a_helper_copy_unlike_this_build_is_out_of_date_and_refreshes() {
        let root = std::env::temp_dir().join(format!("vibeconsole-278-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("actions")).unwrap();
        let exe = root.join("vibeconsole");
        std::fs::write(&exe, "#!/bin/sh\necho old\n").unwrap();
        let dir = root.join("libexec/vibeconsole");
        let policy = root.join("actions/org.vibeconsole.xbox-driver.policy");
        driver_helper("install", &exe, &dir, &policy).unwrap();
        let line =
            |exe: &std::path::Path| driver_helper_line(true, || driver_helper_stale(exe, &dir));
        assert!(!driver_helper_stale(&exe, &dir).unwrap());
        assert!(
            line(&exe).ends_with("on (its copy matches this VibeConsole)"),
            "{}",
            line(&exe)
        );

        // A new build of the same size is still told apart.
        std::fs::write(&exe, "#!/bin/sh\necho new\n").unwrap();
        assert!(driver_helper_stale(&exe, &dir).unwrap());
        assert!(line(&exe).contains("out of date"), "{}", line(&exe));
        assert!(driver_helper_line(false, || panic!("not read")).contains("not set up"),);
        let gone = root.join("gone");
        assert!(line(&gone).contains("file I/O:"), "{}", line(&gone));

        // A failed refresh: the old switch is all still there.
        let error = driver_helper("install", &gone, &dir, &policy).unwrap_err();
        assert!(
            error.to_string().starts_with("xbox-driver-helper: copy:")
                && error
                    .to_string()
                    .ends_with("the switch set up before still works"),
            "{error}"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("vibeconsole")).unwrap(),
            "#!/bin/sh\necho old\n"
        );
        assert!(dir.join("xbox-driver").exists() && policy.exists());
        assert!(!dir.join("vibeconsole.vibeconsole-tmp").exists());

        // Refresh: the copy is this build.
        let done = driver_helper("install", &exe, &dir, &policy).unwrap();
        assert_eq!(done, "Password-free Xbox driver switch refreshed");
        assert!(!driver_helper_stale(&exe, &dir).unwrap());
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// v7.9 ticket 290: only the installed program may touch the helper. A symlinked install
    /// (or home) is still the installed one; another build, a missing one and a replaced one
    /// are refused with why.
    #[test]
    fn only_the_installed_vibeconsole_may_touch_the_helper() {
        let root = std::env::temp_dir().join(format!("vibeconsole-290-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("var/home/bin")).unwrap();
        std::fs::create_dir_all(root.join("target/debug")).unwrap();
        let real = root.join("var/home/bin/vibeconsole");
        std::fs::write(&real, "build").unwrap();
        std::os::unix::fs::symlink(root.join("var/home"), root.join("home")).unwrap();
        let installed = root.join("home/bin/vibeconsole");
        installed_program(&real, &installed).unwrap();
        installed_program(&installed, &installed).unwrap();
        let dev = root.join("target/debug/vibeconsole");
        std::fs::write(&dev, "build").unwrap();
        for running in [dev, root.join("missing")] {
            let error = installed_program(&running, &installed)
                .unwrap_err()
                .to_string();
            assert!(
                error.contains(&*running.to_string_lossy()) && error.contains("not the installed"),
                "{error}"
            );
        }
        let replaced = root.join("var/home/bin/vibeconsole (deleted)");
        let error = installed_program(&replaced, &installed)
            .unwrap_err()
            .to_string();
        assert!(error.ends_with("restart it, then come back"), "{error}");
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Review fix: a trigger held through a transition doesn't fire again on jitter; it
    /// fires once it's been let go and pulled again.
    #[test]
    fn held_triggers_wait_for_a_fresh_pull_after_a_transition() {
        let tuning = crate::mappings::Tuning::default();
        let mut pad = Analog::default();
        let mut down = HashSet::new();
        let a = control(gilrs::Button::South).unwrap();
        let rt = control(gilrs::Button::RightTrigger2).unwrap();
        down.insert(a);
        let mut feed = |down: &mut HashSet<Control>, v| {
            analog(
                down,
                &mut pad,
                Motion::Trigger(gilrs::Button::RightTrigger2, v),
                &tuning,
            )
        };
        assert_eq!(feed(&mut down, 0.9), [Change::Event(Event::Press(rt))]);
        keep_held_analog(&mut down);
        assert_eq!(
            down,
            [rt].into(),
            "buttons forgotten, the held trigger kept"
        );
        assert!(
            feed(&mut down, 0.92).is_empty(),
            "jitter doesn't fire again"
        );
        assert_eq!(
            feed(&mut down, 0.0),
            [Change::Event(Event::Release(rt, ReleaseType::ButtonUp))]
        );
        assert_eq!(feed(&mut down, 0.8), [Change::Event(Event::Press(rt))]);
    }

    #[test]
    fn default_layout_applies_until_a_button_is_mapped() {
        let defaults = layout(&[]);
        let a = control(gilrs::Button::South).unwrap();
        let enter = defaults.iter().find(|m| m.control == a).unwrap();
        assert_eq!(enter.keys, ["Enter"]);
        for m in &defaults {
            assert_eq!(m.context, Context::xbox(1, 1));
            m.validate().unwrap_or_else(|e| panic!("{}: {e}", m.label));
        }
        let mut mine = Mapping::new(a, "F5", "hold").unwrap();
        mine.context = Context::xbox(1, 1);
        let mixed = layout(&[mine.clone()]);
        assert_eq!(mixed.len(), defaults.len());
        assert_eq!(mixed.iter().find(|m| m.control == a).unwrap().keys, ["F5"]);
    }

    /// A stand-in for /sys/class/leds: one xone light (`gip0`) with the given mode, plus a
    /// keyboard light VibeConsole must never touch.
    fn leds(name: &str, mode: &str) -> std::path::PathBuf {
        let root =
            std::env::temp_dir().join(format!("vibeconsole-leds-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (dir, mode) in [("gip0", mode), ("input2::capslock", "x")] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
            std::fs::write(root.join(dir).join("mode"), format!("{mode}\n")).unwrap();
            std::fs::write(root.join(dir).join("brightness"), "20\n").unwrap();
        }
        root
    }
    fn mode(root: &std::path::Path, dir: &str) -> String {
        std::fs::read_to_string(root.join(dir).join("mode")).unwrap()
    }

    #[test]
    fn button_light_follows_running_and_paused_and_is_restored_on_quit() {
        let root = leds("follow", "3");
        let mut light = ButtonLight::open(&root).unwrap();
        assert_eq!(light.describe(), "Xbox button light: available (gip0)");
        assert_eq!(mode(&root, "gip0"), "3\n", "opening writes nothing");
        light.show(Light::Running).unwrap();
        assert_eq!(mode(&root, "gip0"), "1");
        light.show(Light::Paused).unwrap();
        assert_eq!(mode(&root, "gip0"), "4");
        // The same state again writes nothing: the file isn't rewritten.
        std::fs::write(root.join("gip0/mode"), "marker").unwrap();
        light.show(Light::Paused).unwrap();
        assert_eq!(mode(&root, "gip0"), "marker");
        std::fs::write(root.join("gip0/brightness"), "5").unwrap();
        drop(light);
        assert_eq!(mode(&root, "gip0"), "3", "quit puts the old mode back");
        assert_eq!(
            std::fs::read_to_string(root.join("gip0/brightness")).unwrap(),
            "20"
        );
        assert_eq!(
            mode(&root, "input2::capslock"),
            "x\n",
            "other lights untouched"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    /// v7 ticket 86: the button light shows each agent pattern as xone's GIP mode (0 off,
    /// 1 steady, 2 fast blink, 3 blink, 8 fade for the slow pulse) and is restored on quit.
    /// v7 ticket 132: each agent state sets the light's brightness (0–50) with its mode; the
    /// running and paused lights keep the brightness found at open; quit puts both back.
    #[test]
    fn button_light_brightness_follows_each_state_and_is_restored_on_quit() {
        use crate::status::Light as Pattern;
        let root = leds("brightness", "3");
        std::fs::write(root.join("gip0/brightness"), "17\n").unwrap();
        let brightness =
            |root: &std::path::Path| std::fs::read_to_string(root.join("gip0/brightness")).unwrap();
        let mut light = ButtonLight::open(&root).unwrap();
        light.show(Light::Agent(Pattern::FastBlink, 50)).unwrap();
        assert_eq!(
            (mode(&root, "gip0"), brightness(&root)),
            ("2".into(), "50".into())
        );
        light.show(Light::Agent(Pattern::SlowPulse, 5)).unwrap();
        assert_eq!(
            (mode(&root, "gip0"), brightness(&root)),
            ("8".into(), "5".into())
        );
        light.show(Light::Running).unwrap();
        assert_eq!(
            (mode(&root, "gip0"), brightness(&root)),
            ("1".into(), "17".into())
        );
        light.show(Light::Agent(Pattern::Steady, 40)).unwrap();
        light.show(Light::Paused).unwrap();
        assert_eq!(
            (mode(&root, "gip0"), brightness(&root)),
            ("4".into(), "17".into())
        );
        light.show(Light::Agent(Pattern::Blink, 33)).unwrap();
        drop(light);
        assert_eq!(
            (mode(&root, "gip0"), brightness(&root)),
            ("3".into(), "17".into()),
            "quit puts back the mode and brightness found at open"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn button_light_shows_agent_patterns_and_is_restored_on_quit() {
        use crate::status::Light as Pattern;
        let root = leds("agents", "3");
        let mut light = ButtonLight::open(&root).unwrap();
        for (pattern, gip) in [
            (Pattern::FastBlink, "2"),
            (Pattern::SlowPulse, "8"),
            (Pattern::Blink, "3"),
            (Pattern::Steady, "1"),
            (Pattern::Off, "0"),
            // v7 ticket 133: the controller's two other modes.
            (Pattern::SlowBlink, "4"),
            (Pattern::FastPulse, "9"),
        ] {
            light.show(Light::Agent(pattern, 20)).unwrap();
            assert_eq!(mode(&root, "gip0"), gip, "{pattern:?}");
        }
        light.show(Light::Paused).unwrap();
        assert_eq!(mode(&root, "gip0"), "4", "paused still shows paused");
        drop(light);
        assert_eq!(mode(&root, "gip0"), "3", "quit puts the old mode back");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_reopen_after_plugging_in_keeps_each_lights_original_mode() {
        let root = leds("reopen", "3");
        let mut light = ButtonLight::open(&root).unwrap();
        light.show(Light::Paused).unwrap();
        // A second controller arrives; the first already shows VibeConsole's slow blink.
        std::fs::create_dir_all(root.join("gip1")).unwrap();
        std::fs::write(root.join("gip1/mode"), "1").unwrap();
        std::fs::write(root.join("gip1/brightness"), "20").unwrap();
        let mut light = ButtonLight::reopen(Some(light), &root).unwrap();
        assert_eq!(mode(&root, "gip0"), "4", "reopening writes nothing");
        light.show(Light::Running).unwrap();
        assert_eq!(
            (mode(&root, "gip0"), mode(&root, "gip1")),
            ("1".into(), "1".into())
        );
        drop(light);
        assert_eq!(
            (mode(&root, "gip0"), mode(&root, "gip1")),
            ("3".into(), "1".into())
        );
        // The last controller unplugged: nothing left to drive.
        std::fs::remove_dir_all(root.join("gip0")).unwrap();
        std::fs::remove_dir_all(root.join("gip1")).unwrap();
        assert!(ButtonLight::reopen(None, &root).is_none());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_light_never_shown_is_not_rewritten_on_quit() {
        let root = leds("unshown", "1");
        drop(ButtonLight::open(&root).unwrap());
        assert_eq!(mode(&root, "gip0"), "1\n");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn no_xone_light_or_no_write_permission_is_reported_unavailable() {
        let root = leds("none", "1");
        std::fs::remove_dir_all(root.join("gip0")).unwrap();
        let error = ButtonLight::open(&root).err().unwrap();
        assert!(
            error.starts_with("Xbox button light: unavailable: "),
            "{error}"
        );
        assert!(error.contains("xpad"), "{error}");
        std::fs::remove_dir_all(&root).unwrap();

        use std::os::unix::fs::PermissionsExt;
        let root = leds("readonly", "1");
        let file = root.join("gip0/mode");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o444)).unwrap();
        if std::fs::OpenOptions::new().write(true).open(&file).is_err() {
            // (Skipped when the tests run as root, which can write anything.)
            let error = ButtonLight::open(&root).err().unwrap();
            assert!(
                error.contains("not writable") && error.contains("gip0"),
                "{error}"
            );
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_failed_write_names_its_stage() {
        let root = leds("gone", "1");
        let mut light = ButtonLight::open(&root).unwrap();
        std::fs::remove_dir_all(root.join("gip0")).unwrap(); // unplugged
        let error = light.show(Light::Running).unwrap_err().to_string();
        assert!(error.starts_with("Xbox button light: "), "{error}");
        drop(light); // restoring an unplugged light doesn't panic
        std::fs::remove_dir_all(root).unwrap();
    }

    /// v7 ticket 76: a stick path as (milliseconds, degrees, push 0–1) points, fed to the
    /// detector with a tick at each; returns every control pressed, in order.
    fn stroke(
        gestures: &mut Gestures,
        tuning: &crate::mappings::Tuning,
        points: &[(u64, f32, f32)],
    ) -> Vec<Control> {
        let mut down = HashSet::new();
        let mut pressed = Vec::new();
        for &(at, degrees, push) in points {
            let (x, y) = (
                degrees.to_radians().sin() * push,
                degrees.to_radians().cos() * push,
            );
            let mut changes = gestures.motion(1, (x, y), tuning, &mut down, at);
            changes.extend(gestures.tick(tuning, &mut down, at));
            for change in changes {
                if let Change::Event(Event::Press(control)) = change {
                    pressed.push(control);
                }
            }
        }
        assert!(down.is_empty(), "nothing left held after rest: {down:?}");
        pressed
    }
    /// A full-push sweep from `from` through `degrees` (negative: counterclockwise) over
    /// `ms`, sampled every 20 ms, then back to rest.
    fn sweep(from: f32, degrees: f32, ms: u64) -> Vec<(u64, f32, f32)> {
        let steps = ms / 20;
        let mut points = (0..=steps)
            .map(|i| {
                let at = (from + degrees * i as f32 / steps as f32).rem_euclid(360.0);
                (i * 20, at, 1.0)
            })
            .collect::<Vec<_>>();
        points.push((ms + 20, 0.0, 0.0));
        points
    }
    fn right_stick_gestures(gestures: &[Gesture]) -> (Gestures, crate::mappings::Tuning) {
        let mut tuning = crate::mappings::Tuning::default();
        tuning.sticks[1] = crate::mappings::StickMode::sectors();
        let mappings = gestures
            .iter()
            .map(|g| {
                let mut m = Mapping::new(g.control(1), "F1", "hold").unwrap();
                m.context = Context::xbox(1, 1);
                m
            })
            .collect::<Vec<_>>();
        let mut detector = Gestures::default();
        let mut analog = Analog::default();
        detector.set(&mappings, &mut analog);
        assert_eq!(analog.gestures, [false, true]);
        (detector, tuning)
    }

    #[test]
    fn gesture_controls_are_named_and_valid_xbox_controls() {
        for side in 0..2 {
            for gesture in [Gesture::Turn(5), Gesture::Flick(0), Gesture::Hold(15)] {
                let control = gesture.control(side);
                assert_eq!(Gesture::of(control.id), Some((side, gesture)));
                assert!(control.validate().is_ok(), "{control:?}");
                assert_eq!(stick_of(control), Some(side));
            }
        }
        assert_eq!(
            Gesture::Turn(2).control(1).label(),
            "Xbox Right stick half circle clockwise"
        );
        assert_eq!(
            Gesture::Flick(2).control(0).label(),
            "Xbox Left stick flick into range 3"
        );
        assert_eq!(
            Gesture::Hold(0).control(1).label(),
            "Xbox Right stick hold in range 1"
        );
        assert_eq!(Gesture::Hold(15).control(1).id, SHARE - 1);
        assert!(Control::button(CONTROLS as u8).validate().is_err());
        // Angle ranges keep their ids and names.
        assert_eq!(button_name(ANGLE_BASE + 17), "Right stick angle range 2");
    }

    #[test]
    fn stick_gestures_fire_once_when_completed_and_never_the_ranges_they_pass() {
        let turns = [0, 1, 2, 3, 4, 5].map(Gesture::Turn);
        let (mut g, tuning) = right_stick_gestures(&turns);
        // 180° clockwise: the half circle, once; not the quarter it passed, not a range.
        assert_eq!(
            stroke(&mut g, &tuning, &sweep(0.0, 180.0, 400)),
            [Gesture::Turn(2).control(1)]
        );
        // 360° counterclockwise from the right: the full circle.
        assert_eq!(
            stroke(&mut g, &tuning, &sweep(90.0, -360.0, 800)),
            [Gesture::Turn(5).control(1)]
        );
        // A 90° turn.
        assert_eq!(
            stroke(&mut g, &tuning, &sweep(270.0, 90.0, 250)),
            [Gesture::Turn(0).control(1)]
        );

        // A flick into range 3 (90°–135°) and back, and a rest in range 5 for the hold time.
        let (mut g, tuning) = right_stick_gestures(&[Gesture::Flick(2), Gesture::Hold(4)]);
        let flick = [
            (0, 100.0, 1.0),
            (60, 100.0, 1.0),
            (150, 100.0, 1.0),
            (200, 0.0, 0.0),
        ];
        assert_eq!(
            stroke(&mut g, &tuning, &flick),
            [Gesture::Flick(2).control(1)]
        );
        let mut hold = (0..=45).map(|i| (i * 20, 190.0, 1.0)).collect::<Vec<_>>();
        hold.push((920, 0.0, 0.0));
        assert_eq!(
            stroke(&mut g, &tuning, &hold),
            [Gesture::Hold(4).control(1)],
            "once, not again on release"
        );
    }

    #[test]
    fn slow_short_or_interrupted_sweeps_fire_no_gesture() {
        let turns = [0, 1, 2, 3, 4, 5].map(Gesture::Turn);
        let (mut g, tuning) = right_stick_gestures(&turns);
        let gesture = |c: &Control| Gesture::of(c.id).is_some();
        // Too slow: three seconds for a half circle is pointing, not a turn.
        let slow = stroke(&mut g, &tuning, &sweep(0.0, 180.0, 3000));
        assert!(!slow.iter().any(gesture), "{slow:?}");
        // Stops short of the only turn mapped: nothing at all, not even a range.
        let (mut g, tuning) = right_stick_gestures(&[Gesture::Turn(2)]);
        assert_eq!(stroke(&mut g, &tuning, &sweep(0.0, 120.0, 300)), []);
        // Cut by a transition half-way: nothing, now or when it comes back to rest.
        let path = sweep(0.0, 180.0, 400);
        let (first, rest) = path.split_at(path.len() / 2);
        assert_eq!(stroke(&mut g, &tuning, first), []);
        g.cancel();
        assert_eq!(stroke(&mut g, &tuning, rest), []);
        // The next stroke works again.
        assert_eq!(
            stroke(&mut g, &tuning, &sweep(0.0, 180.0, 400)),
            [Gesture::Turn(2).control(1)]
        );
    }

    #[test]
    fn a_stick_with_gestures_still_reaches_its_ranges() {
        let (mut g, tuning) = right_stick_gestures(&[Gesture::Turn(2)]);
        let range = |r: u8| Control::button(ANGLE_BASE + MAX_RANGES + r);
        // A quick push that isn't a gesture taps its range once.
        let quick = [(0, 100.0, 1.0), (100, 100.0, 1.0), (140, 0.0, 0.0)];
        assert_eq!(stroke(&mut g, &tuning, &quick), [range(2)]);
        // Resting holds the range; moving on (no turn) presses the next, like plain angle mode.
        let mut rest = (0..=20).map(|i| (i * 20, 100.0, 1.0)).collect::<Vec<_>>();
        rest.extend([(420, 150.0, 1.0), (440, 150.0, 1.0), (460, 0.0, 0.0)]);
        assert_eq!(stroke(&mut g, &tuning, &rest), [range(2), range(3)]);
        // Inside the dead zone nothing starts.
        assert_eq!(
            stroke(
                &mut g,
                &tuning,
                &[(0, 90.0, 0.1), (300, 90.0, 0.1), (320, 0.0, 0.0)]
            ),
            []
        );
    }

    /// v7.9 ticket 27: tap, hold and double-tap, with simulated times (hold 400 ms,
    /// double-tap 300 ms): each fires once at its moment; a button with only a tap fires on
    /// the press; a transition mid-decision fires nothing later.
    #[test]
    fn button_combos_decide_once_and_drop_pending_presses_on_clear() {
        use std::time::{Duration, Instant};
        let a = Control::button(0);
        let b = Control::button(1);
        let combo = button_combo(a, b).unwrap();
        assert_eq!(button_combo(b, a), Some(combo));
        let t = Instant::now();
        let at = |ms| t + Duration::from_millis(ms);
        let up = |c| Event::Release(c, ReleaseType::ButtonUp);
        let mut combos = ButtonCombos::default();
        let mapped = &[combo];
        assert!(combos.event(Event::Press(b), at(0), 50, mapped).is_empty());
        assert_eq!(
            combos.event(Event::Press(a), at(49), 50, mapped),
            [(Event::Press(combo), at(49))]
        );
        assert_eq!(
            combos.event(up(a), at(60), 50, mapped),
            [(up(combo), at(60))]
        );
        assert!(combos.event(up(b), at(61), 50, mapped).is_empty());

        assert!(
            combos
                .event(Event::Press(a), at(100), 50, mapped)
                .is_empty()
        );
        assert!(combos.event(up(a), at(110), 50, mapped).is_empty());
        assert!(combos.tick(at(149), 50).is_empty());
        assert_eq!(
            combos.tick(at(150), 50),
            [(Event::Press(a), at(100)), (up(a), at(110))]
        );

        assert!(
            combos
                .event(Event::Press(a), at(200), 50, mapped)
                .is_empty()
        );
        combos.cancel();
        let stale = combos.cleared_at().unwrap() - Duration::from_millis(1);
        assert!(combos.event(Event::Press(a), stale, 50, mapped).is_empty());
        assert!(combos.tick(at(300), 50).is_empty());
        assert!(
            combos
                .event(Event::Press(b), at(301), 50, mapped)
                .is_empty()
        );
        assert_eq!(combos.tick(at(351), 50), [(Event::Press(b), at(301))]);

        assert!(
            combos
                .event(Event::Press(a), at(400), 50, mapped)
                .is_empty()
        );
        assert!(
            combos
                .event(Event::Press(b), at(451), 50, mapped)
                .is_empty()
        );
        assert_eq!(combos.tick(at(451), 50), [(Event::Press(a), at(400))]);
        assert_eq!(combos.tick(at(501), 50), [(Event::Press(b), at(451))]);
    }

    #[test]
    fn tap_hold_and_double_tap_each_fire_once_at_their_moment() {
        use std::time::{Duration, Instant};
        let at = Instant::now();
        let ms = |n| at + Duration::from_millis(n);
        let a = control(gilrs::Button::South).unwrap();
        let (hold, double) = (with_press(a, Press::Hold), with_press(a, Press::Double));
        let up = |c| Event::Release(c, ReleaseType::ButtonUp);
        let both = |_| (true, true);
        let mut taps = Taps::default();
        let tick = |taps: &mut Taps, n| taps.tick(ms(n), 400, 300, |_| false);
        // Only a tap: fires on the press, as always.
        assert_eq!(
            taps.event(&Event::Press(a), ms(0), |_| (false, false)),
            [Event::Press(a)]
        );
        assert_eq!(taps.event(&up(a), ms(50), |_| unreachable!()), [up(a)]);
        // Tap with a double-tap mapped: fires once the double-tap time passes.
        assert!(taps.event(&Event::Press(a), ms(1000), both).is_empty());
        assert!(taps.event(&up(a), ms(1100), both).is_empty());
        assert!(tick(&mut taps, 1399).is_empty());
        assert_eq!(tick(&mut taps, 1400), [Event::Press(a), up(a)]);
        assert!(tick(&mut taps, 2000).is_empty(), "once");
        // Hold: its control goes down at 400 ms, up on release; no tap.
        assert!(taps.event(&Event::Press(a), ms(3000), both).is_empty());
        assert!(tick(&mut taps, 3399).is_empty());
        assert_eq!(tick(&mut taps, 3400), [Event::Press(hold)]);
        assert!(tick(&mut taps, 3900).is_empty(), "once");
        assert_eq!(taps.event(&up(a), ms(4000), both), [up(hold)]);
        assert!(tick(&mut taps, 5000).is_empty());
        // Double-tap: the second press within 300 ms; down until that release.
        assert!(taps.event(&Event::Press(a), ms(6000), both).is_empty());
        assert!(taps.event(&up(a), ms(6100), both).is_empty());
        assert_eq!(
            taps.event(&Event::Press(a), ms(6350), both),
            [Event::Press(double)]
        );
        assert!(tick(&mut taps, 7000).is_empty(), "no tap or hold");
        assert_eq!(taps.event(&up(a), ms(7100), both), [up(double)]);
        // A hold without a double-tap: a short press is the tap at once.
        let hold_only = |_| (true, false);
        assert!(taps.event(&Event::Press(a), ms(8000), hold_only).is_empty());
        assert_eq!(
            taps.event(&up(a), ms(8100), hold_only),
            [Event::Press(a), up(a)]
        );
        // A transition mid-decision: nothing later, the release ignored, nothing replayed.
        assert!(taps.event(&Event::Press(a), ms(9000), both).is_empty());
        taps.cancel();
        assert!(tick(&mut taps, 9500).is_empty());
        assert!(taps.event(&up(a), ms(9600), both).is_empty());
        assert!(taps.event(&Event::Press(a), ms(10000), both).is_empty());
        assert!(taps.event(&up(a), ms(10100), both).is_empty());
        taps.cancel(); // during the double-tap wait
        assert!(tick(&mut taps, 11000).is_empty());
        taps.event(&Event::Press(a), ms(12000), both);
        assert_eq!(tick(&mut taps, 12400), [Event::Press(hold)]);
        taps.cancel(); // while the hold is down: its release does nothing
        assert!(taps.event(&up(a), ms(12500), both).is_empty());
        // The triggers, View and Menu take no hold or double-tap; ticket 31: Share and the
        // Xbox button do.
        for c in [guide().unwrap(), Control::button(SHARE)] {
            assert!(takes_presses(c) && press_of(with_press(c, Press::Hold)) == Some(Press::Hold));
        }
        for b in [
            gilrs::Button::LeftTrigger2,
            gilrs::Button::Select,
            gilrs::Button::Start,
        ] {
            let c = control(b).unwrap();
            assert!(!takes_presses(c) && press_of(with_press(c, Press::Hold)).is_none());
            assert_eq!(
                taps.event(&Event::Press(c), ms(13000), |_| unreachable!()),
                [Event::Press(c)]
            );
        }
        assert_eq!(hold.label(), "Xbox A hold");
        assert_eq!(double.label(), "Xbox A double-tap");
        assert!(hold.validate().is_ok() && double.validate().is_ok());
    }

    /// v7.9 ticket 28: an Akai pad decides like a button: its tap, hold and double-tap each
    /// fire once at their moment, a pad with only a tap fires on the note-on, a hard hit is
    /// the hard press only as its tap, and a release with no note-on seen passes on.
    #[test]
    fn a_pads_tap_hold_and_double_tap_each_fire_once() {
        use std::time::{Duration, Instant};
        let at = Instant::now();
        let ms = |n| at + Duration::from_millis(n);
        let pad = Control::from_note(10, 36).unwrap();
        let (hold, double) = (with_press(pad, Press::Hold), with_press(pad, Press::Double));
        let off = |c| Event::Release(c, ReleaseType::NoteOff);
        let up = |c| Event::Release(c, ReleaseType::ButtonUp);
        let both = |_| (true, true);
        let mut taps = Taps::default();
        let tick = |taps: &mut Taps, n| taps.tick(ms(n), 400, 300, |_| false);
        // Only a tap: the note-on fires.
        let on = Event::Press(pad);
        assert_eq!(
            taps.event(&on, ms(0), |_| (false, false)),
            std::slice::from_ref(&on)
        );
        assert_eq!(
            taps.event(&off(pad), ms(50), |_| unreachable!()),
            [off(pad)]
        );
        // The tap, once the double-tap time is over.
        assert!(taps.event(&on, ms(1000), both).is_empty());
        assert!(taps.event(&off(pad), ms(1100), both).is_empty());
        assert_eq!(tick(&mut taps, 1400), [on.clone(), up(pad)]);
        assert!(tick(&mut taps, 2000).is_empty(), "once");
        // The hold at 400 ms, up on the note-off.
        assert!(taps.event(&on, ms(3000), both).is_empty());
        assert_eq!(tick(&mut taps, 3400), [Event::Press(hold)]);
        assert!(tick(&mut taps, 3900).is_empty(), "once");
        assert_eq!(taps.event(&off(pad), ms(4000), both), [up(hold)]);
        // The double-tap on a second note-on within 300 ms; no tap.
        assert!(taps.event(&on, ms(6000), both).is_empty());
        assert!(taps.event(&off(pad), ms(6100), both).is_empty());
        assert_eq!(taps.event(&on, ms(6350), both), [Event::Press(double)]);
        assert!(tick(&mut taps, 7000).is_empty());
        assert_eq!(taps.event(&off(pad), ms(7100), both), [up(double)]);
        // Hit hard: its tap is the hard press; its hold and double-tap ignore how hard.
        let hard = crate::hard_press(pad);
        let hit = Event::Press(hard);
        assert!(taps.event(&hit, ms(8000), both).is_empty());
        assert!(taps.event(&off(hard), ms(8050), both).is_empty());
        assert_eq!(tick(&mut taps, 8400), [hit.clone(), up(hard)]);
        assert!(taps.event(&hit, ms(9000), both).is_empty());
        assert_eq!(tick(&mut taps, 9400), [Event::Press(hold)]);
        assert_eq!(taps.event(&off(hard), ms(9500), both), [up(hold)]);
        assert!(taps.event(&on, ms(10000), both).is_empty());
        assert!(taps.event(&off(pad), ms(10050), both).is_empty());
        assert_eq!(taps.event(&hit, ms(10200), both), [Event::Press(double)]);
        assert_eq!(taps.event(&off(hard), ms(10300), both), [up(double)]);
        // Only a hard press mapped: the hit fires at once. A note-off with no note-on seen
        // passes on (the keyboard ignores it).
        assert_eq!(
            taps.event(&hit, ms(11000), |_| (false, false)),
            std::slice::from_ref(&hit)
        );
        assert_eq!(taps.event(&off(hard), ms(11050), both), [off(hard)]);
        let unmatched = Event::UnmatchedRelease(pad);
        assert_eq!(taps.event(&unmatched, ms(12000), both), [unmatched]);
        assert_eq!(hold.label(), "Bank A Pad 1 hold");
        assert_eq!(double.label(), "Bank A Pad 1 double-tap");
        assert!(hold.validate().is_ok() && double.validate().is_ok());
    }

    /// v7.9 ticket 27: a risky action on a hold still takes a full second once the hold is
    /// recognised (hold time + 1 s from the press), and letting go before cancels it.
    #[test]
    fn a_risky_hold_takes_one_second_and_cancels_on_release() {
        use std::time::{Duration, Instant};
        let at = Instant::now();
        let ms = |n| at + Duration::from_millis(n);
        let a = control(gilrs::Button::South).unwrap();
        let hold = with_press(a, Press::Hold);
        let mut mute = Mapping::new_action(
            hold,
            crate::mappings::Input::Pad,
            crate::actions::Action::OutputMute,
        )
        .unwrap();
        mute.risky = true;
        let mut keyboard = crate::keyboard::Keyboard::new(&[mute]).unwrap();
        keyboard.resume();
        let mut emit = |_, _| Ok(());
        let mut taps = Taps::default();
        let up = |c| Event::Release(c, ReleaseType::ButtonUp);
        let hold_only = |_| (true, false);
        assert!(taps.event(&Event::Press(a), ms(0), hold_only).is_empty());
        for event in taps.tick(ms(400), 400, 300, |_| false) {
            assert_eq!(
                keyboard.observe_at(event, ms(400), &mut emit).unwrap(),
                None,
                "armed"
            );
        }
        assert!(keyboard.fire_due(ms(1399), &mut emit).unwrap().is_empty());
        assert_eq!(
            keyboard.fire_due(ms(1400), &mut emit).unwrap(),
            [(hold, true)]
        );
        for event in taps.event(&up(a), ms(1500), hold_only) {
            keyboard.observe_at(event, ms(1500), &mut emit).unwrap();
        }
        // Let go after the hold was recognised but before its second: nothing, ever.
        taps.event(&Event::Press(a), ms(3000), hold_only);
        for event in taps.tick(ms(3400), 400, 300, |_| false) {
            keyboard.observe_at(event, ms(3400), &mut emit).unwrap();
        }
        for event in taps.event(&up(a), ms(3900), hold_only) {
            assert_eq!(
                keyboard.observe_at(event, ms(3900), &mut emit).unwrap(),
                None
            );
        }
        assert!(keyboard.fire_due(ms(9000), &mut emit).unwrap().is_empty());
        assert_eq!(keyboard.take_early(), Some(hold), "told: hold 1 s");
    }

    /// v7.9 ticket 25: View and Menu held together are the VibeConsole combo: let go before
    /// two seconds, it toggles pause (once, on the first release); still held at two seconds,
    /// it panics, once, and the release does nothing more. Neither button's own mapping fires.
    #[test]
    fn view_and_menu_together_toggle_pause_or_panic_at_two_seconds() {
        use std::time::{Duration, Instant};
        let at = Instant::now();
        let ms = |n| at + Duration::from_millis(n);
        let b = |button| control(button).unwrap();
        let (view, menu) = (b(gilrs::Button::Select), b(gilrs::Button::Start));
        let up = |c| Event::Release(c, ReleaseType::ButtonUp);
        let mut keys = ProgramKeys::default();
        // A tap of both: one toggle, on the first release; no tap of either.
        assert_eq!(keys.event(&Event::Press(menu), ms(0)), ProgramStep::Swallow);
        assert_eq!(
            keys.event(&Event::Press(view), ms(30)),
            ProgramStep::Swallow
        );
        assert!(!keys.tick(ms(1900)), "no panic before two seconds");
        assert_eq!(keys.event(&up(view), ms(1950)), ProgramStep::TogglePause);
        assert_eq!(keys.event(&up(menu), ms(2000)), ProgramStep::Swallow);
        assert!(!keys.tick(ms(4000)), "over: no panic later");
        // Held two seconds: panic once; letting go toggles nothing.
        keys.event(&Event::Press(view), ms(5000));
        keys.event(&Event::Press(menu), ms(5010));
        assert!(!keys.tick(ms(7009)));
        assert!(keys.tick(ms(7010)), "panic at two seconds");
        assert!(!keys.tick(ms(7500)), "once");
        assert_eq!(keys.event(&up(menu), ms(8000)), ProgramStep::Swallow);
        assert_eq!(keys.event(&up(view), ms(8010)), ProgramStep::Swallow);
        // A transition (the pause itself) mid-combo: the releases do nothing.
        keys.event(&Event::Press(view), ms(9000));
        keys.event(&Event::Press(menu), ms(9010));
        keys.cancel();
        assert!(!keys.tick(ms(12000)));
        assert_eq!(
            keys.event(&Event::UnmatchedRelease(menu), ms(12100)),
            ProgramStep::Swallow
        );
        assert_eq!(
            keys.event(&Event::UnmatchedRelease(view), ms(12200)),
            ProgramStep::Swallow
        );
        // Still a tap and a program pick alone.
        keys.event(&Event::Press(view), ms(13000));
        assert_eq!(keys.event(&up(view), ms(13100)), ProgramStep::Tap(view));
    }

    /// v7 ticket 115: View or Menu held + LB/LT/RB/RT picks an Xbox program and fires
    /// nothing; View or Menu tapped alone fires its own mapping on release.
    #[test]
    fn view_and_menu_pick_xbox_programs_and_a_tap_fires_on_release() {
        let b = |button| control(button).unwrap();
        let (view, menu) = (b(gilrs::Button::Select), b(gilrs::Button::Start));
        let (lb, rt) = (
            b(gilrs::Button::LeftTrigger),
            b(gilrs::Button::RightTrigger2),
        );
        let up = |c| Event::Release(c, ReleaseType::ButtonUp);
        let mut keys = ProgramKeys::default();
        let now = std::time::Instant::now();
        assert_eq!(keys.event(&Event::Press(view), now), ProgramStep::Swallow);
        assert_eq!(keys.event(&Event::Press(rt), now), ProgramStep::Select(4));
        assert_eq!(
            keys.event(&up(rt), now),
            ProgramStep::Pass,
            "the keyboard never saw its press"
        );
        assert_eq!(
            keys.event(&up(view), now),
            ProgramStep::Swallow,
            "a combo fires nothing"
        );
        assert_eq!(keys.event(&Event::Press(menu), now), ProgramStep::Swallow);
        assert_eq!(keys.event(&Event::Press(lb), now), ProgramStep::Select(5));
        assert_eq!(keys.event(&up(menu), now), ProgramStep::Swallow);
        // A tap of View alone fires View, on release.
        assert_eq!(keys.event(&Event::Press(view), now), ProgramStep::Swallow);
        assert_eq!(keys.event(&up(view), now), ProgramStep::Tap(view));
        // LB alone is LB (the layer key), and a View hold cut by a transition fires nothing.
        assert_eq!(keys.event(&Event::Press(lb), now), ProgramStep::Pass);
        keys.event(&Event::Press(view), now);
        keys.cancel();
        assert_eq!(
            keys.event(&Event::UnmatchedRelease(view), now),
            ProgramStep::Swallow
        );
        // Program 1 keeps the contexts it always had; programs 2–8 have their own.
        assert_eq!(
            [Context::xbox(1, 1), Context::xbox(1, 2)].map(Context::number),
            [239, 238]
        );
        for program in 1..=8 {
            for layer in 1..=8 {
                assert_eq!(
                    Context::xbox(program, layer).xbox_program(),
                    Some((program, layer))
                );
            }
        }
        assert_eq!(Context::akai(5).xbox_program(), None);
    }

    /// v7.8 ticket 24: Xbox tuning's strength and length are what a rumble plays (a long
    /// pattern three times the length); the defaults play what v7 did (40 000, 300/900 ms);
    /// lengths outside 100–2000 ms are refused.
    #[test]
    fn rumble_plays_the_tuned_strength_and_length() {
        use crate::mappings::{RumbleStrength, Tuning};
        use crate::status::Rumble;
        let tuning = Tuning::default();
        assert_eq!(rumble_effect(Rumble::Short, &tuning), Some((40_000, 300)));
        assert_eq!(rumble_effect(Rumble::Long, &tuning), Some((40_000, 900)));
        assert_eq!(rumble_effect(Rumble::Off, &tuning), None);
        for (strength, magnitude) in [
            (RumbleStrength::Light, 20_000),
            (RumbleStrength::Strong, u16::MAX),
        ] {
            let tuned = Tuning {
                rumble_strength: strength,
                rumble_ms: 1500,
                hold_ms: 400,
                double_ms: 300,
                combo_ms: crate::mappings::DEFAULT_COMBO_MS,
                ..tuning.clone()
            };
            assert_eq!(
                rumble_effect(Rumble::Short, &tuned),
                Some((magnitude, 1500))
            );
            assert_eq!(rumble_effect(Rumble::Long, &tuned), Some((magnitude, 4500)));
        }
        for (ms, ok) in [(99, false), (100, true), (2000, true), (2001, false)] {
            let tuned = Tuning {
                rumble_ms: ms,
                hold_ms: 400,
                double_ms: 300,
                combo_ms: crate::mappings::DEFAULT_COMBO_MS,
                ..tuning.clone()
            };
            assert_eq!(tuned.validate().is_ok(), ok, "{ms} ms");
        }
    }

    /// v9 ticket 85: what a rumble does to fake controllers (`none` refuses, `hung` never answers
    /// in time): FF_RUMBLE on the strong motor, for its length, stopped and erased by its end, by
    /// pause (`stop_rumble`), by unplugging that controller, by the next rumble and by quitting
    /// or an error (drop).
    #[test]
    fn a_rumble_plays_as_ff_rumble_and_is_always_stopped_and_erased() {
        use crate::status::Rumble;
        use std::time::{Duration, Instant};
        static LOG: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
        struct Fake(String);
        impl Motor for Fake {
            fn play(&mut self) -> std::io::Result<()> {
                LOG.lock().unwrap().push(format!("{} play", self.0));
                Ok(())
            }
            fn stop(&mut self) -> std::io::Result<()> {
                LOG.lock().unwrap().push(format!("{} stop", self.0));
                Err(std::io::Error::from_raw_os_error(libc::ENODEV)) // as when unplugged
            }
        }
        impl Drop for Fake {
            fn drop(&mut self) {
                LOG.lock().unwrap().push(format!("{} erase", self.0));
            }
        }
        fn fake(
            node: &std::path::Path,
            effect: evdev::FFEffectData,
        ) -> std::io::Result<Box<dyn Motor>> {
            let name = node.file_name().unwrap().to_str().unwrap().to_owned();
            if name == "none" {
                return Err(std::io::ErrorKind::PermissionDenied.into());
            }
            if name == "hung" {
                std::thread::sleep(RUMBLE_ANSWER * 3);
            }
            let evdev::FFEffectKind::Rumble {
                strong_magnitude,
                weak_magnitude,
            } = effect.kind
            else {
                panic!("not FF_RUMBLE: {effect:?}");
            };
            let (ms, delay) = (effect.replay.length, effect.replay.delay);
            LOG.lock().unwrap().push(format!(
                "{name} upload {strong_magnitude}/{weak_magnitude} {ms} ms after {delay}"
            ));
            Ok(Box::new(Fake(name)))
        }
        // What the controllers got, sorted by controller once `n` lines are there (the threads
        // of two controllers, or of a stopped and a new rumble, may interleave).
        let log = |n: usize| {
            let until = Instant::now() + Duration::from_secs(10);
            while LOG.lock().unwrap().len() < n && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(2));
            }
            let mut lines = std::mem::take(&mut *LOG.lock().unwrap());
            lines.sort_by_key(|l| l.split(' ').next().unwrap().to_owned());
            lines
        };
        let dir = std::env::temp_dir().join(format!("vibeconsole-motors-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for node in ["one", "two"] {
            std::fs::write(dir.join(node), "").unwrap();
        }
        let on = |nodes: &[&str]| {
            let mut pad = Pad::stand_in();
            pad.upload = fake;
            pad.rumble_nodes = Some(nodes.iter().map(|n| dir.join(n)).collect());
            pad.tuning.rumble = true;
            pad.tuning.rumble_ms = 2000;
            pad
        };
        let started = ["one upload 40000/0 2000 ms after 0", "one play"];
        let ended = ["one stop", "one erase"];

        let mut pad = on(&["one"]);
        pad.rumble(Rumble::Short).unwrap();
        assert_eq!(log(2), started);
        pad.stop_rumble();
        assert_eq!(log(2), ended, "pause");
        pad.rumble(Rumble::Short).unwrap();
        assert_eq!(log(2), started);
        pad.rumble(Rumble::Short).unwrap();
        let mut both = log(4);
        both.sort();
        let mut expected = [started, ended].concat();
        expected.sort();
        assert_eq!(both, expected, "the next one ends the last");
        drop(pad);
        assert_eq!(log(2), ended, "quit or an error");

        // Its own end, with nobody stopping it.
        let mut pad = on(&["one"]);
        pad.tuning.rumble_ms = 100;
        pad.rumble(Rumble::Short).unwrap();
        assert_eq!(log(4)[2..], ended);

        // One of two is unplugged: only its rumble ends.
        let mut pad = on(&["one", "two"]);
        pad.rumble(Rumble::Short).unwrap();
        assert_eq!(log(4).len(), 4);
        std::fs::remove_file(dir.join("one")).unwrap();
        pad.stand_in_link(false);
        while pad.poll(false).is_some() {}
        assert_eq!(log(2), ended);
        pad.stop_rumble();
        assert_eq!(log(2), ["two stop", "two erase"], "it played on until now");

        // No controller takes rumble; one refuses alone; one refuses and another plays.
        let tuning = pad.tuning.clone();
        assert!(!on(&[]).test_rumble(&tuning).unwrap().0);
        let refused = |error: String| {
            error.starts_with("Rumble failed: ") && error.ends_with("none: permission denied")
        };
        let error = on(&["none"]).test_rumble(&tuning).unwrap_err();
        assert!(refused(error.to_string()));
        // An agent's rumble doesn't wait for that; the next one says it.
        let mut pad = on(&["none"]);
        pad.rumble(Rumble::Short).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert!(refused(pad.rumble(Rumble::Short).unwrap_err().to_string()));
        assert!(on(&["none", "one"]).test_rumble(&tuning).unwrap().0);
        assert_eq!(log(4).len(), 4);

        // A driver that hangs never holds up the session; Test rumble says so, and no late
        // upload plays.
        let mut pad = on(&["hung"]);
        let start = Instant::now();
        pad.rumble(Rumble::Short).unwrap();
        pad.stop_rumble();
        assert!(start.elapsed() < RUMBLE_ANSWER / 2, "{:?}", start.elapsed());
        let error = pad.test_rumble(&tuning).unwrap_err().to_string();
        assert!(
            error.ends_with("hung: the controller didn't answer"),
            "{error}"
        );
        let late = log(4);
        assert_eq!(late.len(), 4);
        assert!(!late.iter().any(|l| l == "hung play"), "{late:?}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// v9 ticket 85: rumble goes to the event devices of the controllers gilrs reads, also two
    /// of the same kind, and only where FF_RUMBLE is listed (bits read on 22 Dec 2026).
    #[test]
    fn rumble_reaches_every_connected_controller_that_lists_ff_rumble() {
        let sys = std::env::temp_dir().join(format!("vibeconsole-ff-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&sys);
        for (n, name, product, ff) in [
            (3, "Xbox Wireless Controller", "0b13", "10000 0"),
            (4, "Xbox Wireless Controller Mouse", "0b13", "0"),
            (5, "Microsoft Xbox Controller", "0b12", "10000 0"),
            (6, "Xbox Wireless Controller", "0b13", "107030000 0"),
            (7, "Xbox Wireless Controller", "0b20", "10000 0"),
            (8, "Old pad", "0001", "0"),
        ] {
            let input = sys.join(format!("class/input/input{n}"));
            for dir in ["id", "capabilities", &format!("event{}", n + 10), "js0"] {
                std::fs::create_dir_all(input.join(dir)).unwrap();
            }
            for (file, text) in [
                ("name", name),
                ("id/vendor", "045e"),
                ("id/product", product),
                ("capabilities/ff", ff),
            ] {
                std::fs::write(input.join(file), format!("{text}\n")).unwrap();
            }
        }
        let nodes = |pads: &[(&str, u16)]| {
            let pads = pads
                .iter()
                .map(|(name, product)| ((*name).to_owned(), 0x045e, *product))
                .collect::<Vec<_>>();
            rumble_nodes(&sys, &pads)
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            nodes(&[("Xbox Wireless Controller", 0x0b13), ("Old pad", 1)]),
            ["/dev/input/event13", "/dev/input/event16"]
        );
        assert_eq!(
            nodes(&[("Microsoft Xbox Controller", 0x0b12)]),
            ["/dev/input/event15"]
        );
        assert!(nodes(&[]).is_empty());
        std::fs::remove_dir_all(sys).unwrap();
    }

    /// v9 ticket 68: with trigger rumble on, a rumble asks the driver for a trigger pulse of the
    /// tuned strength and length (the words `xbox/src/triggers.rs` parses in its own tests), and
    /// pause or quit stops one still playing. Off, or with no driver, nothing is sent and
    /// nothing fails.
    #[test]
    fn trigger_rumble_asks_the_driver_and_stops_with_the_rumble() {
        use crate::status::Rumble;
        let path = std::env::temp_dir().join(format!("vibeconsole-pulse-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let driver = std::os::unix::net::UnixDatagram::bind(&path).unwrap();
        driver.set_nonblocking(true).unwrap();
        let asked = || {
            let mut buffer = [0; 64];
            let n = driver.recv(&mut buffer).ok()?;
            Some(String::from_utf8(buffer[..n].to_vec()).unwrap())
        };
        let mut pad = Pad::stand_in();
        assert_eq!(pad.driver_socket, None, "a stand-in reaches no real driver");
        pad.driver_socket = Some(path.clone());
        pad.tuning.rumble = true;
        pad.rumble(Rumble::Short).unwrap();
        assert_eq!(asked(), None, "off by default");
        pad.tuning.rumble_triggers = true;
        pad.rumble(Rumble::Off).unwrap();
        assert_eq!(asked(), None);
        pad.rumble(Rumble::Short).unwrap();
        assert_eq!(asked().as_deref(), Some("triggers 61 300"));
        pad.stop_rumble();
        assert_eq!(asked().as_deref(), Some("triggers 0 0"));
        pad.stop_rumble();
        assert_eq!(asked(), None, "already stopped");
        pad.tuning.rumble_ms = 2000;
        pad.tuning.rumble_strength = crate::mappings::RumbleStrength::Strong;
        pad.rumble(Rumble::Long).unwrap();
        assert_eq!(asked().as_deref(), Some("triggers 100 6000"));
        let tuning = pad.tuning.clone();
        drop(pad);
        assert_eq!(asked().as_deref(), Some("triggers 0 0"), "quit");
        let mut pad = Pad::stand_in();
        pad.driver_socket = Some(path.clone());
        assert_eq!(pad.test_rumble(&tuning).unwrap(), (true, true));
        drop(driver);
        // A child another test thread is spawning shares the socket until it execs, so its
        // close can lag by a few milliseconds.
        let killed = (0..40).any(|_| {
            pad.test_rumble(&tuning).unwrap() == (true, false) || {
                std::thread::sleep(std::time::Duration::from_millis(25));
                false
            }
        });
        assert!(killed, "killed");
        std::fs::remove_file(&path).unwrap();
        assert_eq!(pad.test_rumble(&tuning).unwrap(), (true, false), "gone");
    }

    /// v7 ticket 115: the built-in defaults apply in every Xbox program; a saved button
    /// replaces its default only in its own program.
    #[test]
    fn each_xbox_program_has_its_own_layout() {
        let a = control(gilrs::Button::South).unwrap();
        let mut f9 = Mapping::new(a, "F9", "hold").unwrap();
        f9.context = crate::mappings::Context::xbox(3, 1);
        let saved = [f9];
        let keys = |program| {
            layout_in(&saved, program)
                .into_iter()
                .find(|m| m.control == a)
                .unwrap()
                .keys
        };
        assert_eq!(keys(1), ["Enter"]);
        assert_eq!(keys(3), ["F9"]);
        assert_eq!(keys(4), ["Enter"]);
        assert!(
            layout_in(&saved, 2)
                .iter()
                .all(|m| m.context == crate::mappings::Context::xbox(2, 1))
        );
    }
}

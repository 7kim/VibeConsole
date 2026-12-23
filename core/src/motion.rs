use crate::{
    Control, Event, Message, ReleaseType, Result,
    actions::Action,
    mappings::{Input, Mapping},
};
use std::time::{Duration, Instant};

/// A choice knob must rest in a new zone this long before its prompt is sent.
pub const SETTLE: Duration = Duration::from_millis(300);

/// Absolute-position knob (choice or value). Position is unknown until the first message.
struct Dial {
    control: Control,
    action: Action,
    /// Zone whose prompt was last sent.
    sent: Option<usize>,
    /// v7.9 ticket 297: the zone the knob is in (a border is crossed only by `margin`) and
    /// its last position; a repeated value is no movement.
    at: Option<(usize, u8)>,
    /// Where it rests, not yet sent.
    rest: Option<Rest>,
    /// Last value written.
    written: Option<i64>,
}

impl Dial {
    /// v7.9 ticket 320: this is the agent knob on `control` whose `zone` types `line` into
    /// `agent` (after a transition the control may do something else).
    fn says(&self, control: Control, agent: &str, line: &str, zone: usize) -> bool {
        let Action::AgentKnob {
            agent: to,
            slash,
            choices,
        } = &self.action
        else {
            return false;
        };
        self.control == control
            && to == agent
            && choices
                .get(zone)
                .is_some_and(|c| format!("/{slash} {c}") == line)
    }
}

/// v7.9 ticket 297: a knob resting in `zone`, its positions within `lo..=hi` (at most
/// `REST` apart: jitter), unchanged since `since`. `tried`: its line was refused; only a
/// move beyond this rest tries again.
#[derive(Clone, Copy)]
struct Rest {
    zone: usize,
    since: Instant,
    lo: u8,
    hi: u8,
    tried: bool,
}

/// What a dial asks the session to do.
#[derive(Debug, PartialEq)]
pub enum Dialed {
    /// Send this choice's prompt; (zone, zone count) for the notice, and its knob
    /// (`Motion::choice_sent`).
    Send(Action, usize, usize, Control),
    /// Atomically write `text` to `path`.
    Write(String, String),
    /// v7.9 ticket 107: type `line` and Enter into `agent`; zone of count for the notice.
    Slash {
        /// v7.9 ticket 297: the knob, told by `Motion::sent` once the line went.
        control: Control,
        agent: String,
        line: String,
        zone: usize,
        count: usize,
    },
}

impl std::fmt::Display for Dialed {
    /// What it would do (v9 ticket 12: Practice lists it).
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Send(action, zone, count, _) => {
                write!(f, "Choice {}/{count}: {}", zone + 1, action.description())
            }
            Self::Write(path, text) => write!(f, "Value {} → {path}", text.trim_end()),
            Self::Slash {
                agent,
                line,
                zone,
                count,
                ..
            } => write!(f, "{}/{count}: {line} → {agent}", zone + 1),
        }
    }
}

/// Zone 0..count for a 0..=127 position, equal-width.
pub fn zone(position: u8, count: usize) -> usize {
    usize::from(position.min(127)) * count / 128
}

/// v7.9 ticket 297: how far past a border a knob must go to leave its zone (3 of 128
/// for up to 10 zones), and how far it may wander while resting (1: the Akai's jitter).
// ponytail: fixed margins for the Akai's pots; a noisier knob would need its own.
fn margin(count: usize) -> u8 {
    (128 / count / 4).min(3) as u8
}
const REST: u8 = 1;

/// The zone for `position`, staying in `at` until `margin` past its border.
fn sticky(position: u8, count: usize, at: Option<usize>) -> usize {
    let new = zone(position, count);
    let m = margin(count);
    match at {
        Some(at) if new > at && zone(position.saturating_sub(m), count) <= at => at,
        Some(at) if new < at && zone(position.saturating_add(m).min(127), count) >= at => at,
        _ => new,
    }
}

/// min..max (scaled) for a 0..=127 position, rounded to the nearest step.
pub fn scaled(position: u8, min: i64, max: i64) -> i64 {
    let span = i128::from(max - min) * i128::from(position.min(127));
    min + ((span * 2 + 127) / 254) as i64
}

struct State {
    control: Control,
    input: Input,
    last: Option<i32>,
    remainder: i32,
    direction: i32,
    armed: bool,
    active: bool,
}

#[derive(Default)]
pub struct Motion {
    states: Vec<State>,
    dials: Vec<Dial>,
    /// v7.9 ticket 329: paused, knobs read nothing; their sent levels are kept for Resume.
    paused: bool,
}

impl Motion {
    pub fn new(mappings: &[Mapping]) -> Result<Self> {
        let mut states = Vec::new();
        let mut dials = Vec::new();
        for mapping in mappings {
            mapping.validate()?;
            if mapping.action.dial() {
                dials.push(Dial {
                    control: mapping.control,
                    action: mapping.action.clone(),
                    sent: None,
                    at: None,
                    rest: None,
                    written: None,
                });
            } else if matches!(
                mapping.input,
                Input::Knob { .. }
                    | Input::RelativeKnob { .. }
                    | Input::Joystick { .. }
                    | Input::Pedal
            ) {
                // v7.9 ticket 272: a pedal is watched once, as its press (its tap control),
                // whichever of its tap, hold and double-tap are mapped.
                let control = match mapping.input {
                    Input::Pedal => {
                        crate::gamepad::with_press(mapping.control, crate::gamepad::Press::Tap)
                    }
                    _ => mapping.control,
                };
                if mapping.input == Input::Pedal
                    && (states.iter())
                        .any(|s: &State| s.input == Input::Pedal && s.control == control)
                {
                    continue;
                }
                states.push(State {
                    control,
                    input: mapping.input,
                    last: None,
                    remainder: 0,
                    direction: 0,
                    armed: false,
                    active: false,
                });
            }
        }
        Ok(Self {
            states,
            dials,
            paused: false,
        })
    }

    /// Feed a MIDI message to choice/value knobs; value changes are returned as writes.
    pub fn dial(&mut self, bytes: [u8; 3], now: Instant) -> Vec<Dialed> {
        let [status, id, raw] = bytes;
        let mut out = Vec::new();
        if self.paused {
            return out;
        }
        for dial in &mut self.dials {
            let control = dial.control;
            if status & 0xf0 != 0xb0 || control.channel != (status & 15) + 1 || control.id != id {
                continue;
            }
            // A knob learned as "decreasing values" counts from its other end.
            let position = if control.direction < 0 {
                127 - raw.min(127)
            } else {
                raw
            };
            // Zone knobs: a choice's prompts, or an agent knob's lines (v7.9 ticket 107).
            let zones = match &dial.action {
                Action::Choice(choices) => choices.len(),
                Action::AgentKnob { choices, .. } => choices.len(),
                _ => 0,
            };
            match &dial.action {
                _ if zones > 0 => {
                    // v7.9 ticket 297: a zone is sent once the knob rests in it, not once it
                    // has been in it a while (a slow turn sent each level on the way). A new
                    // position restarts the wait; one it already took at this rest (jitter)
                    // doesn't.
                    if dial.at.is_some_and(|(_, last)| last == position) {
                        continue;
                    }
                    let zone = sticky(position, zones, dial.at.map(|(z, _)| z));
                    dial.at = Some((zone, position));
                    let fresh = Rest {
                        zone,
                        since: now,
                        lo: position,
                        hi: position,
                        tried: false,
                    };
                    dial.rest = match dial.rest {
                        _ if dial.sent == Some(zone) => None,
                        Some(r) if r.zone == zone && (r.lo..=r.hi).contains(&position) => Some(r),
                        Some(r)
                            if r.zone == zone
                                && r.hi.max(position) - r.lo.min(position) <= REST =>
                        {
                            Some(Rest {
                                since: now,
                                lo: r.lo.min(position),
                                hi: r.hi.max(position),
                                ..r
                            })
                        }
                        _ => Some(fresh),
                    };
                }
                Action::Value {
                    path,
                    min,
                    max,
                    decimals,
                } => {
                    let value = scaled(position, *min, *max);
                    if dial.written != Some(value) {
                        dial.written = Some(value);
                        out.push(Dialed::Write(
                            path.clone(),
                            format!("{}\n", crate::actions::fixed(value, *decimals)),
                        ));
                    }
                }
                _ => {}
            }
        }
        out
    }

    /// Choice prompts whose knob has rested in a new zone for `SETTLE`.
    pub fn settle(&mut self, now: Instant) -> Vec<Dialed> {
        let mut out = Vec::new();
        if self.paused {
            return out;
        }
        for dial in &mut self.dials {
            let Some(rest) = dial.rest.as_mut().filter(|r| !r.tried) else {
                continue;
            };
            if now.saturating_duration_since(rest.since) < SETTLE {
                continue;
            }
            let zone = rest.zone;
            rest.tried = true;
            match &dial.action {
                Action::Choice(choices) => out.push(Dialed::Send(
                    choices[zone].clone(),
                    zone,
                    choices.len(),
                    dial.control,
                )),
                // v7.9 ticket 297: sent once the session queued it (`sent`); a refused line
                // goes when the knob next moves beyond this rest, never by itself or on jitter.
                Action::AgentKnob {
                    agent,
                    slash,
                    choices,
                } => out.push(Dialed::Slash {
                    control: dial.control,
                    agent: agent.clone(),
                    line: format!("/{slash} {}", choices[zone]),
                    zone,
                    count: choices.len(),
                }),
                _ => {}
            }
        }
        out
    }

    /// v7.9 ticket 297: the agent knob on `control` had its `zone` line queued. Ticket 320:
    /// also its late success after a transition; a rest in another zone stays.
    pub fn sent(&mut self, control: Control, agent: &str, line: &str, zone: usize) {
        for dial in (self.dials.iter_mut()).filter(|d| d.says(control, agent, line, zone)) {
            dial.sent = Some(zone);
            dial.rest = dial.rest.filter(|r| r.zone != zone);
        }
    }

    /// v9 ticket 116: the choice in `zone` of the knob on `control` was queued. One refused
    /// isn't: the knob keeps the choice it sent before, and goes when it next moves, as an
    /// agent knob does.
    pub fn choice_sent(&mut self, control: Control, zone: usize) {
        for dial in (self.dials.iter_mut())
            .filter(|d| d.control == control && matches!(d.action, Action::Choice(_)))
        {
            dial.sent = Some(zone);
            dial.rest = None;
        }
    }

    /// v7.9 ticket 320: the queued `zone` line of the agent knob on `control` failed or was
    /// cancelled: unsent. Like a refused line, it goes again only when the knob next moves
    /// beyond where it rests, never by itself or on jitter. A knob that has since moved to
    /// another level keeps settling there.
    pub fn unsent(&mut self, control: Control, agent: &str, line: &str, zone: usize) {
        let dials = (self.dials.iter_mut())
            .filter(|d| d.sent == Some(zone) && d.says(control, agent, line, zone));
        for dial in dials {
            dial.sent = None;
            if let Some((at_zone, at)) = dial.at
                && at_zone == zone
            {
                dial.rest = Some(Rest {
                    zone,
                    since: Instant::now(),
                    lo: at,
                    hi: at,
                    tried: true,
                });
            }
        }
    }

    /// v7.9 ticket 329: ❚❚ Pause. Held motion is dropped and knobs read nothing until
    /// `renew` (Resume); each knob keeps the level it sent, so a touch there after Resume
    /// sends nothing, while a level it was turned to meanwhile sends once it rests there.
    pub fn pause(&mut self) {
        self.states.clear();
        for dial in &mut self.dials {
            dial.at = None; // where it is now is unknown; its next rest decides
            dial.rest = dial.rest.filter(|r| r.tried);
        }
        self.paused = true;
    }

    /// v7.9 ticket 329: ▶ Resume; knobs read again.
    pub fn resume(&mut self) {
        self.paused = false;
    }

    /// v7.9 ticket 297: rebuilt at a transition, a knob whose mapping is unchanged keeps what
    /// it sent, where it is and a refused rest, so it doesn't send its level again; a zone it
    /// was settling into is dropped, like any queued event.
    pub fn renew(&mut self, mappings: &[Mapping]) -> Result<()> {
        let mut next = Self::new(mappings)?;
        for dial in &mut next.dials {
            if let Some(old) = (self.dials.iter())
                .find(|old| old.control == dial.control && old.action == dial.action)
            {
                dial.sent = old.sent;
                dial.at = old.at;
                dial.rest = old.rest.filter(|r| r.tried); // a refusal stays refused
            }
        }
        next.paused = self.paused; // v7.9 ticket 329: only Resume (`resume`) unpauses
        *self = next;
        Ok(())
    }

    pub fn observe(&mut self, bytes: [u8; 3]) -> Result<Vec<Event>> {
        let [status, id, raw] = bytes;
        let (message, id, value) = match status & 0xf0 {
            0xb0 => (Message::Cc, id, i32::from(raw)),
            0xe0 => (Message::Bend, 0, i32::from(id) | (i32::from(raw) << 7)),
            _ => return Ok(Vec::new()),
        };
        let mut releases = Vec::new();
        let mut presses = Vec::new();
        for state in &mut self.states {
            let control = state.control;
            if control.message != message
                || control.channel != (status & 15) + 1
                || control.id != id
            {
                continue;
            }
            match state.input {
                Input::RelativeKnob { step } => {
                    let ticks = match raw {
                        0 => 0,
                        1..=63 => i32::from(raw),
                        65..=127 => i32::from(raw) - 128,
                        _ => {
                            return Err(
                                "validation: invalid relative knob tick; output paused".into()
                            );
                        }
                    };
                    if ticks.signum() == i32::from(control.direction) {
                        for _ in 0..ticks.unsigned_abs() * u32::from(step) {
                            presses.push(Event::Pulse(control));
                        }
                    }
                }
                Input::Knob { step } => {
                    if let Some(last) = state.last {
                        let delta = value - last;
                        if delta != 0 {
                            if delta.signum() != state.direction {
                                state.remainder = 0;
                            }
                            state.direction = delta.signum();
                            state.remainder += delta;
                            if state.remainder.abs() >= i32::from(step) {
                                if state.remainder.signum() == i32::from(control.direction) {
                                    presses.push(Event::Pulse(control));
                                }
                                // ponytail: at most one pulse per MIDI sample; finer steps need
                                // denser controller messages, not a queued shortcut burst.
                                state.remainder %= i32::from(step);
                            }
                        }
                    }
                    state.last = Some(value);
                }
                Input::Joystick {
                    center,
                    min,
                    max,
                    deadzone,
                    hysteresis,
                } => {
                    if value < i32::from(min) || value > i32::from(max) {
                        return Err("validation: joystick value outside observed calibration; paused, recalibrate this preset".into());
                    }
                    let delta = value - i32::from(center);
                    let release = i32::from(deadzone - hysteresis);
                    let press = i32::from(deadzone + hysteresis);
                    if !state.armed {
                        // A reconnecting controller may report center before a held direction.
                        // Require an excursion followed by neutral before activating.
                        state.armed = delta.abs() <= release
                            && state
                                .last
                                .is_some_and(|last| (last - i32::from(center)).abs() > release);
                        state.last = Some(value);
                        continue;
                    }
                    let distance = delta * i32::from(control.direction);
                    if state.active && distance <= release {
                        state.active = false;
                        releases.push(Event::Release(control, ReleaseType::Neutral));
                    } else if !state.active && distance > press {
                        state.active = true;
                        presses.push(Event::Press(control));
                    }
                }
                // v7.9 ticket 33: a press at 64 or above, a release below; only a change of
                // side counts (a pedal is up until it says otherwise). The keyboard ignores a
                // release whose press it didn't see, as for any button.
                Input::Pedal => {
                    let down = raw >= 64;
                    if down != state.active {
                        state.active = down;
                        match down {
                            true => presses.push(Event::Press(control)),
                            false => releases.push(Event::Release(control, ReleaseType::Neutral)),
                        }
                    }
                }
                _ => unreachable!(),
            }
        }
        releases.extend(presses); // release the prior direction before acquiring the next
        Ok(releases)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::key::Key;
    use crate::{Detector, keyboard::Keyboard};

    fn knob(direction: i8, keys: &str) -> Mapping {
        let mut mapping = Mapping::new(
            Control {
                message: Message::Cc,
                channel: 1,
                id: 70,
                direction,
            },
            keys,
            "pulse",
        )
        .unwrap();
        mapping.input = Input::Knob { step: 4 };
        mapping.label = format!("Knob 1 {direction}");
        mapping
    }

    #[test]
    fn captured_absolute_knob_stationary_reversal_boundaries_shared_owner_and_reset() {
        // Passive capture contained CC70 channel 1: 1..106, then 105..0.
        let pad = Control::from_note(10, 36).unwrap();
        let mappings = [
            Mapping::new(pad, "Ctrl", "hold").unwrap(),
            knob(1, "Ctrl+K"),
            knob(-1, "Ctrl+J"),
        ];
        let mut motion = Motion::new(&mappings).unwrap();
        let mut keyboard = Keyboard::new(&mappings).unwrap();
        let mut recorded = Vec::new();
        let mut emit = |key, down| {
            recorded.push((key, down));
            Ok(())
        };
        keyboard.observe(Event::Press(pad), &mut emit).unwrap();
        for value in [0, 1, 1, 4, 5, 4, 0, 0] {
            for event in motion.observe([0xb0, 70, value]).unwrap() {
                keyboard.observe(event, &mut emit).unwrap();
            }
        }
        // Pause drops any partially accumulated movement; first post-reset sample only seeds.
        keyboard.pause(&mut emit).unwrap();
        motion = Motion::new(&mappings).unwrap();
        keyboard.resume();
        assert!(motion.observe([0xb0, 70, 127]).unwrap().is_empty());
        assert!(motion.observe([0xb0, 70, 127]).unwrap().is_empty());
        assert_eq!(
            recorded,
            [
                (Key::KEY_LEFTCTRL, true),
                (Key::KEY_K, true),
                (Key::KEY_K, false),
                (Key::KEY_J, true),
                (Key::KEY_J, false),
                (Key::KEY_LEFTCTRL, false)
            ]
        );
        assert!(Detector::default().observe([0xb0, 70, 0]).is_none()); // no invented Note release
    }

    #[test]
    fn captured_relative_ticks_pulse_in_both_directions_without_replay() {
        let mut clockwise = knob(1, "Right");
        clockwise.input = Input::RelativeKnob { step: 1 };
        let mut counterclockwise = knob(-1, "Left");
        counterclockwise.input = Input::RelativeKnob { step: 1 };
        clockwise.control.id = 16;
        counterclockwise.control.id = 16;
        let mappings = [clockwise, counterclockwise];
        let mut motion = Motion::new(&mappings).unwrap();
        for (raw, direction, count) in [(1, 1, 1), (2, 1, 2), (127, -1, 1), (126, -1, 2), (0, 0, 0)]
        {
            let events = motion.observe([0xb0, 16, raw]).unwrap();
            assert_eq!(events.len(), count);
            assert!(events.iter().all(|event| match event {
                Event::Pulse(control) => control.direction == direction,
                _ => false,
            }));
        }
        motion = Motion::new(&mappings).unwrap();
        assert!(motion.observe([0xb0, 16, 0]).unwrap().is_empty());
        assert_eq!(motion.observe([0xb0, 16, 127]).unwrap().len(), 1);
        for _ in 0..130 {
            assert_eq!(motion.observe([0xb0, 16, 1]).unwrap().len(), 1);
        }
        assert!(motion.observe([0xb0, 16, 64]).is_err());
    }

    #[test]
    fn captured_joystick_center_jitter_reversal_diagonal_overlap_and_inactive_resume() {
        // Passive capture: E0 00 00 / E0 7F 7F / E0 00 40; CC1 0..127..0.
        let pad = Control::from_note(10, 36).unwrap();
        let mut right = Mapping::new(
            Control {
                message: Message::Bend,
                channel: 1,
                id: 0,
                direction: 1,
            },
            "Shift+K",
            "hold",
        )
        .unwrap();
        right.input = Input::Joystick {
            center: 8192,
            min: 0,
            max: 16383,
            deadzone: 1024,
            hysteresis: 128,
        };
        right.label = "Right".into();
        let mut left = right.clone();
        left.control.direction = -1;
        left.keys = crate::mappings::parse_shortcut("Shift+J").unwrap();
        left.label = "Left".into();
        let mut vertical = Mapping::new(
            Control {
                message: Message::Cc,
                channel: 1,
                id: 1,
                direction: 1,
            },
            "Ctrl",
            "hold",
        )
        .unwrap();
        vertical.input = Input::Joystick {
            center: 0,
            min: 0,
            max: 127,
            deadzone: 16,
            hysteresis: 4,
        };
        vertical.label = "Vertical excursion".into();
        let mappings = [
            Mapping::new(pad, "Shift", "hold").unwrap(),
            left,
            right,
            vertical,
        ];
        let mut motion = Motion::new(&mappings).unwrap();
        let mut keyboard = Keyboard::new(&mappings).unwrap();
        let mut recorded = Vec::new();
        let mut emit = |key, down| {
            recorded.push((key, down));
            Ok(())
        };
        keyboard.observe(Event::Press(pad), &mut emit).unwrap();
        let bend = |n: u16| [0xe0, (n & 127) as u8, (n >> 7) as u8];
        for value in [
            16383, 8192, 8200, 10000, 9350, 9200, 9000, 10000, 6000, 8192,
        ] {
            for event in motion.observe(bend(value)).unwrap() {
                keyboard.observe(event, &mut emit).unwrap();
            }
        }
        for bytes in [
            [0xb0, 1, 0],
            [0xb0, 1, 127],
            [0xb0, 1, 0],
            [0xb0, 1, 127],
            bend(10000),
        ] {
            for event in motion.observe(bytes).unwrap() {
                keyboard.observe(event, &mut emit).unwrap();
            }
        }
        keyboard.pause(&mut emit).unwrap();
        motion = Motion::new(&mappings).unwrap();
        keyboard.resume();
        for value in [10000, 8192, 10000, 8192] {
            for event in motion.observe(bend(value)).unwrap() {
                keyboard.observe(event, &mut emit).unwrap();
            }
        }
        assert_eq!(
            recorded,
            [
                (Key::KEY_LEFTSHIFT, true),
                (Key::KEY_K, true),
                (Key::KEY_K, false),
                (Key::KEY_K, true),
                (Key::KEY_K, false),
                (Key::KEY_J, true),
                (Key::KEY_J, false),
                (Key::KEY_LEFTCTRL, true),
                (Key::KEY_K, true),
                (Key::KEY_K, false),
                (Key::KEY_LEFTCTRL, false),
                (Key::KEY_LEFTSHIFT, false),
                (Key::KEY_LEFTSHIFT, true),
                (Key::KEY_K, true),
                (Key::KEY_K, false),
                (Key::KEY_LEFTSHIFT, false),
            ]
        );
        let mut limited = mappings[2].clone();
        limited.input = Input::Joystick {
            center: 8192,
            min: 100,
            max: 16000,
            deadzone: 1024,
            hysteresis: 128,
        };
        assert!(Motion::new(&[limited]).unwrap().observe(bend(0)).is_err());
    }

    #[test]
    fn held_joystick_does_not_replay_after_reconnect_center_packet() {
        let control = Control {
            message: Message::Bend,
            channel: 1,
            id: 0,
            direction: 1,
        };
        let mut mapping = Mapping::new(control, "Shift", "hold").unwrap();
        mapping.input = Input::Joystick {
            center: 8192,
            min: 0,
            max: 16383,
            deadzone: 1023,
            hysteresis: 0,
        };
        let mut motion = Motion::new(&[mapping]).unwrap();
        let center = [0xe0, 0, 64];
        let right = [0xe0, 127, 127];

        assert!(motion.observe(center).unwrap().is_empty());
        assert!(motion.observe(right).unwrap().is_empty());
        assert!(motion.observe(center).unwrap().is_empty());
        assert_eq!(motion.observe(right).unwrap(), vec![Event::Press(control)]);
    }

    #[test]
    fn choice_zones_settle_without_sending_while_sweeping_and_value_knob_scales() {
        use crate::actions::{Action, Target, fixed, write_atomic};
        assert_eq!(
            (zone(0, 2), zone(63, 2), zone(64, 2), zone(127, 2)),
            (0, 0, 1, 1)
        );
        assert_eq!(
            (zone(0, 16), zone(7, 16), zone(8, 16), zone(127, 16)),
            (0, 0, 1, 15)
        );
        assert_eq!(
            (0..=127).map(|p| zone(p, 16)).filter(|z| *z == 3).count(),
            8
        );
        assert_eq!(
            (scaled(0, 0, 100), scaled(127, 0, 100), scaled(64, 0, 100)),
            (0, 100, 50)
        );
        assert_eq!(scaled(127, -500, 1500), 1500);
        assert_eq!(fixed(42, 2), "0.42");
        assert_eq!(fixed(-5, 1), "-0.5");
        assert_eq!(fixed(100, 2), "1.00");
        assert_eq!(fixed(7, 0), "7");
        let prompt = |file: &str| Action::Prompt {
            file: file.into(),
            target: Target::Agent("claude".into()),
            enter: true,
        };
        let cc = |id, direction| Control {
            message: Message::Cc,
            channel: 1,
            id,
            direction,
        };
        let dial = |control, action| {
            let mut m = Mapping::new_action(control, Input::Knob { step: 4 }, action).unwrap();
            m.label = format!("Knob {}", control.id);
            m
        };
        let choice = Action::Choice(vec![prompt("sonnet"), prompt("opus")]);
        let value = Action::Value {
            path: "/tmp/vibeconsole-value".into(),
            min: 0,
            max: 100,
            decimals: 2,
        };
        let mut motion =
            Motion::new(&[dial(cc(71, 1), choice), dial(cc(72, -1), value.clone())]).unwrap();
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        // Nothing before the first movement.
        assert!(motion.settle(ms(10_000)).is_empty());
        // Sweep 0 → 127 → 10 without resting: nothing sent.
        for (i, v) in [0, 40, 80, 127, 90, 10].into_iter().enumerate() {
            assert!(motion.dial([0xb0, 71, v], ms(i as u64 * 100)).is_empty());
            assert!(motion.settle(ms(i as u64 * 100 + 50)).is_empty());
        }
        // Rest in zone 0 (re-entered at 500 ms): sent once at 800 ms, not at 799.
        assert!(motion.settle(ms(799)).is_empty());
        assert_eq!(
            motion.settle(ms(800)),
            [Dialed::Send(prompt("sonnet"), 0, 2, cc(71, 1))]
        );
        motion.choice_sent(cc(71, 1), 0);
        assert!(motion.settle(ms(5000)).is_empty());
        // Wiggle inside zone 0, and a brief visit to zone 1 that returns: nothing.
        motion.dial([0xb0, 71, 20], ms(6000));
        motion.dial([0xb0, 71, 100], ms(6100));
        motion.dial([0xb0, 71, 30], ms(6200));
        assert!(motion.settle(ms(9000)).is_empty());
        // Rest in zone 1.
        motion.dial([0xb0, 71, 100], ms(10_000));
        assert_eq!(
            motion.settle(ms(10_300)),
            [Dialed::Send(prompt("opus"), 1, 2, cc(71, 1))]
        );
        motion.choice_sent(cc(71, 1), 1);
        // Value knob learned as decreasing: raw 127 is the low end. Unchanged values write once.
        let write = |text: &str| Dialed::Write("/tmp/vibeconsole-value".into(), text.into());
        assert_eq!(motion.dial([0xb0, 72, 127], t), [write("0.00\n")]);
        assert!(motion.dial([0xb0, 72, 127], t).is_empty());
        assert_eq!(motion.dial([0xb0, 72, 0], t), [write("1.00\n")]);
        assert!(motion.dial([0xb0, 73, 0], t).is_empty()); // another CC
        // Atomic write: the file holds the new text and no staging file is left.
        let dir =
            std::env::temp_dir().join(format!("vibeconsole-value-motion-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("temperature");
        write_atomic(&file, "0.42\n").unwrap();
        write_atomic(&file, "0.43\n").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "0.43\n");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        assert!(write_atomic(&dir.join("missing/x"), "1\n").is_err());
        std::fs::remove_dir_all(dir).unwrap();
        // Encoding and validation.
        assert_eq!(Action::parse(&value.encode()).unwrap(), value);
        let choice = Action::Choice(vec![prompt("a"), prompt("b")]);
        assert_eq!(Action::parse(&choice.encode()).unwrap(), choice);
        assert!(Action::Choice(vec![prompt("a")]).validate().is_err());
        assert!(Action::Choice(vec![prompt("a"); 17]).validate().is_err());
        assert!(
            Action::Choice(vec![prompt("a"), Action::OutputMute])
                .validate()
                .is_err()
        );
        for (path, min, max, decimals) in [
            ("relative", 0, 1, 2),
            ("/tmp/x", 1, 1, 2),
            ("/tmp/x", 0, 1, 7),
            ("/tmp/", 0, 1, 2),
        ] {
            let bad = Action::Value {
                path: path.into(),
                min,
                max,
                decimals,
            };
            assert!(bad.validate().is_err(), "{bad:?}");
        }
        // Only absolute knobs take dial actions.
        let pad = Control::from_note(10, 36).unwrap();
        assert!(Mapping::new_action(pad, Input::Pad, value).is_err());
    }

    /// v7.9 ticket 107: an Effort knob's five zones and a Model knob's listed names settle
    /// like choice zones: one `/effort <level>` or `/model <name>` line for the agent per
    /// settle, nothing while sweeping. Bad model names, a changed effort list and a relative
    /// knob are refused; the action round-trips through its config word.
    #[test]
    fn effort_and_model_knobs_settle_one_slash_line_per_zone() {
        use crate::actions::EFFORTS;
        let cc = |id| Control {
            message: Message::Cc,
            channel: 1,
            id,
            direction: 1,
        };
        let knob = |slash: &str, choices: &[&str]| Action::AgentKnob {
            agent: "claude".into(),
            slash: slash.into(),
            choices: choices.iter().map(|c| c.to_string()).collect(),
        };
        let effort = knob("effort", &EFFORTS);
        let model = knob("model", &["opus", "sonnet", "opus[1m]"]);
        let dial = |id, action| Mapping::new_action(cc(id), Input::Knob { step: 4 }, action);
        let mut motion = Motion::new(&[
            dial(71, effort.clone()).unwrap(),
            dial(72, model.clone()).unwrap(),
        ])
        .unwrap();
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        // Sweep low → max → high without resting: nothing.
        for (i, v) in [0, 30, 60, 127, 70].into_iter().enumerate() {
            assert!(motion.dial([0xb0, 71, v], ms(i as u64 * 100)).is_empty());
            assert!(motion.settle(ms(i as u64 * 100 + 50)).is_empty());
        }
        let slash = |id, line: &str, zone, count| Dialed::Slash {
            control: cc(id),
            agent: "claude".into(),
            line: line.into(),
            zone,
            count,
        };
        // Resting on 70 (zone 2 of 5): once.
        assert_eq!(motion.settle(ms(700)), [slash(71, "/effort high", 2, 5)]);
        assert!(motion.settle(ms(5000)).is_empty());
        motion.dial([0xb0, 72, 127], ms(6000));
        assert_eq!(
            motion.settle(ms(6300)),
            [slash(72, "/model opus[1m]", 2, 3)]
        );
        // Config words and validation.
        for action in [&effort, &model] {
            assert_eq!(&Action::parse(&action.encode()).unwrap(), action);
        }
        for bad in [
            knob("effort", &["low", "high"]),
            knob("model", &["opus"]),
            knob("model", &["opus", "rm -rf"]),
            knob("model", &["opus", "x;y"]),
            knob("model", &["opus", ""]),
            knob("compact", &["a", "b"]),
            Action::AgentKnob {
                agent: "../x".into(),
                slash: "effort".into(),
                choices: EFFORTS.iter().map(|c| c.to_string()).collect(),
            },
        ] {
            assert!(bad.validate().is_err(), "{bad:?}");
        }
        assert!(Mapping::new_action(cc(73), Input::RelativeKnob { step: 1 }, effort).is_err());
    }

    /// v7.9 ticket 320: a failed line is unsent only on the knob that sent it, and only
    /// where it rests: one for another agent or slash word changes nothing; a knob already
    /// settling on a newer level still sends that; a touch beyond the rest retries.
    #[test]
    fn an_unsent_knob_line_keeps_a_newer_level_and_retries_on_a_touch() {
        use crate::actions::EFFORTS;
        let cc = Control {
            message: Message::Cc,
            channel: 1,
            id: 71,
            direction: 1,
        };
        let effort = Action::AgentKnob {
            agent: "claude".into(),
            slash: "effort".into(),
            choices: EFFORTS.iter().map(|c| c.to_string()).collect(),
        };
        let mapping = Mapping::new_action(cc, Input::Knob { step: 4 }, effort).unwrap();
        let mut motion = Motion::new(&[mapping]).unwrap();
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        let lines = |out: Vec<Dialed>| {
            out.into_iter()
                .map(|d| match d {
                    Dialed::Slash { line, .. } => line,
                    other => panic!("{other:?}"),
                })
                .collect::<Vec<_>>()
        };
        motion.dial([0xb0, 71, 70], ms(0));
        assert_eq!(lines(motion.settle(ms(300))), ["/effort high"]);
        motion.sent(cc, "claude", "/effort high", 2);
        // Another agent's or slash word's line: still sent.
        motion.unsent(cc, "codex", "/effort high", 2);
        motion.unsent(cc, "claude", "/model high", 2);
        motion.dial([0xb0, 71, 73], ms(400));
        assert!(motion.settle(ms(800)).is_empty(), "still sent");
        // Its own failure while resting there: nothing by itself or on jitter; a touch sends.
        motion.unsent(cc, "claude", "/effort high", 2);
        motion.dial([0xb0, 71, 74], ms(900));
        assert!(motion.settle(ms(1300)).is_empty(), "jitter");
        motion.dial([0xb0, 71, 77], ms(1400));
        assert_eq!(lines(motion.settle(ms(1700))), ["/effort high"], "touch");
        motion.sent(cc, "claude", "/effort high", 2);
        // Turned to low, then high's late failure: low still settles and goes.
        motion.dial([0xb0, 71, 0], ms(2000));
        motion.unsent(cc, "claude", "/effort high", 2);
        assert_eq!(lines(motion.settle(ms(2300))), ["/effort low"]);
    }

    /// v7.9 ticket 33: a sustain pedal (a CC: pressed at 64 or above) presses and releases
    /// like a button: a held shortcut holds while it's down; repeated values while down are
    /// not new presses; a release after a transition, whose press wasn't seen, is ignored.
    #[test]
    fn a_pedal_presses_and_releases_like_a_button() {
        let pedal = Control {
            message: Message::Cc,
            channel: 1,
            id: 64,
            direction: 1,
        };
        let mut mapping = Mapping::new(pedal, "Shift", "hold").unwrap();
        mapping.input = Input::Pedal;
        mapping.label = "Sustain pedal".into();
        mapping.validate().unwrap();
        let mappings = [mapping];
        let mut motion = Motion::new(&mappings).unwrap();
        let mut keyboard = Keyboard::new(&mappings).unwrap();
        let mut recorded = Vec::new();
        let mut emit = |key, down| {
            recorded.push((key, down));
            Ok(())
        };
        let mut feed = |motion: &mut Motion, keyboard: &mut Keyboard, raw: u8| {
            for event in motion.observe([0xb0, 64, raw]).unwrap() {
                keyboard.observe(event, &mut emit).unwrap();
            }
        };
        feed(&mut motion, &mut keyboard, 127);
        feed(&mut motion, &mut keyboard, 100); // still down: no second press
        feed(&mut motion, &mut keyboard, 0);
        feed(&mut motion, &mut keyboard, 0);
        feed(&mut motion, &mut keyboard, 127);
        keyboard.pause(&mut |_, _| Ok(())).unwrap(); // a transition while it's held
        keyboard.resume();
        feed(&mut motion, &mut keyboard, 0); // its press was before the transition
        feed(&mut motion, &mut keyboard, 127); // the first press after it fires
        feed(&mut motion, &mut keyboard, 0);
        let shift = Key::KEY_LEFTSHIFT;
        assert_eq!(
            recorded,
            [
                (shift, true),
                (shift, false),
                (shift, true),
                (shift, true),
                (shift, false)
            ]
        );
        // Only a CC can be a pedal, on its press side.
        let mut note = mappings[0].clone();
        note.control = Control::from_note(10, 36).unwrap();
        assert!(note.validate().is_err());
        let mut down = mappings[0].clone();
        down.control.direction = -1;
        assert!(down.validate().is_err());
    }
}

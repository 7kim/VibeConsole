use crate::config::place::{at, clash, reworded};
pub use crate::context::Context;
use crate::feedback::{Feedback, Settings};
use crate::{Control, DEVICE, Result, exchange};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

pub const NAMED_KEYS: &[&str] = &[
    "Ctrl",
    "Shift",
    "Alt",
    "Meta",
    "RightCtrl",
    "RightShift",
    "RightAlt",
    "RightMeta",
    "Escape",
    "Enter",
    "Tab",
    "Space",
    "Backspace",
    "Delete",
    "Insert",
    "Home",
    "End",
    "PageUp",
    "PageDown",
    "Up",
    "Down",
    "Left",
    "Right",
    "CapsLock",
    "Minus",
    "Equal",
    "LeftBracket",
    "RightBracket",
    "Backslash",
    "Semicolon",
    "Apostrophe",
    "Grave",
    "Comma",
    "Period",
    "Slash",
];

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Behavior {
    Hold,
    Toggle,
    Pulse,
    Trigger,
    /// v7 ticket 96 (config v21): each press sends the shortcut once (keys down, then up),
    /// however long it's held; nothing on release.
    Tap,
}

impl fmt::Display for Behavior {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Hold => "hold",
            Self::Toggle => "toggle",
            Self::Pulse => "pulse",
            Self::Trigger => "trigger",
            Self::Tap => "tap",
        })
    }
}

const BEHAVIORS: &str = "behavior must be hold, toggle, tap, or knob pulse";
impl std::str::FromStr for Behavior {
    type Err = Box<dyn std::error::Error>;
    fn from_str(word: &str) -> Result<Self> {
        [
            Self::Hold,
            Self::Toggle,
            Self::Pulse,
            Self::Trigger,
            Self::Tap,
        ]
        .into_iter()
        .find(|b| b.to_string() == word)
        .ok_or_else(|| BEHAVIORS.into())
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Input {
    #[default]
    Pad,
    Piano,
    Knob {
        step: u8,
    },
    RelativeKnob {
        step: u8,
    },
    Joystick {
        center: u16,
        min: u16,
        max: u16,
        deadzone: u16,
        hysteresis: u16,
    },
    /// v7.9 ticket 33 (mappings.json v12): a sustain pedal: a CC that is a press at 64 or
    /// above and a release below. A button for every purpose.
    Pedal,
}
impl Input {
    /// A control pressed and released (a pad, a piano key, an Xbox button, or a pedal since
    /// v7.9 ticket 33), not moved: it takes press actions and can be held to fire.
    pub fn press(self) -> bool {
        matches!(self, Self::Pad | Self::Piano | Self::Pedal)
    }
    pub fn description(self) -> String {
        match self {
            Self::Pad => "Pad Note press/release".into(),
            Self::Piano => "Piano emitted note".into(),
            Self::Knob { step } => format!("Absolute knob, step {step}"),
            Self::RelativeKnob { step } => format!("Relative knob, step {step}"),
            Self::Joystick {
                center,
                deadzone,
                hysteresis,
                ..
            } => format!("Joystick neutral {center}, region {deadzone}, hysteresis {hysteresis}"),
            Self::Pedal => "Pedal: pressed at 64 or above".into(),
        }
    }
}
impl fmt::Display for Input {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pad => f.write_str("pad"),
            Self::Piano => f.write_str("piano"),
            Self::Knob { step } => write!(f, "knob:{step}"),
            Self::RelativeKnob { step } => write!(f, "relative-knob:{step}"),
            Self::Joystick {
                center,
                min,
                max,
                deadzone,
                hysteresis,
            } => write!(f, "joystick:{center}:{min}:{max}:{deadzone}:{hysteresis}"),
            Self::Pedal => f.write_str("pedal"),
        }
    }
}
impl std::str::FromStr for Input {
    type Err = Box<dyn std::error::Error>;
    fn from_str(value: &str) -> Result<Self> {
        let fields = value.split(':').collect::<Vec<_>>();
        Ok(match fields.as_slice() {
            ["pad"] => Self::Pad,
            ["piano"] => Self::Piano,
            ["pedal"] => Self::Pedal,
            ["knob", step] => Self::Knob {
                step: step.parse()?,
            },
            ["relative-knob", step] => Self::RelativeKnob {
                step: step.parse()?,
            },
            ["joystick", center, min, max, deadzone, hysteresis] => Self::Joystick {
                center: center.parse()?,
                min: min.parse()?,
                max: max.parse()?,
                deadzone: deadzone.parse()?,
                hysteresis: hysteresis.parse()?,
            },
            _ => return Err("invalid input profile".into()),
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Mapping {
    pub control: Control,
    pub input: Input,
    pub context: Context,
    pub label: String,
    pub action: crate::actions::Action,
    pub keys: Vec<String>,
    pub behavior: Behavior,
    pub feedback: Feedback,
    /// Fires only after the control is held for `keyboard::ARM`.
    pub risky: bool,
    /// Show sent/running/stopped/failed in the live pane (observable actions only).
    pub status: bool,
    /// When last saved by the assignment editor, in milliseconds since the Unix epoch.
    pub saved_at_ms: Option<u64>,
}

/// v7 ticket 115: the Xbox controller has 8 programs.
pub const XBOX_PROGRAMS: u8 = 8;
/// v7.9 ticket 11: up to 8 layers per Xbox program, one at a time.
pub const XBOX_LAYERS: u8 = 8;
/// v7.9 ticket 315: some program, layer or profile maps the Xbox button's tap or double-tap
/// but not its hold there, so holding it locks the profile (since ticket 31). A profile takes
/// the program's hold where it maps none (`overlay`).
pub fn xbox_tap_keeps_lock(config: &Config) -> bool {
    use crate::gamepad::{Press, is_guide_press, with_press};
    let hold_in = |list: &[Mapping], m: &Mapping| {
        let hold = with_press(m.control, Press::Hold);
        list.iter()
            .any(|h| h.context == m.context && h.control == hold)
    };
    (std::iter::once(&config.mappings).chain(config.profiles.iter().map(|p| &p.mappings))).any(
        |list| {
            list.iter().any(|m| {
                m.context.xbox_program().is_some()
                    && is_guide_press(m.control)
                    && m.control.direction != 2
                    && !hold_in(list, m)
                    && !hold_in(&config.mappings, m)
            })
        },
    )
}
pub fn program_label(context: Context) -> String {
    match context {
        Context::Akai(slot) => format!("Program {}", slot.get() + 1),
        Context::Legacy(n) => {
            format!("Legacy context {} (not one of Programs 1–8)", n.get())
        }
        Context::Buttons => "Button devices".into(),
        Context::Answer => "Answer layer".into(),
        Context::Xbox(slot, layer) => {
            let base = match slot.get() {
                0 => "Xbox controller".to_owned(),
                program => format!("Xbox Program {}", program + 1),
            };
            match layer.get() {
                1 => base,
                layer => format!("{base}, layer {layer}"),
            }
        }
        Context::Midi(device) => format!("Other MIDI device {}", device.get() + 1),
    }
}

/// Pads 1–8 of Bank A then Bank B, from a stored program payload (verified 2026-10-07 captures).
pub fn pad_controls(payload: &crate::feedback::Payload) -> Vec<Option<Control>> {
    (0..16)
        .map(|k| Control::note(payload[0x10] + 1, payload[0x24 + 3 * k]))
        .collect()
}

/// v9 ticket 18: the joystick's axis (X or Y) that sends CC `id` in the program. Each axis is a
/// mode (0 pitch bend, 1 one CC, 2 a CC per side) and its two CCs, X at 0x1E and Y at 0x21: as in
/// the recorded programs (testdata/mpk-mini3-programs.hex), where the factory ones bend on X and
/// send CC1 on both sides of Y, and one sends CC80 and CC81.
pub fn joystick_axis(payload: &crate::feedback::Payload, id: u8) -> Option<char> {
    let sends = |at: usize| match payload[at] {
        1 => payload[at + 1] == id,
        2 => payload[at + 1..at + 3].contains(&id),
        _ => false,
    };
    [('X', 0x1E), ('Y', 0x21)]
        .into_iter()
        .find_map(|(axis, at)| sends(at).then_some(axis))
}
/// v9 ticket 18: whether a moved control (a CC or pitch bend) is a knob, and whether it is the
/// joystick, by the program; both when they send the same CC.
pub fn knob_or_joystick(payload: &crate::feedback::Payload, moved: Control) -> (bool, bool) {
    match moved.message {
        crate::Message::Bend => (false, true),
        crate::Message::Cc => (
            (0..8).any(|k| payload[0x55 + 20 * k] == moved.id),
            joystick_axis(payload, moved.id).is_some(),
        ),
        _ => (false, false),
    }
}

/// Physical position of a control in the verified program, or its raw identity with the reason.
/// Display only: saved identities are unchanged. `program` is the verified (context, payload).
pub fn physical_name(
    control: Control,
    input: Option<Input>,
    context: Context,
    program: Option<&(Context, crate::feedback::Payload)>,
) -> std::result::Result<String, String> {
    let side = match control.direction {
        1 => " increase",
        -1 => " decrease",
        _ => "",
    };
    let raw = match control.message {
        // Ticket 310: the gesture stays in the honest label.
        crate::Message::Note => format!(
            "Note ch{} #{}{}",
            control.channel,
            control.id,
            note_gesture(control)
        ),
        crate::Message::Cc => format!("CC ch{} #{}{side}", control.channel, control.id),
        crate::Message::Bend => return Ok(format!("Joystick X{side}")),
        crate::Message::Button | crate::Message::Key(_) => return Ok(control.label()),
    };
    if input == Some(Input::Piano) {
        const NOTES: [&str; 12] = [
            "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
        ];
        let (id, octave) = (control.id as usize, control.id as i32 / 12 - 1);
        return Ok(format!("Piano {}{octave} (note {id})", NOTES[id % 12]));
    }
    let Some((_, payload)) = program.filter(|(slot, _)| *slot == context) else {
        return Err(format!("{raw} ({} unverified)", program_label(context)));
    };
    let program = program_label(context);
    let (hits, kind): (Vec<usize>, _) = if control.message == crate::Message::Note {
        let pads = pad_controls(payload);
        let hits = (0..16).filter(|k| pads[*k] == Some(control)).collect();
        (hits, "pad")
    } else {
        // ponytail: knob entries hold no channel, so match the CC on any channel; add the channel once its payload byte is verified.
        let hits = (0..8)
            .filter(|k| payload[0x55 + 20 * k] == control.id)
            .collect();
        (hits, "knob")
    };
    match hits[..] {
        [k] if kind == "pad" => Ok(format!(
            "Bank {} Pad {}",
            if k < 8 { 'A' } else { 'B' },
            k % 8 + 1
        )),
        [k] => Ok(format!("Knob {}{side}", k + 1)),
        [] if kind == "knob"
            && let Some(axis) = joystick_axis(payload, control.id) =>
        {
            Ok(format!("Joystick {axis}{side}"))
        }
        [] => Err(format!("{raw} (not on a {kind} in {program})")),
        _ => Err(format!("{raw} (on several {kind}s in {program})")),
    }
}

pub fn control_name(
    control: Control,
    input: Option<Input>,
    context: Context,
    program: Option<&(Context, crate::feedback::Payload)>,
) -> String {
    physical_name(control, input, context, program).unwrap_or_else(|raw| raw)
}

/// A pad note's gesture as a label suffix ("" for a plain press).
pub(crate) fn note_gesture(control: Control) -> &'static str {
    use crate::gamepad::{Press, press_of};
    match (control.direction, press_of(control)) {
        (1, _) => " hard press",
        (_, Some(Press::Hold)) => " hold",
        (_, Some(Press::Double)) => " double-tap",
        _ => "",
    }
}

/// The pad's physical position, with its gesture restored after naming the base note.
/// A saved physical label is usable even when that program is not currently verified.
pub fn pad_display_name(
    control: Control,
    context: Context,
    saved_label: Option<&str>,
    program: Option<&(Context, crate::feedback::Payload)>,
) -> Option<String> {
    if control.message != crate::Message::Note {
        return None;
    }
    let suffix = note_gesture(control);
    let base = Control {
        direction: 0,
        ..control
    };
    if let Ok(label) = physical_name(base, Some(Input::Pad), context, program) {
        return Some(format!("{label}{suffix}"));
    }
    let label = saved_label?
        .trim_end_matches(" hard press")
        .trim_end_matches(" hold")
        .trim_end_matches(" double-tap");
    let number = label
        .strip_prefix("Bank A Pad ")
        .or_else(|| label.strip_prefix("Bank B Pad "))?;
    matches!(number.as_bytes(), [b'1'..=b'8']).then(|| format!("{label}{suffix}"))
}

/// A control's learned name, else its position.
pub(crate) fn learned_or_position(m: &Mapping) -> String {
    m.learned_name(None).unwrap_or_else(|| m.name(None))
}
impl Mapping {
    /// Joysticks keep their observed axis/side label; other controls are named by position.
    pub fn name(&self, program: Option<&(Context, crate::feedback::Payload)>) -> String {
        if matches!(self.input, Input::Joystick { .. } | Input::Pedal) {
            return self.label.clone();
        }
        control_name(self.control, Some(self.input), self.context, program)
    }

    /// The name in a uses list (tickets 306, 309): a pad keeps its hold, double-tap or hard
    /// press; named from the verified program only (no saved label), never guessed.
    pub fn uses_name(&self, program: Option<&(Context, crate::feedback::Payload)>) -> String {
        (self.input == Input::Pad)
            .then(|| pad_display_name(self.control, self.context, None, program))
            .flatten()
            .unwrap_or_else(|| self.name(program))
    }

    /// The learned pad or pedal name, when known.
    pub fn learned_name(
        &self,
        program: Option<&(Context, crate::feedback::Payload)>,
    ) -> Option<String> {
        match self.input {
            Input::Pad => pad_display_name(self.control, self.context, Some(&self.label), program),
            Input::Pedal => Some(self.label.clone()),
            _ => None,
        }
    }

    pub fn new(pad: Control, shortcut: &str, behavior: &str) -> Result<Self> {
        pad.validate()?;
        let behavior = match behavior.trim().to_ascii_lowercase().parse()? {
            Behavior::Trigger => return Err(BEHAVIORS.into()),
            behavior => behavior,
        };
        Ok(Self {
            control: pad,
            input: Input::Pad,
            // v7 ticket 42: an Xbox button starts in the Xbox context (layer 1) so it validates
            // like one; the caller may move it to layer 2. MIDI controls start in context 0.
            context: match pad.message {
                crate::Message::Button => Context::xbox(1, 1),
                crate::Message::Key(_) => Context::Buttons,
                _ => Context::FIRST,
            },
            label: pad.label(),
            action: crate::actions::Action::Shortcut,
            keys: parse_shortcut(shortcut)?,
            behavior,
            feedback: Feedback::default(),
            risky: false,
            status: false,
            saved_at_ms: None,
        })
    }
    pub fn new_action(
        control: Control,
        input: Input,
        action: crate::actions::Action,
    ) -> Result<Self> {
        let mut mapping = Self::new(control, "Shift", "hold")?;
        mapping.input = input;
        // v7.8 ticket 12: an action that must be held (suspend) starts held; a file that says
        // otherwise is refused when it's read (the parsers validate after reading `risky`).
        mapping.risky = action.must_hold();
        mapping.action = action;
        mapping.keys.clear();
        // v7.9 ticket 33: Hold to talk holds Flow's shortcut while the control is held.
        mapping.behavior = mapping.action.behavior();
        mapping.validate()?;
        Ok(mapping)
    }
    pub fn action_label(&self) -> String {
        if self.action == crate::actions::Action::Shortcut {
            self.keys.join("+")
        } else {
            self.action.description()
        }
    }
    pub fn validate(&self) -> Result<()> {
        self.control.validate()?;
        self.action.validate().map_err(at("action"))?;
        // The feedback this mapping sets, where a rule allows none.
        let feedback = self.feedback.field();
        if self.action == crate::actions::Action::Shortcut {
            let wrong = "invalid keyboard shortcut behavior/keys";
            if self.behavior == Behavior::Trigger {
                return Err(at("behavior")(wrong));
            }
            if parse_shortcut(&self.keys.join("+")).map_err(at("keys"))? != self.keys {
                return Err(at("keys")(wrong));
            }
        } else if let Some(field) = (self.behavior != self.action.behavior())
            .then_some("behavior")
            .or((!self.keys.is_empty()).then_some("keys"))
            .or(feedback)
        {
            return Err(at(field)(
                "application/system actions require Trigger, empty keys, and no feedback",
            ));
        }
        // v7.8 tickets 12, 16: suspend and turning the controller off (alone or as a step) fire
        // only after a one-second hold, whatever the file says.
        if self.action.must_hold() && !self.risky {
            return Err(at("risky")(format!(
                "{}: {} must be held for one second (risky)",
                self.control.label(),
                self.action.description()
            )));
        }
        let xbox = self.context.xbox_program().is_some() || self.context == Context::Answer;
        let key = matches!(self.control.message, crate::Message::Key(_));
        // v7.8 ticket 23: the layer button is tuning's, checked with the whole config.
        // v7.9 ticket 19: the Xbox button is mappable.
        let wrong = "invalid mapping context or label";
        if xbox != (self.control.message == crate::Message::Button)
            || key != (self.context == Context::Buttons)
        {
            return Err(at("context")(wrong));
        }
        if self.label.is_empty()
            || self.label.len() > 80
            || self.label.chars().any(char::is_control)
        {
            return Err(at("label")(wrong));
        }
        use crate::Message;
        // v7.9 ticket 272: a CC's hold and double-tap (direction 2, 3) belong to a pedal only.
        let pedal_press =
            crate::gamepad::press_of(self.control).is_some() && self.control.message == Message::Cc;
        // The field that doesn't fit the others.
        let unless = |fits: bool, field| (!fits).then_some(field);
        let tapped = unless(self.behavior != Behavior::Pulse, "behavior");
        let wrong =
            unless(!pedal_press || self.input == Input::Pedal, "direction").or_else(|| match self
                .input
            {
                Input::Pad => {
                    let press = matches!(
                        self.control.message,
                        Message::Note | Message::Button | Message::Key(_)
                    );
                    unless(press, "input").or(tapped)
                }
                Input::Piano => unless(self.control.message == Message::Note, "input").or(tapped),
                Input::Pedal => unless(self.control.message == Message::Cc, "input")
                    .or(unless(
                        self.control.direction == 1 || pedal_press,
                        "direction",
                    ))
                    .or(tapped),
                Input::Knob { step } | Input::RelativeKnob { step } => {
                    let relative = matches!(self.input, Input::RelativeKnob { .. });
                    let steps = 1..=if relative { 8 } else { 127 };
                    let turns = self.behavior == Behavior::Pulse
                        || (self.behavior == Behavior::Trigger
                            && (self.action.audio() || (self.action.dial() && !relative)));
                    let input = self.control.message == Message::Cc && steps.contains(&step);
                    unless(input, "input")
                        .or(unless(turns, "behavior"))
                        .or(feedback)
                }
                Input::Joystick {
                    center,
                    min,
                    max,
                    deadzone,
                    hysteresis,
                } => {
                    let limit = if self.control.message == Message::Bend {
                        16383
                    } else {
                        127
                    };
                    let reach = if self.control.direction > 0 {
                        max.saturating_sub(center)
                    } else {
                        center.saturating_sub(min)
                    };
                    let input = self.control.message != Message::Note
                        && min <= center
                        && center <= max
                        && max <= limit
                        && hysteresis < deadzone
                        && deadzone
                            .checked_add(hysteresis)
                            .is_some_and(|threshold| threshold < reach);
                    unless(self.behavior == Behavior::Hold, "behavior")
                        .or(feedback)
                        .or(unless(input, "input"))
                }
            });
        if matches!(self.action, crate::actions::Action::TellAgent { .. })
            && (!self.input.press()
                || crate::gamepad::press_of(self.control) == Some(crate::gamepad::Press::Double)
                || crate::gamepad::combo_buttons(self.control).is_some())
        {
            return Err(at("action")(
                "Tell an agent requires one continuously held control",
            ));
        }
        if matches!(self.action, crate::actions::Action::Password { .. }) && !self.input.press() {
            return Err(at("action")(
                "a saved password needs a pad, key, pedal or button press",
            ));
        }
        if self.action.dial() && !matches!(self.input, Input::Knob { .. }) {
            return Err(at("action")(
                "choice and value actions need an absolute knob",
            ));
        }
        if self.status && !self.action.observable() {
            return Err(at("status")(
                "status feedback needs an action with observable state",
            ));
        }
        if self.risky && !self.input.press() {
            return Err(at("risky")("only pad and piano presses can be risky"));
        }
        let lit = self.input == Input::Pad && self.context.slot().is_some();
        if let Some(field) = wrong.or(feedback.filter(|_| !lit)) {
            return Err(at(field)(
                "unsupported control/profile/behavior/feedback combination",
            ));
        }
        self.feedback.validate()
    }
}

impl Mapping {
    /// What kind of control this is, as listed: an Xbox control by its kind (v7 ticket 110),
    /// else the MIDI input.
    pub fn input_description(&self) -> String {
        match self.control.message {
            crate::Message::Button => crate::gamepad::kind(self.control.id).into(),
            crate::Message::Key(_) => "key".into(),
            _ => self.input.description(),
        }
    }
}
impl fmt::Display for Mapping {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let device = match self.control.message {
            crate::Message::Button => "Xbox controller".to_string(),
            crate::Message::Key(_) if self.control.channel > crate::button_devices::KEYBOARD => {
                "Your keyboard".to_string()
            }
            crate::Message::Key(_) => "Button device".to_string(),
            _ => format!("USB {DEVICE}"),
        };
        write!(
            f,
            "{} | {} | {device} | {} channel {} id {} direction {} | {} | {} | {} | Feedback: {}",
            program_label(self.context),
            self.label,
            self.control.message.field(),
            self.control.channel,
            self.control.id,
            self.control.direction,
            self.action_label(),
            self.behavior,
            self.input_description(),
            self.feedback
        )
    }
}

pub fn parse_shortcut(shortcut: &str) -> Result<Vec<String>> {
    let mut keys = Vec::new();
    for name in shortcut.split('+') {
        let name = name.trim().to_ascii_lowercase();
        // ponytail: named keys only; extend this subset when another physical key is needed.
        let alias = match name.as_str() {
            "control" | "leftctrl" => "Ctrl",
            "leftshift" => "Shift",
            "leftalt" => "Alt",
            "super" | "win" | "leftmeta" => "Meta",
            "altgr" => "RightAlt",
            "esc" => "Escape",
            "return" => "Enter",
            "del" => "Delete",
            "ins" => "Insert",
            _ => &name,
        };
        let key = if let Some(key) = NAMED_KEYS
            .iter()
            .chain(MOUSE_KEYS.iter().map(|(key, _)| key))
            .find(|key| key.eq_ignore_ascii_case(alias))
        {
            (*key).to_owned()
        } else if (name.len() == 1 && name.as_bytes()[0].is_ascii_alphanumeric())
            || (1..=12).any(|number| name == format!("f{number}"))
        {
            name.to_ascii_uppercase()
        } else {
            return Err(format!(
                "unknown or empty key name: {name:?}; see README.md for supported keys"
            )
            .into());
        };
        crate::keyboard::key_code(&key)?;
        if keys.contains(&key) {
            return Err(format!("duplicate key in shortcut: {key}").into());
        }
        keys.push(key);
    }
    keys.sort_by_key(|key| {
        !matches!(
            key.as_str(),
            "Ctrl"
                | "Shift"
                | "Alt"
                | "Meta"
                | "RightCtrl"
                | "RightShift"
                | "RightAlt"
                | "RightMeta"
        )
    });
    Ok(keys)
}

/// v7.8 ticket 11: Mouse Actions, as keys the keyboard state machine holds and releases like
/// any other (so a held click drags, and every transition lets go); the output sends them to
/// the pointer. Not offered in the shortcut picker.
pub const MOUSE_KEYS: [(&str, &str); 5] = [
    ("MouseLeft", "Left click"),
    ("MouseRight", "Right click"),
    ("MouseMiddle", "Middle click"),
    ("ScrollUp", "Scroll up"),
    ("ScrollDown", "Scroll down"),
];
/// v7.9 ticket 06: the one lookup every hint uses. The controls in `mapped` (one device's
/// program and layer, profile applied) saved as one of `keys` ("Escape", "Ctrl+S"; any
/// case), in order, each once. The mouse stick moves the pointer, so it is never offered.
pub fn controls_saved_as(mapped: &[Mapping], keys: &[&str], mouse: MouseStick) -> Vec<Control> {
    let mut found = Vec::new();
    for m in mapped {
        let sends = m.action == crate::actions::Action::Shortcut
            && keys
                .iter()
                .any(|k| k.eq_ignore_ascii_case(&m.keys.join("+")));
        if sends
            && !(m.context.xbox_program().is_some()
                && crate::gamepad::moves_mouse(m.control, mouse))
            && !found.contains(&m.control)
        {
            found.push(m.control);
        }
    }
    found
}

/// An assignment made in Mouse Actions: its keys are all mouse keys.
pub fn mouse_action(keys: &[String]) -> bool {
    !keys.is_empty() && keys.iter().all(|k| MOUSE_KEYS.iter().any(|(m, _)| m == k))
}

pub fn key_groups() -> Vec<(&'static str, Vec<String>)> {
    vec![
        (
            "Modifiers",
            NAMED_KEYS[..8].iter().map(|s| s.to_string()).collect(),
        ),
        ("Letters", ('A'..='Z').map(|c| c.to_string()).collect()),
        ("Numbers", (0..=9).map(|n| n.to_string()).collect()),
        ("Function keys", (1..=12).map(|n| format!("F{n}")).collect()),
        (
            "Editing",
            NAMED_KEYS[8..15]
                .iter()
                .chain(NAMED_KEYS[23..24].iter())
                .map(|s| s.to_string())
                .collect(),
        ),
        (
            "Navigation",
            NAMED_KEYS[15..23].iter().map(|s| s.to_string()).collect(),
        ),
        (
            "Punctuation",
            NAMED_KEYS[24..].iter().map(|s| s.to_string()).collect(),
        ),
    ]
}

/// v7.9 ticket 12: what Shift+1 … Shift+0 type on a GNOME (xkb) keyboard layout, for the
/// layouts VibeConsole knows; None for any other, so nothing is guessed.
/// ponytail: a fixed table of common layouts; read xkb's symbols files if more are needed.
pub fn shift_symbols(layout: &str) -> Option<[&'static str; 10]> {
    Some(match layout {
        "us" => ["!", "@", "#", "$", "%", "^", "&", "*", "(", ")"],
        "gb" => ["!", "\"", "£", "$", "%", "^", "&", "*", "(", ")"],
        "de" => ["!", "\"", "§", "$", "%", "&", "/", "(", ")", "="],
        "es" => ["!", "\"", "·", "$", "%", "&", "/", "(", ")", "="],
        "it" => ["!", "\"", "£", "$", "%", "&", "/", "(", ")", "="],
        _ => return None,
    })
}
/// v7.9 ticket 12: the keyboard layout in use, from `gsettings get
/// org.gnome.desktop.input-sources sources` (its first xkb source, e.g. `[('xkb', 'us')]`),
/// variant included (`de+nodeadkeys`).
pub fn xkb_layout(output: &str) -> Option<String> {
    let after = output.split("('xkb', '").nth(1)?;
    let layout = after.split('\'').next()?;
    (!layout.is_empty()).then(|| layout.to_owned())
}
/// v7.9 ticket 12: the Shift+number symbols the layout types, as (row, keys) such as
/// ("@ (Shift+2)", "Shift+2"), and what is left out, in words. Keys 1–9 then 0. A layout with
/// a variant (dead keys and the like) or one VibeConsole doesn't know offers none.
pub fn symbol_keys(layout: Option<&str>) -> (Vec<(String, String)>, Option<String>) {
    let digits = ["1", "2", "3", "4", "5", "6", "7", "8", "9", "0"];
    let Some(layout) = layout else {
        return (
            Vec::new(),
            Some("the keyboard layout couldn't be read, so no symbols are offered".into()),
        );
    };
    let Some(symbols) = shift_symbols(layout) else {
        return (
            Vec::new(),
            Some(format!(
                "VibeConsole doesn't know what Shift+number types on the {layout} layout, so no symbols are offered"
            )),
        );
    };
    let rows = symbols
        .iter()
        .zip(digits)
        .map(|(symbol, digit)| {
            (
                format!("{symbol} (Shift+{digit})"),
                format!("Shift+{digit}"),
            )
        })
        .collect();
    let us = shift_symbols("us").expect("us is known");
    let missing = us
        .iter()
        .filter(|s| !symbols.contains(s))
        .copied()
        .collect::<Vec<_>>();
    let note = (!missing.is_empty()).then(|| {
        format!(
            "left out: {} (not Shift+number on the {layout} layout)",
            missing.join(" ")
        )
    });
    (rows, note)
}

/// The folder apps keep their configuration in.
pub(crate) fn config_base() -> Result<PathBuf> {
    let base = match std::env::var_os("XDG_CONFIG_HOME").filter(|value| !value.is_empty()) {
        Some(value) => PathBuf::from(value),
        None => {
            PathBuf::from(std::env::var_os("HOME").ok_or("HOME is unset; set XDG_CONFIG_HOME")?)
                .join(".config")
        }
    };
    if !base.is_absolute() {
        return Err("configuration directory must be absolute (XDG_CONFIG_HOME or HOME)".into());
    }
    Ok(base)
}
/// Where the config is, copying nothing (for `config check`).
#[cfg(not(test))]
pub fn config_file() -> Result<PathBuf> {
    Ok(config_base()?.join("vibeconsole/mappings.tsv"))
}
pub fn config_path() -> Result<PathBuf> {
    #[cfg(test)]
    {
        let root = crate::stand_in().unwrap_or_else(|| {
            std::env::temp_dir().join(format!("vibeconsole-test-config-{}", std::process::id()))
        });
        Ok(root.join("config/vibeconsole/mappings.tsv"))
    }
    #[cfg(not(test))]
    {
        let base = config_base()?;
        let path = config_file()?;
        // Copy a pre-rename KeyAI configuration once; the old file stays as a backup.
        let old = base.join("keyai/mappings.tsv");
        if !path.exists() && old.exists() {
            std::fs::create_dir_all(base.join("vibeconsole"))?;
            std::fs::copy(&old, &path)?;
        }
        Ok(path)
    }
}

/// The dictation app Hold to talk drives. Older configurations default to Wispr Flow.
#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
pub enum Dictation {
    #[default]
    Flow,
    Handy,
    OpenWhispr,
    /// v7.9 ticket 109: its D-Bus `Start` on the press, `Stop` on the release.
    Vocalinux,
}
impl Dictation {
    pub const ALL: [Self; 4] = [Self::Flow, Self::Handy, Self::OpenWhispr, Self::Vocalinux];
    /// The word settings.json saves.
    pub fn word(self) -> &'static str {
        match self {
            Self::Flow => "wispr-flow",
            Self::Handy => "handy",
            Self::OpenWhispr => "openwhispr",
            Self::Vocalinux => "vocalinux",
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Flow => "Wispr Flow",
            Self::Handy => "Handy",
            Self::OpenWhispr => "OpenWhispr",
            Self::Vocalinux => "Vocalinux",
        }
    }
    /// v7.9 ticket 277: the app's D-Bus facts; None: Flow (held keys) or Handy (its CLI).
    pub fn bus(self) -> Option<crate::actions::BusApp> {
        match self {
            Self::Flow | Self::Handy => None,
            Self::OpenWhispr => Some(crate::actions::OPENWHISPR),
            Self::Vocalinux => Some(crate::actions::VOCALINUX),
        }
    }
    /// wispr-flow ticket 11: whether VibeConsole can start and repair this app. With another
    /// app selected, Wispr Flow is left alone.
    pub fn repairable(self) -> bool {
        self == Self::Flow
    }
}

/// What [`Config::stale_after_minutes`] may be: up to a day.
pub const STALE_MINUTES: std::ops::RangeInclusive<u16> = 1..=1440;
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Config {
    pub mappings: Vec<Mapping>,
    pub agents: Vec<Agent>,
    pub idle: Settings,
    pub program_idle: std::collections::BTreeMap<u8, Settings>,
    pub start_flow: bool,
    /// v9 ticket 13 (settings.json v10): minutes after which an agent's last report counts
    /// only while its host confirms the agent is there ([`STALE_MINUTES`]).
    pub stale_after_minutes: u16,
    /// v7.9 ticket 33 (settings.json v3): Wispr Flow's push-to-talk shortcut, recorded by the
    /// user (VibeConsole can't read Flow's). Empty: none recorded; Hold to talk refuses.
    pub flow_shortcut: Vec<String>,
    /// v9 ticket 06 (settings.json v13): the other dictation apps' own, each recorded by the
    /// user; Hold to talk then holds it instead of asking the app itself ([`Config::talk_shortcut`]).
    pub app_shortcuts: std::collections::BTreeMap<Dictation, Vec<String>>,
    /// v7.9 ticket 36 (settings.json v4): the app (desktop ID) the user shows tmux agents in:
    /// answer mode's A is a tap while it's focused with a tmux client attached. None: unknown.
    pub tmux_app: Option<String>,
    /// v7.9 ticket 106 (settings.json v5): the app Hold to talk drives; older files: Wispr Flow.
    pub dictation: Dictation,
    /// Default working directory for agents (Settings); `${NAME}` allowed.
    pub agent_dir: Option<String>,
    /// Startup variables: exported into every tmux session and command VibeConsole starts.
    pub env: Vec<(String, String)>,
    /// User variables: expanded as `${NAME}` in command and agent directories, and exported
    /// (with the startup variables) into commands, whose shell expands them.
    pub vars: Vec<(String, String)>,
    /// Status lights on the controller follow agent status (ticket 14); default On.
    pub status_lights: bool,
    /// v9 ticket 17 (agents.json v5): the projects agents, prompts, programs and lights name.
    pub projects: Vec<crate::projects::Project>,
    /// v9 ticket 17 (mappings.json v26): the project each Akai and Xbox program belongs to.
    pub program_projects: crate::projects::Programs,
    /// v9 ticket 17 (mappings.json v26): the project a saved prompt was written for, by prompt.
    pub prompt_projects: std::collections::BTreeMap<String, String>,
    /// Ticket 16: sessions VibeConsole did not start light by project folder (the innermost
    /// wins); others use this when `light_other_on`.
    pub light_other: i8,
    pub light_other_on: bool,
    /// Ticket 17: what each busy state shows on the tempo and octave lights.
    pub light_patterns: crate::status::Patterns,
    /// v7: gamepad stick/trigger tuning, mouse speed and rumble (config v16).
    pub tuning: Tuning,
    /// v7 ticket 86 (config v20): each device's status-light switch and patterns.
    pub device_lights: crate::status::DevicePatterns,
    /// v7: other MIDI devices by device name; the n-th uses `Context::midi(n)`.
    pub midi_devices: Vec<String>,
    pub button_devices: Vec<crate::button_devices::Identity>,
    /// v7.9 ticket 32: each MIDI device's hard-press level (velocity 1–127), by "Akai" or a
    /// `midi_devices` name; a device not listed uses `crate::HARD_LEVEL`.
    pub hard_levels: Vec<(String, u8)>,
    /// The MIDI device the session uses: None is the Akai.
    pub midi_active: Option<String>,
    pub xbox_startup_program: u8,
    /// v7 ticket 115 (config v24): the Xbox programs' names; empty means "Program N".
    pub xbox_names: [String; XBOX_PROGRAMS as usize],
    /// v7.9 ticket 10 (devices.json v6): the stick each Xbox program moves the pointer with.
    /// Older files give every program the old global value; a new config starts with none.
    pub xbox_mouse: [MouseStick; XBOX_PROGRAMS as usize],
    /// v7 ticket 12: per-app overrides; an app with no profile uses Default.
    pub profiles: Vec<Profile>,
    /// v7 ticket 13: a pinned profile (or Default) that ignores focus changes.
    pub lock: Option<Lock>,
    /// v7 ticket 24: favourite mappings and profiles (`favourite_key`), listed first.
    pub favourites: Vec<String>,
    /// v7.9 ticket 15 (mappings.json v14): prompts sent once, then moved to Done.
    pub single_use: Vec<String>,
    /// v9 ticket 205: after how many saves it was loaded; never written.
    pub loaded: crate::config::Loaded,
    /// v9 ticket 26 (mappings.json v24): the user's prompt categories in their order, each
    /// with its prompts by name; a prompt in none is in Saved prompts.
    pub prompt_categories: Vec<(String, Vec<String>)>,
    /// v7 ticket 116 (config v25): prompt sequences saved by name, each its steps.
    pub sequences: Vec<(String, Vec<crate::actions::Action>)>,
    /// v7.9 ticket 13 (mappings.json v8): step sequences saved by name, used as a step.
    pub step_sequences: Vec<(String, Vec<crate::actions::Step>)>,
    /// v7.7 ticket 149 (config v33): the screen's theme and views, and what the AI tab asks.
    pub look: Look,
    /// v7.8 ticket 25 (devices.json v5): named speaker, mic and card-mode combos.
    pub sound_combos: Vec<crate::sound::Combo>,
    /// v9 ticket 01 (settings.json v9): saved passwords, by name with the apps each may be
    /// typed into. The passwords themselves are in the system's password store, or varlock's.
    pub passwords: Vec<crate::passwords::SavedPassword>,
    /// v9 ticket 27 (settings.json v11): the folder whose `.env` files varlock reads, for saved
    /// passwords and for `${VARLOCK:NAME}` in prompts.
    pub varlock_dir: Option<String>,
    /// v9 ticket 24: a tmux agent that is started, or gone to, shows in a terminal; ticket 185: so
    /// does a Rex agent that is started.
    pub tmux_popup: bool,
}
/// The 14 themes (v7.7 spec, Themes); the first is the default.
pub const THEMES: [&str; 14] = [
    "Tokyo Night",
    "Terminal colours",
    "Tokyo Night Storm",
    "Catppuccin Mocha",
    "Catppuccin Macchiato",
    "Catppuccin Latte",
    "Gruvbox Dark",
    "Gruvbox Light",
    "Nord",
    "Dracula",
    "One Dark",
    "Kanagawa Wave",
    "Everforest Dark",
    "Ayu Mirage",
];
/// v7.7 ticket 149: the `look` line of config v33.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Look {
    /// One of [`THEMES`].
    pub theme: String,
    /// The Live Agents pane shows cards instead of the table.
    pub agent_cards: bool,
    /// The user said yes to sending usage counts to the default agent (ticket 146).
    pub share_usage: bool,
    /// "What moved in 7.7" was shown; false after loading a v32 or older file.
    pub seen_moved: bool,
    /// v7.9 ticket 315 (settings.json v8): the start after the update that made a hold of a
    /// tap-only Xbox button lock has passed; false after loading a v7 or older file.
    pub seen_xbox_lock: bool,
    pub default_agent: AgentKind,
    /// v7.7 ticket 175: the model Ollama runs when it is the default agent (saved as
    /// `default-agent Ollama <model>`); empty for every other agent.
    pub agent_model: String,
    /// v7.8 ticket 47: how Install agents installs (agents.json v2; older files: Auto).
    pub agent_installer: Installer,
    /// v7.9 ticket 44 (settings.json v2): the spoken feedback switched on, saved as their
    /// words; empty (all off) by default and in older files.
    pub spoken: Vec<crate::status::Spoken>,
    /// Why a saved value was replaced by its default while loading; never saved.
    pub notice: Option<String>,
}
impl Default for Look {
    /// v7.7 ticket 196: the shipped `settings.json`.
    fn default() -> Self {
        crate::config::shipped().look.clone()
    }
}
impl Look {
    /// Add a reason a saved value was replaced to those already shown.
    pub(crate) fn add_notice(&mut self, notice: String) {
        self.notice = Some(match self.notice.take() {
            Some(before) => format!("{before}; {notice}"),
            None => notice,
        });
    }
    /// The default agent as the screen names it: "Claude Code", or "Ollama llama3.2".
    pub fn agent_label(&self) -> String {
        if self.agent_model.is_empty() {
            self.default_agent.to_string()
        } else {
            format!("{} {}", self.default_agent, self.agent_model)
        }
    }
}
/// v7.7 ticket 175: an Ollama model name (`llama3.2`, `qwen2.5-coder:7b`): one word of
/// letters, digits, `.`, `_`, `:`, `/` and `-`, never an option.
pub fn valid_model(model: &str) -> bool {
    !model.is_empty()
        && model.len() <= 64
        && !model.starts_with('-')
        && model
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._:/-".contains(&b))
}
/// v7.7 ticket 175: each agent the AI tab can ask and 3 Agents › Install agents installs,
/// in the order the screens list them; the first is the default. One enum holds each
/// agent's name, binary, one-shot command and install recipes, so they can't drift apart.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AgentKind {
    #[default]
    ClaudeCode,
    Codex,
    OpenCode,
    Pi,
    OhMyPi,
    Ollama,
    GeminiCli,
    QwenCode,
    CopilotCli,
}
impl AgentKind {
    pub const ALL: [AgentKind; 9] = [
        AgentKind::ClaudeCode,
        AgentKind::Codex,
        AgentKind::OpenCode,
        AgentKind::Pi,
        AgentKind::OhMyPi,
        AgentKind::Ollama,
        AgentKind::GeminiCli,
        AgentKind::QwenCode,
        AgentKind::CopilotCli,
    ];
    /// The name the screens and the config use (`default-agent Claude Code`).
    pub fn name(self) -> &'static str {
        match self {
            AgentKind::ClaudeCode => "Claude Code",
            AgentKind::Codex => "Codex",
            AgentKind::OpenCode => "OpenCode",
            AgentKind::Pi => "Pi",
            AgentKind::OhMyPi => "Oh My Pi",
            AgentKind::Ollama => "Ollama",
            AgentKind::GeminiCli => "Gemini CLI",
            AgentKind::QwenCode => "Qwen Code",
            AgentKind::CopilotCli => "GitHub Copilot CLI",
        }
    }
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.name() == name)
    }
    /// The program looked up on PATH and run.
    pub fn binary(self) -> &'static str {
        match self {
            AgentKind::ClaudeCode => "claude",
            AgentKind::Codex => "codex",
            AgentKind::OpenCode => "opencode",
            AgentKind::Pi => "pi",
            AgentKind::OhMyPi => "omp",
            AgentKind::Ollama => "ollama",
            AgentKind::GeminiCli => "gemini",
            AgentKind::QwenCode => "qwen",
            AgentKind::CopilotCli => "copilot",
        }
    }
    /// The arguments of its one-shot command before the request (None: not checked, so it
    /// can't be the default). Ollama's model goes after `run`.
    pub fn one_shot_args(self) -> Option<&'static [&'static str]> {
        match self {
            AgentKind::ClaudeCode
            | AgentKind::GeminiCli
            | AgentKind::QwenCode
            | AgentKind::CopilotCli => Some(&["-p"]),
            AgentKind::Codex => Some(&["exec"]),
            // v9 ticket 25: Pi asks before nothing, so an Ask gets its read-only mode
            // (`pi --help`, 1.11.0; MCP tools aren't in the list and stay without --no-mcp).
            AgentKind::Pi => Some(&["--tools", "read,grep,find,ls", "--no-mcp", "-p"]),
            AgentKind::OpenCode | AgentKind::Ollama => Some(&["run"]),
            AgentKind::OhMyPi => None,
        }
    }
}
/// v7.8 ticket 47: how 3 Agents › Install agents installs an agent: Auto (curl, then bunx,
/// then npm: the first with a reviewed recipe whose tool is here) or one method.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Installer {
    #[default]
    Auto,
    Curl,
    /// Bun's global install (`bun install -g`): bunx alone only runs a package from Bun's
    /// cache, so it would leave nothing on PATH (https://bun.com/docs/pm/bunx).
    Bunx,
    Npm,
    Pnpm,
}
impl Installer {
    pub const ALL: [Installer; 5] = [
        Installer::Auto,
        Installer::Curl,
        Installer::Bunx,
        Installer::Npm,
        Installer::Pnpm,
    ];
    /// Auto's order (pnpm is chosen by hand only).
    pub const AUTO: [Installer; 3] = [Installer::Curl, Installer::Bunx, Installer::Npm];
    pub fn word(self) -> &'static str {
        match self {
            Installer::Auto => "auto",
            Installer::Curl => "curl",
            Installer::Bunx => "bunx",
            Installer::Npm => "npm",
            Installer::Pnpm => "pnpm",
        }
    }
    pub fn parse(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|i| i.word() == word)
    }
    /// The program it needs on PATH (bunx comes with Bun).
    pub fn tool(self) -> Option<&'static str> {
        match self {
            Installer::Auto => None,
            Installer::Curl => Some("curl"),
            Installer::Bunx => Some("bun"),
            Installer::Npm => Some("npm"),
            Installer::Pnpm => Some("pnpm"),
        }
    }
}
impl AgentKind {
    /// v7.8 ticket 47: each agent's reviewed install commands, as [curl, bunx (Bun's global install), npm, pnpm]; None where the agent's own docs give
    /// none. Constants run in a visible terminal, never typed or taken from a reply. Checked on
    /// 26 Nov 2026 against code.claude.com/docs/en/setup, github.com/openai/codex,
    /// opencode.ai/docs, github.com/can1357/oh-my-pi, ollama.com (v7.7), github.com/google-gemini/
    /// gemini-cli, qwenlm.github.io/qwen-code-docs/en/users/quickstart and docs.github.com's
    /// install-copilot-cli.
    fn recipes(self) -> [Option<&'static str>; 4] {
        match self {
            AgentKind::ClaudeCode => [
                Some("curl -fsSL https://claude.ai/install.sh | bash"),
                None,
                Some("npm install -g @anthropic-ai/claude-code"),
                None,
            ],
            AgentKind::Codex => [
                Some("curl -fsSL https://chatgpt.com/codex/install.sh | sh"),
                None,
                Some("npm install -g @openai/codex"),
                None,
            ],
            AgentKind::OpenCode => [
                Some("curl -fsSL https://opencode.ai/v2/install | bash"),
                Some("bun install -g --trust @opencode/cli"),
                Some("npm install -g @opencode/cli"),
                Some("pnpm add -g --allow-build=@opencode/cli @opencode/cli"),
            ],
            // v9 ticket 25: docs.pi.dev/latest (quickstart), 25 Dec 2026.
            AgentKind::Pi => [
                Some("curl -fsSL https://pi.dev/install.sh | sh"),
                None,
                Some("npm install -g --ignore-scripts @earendil-works/pi-coding-agent"),
                None,
            ],
            AgentKind::OhMyPi => [
                Some("curl -fsSL https://omp.sh/install | sh"),
                Some("bun install -g @oh-my-pi/pi-coding-agent"),
                None,
                None,
            ],
            AgentKind::Ollama => [
                Some("curl -fsSL https://ollama.com/install.sh | sh"),
                None,
                None,
                None,
            ],
            AgentKind::GeminiCli => [None, None, Some("npm install -g @google/gemini-cli"), None],
            AgentKind::QwenCode => [
                Some(
                    "curl -fsSL https://qwen-code-assets.oss-cn-hangzhou.aliyuncs.com/installation/install-qwen-standalone.sh | bash",
                ),
                None,
                Some("npm install -g @qwen-code/qwen-code@latest"),
                None,
            ],
            AgentKind::CopilotCli => [
                Some("curl -fsSL https://gh.io/copilot-install | bash"),
                None,
                Some("npm install -g @github/copilot"),
                None,
            ],
        }
    }
    /// Its reviewed command for `method` (never Auto's).
    pub fn recipe(self, method: Installer) -> Option<&'static str> {
        let column = match method {
            Installer::Auto => return None,
            Installer::Curl => 0,
            Installer::Bunx => 1,
            Installer::Npm => 2,
            Installer::Pnpm => 3,
        };
        self.recipes()[column]
    }
    /// v7.7 ticket 175: the agent after this one (in [`AgentKind::ALL`]'s order, wrapping)
    /// that is installed and has a one-shot command; this one when there is none.
    pub fn next_default(self, installed: impl Fn(&str) -> bool) -> Self {
        let at = Self::ALL.iter().position(|k| *k == self).unwrap_or(0);
        (1..=Self::ALL.len())
            .map(|i| Self::ALL[(at + i) % Self::ALL.len()])
            .find(|k| k.one_shot_args().is_some() && installed(k.binary()))
            .unwrap_or(self)
    }
}
impl std::fmt::Display for AgentKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}
/// v7.8 ticket 47: the method and command that install `agent` with `choice`;
/// `missing(method)` says why a method's tool can't be used here (None: it can). A manual
/// choice is never swapped for another: when it can't install, the reason comes back.
pub fn pick_installer(
    choice: Installer,
    agent: AgentKind,
    missing: impl Fn(Installer) -> Option<String>,
) -> std::result::Result<(Installer, &'static str), String> {
    let name = agent.name();
    let one = |method: Installer| match agent.recipe(method) {
        None => Err(format!("{name} has no reviewed {} install", method.word())),
        Some(command) => match missing(method) {
            Some(why) => Err(why),
            None => Ok((method, command)),
        },
    };
    if choice != Installer::Auto {
        return one(choice);
    }
    let mut why = Vec::new();
    for method in Installer::AUTO {
        match one(method) {
            Ok(found) => return Ok(found),
            Err(reason) => why.push(reason),
        }
    }
    Err(format!("no installer can be used: {}", why.join("; ")))
}
/// v7.7 ticket 175: the default agent's one-shot command for `request`: the binary, its
/// fixed arguments (and Ollama's model), then the request as one argument.
pub fn one_shot(look: &Look, request: &str) -> Result<Vec<String>> {
    let agent = look.default_agent;
    let args = agent.one_shot_args().ok_or_else(|| {
        format!(
            "{} has no checked one-shot command; pick another default agent in 3 Agents",
            look.default_agent
        )
    })?;
    let mut argv = vec![agent.binary().to_owned()];
    argv.extend(args.iter().map(|a| a.to_string()));
    if !look.agent_model.is_empty() {
        argv.push(look.agent_model.clone());
    }
    argv.push(request.to_owned());
    Ok(argv)
}
/// v9 ticket 98: the one-shot command of an agent seen to take its request on standard input
/// (Claude Code 2.1.356, Codex 0.179.0); None: only as an argument, which every user of the PC
/// can read in the process list while it runs.
pub fn one_shot_piped(look: &Look) -> Option<Vec<String>> {
    let piped = [AgentKind::ClaudeCode, AgentKind::Codex].contains(&look.default_agent);
    let mut argv = piped.then(|| one_shot(look, "").ok()).flatten()?;
    argv.pop();
    Some(argv)
}
/// v9 ticket 179: every program called `name` on `path_var`, in its order: files that can be
/// run, in absolute folders. The one lookup, for doctor, the pages and the actions; nothing
/// found is run. PATH stays the system's own text: a folder that isn't UTF-8 is one like the
/// others.
pub fn programs_on_path(
    path_var: &(impl AsRef<OsStr> + ?Sized),
    name: &str,
) -> impl Iterator<Item = PathBuf> {
    std::env::split_paths(path_var)
        .filter(|dir| dir.is_absolute())
        .map(move |dir| dir.join(name))
        .filter(|path| crate::system::files::is_program(path))
}
/// The one that starts.
pub fn executable_path(path_var: &(impl AsRef<OsStr> + ?Sized), name: &str) -> Option<PathBuf> {
    programs_on_path(path_var, name).next()
}
pub fn executable_on_path(path_var: &(impl AsRef<OsStr> + ?Sized), name: &str) -> bool {
    executable_path(path_var, name).is_some()
}
/// This process's PATH.
pub fn path_var() -> OsString {
    std::env::var_os("PATH").unwrap_or_default()
}
/// A mapping's favourite key: its context and control, which stay the same when its
/// action is edited.
pub fn favourite_key(mapping: &Mapping) -> String {
    let c = mapping.control;
    format!(
        "{}:{}:{}:{}:{}",
        mapping.context.number(),
        c.message.field(),
        c.channel,
        c.id,
        c.direction
    )
}
pub fn profile_favourite_key(name: &str) -> String {
    format!("profile:{name}")
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Lock {
    Default,
    Profile(String),
}
/// An app profile (v7 ticket 12): while one of its apps is focused, its mappings replace
/// the Default ones for the same controls; every other control keeps its Default meaning.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Profile {
    pub name: String,
    /// Desktop IDs, e.g. `firefox.desktop`: identifiers, never commands.
    pub apps: Vec<String>,
    /// Overrides only: pads and Xbox buttons, no feedback.
    pub mappings: Vec<Mapping>,
}
/// Every mapping, Default's and the profiles', with its place in the config.
fn placed(config: &Config) -> impl Iterator<Item = (String, &Mapping)> {
    let own = (config.mappings.iter().enumerate()).map(|(i, m)| (format!("mappings[{i}]"), m));
    own.chain(
        (config.profiles.iter().enumerate()).flat_map(|(p, profile)| {
            (profile.mappings.iter().enumerate())
                .map(move |(i, m)| (format!("profiles[{p}].mappings[{i}]"), m))
        }),
    )
}
/// Entry `i` of a saved list has a simple name, and no earlier entry has it.
fn named_once<T>(list: &[(String, T)], i: usize, what: impl Fn() -> String) -> Result<()> {
    let name = &list[i].0;
    let field = format!("[{i}].name");
    if !simple_name(name) {
        return Err(at(field)(what()));
    }
    match list[..i].iter().position(|(n, _)| n == name) {
        Some(first) => Err(clash(format!("[{first}].name"), field, what())),
        None => Ok(()),
    }
}
/// v7 ticket 116: saved sequence names are simple names (they can't leave anything), unique,
/// and each holds valid prompt steps.
pub(crate) fn validate_sequences(
    sequences: &[(String, Vec<crate::actions::Action>)],
) -> Result<()> {
    if sequences.len() > 256 {
        return Err("too many saved sequences (256 at most)".into());
    }
    for (i, (name, steps)) in sequences.iter().enumerate() {
        named_once(sequences, i, || {
            format!("saved sequence {name:?}: a unique name of letters, digits, - and _")
        })?;
        (crate::actions::Action::PromptSequence(steps.clone()).validate())
            .map_err(at(format!("[{i}].sequence")))?;
    }
    Ok(())
}
/// v7.9 ticket 13: the saved step sequences: unique simple names, valid steps; every
/// `run:` step (in the library, any mapping or profile) names a saved step sequence and every
/// `next-prompt:` step a saved prompt sequence; none contains itself, directly or through
/// others (the cycle is named).
pub(crate) fn step_sequences_fit(config: &Config) -> Result<()> {
    use crate::actions::{Action, Step};
    let library = &config.step_sequences;
    for (i, (name, steps)) in library.iter().enumerate() {
        named_once(library, i, || {
            format!("saved step sequence {name:?}: a unique name of letters, digits, - and _")
        })
        .map_err(at("step_sequences"))?;
        let field = format!("step_sequences[{i}].steps");
        if steps.is_empty() {
            return Err(at(field)(format!(
                "saved step sequence {name}: it has no steps"
            )));
        }
        (Action::Sequence(steps.clone()).validate()).map_err(at(field))?;
    }
    let mapped = placed(config).filter_map(|(place, m)| match &m.action {
        Action::Sequence(steps) | Action::PressSequence(steps) => {
            Some((format!("{place}.action"), m.control.label(), steps))
        }
        _ => None,
    });
    let owners = (library.iter().enumerate())
        .map(|(i, (name, steps))| {
            let place = format!("step_sequences[{i}].steps");
            (place, format!("saved step sequence {name}"), steps)
        })
        .chain(mapped);
    for (place, owner, steps) in owners {
        for step in steps {
            match step {
                Step::Run(n) if !library.iter().any(|(l, _)| l == n) => {
                    return Err(at(place)(format!(
                        "{owner} runs saved step sequence {n}, which doesn't exist"
                    )));
                }
                Step::NextPrompt(n) if saved_sequence(config, n).is_none() => {
                    return Err(at(place)(format!(
                        "{owner} sends the next prompt of {n}, which doesn't exist"
                    )));
                }
                _ => {}
            }
        }
    }
    // Depth-first along `run:` steps; the path so far names the cycle.
    fn walk<'a>(
        name: &'a str,
        library: &'a [(String, Vec<crate::actions::Step>)],
        path: &mut Vec<&'a str>,
    ) -> Result<()> {
        if let Some(start) = path.iter().position(|n| *n == name) {
            let mut cycle = path[start..].to_vec();
            cycle.push(name);
            let what = format!(
                "saved step sequences can't contain themselves: {}",
                cycle.join(" → ")
            );
            let i = library.iter().position(|(n, _)| n == name);
            let i = i.unwrap_or_default();
            return Err(at(format!("step_sequences[{i}].steps"))(what));
        }
        path.push(name);
        let steps = library.iter().find(|(n, _)| n == name).map(|(_, s)| s);
        for step in steps.into_iter().flatten() {
            if let crate::actions::Step::Run(next) = step {
                walk(next, library, path)?;
            }
        }
        path.pop();
        Ok(())
    }
    for (name, _) in library {
        walk(name, library, &mut Vec::new())?;
    }
    // v7.9 ticket 78: a control that runs a saved sequence holding a held step is held too.
    let (places, unheld): (Vec<_>, Vec<_>) = (placed(config).filter(|(_, m)| !m.risky))
        .filter_map(|(place, m)| {
            let name = held_run(library, &m.action)?;
            let what = format!("{} runs saved step sequence {name}", m.control.label());
            Some((format!("{place}.risky"), what))
        })
        .unzip();
    if let Some(place) = places.into_iter().next() {
        return Err(at(place)(format!(
            "{}: it holds a step that must be held for one second, so these must be held too (risky)",
            unheld.join("; ")
        )));
    }
    Ok(())
}
/// v7.9 ticket 78: the first saved step sequence `action` runs (through `run:` steps, at any
/// depth) that holds a step that must be held for one second (`Action::must_hold`); such an
/// action must be held too. Cycles are refused elsewhere; a name met twice is not walked again.
pub fn held_run<'a>(
    library: &[(String, Vec<crate::actions::Step>)],
    action: &'a crate::actions::Action,
) -> Option<&'a str> {
    use crate::actions::{Action, Step};
    fn holds<'l>(
        library: &'l [(String, Vec<Step>)],
        name: &'l str,
        seen: &mut Vec<&'l str>,
    ) -> bool {
        if seen.contains(&name) {
            return false;
        }
        seen.push(name);
        let steps = library.iter().find(|(n, _)| n == name).map(|(_, s)| s);
        steps.into_iter().flatten().any(|step| match step {
            Step::Do(action) => action.holds_sequence(),
            Step::Run(next) => holds(library, next, seen),
            _ => false,
        })
    }
    let (Action::Sequence(steps) | Action::PressSequence(steps)) = action else {
        return None;
    };
    steps.iter().find_map(|step| match step {
        Step::Run(name) if holds(library, name, &mut Vec::new()) => Some(name.as_str()),
        _ => None,
    })
}
/// v7 ticket 116: a saved sequence's steps by name.
pub fn saved_sequence<'a>(config: &'a Config, name: &str) -> Option<&'a [crate::actions::Action]> {
    config
        .sequences
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, steps)| steps.as_slice())
}
/// v7.9 ticket 08: saved sequences whose every step `names` matches: clearing those steps
/// leaves them empty, so they go too, with the controls that use them.
fn emptied_by(config: &Config, names: &dyn Fn(&crate::actions::Action) -> bool) -> Vec<String> {
    (config.sequences.iter())
        .filter(|(_, steps)| steps.iter().all(names))
        .map(|(name, _)| name.clone())
        .collect()
}
/// v7.9 ticket 08 (ticket 09 reuses it): every assignment that names what `names` matches (a
/// prompt, a sound combo): Default mappings in every program, app profiles' overrides and
/// saved sequences' steps, including the controls of a sequence that would be left empty.
/// v7.9 ticket 55: `program` is the verified program (as Configure uses it), so Akai pads are
/// named by their own name; `None` keeps the honest "unverified" label.
pub fn uses_of(
    config: &Config,
    program: Option<&(Context, crate::feedback::Payload)>,
    names: &dyn Fn(&crate::actions::Action) -> bool,
) -> Vec<String> {
    uses_and_steps_of(config, program, names, &|_| false)
}
/// [`uses_of`], and the steps `also` matches: what [`clear_uses_and_steps`] clears together.
pub(crate) fn uses_and_steps_of(
    config: &Config,
    program: Option<&(Context, crate::feedback::Payload)>,
    names: &dyn Fn(&crate::actions::Action) -> bool,
    also: &dyn Fn(&crate::actions::Step) -> bool,
) -> Vec<String> {
    let emptied = emptied_by(config, names);
    let gone = |a: &crate::actions::Action| {
        names(a) || matches!(a, crate::actions::Action::SavedSequence(n) if emptied.contains(n))
    };
    let named = |m: &Mapping| m.uses_name(program);
    let label = |m: &Mapping| format!("{} {}", program_label(m.context), named(m));
    let mut uses = (config.mappings.iter())
        .filter(|m| gone(&m.action))
        .map(label)
        .collect::<Vec<_>>();
    // v7.9 ticket 68: next-prompt: steps of an emptied prompt sequence go too (dry run);
    // ticket 129: and steps that do what goes, in saved step sequences.
    let mut rest = config.clone();
    rest.mappings.retain(|m| !gone(&m.action));
    (rest.profiles.iter_mut()).for_each(|p| p.mappings.retain(|m| !gone(&m.action)));
    // A dry run fails only where clear_uses' own save would; that names the stage.
    let next_gone = drop_steps(
        &mut rest,
        &|s| also(s) || step_goes(s, &gone, &emptied),
        named,
    )
    .unwrap_or_default();
    for profile in &config.profiles {
        uses.extend(
            (profile.mappings.iter())
                .filter(|m| gone(&m.action))
                .map(|m| format!("profile {}: {}", profile.name, label(m))),
        );
    }
    for (name, steps) in &config.sequences {
        uses.extend(
            (steps.iter().enumerate())
                .filter(|(_, step)| names(step))
                .map(|(i, _)| format!("sequence {name} step {}", i + 1)),
        );
    }
    uses.extend(next_gone);
    uses
}
/// v7.9 ticket 08: clears every use `uses_of` lists; the controls stay, unassigned. A built-in
/// Xbox default is silenced (saved as no action) so it doesn't come back in their place.
pub fn clear_uses(
    config: &mut Config,
    names: &dyn Fn(&crate::actions::Action) -> bool,
) -> Result<()> {
    clear_uses_and_steps(config, names, &|_| false)
}
pub(crate) fn clear_uses_and_steps(
    config: &mut Config,
    names: &dyn Fn(&crate::actions::Action) -> bool,
    also: &dyn Fn(&crate::actions::Step) -> bool,
) -> Result<()> {
    use crate::actions::Action;
    let emptied = emptied_by(config, names);
    let gone =
        |a: &Action| names(a) || matches!(a, Action::SavedSequence(n) if emptied.contains(n));
    clear_controls(config, &gone)?;
    for (_, steps) in &mut config.sequences {
        steps.retain(|step| !names(step));
    }
    config.sequences.retain(|(_, steps)| !steps.is_empty());
    // v7.9 ticket 68: and the next-prompt: steps of an emptied prompt sequence; ticket 129:
    // and steps that do what goes.
    drop_steps(config, &|s| also(s) || step_goes(s, &gone, &emptied), |m| {
        m.name(None)
    })?;
    Ok(())
}
/// A step that sends the next prompt of an emptied prompt sequence, or does what goes.
fn step_goes(
    step: &crate::actions::Step,
    gone: &dyn Fn(&crate::actions::Action) -> bool,
    emptied: &[String],
) -> bool {
    use crate::actions::Step;
    matches!(step, Step::NextPrompt(n) if emptied.contains(n))
        || matches!(step, Step::Do(action) if gone(action))
}
/// The controls whose action `gone` matches are cleared: removed, except a built-in Xbox
/// default, which is silenced (saved as no action) so it doesn't come back in their place.
fn clear_controls(
    config: &mut Config,
    gone: &dyn Fn(&crate::actions::Action) -> bool,
) -> Result<()> {
    let defaults = crate::gamepad::default_layout();
    for m in config.mappings.iter_mut().filter(|m| gone(&m.action)) {
        if m.context
            .xbox_program()
            .is_some_and(|(_, layer)| layer == 1)
            && defaults.iter().any(|d| d.control == m.control)
        {
            let context = m.context;
            *m = Mapping::new_action(m.control, Input::Pad, crate::actions::Action::Nothing)?;
            m.context = context;
        }
    }
    config.mappings.retain(|m| !gone(&m.action));
    for profile in &mut config.profiles {
        profile.mappings.retain(|m| !gone(&m.action));
    }
    Ok(())
}
/// v7.9 ticket 68: every step list by owner: saved step sequences, then Default and app
/// profile controls whose action is a sequence of steps.
fn step_lists(
    config: &mut Config,
    name_control: impl Fn(&Mapping) -> String,
) -> Vec<(String, &mut Vec<crate::actions::Step>)> {
    use crate::actions::Action;
    let label = |m: &Mapping| format!("{} {}", program_label(m.context), name_control(m));
    let mut lists = Vec::new();
    for (name, steps) in &mut config.step_sequences {
        lists.push((format!("step sequence {name}"), steps));
    }
    for m in &mut config.mappings {
        let owner = label(m);
        if let Action::Sequence(steps) | Action::PressSequence(steps) = &mut m.action {
            lists.push((owner, steps));
        }
    }
    for profile in &mut config.profiles {
        for m in &mut profile.mappings {
            let owner = format!("profile {}: {}", profile.name, label(m));
            if let Action::Sequence(steps) | Action::PressSequence(steps) = &mut m.action {
                lists.push((owner, steps));
            }
        }
    }
    lists
}
/// v7.9 ticket 68: where saved step sequence `name` is run (one entry per owner).
pub fn step_sequence_users(
    config: &Config,
    name: &str,
    program: Option<&(Context, crate::feedback::Payload)>,
) -> Vec<String> {
    let runs = |s: &crate::actions::Step| matches!(s, crate::actions::Step::Run(n) if n == name);
    let name_control = |m: &Mapping| m.learned_name(program).unwrap_or_else(|| m.name(None));
    (step_lists(&mut config.clone(), name_control).into_iter())
        .filter(|(_, steps)| steps.iter().any(runs))
        .map(|(owner, _)| owner)
        .collect()
}
/// v7.9 ticket 68: removes every step `drop` matches, wherever steps are kept. A saved step
/// sequence left with no steps goes too, with the run: steps that run it (and so on); a
/// control left with no steps is cleared (`clear_controls`). Returns what changed, by owner.
pub fn drop_steps(
    config: &mut Config,
    drop: &dyn Fn(&crate::actions::Step) -> bool,
    name_control: impl Fn(&Mapping) -> String,
) -> Result<Vec<String>> {
    use crate::actions::{Action, Step};
    let mut emptied: Vec<String> = Vec::new();
    loop {
        let hit = |s: &Step| drop(s) || matches!(s, Step::Run(n) if emptied.contains(n));
        let more = (config.step_sequences.iter())
            .filter(|(n, steps)| !emptied.contains(n) && steps.iter().all(hit))
            .map(|(n, _)| n.clone())
            .collect::<Vec<_>>();
        if more.is_empty() {
            break;
        }
        emptied.extend(more);
    }
    let hit = |s: &Step| drop(s) || matches!(s, Step::Run(n) if emptied.contains(n));
    let mut changed = (emptied.iter())
        .map(|n| format!("step sequence {n} (left with no steps, deleted)"))
        .collect::<Vec<_>>();
    config.step_sequences.retain(|(n, _)| !emptied.contains(n));
    for (owner, steps) in step_lists(config, name_control) {
        let at = (steps.iter().enumerate())
            .filter(|(_, s)| hit(s))
            .map(|(i, _)| (i + 1).to_string())
            .collect::<Vec<_>>();
        if at.is_empty() {
            continue;
        }
        steps.retain(|s| !hit(s));
        let cleared = if steps.is_empty() {
            " (left with no steps, cleared)"
        } else {
            ""
        };
        changed.push(format!("{owner} step {}{cleared}", at.join(", ")));
    }
    let empty =
        |a: &Action| matches!(a, Action::Sequence(s) | Action::PressSequence(s) if s.is_empty());
    clear_controls(config, &empty)?;
    Ok(changed)
}
/// v7.9 ticket 68: saved step sequence `old` is called `new`, and every run: step follows.
pub fn rename_step_sequence(config: &mut Config, old: &str, new: &str) -> Result<()> {
    if !simple_name(new) || config.step_sequences.iter().any(|(n, _)| n == new) {
        return Err(format!("validation: {new:?} is taken or not letters, digits, - and _").into());
    }
    let at = (config.step_sequences.iter().position(|(n, _)| n == old))
        .ok_or_else(|| format!("file I/O: saved step sequence {old} is gone; nothing changed"))?;
    config.step_sequences[at].0 = new.to_owned();
    for (_, steps) in step_lists(config, |m| m.name(None)) {
        for step in steps.iter_mut() {
            if matches!(step, crate::actions::Step::Run(n) if n == old) {
                *step = crate::actions::Step::Run(new.to_owned());
            }
        }
    }
    Ok(())
}
/// v7.9 ticket 128: every next-prompt: step naming saved prompt sequence `old` names `new`, and
/// so does its star.
pub fn rename_sequence_steps_and_star(config: &mut Config, old: &str, new: &str) {
    for (_, steps) in step_lists(config, |m| m.name(None)) {
        for step in steps.iter_mut() {
            if matches!(step, crate::actions::Step::NextPrompt(n) if n == old) {
                *step = crate::actions::Step::NextPrompt(new.to_owned());
            }
        }
    }
    let star = |name: &str| format!("action:prompt-sequence:Saved: {name}");
    config.rename_star(&star(old), &star(new));
}
impl Config {
    /// v9 ticket 10: saved prompt `from` is called `to` wherever the config names it: every
    /// control (Default and profiles), saved prompt and step sequences, the prompts used once,
    /// its category and its star. The file is [`crate::config::rename_prompt`]'s. A mark left
    /// by a prompt that was once called `to` goes, so this one doesn't take it over.
    pub fn rename_prompt(&mut self, from: &str, to: &str) {
        self.single_use.retain(|name| name != to);
        for (_, prompts) in &mut self.prompt_categories {
            prompts.retain(|name| name != to);
        }
        if from != to {
            self.prompt_projects.remove(to);
        }
        if let Some(project) = self.prompt_projects.remove(from) {
            self.prompt_projects.insert(to.into(), project);
        }
        for name in (self.actions_mut()).flat_map(|a| a.prompt_files_mut()) {
            if name == from {
                *name = to.to_owned();
            }
        }
        let listed = (self.prompt_categories.iter_mut()).flat_map(|(_, prompts)| prompts);
        for name in self.single_use.iter_mut().chain(listed) {
            if name == from {
                *name = to.to_owned();
            }
        }
        let star = |name: &str| format!("action:prompt:{name}");
        self.favourites.retain(|key| *key != star(to));
        self.rename_star(&star(from), &star(to));
    }
    /// Star `from` becomes `to`, in its place. A `to` left by something removed goes: two alike
    /// can't be saved.
    pub fn rename_star(&mut self, from: &str, to: &str) {
        if from != to && self.favourites.iter().any(|key| key == from) {
            self.favourites.retain(|key| key != to);
            for key in self.favourites.iter_mut().filter(|key| *key == from) {
                *key = to.into();
            }
        }
    }
}
impl Config {
    /// v9 ticket 105: agent `from` is called `to` wherever the config names it: its prompts, knobs,
    /// jumps, steps, the lights that follow it and its star. Presets keep their text.
    pub fn rename_agent(&mut self, from: &str, to: &str) {
        self.rename_agent_but_jumps(from, to);
        self.rename_jumps(from, to);
    }
    pub(crate) fn rename_agent_but_jumps(&mut self, from: &str, to: &str) {
        use crate::actions::{Action, Step};
        let own_steps = |steps: &mut Vec<Step>| {
            for step in steps {
                if let Step::Agent(name) = step
                    && name == from
                {
                    *name = to.into();
                }
            }
        };
        let herdr = (self.agents.iter()).any(|a| a.name == from && a.host.backend().named);
        if herdr {
            let star = |name: &str| format!("action:herdr:{name}");
            self.rename_star(&star(from), &star(to));
        }
        for agent in self.agents.iter_mut().filter(|a| a.name == from) {
            agent.name = to.into();
        }
        let follows = self.device_lights.follows.iter_mut().flatten();
        for name in follows.filter(|name| *name == from) {
            *name = to.into();
        }
        for action in self.actions_mut() {
            action.each_mut(&mut |action| match action {
                Action::HerdrFocus(name) if herdr && name == from => *name = to.into(),
                Action::Sequence(steps) | Action::PressSequence(steps) => own_steps(steps),
                action => {
                    if let Some(name) = action.own_agent_mut().filter(|name| *name == from) {
                        *name = to.into();
                    }
                }
            });
        }
        for (_, steps) in &mut self.step_sequences {
            own_steps(steps);
        }
    }
    /// v7.9 ticket 15: the mark, category (v9 ticket 26), project and every use of prompts `used`
    /// go; the controls that sent them are cleared.
    pub fn forget_prompts(&mut self, used: &[&str]) -> Result<()> {
        self.single_use.retain(|n| !used.contains(&&**n));
        for (_, prompts) in &mut self.prompt_categories {
            prompts.retain(|p| !used.contains(&&**p));
        }
        self.prompt_projects.retain(|p, _| !used.contains(&&**p));
        clear_uses(self, &|a| a.prompt_files().iter().any(|f| used.contains(f)))
    }
    /// Whatever goes to tmux window `from` goes to `to`: every control and step, and its star.
    pub fn rename_window(&mut self, from: &str, to: &str) {
        use crate::actions::Action;
        let star = |window: &str| format!("action:tmux:{window}");
        self.rename_star(&star(from), &star(to));
        for action in self.actions_mut() {
            action.each_mut(&mut |action| match action {
                Action::TmuxJump(window) if window == from => *window = to.into(),
                _ => {}
            });
        }
    }
    /// v9 ticket 105: every control and saved sequence that names an agent there isn't, and which.
    pub fn missing_agents(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let mut look = |owner: &dyn Fn() -> String, action: &crate::actions::Action| {
            let named = action.agents().into_iter().map(str::to_owned);
            for name in named.chain(action.rex_jumps()).chain(action.orca_jumps()) {
                let one = (owner(), name);
                if !self.agents.iter().any(|a| a.name == one.1) && !out.contains(&one) {
                    out.push(one);
                }
            }
        };
        let label =
            |m: &Mapping| format!("{} {}", program_label(m.context), learned_or_position(m));
        for m in &self.mappings {
            look(&|| label(m), &m.action);
        }
        for profile in &self.profiles {
            for m in &profile.mappings {
                look(
                    &|| format!("profile {}: {}", profile.name, label(m)),
                    &m.action,
                );
            }
        }
        for (name, steps) in &self.sequences {
            let steps = crate::actions::Action::PromptSequence(steps.clone());
            look(&|| format!("sequence {name}"), &steps);
        }
        for (name, steps) in &self.step_sequences {
            let steps = crate::actions::Action::Sequence(steps.clone());
            look(&|| format!("step sequence {name}"), &steps);
        }
        out
    }
    /// Every saved prompt the config names: in an action, a single-use mark, a category or a
    /// project.
    pub fn prompts_named(&self) -> BTreeSet<String> {
        let mut config = self.clone();
        let mut names = (config.actions_mut())
            .flat_map(|a| a.prompt_files().into_iter().map(str::to_owned))
            .collect::<BTreeSet<_>>();
        let listed = self
            .prompt_categories
            .iter()
            .flat_map(|(_, prompts)| prompts);
        names.extend(self.single_use.iter().chain(listed).cloned());
        names.extend(self.prompt_projects.keys().cloned());
        names
    }
    /// Every action the config holds: the controls' (Default and profiles), the saved prompt
    /// sequences' and the saved step sequences'.
    pub(crate) fn actions_mut(&mut self) -> impl Iterator<Item = &mut crate::actions::Action> {
        use crate::actions::Step;
        let profiled = self.profiles.iter_mut().flat_map(|p| &mut p.mappings);
        let mapped = (self.mappings.iter_mut().chain(profiled)).map(|m| &mut m.action);
        let saved = self.sequences.iter_mut().flat_map(|(_, steps)| steps);
        let stepped = (self.step_sequences.iter_mut())
            .flat_map(|(_, steps)| steps)
            .filter_map(|step| match step {
                Step::Do(action) => Some(action),
                _ => None,
            });
        mapped.chain(saved).chain(stepped)
    }
}
/// Every step that does `from` does `to`, wherever steps are kept. True when there was one.
pub fn replace_step_actions(
    config: &mut Config,
    from: &crate::actions::Action,
    to: &crate::actions::Action,
) -> bool {
    let mut replaced = false;
    for (_, steps) in step_lists(config, |m| m.name(None)) {
        for step in steps.iter_mut() {
            if matches!(step, crate::actions::Step::Do(action) if action == from) {
                *step = crate::actions::Step::Do(to.clone());
                replaced = true;
            }
        }
    }
    replaced
}
/// v7 ticket 115: an Xbox program name is one printable line of at most 32 characters, with
/// no tab, and not a lone `-` (which means "no name").
pub(crate) fn validate_xbox_names(names: &[String]) -> Result<()> {
    if let Some(i) = names
        .iter()
        .position(|n| n.chars().count() > 32 || n == "-" || n.chars().any(char::is_control))
    {
        let what = "an Xbox program name is up to 32 printable characters";
        return Err(at(format!("[{i}]"))(what));
    }
    Ok(())
}
impl Config {
    /// v7.9 ticket 10: Xbox tuning as Xbox `program` (1–8) uses it: its own mouse stick.
    pub fn tuning_in(&self, program: u8) -> Tuning {
        let mut tuning = self.tuning.clone();
        tuning.mouse = self.xbox_mouse[usize::from(program.clamp(1, XBOX_PROGRAMS) - 1)];
        tuning
    }
}
/// Xbox tuning as the Xbox program at `index` uses it, with its own mouse stick. The shared
/// tuning is checked before, so what is refused here is that stick.
pub(crate) fn validate_tuning_in(tuning: Tuning, index: usize) -> Result<Tuning> {
    let mouse = tuning.mouse;
    tuning.validate().map_err(|e| match mouse.side() {
        Some(side) => clash(
            format!("xbox_mouse[{index}]"),
            format!("tuning.sticks[{side}]"),
            e,
        ),
        None => at("tuning")(e),
    })
}
/// The name an Xbox program shows: its own, else "Program N".
pub fn xbox_program_name(config: &Config, program: u8) -> String {
    let name = &config.xbox_names[usize::from(program.clamp(1, XBOX_PROGRAMS) - 1)];
    if name.is_empty() {
        format!("Program {program}")
    } else {
        name.clone()
    }
}
/// A profile name: one printable line, 1–32 characters.
pub fn valid_profile_name(name: &str) -> bool {
    !name.trim().is_empty()
        && !name.trim().eq_ignore_ascii_case("default")
        && name.chars().count() <= 32
        && name != "-"
        && !name.chars().any(char::is_control)
}
/// A desktop ID (`firefox.desktop`, `com.t3tools.T3Code.desktop`): letters, digits, `.`,
/// `-` and `_` only, so it can never be a path or a command.
pub fn valid_app_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !id.starts_with(['.', '-'])
        && !id.contains("..")
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}
pub(crate) fn validate_profiles(profiles: &[Profile]) -> Result<()> {
    if profiles.len() > 32 {
        return Err("too many app profiles (32 at most)".into());
    }
    let mut apps = HashMap::new();
    for (i, profile) in profiles.iter().enumerate() {
        let name = &profile.name;
        let field = format!("[{i}].name");
        if !valid_profile_name(name) {
            return Err(at(field)(format!("invalid profile name {name:?}")));
        }
        if let Some(first) = profiles[..i].iter().position(|p| p.name == *name) {
            let what = format!("profile {name} exists twice");
            return Err(clash(format!("[{first}].name"), field, what));
        }
        if profile.mappings.len() > 512 {
            let what = format!("profile {name}: too many overrides");
            return Err(at(format!("[{i}].mappings"))(what));
        }
        for (a, app) in profile.apps.iter().enumerate() {
            let field = format!("[{i}].apps[{a}]");
            if !valid_app_id(app) {
                let what = format!("invalid app ID {app:?} in profile {name}");
                return Err(at(field)(what));
            }
            if let Some(first) = apps.insert(app.as_str(), field.clone()) {
                return Err(clash(first, field, format!("{app} is in two profiles")));
            }
        }
        for (m, mapping) in profile.mappings.iter().enumerate() {
            let place = format!("[{i}].mappings[{m}]");
            mapping.validate().map_err(at(place.as_str()))?;
            let feedback = mapping.feedback.field();
            if let Some(field) = (mapping.input != Input::Pad)
                .then_some("input")
                .or(feedback)
            {
                return Err(at(format!("{place}.{field}"))(format!(
                    "profile {name}: overrides are pads and Xbox buttons without feedback"
                )));
            }
            let same = |o: &Mapping| (o.context, o.control) == (mapping.context, mapping.control);
            if let Some(first) = profile.mappings[..m].iter().position(same) {
                let first = format!("[{i}].mappings[{first}]");
                let what = format!("profile {name}: a control is set twice");
                return Err(clash(first, place, what));
            }
        }
    }
    Ok(())
}
/// v7 ticket 141: a device a profile can be made for, with every control it has by the
/// name the user sees, and the program (context) its overrides belong to.
pub struct ProfileDevice {
    pub name: &'static str,
    pub context: Context,
    pub controls: Vec<(Control, String)>,
}
impl ProfileDevice {
    /// v7.7 ticket 266: whether an override in `context` is on this device: the Akai's
    /// program, or any Xbox program and layer for the Xbox controller.
    pub fn holds(&self, context: Context) -> bool {
        self.context == context
            || (self.context.xbox_program().is_some() && context.xbox_program().is_some())
    }
}
pub const AKAI_NAME: &str = "Akai MPK mini 3";
pub const XBOX_NAME: &str = "Xbox controller";
/// The devices a profile can be asked for: the Akai's pads of the program in use (all 16 of
/// the verified program, else the pads this setup already maps, else the standard ones), and
/// the Xbox buttons that aren't VibeConsole's own.
pub fn profile_devices(
    config: &Config,
    context: Context,
    program: Option<&(Context, crate::feedback::Payload)>,
) -> Vec<ProfileDevice> {
    let akai = match program.filter(|(slot, _)| *slot == context) {
        Some((_, payload)) => pad_controls(payload)
            .into_iter()
            .flatten()
            .map(|c| (c, control_name(c, Some(Input::Pad), context, program)))
            .collect(),
        None => {
            // No verified program: the names this setup saved when each pad was learned,
            // else the standard pads.
            let mut mapped = config
                .mappings
                .iter()
                .filter(|m| {
                    m.context == context
                        && m.input == Input::Pad
                        && m.control.message == crate::Message::Note
                })
                .map(|m| (m.control, m.label.clone()))
                .collect::<Vec<_>>();
            mapped.sort();
            mapped.dedup_by_key(|(c, _)| *c);
            if mapped.is_empty() {
                mapped = (36..52)
                    .filter_map(|n| Control::from_note(10, n))
                    .map(|c| (c, c.label()))
                    .collect();
            }
            mapped
        }
    };
    // v7.7 ticket 266: the buttons, then the stick directions; v7.9 ticket 18: Share.
    let xbox = (0..crate::gamepad::STICK_BASE + 8)
        .chain([crate::gamepad::SHARE])
        .map(Control::button)
        .filter(|c| !crate::gamepad::is_reserved(*c, &config.tuning.layers))
        .map(|c| (c, c.label()))
        .collect();
    vec![
        ProfileDevice {
            name: AKAI_NAME,
            context,
            controls: akai,
        },
        ProfileDevice {
            name: XBOX_NAME,
            context: Context::xbox(1, 1),
            controls: xbox,
        },
    ]
}
fn override_line(device: &ProfileDevice, control: Control, name: &str) -> Result<String> {
    let mut mapping = Mapping::new(control, "Ctrl+T", "hold")?;
    mapping.context = device.context;
    mapping.label = name.to_owned();
    exchange::mapping_line(&mapping)
}
/// The request sent to Claude for a profile: the format by example, then for each chosen
/// device every control by its name with a ready override line (v7 ticket 141), so
/// Claude copies a line and changes only the keys.
/// v7.7 ticket 147: an AI reply may hold no terminal command (`command:`, also inside a
/// sequence) and no risky action (one that needs a one-second hold, or quits an app); the
/// refusal names the control. The user can still add these by hand in /configure.
pub fn refuse_risky(mappings: &[Mapping]) -> Result<()> {
    for m in mappings {
        let encoded = m.action.encode();
        let what = if encoded.contains("command:") {
            "a terminal command"
        } else if m.risky || matches!(m.action.family(), "app-quit" | "app-toggle-quit") {
            "a risky action"
        } else {
            continue;
        };
        let name = if m.label.is_empty() {
            m.name(None)
        } else {
            m.label.clone()
        };
        return Err(format!(
            "refused: {name} would run {what}; Claude never writes those (add them yourself in /configure)"
        )
        .into());
    }
    Ok(())
}
pub fn profile_request(app: &str, wish: &str, devices: &[ProfileDevice]) -> Result<String> {
    let (names, lines, controls) = request_parts(app, devices, |_, _| String::new())?;
    Ok(format!(
        "Write one VibeConsole app profile for the app `{app}`, for the {names}. {wish}\n\n\
         Reply with only the profile file, in exactly this tab-separated format (the first line is the header, then one profile line whose last field is the number of override lines, then the override lines, each with exactly the same 16 fields as this example):\n\n{lines}\n\
         Rules: a profile name of 1-32 characters (not Default); overrides only for the controls listed below, behaviour hold or toggle, keyboard shortcuts as Key+Key names in the keys field (the 9th field), the action field always the word `shortcut` as in the example, no feedback. {NO_RISKY} To give the same function on more than one device, write one override line per device. Copy a control's line below as it is and change only the keys (and behaviour if needed); never invent a control. The controls:\n{controls}"
    ))
}
const NO_RISKY: &str = "Terminal commands (`command:`) and risky actions are not available to you: VibeConsole refuses a reply that has one.";
/// The parts every mappings request shares: the devices' names, the format by example, and
/// each control by name with a ready line (plus `note`, e.g. what it does now).
fn request_parts(
    app: &str,
    devices: &[ProfileDevice],
    note: impl Fn(&ProfileDevice, Control) -> String,
) -> Result<(String, String, String)> {
    let first = devices
        .iter()
        .find_map(|d| d.controls.first().map(|(c, n)| (d, *c, n)))
        .ok_or("no device or control to make a profile for")?;
    let names = devices
        .iter()
        .map(|d| d.name)
        .collect::<Vec<_>>()
        .join(" and ");
    let mut lines = format!("{}\nprofile\tExample\t{app}\t1\n", exchange::PROFILE_HEADER);
    lines += &override_line(first.0, first.1, first.2)?;
    let mut controls = String::new();
    for device in devices {
        controls += &format!("\n{}:\n", device.name);
        for (control, name) in &device.controls {
            controls += &format!(
                "- {name}{}: {}",
                note(device, *control),
                override_line(device, *control, name)?
            );
        }
    }
    Ok((names, lines, controls))
}
/// v7.7 ticket 168: the Default mapping on a device's control, if any.
/// v7.7 ticket 268: the built-in Xbox defaults (Program 1, layer 1) the setup hasn't
/// changed or silenced.
pub fn builtin_defaults(config: &Config) -> Vec<Mapping> {
    crate::gamepad::default_layout()
        .into_iter()
        .filter(|d| default_on(config, d.context, d.control).is_none())
        .collect()
}
/// v7.7 ticket 268: what a Default control does now: its saved mapping, else its built-in
/// Xbox default.
pub fn doing_now(config: &Config, context: Context, control: Control) -> Option<Mapping> {
    default_on(config, context, control).cloned().or_else(|| {
        builtin_defaults(config)
            .into_iter()
            .find(|d| d.context == context && d.control == control)
    })
}
pub fn default_on(config: &Config, context: Context, control: Control) -> Option<&Mapping> {
    config
        .mappings
        .iter()
        .find(|m| m.context == context && m.control == control)
}
/// v7.7 ticket 168: Ask for mappings: fill the picked devices' empty Default controls; a
/// control in use says what it does now, and is replaced only when the wish asks for it.
pub fn mappings_request(wish: &str, devices: &[ProfileDevice], config: &Config) -> Result<String> {
    let (names, lines, controls) =
        request_parts("-", devices, |d, c| match doing_now(config, d.context, c) {
            Some(m) => format!(" (now: {})", m.action_label()),
            None => " (empty)".into(),
        })?;
    Ok(format!(
        "Suggest VibeConsole Default mappings for the {names}. {wish}\n\n\
         Fill the controls marked (empty). Change a control that is in use only when the wish above asks for it; the user confirms each replacement.\n\n\
         Reply with the mappings in exactly this tab-separated format (the header, one profile line whose last field is the number of lines, then the lines, each with exactly the same 16 fields as this example; keep the profile name and the app field -):\n\n{lines}\n\
         Rules: only the controls listed below, behaviour hold or toggle, keyboard shortcuts as Key+Key names in the keys field (the 9th field), the action field always the word `shortcut`, no feedback. {NO_RISKY} Copy a control's line as it is and change only the keys (and behaviour if needed); never invent a control. The controls:\n{controls}"
    ))
}
/// The action that goes to `agent`; None: its host has none for a button.
pub(crate) fn agent_jump(config: &Config, agent: &Agent) -> Result<Option<crate::actions::Action>> {
    Ok(Some(match agent.host {
        Host::Orca => crate::actions::Action::OrcaJump {
            // v9 ticket 102: by name, so two agents in one folder have a jump each.
            agent: if agent.session.is_some() {
                format!("@{}", agent.name)
            } else {
                agent.launch.clone()
            },
            folder: config.agent_directory(agent)?.unwrap_or_else(|| "/".into()),
            pane: None,
        },
        // v9 ticket 104: its chat.
        Host::OrcaBot => crate::actions::Action::OrcaJump {
            agent: format!("@{}", agent.name),
            folder: "/".into(),
            pane: None,
        },
        Host::Herdr => crate::actions::Action::HerdrFocus(agent.name.clone()),
        // v7.7 ticket 182
        Host::Tmux => crate::actions::Action::TmuxJump(agent.window.clone()),
        host if crate::rex::is(host) => crate::actions::Action::RexAttach(agent.name.clone()),
        // v7.9 ticket 141: no pad jump; Live › Go to opens Codex's terminal (ticket 143).
        // v9 ticket 21: nor to T3 Code; Go to opens it.
        _ => return Ok(None),
    }))
}
/// v7.7 ticket 168: Ask to map agents: jump buttons for the agents (Orca `orca-jump`, herdr
/// `herdr-focus`), a needs-me button, and an octave light per agent.
pub fn map_agents_request(
    wish: &str,
    devices: &[ProfileDevice],
    config: &Config,
) -> Result<String> {
    let (names, lines, controls) =
        request_parts("-", devices, |d, c| match doing_now(config, d.context, c) {
            Some(m) => format!(" (now: {})", m.action_label()),
            None => " (empty)".into(),
        })?;
    let needs_me = crate::actions::Action::OrcaKeys(orca_needs_me_steps()).encode();
    let mut actions = format!("- needs-me (Orca's agent waiting on you): {needs_me}\n");
    for agent in &config.agents {
        let Some(action) = agent_jump(config, agent)? else {
            continue;
        };
        actions += &format!("- jump to {}: {}\n", agent.name, action.encode());
    }
    let agents = config
        .agents
        .iter()
        .map(|a| {
            format!(
                "- {} ({}, octave light {})\n",
                a.name,
                a.host.text(),
                a.octave
            )
        })
        .collect::<String>();
    Ok(format!(
        "Map the VibeConsole agents to the {names}. {wish}\n\n\
         The agents:\n{agents}\n\
         First, one line per agent for its octave light, `agent-octave<TAB><name><TAB><octave>` with octave -4..-1 or 1..4, each agent a different one. Then the mappings in exactly this tab-separated format (the header, one profile line whose last field is the number of lines, then the lines with the same 16 fields; keep the profile name and the app field -):\n\n{lines}\n\
         Rules: the action field (the 14th) is one of these, as written:\n{actions}\
         Every agent with a jump line here gets one, whatever its host. Prefer empty controls; the user confirms each replacement. Behaviour hold, keys -, no feedback. {NO_RISKY} Copy a control's line and change only the action; never invent a control. The controls:\n{controls}"
    ))
}
/// v7.7 ticket 168: the Default mappings in an AI reply (the profile format; its name and
/// apps are not used), checked in full like an import, against the devices' controls, and
/// never a command or a risky action.
pub fn mappings_from_reply(
    reply: &str,
    config: &Config,
    devices: &[ProfileDevice],
) -> Result<Vec<Mapping>> {
    let reply = reply
        .lines()
        .filter(|l| !l.starts_with("agent-octave\t"))
        .collect::<Vec<_>>()
        .join("\n");
    let text = exchange::profile_text_from_reply(&reply)
        .ok_or("the reply has no mappings in VibeConsole's format")?;
    let mut bare = config.clone();
    bare.profiles.clear();
    let mut profile = exchange::import_profile(&text, &bare)?;
    check_profile_controls(&mut profile, devices)?;
    refuse_risky(&profile.mappings)?;
    Ok(profile.mappings)
}
/// v7.7 ticket 168: Map agents may only jump to the agents there are, or press needs-me; the
/// octave lines name an agent there is. Returns each agent's new octave.
pub fn check_agent_mappings(
    reply: &str,
    mappings: &[Mapping],
    config: &Config,
) -> Result<Vec<(String, i8)>> {
    for m in mappings {
        let known = match &m.action {
            crate::actions::Action::OrcaKeys(steps) => *steps == orca_needs_me_steps(),
            crate::actions::Action::OrcaJump { agent, folder, .. } => {
                config.agents.iter().any(|a| {
                    let named = agent.strip_prefix('@') == Some(&a.name);
                    a.host.backend().bots && named
                        || a.host.backend().workspaces
                            && (named
                                || &a.launch == agent
                                    && config.agent_directory(a).ok().flatten().as_ref()
                                        == Some(folder))
                })
            }
            crate::actions::Action::HerdrFocus(name) => config
                .agents
                .iter()
                .any(|a| a.host.backend().named && &a.name == name),
            crate::actions::Action::RexAttach(name) => {
                (config.agents.iter()).any(|a| crate::rex::is(a.host) && &a.name == name)
            }
            crate::actions::Action::TmuxJump(window) => config
                .agents
                .iter()
                .any(|a| a.host.backend().windows && &a.window == window),
            _ => false,
        };
        if !known {
            return Err(format!(
                "{}: {} isn't a jump to one of your agents or needs-me",
                m.label,
                m.action_label()
            )
            .into());
        }
    }
    let mut octaves = Vec::new();
    for line in reply.lines().filter(|l| l.starts_with("agent-octave\t")) {
        let ["agent-octave", name, octave] = line.trim_end().split('\t').collect::<Vec<_>>()[..]
        else {
            return Err("invalid agent-octave line".into());
        };
        if !config.agents.iter().any(|a| a.name == name) {
            return Err(format!("agent-octave: no agent named {name:?}").into());
        }
        octaves.push((
            name.to_owned(),
            crate::status::valid_octave(octave.parse()?)?,
        ));
    }
    Ok(octaves)
}
/// v7.7 ticket 169: an action family's file name (`families/<name>.family`, a profile file
/// whose overrides sit on placeholder pads), kept inside its folder.
pub fn family_file_name(name: &str) -> String {
    safe_file_name(name, "family")
}
/// v7.7 ticket 169: the skills in a skills folder (`<dir>/<skill>/SKILL.md`): each name and
/// the first line of its `description:`, cut to 200 characters; 100 at most, sorted.
pub fn skills_in(dir: &Path) -> Vec<(String, String)> {
    let mut skills = every_skill_in(dir);
    skills.truncate(100);
    skills
}
/// [`skills_in`] with no limit (v9 ticket 98).
pub fn every_skill_in(dir: &Path) -> Vec<(String, String)> {
    let mut skills = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let text = fs::read_to_string(e.path().join("SKILL.md")).ok()?;
            let name = e.file_name().to_string_lossy().into_owned();
            let description = text
                .lines()
                .find_map(|l| l.strip_prefix("description:"))
                .unwrap_or_default()
                .trim()
                .trim_matches('"')
                .chars()
                .filter(|c| !c.is_control())
                .take(200)
                .collect();
            simple_name(&name).then_some((name, description))
        })
        .collect::<Vec<_>>();
    skills.sort();
    skills
}
/// v7.7 ticket 169: the questions in an AI reply: lines starting `Q:`, three at most, each
/// one printable line of up to 200 characters.
pub fn questions_from_reply(reply: &str) -> Vec<String> {
    reply
        .lines()
        .filter_map(|l| l.trim().strip_prefix("Q:"))
        .map(|q| {
            q.trim()
                .chars()
                .filter(|c| !c.is_control())
                .take(200)
                .collect::<String>()
        })
        .filter(|q| !q.is_empty())
        .take(3)
        .collect()
}
/// v7.7 ticket 169: a sequence an AI reply proposes: `sequence<TAB><name>`, then up to 16
/// `step<TAB><prompt>` (a saved prompt, or one this reply makes) and `new<TAB><prompt><TAB>
/// <text>` lines (a new prompt of one line). Names are simple names (they can't leave the
/// prompts folder); a new prompt never replaces a saved one. Returns the name, the steps in
/// order and the new prompts.
pub fn sequence_from_reply(
    reply: &str,
    saved: &[String],
) -> Result<(String, Vec<String>, Vec<(String, String)>)> {
    let (mut name, mut steps, mut new) = (None, Vec::new(), Vec::<(String, String)>::new());
    for line in reply.lines().map(str::trim_end) {
        match line.split('\t').collect::<Vec<_>>()[..] {
            ["sequence", n] => name = Some(n.to_owned()),
            ["step", prompt] => steps.push(prompt.to_owned()),
            ["new", prompt, text] => {
                if !simple_name(prompt) || saved.iter().any(|s| s == prompt) {
                    return Err(format!(
                        "new prompt {prompt:?}: a new simple name (letters, digits, -, _ and .)"
                    )
                    .into());
                }
                if text.trim().is_empty() || text.len() > 2000 || text.chars().any(char::is_control)
                {
                    return Err(
                        format!("new prompt {prompt}: one line of up to 2000 characters").into(),
                    );
                }
                new.push((prompt.to_owned(), text.trim().to_owned()));
            }
            _ => {}
        }
    }
    let name = name.ok_or("the reply names no sequence")?;
    if !simple_name(&name) {
        return Err(format!("sequence name {name:?}: letters, digits, - and _").into());
    }
    if steps.is_empty() || steps.len() > 16 {
        return Err("a sequence has 1–16 steps".into());
    }
    for step in &steps {
        if !saved.contains(step) && !new.iter().any(|(n, _)| n == step) {
            return Err(format!("step {step:?} is neither a saved prompt nor a new one").into());
        }
    }
    Ok((name, steps, new))
}
/// v7.7 ticket 171: one AI recommendation: what to change and why, each one printable line,
/// and the change itself, a profile file of exactly one override (app `-`: a Default
/// mapping; else an app profile). It is still checked in full when reviewed.
#[derive(Clone, Debug, PartialEq)]
pub struct Recommendation {
    pub what: String,
    pub why: String,
    pub text: String,
}
/// v7.7 ticket 171: the recommendations in a reply: each `recommendation<TAB><what><TAB>
/// <why>` line followed by its profile file; one without a one-override file is dropped;
/// ten at most.
pub fn recommendations_from_reply(reply: &str) -> Vec<Recommendation> {
    let clean = |t: &str| {
        t.trim()
            .chars()
            .filter(|c| !c.is_control())
            .take(200)
            .collect::<String>()
    };
    let mut found = Vec::new();
    let mut parts = reply.split("recommendation\t").skip(1);
    for part in parts.by_ref() {
        let (head, body) = part.split_once('\n').unwrap_or((part, ""));
        let Some((what, why)) = head.split_once('\t') else {
            continue;
        };
        let Some(text) = exchange::profile_text_from_reply(body) else {
            continue;
        };
        let one = text
            .lines()
            .nth(1)
            .is_some_and(|l| l.split('\t').nth(3) == Some("1"));
        if one && !clean(what).is_empty() {
            found.push(Recommendation {
                what: clean(what),
                why: clean(why),
                text,
            });
        }
    }
    found.truncate(10);
    found
}
/// v7.7 ticket 171: the Default mappings as a recommendations request may hold them: each
/// control by name with its keys, or only the kind of action (never prompt text, commands,
/// folders or app paths).
pub fn mappings_summary(config: &Config) -> String {
    // v7.7 ticket 268: the built-in Xbox defaults not changed by the user go too, marked.
    let defaults = builtin_defaults(config);
    config
        .mappings
        .iter()
        .chain(&defaults)
        .map(|m| {
            let what = if m.action == crate::actions::Action::Shortcut {
                m.keys.join("+")
            } else {
                m.action.family().to_owned()
            };
            let name = if m.label.is_empty() {
                m.name(None)
            } else {
                m.label.clone()
            };
            // v7.7 ticket 267: an Xbox program with the user's name for it.
            let program = match m.context.xbox_program() {
                Some((p, _)) if xbox_program_name(config, p) != format!("Program {p}") => {
                    format!(
                        "{} · {}",
                        program_label(m.context),
                        xbox_program_name(config, p)
                    )
                }
                _ => program_label(m.context),
            };
            let builtin = if defaults.iter().any(|d| std::ptr::eq(d, m)) {
                " (built-in default)"
            } else {
                ""
            };
            format!("- {program} {name}: {what}{builtin}\n")
        })
        .collect()
}
/// v7.7 ticket 267: the programs every ask is told about: the Akai's by the names read from
/// it, each Xbox program by the user's name with its context numbers (layer 1, and layer 2
/// with LB held), and which program of each is in use.
pub fn programs_summary(
    config: &Config,
    akai_names: &[String],
    akai_context: Context,
    xbox_program: u8,
) -> String {
    let akai_name = |context: Context| {
        let name = context
            .slot()
            .and_then(|slot| akai_names.get(usize::from(slot)));
        name.cloned().unwrap_or_else(|| program_label(context))
    };
    let xbox_name = |program: u8| match xbox_program_name(config, program) {
        name if name == format!("Program {program}") => name,
        name => format!("Program {program} · {name}"),
    };
    let mut text = format!(
        "Programs (a mapping line's first field is its context):\n{AKAI_NAME} (in use: {}):\n",
        akai_name(akai_context)
    );
    for context in 0..akai_names.len().min(8) as u8 {
        text += &format!(
            "- context {context}: {}\n",
            akai_name(Context::akai(context))
        );
    }
    text += &format!("{XBOX_NAME} (in use: {}):\n", xbox_name(xbox_program));
    for program in 1..=XBOX_PROGRAMS {
        // v7.9 ticket 11: each layer that has a layer button, with the button to hold.
        let layers = (2..)
            .zip(&config.tuning.layers)
            .map(|(layer, button)| {
                let button = crate::gamepad::BUTTONS
                    .get(usize::from(*button))
                    .map_or("?", |(_, n)| *n);
                format!(
                    "layer {layer} with {button} held: {}",
                    Context::xbox(program, layer).number()
                )
            })
            .collect::<Vec<_>>();
        text += &format!(
            "- context {}: {} ({})\n",
            Context::xbox(program, 1).number(),
            xbox_name(program),
            layers.join(", ")
        );
    }
    text + "Put a change in the program whose name fits it; when the program in use has no free control, suggest another program by its name.\n"
}
/// v7.7 ticket 168: the agent CLIs Set up agents looks for on PATH (looked up, never run).
pub const AGENT_CLIS: [&str; 11] = [
    "claude", "codex", "opencode", "ollama", "gemini", "aider", "goose", "qwen", "copilot", "omp",
    "pi",
];
/// v7.7 ticket 168: which of [`AGENT_CLIS`] are executable files in a `PATH` directory.
pub fn clis_on_path(path_var: &(impl AsRef<OsStr> + ?Sized)) -> Vec<String> {
    AGENT_CLIS
        .iter()
        .filter(|name| executable_on_path(path_var, name))
        .map(|name| name.to_string())
        .collect()
}
/// v7.7 ticket 168: git repositories under `home` (3 folders deep at most, hidden folders
/// skipped, not inside a repository, 40 at most), sorted.
pub fn git_folders(home: &Path) -> Vec<String> {
    // ponytail: fixed depth 3 and 40 results; a setting if a deeper tree needs it.
    fn walk(dir: &Path, depth: u8, found: &mut Vec<String>) {
        if found.len() >= 40 {
            return;
        }
        if dir.join(".git").exists() {
            found.push(dir.display().to_string());
            return;
        }
        if depth == 0 {
            return;
        }
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        let mut dirs = entries
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
            .map(|e| e.path())
            .collect::<Vec<_>>();
        dirs.sort();
        for d in dirs {
            walk(&d, depth - 1, found);
        }
    }
    let mut found = Vec::new();
    walk(home, 3, &mut found);
    found.truncate(40);
    found
}
/// v7.7 ticket 168: Ask to set up agents: only the CLI names found and the folder paths go.
pub fn setup_agents_request(
    wish: &str,
    clis: &[String],
    folders: &[String],
    config: &Config,
) -> String {
    let have = config
        .agents
        .iter()
        .map(|a| a.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "Set up VibeConsole agents. {wish}\n\n\
         Agent CLIs found on PATH: {}\nProject folders (git repositories):\n{}\nAgents already set up: {}\n\n\
         Reply with tab-separated lines only:\n\
         agent<TAB><name><TAB><cli><TAB><folder><TAB><octave>  (a new agent run in tmux; name: letters, digits, - and _; cli: one of the CLIs found, as a bare name, or `ollama run <model>`; folder: one of the folders above; octave -4..-1 or 1..4)\n\
         agent-dir<TAB><folder>  (at most one: the default folder for agents)\n\
         light-folder<TAB><folder><TAB><octave>  (status lights for sessions working there)\n\
         No other commands or options: VibeConsole refuses them.",
        if clis.is_empty() {
            "none".into()
        } else {
            clis.join(", ")
        },
        folders
            .iter()
            .map(|f| format!("- {f}\n"))
            .collect::<String>(),
        if have.is_empty() { "none" } else { &have },
    )
}
/// v7.7 ticket 168: the agents, default folder and light folders an AI reply proposes,
/// applied to a copy of `config` and checked like Add agent: a launch is one of the CLIs
/// found (bare) or `ollama run <model>`, every folder one that was sent. Returns the new
/// config and each change in words.
pub fn agent_setup_from_reply(
    reply: &str,
    clis: &[String],
    folders: &[String],
    config: &Config,
) -> Result<(Config, Vec<String>)> {
    let folder = |f: &str| -> Result<String> {
        folders
            .iter()
            .find(|x| *x == f)
            .cloned()
            .ok_or_else(|| format!("{f:?} isn't one of the folders that were sent").into())
    };
    let mut new = config.clone();
    let mut words = Vec::new();
    for line in reply.lines().map(str::trim_end) {
        match line.split('\t').collect::<Vec<_>>()[..] {
            ["agent", name, launch, dir, octave] => {
                let ok = match launch.split(' ').collect::<Vec<_>>()[..] {
                    [cli] => clis.iter().any(|c| c == cli),
                    ["ollama", "run", model] => {
                        clis.iter().any(|c| c == "ollama")
                            && !model.is_empty()
                            && model.len() <= 64
                            && model
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b"._:-/".contains(&b))
                    }
                    _ => false,
                };
                if !ok {
                    return Err(format!(
                        "agent {name}: {launch:?} isn't one of the CLIs found (no options or commands)"
                    )
                    .into());
                }
                let mut agent = Agent::new(name, launch, name)?;
                // v9 ticket 22: new agents live in Rex when it is installed.
                agent.host = crate::rex::new_agents();
                agent.project = Some(new.adopt_folder(&folder(dir)?));
                agent.octave = crate::status::valid_octave(octave.parse()?)?;
                words.push(format!(
                    "Agent {name} runs {launch} in {} in {dir}; octave light {octave}.",
                    agent.host.text()
                ));
                new.agents.push(agent);
            }
            ["agent-dir", dir] => {
                new.agent_dir = Some(folder(dir)?);
                words.push(format!("Agents start in {dir} unless they say otherwise."));
            }
            ["light-folder", dir, octave] => {
                let octave = crate::status::valid_octave(octave.parse()?)?;
                let name = new.adopt_folder(&folder(dir)?);
                for project in new.projects.iter_mut().filter(|p| p.name == name) {
                    project.light = Some(octave);
                }
                words.push(format!("Sessions working in {dir} light octave {octave}."));
            }
            _ => {}
        }
    }
    if words.is_empty() {
        return Err("the reply proposes no agents or folders".into());
    }
    new.validate()?;
    Ok((new, words))
}
/// v7 ticket 141: every override is a control of a chosen device, named as the user sees
/// it; anything else is refused, naming the override.
pub fn check_profile_controls(profile: &mut Profile, devices: &[ProfileDevice]) -> Result<()> {
    for (n, mapping) in profile.mappings.iter_mut().enumerate() {
        let name = devices
            .iter()
            .filter(|d| d.holds(mapping.context))
            .flat_map(|d| &d.controls)
            .find(|(c, _)| *c == mapping.control)
            .map(|(_, name)| name.clone())
            .ok_or_else(|| {
                format!(
                    "override {}: {} isn't a control of the chosen devices",
                    n + 1,
                    mapping.label
                )
            })?;
        mapping.label = name;
    }
    Ok(())
}
/// The device an override belongs to.
pub fn device_name(mapping: &Mapping) -> &'static str {
    if mapping.control.message == crate::Message::Button {
        XBOX_NAME
    } else {
        AKAI_NAME
    }
}
/// v7 ticket 141: a profile in plain words, one sentence per override, for the user to
/// confirm before it is saved.
pub fn profile_in_words(profile: &Profile) -> String {
    let apps = profile.apps.join(", ");
    profile
        .mappings
        .iter()
        .map(|m| {
            let verb = if m.action == crate::actions::Action::Shortcut {
                "presses"
            } else {
                "runs"
            };
            format!(
                "{} on the {} {verb} {} in {apps}.",
                m.label,
                device_name(m),
                m.action_label()
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// v7 ticket 141: `vibeconsole describe`: what each device has by the names the user sees,
/// and every action, as plain text for Claude and the user. Read-only: `akai` and `xbox`
/// say what was seen connected; nothing is opened for writing.
pub fn describe_text(config: &Config, akai: Option<&str>, xbox: &[String]) -> String {
    let mut out = String::from(
        "VibeConsole: what each device has (read-only; nothing is sent to any device)\n",
    );
    for device in profile_devices(config, Context::FIRST, None) {
        let connected = if device.name == AKAI_NAME {
            akai.map_or("not connected".to_owned(), |p| format!("connected ({p})"))
        } else if xbox.is_empty() {
            "not connected".to_owned()
        } else {
            format!("connected ({})", xbox.join(", "))
        };
        out += &format!("\n{}: {connected}\n", device.name);
        out += &format!(
            "  Controls a profile can set: {}\n",
            device
                .controls
                .iter()
                .map(|(_, name)| name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
        if device.name == AKAI_NAME {
            out += "  Also on it (not profile controls): Knobs 1-8 (increase and decrease), the joystick, piano keys\n  Pad names come from the program in use; with none verified, from what this setup saved.\n";
        } else {
            out += "  VibeConsole keeps for itself: the layer buttons (LB is layer 2); the Xbox button cycles profiles and locks until it is mapped\n  Also on it (not profile controls): sticks, triggers' ranges and gestures\n";
        }
    }
    out += "\nActions (as saved; <US> joins steps):\n";
    for (example, what) in crate::actions::ACTION_FORMS {
        out += &format!("  {example}\n      {what}\n");
    }
    out
}
/// A profile's export file name: letters, digits, `-` and `_` only, so it stays in its
/// folder whatever the profile is called.
pub fn profile_file_name(name: &str) -> String {
    safe_file_name(name, "profile")
}
/// A preset's file name (v7 ticket 25), kept inside its folder like a profile's.
pub fn preset_file_name(name: &str) -> String {
    safe_file_name(name, "preset")
}
/// A program preset's file name (v7 ticket 47): one program's mappings only.
pub fn program_preset_file_name(name: &str) -> String {
    safe_file_name(name, "program-preset")
}
/// v7 ticket 47: a program preset is the mappings of one program (`context`), both banks,
/// with the lists they may name so the file passes the checks; loading takes only the mappings.
pub fn program_preset(config: &Config, context: Context) -> Config {
    Config {
        mappings: config
            .mappings
            .iter()
            .filter(|m| m.context == context)
            .cloned()
            .collect(),
        sequences: config.sequences.clone(),
        step_sequences: config.step_sequences.clone(),
        sound_combos: config.sound_combos.clone(),
        vars: config.vars.clone(),
        env: config.env.clone(),
        midi_devices: config.midi_devices.clone(),
        ..Config::default()
    }
}
/// v7 ticket 47: load a program preset into the program `context`: that program's mappings
/// are replaced and nothing else changes. A file holding more than one program, Xbox
/// mappings or profiles isn't a program preset and is refused whole.
pub fn apply_program_preset(config: &Config, preset: &Config, context: Context) -> Result<Config> {
    let mut contexts = preset.mappings.iter().map(|m| m.context);
    let first = contexts.next();
    if contexts.any(|c| Some(c) != first)
        || first.is_some_and(|c| c.xbox_program().is_some())
        || !preset.profiles.is_empty()
    {
        return Err("not a program preset: it holds more than one program's mappings".into());
    }
    let mut next = config.clone();
    next.mappings.retain(|m| m.context != context);
    for mapping in &preset.mappings {
        let mut mapping = mapping.clone();
        mapping.context = context;
        mapping.validate()?;
        next.mappings.push(mapping);
    }
    next.mappings.sort_by_key(|m| (m.context, m.control));
    Ok(next)
}
/// v7.9 ticket 42: the starter packs (Settings › Presets › Starter packs), built in.
pub const PACKS: [&str; 5] = ["Text editing", "Desktop", "Browser", "Media", "Coding"];
/// v7.9 ticket 43: the Coding pack's prompts, saved as prompts (file, text) when installed.
pub const CODING_PROMPTS: [(&str, &str); 8] = [
    ("coding-continue", "Continue"),
    ("coding-run-tests", "Run the tests and fix what fails"),
    ("coding-commit", "Commit"),
    ("coding-push", "Push"),
    ("coding-undo", "Undo your last change"),
    ("coding-explain-last", "Explain what you just did"),
    ("coding-explain-this", "Explain this: ${SELECTION}"),
    ("coding-fix-error", "Fix this error: ${SELECTION}"),
];
/// v7.9 ticket 42: what a pack puts on one control.
enum PackDoes {
    Keys(&'static str, &'static str),
    Act(crate::actions::Action),
    /// GNOME's own shortcut for this (schema, key), its first one; `risky`: a one-second hold.
    Desktop(&'static str, &'static str, &'static str, bool),
    /// v7.9 ticket 43: a `CODING_PROMPTS` file sent to the pack's agent; `risky`: a 1 s hold.
    Prompt(&'static str, bool),
}
/// v7.9 ticket 42: starter pack `pack` (a `PACKS` index) for Xbox `program`, layer 1: its
/// mappings, and what it leaves out, each with why. `browser`: the Browser pack's. The
/// Desktop pack reads GNOME's shortcuts with `gsettings(schema, key)` (its raw output; None
/// when unreadable). A layer button is left out (it switches layers). `agent`: the Coding
/// pack's, which leaves out the voice actions `config` can't run (no Flow shortcut).
pub fn starter_pack(
    pack: usize,
    program: u8,
    config: &Config,
    browser: crate::actions::Browser,
    agent: &str,
    gsettings: &mut dyn FnMut(&str, &str) -> Option<String>,
) -> Result<(Vec<Mapping>, Vec<String>)> {
    use crate::actions::{Action, BrowserDo, Media};
    use PackDoes::*;
    use gilrs::Button::*;
    let b = |button| crate::gamepad::control(button).expect("listed button");
    let stick = |i: u8| Control::button(crate::gamepad::STICK_BASE + i);
    let wm = crate::system::desktop::WINDOW_SHORTCUTS;
    let tiles = crate::system::desktop::TILE_SHORTCUTS;
    let browse = |what| Act(Action::Browser { browser, what });
    let layers = &config.tuning.layers;
    let mut left_out = Vec::new();
    let rows: Vec<(Control, PackDoes)> = match pack {
        0 => vec![
            (stick(0), Keys("Up", "hold")),
            (stick(1), Keys("Down", "hold")),
            (stick(2), Keys("Left", "hold")),
            (stick(3), Keys("Right", "hold")),
            (stick(4), Keys("Shift+Up", "hold")),
            (stick(5), Keys("Shift+Down", "hold")),
            (stick(6), Keys("Shift+Left", "hold")),
            (stick(7), Keys("Shift+Right", "hold")),
            (b(LeftTrigger), Keys("Ctrl+Left", "tap")),
            (b(RightTrigger), Keys("Ctrl+Right", "tap")),
            (b(LeftTrigger2), Keys("Home", "tap")),
            (b(RightTrigger2), Keys("End", "tap")),
            (b(South), Keys("Enter", "tap")),
            (b(East), Keys("Backspace", "tap")),
            (b(West), Keys("Ctrl+X", "tap")),
            (b(North), Keys("Ctrl+C", "tap")),
            (b(DPadDown), Keys("Ctrl+V", "tap")),
            (b(Select), Keys("Ctrl+Z", "tap")),
            (b(Start), Keys("Ctrl+Shift+Z", "tap")),
        ],
        1 => vec![
            (
                b(South),
                Desktop(
                    "Overview",
                    crate::system::desktop::OVERVIEW_SETTINGS,
                    "overlay-key",
                    false,
                ),
            ),
            (
                b(West),
                Desktop("Switch window", wm, "switch-applications", false),
            ),
            (
                b(DPadLeft),
                Desktop("Workspace left", wm, "switch-to-workspace-left", false),
            ),
            (
                b(DPadRight),
                Desktop("Workspace right", wm, "switch-to-workspace-right", false),
            ),
            (b(East), Desktop("Close window", wm, "close", true)),
            (
                b(North),
                Desktop("Maximize or restore", wm, "toggle-maximized", false),
            ),
            (
                b(DPadUp),
                Desktop("Fullscreen", wm, "toggle-fullscreen", false),
            ),
            (
                b(LeftTrigger2),
                Desktop("Tile left", tiles, "toggle-tiled-left", false),
            ),
            (
                b(RightTrigger2),
                Desktop("Tile right", tiles, "toggle-tiled-right", false),
            ),
        ],
        2 => {
            let mut rows = vec![
                (b(West), browse(BrowserDo::NewTab)),
                (b(North), browse(BrowserDo::ReopenTab)),
                (b(DPadRight), browse(BrowserDo::NextTab)),
                (b(DPadLeft), browse(BrowserDo::PreviousTab)),
            ];
            if browser == crate::actions::Browser::Firefox {
                rows.push((b(RightThumb), browse(BrowserDo::SearchTabs)));
            }
            rows
        }
        3 => vec![
            (b(South), Act(Action::Media(Media::PlayPause))),
            (b(East), Act(Action::Media(Media::Stop))),
            (b(DPadRight), Act(Action::Media(Media::Next))),
            (b(DPadLeft), Act(Action::Media(Media::Previous))),
            (b(DPadUp), Act(Action::Volume { up: true, step: 5 })),
            (b(DPadDown), Act(Action::Volume { up: false, step: 5 })),
            (b(West), Act(Action::OutputMute)),
            (b(North), Act(Action::MicrophoneMute)),
        ],
        4 => {
            let mut rows = vec![
                (b(West), Prompt("coding-continue", false)),
                (b(DPadUp), Prompt("coding-run-tests", false)),
                (b(LeftThumb), Prompt("coding-commit", false)),
                (b(RightThumb), Prompt("coding-push", true)),
                (b(DPadLeft), Prompt("coding-undo", true)),
                (b(DPadRight), Prompt("coding-explain-last", false)),
                (b(North), Prompt("coding-explain-this", false)),
                (b(DPadDown), Prompt("coding-fix-error", false)),
                (b(RightTrigger), Act(Action::Answer)),
            ];
            // Both hold Flow's recorded shortcut (Hold to talk only when Flow dictates).
            let no_shortcut = config.flow_shortcut.is_empty();
            let why = "no Wispr Flow push-to-talk shortcut recorded (8 System › Hold to talk, with Wispr Flow as the Dictation app)";
            let tell = Action::TellAgent {
                agent: agent.into(),
                selection: false,
                review: true,
            };
            let talk = Action::HoldToTalk;
            for (control, what, action, out) in [
                (b(LeftTrigger2), "Tell an agent", tell, no_shortcut),
                (
                    b(RightTrigger2),
                    "Hold to talk",
                    talk,
                    no_shortcut && config.dictation == Dictation::Flow,
                ),
            ] {
                match out {
                    true => left_out.push(format!("{what}: {why}")),
                    false => rows.push((control, Act(action))),
                }
            }
            rows
        }
        _ => return Err("no such starter pack".into()),
    };
    if pack == 2 && browser != crate::actions::Browser::Firefox {
        left_out.push(format!(
            "Search tabs: {} has no shortcut for it",
            browser.name()
        ));
    }
    let mut out = Vec::new();
    for (control, does) in rows {
        let mut mapping = match does {
            Keys(keys, behavior) => Mapping::new(control, keys, behavior)?,
            Act(action) => Mapping::new_action(control, Input::Pad, action)?,
            Desktop(what, schema, key, risky) => {
                let Some(keys) = gsettings(schema, key).and_then(|o| gnome_shortcut(&o)) else {
                    left_out.push(format!("{what}: GNOME has no shortcut for it here"));
                    continue;
                };
                let mut m = Mapping::new(control, &keys, "tap")?;
                m.risky = risky;
                m
            }
            Prompt(file, risky) => {
                let target = crate::actions::Target::Agent(agent.into());
                let action = Action::Prompt {
                    file: file.into(),
                    target,
                    enter: true,
                };
                let mut m = Mapping::new_action(control, Input::Pad, action)?;
                m.risky = risky;
                m
            }
        };
        if let Some(layer) = crate::gamepad::layer_of(control, layers) {
            left_out.push(match &mapping.action {
                Action::Browser {
                    what: BrowserDo::SearchTabs,
                    ..
                } => format!(
                    "{} needs {}, which is the layer {layer} button",
                    mapping.action_label(),
                    control.label()
                ),
                _ => format!("{}: it is the layer {layer} button", control.label()),
            });
            continue;
        }
        mapping.context = Context::xbox(program, 1);
        mapping.validate()?;
        out.push(mapping);
    }
    Ok((out, left_out))
}
/// v7.9 ticket 42: the first shortcut in a `gsettings get` answer ('Super', or a list like
/// ['<Super>Page_Up', …]) in VibeConsole's key names; None for an empty list or a key it
/// can't send.
pub fn gnome_shortcut(output: &str) -> Option<String> {
    let first = output.split('\'').nth(1)?;
    let (mut keys, mut rest) = (Vec::new(), first);
    while let Some(after) = rest.strip_prefix('<') {
        let (modifier, tail) = after.split_once('>')?;
        keys.push(match modifier.to_ascii_lowercase().as_str() {
            "super" | "mod4" => "Meta",
            "control" | "primary" | "ctrl" => "Ctrl",
            "shift" => "Shift",
            "alt" | "mod1" => "Alt",
            _ => return None,
        });
        rest = tail;
    }
    let key = match rest {
        "Super" | "Super_L" | "Super_R" if keys.is_empty() => "Meta".to_owned(),
        "Page_Up" | "Prior" => "PageUp".into(),
        "Page_Down" | "Next" => "PageDown".into(),
        "Caps_Lock" => "CapsLock".into(),
        "bracketleft" => "LeftBracket".into(),
        "bracketright" => "RightBracket".into(),
        "Above_Tab" => "Grave".into(),
        "space" => "Space".into(),
        key if key.len() == 1 && key.chars().all(|c| c.is_ascii_alphanumeric()) => {
            key.to_ascii_uppercase()
        }
        key if key.chars().all(|c| c.is_ascii_alphanumeric()) && !key.is_empty() => key.into(),
        _ => return None,
    };
    let joined = keys
        .iter()
        .map(|k| k.to_string())
        .chain([key])
        .collect::<Vec<_>>()
        .join("+");
    parse_shortcut(&joined).ok().map(|_| joined)
}
/// v7.9 ticket 42: `pack` installed into its program's layer 1: each of its controls
/// replaces what was there (saved or built in), the rest stays. Returns the next config,
/// validated in full, and what is added and what replaced, in words.
pub fn install_pack(
    config: &Config,
    pack: &[Mapping],
) -> Result<(Config, Vec<String>, Vec<String>)> {
    let (mut added, mut replaced) = (Vec::new(), Vec::new());
    let mut next = config.clone();
    for m in pack {
        let program = m.context.xbox_program().map_or(1, |(p, _)| p);
        let before = crate::gamepad::layout_in(&config.mappings, program)
            .into_iter()
            .find(|d| d.context == m.context && d.control == m.control);
        let saved = config
            .mappings
            .iter()
            .any(|d| d.context == m.context && d.control == m.control);
        match before {
            Some(d) => replaced.push(format!(
                "{}: {}{} → {}",
                m.control.label(),
                d.action_label(),
                if saved { "" } else { " (default)" },
                m.action_label()
            )),
            None => added.push(format!("{}: {}", m.control.label(), m.action_label())),
        }
        next.mappings
            .retain(|d| !(d.context == m.context && d.control == m.control));
        next.mappings.push(m.clone());
    }
    next.mappings.sort_by_key(|m| (m.context, m.control));
    next.validate()?;
    Ok((next, added, replaced))
}
fn safe_file_name(name: &str, extension: &str) -> String {
    let mut file = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            file.push(c);
        } else if !file.is_empty() && !file.ends_with('-') {
            file.push('-');
        }
    }
    let file = file.trim_end_matches('-');
    format!(
        "{}.{extension}",
        if file.is_empty() { extension } else { file }
    )
}

/// v7 ticket 25: load a saved preset's setup (mappings, app profiles and the MIDI devices
/// they use) into `config`; settings, agents and tuning stay. A lock or active device the
/// preset doesn't have is dropped.
pub fn apply_preset(config: &Config, preset: &Config) -> Config {
    let mut next = config.clone();
    // v7.9 ticket 41: a preset never carries button devices, so this setup's keys stay.
    next.mappings = (preset.mappings.iter())
        .chain((config.mappings.iter()).filter(|m| m.context == Context::Buttons))
        .cloned()
        .collect();
    next.profiles = preset.profiles.clone();
    next.midi_devices = preset.midi_devices.clone();
    if next
        .midi_active
        .as_ref()
        .is_some_and(|a| !next.midi_devices.contains(a))
    {
        next.midi_active = None;
    }
    if let Some(Lock::Profile(name)) = &next.lock
        && next.profile(name).is_none()
    {
        next.lock = None;
    }
    next
}

/// v7.9 ticket 333: the keys picked on the user's own keyboard, by Linux key code: the only
/// ones the desktop is asked to catch. A combo counts as both its keys.
pub fn picked_keys(config: &Config) -> Vec<u16> {
    picked_keys_of(config.mappings.iter().map(|m| m.control))
}

pub fn picked_keys_of(controls: impl Iterator<Item = Control>) -> Vec<u16> {
    let mut codes: Vec<u16> = controls
        .flat_map(|control| match crate::gamepad::combo_buttons(control) {
            Some(keys) => keys.to_vec(),
            None => vec![control],
        })
        .filter(|key| key.channel > crate::button_devices::KEYBOARD)
        .filter_map(|key| match key.message {
            crate::Message::Key(code) => Some(code),
            _ => None,
        })
        .collect();
    codes.sort_unstable();
    codes.dedup();
    codes
}

/// v7.9 ticket 41: removes saved button device `i` with its keys. Later devices' keys (with
/// their names and ★) move down a place, so no other device's assignment changes.
pub fn remove_button_device(config: &mut Config, i: usize) -> crate::button_devices::Identity {
    let mut moved = Vec::new();
    config.mappings.retain_mut(|m| {
        if m.context != Context::Buttons
            || usize::from(m.control.channel) <= i
            || m.control.channel > crate::button_devices::KEYBOARD
        {
            return true;
        }
        let old = favourite_key(m);
        let kept = usize::from(m.control.channel) > i + 1;
        if kept {
            m.control.channel -= 1;
            m.label = m.control.label();
        }
        moved.push((old, kept.then(|| favourite_key(m))));
        kept
    });
    // Matched against the old keys only, so a renamed ★ is never renamed again.
    config.favourites = (config.favourites.drain(..))
        .filter_map(|f| match moved.iter().find(|(old, _)| *old == f) {
            Some((_, new)) => new.clone(),
            None => Some(f),
        })
        .collect();
    config.button_devices.remove(i)
}

/// One context's mappings with a profile's overrides on top (v7 ticket 12).
pub fn overlay(all: &[Mapping], profile: Option<&Profile>, context: Context) -> Vec<Mapping> {
    let overrides = profile
        .map(|p| {
            p.mappings
                .iter()
                .filter(|m| m.context == context)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let mut set = all
        .iter()
        .filter(|m| m.context == context && !overrides.iter().any(|o| o.control == m.control))
        .cloned()
        .collect::<Vec<_>>();
    set.extend(overrides.into_iter().cloned());
    set.sort_by_key(|m| (m.context, m.control));
    set
}
/// Gamepad tuning (v7 config v16): stick dead zone and trigger fire point in percent of
/// travel, mouse speed 1–50, rumble on/off. Defaults are safe: rumble off.
#[derive(Clone, Debug, serde::Deserialize, Eq, PartialEq, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Tuning {
    pub dead_zone: u8,
    pub trigger: u8,
    /// None preserves a legacy fire point of 100%, which leaves no room for a hard point.
    #[serde(deserialize_with = "crate::config::files::nullable")]
    pub hard_point: Option<u8>,
    pub mouse_speed: u8,
    pub rumble: bool,
    /// v7 ticket 22: the stick that moves the pointer, if any. v7.9 ticket 10: only the
    /// session's copy (`Config::tuning_in`) holds the program in use's; it is saved per
    /// program in `Config::xbox_mouse`, and a loaded config's own is always Off.
    #[serde(skip)]
    pub mouse: MouseStick,
    /// v7 ticket 75 (config v18): left then right stick, each Linear or Angle.
    pub sticks: [StickMode; 2],
    /// v7 ticket 108 (config v27): make the controller headset the default speaker and mic
    /// while it's plugged in. Off by default.
    pub headset: bool,
    /// v7.8 ticket 23 (devices.json v2): the layer 2 button, a `gamepad::BUTTONS` index
    /// (LB by default); never the Xbox button, View or Menu. v7.9 ticket 11 (devices.json
    /// v7): one button per layer, index 0 for layer 2 up to index 6 for layer 8, each once.
    #[serde(rename = "layer_buttons", with = "crate::config::files::layer_buttons")]
    pub layers: Vec<u8>,
    /// v7.8 ticket 24 (devices.json v3): how hard and how long the controller rumbles for
    /// agents (a long pattern is three times `rumble_ms`). Medium, 300 ms by default.
    pub rumble_strength: RumbleStrength,
    pub rumble_ms: u16,
    /// v9 ticket 68 (devices.json v14): VibeConsole's rumble also pulses the trigger motors,
    /// through its own Xbox driver. Off by default.
    pub rumble_triggers: bool,
    /// v7.9 ticket 27 (devices.json v8): how long a button with a hold is held before its hold
    /// fires, and how long after a tap a second press is its double-tap. 400 and 300 ms.
    pub hold_ms: u16,
    pub double_ms: u16,
    pub combo_ms: u16,
}
/// v7.9 ticket 27: the hold and double-tap times' ranges, in milliseconds.
pub const HOLD_MS: std::ops::RangeInclusive<u16> = 200..=900;
pub const DEFAULT_COMBO_MS: u16 = 50;
pub const COMBO_MS: std::ops::RangeInclusive<u16> = 20..=100;
pub const DOUBLE_MS: std::ops::RangeInclusive<u16> = 150..=500;
/// v7.8 ticket 24: the strong motor's strength.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RumbleStrength {
    Light,
    Medium,
    Strong,
}
pub const RUMBLE_STRENGTHS: [(&str, RumbleStrength); 3] = [
    ("light", RumbleStrength::Light),
    ("medium", RumbleStrength::Medium),
    ("strong", RumbleStrength::Strong),
];
/// v7.8 ticket 24: a rumble's length, in milliseconds.
pub const RUMBLE_MS: std::ops::RangeInclusive<u16> = 100..=2000;
impl RumbleStrength {
    /// gilrs's `Strong` magnitude; medium is what v7 played (40 000).
    pub fn magnitude(self) -> u16 {
        match self {
            Self::Light => 20_000,
            Self::Medium => 40_000,
            Self::Strong => u16::MAX,
        }
    }
    /// v9 ticket 68: the same strength for the trigger motors, in percent.
    pub fn percent(self) -> u8 {
        (u32::from(self.magnitude()) * 100 / u32::from(u16::MAX)) as u8
    }
    pub fn word(self) -> &'static str {
        RUMBLE_STRENGTHS
            .iter()
            .find(|(_, s)| *s == self)
            .map_or("medium", |(w, _)| w)
    }
}
/// How a stick fires (v7 ticket 75). Linear: up/down/left/right, each on its own axis.
/// Angle: the stick's angle (0° = up, clockwise) picks one of its ranges, each a control.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum StickMode {
    #[default]
    Linear,
    /// `[start, end)` in whole degrees; `start > end` wraps through 0°. At most
    /// [`MAX_RANGES`], never overlapping.
    Angle(Vec<(u16, u16)>),
}
/// Ranges one stick can have in angle mode; each is its own control id.
pub const MAX_RANGES: usize = 16;
impl StickMode {
    /// The default angle mode: 8 sectors of 45°, from straight up clockwise.
    pub fn sectors() -> Self {
        Self::Angle((0..8).map(|k| (k * 45, k * 45 + 45)).collect())
    }
    /// `linear`, or `angle:0-45,45-90,…`.
    pub fn text(&self) -> String {
        match self {
            Self::Linear => "linear".into(),
            Self::Angle(ranges) => {
                let ranges = ranges.iter().map(|(a, b)| format!("{a}-{}", b % 360));
                format!("angle:{}", ranges.collect::<Vec<_>>().join(","))
            }
        }
    }
    pub fn parse(text: &str) -> Result<Self> {
        if text == "linear" {
            return Ok(Self::Linear);
        }
        let ranges = text
            .strip_prefix("angle:")
            .ok_or("stick mode must be linear or angle")?;
        let range = |r: &str| -> Result<(u16, u16)> {
            let (a, b) = r
                .split_once('-')
                .ok_or("a stick range is start-end in degrees")?;
            let end: u16 = b.trim().parse()?;
            Ok((a.trim().parse()?, if end == 0 { 360 } else { end }))
        };
        Ok(Self::Angle(
            ranges.split(',').map(range).collect::<Result<_>>()?,
        ))
    }
    /// The range holding `degrees` (0 ≤ degrees < 360), if any. Core's one lookup: firing,
    /// the hints and Detect all use it.
    pub fn range_at(&self, degrees: f32) -> Option<usize> {
        let Self::Angle(ranges) = self else {
            return None;
        };
        ranges.iter().position(|&(a, b)| {
            let (a, b) = (f32::from(a), f32::from(b));
            if a < b {
                (a..b).contains(&degrees)
            } else {
                degrees >= a || degrees < b
            }
        })
    }
    fn validate(&self, side: &str) -> Result<()> {
        let Self::Angle(ranges) = self else {
            return Ok(());
        };
        if ranges.is_empty() || ranges.len() > MAX_RANGES {
            return Err(format!("tuning: {side} stick needs 1–{MAX_RANGES} angle ranges").into());
        }
        for &(a, b) in ranges {
            if a >= 360 || !(1..=360).contains(&b) || a == b % 360 {
                return Err(format!("tuning: {side} stick range {a}°–{b}° is not 0–360°").into());
            }
        }
        for degree in 0..360u16 {
            let holding = ranges.iter().filter(|&&(a, b)| {
                if a < b {
                    (a..b).contains(&degree)
                } else {
                    degree >= a || degree < b
                }
            });
            if holding.count() > 1 {
                return Err(format!("tuning: {side} stick ranges overlap at {degree}°").into());
            }
        }
        Ok(())
    }
}
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum MouseStick {
    #[default]
    Off,
    Left,
    Right,
}
impl MouseStick {
    /// The stick index (0 left, 1 right) that moves the pointer, if any.
    pub fn side(self) -> Option<usize> {
        match self {
            Self::Off => None,
            Self::Left => Some(0),
            Self::Right => Some(1),
        }
    }
    pub fn text(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Left => "left",
            Self::Right => "right",
        }
    }
}
impl Default for Tuning {
    /// v7.7 ticket 196: the shipped `devices.json`.
    fn default() -> Self {
        crate::config::shipped().tuning.clone()
    }
}
impl Tuning {
    pub fn default_hard_point(fire: u8) -> Option<u8> {
        (fire < 100).then(|| 90.max(fire + 1))
    }

    pub fn validate(self) -> Result<Self> {
        for (field, ms, range, what) in [
            ("hold_ms", self.hold_ms, HOLD_MS, "hold time"),
            ("double_ms", self.double_ms, DOUBLE_MS, "double-tap time"),
            ("combo_ms", self.combo_ms, COMBO_MS, "combo time"),
        ] {
            if !range.contains(&ms) {
                return Err(at(field)(format!(
                    "tuning: the {what} must be {}–{} ms",
                    range.start(),
                    range.end()
                )));
            }
        }
        if !RUMBLE_MS.contains(&self.rumble_ms) {
            return Err(at("rumble_ms")(format!(
                "tuning: rumble length must be {}–{} ms",
                RUMBLE_MS.start(),
                RUMBLE_MS.end()
            )));
        }
        // v7.8 ticket 23: the Xbox button cycles profiles and locks; View and Menu, held, pick
        // Xbox programs (so they never reach the layer switch).
        // v7.9 ticket 11: one button per layer 2–8, each once. v7.9 ticket 112: or none.
        if self.layers.len() > usize::from(XBOX_LAYERS - 1) {
            return Err(at("layer_buttons")(
                "tuning: layers 2 to 8 need 0 to 7 layer buttons",
            ));
        }
        for (i, button) in self.layers.iter().enumerate() {
            let layer = i + 2;
            let field = format!("layer_buttons[{i}]");
            match crate::gamepad::BUTTONS
                .get(usize::from(*button))
                .map(|(_, name)| *name)
            {
                None => {
                    let what = format!("tuning: the layer {layer} button must be an Xbox button");
                    return Err(at(field)(what));
                }
                Some("Xbox") => {
                    return Err(at(field)(format!(
                        "tuning: the Xbox button can't be the layer {layer} button: it cycles profiles and locks"
                    )));
                }
                Some(name @ ("View" | "Menu")) => {
                    return Err(at(field)(format!(
                        "tuning: {name} can't be the layer {layer} button: held, it picks Xbox programs"
                    )));
                }
                Some(name) => {
                    if let Some(first) = self.layers[..i].iter().position(|b| b == button) {
                        let what =
                            format!("tuning: {name} is already the layer {} button", first + 2);
                        return Err(clash(format!("layer_buttons[{first}]"), field, what));
                    }
                }
            }
        }
        for (stick, side, mouse) in [
            (0, "left", MouseStick::Left),
            (1, "right", MouseStick::Right),
        ] {
            (self.sticks[stick].validate(side)).map_err(at(format!("sticks[{stick}]")))?;
            if self.mouse == mouse && self.sticks[stick] != StickMode::Linear {
                return Err(at(format!("sticks[{stick}]"))(format!(
                    "tuning: the {side} stick moves the pointer, so it can't be in angle mode"
                )));
            }
        }
        if self.dead_zone > 90 {
            return Err(at("dead_zone")("tuning: dead zone must be 0–90%"));
        }
        if !(1..=100).contains(&self.trigger) {
            return Err(at("trigger")("tuning: trigger fire point must be 1–100%"));
        }
        match self.hard_point {
            Some(hard) if (50..=100).contains(&hard) && hard > self.trigger => {}
            None if self.trigger == 100 => {}
            _ => {
                let what = "tuning: hard point must be 50–100% and above the trigger fire point";
                // In its own range it's the two together that don't fit.
                return Err(match self.hard_point {
                    Some(hard) if !(50..=100).contains(&hard) => at("hard_point")(what),
                    _ => clash("trigger", "hard_point", what),
                });
            }
        }
        if !(1..=50).contains(&self.mouse_speed) {
            return Err(at("mouse_speed")("tuning: mouse speed must be 1–50"));
        }
        Ok(self)
    }
}
impl Config {
    /// v7.7 ticket 196: a config with nothing in it yet, before the shipped JSON files
    /// (`core/defaults/`) fill every part: `Config::default()`. Never used as it is.
    pub(crate) fn blank() -> Self {
        // The light parts are the shipped lights already (ticket 195).
        let lights = crate::config::shipped_lights();
        Self {
            mappings: Vec::new(),
            agents: Vec::new(),
            idle: Settings::default(),
            program_idle: std::collections::BTreeMap::new(),
            start_flow: false,
            stale_after_minutes: 30,
            flow_shortcut: Vec::new(),
            app_shortcuts: Default::default(),
            tmux_app: None,
            dictation: Dictation::Flow,
            agent_dir: None,
            env: Vec::new(),
            vars: Vec::new(),
            status_lights: lights.status_lights,
            projects: Vec::new(),
            program_projects: Default::default(),
            prompt_projects: Default::default(),
            light_other: lights.other,
            light_other_on: lights.other_on,
            light_patterns: lights.patterns,
            tuning: Tuning {
                layers: vec![crate::gamepad::LAYER_DEFAULT],
                rumble_strength: RumbleStrength::Medium,
                rumble_ms: 300,
                rumble_triggers: false,
                hold_ms: 400,
                double_ms: 300,
                combo_ms: crate::mappings::DEFAULT_COMBO_MS,
                dead_zone: 0,
                trigger: 0,
                hard_point: Some(90),
                mouse_speed: 0,
                rumble: false,
                mouse: MouseStick::Off,
                sticks: Default::default(),
                headset: false,
            },
            device_lights: lights.devices.clone(),
            midi_devices: Vec::new(),
            button_devices: Vec::new(),
            hard_levels: Vec::new(),
            midi_active: None,
            xbox_startup_program: 1,
            xbox_names: Default::default(),
            xbox_mouse: Default::default(),
            profiles: Vec::new(),
            lock: None,
            favourites: Vec::new(),
            single_use: Vec::new(),
            loaded: Default::default(),
            prompt_categories: Vec::new(),
            sequences: Vec::new(),
            step_sequences: Vec::new(),
            look: Look {
                theme: String::new(),
                agent_cards: false,
                share_usage: false,
                seen_moved: false,
                seen_xbox_lock: false,
                default_agent: AgentKind::ClaudeCode,
                agent_model: String::new(),
                agent_installer: Installer::Auto,
                spoken: Vec::new(),
                notice: None,
            },
            sound_combos: Vec::new(),
            passwords: Vec::new(),
            varlock_dir: None,
            tmux_popup: false,
        }
    }
}
impl Default for Config {
    /// v7.7 ticket 196: the shipped JSON files (`core/defaults/`), not code.
    fn default() -> Self {
        crate::config::shipped().clone()
    }
}
impl Config {
    pub fn profile_for(&self, app: &str) -> Option<&Profile> {
        self.profiles
            .iter()
            .find(|p| p.apps.iter().any(|a| a == app))
    }
    /// The profile that applies with `focused` in front: the lock, else the app's own.
    pub fn choice(&self, focused: Option<&str>) -> Option<String> {
        match &self.lock {
            Some(Lock::Default) => None,
            Some(Lock::Profile(name)) => Some(name.clone()),
            None => focused
                .and_then(|app| self.profile_for(app))
                .map(|p| p.name.clone()),
        }
    }
    /// Default, then each profile in order, then Default again (or backwards).
    pub fn cycle(&self, current: Option<&str>, forward: bool) -> Option<String> {
        let mut order = vec![None];
        order.extend(self.profiles.iter().map(|p| Some(p.name.as_str())));
        let at = order.iter().position(|o| *o == current).unwrap_or(0);
        let next = if forward {
            (at + 1) % order.len()
        } else {
            (at + order.len() - 1) % order.len()
        };
        order[next].map(str::to_owned)
    }
    pub fn profile(&self, name: &str) -> Option<&Profile> {
        self.profiles.iter().find(|p| p.name == name)
    }
    pub fn device_context(&self, name: &str) -> Option<Context> {
        let index = self.midi_devices.iter().position(|d| d == name)?;
        Some(Context::midi(index))
    }
}
/// A MIDI device name: one printable line, at most 64 characters, never `-`.
pub fn valid_device_name(name: &str) -> bool {
    !name.is_empty()
        && name != "-"
        && name.chars().count() <= 64
        && !name.chars().any(char::is_control)
}
pub(crate) fn validate_devices(devices: &[String], active: Option<&String>) -> Result<()> {
    if devices.len() > crate::context::DeviceNo::ALL.count() {
        return Err(at("midi_devices")("too many MIDI devices (16 at most)"));
    }
    for (i, name) in devices.iter().enumerate() {
        if !valid_device_name(name) {
            let what = format!("invalid MIDI device name {name:?}");
            return Err(at(format!("midi_devices[{i}]"))(what));
        }
        if let Some(first) = devices[..i].iter().position(|d| d == name) {
            let what = format!("MIDI device {name} listed twice");
            let (first, second) = (
                format!("midi_devices[{first}]"),
                format!("midi_devices[{i}]"),
            );
            return Err(clash(first, second, what));
        }
    }
    if active.is_some_and(|a| !devices.contains(a)) {
        return Err(at("midi_active")("the active MIDI device isn't listed"));
    }
    Ok(())
}
#[derive(Clone, Debug, serde::Deserialize, Eq, PartialEq, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Agent {
    pub name: String,
    pub launch: String,
    pub window: String,
    /// v9 ticket 17: the project it works in, by name; None: the Settings default folder.
    #[serde(deserialize_with = "crate::config::files::nullable")]
    pub project: Option<String>,
    /// Status lights: this agent's octave light (±1..±4), which says which agent it is.
    pub octave: i8,
    /// Where the agent lives (v7 ticket 49). Orca: `launch` is the Orca agent kind (e.g.
    /// `claude`) and the folder is its workspace. herdr: `name` is herdr's agent name.
    pub host: Host,
    /// v9 ticket 102: the one Orca session (`orcaSessionId`) this agent is, when several share
    /// its folder; None is the session of its kind in its folder. v9 ticket 103: an Orca bot's ID.
    #[serde(deserialize_with = "crate::config::files::nullable")]
    pub session: Option<String>,
}
/// Where an agent lives (v7 ticket 49).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Host {
    #[default]
    Tmux,
    Orca,
    Herdr,
    /// v7.9 ticket 141: a Codex session VibeConsole runs through `codex app-server`.
    AppServer,
    /// v9 ticket 21: a thread in T3 Code, through its `t3` command.
    T3,
    /// v9 ticket 22: a session in Rex, through its `rex` command.
    Rex,
    /// v9 ticket 103: one of Orca's bots: a chat, with no terminal and no folder of the user's.
    OrcaBot,
}
/// v9 ticket 13: what a host is and can do; callers ask this instead of comparing hosts.
pub struct HostFacts {
    /// Its word in agents.json and in messages.
    pub text: &'static str,
    /// v9 ticket 28: what must be installed for it: any one of these.
    pub programs: &'static [&'static str],
    /// Its agents run in tmux windows VibeConsole starts.
    pub windows: bool,
    /// Its agents run in its own workspaces, one per folder, with sessions to choose from.
    pub workspaces: bool,
    /// It knows its agents by their names.
    pub named: bool,
    /// v9 ticket 103: its agents are Orca's bots, each found by its ID; they have no folder.
    pub bots: bool,
    /// VibeConsole runs its agents' threads itself.
    pub threads: bool,
    /// A prompt is a turn in the agent's folder: it needs one, and is always submitted.
    pub turns: bool,
    /// v9 ticket 183: its agents' threads can be settled once their turn is over: off the host's
    /// active list, still saved, brought back by the next prompt.
    pub settles: bool,
    /// v9 ticket 163: the process name of its server, which runs Claude or Codex itself, so their
    /// hooks report beside what it says.
    pub server: Option<&'static str>,
    /// v9 ticket 19: what VibeConsole can't do with its agents, each with why; it can do the
    /// rest of [`Ability::ALL`].
    pub cannot: &'static [(Ability, &'static str)],
}
/// v9 ticket 19: what VibeConsole may do with an agent, where its host allows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ability {
    Start,
    Send,
    SendWithoutEnter,
    /// Takes dictated words, not only saved prompts.
    Dictate,
    /// Answer mode reaches it: the controller's keys go to its own pane.
    Answer,
    Read,
    GoTo,
    Close,
    /// The host itself says what the agent does.
    Status,
}
impl Ability {
    pub const ALL: [Self; 9] = [
        Self::Start,
        Self::Send,
        Self::SendWithoutEnter,
        Self::Dictate,
        Self::Answer,
        Self::Read,
        Self::GoTo,
        Self::Close,
        Self::Status,
    ];
    pub const fn text(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Send => "send a prompt",
            Self::SendWithoutEnter => "send without Enter",
            Self::Dictate => "dictate to it",
            Self::Answer => "answer from the controller",
            Self::Read => "read its reply",
            Self::GoTo => "go to it",
            Self::Close => "close",
            Self::Status => "state from the host",
        }
    }
}
/// Built for no such host yet.
const NOT_YET: &str = "VibeConsole can't do this yet";
const NO_BOTS_YET: &str = "VibeConsole can't do this with a bot yet; use its chat in Orca";
impl Host {
    /// Why `ability` is unavailable on this host; None when it works.
    pub fn cannot(self, ability: Ability) -> Option<&'static str> {
        // v9 ticket 20: herdr's older terminal version does less.
        if self.backend().named && !crate::herdr::core() {
            match ability {
                Ability::Start | Ability::Read | Ability::Close => {
                    return Some("needs herdr-core (herdr.dev)");
                }
                Ability::Answer => return Some("answer in herdr"),
                _ => {}
            }
        }
        (self.backend().cannot.iter())
            .find(|(a, _)| *a == ability)
            .map(|(_, why)| *why)
    }
    /// Whether a prompt can be left in the agent's input without Enter.
    pub fn leaves_enter_off(self) -> bool {
        self.cannot(Ability::SendWithoutEnter).is_none()
    }
    /// What works with its agents and what doesn't, with why, in two lines.
    pub fn abilities(self) -> String {
        let (can, cannot): (Vec<_>, Vec<_>) =
            (Ability::ALL.into_iter()).partition(|a| self.cannot(*a).is_none());
        let can = can.into_iter().map(Ability::text).collect::<Vec<_>>();
        let cannot = (cannot.into_iter())
            .filter_map(|a| Some(format!("{} ({})", a.text(), self.cannot(a)?)))
            .collect::<Vec<_>>();
        format!(
            "Works on {}: {}\nUnavailable: {}",
            self.text(),
            can.join(", "),
            cannot.join(", ")
        )
    }

    pub const ALL: [Self; 7] = [
        Self::Tmux,
        Self::Orca,
        Self::Herdr,
        Self::AppServer,
        Self::T3,
        Self::Rex,
        Self::OrcaBot,
    ];
    /// The one place that tells hosts apart by name for what they are.
    pub const fn backend(self) -> &'static HostFacts {
        const NONE: HostFacts = HostFacts {
            text: "",
            programs: &[],
            windows: false,
            workspaces: false,
            named: false,
            bots: false,
            threads: false,
            turns: false,
            settles: false,
            server: None,
            cannot: &[(Ability::Read, NOT_YET)],
        };
        match self {
            Self::Tmux => &HostFacts {
                text: "tmux",
                programs: &["tmux"],
                windows: true,
                cannot: &[
                    (Ability::Read, NOT_YET),
                    (
                        Ability::Status,
                        "tmux passes no status signal on; the agent's hooks report instead",
                    ),
                ],
                ..NONE
            },
            Self::Orca => &HostFacts {
                text: "orca",
                programs: &["orca"],
                workspaces: true,
                ..NONE
            },
            Self::Herdr => &HostFacts {
                text: "herdr",
                programs: &["herdr-core", "herdr"],
                named: true,
                cannot: &[
                    (Ability::Dictate, "herdr takes only saved prompts"),
                    (
                        Ability::SendWithoutEnter,
                        "herdr always submits a prompt; turn Enter on for this prompt",
                    ),
                ],
                ..NONE
            },
            Self::AppServer => &HostFacts {
                text: "app-server",
                programs: &["codex"],
                threads: true,
                turns: true,
                cannot: &[
                    (Ability::Answer, "answer in Codex's own terminal"),
                    (
                        Ability::SendWithoutEnter,
                        "app-server always submits a prompt; turn Enter on for this prompt",
                    ),
                    (Ability::Read, NOT_YET),
                ],
                ..NONE
            },
            Self::T3 => &HostFacts {
                text: "t3-code",
                programs: &["t3"],
                turns: true,
                settles: true,
                // `apps/server/src/bin.ts`, 0.1.17: the same from its app and from `t3 serve`.
                server: Some("t3"),
                cannot: &[
                    (
                        Ability::Start,
                        "its first prompt starts its thread; send it one",
                    ),
                    (
                        Ability::SendWithoutEnter,
                        "T3 Code always submits a prompt; turn Enter on for this prompt",
                    ),
                    (Ability::Answer, "answer in T3 Code"),
                    (Ability::Close, "archive its thread in T3 Code"),
                ],
                ..NONE
            },
            Self::Rex => &HostFacts {
                text: "rex",
                programs: &["rex"],
                cannot: &[],
                ..NONE
            },
            Self::OrcaBot => &HostFacts {
                text: "orca-bot",
                programs: &["orca"],
                bots: true,
                cannot: &[
                    (Ability::Start, "a bot isn't started; send it a prompt"),
                    (
                        Ability::SendWithoutEnter,
                        "a bot takes only whole messages; turn Enter on",
                    ),
                    (Ability::Answer, NO_BOTS_YET),
                    (Ability::Read, NO_BOTS_YET),
                    (Ability::Close, "a bot stays; pause or delete it in Orca"),
                ],
                ..NONE
            },
        }
    }
    pub fn text(self) -> &'static str {
        self.backend().text
    }
    pub(crate) fn parse(text: &str) -> Result<Self> {
        Self::ALL
            .into_iter()
            .find(|h| h.text() == text)
            .ok_or_else(|| {
                format!(
                    "unknown agent host {text:?}; expected tmux, orca, herdr, app-server, t3-code, rex or orca-bot"
                )
                .into()
            })
    }
}
/// herdr's own rule for agent names: `[a-z][a-z0-9_-]{0,31}`.
pub fn herdr_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_lowercase())
        && name.len() <= 32
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}
impl Agent {
    /// What it runs and where, as the pages name it: `tmux claude`, `T3 Code codex/gpt-5.5`.
    pub fn runs(&self) -> String {
        if self.host.backend().named && !crate::herdr::core() {
            return self.host.text().into();
        }
        match self.host {
            Host::Orca => format!("Orca {}", self.launch),
            Host::OrcaBot => format!("Orca bot {}", self.launch),
            Host::T3 => match self.launch.as_str() {
                crate::t3::DEFAULT_MODEL => "T3 Code".into(),
                model => format!("T3 Code {model}"),
            },
            host => format!("{} {}", host.text(), self.launch),
        }
    }
    pub fn new(name: &str, launch: &str, window: &str) -> Result<Self> {
        let line = !launch.trim().is_empty()
            && launch.len() <= 4096
            && !launch.chars().any(char::is_control);
        for (field, valid) in [
            ("name", simple_name(name)),
            ("window", simple_name(window)),
            ("launch", line),
        ] {
            if !valid {
                return Err(at(field)(
                    "agent name/window must be simple names; launch must be one nonempty line",
                ));
            }
        }
        Ok(Self {
            name: name.into(),
            launch: launch.into(),
            window: window.into(),
            project: None,
            // Spec defaults: Claude +1, Codex −1.
            octave: if name == "codex" { -1 } else { 1 },
            host: Host::Tmux,
            session: None,
        })
    }
}
pub fn simple_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 80
        && !value.starts_with('.')
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
}
/// v9 ticket 26: what a prompt category's name may be.
pub const CATEGORY_NAME_RULE: &str =
    "category names are one line of 1 to 40 characters, not starting or ending with a space";
pub fn category_name(name: &str) -> bool {
    (1..=40).contains(&name.chars().count())
        && name.trim() == name
        && !name.chars().any(char::is_control)
}
/// Environment-variable name rules: a letter or `_`, then letters, digits or `_`.
pub fn variable_name(name: &str) -> bool {
    name.len() <= 64
        && name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}
pub(crate) fn validate_variables(list: &[(String, String)], kind: &str) -> Result<()> {
    if list.len() > 64 {
        return Err(format!("too many {kind} variables").into());
    }
    for (i, (name, value)) in list.iter().enumerate() {
        let field = format!("[{i}].name");
        if !variable_name(name) {
            return Err(at(field)(format!(
                "{kind} variable name {name:?} must be letters, digits and _, not starting with a digit"
            )));
        }
        if value.len() > 4096 || value.chars().any(char::is_control) {
            return Err(at(format!("[{i}].value"))(format!(
                "{kind} variable {name} must be one line without control characters"
            )));
        }
        if let Some(first) = list[..i].iter().position(|(n, _)| n == name) {
            let what = format!("duplicate {kind} variable {name}");
            return Err(clash(format!("[{first}].name"), field, what));
        }
    }
    Ok(())
}
/// A directory field before expansion: one nonempty line.
pub(crate) fn directory_syntax(dir: &str) -> Result<()> {
    if dir.trim().is_empty() || dir.len() > 4096 || dir.chars().any(char::is_control) {
        return Err("directory must be one nonempty line without control characters".into());
    }
    Ok(())
}
/// Replace each `${NAME}` in a directory field with the user variable, else the startup
/// variable. Unknown names are an error (the same answer in every process: no environment
/// fallback); `$X` and `${…}` that is not a plain name stay as written.
pub fn expand(text: &str, config: &Config) -> Result<String> {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        match after.find('}').map(|end| &after[..end]) {
            Some(name) if variable_name(name) => {
                let value = config
                    .vars
                    .iter()
                    .chain(&config.env)
                    .find(|(n, _)| n == name)
                    .map(|(_, v)| v.clone())
                    .ok_or_else(|| format!("unknown variable ${{{name}}}; add it in Settings"))?;
                out.push_str(&value);
                rest = &after[name.len() + 1..];
            }
            _ => {
                out.push_str("${");
                rest = after;
            }
        }
    }
    out.push_str(rest);
    Ok(out)
}
/// Expanded directory field; must be an absolute path (existence is checked where it is used).
pub fn absolute_directory(dir: &str, config: &Config) -> Result<String> {
    directory_syntax(dir)?;
    let expanded = expand(dir, config)?;
    if !Path::new(&expanded).is_absolute()
        || expanded.len() > 4096
        || expanded.chars().any(char::is_control)
    {
        return Err(format!("directory {dir:?} must be an absolute path").into());
    }
    Ok(expanded)
}
/// An action's directory, which may be the current project's: which one that is, is known only
/// when it runs.
pub fn action_directory(dir: &str, config: &Config) -> Result<()> {
    let any = crate::projects::WORDS.map(|word| (word, "/project".to_owned()));
    absolute_directory(&crate::projects::fill(dir, &any), config).map(drop)
}
/// v7.9 ticket 34: `${SELECTION}`, `${CLIPBOARD}` and `${VARLOCK:NAME}` belong to prompt text only, so a save
/// refuses each word in an agent's launch line or folder, the default folder, or a command
/// or its folder (on any control, profile or step sequence). Checked at save, not at load: a
/// file saved before keeps loading. Names allow neither already (`simple_name`).
pub(crate) fn refuse_pasted_words(config: &Config) -> Result<()> {
    use crate::actions::{Step, has_pasted_word};
    let folders = (config.agents.iter().map(|a| &a.launch))
        .chain(config.projects.iter().map(|p| &p.folder))
        .chain(&config.agent_dir);
    let profiles = config.profiles.iter().flat_map(|p| &p.mappings);
    let actions = (config.mappings.iter().chain(profiles))
        .map(|m| &m.action)
        .chain(config.step_sequences.iter().flat_map(|(_, steps)| {
            steps.iter().filter_map(|step| match step {
                Step::Do(action) => Some(action),
                _ => None,
            })
        }));
    let commands: Vec<(&str, &str)> = actions.flat_map(|a| a.commands()).collect();
    let fields =
        (folders.map(String::as_str)).chain(commands.iter().flat_map(|(line, dir)| [*line, *dir]));
    for field in fields {
        if has_pasted_word(field) {
            return Err(crate::actions::PASTED_ONLY_IN_PROMPTS.into());
        }
    }
    Ok(())
}
pub(crate) fn validate_agents(agents: &[Agent]) -> Result<()> {
    if agents.len() > 64 {
        return Err("too many agents".into());
    }
    for (i, agent) in agents.iter().enumerate() {
        Agent::new(&agent.name, &agent.launch, &agent.window).map_err(at(format!("[{i}]")))?;
        if agent.project.as_ref().is_some_and(|p| !simple_name(p)) {
            return Err(at(format!("[{i}].project"))(crate::projects::NAME_RULE));
        }
        crate::status::valid_octave(agent.octave).map_err(at(format!("[{i}].octave")))?;
        if agent.host.backend().bots {
            if !(agent.session.as_deref()).is_some_and(crate::status::valid_id) {
                return Err(at(format!("[{i}].session"))(format!(
                    "agent {}: its session must be an Orca bot's ID",
                    agent.name
                )));
            }
        } else if let Some(id) = &agent.session
            && (!agent.host.backend().workspaces || !crate::status::valid_id(id))
        {
            return Err(at(format!("[{i}].session"))(format!(
                "agent {}: its session must be an Orca session ID, on an Orca agent",
                agent.name
            )));
        }
        match agent.host {
            Host::Orca if !simple_name(&agent.launch) => {
                return Err(at(format!("[{i}].launch"))(format!(
                    "Orca agent {}: its kind must be one simple name (e.g. claude), not a command",
                    agent.name
                )));
            }
            Host::Herdr if !herdr_name(&agent.name) => {
                return Err(at(format!("[{i}].name"))(format!(
                    "herdr agent {}: herdr names are lowercase letters, digits, _ and -",
                    agent.name
                )));
            }
            // The server runs `codex app-server`; launch flags would be dropped, so none.
            Host::AppServer if agent.launch != "codex" => {
                return Err(at(format!("[{i}].launch"))(format!(
                    "app-server agent {}: only a Codex launch (codex, no flags) can run on app-server",
                    agent.name
                )));
            }
            Host::T3 if !crate::t3::valid_launch(&agent.launch) => {
                return Err(at(format!("[{i}].launch"))(format!(
                    "T3 Code agent {}: {}",
                    agent.name,
                    crate::t3::MODEL_RULE
                )));
            }
            _ => {}
        }
        let same = |field: &str, text: fn(&Agent) -> &str| {
            let first = (agents[..i].iter()).position(|a| text(a) == text(agent))?;
            Some((format!("[{first}].{field}"), format!("[{i}].{field}")))
        };
        if let Some((a, b)) = same("name", |a| &a.name).or_else(|| same("window", |a| &a.window)) {
            return Err(clash(
                a,
                b,
                "agent names and tmux windows (Rex sessions) must be unique",
            ));
        }
    }
    Ok(())
}
impl Config {
    /// The push-to-talk shortcut recorded for the selected Dictation app; empty: none.
    pub fn talk_shortcut(&self) -> &[String] {
        match self.dictation {
            Dictation::Flow => &self.flow_shortcut,
            app => self.app_shortcuts.get(&app).map_or(&[], Vec::as_slice),
        }
    }
    /// Records it, for that app alone; empty: clears it.
    pub fn set_talk_shortcut(&mut self, keys: Vec<String>) {
        match self.dictation {
            Dictation::Flow => self.flow_shortcut = keys,
            app if keys.is_empty() => drop(self.app_shortcuts.remove(&app)),
            app => drop(self.app_shortcuts.insert(app, keys)),
        }
    }
    /// Every rule a config keeps, whichever file or screen it came from (v9 ticket 10). A load
    /// and a save both check it; nothing it refuses is ever saved.
    pub fn validate(&self) -> Result<()> {
        self.validate_devices()?;
        self.validate_mappings()?;
        talk_shortcut_valid(Dictation::Flow, &self.flow_shortcut).map_err(at("flow_shortcut"))?;
        app_shortcuts_valid(&self.app_shortcuts).map_err(at("app_shortcuts"))?;
        flow_rules(&self.flow_shortcut).map_err(at("flow_shortcut"))?;
        crate::projects::validate(&self.projects).map_err(at("projects"))?;
        crate::projects::validate_programs(&self.program_projects)?;
        validate_agents(&self.agents).map_err(at("agents"))?;
        // v7.9 ticket 141: app-server and T3 Code run the agent's thread in its folder.
        for (i, agent) in self.agents.iter().enumerate() {
            if !agent.host.backend().turns {
                continue;
            }
            let field = match (&agent.project, &self.agent_dir) {
                (None, Some(_)) => "agent_dir".into(),
                _ => format!("agents[{i}].project"),
            };
            if (self.agent_directory(agent).map_err(at(field.as_str()))?).is_none() {
                return Err(at(field)(format!(
                    "{} agent {} needs a folder; set one in Settings or Agents",
                    agent.host.text(),
                    agent.name
                )));
            }
        }
        validate_variables(&self.env, "startup").map_err(at("env"))?;
        validate_variables(&self.vars, "user").map_err(at("vars"))?;
        self.validate_references()?;
        if self.tmux_app.as_ref().is_some_and(|id| !valid_app_id(id)) {
            return Err(at("tmux_app")("the tmux app must be an app's desktop ID"));
        }
        self.light_patterns.validate().map_err(at("mpk.tempos"))?;
        crate::status::valid_octave(self.light_other).map_err(at("other.octave"))?;
        self.device_lights.validate()?;
        validate_favourites(&self.favourites).map_err(at("favourites"))?;
        validate_sequences(&self.sequences).map_err(at("sequences"))?;
        validate_single_use(&self.single_use).map_err(at("single_use"))?;
        validate_categories(&self.prompt_categories).map_err(at("prompt_categories"))?;
        if !THEMES.contains(&self.look.theme.as_str()) {
            return Err(format!("unknown theme {:?}", self.look.theme).into());
        }
        if (self.look.default_agent == AgentKind::Ollama) != valid_model(&self.look.agent_model) {
            return Err("Ollama needs one model name, and only Ollama has one".into());
        }
        Ok(())
    }
    /// The devices, their idle settings, sound combos and tuning.
    fn validate_devices(&self) -> Result<()> {
        crate::button_devices::validate(&self.button_devices).map_err(at("button_devices"))?;
        validate_devices(&self.midi_devices, self.midi_active.as_ref())?;
        validate_xbox_names(&self.xbox_names).map_err(at("xbox_programs"))?;
        self.idle.validate().map_err(at("idle"))?;
        if self.program_idle.keys().any(|id| !(1..=7).contains(id)) {
            return Err(
                "program idle context must be 1–7; original idle belongs to context 0".into(),
            );
        }
        for (id, idle) in &self.program_idle {
            idle.validate().map_err(at(format!("program_idle.{id}")))?;
        }
        // v7.9 ticket 32: one level per known device, each 1–127.
        let mut named = HashSet::new();
        for (device, level) in &self.hard_levels {
            if !(device == "Akai" || self.midi_devices.contains(device)) || !named.insert(device) {
                return Err(at(format!("hard_press.{device}"))(format!(
                    "hard-press level for {device:?}: not a MIDI device here (or named twice)"
                )));
            }
            if !(1..=127).contains(level) {
                let what = format!("hard-press level for {device}: {level} is not 1–127");
                return Err(at(format!("hard_press.{device}"))(what));
            }
        }
        // v7.8 ticket 25: each sound combo is valid and named once.
        for (i, combo) in self.sound_combos.iter().enumerate() {
            combo.validate().map_err(at(format!("sound_combos[{i}]")))?;
            let first = (self.sound_combos[..i].iter()).position(|c| c.name == combo.name);
            if let Some(first) = first {
                let what = format!("a second sound combo named {}", combo.name);
                let names = [first, i].map(|i| format!("sound_combos[{i}].name"));
                let [first, second] = names;
                return Err(clash(first, second, what));
            }
        }
        for program in 1..=XBOX_PROGRAMS {
            validate_tuning_in(self.tuning_in(program), usize::from(program - 1)).map_err(
                reworded(|e| format!("{}: {e}", xbox_program_name(self, program))),
            )?;
        }
        Ok(())
    }
    /// The Default mappings, the profiles, and what they use.
    fn validate_mappings(&self) -> Result<()> {
        // v7.9 ticket 41: keys belong to an added button device, and to Default only.
        if let Some((i, m)) = (self.mappings.iter().enumerate()).find(|(_, m)| {
            m.context == Context::Buttons
                && m.control.channel <= crate::button_devices::KEYBOARD
                && usize::from(m.control.channel) > self.button_devices.len()
        }) {
            let what = format!("{}: its button device isn't added", m.label);
            return Err(at(format!("mappings[{i}].channel"))(what));
        }
        for (i, m) in self.mappings.iter().enumerate() {
            for code in picked_keys_of(std::iter::once(m.control)) {
                let name = Control::key(crate::button_devices::KEYBOARD, code).label();
                if let Some(why) = crate::button_devices::unpickable(code) {
                    let what = format!("{name} can't be picked: {why}");
                    // A combo's second key is in its id.
                    let own = m.control.message == crate::Message::Key(code);
                    let field = if own { "message" } else { "id" };
                    return Err(at(format!("mappings[{i}].{field}"))(what));
                }
            }
        }
        // v9 ticket 117: any other control may send a picked key, but while that key itself is
        // down the desktop ignores a second press of it.
        for (i, m) in self.mappings.iter().enumerate() {
            for code in picked_keys_of(std::iter::once(m.control)) {
                if sends(&m.action, &m.keys, code, &self.step_sequences, 0) {
                    let key = crate::button_devices::key_name(code);
                    let field = if m.keys.is_empty() { "action" } else { "keys" };
                    return Err(at(format!("mappings[{i}].{field}"))(format!(
                        "{} sends {key} while you hold {key}, so it would never arrive",
                        m.label
                    )));
                }
            }
        }
        for (p, profile) in self.profiles.iter().enumerate() {
            let button = (profile.mappings.iter()).position(|m| m.context == Context::Buttons);
            if let Some(i) = button {
                let name = &profile.name;
                let what = format!("profile {name}: button-device keys are set in Default only");
                return Err(at(format!("profiles[{p}].mappings[{i}].context"))(what));
            }
        }
        layer_button_free(self)?;
        presses_fit(self)?;
        combos_fit(&self.mappings, &self.tuning.layers).map_err(at("mappings"))?;
        for (i, profile) in self.profiles.iter().enumerate() {
            combos_fit(&profile.mappings, &self.tuning.layers)
                .map_err(reworded(|e| format!("profile {}: {e}", profile.name)))
                .map_err(at(format!("profiles[{i}].mappings")))?;
        }
        step_sequences_fit(self)?;
        validate_profiles(&self.profiles).map_err(at("profiles"))?;
        if let Some(Lock::Profile(name)) = &self.lock
            && !self.profiles.iter().any(|p| p.name == *name)
        {
            return Err(at("lock")("the locked profile doesn't exist"));
        }
        for (i, m) in self.mappings.iter().enumerate() {
            let place = |i: usize, field: &str| format!("mappings[{i}]{field}");
            m.validate().map_err(at(place(i, "")))?;
            let first = |same: &dyn Fn(&Mapping) -> bool| {
                (self.mappings[..i].iter()).position(|o| o.context == m.context && same(o))
            };
            if let Some(first) = first(&|o| o.control == m.control) {
                let what = "duplicate control assignment in context";
                return Err(clash(place(first, ""), place(i, ""), what));
            }
            if let Some(first) = first(&|o| o.label == m.label) {
                let what = "duplicate physical label in context";
                return Err(clash(place(first, ".label"), place(i, ".label"), what));
            }
            let source = |m: &Mapping| {
                (
                    m.context,
                    m.control.message,
                    m.control.channel,
                    m.control.id,
                )
            };
            if let Some(first) = first(&|o| source(o) == source(m) && o.input != m.input) {
                let what = "ambiguous source: one emitted control has conflicting input profiles";
                return Err(clash(place(first, ".input"), place(i, ".input"), what));
            }
            if m.input == Input::Piano {
                let lit = (self.mappings.iter().enumerate())
                    .filter(|(_, o)| o.context == m.context)
                    .find_map(|(i, o)| Some(place(i, &format!(".{}", o.feedback.field()?))));
                // The idle setting is in devices.json, so it's named only there.
                let idle = (self.idle_for(m.context).enabled()).then(|| match m.context.number() {
                    0 => "idle".to_owned(),
                    n => format!("program_idle.{n}"),
                });
                if let Some(lit) = idle.or(lit) {
                    let what = "piano context must leave musical feedback unchanged";
                    return Err(clash(lit, place(i, ".input"), what));
                }
            }
        }
        for (place, m) in placed(self) {
            if (m.context.device()).is_some_and(|d| d >= self.midi_devices.len()) {
                let what = "mapping for an unlisted MIDI device";
                return Err(at(format!("{place}.context"))(what));
            }
            if self.tuning.hard_point.is_none() && crate::gamepad::is_hard_trigger(m.control) {
                let what = "tuning: lower the trigger fire point before assigning a hard press";
                return Err(at(format!("{place}.direction"))(what));
            }
            let action = at(format!("{place}.action"));
            // v7 ticket 116: every pad's saved sequence exists in the library.
            if let crate::actions::Action::SavedSequence(name) = &m.action
                && !self.sequences.iter().any(|(n, _)| n == name)
            {
                let what = format!(
                    "{} uses saved sequence {name}, which doesn't exist",
                    m.control.label()
                );
                return Err(action(what.into()));
            }
            // What is saved is the action's own words, so they must read back as the action.
            let words = m.action.encode();
            match crate::actions::Action::parse(&words) {
                Err(error) => return Err(action(error)),
                Ok(read) if read != m.action => {
                    let what = format!("{}: {words} doesn't read back the same", m.label);
                    return Err(action(what.into()));
                }
                Ok(_) => {}
            }
        }
        Ok(())
    }
    /// The agent's working directory: its project's, else the Settings default, expanded and
    /// absolute. None keeps the earlier behavior (tmux's own default). A project that is gone is
    /// an error: the agent never starts somewhere else instead.
    /// An Orca bot has none.
    pub fn agent_directory(&self, agent: &Agent) -> Result<Option<String>> {
        if agent.host.backend().bots {
            return Ok(None);
        }
        if let Some(name) = &agent.project {
            let folder = self.project_folder(name);
            return folder
                .map(Some)
                .map_err(|e| format!("agent {}: {e}", agent.name).into());
        }
        (self.agent_dir.as_ref())
            .map(|dir| absolute_directory(dir, self))
            .transpose()
    }
    /// Every directory field must expand to an absolute path. Command lines are shell lines:
    /// their `${NAME}` is the shell's (user variables are exported to it), so not checked here.
    fn validate_references(&self) -> Result<()> {
        crate::passwords::validate(&self.passwords).map_err(at("passwords"))?;
        let own = (self.projects.iter().enumerate())
            .map(|(i, p)| (format!("projects[{i}].folder"), &p.folder));
        for (place, dir) in (self.agent_dir.iter())
            .map(|dir| ("agent_dir".to_owned(), dir))
            .chain(own)
        {
            absolute_directory(dir, self).map_err(at(place))?;
        }
        for (i, mapping) in self.mappings.iter().enumerate() {
            for (_, dir) in mapping.action.commands() {
                action_directory(dir, self).map_err(at(format!("mappings[{i}].action")))?;
            }
        }
        // v7.8 ticket 25: a control's sound combo exists (so a used one can't be deleted).
        for (place, mapping) in placed(self) {
            if let crate::actions::Action::SoundCombo(name) = &mapping.action
                && !self.sound_combos.iter().any(|c| c.name == *name)
            {
                // The name the user sees ("Bank A Pad 5"), never a raw note number.
                let control = Some(mapping.label.clone())
                    .filter(|l| !l.is_empty())
                    .unwrap_or_else(|| mapping.control.label());
                let what = format!("{control} uses sound combo {name}, which doesn't exist");
                return Err(at(format!("{place}.action"))(what));
            }
        }
        Ok(())
    }
    /// v7.9 ticket 32: the hard-press level of the MIDI device in use (the Akai unless
    /// `midi_active` names another).
    pub fn hard_level(&self) -> u8 {
        let device = self.midi_active.as_deref().unwrap_or("Akai");
        (self.hard_levels.iter())
            .find(|(name, _)| name == device)
            .map_or(crate::HARD_LEVEL, |(_, level)| *level)
    }
    pub fn idle_for(&self, context: Context) -> Settings {
        match context.slot() {
            Some(0) => self.idle,
            slot => (slot.and_then(|slot| self.program_idle.get(&slot)))
                .copied()
                .unwrap_or_default(),
        }
    }
    pub fn set_idle(&mut self, context: Context, settings: Settings) -> Result<()> {
        let slot = context.slot().ok_or("idle feedback requires Program 1–8")?;
        settings.validate()?;
        if slot == 0 {
            self.idle = settings;
        } else if settings.enabled() {
            self.program_idle.insert(slot, settings);
        } else {
            self.program_idle.remove(&slot);
        }
        Ok(())
    }
}

/// Orca's "needs me" as the Orca family builds it: the jump palette, a short wait, its first
/// row (v7 tickets 15 and 98).
pub fn orca_needs_me_steps() -> Vec<crate::actions::Step> {
    use crate::actions::Step;
    vec![
        Step::Keys(vec!["Ctrl".into(), "J".into()]),
        Step::Wait(150),
        Step::Keys(vec!["Ctrl".into(), "1".into()]),
    ]
}

/// Folder sources: absolute, one line, each once, at most 64.
pub fn validate_light_folders(folders: &[(String, i8)]) -> Result<()> {
    if folders.len() > 64 {
        return Err("too many status-light folders".into());
    }
    for (i, (folder, octave)) in folders.iter().enumerate() {
        let field = format!("[{i}].folder");
        if !folder.starts_with('/') || folder.contains(['\t', '\n']) || folder.len() > 4096 {
            let what = format!("status-light folder {folder:?} must be one absolute path");
            return Err(at(field)(what));
        }
        let same = |(f, _): &(String, i8)| f.trim_end_matches('/') == folder.trim_end_matches('/');
        if let Some(first) = folders[..i].iter().position(same) {
            let what = format!("status-light folder {folder} is listed twice");
            return Err(clash(format!("[{first}].folder"), field, what));
        }
        crate::status::valid_octave(*octave).map_err(at(format!("[{i}].octave")))?;
    }
    Ok(())
}

/// v7.7 ticket 194: the main config (`…/vibeconsole/mappings.tsv`, from `config_path`) is
/// the config folder's JSON files; any other path (a preset, a history file) is one TSV file.
fn is_main(path: &Path) -> bool {
    path.file_name().is_some_and(|name| name == "mappings.tsv")
}
/// v7.9 ticket 206: its errors are staged: "file I/O" unless they name a more exact one.
pub fn load_config(path: &Path) -> Result<Config> {
    if is_main(path) {
        crate::config::load(path)
    } else {
        load_file(path)
    }
    .map_err(crate::staged(crate::Stage::FileIo))
}
/// v7.7 ticket 198: a preset: the JSON format (`{`…) or an older TSV one.
fn load_file(path: &Path) -> Result<Config> {
    match fs::read_to_string(path) {
        Ok(text) if text.trim_start().starts_with('{') => {
            crate::config::from_preset(&text).map_err(|e| format!("{}: {e}", path.display()).into())
        }
        _ => exchange::load_tsv(path),
    }
}
/// v7.7 ticket 197: the main config without moving `mappings.tsv`: hooks, read-only
/// commands and actions read it this way; only the session (which holds the owner lock)
/// moves it. Tests that reach the real config path therefore only ever read it.
pub fn read_config(path: &Path) -> Result<Config> {
    match is_main(path) {
        true => crate::config::peek(path),
        false => load_file(path),
    }
}

pub fn load(path: &Path) -> Result<Vec<Mapping>> {
    Ok(load_config(path)?.mappings)
}
pub fn save(path: &Path, mappings: &[Mapping]) -> Result<()> {
    let mut config = load_config(path)?;
    config.mappings = mappings.to_vec();
    save_config(path, &config)
}

/// v7.9 ticket 59: the assignments on Xbox `layer` in every program and app profile, as
/// "Xbox controller, layer 3 Xbox A: F10" (v7.9 ticket 111: with its action). With `clash`, only those whose control is also assigned
/// on layer `clash` of the same program, in the same list (Default or one profile).
pub fn layer_uses(config: &Config, layer: u8, clash: Option<u8>) -> Vec<String> {
    let at =
        |m: &Mapping, l: u8| (m.context.xbox_program()).and_then(|(p, ml)| (ml == l).then_some(p));
    let lists = std::iter::once((String::new(), &config.mappings))
        .chain((config.profiles.iter()).map(|p| (format!("profile {}: ", p.name), &p.mappings)));
    let mut uses = Vec::new();
    for (prefix, list) in lists {
        uses.extend(
            (list.iter())
                .filter(|m| match (at(m, layer), clash) {
                    (Some(p), Some(c)) => list
                        .iter()
                        .any(|o| o.control == m.control && at(o, c) == Some(p)),
                    (found, None) => found.is_some(),
                    (None, _) => false,
                })
                .map(|m| {
                    format!(
                        "{prefix}{} {}: {}",
                        program_label(m.context),
                        m.name(None),
                        m.action_label()
                    )
                }),
        );
    }
    uses
}
/// v7.9 ticket 59: removes Xbox layer `layer` (2–8) and its button. Its assignments, in every
/// program and app profile, move to layer `to` (numbered as before the removal), replacing
/// what that layer has on the same control, or are cleared (`None`). The layers above move
/// down one, keeping their buttons and assignments. The caller saves (and validates) once.
pub fn remove_layer(config: &mut Config, layer: u8, to: Option<u8>) -> Result<()> {
    let n = config.tuning.layers.len() + 1;
    if !(2..=n).contains(&usize::from(layer))
        || to.is_some_and(|t| t == layer || !(1..=n).contains(&usize::from(t)))
    {
        return Err(format!("layer {layer}: no such layer to remove (or to move to)").into());
    }
    config.tuning.layers.remove(usize::from(layer) - 2);
    let down = |l: u8| if l > layer { l - 1 } else { l };
    let fix = |list: &mut Vec<Mapping>| {
        if let Some(to) = to {
            let moving = (list.iter())
                .filter_map(|m| {
                    let (p, l) = m.context.xbox_program()?;
                    (l == layer).then_some((p, m.control))
                })
                .collect::<Vec<_>>();
            list.retain(|m| {
                !m.context
                    .xbox_program()
                    .is_some_and(|(p, l)| l == to && moving.contains(&(p, m.control)))
            });
        }
        list.retain_mut(|m| match m.context.xbox_program() {
            Some((p, l)) if l == layer => {
                to.map(|t| m.context = Context::xbox(p, down(t))).is_some()
            }
            Some((p, l)) => {
                m.context = Context::xbox(p, down(l));
                true
            }
            None => true,
        });
    };
    fix(&mut config.mappings);
    for profile in &mut config.profiles {
        fix(&mut profile.mappings);
    }
    Ok(())
}

/// A layer button can keep one tap in its program's normal layer. The checks for
/// hold, double-tap and combo assignments name those gestures separately.
pub fn check_layer_tap(mapping: &Mapping, layers: &[u8]) -> Result<()> {
    let Some(layer) = crate::gamepad::layer_of(mapping.control, layers) else {
        return Ok(());
    };
    if crate::gamepad::press_of(mapping.control).is_some()
        || crate::gamepad::combo_buttons(mapping.control).is_some()
    {
        return Ok(());
    }
    let first = (mapping.context.xbox_program()).is_some_and(|(_, layer)| layer == 1);
    let field = if !first || mapping.control.direction != 0 {
        "id"
    } else if !matches!(mapping.behavior, Behavior::Tap | Behavior::Trigger) {
        "behavior"
    } else if mapping.risky {
        "risky"
    } else {
        return Ok(());
    };
    Err(at(field)(format!(
        "{} is the layer {layer} button, but it is assigned in {}: choose a Layer 1 tap that doesn't require a hold",
        Control::button(mapping.control.id).label(),
        program_label(mapping.context),
    )))
}

/// Assignments must belong to layers that exist and leave the layer buttons usable.
fn layer_button_free(config: &Config) -> Result<()> {
    let layers = &config.tuning.layers;
    let names = (config.mappings.iter().map(|_| None)).chain(
        (config.profiles.iter()).flat_map(|p| p.mappings.iter().map(move |_| Some(&p.name))),
    );
    for ((place, mapping), profile) in placed(config).zip(names) {
        if mapping
            .context
            .xbox_program()
            .is_some_and(|(_, layer)| usize::from(layer) > layers.len() + 1)
        {
            return Err(at(format!("{place}.context"))(format!(
                "{} {} has an assignment, but that layer has no layer button",
                program_label(mapping.context),
                mapping.control.label()
            )));
        }
        (check_layer_tap(mapping, layers))
            .map_err(reworded(|error| match profile {
                Some(name) => format!("{error} (profile {name})"),
                None => error.to_string(),
            }))
            .map_err(at(place))?;
    }
    Ok(())
}

/// v9 ticket 06: an entry is another app's recorded shortcut, never Flow's or an empty one.
pub fn app_shortcuts_valid(
    shortcuts: &std::collections::BTreeMap<Dictation, Vec<String>>,
) -> Result<()> {
    for (app, keys) in shortcuts {
        if *app == Dictation::Flow || keys.is_empty() {
            let name = app.name();
            return Err(format!("{name} push-to-talk shortcut: has no place here").into());
        }
        talk_shortcut_valid(*app, keys)?;
    }
    Ok(())
}
/// v7.9 ticket 33: an app's push-to-talk shortcut is none, or keys as a shortcut saves them
/// (no mouse buttons or wheel: it is held on the keyboard).
pub fn talk_shortcut_valid(app: Dictation, keys: &[String]) -> Result<()> {
    if keys.is_empty() {
        return Ok(());
    }
    if parse_shortcut(&keys.join("+"))? != keys
        || keys.iter().any(|k| MOUSE_KEYS.iter().any(|(m, _)| m == k))
    {
        return Err(format!(
            "{} push-to-talk shortcut {:?}: keyboard keys only, as Select keys names them",
            app.name(),
            keys.join("+")
        )
        .into());
    }
    Ok(())
}
/// v7.9 ticket 252: Wispr Flow's own rules for a shortcut (docs.wisprflow.ai "Supported &
/// unsupported keyboard hotkey shortcuts", 11 Dec 2026): "Shortcut must include a modifier key
/// or a valid mouse button", "Shortcut must contain 3 or fewer keys", "Shortcut cannot contain
/// both left and right version of the same key"; Caps Lock alone "is accepted only for Push to
/// talk". Mouse buttons are already refused here (the shortcut is held on the keyboard).
pub fn flow_rules(keys: &[String]) -> Result<()> {
    let modifiers = &NAMED_KEYS[..8];
    let why = if keys.len() > 3 {
        "Flow takes at most three keys"
    } else if !keys.is_empty()
        && keys != ["CapsLock"]
        && !keys.iter().any(|k| modifiers.contains(&k.as_str()))
    {
        "Flow needs a modifier (Ctrl, Shift, Alt or Super), or Caps Lock alone"
    } else if (modifiers[..4].iter())
        .any(|m| keys.iter().any(|k| k == m) && keys.contains(&format!("Right{m}")))
    {
        "Flow can't take the left and right version of one key"
    } else {
        return Ok(());
    };
    Err(format!(
        "Wispr Flow push-to-talk shortcut {:?}: {why}",
        keys.join("+")
    )
    .into())
}

/// v7.9 ticket 27: a button's hold and double-tap fit its tap. Not on a layer button. The
/// tap of a button with either is sent as one quick press after the decision, so a saved tap
/// that holds its keys or needs the one-second hold (risky) is refused, naming the button.
/// (A built-in default tap is sent as one quick press too.)
fn presses_fit(config: &Config) -> Result<()> {
    let profiles = (config.profiles.iter().enumerate()).map(|(i, p)| {
        (
            format!("profiles[{i}].mappings"),
            Some(&p.name),
            &p.mappings,
        )
    });
    let lists = std::iter::once(("mappings".to_owned(), None, &config.mappings)).chain(profiles);
    for (rows, profile, list) in lists {
        for (i, m) in list.iter().enumerate() {
            let field = |i: usize, name: &str| format!("{rows}[{i}].{name}");
            let Some(press) = crate::gamepad::press_of(m.control) else {
                continue;
            };
            let button = crate::gamepad::with_press(m.control, crate::gamepad::Press::Tap);
            let what = match press {
                crate::gamepad::Press::Hold => "hold",
                _ => "double-tap",
            };
            // Ticket 292: a CC's tap is the pedal's only (a knob turning up is direction 1 too).
            let tap_at = list.iter().position(|t| {
                t.context == m.context
                    && t.control == button
                    && (t.control.message != crate::Message::Cc || t.input == Input::Pedal)
            });
            let tap = tap_at.map(|i| &list[i]);
            // v7.9 ticket 286: a CC alone can't tell a pedal from a knob, so a pedal is named
            // by its tap's saved label, or its press's label without the press.
            let name = match (button.message, tap) {
                (crate::Message::Cc, Some(tap)) => tap.label.clone(),
                (crate::Message::Cc, None) => (m.label.strip_suffix(&format!(" {what}")))
                    .unwrap_or(&m.label)
                    .to_owned(),
                _ => String::new(),
            };
            // Labels are validated after this check: never name nothing.
            let name = if name.is_empty() {
                button.label()
            } else {
                name
            };
            let place = match profile {
                Some(name) => format!("{} (profile {name})", program_label(m.context)),
                None => program_label(m.context),
            };
            // v7.9 ticket 272: a CC's hold or double-tap is a pedal's: no knob or joystick may
            // share its CC there (Motion would read the CC as one or the other).
            if m.control.message == crate::Message::Cc
                && let Some(other) = list.iter().position(|o| {
                    o.context == m.context
                        && o.input != Input::Pedal
                        && o.control.message == crate::Message::Cc
                        && (o.control.channel, o.control.id) == (m.control.channel, m.control.id)
                })
            {
                let what = format!(
                    "{name}'s {what} is on CC{}, but {} uses that CC ({place}): remove the {what} first",
                    m.control.id, list[other].label
                );
                return Err(clash(field(other, "id"), field(i, "id"), what));
            }
            // v7.9 ticket 33: a double press belongs to Flow's own hands-free mode.
            if press == crate::gamepad::Press::Double
                && m.action == crate::actions::Action::HoldToTalk
            {
                return Err(at(field(i, "action"))(format!(
                    "{}: Hold to talk can't be a double-tap: Wispr Flow takes a double press as hands-free ({place})",
                    name
                )));
            }
            if press == crate::gamepad::Press::Double
                && matches!(
                    m.action,
                    crate::actions::Action::OpenWhisprAssistant
                        | crate::actions::Action::TellAgent { .. }
                )
            {
                return Err(at(field(i, "action"))(format!(
                    "{name}: Tell an agent needs a held control ({place})"
                )));
            }
            if crate::gamepad::is_layer_key(button, &config.tuning.layers) {
                return Err(at(field(i, "direction"))(format!(
                    "{name} is a layer button: it takes no {what} ({place})"
                )));
            }
            let Some(tap) = tap_at else {
                continue;
            };
            let with_tap =
                |name, what: String| clash(field(tap, name), field(i, "direction"), what);
            let tap = &list[tap];
            if tap.behavior == Behavior::Hold {
                return Err(with_tap(
                    "behavior",
                    format!(
                        "{} holds its keys while pressed ({}), so it can't also have a {what} ({place}): change its press to tap or remove the {what}",
                        name,
                        tap.action_label()
                    ),
                ));
            }
            if tap.risky {
                return Err(with_tap(
                    "risky",
                    format!(
                        "{}'s press needs the one-second hold, so it can't also have a {what} ({place}): put the risky action on the hold",
                        name
                    ),
                ));
            }
        }
    }
    Ok(())
}

pub(crate) fn combos_fit(mappings: &[Mapping], layers: &[u8]) -> Result<()> {
    for (i, m) in mappings.iter().enumerate() {
        let Some(buttons) = crate::gamepad::combo_buttons(m.control) else {
            continue;
        };
        if !m.context.xbox_program().is_some() && m.context != Context::Buttons {
            let what = format!("{} needs an Xbox program layer", m.control.label());
            return Err(at(format!("[{i}].context"))(what));
        }
        // A combo's first button is its id, the second its direction.
        if let Some((button, field)) = (buttons.into_iter().zip(["id", "direction"]))
            .find(|(b, _)| b.message == crate::Message::Button && layers.contains(&b.id))
        {
            return Err(at(format!("[{i}].{field}"))(format!(
                "{} is a layer button: it takes no combo ({} in {})",
                button.label(),
                m.control.label(),
                program_label(m.context)
            )));
        }
    }
    Ok(())
}

pub(crate) fn validate_favourites(favourites: &[String]) -> Result<()> {
    if favourites.len() > 1024 {
        return Err("too many favourites".into());
    }
    for (i, key) in favourites.iter().enumerate() {
        if key.is_empty() || key.len() > 200 || key.chars().any(char::is_control) {
            return Err(at(format!("[{i}]"))(format!("invalid favourite {key:?}")));
        }
        if let Some(first) = favourites[..i].iter().position(|f| f == key) {
            let what = format!("favourite {key} listed twice");
            return Err(clash(format!("[{first}]"), format!("[{i}]"), what));
        }
    }
    Ok(())
}

/// v7.9 ticket 15: the prompts used once, each a prompt name in the prompts folder, once.
pub(crate) fn validate_single_use(prompts: &[String]) -> Result<()> {
    for (i, name) in prompts.iter().enumerate() {
        if !simple_name(name) {
            return Err(at(format!("[{i}]"))(format!(
                "{name:?} isn't a prompt name"
            )));
        }
        if let Some(first) = prompts[..i].iter().position(|p| p == name) {
            let what = format!("names prompt {name} twice");
            return Err(clash(format!("[{first}]"), format!("[{i}]"), what));
        }
    }
    Ok(())
}
/// v9 ticket 26: each category a name (one line, at most 40 characters, once) and its
/// prompts, each a prompt name in at most one category.
pub(crate) fn validate_categories(categories: &[(String, Vec<String>)]) -> Result<()> {
    let mut seen = HashMap::new();
    for (i, (name, prompts)) in categories.iter().enumerate() {
        let field = format!("[{i}].name");
        if !category_name(name) {
            return Err(at(field)(format!("name: {CATEGORY_NAME_RULE}")));
        }
        if let Some(first) = categories[..i].iter().position(|(n, _)| n == name) {
            let what = format!("name: names category {name} twice");
            return Err(clash(format!("[{first}].name"), field, what));
        }
        for (p, prompt) in prompts.iter().enumerate() {
            let field = format!("[{i}].prompts[{p}]");
            if !simple_name(prompt) {
                let what = format!("prompts: {prompt:?} isn't a prompt name");
                return Err(at(field)(what));
            }
            if let Some(first) = seen.insert(prompt, field.clone()) {
                let what = "prompts: a prompt is in one category at most";
                return Err(clash(first, field, what));
            }
        }
    }
    Ok(())
}

fn app_server_pastes(config: &Config) -> Vec<(&str, &str)> {
    use crate::actions::{Action, Step, Target};
    fn collect<'a>(action: &'a Action, agents: &[Agent], found: &mut Vec<(&'a str, &'a str)>) {
        match action {
            Action::Prompt {
                file,
                target: Target::Agent(name),
                enter: false,
            }
            | Action::PromptOwn {
                file,
                target: Target::Agent(name),
                enter: false,
                ..
            } if agents
                .iter()
                .any(|agent| agent.name == *name && !agent.host.leaves_enter_off()) =>
            {
                found.push((file, name));
            }
            Action::Choice(actions) | Action::PromptSequence(actions) => {
                for action in actions {
                    collect(action, agents, found);
                }
            }
            Action::Sequence(steps) | Action::PressSequence(steps) => {
                for step in steps {
                    if let Step::Do(action) = step {
                        collect(action, agents, found);
                    }
                }
            }
            _ => {}
        }
    }
    let actions = config
        .mappings
        .iter()
        .chain(config.profiles.iter().flat_map(|p| &p.mappings))
        .map(|mapping| &mapping.action)
        .chain(config.sequences.iter().flat_map(|(_, actions)| actions))
        .chain(
            config
                .step_sequences
                .iter()
                .flat_map(|(_, steps)| steps)
                .filter_map(|step| {
                    if let Step::Do(action) = step {
                        Some(action)
                    } else {
                        None
                    }
                }),
        );
    let mut found = Vec::new();
    for action in actions {
        collect(action, &config.agents, &mut found);
    }
    found
}

pub(crate) fn refuse_app_server_paste(config: &Config, existing: Option<&Path>) -> Result<()> {
    let mut invalid = app_server_pastes(config);
    if !invalid.is_empty()
        && let Some(path) = existing
    {
        // Legacy mappings stay editable. A new paste-only delivery is refused on save.
        let before = read_config(path)?;
        for old in app_server_pastes(&before) {
            if let Some(index) = invalid.iter().position(|item| *item == old) {
                invalid.swap_remove(index);
            }
        }
    }
    if let Some((file, name)) = invalid.first() {
        return Err(format!(
            "prompt {file}: {name} takes a prompt only as a whole turn and requires Paste and Enter"
        )
        .into());
    }
    Ok(())
}

/// Whether an action presses key `code` on its own (a shortcut's keys are the mapping's).
fn sends(
    action: &crate::actions::Action,
    keys: &[String],
    code: u16,
    library: &[(String, Vec<crate::actions::Step>)],
    depth: usize,
) -> bool {
    use crate::actions::{Action, Step};
    let alone = |keys: &[String]| matches!(keys, [key] if crate::keyboard::key_code(key).is_ok_and(|k| k.0 == code));
    match action {
        Action::Shortcut => alone(keys),
        Action::Media(media) => media.key().0 == code,
        Action::Sequence(steps) | Action::PressSequence(steps) | Action::OrcaKeys(steps) => {
            steps.iter().any(|step| match step {
                Step::Keys(keys) => alone(keys),
                Step::Do(action) => sends(action, &[], code, library, depth),
                Step::Run(name) if depth < 16 => (library.iter())
                    .find(|(n, _)| n == name)
                    .is_some_and(|(_, steps)| {
                        sends(
                            &Action::Sequence(steps.clone()),
                            &[],
                            code,
                            library,
                            depth + 1,
                        )
                    }),
                _ => false,
            })
        }
        _ => false,
    }
}

/// v7.7 ticket 163: `history/` beside the config: the files saves replaced, at most ten.
pub fn history_dir(path: &Path) -> PathBuf {
    path.with_file_name("history")
}
/// How many replaced files history keeps.
pub const HISTORY: usize = 10;
/// v7.7 ticket 163: history, newest first: (file, seconds since 1970 when it was replaced).
/// Since ticket 197 an entry is `<stamp>.json` (the files one save replaced); older
/// `<stamp>.tsv` entries (a whole `mappings.tsv`) still count and load.
pub fn history(path: &Path) -> Vec<(PathBuf, u64)> {
    history_in(&history_dir(path))
}
pub(crate) fn history_in(dir: &Path) -> Vec<(PathBuf, u64)> {
    let mut entries = fs::read_dir(dir)
        .map(|dir| {
            dir.filter_map(|e| e.ok())
                .filter_map(|e| {
                    let name = e.file_name().to_string_lossy().into_owned();
                    let stamp = name
                        .strip_suffix(".json")
                        .or_else(|| name.strip_suffix(".tsv"))?;
                    let nanos = stamp.parse::<u128>().ok()?;
                    Some((e.path(), (nanos / 1_000_000_000) as u64))
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    entries.sort_by(|a, b| b.0.file_stem().cmp(&a.0.file_stem()));
    entries
}
/// v7.7 ticket 163: put the setup back to before a history entry's save: each newer entry
/// is undone first, the result validated in full like a load, then saved atomically (so
/// the restore lands in history and can itself be undone).
pub fn restore(path: &Path, from: &Path) -> Result<()> {
    let earlier = config_before_history(path, from, &load_config(path)?)?;
    crate::config::save_renaming(path, &earlier.config, &earlier.renames).map(|_| ())
}

/// Resolve a history restore so callers can check the resulting setup before saving it.
/// The renames are every step's on the way, newest first (v9 ticket 130).
pub fn config_before_history(
    path: &Path,
    from: &Path,
    current: &Config,
) -> Result<crate::config::Earlier> {
    let (mut config, mut renames) = (current.clone(), crate::config::Renames::default());
    for (entry, _) in history(path) {
        let step =
            crate::config::before(&entry, &config).map_err(|e| format!("{e}; nothing restored"))?;
        config = step.config;
        renames.prompts.extend(step.renames.prompts);
        renames.projects.extend(step.renames.projects);
        if entry == from {
            return Ok(crate::config::Earlier { config, renames });
        }
    }
    Err("history: that save is no longer in history; nothing restored".into())
}
/// v7.7 ticket 163: what changed from `older` to `newer`, in control names:
/// `Bank A Pad 5 → Orca IDE`, `+2 more`, or `settings` when no mapping changed.
pub fn change_summary(older: &Config, newer: &Config) -> String {
    let key = |m: &Mapping| (m.context, m.control);
    let mut changes = newer
        .mappings
        .iter()
        .filter(|m| !older.mappings.contains(m))
        .map(|m| format!("{} → {}", m.name(None), m.action_label()))
        .collect::<Vec<_>>();
    changes.extend(
        older
            .mappings
            .iter()
            .filter(|m| !newer.mappings.iter().any(|n| key(n) == key(m)))
            .map(|m| format!("{} → removed", m.name(None))),
    );
    match changes.len() {
        0 => "settings".into(),
        1 => changes.remove(0),
        n => format!("{} +{} more", changes[0], n - 1),
    }
}

/// v7.9 ticket 206: its errors are staged: "config save" unless they name a more exact one
/// (the rule check's "validation", another process's change as "file I/O").
pub fn save_config(path: &Path, config: &Config) -> Result<()> {
    if is_main(path) {
        crate::config::save(path, config)
    } else {
        crate::config::save_preset(path, config)
    }
    .map_err(crate::staged(crate::Stage::ConfigSave))
}
#[cfg(test)]
mod tests {
    use std::path::Path;

    #[test]
    fn config_path_uses_a_temporary_directory_without_a_test_desktop() {
        let expected = std::env::temp_dir()
            .join(format!("vibeconsole-test-config-{}", std::process::id()))
            .join("config/vibeconsole/mappings.tsv");
        assert_eq!(super::config_path().unwrap(), expected);
        assert_eq!(
            std::thread::spawn(|| super::config_path().unwrap())
                .join()
                .unwrap(),
            expected
        );
    }

    #[test]
    fn saving_a_paste_only_prompt_to_app_server_names_the_agent_and_writes_nothing() {
        use super::*;
        use crate::actions::{Action, Target};
        let folder = std::env::temp_dir().join(format!(
            "vibeconsole-app-server-paste-{}",
            std::process::id()
        ));
        let path = folder.join("mappings.tsv");
        let mut agent = Agent::new("work", "codex", "work").unwrap();
        agent.host = Host::AppServer;
        agent.project = Some("work".into());
        let mut config = Config {
            agents: vec![agent],
            projects: vec![crate::projects::Project::new(
                "work",
                &folder.to_string_lossy(),
            )],
            ..Config::default()
        };
        save_config(&path, &config).unwrap();
        let before = config_bytes(&path);
        let control = Control::from_note(10, 36).unwrap();
        let prompt = |enter| Action::Prompt {
            file: "review".into(),
            target: Target::Agent("work".into()),
            enter,
        };
        config
            .mappings
            .push(Mapping::new_action(control, Input::Pad, prompt(false)).unwrap());
        let error = save_config(&path, &config).unwrap_err().to_string();
        assert!(
            error.contains("work takes a prompt only as a whole turn")
                && error.contains("Paste and Enter"),
            "{error}"
        );
        assert_eq!(config_bytes(&path), before);
        config.mappings[0].action = prompt(true);
        save_config(&path, &config).unwrap();
        assert_eq!(load_config(&path).unwrap(), config);

        // An older invalid assignment can still be loaded and corrected.
        config.agents[0].host = Host::Tmux;
        config.mappings[0].action = prompt(false);
        save_config(&path, &config).unwrap();
        let agents = path.with_file_name("agents.json");
        let mut old: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&agents).unwrap()).unwrap();
        old["agents"][0]["host"] = "app-server".into();
        std::fs::write(&agents, serde_json::to_vec(&old).unwrap()).unwrap();
        let mut legacy = crate::config::reload(&path).unwrap();
        legacy.look.theme = "Gruvbox Dark".into();
        save_config(&path, &legacy).unwrap();
        assert_eq!(load_config(&path).unwrap(), legacy);
        std::fs::remove_dir_all(folder).unwrap();
    }
    /// The saved config as TSV records, rebuilt from the JSON files (v7.7 ticket 197:
    /// `mappings.tsv` is no longer written), for tests that look for a record.
    fn saved_text(path: &Path) -> String {
        crate::exchange::serialize_config(&super::load_config(path).unwrap()).unwrap()
    }
    /// Every config file's bytes: equal before and after means nothing was saved.
    fn config_bytes(path: &Path) -> Vec<u8> {
        crate::config::FILES
            .iter()
            .flat_map(|f| std::fs::read(path.with_file_name(f)).unwrap_or_default())
            .collect()
    }
    /// v7.9 ticket 08: clearing a prompt's uses saves a config that loads with no dangling
    /// reference: a saved sequence left with no steps goes, with the pad that used it (a
    /// dangling saved-sequence name is still refused at load).
    #[test]
    fn cleared_prompt_uses_round_trip_without_dangling_references() {
        use super::*;
        use crate::actions::{Action, Target};
        let dir = std::env::temp_dir().join(format!("vibeconsole-uses-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mappings.tsv");
        let review = Action::Prompt {
            file: "review".into(),
            target: Target::Agent("claude".into()),
            enter: true,
        };
        let pad = |note| Control::from_note(10, note).unwrap();
        let mut config = Config {
            sequences: vec![("solo".into(), vec![review.clone()])],
            mappings: vec![
                Mapping::new_action(pad(36), Input::Pad, Action::SavedSequence("solo".into()))
                    .unwrap(),
            ],
            ..Config::default()
        };
        save_config(&path, &config).unwrap();
        let names = |a: &Action| a.prompt_files().contains(&"review");
        assert_eq!(
            uses_of(&config, None, &names),
            [
                "Program 1 Note ch10 #36 (Program 1 unverified)",
                "sequence solo step 1"
            ]
        );
        let mut dangling = config.clone();
        dangling.sequences.clear();
        let refused = save_config(&path, &dangling).unwrap_err().to_string();
        assert!(refused.contains("which doesn't exist"), "{refused}"); // still refused
        clear_uses(&mut config, &names).unwrap();
        save_config(&path, &config).unwrap();
        let loaded = load_config(&path).unwrap();
        assert!(
            loaded.mappings.is_empty() && loaded.sequences.is_empty(),
            "{loaded:?}"
        );
        assert!(uses_of(&loaded, None, &names).is_empty());
        fs::remove_dir_all(dir).unwrap();
    }

    /// v7.7 ticket 147: no AI reply may hold a terminal command (also inside a sequence) or
    /// a risky action; plain shortcuts pass; the request says so.
    #[test]
    fn ai_replies_never_carry_commands_or_risky_actions() {
        use super::*;
        use crate::actions::Action;
        let pad = Control::from_note(10, 36).unwrap();
        let plain = Mapping::new(pad, "Ctrl+T", "tap").unwrap();
        assert!(refuse_risky(std::slice::from_ref(&plain)).is_ok());
        let mut risky = plain.clone();
        risky.risky = true;
        assert!(
            refuse_risky(&[risky])
                .unwrap_err()
                .to_string()
                .contains("a risky action")
        );
        let action = Action::parse("command:dev:/tmp:sudo dnf update").unwrap();
        let mut command = Mapping::new_action(pad, Input::Pad, action).unwrap();
        command.label = "Bank A Pad 1".into();
        let error = refuse_risky(&[command]).unwrap_err().to_string();
        assert!(
            error.contains("Bank A Pad 1 would run a terminal command"),
            "{error}"
        );
        let devices = profile_devices(&Config::default(), Context::akai(0), None);
        let request = profile_request("firefox", "", &devices).unwrap();
        assert!(
            request.contains("Terminal commands (`command:`) and risky actions are not available")
        );
    }

    /// v7.7 ticket 163: every save keeps the files it replaced (ticket 197: as one JSON
    /// step); restoring the newest puts the previous save back byte for byte and is itself in history (undo the undo); a file
    /// that doesn't load is refused and changes nothing; ten are kept; the summary names the
    /// control and its new action.
    #[test]
    fn history_undo_restores_byte_for_byte_and_keeps_ten() {
        use super::*;
        let dir = std::env::temp_dir().join(format!("vibeconsole-history-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mappings.tsv");
        let pad = Control::from_note(10, 40).unwrap();
        let mut config = Config::default();
        save_config(&path, &config).unwrap();
        assert!(history(&path).is_empty(), "nothing replaced yet");
        let before = config_bytes(&path);
        let mut mapping = Mapping::new(pad, "Ctrl+T", "tap").unwrap();
        mapping.label = "Bank A Pad 5".into();
        config.mappings.push(mapping);
        save_config(&path, &config).unwrap();
        let after = config_bytes(&path);
        let (newest, _) = history(&path).remove(0);
        let older = crate::config::before(&newest, &config).unwrap().config;
        assert_eq!(
            older,
            Config::default(),
            "the step holds what the save replaced"
        );
        assert_eq!(
            change_summary(&older, &config),
            format!("{} → Ctrl+T", config.mappings[0].name(None))
        );
        assert_eq!(
            change_summary(&config, &older),
            format!("{} → removed", config.mappings[0].name(None))
        );

        restore(&path, &newest).unwrap();
        assert_eq!(config_bytes(&path), before, "undo: byte for byte");
        let (redo, _) = history(&path).remove(0);
        restore(&path, &redo).unwrap();
        assert_eq!(config_bytes(&path), after, "the undo was itself undoable");

        let bad = dir.join("history/00000000000000000001.tsv");
        fs::write(&bad, "not a config").unwrap();
        assert!(
            restore(&path, &bad)
                .unwrap_err()
                .to_string()
                .contains("nothing restored")
        );
        assert_eq!(config_bytes(&path), after);
        for n in 0..12 {
            config.tuning.dead_zone = n;
            save_config(&path, &config).unwrap();
        }
        assert_eq!(history(&path).len(), HISTORY);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn agents_and_prompt_mapping_round_trip_while_old_config_migrates() {
        use super::*;
        use crate::exchange::*;
        let mut config = parse_config("vibeconsole-mappings-v7\nidle\t-\t-\t-\nprogram-idle\t1\t-\t-\t-\nprogram-idle\t2\t-\t-\t-\nprogram-idle\t3\t-\t-\t-\nprogram-idle\t4\t-\t-\t-\nprogram-idle\t5\t-\t-\t-\nprogram-idle\t6\t-\t-\t-\nprogram-idle\t7\t-\t-\t-\nstart-flow\ton\n").unwrap();
        assert_eq!(
            config
                .agents
                .iter()
                .map(|a| a.name.as_str())
                .collect::<Vec<_>>(),
            ["claude", "codex"]
        );
        config.agents.push(
            Agent::new(
                "claude-yolo",
                "claude --dangerously-skip-permissions",
                "claude-yolo",
            )
            .unwrap(),
        );
        config.mappings.push(
            Mapping::new_action(
                Control::from_note(10, 36).unwrap(),
                Input::Pad,
                crate::actions::Action::Prompt {
                    file: "review".into(),
                    target: crate::actions::Target::Agent("claude-yolo".into()),
                    enter: true,
                },
            )
            .unwrap(),
        );
        let dir =
            std::env::temp_dir().join(format!("vibeconsole-agents-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mappings.tsv");
        save_config(&path, &config).unwrap();
        assert_eq!(load_config(&path).unwrap(), config);
        config.mappings.push(
            Mapping::new_action(
                Control::from_note(10, 37).unwrap(),
                Input::Pad,
                crate::actions::Action::Sequence(vec![
                    crate::actions::Step::Agent("claude".into()),
                    crate::actions::Step::Wait(3000),
                    crate::actions::Step::Keys(vec!["Enter".into()]),
                ]),
            )
            .unwrap(),
        );
        config.mappings[0].risky = true;
        save_config(&path, &config).unwrap();
        assert!(saved_text(&path).contains("\trisky\t-\n"));
        assert_eq!(load_config(&path).unwrap(), config);
        let cc = Control {
            channel: 1,
            id: 70,
            message: crate::Message::Cc,
            direction: 1,
        };
        let mut knob = Mapping::new(cc, "Shift", "pulse").unwrap();
        knob.input = Input::Knob { step: 4 };
        knob.validate().unwrap();
        knob.risky = true;
        assert!(knob.validate().is_err());
        config.agents[2].window = "claude".into();
        assert!(save_config(&path, &config).is_err());
        assert_ne!(load_config(&path).unwrap(), config);
        fs::remove_dir_all(dir).unwrap();
    }
    use super::*;
    use crate::exchange::*;
    use crate::feedback::Octave;

    #[test]
    fn flow_startup_defaults_on_and_round_trips_off() {
        let mut old = "vibeconsole-mappings-v5\nidle\t-\t-\t-\n".to_owned();
        for context in 1..8 {
            old.push_str(&format!("program-idle\t{context}\t-\t-\t-\n"));
        }
        assert!(parse_config(&old).unwrap().start_flow);
        let config = Config {
            start_flow: false,
            ..Config::default()
        };
        let dir =
            std::env::temp_dir().join(format!("vibeconsole-flow-config-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mappings.tsv");
        save_config(&path, &config).unwrap();
        assert_eq!(load_config(&path).unwrap(), config);
        let text = saved_text(&path);
        assert!(text.contains("start-flow\toff\n"));
        assert!(parse_config(&text.replace("start-flow\toff", "start-flow\tmaybe")).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn captured_programs_name_pads_knobs_and_fall_back_to_raw_identity() {
        let capture = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../testdata/mpk-mini3-programs.hex"
        ));
        // Line 0 is RAM; lines 1–8 are stored Programs 1–8 (contexts 0–7).
        let program = |context: Context| {
            let line = capture.lines().filter(|l| !l.starts_with('#'));
            let payload: crate::feedback::Payload = line
                .clone()
                .nth(usize::from(context.number()) + 1)
                .unwrap()
                .split_whitespace()
                .map(|b| u8::from_str_radix(b, 16).unwrap())
                .collect::<Vec<_>>()
                .try_into()
                .unwrap();
            (context, payload)
        };
        let note = |channel, id| Control::note(channel, id).unwrap();
        let name =
            |control, context, p: &(Context, _)| control_name(control, None, context, Some(p));
        let cc = |id, direction| Control {
            channel: 1,
            id,
            message: crate::Message::Cc,
            direction,
        };
        // Live cross-checks recorded in archive/tickets/01-physical-control-names.md.
        let (p1, p2, p4) = (
            program(Context::akai(0)),
            program(Context::akai(1)),
            program(Context::akai(3)),
        );
        assert_eq!(name(note(1, 21), Context::akai(1), &p2), "Bank A Pad 1");
        assert_eq!(name(note(1, 29), Context::akai(1), &p2), "Bank B Pad 1");
        assert_eq!(name(note(2, 5), Context::akai(0), &p1), "Bank A Pad 1");
        assert_eq!(name(note(10, 37), Context::akai(3), &p4), "Bank A Pad 1");
        assert_eq!(name(cc(70, 1), Context::akai(3), &p4), "Knob 1 increase");
        assert_eq!(name(cc(72, -1), Context::akai(3), &p4), "Knob 3 decrease");
        // Fallbacks never guess.
        assert_eq!(
            name(note(10, 29), Context::akai(1), &p2),
            "Note ch10 #29 (not on a pad in Program 2)"
        );
        assert_eq!(
            name(note(1, 21), Context::akai(0), &p2),
            "Note ch1 #21 (Program 1 unverified)"
        );
        assert_eq!(
            control_name(note(1, 21), None, Context::akai(1), None),
            "Note ch1 #21 (Program 2 unverified)"
        );
        assert_eq!(
            name(cc(99, 1), Context::akai(3), &p4),
            "CC ch1 #99 increase (not on a knob in Program 4)"
        );
        let mut twice = p4;
        twice.1[0x24 + 3] = 37;
        assert_eq!(
            name(note(10, 37), Context::akai(3), &twice),
            "Note ch10 #37 (on several pads in Program 4)"
        );
        // Piano keys and joysticks need no table; joysticks keep their observed side label.
        let piano = control_name(note(1, 60), Some(Input::Piano), Context::akai(3), None);
        assert_eq!(piano, "Piano C4 (note 60)");
        let mut joystick = Mapping::new(note(10, 36), "Shift", "hold").unwrap();
        joystick.input = Input::Joystick {
            center: 64,
            min: 0,
            max: 127,
            deadzone: 8,
            hysteresis: 2,
        };
        joystick.label = "Joystick Right".into();
        assert_eq!(joystick.name(Some(&p1)), "Joystick Right");
    }

    /// v7.9 ticket 207: piano mappings and musical feedback (idle feedback or a mapping's)
    /// can't be saved or loaded together, in Default, another program or an app profile:
    /// Run, which only runs the saved config, needs no check of its own.
    #[test]
    fn piano_with_musical_feedback_is_refused_at_save_and_load() {
        use super::*;
        use crate::exchange::*;
        use crate::feedback::Octave;
        use serde_json::Value;
        let root =
            std::env::temp_dir().join(format!("vibeconsole-piano-fb-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let read = |dir: &Path| -> Value {
            serde_json::from_str(&fs::read_to_string(dir.join("mappings.json")).unwrap()).unwrap()
        };
        // Saves `good` in its own folder, refuses `bad` keeping the files, then writes `bad`
        // by hand (`edit` on a valid save's mappings.json) and returns the load's error.
        let refused = |name: &str,
                       good: &Config,
                       bad: &Config,
                       valid: &Config,
                       edit: &dyn Fn(&mut Value, &Value)| {
            let dir = root.join(name);
            fs::create_dir_all(&dir).unwrap();
            let path = dir.join("mappings.tsv");
            save_config(&path, good).unwrap();
            let before = config_bytes(&path);
            let saved = save_config(&path, bad).unwrap_err().to_string();
            assert_eq!(config_bytes(&path), before, "{name}: nothing saved");
            let good_json = read(&dir);
            save_config(&path, valid).unwrap();
            let mut file = read(&dir);
            edit(&mut file, &good_json);
            fs::write(dir.join("mappings.json"), file.to_string()).unwrap();
            let loaded = load_config(&path).unwrap_err().to_string();
            (saved, loaded)
        };
        let add_piano = |file: &mut Value, good: &Value| {
            for (i, program) in (good["akai"]["programs"].as_array().unwrap().iter()).enumerate() {
                let rows = program["mappings"].as_array().unwrap().iter();
                let piano = rows.filter(|m| m["input"] == "piano").cloned();
                (file["akai"]["programs"][i]["mappings"]
                    .as_array_mut()
                    .unwrap())
                .extend(piano);
            }
        };
        for context in [0, 2].map(Context::akai) {
            let mut piano = Mapping::new(Control::note(1, 60).unwrap(), "Shift", "hold").unwrap();
            (piano.input, piano.context) = (Input::Piano, context);
            let mut pad =
                Mapping::new(Control::from_note(10, 36).unwrap(), "Ctrl+T", "hold").unwrap();
            pad.context = context;
            let good = Config {
                mappings: vec![piano, pad],
                ..Config::default()
            };
            // Idle feedback in the piano's program.
            let mut bad = good.clone();
            let tempo = Settings {
                tempo: Some(90),
                ..Settings::default()
            };
            bad.set_idle(context, tempo).unwrap();
            let mut valid = bad.clone();
            valid.mappings.remove(0);
            let (saved, loaded) = refused(
                &format!("idle-{}", context.number()),
                &good,
                &bad,
                &valid,
                &add_piano,
            );
            for error in [saved, loaded] {
                assert!(
                    error.contains("piano context must leave musical feedback unchanged"),
                    "{error}"
                );
            }
            // A mapping's feedback in the piano's program.
            let mut bad = good.clone();
            bad.mappings[1].feedback.octave = Some(Octave::Offset(1));
            let mut valid = bad.clone();
            valid.mappings.remove(0);
            let (saved, loaded) = refused(
                &format!("mapping-{}", context.number()),
                &good,
                &bad,
                &valid,
                &add_piano,
            );
            for error in [saved, loaded] {
                assert!(
                    error.contains("piano context must leave musical feedback unchanged"),
                    "{error}"
                );
            }
        }
        // A preset holding both is refused when loaded (an older TSV config: the
        // per-program idle test below).
        let piano = (read(&root.join("idle-0"))["akai"]["programs"][0]["mappings"]
            .as_array()
            .unwrap()
            .iter())
        .find(|m| m["input"] == "piano")
        .unwrap()
        .clone();
        let mut config = Config {
            mappings: vec![
                Mapping::new(Control::from_note(10, 36).unwrap(), "Ctrl+T", "hold").unwrap(),
            ],
            ..Config::default()
        };
        config
            .set_idle(
                Context::akai(0),
                Settings {
                    tempo: Some(90),
                    ..Settings::default()
                },
            )
            .unwrap();
        let preset = root.join("preset.json");
        save_config(&preset, &config).unwrap();
        let mut file: Value = serde_json::from_str(&fs::read_to_string(&preset).unwrap()).unwrap();
        file["files"]["mappings.json"]["akai"]["programs"][0]["mappings"]
            .as_array_mut()
            .unwrap()
            .push(piano);
        fs::write(&preset, file.to_string()).unwrap();
        let error = load_config(&preset).unwrap_err().to_string();
        assert!(
            error.contains("piano context must leave musical feedback unchanged"),
            "{error}"
        );
        // An app profile can't hold a piano override (nor feedback: profiles' own test).
        let pad = Control::from_note(10, 36).unwrap();
        let good = Config {
            mappings: vec![Mapping::new(pad, "F1", "hold").unwrap()],
            profiles: vec![Profile {
                name: "Firefox".into(),
                apps: vec!["firefox.desktop".into()],
                mappings: vec![Mapping::new(pad, "Ctrl+T", "hold").unwrap()],
            }],
            ..Config::default()
        };
        let mut bad = good.clone();
        bad.profiles[0].mappings[0].input = Input::Piano;
        let to_piano = |file: &mut Value, _: &Value| {
            file["profiles"][0]["overrides"][0]["mapping"]["input"] = "piano".into();
        };
        let (saved, loaded) = refused("profile", &good, &bad, &good, &to_piano);
        let exported = export_profile(&good.profiles[0]).unwrap();
        let imported = import_profile(
            &exported.replace("\tpad\t", "\tpiano\t"),
            &Config::default(),
        )
        .unwrap_err()
        .to_string();
        for error in [saved, loaded, imported] {
            assert!(
                error.contains("overrides are pads and Xbox buttons without feedback"),
                "{error}"
            );
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn per_program_idle_migrates_preserves_mappings_and_rejects_piano_feedback() {
        let old = "vibeconsole-mappings-v4\nidle\t0\t1\ton\n";
        let mut config = parse_config(old).unwrap();
        assert_eq!(config.idle_for(Context::akai(0)).tempo, Some(1));
        for context in (1..8).map(Context::akai) {
            assert!(!config.idle_for(context).enabled());
        }
        config
            .set_idle(
                Context::akai(1),
                Settings {
                    octave: Some(-1),
                    tempo: Some(120),
                    arp: Some(false),
                },
            )
            .unwrap();
        let mut pad = Mapping::new(Control::note(1, 21).unwrap(), "Shift", "hold").unwrap();
        pad.context = Context::akai(1);
        pad.feedback.octave = Some(Octave::Offset(1));
        config.mappings.push(pad);
        let dir =
            std::env::temp_dir().join(format!("vibeconsole-program-idle-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mappings.tsv");
        save_config(&path, &config).unwrap();
        assert_eq!(load_config(&path).unwrap(), config);
        save(&path, &config.mappings).unwrap();
        assert_eq!(load_config(&path).unwrap(), config);
        let before = config_bytes(&path);
        let mut invalid = config.clone();
        invalid.mappings[0].input = Input::Piano;
        invalid.mappings[0].feedback = Feedback::default();
        assert!(save_config(&path, &invalid).is_err());
        assert_eq!(config_bytes(&path), before);
        invalid = config.clone();
        invalid.program_idle.insert(8, Settings::default());
        assert!(save_config(&path, &invalid).is_err());
        assert_eq!(config_bytes(&path), before);
        let text = String::from_utf8(before).unwrap();
        assert!(parse_config(&text.replace("program-idle\t2", "program-idle\t1")).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn action_families_round_trip_and_invalid_save_preserves_shortcuts() {
        use crate::actions::Action;
        let dir =
            std::env::temp_dir().join(format!("vibeconsole-action-config-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mappings.tsv");
        let mut maps =
            vec![Mapping::new(Control::from_note(10, 36).unwrap(), "Shift", "toggle").unwrap()];
        maps.push(
            Mapping::new_action(
                Control::from_note(10, 37).unwrap(),
                Input::Pad,
                Action::Application("/missing/selected.desktop".into()),
            )
            .unwrap(),
        );
        maps.push(
            Mapping::new_action(
                Control::note(1, 48).unwrap(),
                Input::Piano,
                Action::Volume { up: false, step: 5 },
            )
            .unwrap(),
        );
        maps.push(
            Mapping::new_action(
                Control::from_note(10, 38).unwrap(),
                Input::Pad,
                Action::Flow,
            )
            .unwrap(),
        );
        maps.sort_by_key(|m| (m.context, m.control));
        save(&path, &maps).unwrap();
        assert_eq!(load(&path).unwrap(), maps);
        let contents = config_bytes(&path);
        let mut invalid = maps.clone();
        invalid[0].action = Action::Volume { up: true, step: 0 };
        assert!(save(&path, &invalid).is_err());
        invalid = maps.clone();
        invalid
            .iter_mut()
            .find(|m| m.action.flow())
            .unwrap()
            .behavior = Behavior::Toggle;
        assert!(save(&path, &invalid).is_err());
        assert_eq!(config_bytes(&path), contents);
        assert!(load(&path).unwrap().iter().any(|m| m.keys == ["Shift"]));
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn control_profiles_round_trip_and_invalid_or_ambiguous_saves_preserve_data() {
        use crate::Message;
        let dir =
            std::env::temp_dir().join(format!("vibeconsole-profile-test-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("mappings.tsv");
        let mut piano = Mapping::new(Control::note(1, 48).unwrap(), "Shift", "hold").unwrap();
        piano.input = Input::Piano;
        piano.label = "Piano note 48".into();
        let mut knob = Mapping::new(
            Control {
                message: Message::Cc,
                channel: 1,
                id: 70,
                direction: 1,
            },
            "Ctrl+K",
            "pulse",
        )
        .unwrap();
        knob.input = Input::Knob { step: 4 };
        knob.label = "Knob 1 increase".into();
        let mut joystick = Mapping::new(
            Control {
                message: Message::Bend,
                channel: 1,
                id: 0,
                direction: 1,
            },
            "Alt",
            "hold",
        )
        .unwrap();
        joystick.input = Input::Joystick {
            center: 8192,
            min: 0,
            max: 16383,
            deadzone: 1024,
            hysteresis: 128,
        };
        joystick.label = "Joystick Right".into();
        let valid = Config {
            mappings: vec![piano.clone(), knob.clone(), joystick.clone()],
            idle: Settings::default(),
            ..Config::default()
        };
        save_config(&path, &valid).unwrap();
        let mut expected = valid.clone();
        expected.mappings.sort_by_key(|m| (m.context, m.control));
        assert_eq!(load_config(&path).unwrap(), expected);
        let mut relative = valid.clone();
        relative.mappings[1].input = Input::RelativeKnob { step: 2 };
        save_config(&path, &relative).unwrap();
        assert!(saved_text(&path).starts_with("vibeconsole-mappings-v34\n"));
        assert!(
            load_config(&path)
                .unwrap()
                .mappings
                .iter()
                .any(|m| m.input == Input::RelativeKnob { step: 2 })
        );
        save_config(&path, &valid).unwrap();
        let before = config_bytes(&path);
        for input in [
            Input::Knob { step: 0 },
            Input::Joystick {
                center: 20000,
                min: 0,
                max: 16383,
                deadzone: 10,
                hysteresis: 1,
            },
            Input::Joystick {
                center: 8192,
                min: 0,
                max: 16383,
                deadzone: 10,
                hysteresis: 10,
            },
        ] {
            let mut bad = valid.clone();
            bad.mappings[1].input = input;
            assert!(save_config(&path, &bad).is_err());
            assert_eq!(config_bytes(&path), before);
        }
        let mut ambiguous = valid.clone();
        let mut other = knob;
        other.control.direction = -1;
        other.label = "Knob 1 decrease".into();
        other.input = Input::Knob { step: 8 };
        ambiguous.mappings.push(other);
        assert!(save_config(&path, &ambiguous).is_err());
        let mut musical = valid.clone();
        musical.idle.arp = Some(true);
        assert!(save_config(&path, &musical).is_err());
        musical.idle = Settings::default();
        musical.mappings[0].feedback.octave = Some(Octave::Offset(1));
        assert!(save_config(&path, &musical).is_err());
        assert_eq!(config_bytes(&path), before);
        let mut isolated = valid;
        isolated.mappings[0].context = Context::akai(1);
        isolated.idle.tempo = Some(120);
        isolated.idle.arp = Some(true);
        save_config(&path, &isolated).unwrap();
        let saved = load_config(&path).unwrap();
        assert_eq!(saved.idle, isolated.idle);
        assert!(
            saved
                .mappings
                .iter()
                .any(|m| m.context == Context::akai(1) && m.input == Input::Piano)
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn contexts_preserve_original_and_reject_ambiguous_or_failed_migrations() {
        let original =
            parse_config("vibeconsole-mappings-v1\n09e8:1049\tnote\t10\t36\thold\tShift\n")
                .unwrap();
        // Pre-rename KeyAI files still load.
        let legacy = parse_config("keyai-mappings-v1\n09e8:1049\tnote\t10\t36\thold\tShift\n");
        assert_eq!(legacy.unwrap(), original);
        assert!(parse_config("keyai-mappings-v+5\n").is_err());
        let dir =
            std::env::temp_dir().join(format!("vibeconsole-context-test-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("mappings.tsv");
        let mut config = original.clone();
        let mut custom = Mapping::new(Control::note(3, 60).unwrap(), "Ctrl", "toggle").unwrap();
        custom.context = Context::akai(1);
        custom.label = "Bank B Pad 3".into();
        config.mappings.push(custom.clone());
        save_config(&path, &config).unwrap();
        assert_eq!(load_config(&path).unwrap(), config);
        let before = config_bytes(&path);
        config.mappings.push(custom.clone());
        assert!(save_config(&path, &config).is_err());
        assert_eq!(config_bytes(&path), before);
        config.mappings.pop();
        custom.control = Control::note(3, 61).unwrap();
        config.mappings.push(custom);
        assert!(save_config(&path, &config).is_err()); // same physical label, different messages
        assert_eq!(config_bytes(&path), before);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn earlier_config_migrates_with_feedback_and_idle_and_failed_saves_preserve_it() {
        let dir =
            std::env::temp_dir().join(format!("vibeconsole-migration-test-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("mappings.tsv");
        fs::write(
            &path,
            "vibeconsole-mappings-v1\n09e8:1049\tnote\t10\t36\thold\tShift\n",
        )
        .unwrap();
        let mut config = load_config(&path).unwrap();
        assert_eq!(config.mappings[0].feedback, Feedback::default());
        config.mappings[0].feedback = Feedback {
            octave: Some(Octave::Offset(1)),
            tempo: Some(50),
            arp: Some(true),
        };
        config.idle = Settings {
            octave: Some(0),
            tempo: Some(120),
            arp: Some(false),
        };
        save_config(&path, &config).unwrap();
        assert_eq!(load_config(&path).unwrap(), config);
        let mut other =
            Mapping::new(Control::from_note(10, 44).unwrap(), "Ctrl", "toggle").unwrap();
        other.feedback.octave = Some(Octave::Absolute(-1));
        let mut mappings = config.mappings.clone();
        mappings.push(other);
        save(&path, &mappings).unwrap();
        assert_eq!(load_config(&path).unwrap().idle, config.idle);
        let before = config_bytes(&path);
        let mut bad = load_config(&path).unwrap();
        bad.mappings[0].feedback.arp = Some(false);
        assert!(save_config(&path, &bad).is_err());
        assert_eq!(config_bytes(&path), before);
        for bad in [
            "vibeconsole-mappings-v2\n",
            "vibeconsole-mappings-v2\nidle\t5\t120\ton\n",
            "vibeconsole-mappings-v2\nidle\t-\t120\tyes\n",
            "vibeconsole-mappings-v2\nidle\t-\t-\t-\n09e8:1049\tnote\t10\t36\thold\tShift\toffset:5\t-\t-\n",
        ] {
            assert!(parse_config(bad).is_err());
        }
        fs::remove_dir_all(dir).unwrap();
    }

    /// v7 ticket 04: a v15 file loads unchanged with safe tuning defaults and saves as v16;
    /// tuning round-trips; invalid tuning is refused; a failed save keeps the v15 file.
    #[test]
    fn v15_config_migrates_to_v16_with_safe_tuning() {
        const V15: &str = "vibeconsole-mappings-v15\nidle\t-\t-\t-\nprogram-idle\t1\t-\t-\t-\nprogram-idle\t2\t-\t-\t-\nprogram-idle\t3\t-\t-\t-\nprogram-idle\t4\t-\t-\t-\nprogram-idle\t5\t-\t-\t-\nprogram-idle\t6\t-\t-\t-\nprogram-idle\t7\t-\t-\t-\nstart-flow\ton\nagent-dir\t-\nenv\t0\nvars\t0\nstatus-lights\ton\nlight-tempos\t50\t240\nlight-pattern\tneeds-decision\tfast\talternate\nlight-pattern\tneeds-input\tfast\tsteady\nlight-pattern\tthinking\tslow\toff\nlight-pattern\tfinished\toff\tblink\nlight-other\toff\t2\nlight-folders\t0\nagents\t2\nagent\tclaude\tclaude\tclaude\t-\t1\nagent\tcodex\tcodex\tcodex\t-\t-1\n0\tBank A Pad 1\tpad\t09e8:1049\tnote\t10\t36\t0\thold\tShift\t-\t-\t-\tshortcut\t-\t-\n";
        let dir = std::env::temp_dir().join(format!("vibeconsole-v16-test-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("mappings.tsv");
        fs::write(&path, V15).unwrap();
        let config = load_config(&path).unwrap();
        assert_eq!(config.mappings.len(), 1);
        assert_eq!(config.mappings[0].keys, ["Shift"]);
        // Safe defaults: rumble off.
        assert_eq!(
            config.tuning,
            Tuning {
                layers: vec![crate::gamepad::LAYER_DEFAULT],
                rumble_strength: RumbleStrength::Medium,
                rumble_ms: 300,
                rumble_triggers: false,
                hold_ms: 400,
                double_ms: 300,
                combo_ms: crate::mappings::DEFAULT_COMBO_MS,
                dead_zone: 15,
                trigger: 30,
                hard_point: Some(90),
                mouse_speed: 10,
                rumble: false,
                mouse: MouseStick::Off,
                sticks: Default::default(),
                headset: false,
            }
        );
        // A failed save leaves the v15 file byte-identical.
        let mut bad = config.clone();
        bad.tuning.dead_zone = 95;
        assert!(save_config(&path, &bad).is_err());
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            V15,
            "mappings.tsv stays as moved"
        );
        // Saving writes v16 with the tuning line; it round-trips.
        let mut tuned = config.clone();
        tuned.tuning = Tuning {
            layers: vec![crate::gamepad::LAYER_DEFAULT],
            rumble_strength: RumbleStrength::Medium,
            rumble_ms: 300,
            rumble_triggers: false,
            hold_ms: 400,
            double_ms: 300,
            combo_ms: crate::mappings::DEFAULT_COMBO_MS,
            dead_zone: 20,
            trigger: 60,
            hard_point: Some(90),
            mouse_speed: 25,
            rumble: true,
            mouse: MouseStick::Off,
            sticks: Default::default(),
            headset: true,
        };
        save_config(&path, &tuned).unwrap();
        let text = saved_text(&path);
        assert!(text.starts_with("vibeconsole-mappings-v34\n"));
        assert!(text.contains("\ntuning\t20\t60\t25\ton\toff\n"));
        assert!(text.contains("\nxbox-headset\ton\n")); // v7 ticket 108
        assert_eq!(load_config(&path).unwrap(), tuned);
        for bad in [
            Tuning {
                dead_zone: 91,
                ..tuned.tuning.clone()
            },
            Tuning {
                trigger: 0,
                ..tuned.tuning.clone()
            },
            Tuning {
                trigger: 101,
                ..tuned.tuning.clone()
            },
            Tuning {
                mouse_speed: 0,
                ..tuned.tuning.clone()
            },
            Tuning {
                mouse_speed: 51,
                ..tuned.tuning.clone()
            },
        ] {
            assert!(bad.clone().validate().is_err(), "{bad:?}");
        }
        // A v16 file without its tuning line, or with a bad one, is refused.
        let v16 = text.clone();
        assert!(parse_config(&v16.replace("tuning\t20\t60\t25\ton\toff\n", "")).is_err());
        assert!(
            parse_config(&v16.replace("tuning\t20\t60\t25\ton", "tuning\t20\t60\t25\tmaybe"))
                .is_err()
        );
        fs::remove_dir_all(dir).unwrap();
    }

    /// v7.8 ticket 47: Auto takes curl, then bunx (Bun's global install), then npm: the first
    /// with a reviewed recipe whose tool is here; curl even with no Bun. A manual method that
    /// can't install says why and is never swapped; no usable method says each reason.
    #[test]
    fn the_installer_picks_curl_then_bunx_then_npm_and_never_swaps_a_choice() {
        let here = |tools: &'static [&'static str]| {
            move |m: Installer| {
                (!tools.contains(&m.tool().unwrap())).then(|| format!("{} missing", m.word()))
            }
        };
        let pick = |choice, agent, tools| pick_installer(choice, agent, here(tools));
        // Claude Code: curl with no Bun at all.
        assert_eq!(
            pick(Installer::Auto, AgentKind::ClaudeCode, &["curl", "npm"]),
            Ok((
                Installer::Curl,
                "curl -fsSL https://claude.ai/install.sh | bash"
            ))
        );
        // OpenCode: no curl -> Bun's global install; no Bun either -> npm.
        assert_eq!(
            pick(Installer::Auto, AgentKind::OpenCode, &["bun", "npm"]),
            Ok((Installer::Bunx, "bun install -g --trust @opencode/cli"))
        );
        assert_eq!(
            pick(Installer::Auto, AgentKind::OpenCode, &["npm"]),
            Ok((Installer::Npm, "npm install -g @opencode/cli"))
        );
        // Gemini CLI has only npm: none here -> every reason, nothing to run.
        let none = pick(Installer::Auto, AgentKind::GeminiCli, &["curl", "bun"]).unwrap_err();
        assert!(
            none.contains("no reviewed curl install") && none.contains("npm missing"),
            "{none}"
        );
        // Manual: pnpm only where reviewed; a missing tool is reported, not replaced.
        assert_eq!(
            pick(Installer::Pnpm, AgentKind::ClaudeCode, &["curl", "pnpm"]),
            Err("Claude Code has no reviewed pnpm install".into())
        );
        assert_eq!(
            pick(Installer::Npm, AgentKind::Codex, &["curl"]),
            Err("npm missing".into())
        );
        assert_eq!(
            pick(Installer::Pnpm, AgentKind::OpenCode, &["pnpm"]),
            Ok((
                Installer::Pnpm,
                "pnpm add -g --allow-build=@opencode/cli @opencode/cli"
            ))
        );
        assert!(
            Installer::ALL
                .iter()
                .all(|m| Installer::parse(m.word()) == Some(*m))
        );
        // Every agent has at least one reviewed recipe.
        assert!(
            AgentKind::ALL
                .iter()
                .all(|k| k.recipes().iter().any(Option::is_some))
        );
    }

    /// A line only a v20 file has (v7 ticket 86), dropped when a test writes an older one.
    /// The same file without the records only a v26 file has (v7 ticket 113), for tests that
    /// write it under an older header.
    /// The default v33 lines (ticket 149), which files before v33 don't have.
    const DEFAULT_LOOK: &str = "theme\tTokyo Night\nai-share-usage\toff\nseen-7.7\ton\nagents-view\ttable\ndefault-agent\tClaude Code\n";
    /// A file from before v33 loads with "What moved" unseen (ticket 149); the rest of the
    /// comparison is unchanged.
    fn seen(mut config: Config) -> Config {
        assert!(
            !config.look.seen_moved,
            "an older file shows What moved once"
        );
        config.look.seen_moved = true;
        config
    }
    /// v7.7 ticket 149: config v33's five lines round-trip; a v32 file loads every default
    /// with "What moved" still to show; an unknown value loads as its default and names the
    /// stage; a missing line is refused; a save that can't validate keeps the last file.
    #[test]
    fn config_v33_screen_and_ai_lines() {
        let default = serialize_config(&Config::default()).unwrap();
        assert!(default.contains(&format!("\n{DEFAULT_LOOK}")), "{default}");
        let v32 = default
            .replace(DEFAULT_LOOK, "")
            .replace(DEFAULT_ACCESSORIES, "")
            .replace("vibeconsole-mappings-v34", "vibeconsole-mappings-v32");
        let old = parse_config(&v32).unwrap();
        assert_eq!(
            old.look,
            Look {
                seen_moved: false,
                ..Look::default()
            }
        );
        assert_eq!(
            (old.look.theme.as_str(), old.look.default_agent),
            ("Tokyo Night", AgentKind::ClaudeCode)
        );
        assert!(!old.look.share_usage && !old.look.agent_cards && old.look.notice.is_none());
        // Saving keeps What moved unseen until ticket 155 shows it.
        assert!(
            serialize_config(&old)
                .unwrap()
                .contains("\nseen-7.7\toff\n")
        );

        let mut config = Config {
            look: Look {
                theme: "Nord".into(),
                agent_cards: true,
                share_usage: true,
                seen_moved: false,
                seen_xbox_lock: true,
                default_agent: AgentKind::Codex,
                agent_model: String::new(),
                agent_installer: Installer::Auto,
                spoken: Vec::new(),
                notice: None,
            },
            ..Config::default()
        };
        let text = serialize_config(&config).unwrap();
        assert!(
            text.contains(
                "\ntheme\tNord\nai-share-usage\ton\nseen-7.7\toff\nagents-view\tgallery\ndefault-agent\tCodex\n"
            ),
            "{text}"
        );
        assert_eq!(parse_config(&text).unwrap(), config);
        for theme in THEMES {
            config.look.theme = theme.into();
            let text = serialize_config(&config).unwrap();
            assert_eq!(parse_config(&text).unwrap().look.theme, theme);
        }
        for agent in AgentKind::ALL
            .into_iter()
            .filter(|a| *a != AgentKind::Ollama)
        {
            config.look.default_agent = agent;
            let text = serialize_config(&config).unwrap();
            assert!(text.contains(&format!("\ndefault-agent\t{}\n", agent.name())));
            assert_eq!(parse_config(&text).unwrap().look.default_agent, agent);
        }
        // v7.7 ticket 175: Ollama carries its model; without one (or with an option for a
        // model) it can't be saved, and such a line loads as Claude Code with a notice.
        config.look.default_agent = AgentKind::Ollama;
        assert!(serialize_config(&config).is_err());
        config.look.agent_model = "qwen2.5-coder:7b".into();
        let text = serialize_config(&config).unwrap();
        assert!(text.contains("\ndefault-agent\tOllama qwen2.5-coder:7b\n"));
        assert_eq!(parse_config(&text).unwrap(), config);
        for bad in ["Ollama", "Ollama --help", "Ollama a b"] {
            let look = parse_config(&text.replace("Ollama qwen2.5-coder:7b", bad))
                .unwrap()
                .look;
            assert_eq!(
                (look.default_agent, look.agent_model.as_str()),
                (AgentKind::ClaudeCode, "")
            );
            assert!(look.notice.unwrap().contains("default-agent"));
        }

        let bad = default
            .replace("theme\tTokyo Night", "theme\tSolarized")
            .replace("default-agent\tClaude Code", "default-agent\tbash -c rm")
            .replace("agents-view\ttable", "agents-view\tgrid")
            .replace("ai-share-usage\toff", "ai-share-usage\tyes");
        let loaded = parse_config(&bad).unwrap();
        let notice = loaded.look.notice.clone().unwrap();
        assert!(notice.starts_with("config: unknown theme"), "{notice}");
        for part in [
            "Solarized",
            "default-agent",
            "agents-view",
            "ai-share-usage",
        ] {
            assert!(notice.contains(part), "{notice}");
        }
        assert_eq!(
            Look {
                notice: None,
                ..loaded.look
            },
            Look::default(),
            "every unknown value loads as its default"
        );
        assert_eq!(
            serialize_config(&parse_config(&bad).unwrap()).unwrap(),
            default,
            "the notice is never saved"
        );

        let missing = default.replace("seen-7.7\ton\n", "");
        let error = parse_config(&missing).unwrap_err().to_string();
        assert!(error.contains("seen-7.7"), "{error}");

        let dir =
            std::env::temp_dir().join(format!("vibeconsole-config-v33-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mappings.tsv");
        save_config(&path, &Config::default()).unwrap();
        let before = config_bytes(&path);
        let mut unsaveable = Config::default();
        unsaveable.look.theme = "../../etc".into();
        assert!(save_config(&path, &unsaveable).is_err());
        assert_eq!(
            config_bytes(&path),
            before,
            "a failed save keeps the last file"
        );
        fs::remove_dir_all(dir).unwrap();
    }
    /// The default `keyboard-rgb` line (v32), which files before v32 don't have.
    /// With the v34 accessory lines after it (v7.7 ticket 189), which files before v32 don't
    /// have either.
    const DEFAULT_RGB: &str = "keyboard-rgb\toff\tspectrum\t255\tstatic #ff0000\tstatic #ff8000\tbreath #0000ff\tstatic #00ff00\nspeakers-rgb\toff\tspectrum\tstatic #ff0000\tstatic #ff8000\tbreath #0000ff\tstatic #00ff00\nmousepad-rgb\toff\tspectrum\tstatic #ff0000\tstatic #ff8000\tbreath #0000ff\tstatic #00ff00\nmouse-rgb\toff\tstatic #ff0000\tstatic #ff8000\tbreath #0000ff\tstatic #00ff00\n";
    /// The default v34 lines (v7.7 ticket 189), which files before v34 don't have.
    const DEFAULT_ACCESSORIES: &str = "speakers-rgb\toff\tspectrum\tstatic #ff0000\tstatic #ff8000\tbreath #0000ff\tstatic #00ff00\nmousepad-rgb\toff\tspectrum\tstatic #ff0000\tstatic #ff8000\tbreath #0000ff\tstatic #00ff00\nmouse-rgb\toff\tstatic #ff0000\tstatic #ff8000\tbreath #0000ff\tstatic #00ff00\n";
    fn before_v26(text: &str) -> String {
        text.lines()
            .filter(|l| {
                !l.starts_with("keyboard-lights\t")
                    && !l.starts_with("keyboard-pattern\t")
                    && !l.starts_with("xbox-headset\t")
                    && !l.starts_with("keyboard-leds\t")
                    && !l.starts_with("xbox-brightness\t")
                    && !l.starts_with("keyboard-rgb\t")
                    && !l.starts_with("speakers-rgb\t")
                    && !l.starts_with("mousepad-rgb\t")
                    && !l.starts_with("mouse-rgb\t")
            })
            .map(|l| format!("{l}\n"))
            .collect()
    }
    fn v20_record(line: &str) -> bool {
        [
            "device-lights\t",
            "xbox-pattern\t",
            "ps5-pattern\t",
            "keyboard-lights\t",
            "keyboard-pattern\t",
            "xbox-headset\t",
            "keyboard-leds\t",
            "xbox-brightness\t",
            "keyboard-rgb\t",
            "speakers-rgb\t",
            "mousepad-rgb\t",
            "mouse-rgb\t",
        ]
        .iter()
        .any(|p| line.starts_with(p))
    }

    /// v7 ticket 86: per-device light switches and patterns round-trip in v20; a v19 file
    /// loads today's MPK patterns and the board's Xbox and DualSense defaults; a bad word is
    /// refused and a refused save keeps the last file.
    #[test]
    fn device_light_patterns_round_trip_in_v20() {
        use crate::status::{DevicePatterns, Light, Rumble};
        let dir =
            std::env::temp_dir().join(format!("vibeconsole-dev-lights-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mappings.tsv");
        let mut config = Config::default();
        assert_eq!(config.device_lights, DevicePatterns::default());
        save_config(&path, &config).unwrap();
        let text = saved_text(&path);
        assert!(text.starts_with("vibeconsole-mappings-v34\n"), "{text}");
        assert!(
            text.contains(concat!(
                "device-lights\ton\ton\ton\n",
                "xbox-pattern\tneeds-decision\tfast-blink\tshort\n",
                "xbox-pattern\tneeds-input\tfast-blink\toff\n",
                "xbox-pattern\tthinking\tslow-pulse\toff\n",
                "xbox-pattern\tfinished\tblink\tshort\n",
                "ps5-pattern\tneeds-decision\tred\tfast-blink\tshort\n",
            )),
            "{text}"
        );
        let v19 = text
            .replace(DEFAULT_LOOK, "")
            .replace("vibeconsole-mappings-v34", "vibeconsole-mappings-v19")
            .lines()
            .filter(|l| !v20_record(l))
            .map(|l| format!("{l}\n"))
            .collect::<String>();
        assert_eq!(
            seen(parse_config(&v19).unwrap()),
            config,
            "v19 loads the defaults"
        );
        config.device_lights.on[1] = false;
        config.device_lights.xbox[2] = (Light::Steady, Rumble::Long);
        config.device_lights.ps5[3] = ("purple", Light::Off, Rumble::Off);
        save_config(&path, &config).unwrap();
        let saved = saved_text(&path);
        assert_eq!(load_config(&path).unwrap(), config);
        for (from, to) in [
            (
                "xbox-pattern\tthinking\tsteady",
                "xbox-pattern\tthinking\tdisco",
            ),
            ("\tlong\n", "\tforever\n"),
            ("\tpurple\t", "\tbeige\t"),
            ("device-lights\ton\toff", "device-lights\ton\tmaybe"),
            ("xbox-pattern\tthinking", "xbox-pattern\tidle"),
        ] {
            assert!(parse_config(&saved.replace(from, to)).is_err(), "{to}");
        }
        let mut bad = config.clone();
        bad.device_lights.ps5[0].0 = "beige";
        assert!(save_config(&path, &bad).is_err());
        assert_eq!(saved_text(&path), saved, "the last valid file stays");
        let _ = fs::remove_dir_all(&dir);
    }

    /// v7 ticket 81: a sequence step's own text is saved with the sequence (config v19) and
    /// round-trips; a v18 file loads with no step text; a refused save keeps the last file.
    /// v7 ticket 132: the Xbox light's brightness per state round-trips in v29; a v28 file
    /// loads with xone's 20 for every state; a brightness over 50 is refused with the reason.
    #[test]
    fn xbox_light_brightness_round_trips_in_v29() {
        let mut config = Config::default();
        assert_eq!(config.device_lights.xbox_brightness, [20; 4]);
        config.device_lights.xbox_brightness = [50, 35, 5, 0];
        let text = serialize_config(&config).unwrap();
        assert!(text.starts_with("vibeconsole-mappings-v34\n"), "{text}");
        assert!(text.contains("\nxbox-brightness\t50\t35\t5\t0\n"), "{text}");
        assert_eq!(parse_config(&text).unwrap(), config);
        let v28 = text
            .replace(DEFAULT_LOOK, "")
            .replace("vibeconsole-mappings-v34", "vibeconsole-mappings-v28")
            .replace(DEFAULT_RGB, "")
            .replace("xbox-brightness\t50\t35\t5\t0\n", "");
        assert_eq!(
            parse_config(&v28).unwrap().device_lights.xbox_brightness,
            [20; 4]
        );
        for bad in ["51", "-1", "bright"] {
            let error = parse_config(&text.replace("\t35\t", &format!("\t{bad}\t")))
                .unwrap_err()
                .to_string();
            assert!(error.contains("0–50"), "{error}");
        }
        config.device_lights.xbox_brightness[0] = 51;
        assert!(serialize_config(&config).is_err(), "never saved");
    }

    /// v7 ticket 133: the controller's slow blink and fast fade round-trip on the Xbox rows in
    /// v30; a v29 file loads unchanged; a keyboard row refuses them, naming what it can show.
    #[test]
    fn every_xbox_light_mode_round_trips_in_v30_and_keyboards_refuse_them() {
        use crate::status::Light;
        let mut config = Config::default();
        config.device_lights.xbox[0].0 = Light::SlowBlink;
        config.device_lights.xbox[3].0 = Light::FastPulse;
        let text = serialize_config(&config).unwrap();
        assert!(text.starts_with("vibeconsole-mappings-v34\n"), "{text}");
        assert!(
            text.contains("\nxbox-pattern\tneeds-decision\tslow-blink\tshort\n")
                && text.contains("\nxbox-pattern\tfinished\tfast-pulse\tshort\n"),
            "{text}"
        );
        assert_eq!(parse_config(&text).unwrap(), config);
        let v29 = serialize_config(&Config::default())
            .unwrap()
            .replace(DEFAULT_LOOK, "")
            .replace("vibeconsole-mappings-v34", "vibeconsole-mappings-v29")
            .replace(DEFAULT_RGB, "");
        assert_eq!(seen(parse_config(&v29).unwrap()), Config::default());
        let keyboard = text.replace(
            "keyboard-pattern\tthinking\tslow-pulse",
            "keyboard-pattern\tthinking\tslow-blink",
        );
        let error = parse_config(&keyboard).unwrap_err().to_string();
        assert!(
            error.contains("keyboard light must be off, steady, slow-pulse, fast-blink or blink"),
            "{error}"
        );
        config.device_lights.keyboard[0] = Light::FastPulse;
        assert!(serialize_config(&config).is_err(), "never saved");
    }

    /// v7 ticket 134: tempo-slow and tempo-fast round-trip on the Xbox rows in v31; a v30 file
    /// loads unchanged; a keyboard row refuses them.
    #[test]
    fn xbox_tempo_lights_round_trip_in_v31() {
        use crate::status::Light;
        let mut config = Config::default();
        config.device_lights.xbox[1].0 = Light::TempoFast;
        config.device_lights.xbox[2].0 = Light::TempoSlow;
        let text = serialize_config(&config).unwrap();
        assert!(text.starts_with("vibeconsole-mappings-v34\n"), "{text}");
        assert!(
            text.contains("\nxbox-pattern\tneeds-input\ttempo-fast\toff\n")
                && text.contains("\nxbox-pattern\tthinking\ttempo-slow\toff\n"),
            "{text}"
        );
        assert_eq!(parse_config(&text).unwrap(), config);
        let v30 = serialize_config(&Config::default())
            .unwrap()
            .replace(DEFAULT_LOOK, "")
            .replace("vibeconsole-mappings-v34", "vibeconsole-mappings-v30")
            .replace(DEFAULT_RGB, "");
        assert_eq!(seen(parse_config(&v30).unwrap()), Config::default());
        let keyboard = text.replace(
            "keyboard-pattern\tthinking\tslow-pulse",
            "keyboard-pattern\tthinking\ttempo-slow",
        );
        assert!(parse_config(&keyboard).is_err());
    }

    /// v7 ticket 113: the keyboard light's switch and patterns round-trip in v26; a v25 file
    /// loads with it off and the default patterns.
    #[test]
    fn keyboard_light_round_trips_in_v26() {
        let mut config = Config::default();
        config.device_lights.keyboard_on = true;
        config.device_lights.keyboard[1] = crate::status::Light::Steady;
        let text = serialize_config(&config).unwrap();
        assert!(
            text.contains("\nkeyboard-lights\ton\n")
                && text.contains("\nkeyboard-pattern\tneeds-input\tsteady\n"),
            "{text}"
        );
        assert_eq!(parse_config(&text).unwrap(), config);
        let v25 = before_v26(&text)
            .replace(DEFAULT_LOOK, "")
            .replace("vibeconsole-mappings-v34", "vibeconsole-mappings-v25");
        let loaded = parse_config(&v25).unwrap();
        assert!(!loaded.device_lights.keyboard_on);
        assert_eq!(
            loaded.device_lights.keyboard,
            crate::status::DevicePatterns::default().keyboard
        );
        // v7 ticket 128: the chosen lights round-trip in v28; older files are `auto`; an
        // unknown light is refused.
        assert!(text.contains("\nkeyboard-leds\tauto\n"), "{text}");
        config.device_lights.keyboard_leds = [true, true, false, true];
        let text = serialize_config(&config).unwrap();
        assert!(
            text.contains("\nkeyboard-leds\tscroll,caps,macro\n"),
            "{text}"
        );
        assert_eq!(parse_config(&text).unwrap(), config);
        let v27 = text
            .replace(DEFAULT_LOOK, "")
            .replace("vibeconsole-mappings-v34", "vibeconsole-mappings-v27")
            .replace(DEFAULT_RGB, "")
            .replace("keyboard-leds\tscroll,caps,macro\n", "")
            .replace("xbox-brightness\t20\t20\t20\t20\n", "");
        assert_eq!(
            parse_config(&v27).unwrap().device_lights.keyboard_leds,
            [false; 4]
        );
        assert!(parse_config(&text.replace("scroll,caps,macro", "scroll,game")).is_err());
    }

    /// v7.7 ticket 199 (lines from tickets 128, 189, 190): in a TSV the keyboard's RGB
    /// effects become the shared set and a device whose effects differ keeps its own; the
    /// older `static-red` words load as their RGB; files before v32/v34 load with the devices
    /// off; a wrong switch, word or missing state is refused with the reason.
    #[test]
    fn rgb_lines_load_as_the_shared_set_with_own_sets_where_they_differ() {
        use crate::status::{Rgb, RgbSet};
        let text = serialize_config(&Config::default()).unwrap();
        assert!(text.contains(&format!("\n{DEFAULT_RGB}")), "{text}");
        let v31 = text
            .replace(DEFAULT_LOOK, "")
            .replace("vibeconsole-mappings-v34", "vibeconsole-mappings-v31")
            .replace(DEFAULT_RGB, "");
        let old = parse_config(&v31).unwrap().device_lights;
        assert!(old.rgb_devices.iter().all(|d| !d.on && d.own.is_none()));
        let v34 = text.replace(
            DEFAULT_RGB,
            concat!(
                "keyboard-rgb\ton\tspectrum\t90\tbreath-red\tbreath-green\tbreath-blue\tstatic-white\n",
                "speakers-rgb\ton\tspectrum\tstatic-red\tstatic-green\tbreath-blue\tstatic-green\n",
                "mousepad-rgb\ton\tspectrum\tbreath-red\tbreath-green\tbreath-blue\tstatic-white\n",
                "mouse-rgb\ton\tstatic-red\tstatic-green\tbreath-blue\tstatic-white\n",
            ),
        );
        let d = parse_config(&v34).unwrap().device_lights;
        let breath = |c| Rgb::Breath(c, Default::default());
        let shared = RgbSet {
            rest: Rgb::SPECTRUM,
            states: [
                breath([255, 0, 0]),
                breath([0, 255, 0]),
                breath([0, 0, 255]),
                Rgb::Static([255, 255, 255]),
            ],
        };
        assert_eq!(
            d.rgb_shared, shared,
            "the keyboard's effects are the shared set"
        );
        assert_eq!(d.rgb_brightness, [90; 4], "one TSV level for every state");
        assert!(d.rgb_devices.iter().all(|d| d.on));
        assert_eq!(d.rgb_devices[0].own, None);
        assert_eq!(
            d.rgb_devices[2].own, None,
            "the same as the keyboard: follows it"
        );
        let speakers = d.rgb_devices[1].own.unwrap();
        assert_eq!(speakers.states[1], Rgb::Static([0, 255, 0]));
        assert_eq!(
            d.rgb_devices[3].own.unwrap().states[0],
            Rgb::Static([255, 0, 0])
        );
        // Each device's lines hold what it shows, in the new words, and load back so.
        let config = Config {
            device_lights: d.clone(),
            ..Config::default()
        };
        let saved = serialize_config(&config).unwrap();
        assert!(saved.contains("\nspeakers-rgb\ton\tspectrum\tstatic #ff0000\tstatic #00ff00\tbreath #0000ff\tstatic #00ff00\n"), "{saved}");
        assert_eq!(parse_config(&saved).unwrap().device_lights, d);
        for (wrong, reason) in [
            ("keyboard-rgb\tmaybe", "keyboard-rgb must be on or off"),
            ("speakers-rgb\tyes", "speakers-rgb must be on or off"),
            ("mouse-rgb\tno", "mouse-rgb must be on or off"),
        ] {
            let key = wrong.split('\t').next().unwrap();
            let error = parse_config(&v34.replace(&format!("{key}\ton"), wrong))
                .unwrap_err()
                .to_string();
            assert!(error.contains(reason), "{error}");
        }
        let error = parse_config(&v34.replace("static-white\n", "static-pink\n"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("colour must be one of"), "{error}");
        let error = parse_config(&v34.replace("\tbreath-blue\tstatic-white\nmouse", "\nmouse"))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("mousepad-rgb effects for each of the 4 states"),
            "{error}"
        );
    }

    /// v7 ticket 116: saved prompt sequences round-trip in v25; a v24 file can't hold them; a
    /// pad can't use one that doesn't exist, and names are simple and unique.
    #[test]
    fn saved_sequences_round_trip_in_v25_and_are_checked() {
        use crate::actions::{Action, Target};
        let step = |file: &str| Action::Prompt {
            file: file.into(),
            target: Target::Agent("claude".into()),
            enter: true,
        };
        let pad = Control::from_note(10, 36).unwrap();
        let config = Config {
            sequences: vec![("release-notes".into(), vec![step("plan"), step("notes")])],
            mappings: vec![
                Mapping::new_action(
                    pad,
                    Input::Pad,
                    Action::SavedSequence("release-notes".into()),
                )
                .unwrap(),
            ],
            ..Config::default()
        };
        let text = serialize_config(&config).unwrap();
        assert!(
            text.contains("\nsequences\t1\nsaved-sequence\trelease-notes\tprompts:"),
            "{text}"
        );
        assert!(text.contains("\tsaved-sequence:release-notes\t"), "{text}");
        assert_eq!(parse_config(&text).unwrap(), config);
        assert_eq!(saved_sequence(&config, "release-notes").unwrap().len(), 2);
        let v24 = before_v26(&text)
            .replace(DEFAULT_LOOK, "")
            .replace("vibeconsole-mappings-v34", "vibeconsole-mappings-v24");
        assert!(parse_config(&v24).unwrap_err().to_string().contains("v25"));
        let mut missing = config.clone();
        missing.sequences.clear();
        assert!(
            serialize_config(&missing)
                .unwrap_err()
                .to_string()
                .contains("doesn't exist")
        );
        for bad in ["../x", "two words", "release-notes"] {
            let mut twice = config.clone();
            twice.sequences.push((bad.into(), vec![step("plan")]));
            assert!(serialize_config(&twice).is_err(), "{bad}");
        }
    }

    /// v7 ticket 115: Xbox programs 2–8 and their names round-trip in v24; an older file
    /// can't hold them, and its Xbox mappings are all program 1.
    #[test]
    fn xbox_programs_and_names_round_trip_in_v24() {
        let mut config = Config::default();
        let mut second = Mapping::new(Control::button(0), "F9", "hold").unwrap();
        second.context = Context::xbox(2, 2);
        // In saved order (by context): program 2's layer 2 before program 1.
        config.mappings = vec![
            second,
            Mapping::new(Control::button(0), "F8", "hold").unwrap(),
        ];
        config.xbox_names[1] = "Browser".into();
        let text = serialize_config(&config).unwrap();
        assert!(
            text.contains("\nxbox-programs\t-\tBrowser\t-\t-\t-\t-\t-\t-\n"),
            "{text}"
        );
        assert_eq!(parse_config(&text).unwrap(), config);
        assert_eq!(xbox_program_name(&config, 2), "Browser");
        assert_eq!(xbox_program_name(&config, 3), "Program 3");
        let v23 = before_v26(&text)
            .replace(DEFAULT_LOOK, "")
            .replace("vibeconsole-mappings-v34", "vibeconsole-mappings-v23");
        assert!(parse_config(&v23).unwrap_err().to_string().contains("v24"));
        config.mappings.retain(|m| m.context == Context::xbox(1, 1));
        config.xbox_names = Default::default();
        let old = before_v26(&serialize_config(&config).unwrap())
            .replace(DEFAULT_LOOK, "")
            .replace("vibeconsole-mappings-v34", "vibeconsole-mappings-v23")
            .replace("xbox-programs\t-\t-\t-\t-\t-\t-\t-\t-\n", "");
        let loaded = seen(parse_config(&old).unwrap());
        assert_eq!(loaded, config, "a v23 file loads as is");
        assert_eq!(loaded.mappings[0].context.xbox_program(), Some((1, 1)));
        let mut bad = config.clone();
        bad.xbox_names[0] = "a\tb".into();
        assert!(serialize_config(&bad).is_err());
    }

    /// v7.9 ticket 59: removing layer 3 of 4, its assignments moved to layer 2, saves a config
    /// that loads as is: layer 4 is layer 3 with its button and assignments (Default and app
    /// profile), and no assignment sits on a layer without a button.
    #[test]
    fn a_removed_layer_round_trips_with_no_assignment_on_a_layer_without_a_button() {
        let dir =
            std::env::temp_dir().join(format!("vibeconsole-remove-layer-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mappings.tsv");
        let on = |button, key: &str, program, layer| {
            let mut m = Mapping::new(Control::button(button), key, "tap").unwrap();
            m.context = Context::xbox(program, layer);
            m
        };
        let mut config = Config::default();
        config.tuning.layers = vec![4, 5, 6]; // LB, RB, LT
        config.mappings = vec![on(0, "F10", 1, 3), on(1, "F11", 1, 4), on(0, "F12", 2, 3)];
        config.profiles.push(Profile {
            name: "web".into(),
            apps: vec!["firefox.desktop".into()],
            mappings: vec![on(2, "F9", 1, 4)],
        });
        save_config(&path, &config).unwrap();
        remove_layer(&mut config, 3, Some(2)).unwrap();
        save_config(&path, &config).unwrap();
        let loaded = load_config(&path).unwrap();
        assert_eq!(loaded.tuning.layers, [4, 6], "LT is the layer 3 button");
        let placed = |ms: &[Mapping]| {
            let mut v = (ms.iter())
                .map(|m| (m.context.xbox_program().unwrap(), m.keys.join("+")))
                .collect::<Vec<_>>();
            v.sort();
            v
        };
        assert_eq!(
            placed(&loaded.mappings),
            [
                ((1, 2), "F10".to_string()),
                ((1, 3), "F11".into()),
                ((2, 2), "F12".into())
            ]
        );
        assert_eq!(
            placed(&loaded.profiles[0].mappings),
            [((1, 3), "F9".into())]
        );
        assert!(
            (loaded.mappings.iter())
                .chain(&loaded.profiles[0].mappings)
                .all(|m| usize::from(m.context.xbox_program().unwrap().1)
                    <= 1 + loaded.tuning.layers.len())
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// v7 ticket 111: a silenced default (`nothing`) round-trips in v23; an older file can't
    /// hold it.
    #[test]
    fn a_silenced_default_round_trips_in_v23() {
        let config = Config {
            mappings: vec![
                Mapping::new_action(
                    Control::button(0),
                    Input::Pad,
                    crate::actions::Action::Nothing,
                )
                .unwrap(),
            ],
            ..Config::default()
        };
        let text = serialize_config(&config).unwrap();
        assert!(
            text.starts_with("vibeconsole-mappings-v34\n") && text.contains("\tnothing\t"),
            "{text}"
        );
        assert_eq!(parse_config(&text).unwrap(), config);
        let v22 = before_v26(&text)
            .replace(DEFAULT_LOOK, "")
            .replace("vibeconsole-mappings-v34", "vibeconsole-mappings-v22");
        assert!(parse_config(&v22).unwrap_err().to_string().contains("v23"));
    }

    /// v7 ticket 110: Xbox controls are listed by kind (button, trigger, D-pad, stick), on the
    /// Xbox controller, never as a pad, a note or the Akai's USB device.
    #[test]
    fn xbox_rows_name_their_kind_and_device() {
        use crate::gamepad::{STICK_BASE, kind};
        for (id, want) in [
            (2, "Xbox button"),  // X
            (9, "Xbox button"),  // Menu
            (6, "Xbox trigger"), // LT
            (16, "Xbox D-pad"),  // D-pad right
            (11, "Xbox stick"),  // left stick press
            (STICK_BASE, "Xbox stick"),
        ] {
            assert_eq!(kind(id), want, "{id}");
            let row = Mapping::new(Control::button(id), "F1", "hold")
                .unwrap()
                .to_string();
            assert!(
                row.contains(want) && row.contains("| Xbox controller |"),
                "{row}"
            );
            assert!(!row.contains("Pad Note") && !row.contains(DEVICE), "{row}");
        }
        let pad = Mapping::new(Control::from_note(10, 36).unwrap(), "F1", "hold").unwrap();
        assert!(
            pad.to_string().contains("Pad Note press/release"),
            "MIDI rows unchanged"
        );
    }

    /// v7 ticket 98: Orca keys round-trip in v22; an older file can't carry them, and its
    /// Orca "needs me" sequence loads as Orca keys while other sequences stay as they are.
    #[test]
    fn orca_keys_round_trip_in_v22_and_old_needs_me_migrates() {
        use crate::actions::{Action, Step};
        let pad = Control::from_note(10, 36).unwrap();
        let other = Control::from_note(10, 37).unwrap();
        let config = Config {
            mappings: vec![
                Mapping::new_action(pad, Input::Pad, Action::OrcaKeys(orca_needs_me_steps()))
                    .unwrap(),
                Mapping::new_action(
                    other,
                    Input::Pad,
                    Action::Sequence(vec![Step::Keys(vec!["Ctrl".into(), "J".into()])]),
                )
                .unwrap(),
            ],
            ..Config::default()
        };
        let text = serialize_config(&config).unwrap();
        assert!(text.starts_with("vibeconsole-mappings-v34\n"), "{text}");
        assert_eq!(parse_config(&text).unwrap(), config);
        let v21 = before_v26(&text)
            .replace(DEFAULT_LOOK, "")
            .replace("vibeconsole-mappings-v34", "vibeconsole-mappings-v21");
        assert!(parse_config(&v21).unwrap_err().to_string().contains("v22"));
        // An old needs-me pad (a plain sequence) becomes Orca keys; another sequence doesn't.
        let old = v21.replace("orca-keys:", "sequence:");
        let loaded = parse_config(&old).unwrap();
        assert_eq!(
            loaded.mappings[0].action,
            Action::OrcaKeys(orca_needs_me_steps())
        );
        assert_eq!(loaded.mappings[1].action, config.mappings[1].action);
    }

    /// v7 ticket 96: the one-tap behavior round-trips in v21; a v20 file can't carry it, and
    /// older files load unchanged.
    #[test]
    fn one_tap_round_trips_in_v21_and_older_files_cannot_hold_it() {
        let pad = Control::from_note(10, 36).unwrap();
        let mut config = Config {
            mappings: vec![Mapping::new(pad, "Ctrl+T", "tap").unwrap()],
            ..Config::default()
        };
        let text = serialize_config(&config).unwrap();
        assert!(text.starts_with("vibeconsole-mappings-v34\n"), "{text}");
        assert!(text.contains("\ttap\tCtrl+T\t"), "{text}");
        assert_eq!(parse_config(&text).unwrap(), config);
        let v20 = before_v26(&text)
            .replace(DEFAULT_LOOK, "")
            .replace("vibeconsole-mappings-v34", "vibeconsole-mappings-v20");
        assert!(parse_config(&v20).unwrap_err().to_string().contains("v21"));
        config.mappings = vec![Mapping::new(pad, "Ctrl+T", "hold").unwrap()];
        let old = before_v26(&serialize_config(&config).unwrap())
            .replace(DEFAULT_LOOK, "")
            .replace("vibeconsole-mappings-v34", "vibeconsole-mappings-v20");
        assert_eq!(
            seen(parse_config(&old).unwrap()),
            config,
            "a v20 file loads as is"
        );
    }

    #[test]
    fn sequence_step_text_round_trips_in_v19() {
        use crate::actions::{Action, Target};
        let dir =
            std::env::temp_dir().join(format!("vibeconsole-step-text-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mappings.tsv");
        let saved = |file: &str| Action::Prompt {
            file: file.into(),
            target: Target::Agent("claude".into()),
            enter: true,
        };
        let pad = Control::from_note(10, 36).unwrap();
        let plain = Action::PromptSequence(vec![saved("plan"), saved("build")]);
        let mut config = Config {
            mappings: vec![Mapping::new_action(pad, Input::Pad, plain).unwrap()],
            ..Config::default()
        };
        save_config(&path, &config).unwrap();
        let v18 = saved_text(&path)
            .replace(DEFAULT_LOOK, "")
            .replace("vibeconsole-mappings-v34", "vibeconsole-mappings-v18")
            .lines()
            .filter(|l| !v20_record(l))
            .map(|l| format!("{l}\n"))
            .collect::<String>();
        assert_eq!(
            seen(parse_config(&v18).unwrap()),
            config,
            "a v18 file loads as is"
        );
        let own = Action::PromptOwn {
            file: "plan".into(),
            target: Target::Agent("claude".into()),
            enter: true,
            text: "Plan it:\n\t1. read\n".into(),
        };
        config.mappings[0].action = Action::PromptSequence(vec![own, saved("build")]);
        save_config(&path, &config).unwrap();
        let text = saved_text(&path);
        assert!(text.starts_with("vibeconsole-mappings-v34\n"), "{text}");
        assert_eq!(load_config(&path).unwrap(), config);
        let mut bad = config.clone();
        bad.mappings[0].action = Action::PromptSequence(vec![Action::PromptOwn {
            file: "plan".into(),
            target: Target::Agent("claude".into()),
            enter: true,
            text: "  ".into(),
        }]);
        assert!(save_config(&path, &bad).is_err());
        assert_eq!(saved_text(&path), text, "the last valid file stays");
        let _ = fs::remove_dir_all(&dir);
    }

    /// v7 ticket 75: each stick's mode and ranges round-trip in v18; overlapping or bad
    /// ranges and an angle-mode mouse stick are refused, and a refused save keeps the file;
    /// a v17 file loads both sticks as Linear.
    #[test]
    fn stick_modes_round_trip_and_bad_ranges_are_refused() {
        let dir = std::env::temp_dir().join(format!("vibeconsole-sticks-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mappings.tsv");
        let mut config = Config::default();
        config.tuning.sticks = [
            StickMode::sectors(),
            StickMode::Angle(vec![(50, 80), (330, 30)]),
        ];
        save_config(&path, &config).unwrap();
        let text = saved_text(&path);
        assert!(text.contains(
            "\nsticks\tangle:0-45,45-90,90-135,135-180,180-225,225-270,270-315,315-0\tangle:50-80,330-30\n"
        ));
        assert_eq!(load_config(&path).unwrap(), config);
        let v17 = text
            .replace(DEFAULT_LOOK, "")
            .replace("vibeconsole-mappings-v34", "vibeconsole-mappings-v17")
            .lines()
            .filter(|l| !v20_record(l))
            .map(|l| format!("{l}\n"))
            .collect::<String>()
            .lines()
            .filter(|l| !l.starts_with("sticks\t"))
            .map(|l| format!("{l}\n"))
            .collect::<String>();
        assert_eq!(
            parse_config(&v17).unwrap().tuning.sticks,
            [StickMode::Linear, StickMode::Linear]
        );
        let refused = |sticks: [StickMode; 2], mouse: MouseStick| {
            let mut bad = config.clone();
            bad.tuning.sticks = sticks;
            bad.xbox_mouse[2] = mouse; // v7.9 ticket 10: any program's mouse stick
            let error = save_config(&path, &bad).unwrap_err().to_string();
            assert_eq!(saved_text(&path), text, "{error}");
            error
        };
        let angle = |r: Vec<(u16, u16)>| StickMode::Angle(r);
        let linear = StickMode::Linear;
        assert!(
            refused(
                [angle(vec![(0, 90), (45, 100)]), linear.clone()],
                MouseStick::Off
            )
            .contains("overlap at 45°")
        );
        assert!(
            refused(
                [linear.clone(), angle(vec![(300, 20), (10, 40)])],
                MouseStick::Off
            )
            .contains("overlap at 10°")
        );
        assert!(
            refused([angle(vec![(10, 10)]), linear.clone()], MouseStick::Off)
                .contains("not 0–360°")
        );
        assert!(
            refused([angle(vec![(400, 10)]), linear.clone()], MouseStick::Off)
                .contains("not 0–360°")
        );
        assert!(refused([angle(vec![]), linear.clone()], MouseStick::Off).contains("1–16"));
        assert!(
            refused([angle(vec![(0, 1); 17]), linear.clone()], MouseStick::Off).contains("1–16")
        );
        assert!(
            refused([StickMode::sectors(), linear.clone()], MouseStick::Left)
                .contains("moves the pointer")
        );
        for bad in [
            "sticks\tdiagonal\tlinear",
            "sticks\tangle:10\tlinear",
            "sticks\tangle:a-b\tlinear",
            "sticks\tlinear",
        ] {
            let edited = text
                .lines()
                .map(|l| {
                    if l.starts_with("sticks\t") {
                        bad.to_string()
                    } else {
                        l.to_string()
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
            assert!(parse_config(&edited).is_err(), "{bad}");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    /// v7 ticket 49: an agent has a host (tmux, Orca or herdr). A v16 file's agents load as
    /// tmux and save as v19 with the host; each host round-trips; a host's own name rules
    /// are checked; an unknown host is refused.
    #[test]
    fn agents_keep_their_host_and_v16_agents_are_tmux() {
        let mut config = Config {
            agents: vec![Agent::new("claude", "claude", "claude").unwrap()],
            ..Config::default()
        };
        let v16 = serialize_config(&config)
            .unwrap()
            .replace(DEFAULT_LOOK, "")
            .replace("vibeconsole-mappings-v34", "vibeconsole-mappings-v16")
            .lines()
            .filter(|l| !v20_record(l))
            .map(|l| format!("{l}\n"))
            .collect::<String>()
            .replace("sticks\tlinear\tlinear\n", "")
            .replace("\t1\ttmux\n", "\t1\n");
        let old = parse_config(&v16).unwrap();
        assert_eq!(old.agents[0].host, Host::Tmux);
        let mut orca = Agent::new("orca-claude", "claude", "orca-claude").unwrap();
        orca.host = Host::Orca;
        orca.project = Some(config.adopt_folder("/work/app"));
        let mut herdr = Agent::new("api", "api", "api").unwrap();
        herdr.host = Host::Herdr;
        config.agents.extend([orca, herdr]);
        let text = serialize_config(&config).unwrap();
        assert!(text.starts_with("vibeconsole-mappings-v34\n"), "{text}");
        assert!(
            text.contains("\nagent\tclaude\tclaude\tclaude\t-\t1\ttmux\n"),
            "{text}"
        );
        assert!(
            text.contains("\tclaude\torca-claude\t/work/app\t1\torca\n"),
            "{text}"
        );
        assert_eq!(parse_config(&text).unwrap(), config);
        assert!(parse_config(&text.replace("\t1\torca\n", "\t1\tt3\n")).is_err());
        assert!(parse_config(&text.replace("\t1\torca\n", "\t1\n")).is_err());
        // An Orca agent's kind is one simple name (it is passed to `orca agent launch`).
        let mut bad = config.clone();
        bad.agents[1].launch = "claude --yolo".into();
        assert!(serialize_config(&bad).is_err());
        // A herdr agent's name follows herdr's rule.
        let mut bad = config.clone();
        bad.agents[2].name = "API".into();
        bad.agents[2].window = "API".into();
        assert!(serialize_config(&bad).is_err());
    }

    /// v7 ticket 06: other MIDI devices are listed by name; each gets its own context, so
    /// their mappings never mix with the Akai's programs or each other.
    #[test]
    fn other_midi_devices_round_trip_with_their_own_contexts() {
        let dir = std::env::temp_dir().join(format!("vibeconsole-devices-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("mappings.tsv");
        let mut config = Config::default();
        assert_eq!(config.device_context("Launchkey"), None);
        config.midi_devices = vec!["Launchkey".into(), "nanoPAD2".into()];
        config.midi_active = Some("nanoPAD2".into());
        let context = config.device_context("nanoPAD2").unwrap();
        assert_eq!(context, Context::midi(1));
        let mut mapping = Mapping::new(Control::note(1, 60).unwrap(), "F5", "hold").unwrap();
        mapping.context = context;
        mapping.label = "nanoPAD2 note 60".into();
        config.mappings = vec![mapping];
        save_config(&path, &config).unwrap();
        let text = saved_text(&path);
        assert!(text.contains("\nmidi-devices\t2\nmidi-device\tLaunchkey\nmidi-device\tnanoPAD2\nmidi-active\tnanoPAD2\n"));
        assert!(text.contains("\tmidi\tnote\t1\t60\t"));
        assert_eq!(load_config(&path).unwrap(), config);
        assert_eq!(program_label(context), "Other MIDI device 2");
        // Refused: a mapping for a device that isn't listed, an active device that isn't
        // listed, a name that could break the file, and feedback on another device.
        let mut bad = config.clone();
        bad.mappings[0].context = Context::midi(2);
        assert!(save_config(&path, &bad).is_err());
        let mut bad = config.clone();
        bad.midi_active = Some("Missing".into());
        assert!(save_config(&path, &bad).is_err());
        for name in ["", "-", "a\tb", "line\nbreak", &"x".repeat(65)] {
            let mut bad = config.clone();
            bad.midi_devices[0] = name.into();
            assert!(save_config(&path, &bad).is_err(), "{name:?}");
        }
        let mut bad = config.clone();
        bad.mappings[0].feedback.tempo = Some(120);
        assert!(save_config(&path, &bad).is_err());
        assert_eq!(saved_text(&path), text);
        fs::remove_dir_all(dir).unwrap();
    }

    /// v7 ticket 12: an app profile holds overrides only. Its pads and buttons replace
    /// the Default ones in the same context; everything else keeps its Default meaning.
    #[test]
    fn app_profiles_round_trip_and_override_only_what_they_set() {
        let dir = std::env::temp_dir().join(format!("vibeconsole-profiles-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("mappings.tsv");
        let pad1 = Control::from_note(10, 36).unwrap();
        let pad2 = Control::from_note(10, 37).unwrap();
        let mut config = Config {
            mappings: vec![
                Mapping::new(pad1, "F1", "hold").unwrap(),
                Mapping::new(pad2, "F2", "hold").unwrap(),
            ],
            ..Config::default()
        };
        let mut firefox_pad1 = Mapping::new(pad1, "Ctrl+T", "hold").unwrap();
        firefox_pad1.label = "Bank A Pad 1".into();
        config.profiles = vec![Profile {
            name: "Firefox".into(),
            apps: vec![
                "firefox.desktop".into(),
                "org.mozilla.firefox.desktop".into(),
            ],
            mappings: vec![firefox_pad1],
        }];
        save_config(&path, &config).unwrap();
        let text = saved_text(&path);
        assert!(text.contains(
            "\nprofiles\t1\nprofile\tFirefox\tfirefox.desktop,org.mozilla.firefox.desktop\t1\n0\t"
        ));
        let loaded = load_config(&path).unwrap();
        assert_eq!(loaded, config);
        assert_eq!(
            loaded.profile_for("firefox.desktop").unwrap().name,
            "Firefox"
        );
        assert!(loaded.profile_for("org.gnome.Ptyxis.desktop").is_none());
        let profile = loaded.profile_for("firefox.desktop");
        let set = overlay(&loaded.mappings, profile, Context::akai(0));
        assert_eq!(set.len(), 2);
        assert_eq!(
            set.iter().find(|m| m.control == pad1).unwrap().keys,
            ["Ctrl", "T"]
        );
        assert_eq!(set.iter().find(|m| m.control == pad2).unwrap().keys, ["F2"]);
        assert_eq!(
            overlay(&loaded.mappings, None, Context::akai(0)),
            loaded.mappings
        );
        // Refused, keeping the file: bad names and app IDs, an app in two profiles, and
        // overrides that aren't plain pads/buttons without feedback.
        let refused = |change: &dyn Fn(&mut Config)| {
            let mut bad = config.clone();
            change(&mut bad);
            assert!(save_config(&path, &bad).is_err());
            assert_eq!(saved_text(&path), text);
        };
        refused(&|c| c.profiles[0].name = "".into());
        refused(&|c| c.profiles[0].name = "a\tb".into());
        refused(&|c| c.profiles[0].apps = vec!["../evil.desktop".into()]);
        refused(&|c| c.profiles[0].apps = vec!["firefox.desktop; rm -rf ~".into()]);
        refused(&|c| {
            let mut other = c.profiles[0].clone();
            other.name = "Other".into();
            other.mappings.clear();
            c.profiles.push(other);
        });
        refused(&|c| c.profiles[0].mappings[0].feedback.tempo = Some(120));
        fs::remove_dir_all(dir).unwrap();
    }

    /// v7 ticket 12: a focus change is a transition: a key held under Default is released,
    /// its release sends nothing, and the next press uses the profile's action.
    #[test]
    fn focus_change_releases_held_keys_and_the_next_press_uses_the_profile() {
        use crate::key::Key;
        let pad = Control::from_note(10, 36).unwrap();
        let default = vec![Mapping::new(pad, "F1", "hold").unwrap()];
        let profile = Profile {
            name: "Firefox".into(),
            apps: vec!["firefox.desktop".into()],
            mappings: vec![Mapping::new(pad, "F2", "hold").unwrap()],
        };
        let mut keyboard =
            crate::keyboard::Keyboard::new(&overlay(&default, None, Context::akai(0))).unwrap();
        keyboard.resume();
        let mut sent = Vec::new();
        let mut emit = |key, down| {
            sent.push((key, down));
            Ok(())
        };
        keyboard
            .observe(crate::Event::Press(pad), &mut emit)
            .unwrap();
        // Firefox focused: what the session does on a profile change.
        keyboard.pause(&mut emit).unwrap();
        keyboard
            .prepare_connection(
                &overlay(&default, Some(&profile), Context::akai(0)),
                &[pad].into(),
                &mut false,
            )
            .unwrap();
        keyboard.resume();
        keyboard
            .observe(
                crate::Event::Release(pad, crate::ReleaseType::NoteOff),
                &mut emit,
            )
            .unwrap();
        keyboard
            .observe(crate::Event::Press(pad), &mut emit)
            .unwrap();
        assert_eq!(
            sent,
            [
                (Key::KEY_F1, true),
                (Key::KEY_F1, false),
                (Key::KEY_F2, true),
            ]
        );
    }

    /// v7 ticket 13: profiles cycle Default -> each profile -> Default; a saved lock pins
    /// one (or Default) whatever app is focused; "Default" can't name a profile.
    #[test]
    fn profiles_cycle_and_a_saved_lock_ignores_focus() {
        let dir = std::env::temp_dir().join(format!("vibeconsole-lock-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("mappings.tsv");
        let profile = |name: &str, app: &str| Profile {
            name: name.into(),
            apps: vec![app.into()],
            mappings: Vec::new(),
        };
        let mut config = Config {
            profiles: vec![
                profile("Orca", "orca.desktop"),
                profile("Firefox", "firefox.desktop"),
            ],
            ..Config::default()
        };
        assert_eq!(config.cycle(None, true).as_deref(), Some("Orca"));
        assert_eq!(config.cycle(Some("Orca"), true).as_deref(), Some("Firefox"));
        assert_eq!(config.cycle(Some("Firefox"), true), None);
        assert_eq!(config.cycle(None, false).as_deref(), Some("Firefox"));
        assert_eq!(
            config.choice(Some("firefox.desktop")).as_deref(),
            Some("Firefox")
        );
        assert_eq!(config.choice(Some("gedit.desktop")), None);
        config.lock = Some(Lock::Profile("Orca".into()));
        assert_eq!(
            config.choice(Some("firefox.desktop")).as_deref(),
            Some("Orca")
        );
        save_config(&path, &config).unwrap();
        assert!(saved_text(&path).contains("\nprofile-lock\tOrca\n"));
        assert_eq!(load_config(&path).unwrap(), config);
        config.lock = Some(Lock::Default);
        assert_eq!(config.choice(Some("firefox.desktop")), None);
        save_config(&path, &config).unwrap();
        assert_eq!(load_config(&path).unwrap().lock, Some(Lock::Default));
        let mut bad = config.clone();
        bad.lock = Some(Lock::Profile("Missing".into()));
        assert!(save_config(&path, &bad).is_err());
        let mut bad = config.clone();
        bad.profiles[0].name = "default".into();
        assert!(save_config(&path, &bad).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    /// v7 ticket 14: a profile exports to one file and imports back the same; an import is
    /// checked in full and refused whole; file names stay inside their folder.
    #[test]
    fn profiles_export_and_import_whole_or_not_at_all() {
        let pad = Control::from_note(10, 36).unwrap();
        let profile = Profile {
            name: "Firefox".into(),
            apps: vec!["firefox.desktop".into()],
            mappings: vec![Mapping::new(pad, "Ctrl+T", "hold").unwrap()],
        };
        let text = export_profile(&profile).unwrap();
        assert!(text.starts_with("vibeconsole-profile-v1\nprofile\tFirefox\tfirefox.desktop\t1\n"));
        let config = Config::default();
        assert_eq!(import_profile(&text, &config).unwrap(), profile);
        // A name that exists, an app another profile has, a bad action or name, extra or
        // missing lines, another file type: all refused.
        let mut taken = config.clone();
        taken.profiles.push(profile.clone());
        assert!(import_profile(&text, &taken).is_err());
        let mut app_taken = taken.clone();
        app_taken.profiles[0].name = "Other".into();
        assert!(import_profile(&text, &app_taken).is_err());
        for bad in [
            text.replace("Ctrl+T", "Ctrl+Bogus"),
            text.replace("\tshortcut\t", "\tcommand:x\t"),
            text.replace("profile\tFirefox", "profile\tDefault"),
            text.replace("firefox.desktop", "../../etc/passwd"),
            text.replace("\t1\n", "\t2\n"),
            format!("{text}0\textra\n"),
            text.replace("vibeconsole-profile-v1", "vibeconsole-mappings-v16"),
            String::new(),
        ] {
            assert!(import_profile(&bad, &config).is_err(), "{bad:?}");
        }
        assert_eq!(profile_file_name("Firefox"), "Firefox.profile");
        assert_eq!(profile_file_name("../evil/x"), "evil-x.profile");
        assert_eq!(profile_file_name("Orca: agents"), "Orca-agents.profile");
    }

    /// v7 ticket 24: favourites round-trip and survive an edited action.
    #[test]
    fn favourites_round_trip_and_follow_the_control() {
        let dir = std::env::temp_dir().join(format!("vibeconsole-favs-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("mappings.tsv");
        let pad = Control::from_note(10, 36).unwrap();
        let mapping = Mapping::new(pad, "F1", "hold").unwrap();
        let config = Config {
            mappings: vec![mapping.clone()],
            favourites: vec![favourite_key(&mapping), profile_favourite_key("Orca")],
            ..Config::default()
        };
        save_config(&path, &config).unwrap();
        assert_eq!(load_config(&path).unwrap(), config);
        let edited = Mapping::new(pad, "F2", "toggle").unwrap();
        assert_eq!(favourite_key(&edited), favourite_key(&mapping));
        let mut bad = config.clone();
        bad.favourites.push(bad.favourites[0].clone());
        assert!(save_config(&path, &bad).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    /// v7 ticket 25: a preset brings back mappings, profiles and their devices; settings
    /// stay; a lock on a profile the preset lacks is dropped.
    /// v7.7 ticket 182: Map agents offers a jump to each tmux agent and accepts only those.
    #[test]
    fn map_agents_offers_and_checks_tmux_jumps() {
        let config = Config::default(); // claude and codex, in tmux
        let pad = Control::button(1);
        let devices = profile_devices(&config, Context::akai(0), None);
        let request = map_agents_request("", &devices, &config).unwrap();
        assert!(
            request.contains("- jump to claude: tmux-jump:claude\n"),
            "{request}"
        );
        let jump = |window: &str| {
            vec![
                Mapping::new_action(
                    pad,
                    Input::Pad,
                    crate::actions::Action::TmuxJump(window.into()),
                )
                .unwrap(),
            ]
        };
        assert!(check_agent_mappings("", &jump("codex"), &config).is_ok());
        assert!(check_agent_mappings("", &jump("ghost"), &config).is_err());
    }
    /// v9 ticket 166: the same for an agent in Rex, by its name; one elsewhere, or not there,
    /// is refused.
    #[test]
    fn map_agents_offers_and_checks_rex_jumps() {
        let mut config = Config::default();
        config.agents[0].host = Host::Rex;
        let devices = profile_devices(&config, Context::akai(0), None);
        let request = map_agents_request("", &devices, &config).unwrap();
        assert!(
            request.contains("- jump to claude: rex-attach:claude\n"),
            "{request}"
        );
        assert!(!request.contains("rex-attach:codex"), "{request}");
        let check = |name: &str| {
            let jump = crate::actions::Action::RexAttach(name.into());
            let jump = Mapping::new_action(Control::button(1), Input::Pad, jump).unwrap();
            check_agent_mappings("", &[jump], &config)
        };
        assert!(check("claude").is_ok());
        for refused in ["codex", "ghost"] {
            let error = check(refused).unwrap_err().to_string();
            assert!(
                error.contains("isn't a jump to one of your agents"),
                "{error}"
            );
        }
    }
    /// v7.7 ticket 175: the one-shot command is the binary, its fixed arguments (and
    /// Ollama's model), then the request as one argument; cycling skips agents that aren't
    /// installed or have no checked one-shot command (Oh My Pi).
    #[test]
    fn default_agent_one_shot_and_cycling() {
        let mut look = Look::default();
        let request = "a; rm -rf ~ \"quoted\"";
        assert_eq!(one_shot(&look, request).unwrap(), ["claude", "-p", request]);
        // v9 ticket 25: Pi runs its tools without asking, so an Ask gets only the reading ones.
        look.default_agent = AgentKind::Pi;
        assert_eq!(
            one_shot(&look, request).unwrap().join(" "),
            format!("pi --tools read,grep,find,ls --no-mcp -p {request}")
        );
        look.default_agent = AgentKind::ClaudeCode;
        look.default_agent = AgentKind::Codex;
        assert_eq!(
            one_shot(&look, request).unwrap(),
            ["codex", "exec", request]
        );
        look.default_agent = AgentKind::Ollama;
        look.agent_model = "llama3.2".into();
        assert_eq!(
            one_shot(&look, request).unwrap(),
            ["ollama", "run", "llama3.2", request]
        );
        look.default_agent = AgentKind::OhMyPi;
        look.agent_model.clear();
        assert!(one_shot(&look, request).is_err());
        // Each agent's saved name loads back as that agent.
        assert!(
            AgentKind::ALL
                .iter()
                .all(|k| AgentKind::parse(k.name()) == Some(*k))
        );
        let installed = |have: &'static [&'static str]| move |b: &str| have.contains(&b);
        assert_eq!(
            AgentKind::ClaudeCode.next_default(installed(&["claude", "omp", "gemini"])),
            AgentKind::GeminiCli
        );
        assert_eq!(
            AgentKind::GeminiCli.next_default(installed(&["claude", "omp", "gemini"])),
            AgentKind::ClaudeCode
        );
        assert_eq!(
            AgentKind::ClaudeCode.next_default(installed(&["claude"])),
            AgentKind::ClaudeCode
        );
        assert_eq!(
            AgentKind::ClaudeCode.next_default(installed(&["omp"])),
            AgentKind::ClaudeCode
        );
    }
    #[test]
    fn presets_bring_back_the_setup_and_keep_settings() {
        let pad = Control::from_note(10, 36).unwrap();
        let preset = Config {
            mappings: vec![Mapping::new(pad, "F1", "hold").unwrap()],
            ..Config::default()
        };
        let config = Config {
            start_flow: false,
            profiles: vec![Profile {
                name: "Orca".into(),
                apps: vec!["orca.desktop".into()],
                mappings: Vec::new(),
            }],
            lock: Some(Lock::Profile("Orca".into())),
            ..Config::default()
        };
        let next = apply_preset(&config, &preset);
        assert_eq!(next.mappings, preset.mappings);
        assert!(next.profiles.is_empty());
        assert_eq!(next.lock, None);
        assert!(!next.start_flow, "settings stay");
        assert_eq!(preset_file_name("Work: day"), "Work-day.preset");
        assert_eq!(preset_file_name("../x"), "x.preset");
    }

    /// v7 ticket 26: the profile is cut out of Claude's reply and checked like an import.
    #[test]
    fn claudes_reply_is_cut_to_the_profile_and_checked_like_an_import() {
        let pad = Control::from_note(10, 36).unwrap();
        let profile = Profile {
            name: "Firefox".into(),
            apps: vec!["firefox.desktop".into()],
            mappings: vec![Mapping::new(pad, "Ctrl+T", "hold").unwrap()],
        };
        let file = export_profile(&profile).unwrap();
        let reply = format!("Here is your profile:\n\n```\n{file}```\nEnjoy!\n");
        let text = profile_text_from_reply(&reply).unwrap();
        assert_eq!(text, file);
        let config = Config::default();
        assert_eq!(import_profile(&text, &config).unwrap(), profile);
        assert_eq!(profile_text_from_reply("Sorry, I can't."), None);
        let broken = reply.replace("Ctrl+T", "Ctrl+Nope");
        assert!(import_profile(&profile_text_from_reply(&broken).unwrap(), &config).is_err());
        let with_pads = Config {
            mappings: vec![Mapping::new(pad, "F1", "hold").unwrap()],
            ..Config::default()
        };
        let devices = profile_devices(&with_pads, Context::akai(0), None);
        let request = profile_request("firefox.desktop", "Tabs on the pads.", &devices).unwrap();
        assert!(request.contains("vibeconsole-profile-v1") && request.contains("Bank A Pad 1"));
        // v7 ticket 104: whatever the setup holds (knobs, lit pads), the example is a plain
        // shortcut on a real control, so Claude copies a line that parses.
        let example = request
            [request.find(PROFILE_HEADER).unwrap()..request.find("Rules:").unwrap()]
            .to_owned();
        assert!(
            example.contains("\tCtrl+T\t") && example.contains("\tshortcut\t"),
            "{example}"
        );
        // v7 ticket 141: both devices list every control by name with a ready line, and a
        // reply naming a control the devices lack is refused.
        let devices = profile_devices(&Config::default(), Context::akai(0), None);
        let request = profile_request("firefox.desktop", "Tabs.", &devices).unwrap();
        assert!(request.contains("Akai MPK mini 3:") && request.contains("Xbox controller:"));
        assert!(request.contains("- Bank B Pad 8: ") && request.contains("- Xbox A: "));
        assert!(!request.contains("Guide") && !request.contains("- Xbox LB: "));
        assert!(!request.to_lowercase().contains("note 123"));
        let mut good = Profile {
            name: "Both".into(),
            apps: vec!["firefox.desktop".into()],
            mappings: vec![
                Mapping::new(Control::from_note(10, 36).unwrap(), "Ctrl+T", "hold").unwrap(),
                Mapping::new(Control::button(0), "Ctrl+T", "hold").unwrap(),
            ],
        };
        good.mappings[0].label = "raw".into();
        check_profile_controls(&mut good, &devices).unwrap();
        assert_eq!(good.mappings[0].label, "Bank A Pad 1");
        let words = profile_in_words(&good);
        assert!(
            words
                .contains("Bank A Pad 1 on the Akai MPK mini 3 presses Ctrl+T in firefox.desktop.")
        );
        assert!(words.contains("Xbox A on the Xbox controller presses Ctrl+T"));
        let mut odd = good.clone();
        odd.mappings
            .push(Mapping::new(Control::note(3, 123).unwrap(), "F1", "hold").unwrap());
        let error = check_profile_controls(&mut odd, &devices)
            .unwrap_err()
            .to_string();
        assert!(
            error.starts_with("override 3:") && error.contains("chosen devices"),
            "{error}"
        );
        // v7.7 ticket 266: the stick directions are Xbox controls too, in every Xbox program
        // and layer; the layer key and the Xbox button stay out.
        assert!(request.contains("- Xbox Right stick down: "), "{request}");
        let stick = |id: u8, context: Context| {
            let mut m = Mapping::new(Control::button(id), "PageDown", "hold").unwrap();
            m.context = context;
            m
        };
        let right_down = crate::gamepad::STICK_BASE + 5;
        let mut sticks = Profile {
            name: "AI".into(),
            apps: Vec::new(),
            mappings: vec![
                stick(right_down, Context::xbox(1, 1)),
                stick(right_down, Context::xbox(2, 1)),
                stick(right_down, Context::xbox(5, 2)),
            ],
        };
        check_profile_controls(&mut sticks, &devices).unwrap();
        assert_eq!(sticks.mappings[1].label, "Xbox Right stick down");
        let mut layer_key = Profile {
            mappings: vec![stick(4, Context::xbox(2, 1))],
            ..sticks.clone()
        };
        assert!(check_profile_controls(&mut layer_key, &devices).is_err());
    }

    /// Review fix: a v16 file written before devices, profiles, the lock or favourites
    /// existed still loads, with their safe defaults.
    #[test]
    fn early_v16_files_load_with_defaults_for_later_records() {
        let config = Config {
            mappings: vec![
                Mapping::new(Control::from_note(10, 36).unwrap(), "F1", "hold").unwrap(),
            ],
            ..Config::default()
        };
        let dir =
            std::env::temp_dir().join(format!("vibeconsole-early-v16-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("mappings.tsv");
        save_config(&path, &config).unwrap();
        let full = saved_text(&path);
        let early = full.replace(
            "midi-devices\t0\nmidi-active\t-\nxbox-programs\t-\t-\t-\t-\t-\t-\t-\t-\nprofiles\t0\nprofile-lock\t-\nfavourites\t0\nsequences\t0\n",
            "",
        );
        assert_ne!(early, full);
        assert_eq!(parse_config(&early).unwrap(), config);
        let without_favourites = full.replace("favourites\t0\n", "");
        assert_eq!(parse_config(&without_favourites).unwrap(), config);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn round_trip_replacement_and_failures_preserve_saved_mappings() {
        let directory =
            std::env::temp_dir().join(format!("vibeconsole-config-test-{}", std::process::id()));
        fs::create_dir(&directory).unwrap();
        let path = directory.join("mappings.tsv");
        assert!(load(&path).unwrap().is_empty());
        let pad = Control::from_note(10, 36).unwrap();
        let mapping = Mapping::new(pad, "shift", "hold").unwrap();
        save(&path, std::slice::from_ref(&mapping)).unwrap();
        assert_eq!(load(&path).unwrap(), vec![mapping]);

        let replacement = Mapping::new(pad, "k + control + alt", "toggle").unwrap();
        assert_eq!(replacement.keys.join("+"), "Ctrl+Alt+K");
        let bank_b = Mapping::new(Control::from_note(10, 44).unwrap(), "F12", "hold").unwrap();
        let valid = vec![replacement.clone(), bank_b];
        save(&path, &valid).unwrap();
        assert_eq!(load(&path).unwrap(), valid);
        let previous = config_bytes(&path);

        for shortcut in ["", "Ctrl++K", "Ctrl+Control", "F13", "shell:ls", "Ctrl+☃"] {
            assert!(Mapping::new(pad, shortcut, "hold").is_err());
        }
        assert!(Mapping::new(pad, "Shift", "macro").is_err());
        let mut invalid = replacement.clone();
        invalid.keys = vec!["Unknown".to_owned()];
        assert!(save(&path, &[invalid]).is_err());
        assert!(save(&path, &[replacement.clone(), replacement]).is_err());
        assert_eq!(config_bytes(&path), previous);

        let temporary = path.with_file_name("mappings.json.tmp");
        fs::create_dir(&temporary).unwrap(); // a leftover file is cleared; a folder blocks
        assert!(save(&path, &[]).is_err());
        assert_eq!(config_bytes(&path), previous);
        assert!(temporary.is_dir());

        for malformed in [
            "",
            "vibeconsole-mappings-v2\n",
            "vibeconsole-mappings-v1\n09e8:1049\tnote\t10\t36\thold\tBogus\n",
            "vibeconsole-mappings-v1\n09e8:1049\tcc\t10\t36\thold\tShift\n",
            "vibeconsole-mappings-v1\nother\tnote\t10\t36\thold\tShift\n",
            "vibeconsole-mappings-v1\n09e8:1049\tnote\t1\t36\thold\tShift\n",
            "vibeconsole-mappings-v1\n09e8:1049\tnote\t10\t52\thold\tShift\n",
        ] {
            fs::write(&path, malformed).unwrap();
            assert!(load_tsv(&path).is_err(), "the move refuses it");
        }
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn old_flow_start_and_repair_mappings_load_as_the_merged_command() {
        let mut text = "vibeconsole-mappings-v9\nidle\t-\t-\t-\n".to_owned();
        for context in 1..8 {
            text.push_str(&format!("program-idle\t{context}\t-\t-\t-\n"));
        }
        text.push_str("start-flow\ton\nagents\t0\n");
        for (note, action) in [(36, "flow-start"), (37, "flow-repair")] {
            text.push_str(&format!(
                "0\tBank A Pad {}\tpad\t09e8:1049\tnote\t10\t{note}\t0\ttrigger\t-\t-\t-\t-\t{action}\t-\n",
                note - 35
            ));
        }
        let config = parse_config(&text).unwrap();
        assert!(
            config
                .mappings
                .iter()
                .all(|m| m.action == crate::actions::Action::Flow)
        );
        let dir =
            std::env::temp_dir().join(format!("vibeconsole-flow-merge-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mappings.tsv");
        save_config(&path, &config).unwrap();
        let saved = saved_text(&path);
        assert!(saved.starts_with("vibeconsole-mappings-v34\n"));
        assert!(saved.contains("\tflow\t") && !saved.contains("flow-start"));
        assert_eq!(load_config(&path).unwrap(), config);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn launcher_toggle_round_trips_and_old_launchers_keep_no_second_press() {
        use crate::actions::Action;
        let old = "vibeconsole-mappings-v10\nidle\t-\t-\t-\nprogram-idle\t1\t-\t-\t-\nprogram-idle\t2\t-\t-\t-\nprogram-idle\t3\t-\t-\t-\nprogram-idle\t4\t-\t-\t-\nprogram-idle\t5\t-\t-\t-\nprogram-idle\t6\t-\t-\t-\nprogram-idle\t7\t-\t-\t-\nstart-flow\ton\nagents\t0\n0\tBank A Pad 1\tpad\t09e8:1049\tnote\t10\t36\t0\ttrigger\t-\t-\t-\t-\tapp:/usr/share/applications/org.gnome.Ptyxis.desktop\t-\n";
        let mut config = parse_config(old).unwrap();
        assert_eq!(
            config.mappings[0].action,
            Action::Application("/usr/share/applications/org.gnome.Ptyxis.desktop".into())
        );
        config.mappings[0].action = Action::AppToggle {
            path: "/usr/share/applications/org.gnome.Ptyxis.desktop".into(),
            close: false,
        };
        let dir = std::env::temp_dir().join(format!("vibeconsole-toggle-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mappings.tsv");
        save_config(&path, &config).unwrap();
        assert!(saved_text(&path).starts_with("vibeconsole-mappings-v34\n"));
        assert_eq!(load_config(&path).unwrap(), config);
        fs::remove_dir_all(dir).unwrap();
    }

    /// Tickets 09–10: status feedback is a saved per-mapping option, off by default, and only
    /// for actions with observable state.
    #[test]
    fn status_feedback_is_saved_off_by_default_and_only_for_observable_actions() {
        use crate::actions::{Action, Target};
        let old = "vibeconsole-mappings-v10\nidle\t-\t-\t-\nprogram-idle\t1\t-\t-\t-\nprogram-idle\t2\t-\t-\t-\nprogram-idle\t3\t-\t-\t-\nprogram-idle\t4\t-\t-\t-\nprogram-idle\t5\t-\t-\t-\nprogram-idle\t6\t-\t-\t-\nprogram-idle\t7\t-\t-\t-\nstart-flow\ton\nagents\t0\n0\tBank A Pad 1\tpad\t09e8:1049\tnote\t10\t36\t0\ttrigger\t-\t-\t-\t-\tcommand:Bank-A-Pad-1:/tmp:claude\t-\n";
        let mut config = parse_config(old).unwrap();
        assert!(!config.mappings[0].status);
        config.mappings[0].status = true;
        let dir =
            std::env::temp_dir().join(format!("vibeconsole-status-option-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mappings.tsv");
        save_config(&path, &config).unwrap();
        let text = saved_text(&path);
        assert!(text.starts_with("vibeconsole-mappings-v34\n") && text.contains("\tstatus\n"));
        assert_eq!(load_config(&path).unwrap(), config);
        let pad = Control::from_note(10, 37).unwrap();
        for (action, observable) in [
            (Action::Flow, true),
            (
                Action::Sequence(vec![crate::actions::Step::Wait(100)]),
                true,
            ),
            (Action::Application("/a/b.desktop".into()), true),
            (
                Action::Prompt {
                    file: "p".into(),
                    target: Target::Agent("claude".into()),
                    enter: true,
                },
                true,
            ),
            (
                Action::Prompt {
                    file: "p".into(),
                    target: Target::Focused { shift: false },
                    enter: true,
                },
                false,
            ),
            (Action::OutputMute, false),
        ] {
            let mut mapping = Mapping::new_action(pad, Input::Pad, action).unwrap();
            mapping.status = true;
            assert_eq!(
                mapping.validate().is_ok(),
                observable,
                "{}",
                mapping.action_label()
            );
        }
        let mut shortcut = Mapping::new(pad, "Shift", "hold").unwrap();
        shortcut.status = true;
        assert!(shortcut.validate().is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    /// v7.9 ticket 34: `${SELECTION}` and `${CLIPBOARD}` belong to prompt text only. Either
    /// word in a command, a directory, an agent's launch or a name is refused at save, and the
    /// saved files keep their bytes; a prompt file whose text has them saves as before.
    #[test]
    fn selection_and_clipboard_words_are_refused_outside_prompt_text() {
        use crate::actions::{Action, Target};
        let dir = std::env::temp_dir().join(format!("vibeconsole-paste-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("prompts")).unwrap();
        fs::write(dir.join("prompts/explain"), "Explain this: ${SELECTION}").unwrap();
        let path = dir.join("mappings.tsv");
        let mut config = Config {
            agents: vec![Agent::new("claude", "claude", "claude").unwrap()],
            ..Config::default()
        };
        let pad = |note| Control::from_note(10, note).unwrap();
        let prompt = Action::Prompt {
            file: "explain".into(),
            target: Target::Agent("claude".into()),
            enter: true,
        };
        let command = |dir: &str, line: &str| Action::Command {
            window: "w".into(),
            dir: dir.into(),
            line: line.into(),
        };
        config.mappings = vec![
            Mapping::new_action(pad(36), Input::Pad, prompt).unwrap(),
            Mapping::new_action(pad(37), Input::Pad, command("/tmp", "ls")).unwrap(),
        ];
        save_config(&path, &config).unwrap();
        let before = config_bytes(&path);
        for word in ["${SELECTION}", "${CLIPBOARD}"] {
            type Edit = Box<dyn Fn(&mut Config)>;
            let mut bad: Vec<Edit> = vec![
                Box::new(move |c| c.mappings[1].action = command("/tmp", &format!("echo {word}"))),
                Box::new(move |c| c.mappings[1].action = command(&format!("/tmp/{word}"), "ls")),
                Box::new(move |c| c.agent_dir = Some(format!("/tmp/{word}"))),
                Box::new(move |c| c.projects = vec![crate::projects::Project::new("p", word)]),
                Box::new(move |c| c.agents[0].launch = format!("claude {word}")),
                Box::new(move |c| c.agents[0].name = word.into()),
                Box::new(move |c| {
                    c.mappings[0].action = Action::Prompt {
                        file: word.into(),
                        target: Target::Agent("claude".into()),
                        enter: true,
                    }
                }),
            ];
            for (i, bad) in bad.drain(..).enumerate() {
                let mut changed = config.clone();
                bad(&mut changed);
                let error = save_config(&path, &changed).unwrap_err().to_string();
                // Commands, directories and the launch line name the rule; names were already
                // letters, digits, -, _ and . only.
                let why = if i < 5 {
                    "work only in prompt text"
                } else {
                    "simple names"
                };
                assert!(error.contains(why), "{word} case {i}: {error}");
                assert_eq!(config_bytes(&path), before, "{word} case {i}");
            }
        }
        // A file written before this rule (a shell's own ${CLIPBOARD}) still loads.
        let mut old = config.clone();
        old.mappings[1].action = command("/tmp", "echo ${CLIPBOARD}");
        let file = path.with_file_name("mappings.json");
        fs::write(&file, crate::config::text("mappings.json", &old).unwrap()).unwrap();
        assert_eq!(load_config(&path).unwrap().mappings, old.mappings);
        fs::remove_dir_all(dir).unwrap();
    }

    /// Tickets 11–12: Settings data. Old configs load with no default directory, no agent
    /// overrides and empty variable lists; everything round-trips; bad input never saves.
    #[test]
    fn settings_directories_and_variables_migrate_round_trip_and_validate() {
        let old = "vibeconsole-mappings-v11\nidle\t-\t-\t-\nprogram-idle\t1\t-\t-\t-\nprogram-idle\t2\t-\t-\t-\nprogram-idle\t3\t-\t-\t-\nprogram-idle\t4\t-\t-\t-\nprogram-idle\t5\t-\t-\t-\nprogram-idle\t6\t-\t-\t-\nprogram-idle\t7\t-\t-\t-\nstart-flow\ton\nagents\t1\nagent\tclaude\tclaude\tclaude\n";
        let mut config = parse_config(old).unwrap();
        assert_eq!(config.agent_dir, None);
        assert_eq!(config.agents[0].project, None);
        assert!(config.env.is_empty() && config.vars.is_empty());
        let dir = std::env::temp_dir().join(format!("vibeconsole-settings-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("work")).unwrap();
        let path = dir.join("mappings.tsv");
        let work = dir.join("work").to_str().unwrap().to_owned();
        config.vars.push(("WORK".into(), work.clone()));
        config.env.push(("ANTHROPIC_MODEL".into(), "opus".into()));
        config.agent_dir = Some("${WORK}".into());
        let own = config.adopt_folder(&format!("{work}/../work"));
        config.agents[0].project = Some(own);
        config.mappings.push(
            Mapping::new_action(
                Control::from_note(10, 36).unwrap(),
                Input::Pad,
                crate::actions::Action::Command {
                    window: "w".into(),
                    dir: "${WORK}".into(),
                    line: "for f in *; do echo ${f} ${WORK}; done".into(), // the shell's
                },
            )
            .unwrap(),
        );
        save_config(&path, &config).unwrap();
        assert!(saved_text(&path).starts_with("vibeconsole-mappings-v34\n"));
        assert_eq!(load_config(&path).unwrap(), config);
        // ${NAME}: user variable, then startup variable; other text stays; no environment.
        assert!(expand("${HOME}", &config).is_err());
        assert_eq!(
            expand("${WORK}/a $X ${1:-x}", &config).unwrap(),
            format!("{work}/a $X ${{1:-x}}")
        );
        assert_eq!(expand("${ANTHROPIC_MODEL}", &config).unwrap(), "opus");
        assert!(
            expand("${NOPE_NOT_SET_ANYWHERE}", &config)
                .unwrap_err()
                .to_string()
                .contains("NOPE_NOT_SET_ANYWHERE")
        );
        assert_eq!(
            config.agent_directory(&config.agents[0]).unwrap(),
            Some(format!("{work}/../work"))
        );
        let mut plain = config.agents[0].clone();
        plain.project = None;
        assert_eq!(config.agent_directory(&plain).unwrap(), Some(work.clone()));
        // Invalid input is rejected before save; the file keeps its bytes.
        let before = config_bytes(&path);
        for bad in [
            |c: &mut Config| c.vars.push(("9BAD".into(), "x".into())),
            |c: &mut Config| c.env.push(("OK".into(), "two\nlines".into())),
            |c: &mut Config| c.vars.push(("WORK".into(), "dup".into())),
            |c: &mut Config| c.agent_dir = Some("relative/dir".into()),
            |c: &mut Config| c.agent_dir = Some(String::new()),
            |c: &mut Config| c.projects[0].folder = "${MISSING_VARIABLE_X}".into(),
            |c: &mut Config| {
                c.vars.clear(); // the command still says ${WORK}
            },
        ] {
            let mut changed = config.clone();
            bad(&mut changed);
            assert!(save_config(&path, &changed).is_err());
            assert_eq!(config_bytes(&path), before);
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(test)]
mod pack_tests {
    use super::*;
    use crate::exchange::*;
    /// v7.9 ticket 42: this machine's GNOME shortcuts (testdata/gsettings-gnome-50.tsv).
    pub fn gnome_50(schema: &str, key: &str) -> Option<String> {
        include_str!("../../testdata/gsettings-gnome-50.tsv")
            .lines()
            .filter_map(|l| l.split_once('\t'))
            .find(|(k, _)| *k == format!("{schema} {key}"))
            .map(|(_, v)| v.to_owned())
    }
    /// v7.9 ticket 42: every built-in pack (each browser too) builds, validates and installs
    /// into a fresh setup; the Desktop pack uses this machine's shortcuts and leaves out and
    /// names what GNOME has none for; a layer button is left out, named.
    #[test]
    fn every_starter_pack_loads_and_validates() {
        use crate::actions::Browser;
        let config = Config {
            agents: vec![Agent::new("claude", "claude", "claude").unwrap()],
            ..Default::default()
        };
        for (pack, name) in PACKS.iter().enumerate() {
            for browser in Browser::ALL {
                let (mappings, _) =
                    starter_pack(pack, 3, &config, browser, "claude", &mut gnome_50).unwrap();
                assert!(!mappings.is_empty(), "{name}");
                assert!(mappings.iter().all(|m| m.context == Context::xbox(3, 1)));
                let (next, added, replaced) = install_pack(&config, &mappings).unwrap();
                assert_eq!(added.len() + replaced.len(), mappings.len());
                serialize_config(&next).unwrap();
            }
        }
        let (desktop, left_out) =
            starter_pack(1, 1, &config, Browser::Firefox, "claude", &mut gnome_50).unwrap();
        let keys = |label: &str| {
            desktop
                .iter()
                .find(|m| m.control.label() == label)
                .map(|m| (m.keys.join("+"), m.risky))
        };
        assert_eq!(
            keys("Xbox A"),
            Some(("Meta".into(), false)),
            "overview: Super"
        );
        assert_eq!(keys("Xbox X"), Some(("Meta+Tab".into(), false)));
        assert_eq!(keys("Xbox D-pad left"), Some(("Meta+PageUp".into(), false)));
        assert_eq!(
            keys("Xbox B"),
            Some(("Alt+F4".into(), true)),
            "close: a 1 s hold"
        );
        assert_eq!(keys("Xbox Y"), Some(("Alt+F10".into(), false)));
        assert_eq!(
            left_out,
            [
                "Fullscreen: GNOME has no shortcut for it here",
                "Tile left: GNOME has no shortcut for it here",
                "Tile right: GNOME has no shortcut for it here"
            ]
        );
        // Without a maximize shortcut (as on 15 Nov 2026) it is left out too.
        let mut no_max = |schema: &str, key: &str| {
            (key != "toggle-maximized")
                .then(|| gnome_50(schema, key))
                .flatten()
        };
        let (_, left_out) =
            starter_pack(1, 1, &config, Browser::Firefox, "claude", &mut no_max).unwrap();
        assert!(
            left_out.contains(&"Maximize or restore: GNOME has no shortcut for it here".into())
        );
        // Text editing: LB is the layer 2 button, so its word jump is left out.
        let (text, left_out) =
            starter_pack(0, 1, &config, Browser::Firefox, "claude", &mut gnome_50).unwrap();
        assert_eq!(left_out, ["Xbox LB: it is the layer 2 button"]);
        assert!(
            text.iter()
                .any(|m| m.control.label() == "Xbox RB" && m.keys == ["Ctrl", "Right"])
        );
        // Chrome has no tab search.
        let (_, left_out) =
            starter_pack(2, 1, &config, Browser::Chrome, "claude", &mut gnome_50).unwrap();
        assert_eq!(
            left_out,
            ["Search tabs: Google Chrome has no shortcut for it"]
        );
        // GNOME's shortcut words.
        for (output, keys) in [
            ("'Super'", Some("Meta")),
            ("['<Super><Alt>Left']", Some("Meta+Alt+Left")),
            ("['<Primary><Shift>z']", Some("Ctrl+Shift+Z")),
            ("['<Super>Above_Tab']", Some("Meta+Grave")),
            ("['<ctrl><Mod1>Prior']", Some("Ctrl+Alt+PageUp")),
            ("['Caps_Lock']", Some("CapsLock")),
            ("['<Mod4>bracketleft']", Some("Meta+LeftBracket")),
            ("@as []", None),
            ("['<Hyper>x']", None),
            ("['<Super>XF86Explorer']", None),
        ] {
            assert_eq!(gnome_shortcut(output).as_deref(), keys, "{output}");
        }
    }
}

#[cfg(test)]
mod symbol_tests {
    use super::*;
    /// v7.9 ticket 12: the layout from GNOME's input sources (this machine: `[('xkb', 'us')]`,
    /// read 30 Nov 2026); US offers ! @ # $ % ^ & * ( ); GB its own, naming @ and # left out;
    /// a variant, an unknown layout or an unreadable one offers none and says why.
    #[test]
    fn shift_number_symbols_follow_the_layout() {
        assert_eq!(xkb_layout("[('xkb', 'us')]").as_deref(), Some("us"));
        assert_eq!(
            xkb_layout("[('xkb', 'de+nodeadkeys'), ('xkb', 'us')]").as_deref(),
            Some("de+nodeadkeys")
        );
        assert_eq!(xkb_layout("@a(ss) []"), None);
        let shown = |layout| {
            symbol_keys(layout)
                .0
                .into_iter()
                .map(|(s, _)| s)
                .collect::<Vec<_>>()
        };
        let (us, note) = symbol_keys(Some("us"));
        assert_eq!(
            us.iter()
                .map(|(s, _)| s.split(' ').next().unwrap())
                .collect::<Vec<_>>(),
            ["!", "@", "#", "$", "%", "^", "&", "*", "(", ")"]
        );
        assert_eq!(us[1], ("@ (Shift+2)".into(), "Shift+2".into()));
        assert_eq!(us[9], (") (Shift+0)".into(), "Shift+0".into()));
        assert_eq!(note, None);
        let (gb, note) = symbol_keys(Some("gb"));
        assert_eq!(gb[1].0, "\" (Shift+2)");
        assert_eq!(gb[2].0, "£ (Shift+3)");
        assert_eq!(
            note.as_deref(),
            Some("left out: @ # (not Shift+number on the gb layout)")
        );
        for layout in ["de+nodeadkeys", "fr"] {
            assert!(shown(Some(layout)).is_empty());
            let note = symbol_keys(Some(layout)).1.unwrap();
            assert!(
                note.contains(&format!("the {layout} layout, so no symbols are offered")),
                "{note}"
            );
        }
        assert!(symbol_keys(None).1.unwrap().contains("couldn't be read"));
    }

    /// v7.9 ticket 33: Hold to talk can't be a button's double-tap (Flow's hands-free), nor
    /// share a button with one (it holds its keys while pressed).
    #[test]
    fn hold_to_talk_never_meets_a_double_tap() {
        use crate::gamepad::{Press, with_press};
        let a = crate::Control::button(0);
        let talk = |control| {
            super::Mapping::new_action(
                control,
                super::Input::Pad,
                crate::actions::Action::HoldToTalk,
            )
            .unwrap()
        };
        let mut config = super::Config {
            mappings: vec![talk(with_press(a, Press::Double))],
            ..super::Config::default()
        };
        let error = crate::exchange::serialize_config(&config)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("Hold to talk can't be a double-tap"),
            "{error}"
        );
        let mut shift = super::Mapping::new(a, "Shift", "tap").unwrap();
        shift.control = with_press(a, Press::Double);
        config.mappings = vec![talk(a), shift];
        let error = crate::exchange::serialize_config(&config)
            .unwrap_err()
            .to_string();
        assert!(error.contains("holds its keys while pressed"), "{error}");
    }
}

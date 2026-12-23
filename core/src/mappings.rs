use crate::feedback::{Feedback, Octave, Settings};
use crate::{Control, DEVICE, Result};
use std::collections::HashSet;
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
    pub context: u8,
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

/// Other MIDI devices (v7) use contexts from here up, one per listed device, so their
/// mappings never mix with the Akai's Programs 1–8 or legacy contexts.
pub const DEVICE_CONTEXT: u8 = 240;
/// Xbox controller mappings (v7 ticket 07): one set, active beside whichever MIDI context.
pub const GAMEPAD_CONTEXT: u8 = 239;
/// Xbox layer 2 (v7 ticket 09): what each button does while LB is held.
pub const GAMEPAD_LAYER_2: u8 = 238;
/// v7 ticket 115: the Xbox controller has 8 programs, each with layer 1 and layer 2. Program 1
/// keeps the contexts it always had (239, 238); program N takes the next two below.
pub const XBOX_PROGRAMS: u8 = 8;
/// v7.9 ticket 11: up to 8 layers per Xbox program, one at a time.
pub const XBOX_LAYERS: u8 = 8;
/// Layers 1 and 2 of every program (224–239, as before ticket 11).
const XBOX_TWO_LAYERS: u8 = GAMEPAD_CONTEXT + 1 - 2 * XBOX_PROGRAMS;
/// v7.9 ticket 11 (mappings.json v5): layers 3–8 take the six contexts per program below
/// those (176–223), which no older file can hold, so no saved number changes meaning.
const XBOX_LOWEST: u8 = XBOX_TWO_LAYERS - (XBOX_LAYERS - 2) * XBOX_PROGRAMS;
/// v7.9 ticket 36 (mappings.json v13): the answer layer, the Xbox buttons while Answer the
/// waiting agent runs: one set for every program, just below the lowest Xbox layer.
pub const ANSWER_CONTEXT: u8 = XBOX_LOWEST - 1;
/// v7.9 ticket 41 (mappings.json v20): every button device's keys, one set beside whichever
/// MIDI context; the control's channel says which saved device.
pub const BUTTON_CONTEXT: u8 = ANSWER_CONTEXT - 1;
/// The context of Xbox `program` (1–8), `layer` (1–8).
pub fn xbox_context(program: u8, layer: u8) -> u8 {
    let (program, layer) = (
        program.clamp(1, XBOX_PROGRAMS) - 1,
        layer.clamp(1, XBOX_LAYERS),
    );
    match layer {
        1 | 2 => GAMEPAD_CONTEXT - 2 * program - (layer - 1),
        _ => XBOX_TWO_LAYERS - 1 - (XBOX_LAYERS - 2) * program - (layer - 3),
    }
}
/// The Xbox program (1–8) and layer (1–8) a context is, if it is one.
pub fn xbox_program(context: u8) -> Option<(u8, u8)> {
    if (XBOX_TWO_LAYERS..=GAMEPAD_CONTEXT).contains(&context) {
        let n = GAMEPAD_CONTEXT - context;
        return Some((n / 2 + 1, n % 2 + 1));
    }
    (XBOX_LOWEST..XBOX_TWO_LAYERS).contains(&context).then(|| {
        let n = XBOX_TWO_LAYERS - 1 - context;
        (n / (XBOX_LAYERS - 2) + 1, n % (XBOX_LAYERS - 2) + 3)
    })
}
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
                gamepad_context(m.context)
                    && is_guide_press(m.control)
                    && m.control.direction != 2
                    && !hold_in(list, m)
                    && !hold_in(&config.mappings, m)
            })
        },
    )
}
pub fn gamepad_context(context: u8) -> bool {
    xbox_program(context).is_some()
}
pub fn program_label(context: u8) -> String {
    if let Some((program, layer)) = xbox_program(context) {
        let base = if program == 1 {
            "Xbox controller".to_string()
        } else {
            format!("Xbox Program {program}")
        };
        if layer > 1 {
            format!("{base}, layer {layer}")
        } else {
            base
        }
    } else if context == ANSWER_CONTEXT {
        "Answer layer".into()
    } else if context == BUTTON_CONTEXT {
        "Button devices".into()
    } else if context >= DEVICE_CONTEXT {
        format!("Other MIDI device {}", context - DEVICE_CONTEXT + 1)
    } else if context < 8 {
        format!("Program {}", context + 1)
    } else {
        format!("Legacy context {context} (not one of Programs 1–8)")
    }
}

/// Pads 1–8 of Bank A then Bank B, from a stored program payload (verified 2026-10-07 captures).
pub fn pad_controls(payload: &crate::feedback::Payload) -> Vec<Option<Control>> {
    (0..16)
        .map(|k| Control::note(payload[0x10] + 1, payload[0x24 + 3 * k]))
        .collect()
}

/// Physical position of a control in the verified program, or its raw identity with the reason.
/// Display only: saved identities are unchanged. `program` is the verified (context, payload).
pub fn physical_name(
    control: Control,
    input: Option<Input>,
    context: u8,
    program: Option<&(u8, crate::feedback::Payload)>,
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
        [] => Err(format!("{raw} (not on a {kind} in {program})")),
        _ => Err(format!("{raw} (on several {kind}s in {program})")),
    }
}

pub fn control_name(
    control: Control,
    input: Option<Input>,
    context: u8,
    program: Option<&(u8, crate::feedback::Payload)>,
) -> String {
    physical_name(control, input, context, program).unwrap_or_else(|raw| raw)
}

/// A pad note's gesture as a label suffix ("" for a plain press).
fn note_gesture(control: Control) -> &'static str {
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
    context: u8,
    saved_label: Option<&str>,
    program: Option<&(u8, crate::feedback::Payload)>,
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

impl Mapping {
    /// Joysticks keep their observed axis/side label; other controls are named by position.
    pub fn name(&self, program: Option<&(u8, crate::feedback::Payload)>) -> String {
        if matches!(self.input, Input::Joystick { .. } | Input::Pedal) {
            return self.label.clone();
        }
        control_name(self.control, Some(self.input), self.context, program)
    }

    /// The name in a uses list (tickets 306, 309): a pad keeps its hold, double-tap or hard
    /// press; named from the verified program only (no saved label), never guessed.
    pub fn uses_name(&self, program: Option<&(u8, crate::feedback::Payload)>) -> String {
        (self.input == Input::Pad)
            .then(|| pad_display_name(self.control, self.context, None, program))
            .flatten()
            .unwrap_or_else(|| self.name(program))
    }

    /// The learned pad or pedal name, when known.
    pub fn learned_name(&self, program: Option<&(u8, crate::feedback::Payload)>) -> Option<String> {
        match self.input {
            Input::Pad => pad_display_name(self.control, self.context, Some(&self.label), program),
            Input::Pedal => Some(self.label.clone()),
            _ => None,
        }
    }

    pub fn new(pad: Control, shortcut: &str, behavior: &str) -> Result<Self> {
        pad.validate()?;
        let behavior = match behavior.trim().to_ascii_lowercase().as_str() {
            "hold" => Behavior::Hold,
            "toggle" => Behavior::Toggle,
            "pulse" => Behavior::Pulse,
            "tap" => Behavior::Tap,
            _ => return Err("behavior must be hold, toggle, tap, or knob pulse".into()),
        };
        Ok(Self {
            control: pad,
            input: Input::Pad,
            // v7 ticket 42: an Xbox button starts in the Xbox context (layer 1) so it validates
            // like one; the caller may move it to layer 2. MIDI controls start in context 0.
            context: match pad.message {
                crate::Message::Button => GAMEPAD_CONTEXT,
                crate::Message::Key(_) => BUTTON_CONTEXT,
                _ => 0,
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
        self.action.validate()?;
        if self.action == crate::actions::Action::Shortcut {
            if self.behavior == Behavior::Trigger
                || parse_shortcut(&self.keys.join("+"))? != self.keys
            {
                return Err("invalid keyboard shortcut behavior/keys".into());
            }
        } else if self.behavior != self.action.behavior()
            || !self.keys.is_empty()
            || self.feedback.enabled()
        {
            return Err(
                "application/system actions require Trigger, empty keys, and no feedback".into(),
            );
        }
        // v7.8 tickets 12, 16: suspend and turning the controller off (alone or as a step) fire
        // only after a one-second hold, whatever the file says.
        if self.action.must_hold() && !self.risky {
            return Err(format!(
                "{}: {} must be held for one second (risky)",
                self.control.label(),
                self.action.description()
            )
            .into());
        }
        let xbox = gamepad_context(self.context) || self.context == ANSWER_CONTEXT;
        let key = matches!(self.control.message, crate::Message::Key(_));
        if (self.context > 16 && self.context < BUTTON_CONTEXT)
            || xbox != (self.control.message == crate::Message::Button)
            || key != (self.context == BUTTON_CONTEXT)
            // v7.8 ticket 23: the layer button is tuning's, checked with the whole config.
            // v7.9 ticket 19: the Xbox button is mappable.
            || self.label.is_empty()
            || self.label.len() > 80
            || self.label.chars().any(char::is_control)
        {
            return Err("invalid mapping context or label".into());
        }
        use crate::Message;
        // v7.9 ticket 272: a CC's hold and double-tap (direction 2, 3) belong to a pedal only.
        let pedal_press =
            crate::gamepad::press_of(self.control).is_some() && self.control.message == Message::Cc;
        let valid = (!pedal_press || self.input == Input::Pedal)
            && match self.input {
                Input::Pad => {
                    matches!(
                        self.control.message,
                        Message::Note | Message::Button | Message::Key(_)
                    ) && self.behavior != Behavior::Pulse
                }
                Input::Piano => {
                    self.control.message == Message::Note && self.behavior != Behavior::Pulse
                }
                Input::Pedal => {
                    self.control.message == Message::Cc
                        && (self.control.direction == 1 || pedal_press)
                        && self.behavior != Behavior::Pulse
                }
                Input::Knob { step } | Input::RelativeKnob { step } => {
                    self.control.message == Message::Cc
                        && (1..=if matches!(self.input, Input::RelativeKnob { .. }) {
                            8
                        } else {
                            127
                        })
                            .contains(&step)
                        && (self.behavior == Behavior::Pulse
                            || (self.behavior == Behavior::Trigger
                                && (self.action.audio()
                                    || (self.action.dial()
                                        && matches!(self.input, Input::Knob { .. })))))
                        && !self.feedback.enabled()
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
                    self.control.message != Message::Note
                        && self.behavior == Behavior::Hold
                        && !self.feedback.enabled()
                        && min <= center
                        && center <= max
                        && max <= limit
                        && hysteresis < deadzone
                        && deadzone
                            .checked_add(hysteresis)
                            .is_some_and(|threshold| threshold < reach)
                }
            };
        if matches!(self.action, crate::actions::Action::TellAgent { .. })
            && (!self.input.press()
                || crate::gamepad::press_of(self.control) == Some(crate::gamepad::Press::Double)
                || crate::gamepad::combo_buttons(self.control).is_some())
        {
            return Err("Tell an agent requires one continuously held control".into());
        }
        if matches!(self.action, crate::actions::Action::Password { .. }) && !self.input.press() {
            return Err("a saved password needs a pad, key, pedal or button press".into());
        }
        if self.action.dial() && !matches!(self.input, Input::Knob { .. }) {
            return Err("choice and value actions need an absolute knob".into());
        }
        if self.status && !self.action.observable() {
            return Err("status feedback needs an action with observable state".into());
        }
        if self.risky && !self.input.press() {
            return Err("only pad and piano presses can be risky".into());
        }
        if !valid || ((self.input != Input::Pad || self.context > 7) && self.feedback.enabled()) {
            return Err("unsupported control/profile/behavior/feedback combination".into());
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
            && !(gamepad_context(m.context) && crate::gamepad::moves_mouse(m.control, mouse))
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
        let path = base.join("vibeconsole/mappings.tsv");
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
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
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

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Config {
    pub mappings: Vec<Mapping>,
    pub agents: Vec<Agent>,
    pub idle: Settings,
    pub program_idle: std::collections::BTreeMap<u8, Settings>,
    pub start_flow: bool,
    /// v7.9 ticket 33 (settings.json v3): Wispr Flow's push-to-talk shortcut, recorded by the
    /// user (VibeConsole can't read Flow's). Empty: none recorded; Hold to talk refuses.
    pub flow_shortcut: Vec<String>,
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
    /// Ticket 16: sessions VibeConsole did not start light by folder (absolute, most specific
    /// wins); others use `light_other` when `light_other_on`.
    pub light_folders: Vec<(String, i8)>,
    pub light_other: i8,
    pub light_other_on: bool,
    /// Ticket 17: what each busy state shows on the tempo and octave lights.
    pub light_patterns: crate::status::Patterns,
    /// v7: gamepad stick/trigger tuning, mouse speed and rumble (config v16).
    pub tuning: Tuning,
    /// v7 ticket 86 (config v20): each device's status-light switch and patterns.
    pub device_lights: crate::status::DevicePatterns,
    /// v7: other MIDI devices by device name; the n-th uses context `DEVICE_CONTEXT + n`.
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
    /// typed into. The passwords themselves are in the system's password store.
    pub passwords: Vec<crate::passwords::SavedPassword>,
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
    /// The five v33 lines, in the order the spec names them.
    const KEYS: [&str; 5] = [
        "theme",
        "ai-share-usage",
        "seen-7.7",
        "agents-view",
        "default-agent",
    ];
    fn text(&self) -> Result<String> {
        if !THEMES.contains(&self.theme.as_str()) {
            return Err(format!("unknown theme {:?}", self.theme).into());
        }
        if (self.default_agent == AgentKind::Ollama) != valid_model(&self.agent_model) {
            return Err("Ollama needs one model name, and only Ollama has one".into());
        }
        let agent = self.agent_label();
        let on = |b: bool| if b { "on" } else { "off" };
        let values = [
            self.theme.as_str(),
            on(self.share_usage),
            on(self.seen_moved),
            if self.agent_cards { "gallery" } else { "table" },
            agent.as_str(),
        ];
        Ok(Self::KEYS
            .iter()
            .zip(values)
            .map(|(key, value)| format!("{key}\t{value}\n"))
            .collect())
    }
    /// Lenient on purpose (ticket 149): a value this build doesn't know loads as its default
    /// and says so, so a config from a newer build still opens. A missing or misnamed line
    /// is still an error.
    fn parse<'a>(lines: &mut impl Iterator<Item = &'a str>) -> Result<Self> {
        let mut values = Vec::new();
        for key in Self::KEYS {
            let line = lines.next().ok_or_else(|| format!("missing {key}"))?;
            let value = line
                .strip_prefix(key)
                .and_then(|rest| rest.strip_prefix('\t'))
                .filter(|value| !value.contains('\t'))
                .ok_or_else(|| format!("expected {key} <value>"))?;
            values.push(value);
        }
        let [theme, share, seen, view, agent] = values[..] else {
            unreachable!("five keys")
        };
        let mut look = Self::default();
        let mut unknown = Vec::new();
        if THEMES.contains(&theme) {
            look.theme = theme.into();
        } else {
            unknown.push(format!("theme {theme:?} (using {})", THEMES[0]));
        }
        let mut on_off = |key: &str, value: &str, default: bool| match value {
            "on" => true,
            "off" => false,
            other => {
                let using = if default { "on" } else { "off" };
                unknown.push(format!("{key} {other:?} (using {using})"));
                default
            }
        };
        look.share_usage = on_off("ai-share-usage", share, false);
        look.seen_moved = on_off("seen-7.7", seen, true);
        match view {
            "table" => {}
            "gallery" => look.agent_cards = true,
            other => unknown.push(format!("agents-view {other:?} (using table)")),
        }
        if let Some(kind) = AgentKind::parse(agent).filter(|k| *k != AgentKind::Ollama) {
            look.default_agent = kind;
        } else if let Some(model) = agent.strip_prefix("Ollama ").filter(|m| valid_model(m)) {
            look.default_agent = AgentKind::Ollama;
            look.agent_model = model.into();
        } else {
            unknown.push(format!(
                "default-agent {agent:?} (using {})",
                AgentKind::default()
            ));
        }
        if !unknown.is_empty() {
            look.notice = Some(format!("config: unknown {}", unknown.join(", ")));
        }
        Ok(look)
    }
}
impl Look {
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
    OhMyPi,
    Ollama,
    GeminiCli,
    QwenCode,
    CopilotCli,
}
impl AgentKind {
    pub const ALL: [AgentKind; 8] = [
        AgentKind::ClaudeCode,
        AgentKind::Codex,
        AgentKind::OpenCode,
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
/// v7.7 ticket 168: an executable file named `name` in a `PATH` directory (looked up, never
/// run).
pub fn executable_on_path(path_var: &str, name: &str) -> bool {
    executable_path(path_var, name).is_some()
}

pub fn executable_path(path_var: &str, name: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    std::env::split_paths(path_var)
        .map(|dir| dir.join(name))
        .find(|path| {
            fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
}
/// A mapping's favourite key: its context and control, which stay the same when its
/// action is edited.
pub fn favourite_key(mapping: &Mapping) -> String {
    let c = mapping.control;
    format!(
        "{}:{}:{}:{}:{}",
        mapping.context,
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
/// v7 ticket 116: saved sequence names are simple names (they can't leave anything), unique,
/// and each holds valid prompt steps.
pub(crate) fn validate_sequences(
    sequences: &[(String, Vec<crate::actions::Action>)],
) -> Result<()> {
    let mut seen = HashSet::new();
    for (name, steps) in sequences {
        if !simple_name(name) || !seen.insert(name.as_str()) {
            return Err(format!(
                "saved sequence {name:?}: a unique name of letters, digits, - and _"
            )
            .into());
        }
        crate::actions::Action::PromptSequence(steps.clone()).validate()?;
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
    let mut seen = HashSet::new();
    for (name, steps) in library {
        if !simple_name(name) || !seen.insert(name.as_str()) {
            return Err(format!(
                "saved step sequence {name:?}: a unique name of letters, digits, - and _"
            )
            .into());
        }
        if steps.is_empty() {
            return Err(format!("saved step sequence {name}: it has no steps").into());
        }
        Action::Sequence(steps.clone()).validate()?;
    }
    let mapped = (config.mappings.iter())
        .chain(config.profiles.iter().flat_map(|p| &p.mappings))
        .filter_map(|m| match &m.action {
            Action::Sequence(steps) | Action::PressSequence(steps) => {
                Some((m.control.label(), steps))
            }
            _ => None,
        });
    let owners = (library.iter())
        .map(|(name, steps)| (format!("saved step sequence {name}"), steps))
        .chain(mapped);
    for (owner, steps) in owners {
        for step in steps {
            match step {
                Step::Run(n) if !library.iter().any(|(l, _)| l == n) => {
                    return Err(format!(
                        "{owner} runs saved step sequence {n}, which doesn't exist"
                    )
                    .into());
                }
                Step::NextPrompt(n) if saved_sequence(config, n).is_none() => {
                    return Err(format!(
                        "{owner} sends the next prompt of {n}, which doesn't exist"
                    )
                    .into());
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
        if let Some(at) = path.iter().position(|n| *n == name) {
            let mut cycle = path[at..].to_vec();
            cycle.push(name);
            return Err(format!(
                "saved step sequences can't contain themselves: {}",
                cycle.join(" → ")
            )
            .into());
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
    let controls = (config.mappings.iter()).chain(config.profiles.iter().flat_map(|p| &p.mappings));
    let unheld = (controls.filter(|m| !m.risky))
        .filter_map(|m| {
            held_run(library, &m.action)
                .map(|name| format!("{} runs saved step sequence {name}", m.control.label()))
        })
        .collect::<Vec<_>>();
    if !unheld.is_empty() {
        return Err(format!(
            "{}: it holds a step that must be held for one second, so these must be held too (risky)",
            unheld.join("; ")
        )
        .into());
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
    program: Option<&(u8, crate::feedback::Payload)>,
    names: &dyn Fn(&crate::actions::Action) -> bool,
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
    let next_gone =
        drop_steps(&mut rest, &|s| step_goes(s, &gone, &emptied), named).unwrap_or_default();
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
    drop_steps(config, &|s| step_goes(s, &gone, &emptied), |m| m.name(None))?;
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
        if xbox_program(m.context).is_some_and(|(_, layer)| layer == 1)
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
    program: Option<&(u8, crate::feedback::Payload)>,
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
/// v7.9 ticket 128: every next-prompt: step naming saved prompt sequence `old` names `new`.
pub fn rename_next_prompt_steps(config: &mut Config, old: &str, new: &str) {
    for (_, steps) in step_lists(config, |m| m.name(None)) {
        for step in steps.iter_mut() {
            if matches!(step, crate::actions::Step::NextPrompt(n) if n == old) {
                *step = crate::actions::Step::NextPrompt(new.to_owned());
            }
        }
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
    if names
        .iter()
        .any(|n| n.chars().count() > 32 || n == "-" || n.chars().any(char::is_control))
    {
        return Err("an Xbox program name is up to 32 printable characters".into());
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
    let mut apps = HashSet::new();
    for (i, profile) in profiles.iter().enumerate() {
        if !valid_profile_name(&profile.name) {
            return Err(format!("invalid profile name {:?}", profile.name).into());
        }
        if profiles[..i].iter().any(|p| p.name == profile.name) {
            return Err(format!("profile {} exists twice", profile.name).into());
        }
        for app in &profile.apps {
            if !valid_app_id(app) {
                return Err(format!("invalid app ID {app:?} in profile {}", profile.name).into());
            }
            if !apps.insert(app.as_str()) {
                return Err(format!("{app} is in two profiles").into());
            }
        }
        let mut seen = HashSet::new();
        for mapping in &profile.mappings {
            mapping.validate()?;
            if mapping.input != Input::Pad || mapping.feedback.enabled() {
                return Err(format!(
                    "profile {}: overrides are pads and Xbox buttons without feedback",
                    profile.name
                )
                .into());
            }
            if !seen.insert((mapping.context, mapping.control)) {
                return Err(format!("profile {}: a control is set twice", profile.name).into());
            }
        }
    }
    Ok(())
}
/// A profile file (v7 ticket 14): this header, the profile line, then its overrides.
pub const PROFILE_HEADER: &str = "vibeconsole-profile-v1";
const HARD_PROFILE_HEADER: &str = "vibeconsole-profile-v2";
const COMBO_PROFILE_HEADER: &str = "vibeconsole-profile-v3";
pub fn export_profile(profile: &Profile) -> Result<String> {
    validate_profiles(std::slice::from_ref(profile))?;
    let header = if profile
        .mappings
        .iter()
        .any(|m| crate::gamepad::combo_buttons(m.control).is_some())
    {
        COMBO_PROFILE_HEADER
    } else if profile
        .mappings
        .iter()
        .any(|m| crate::gamepad::is_hard_trigger(m.control))
    {
        HARD_PROFILE_HEADER
    } else {
        PROFILE_HEADER
    };
    let mut text = format!(
        "{header}\nprofile\t{}\t{}\t{}\n",
        profile.name,
        if profile.apps.is_empty() {
            "-".to_owned()
        } else {
            profile.apps.join(",")
        },
        profile.mappings.len()
    );
    for mapping in &profile.mappings {
        text.push_str(&mapping_line(mapping)?);
    }
    Ok(text)
}
/// Read a profile file, checked in full against `config` (names, app IDs, every override,
/// its devices, and conflicts with existing profiles) before anything can be saved.
pub fn import_profile(text: &str, config: &Config) -> Result<Profile> {
    let mut lines = text.lines();
    let version = match lines.next() {
        Some(PROFILE_HEADER) => 1,
        Some(HARD_PROFILE_HEADER) => 2,
        Some(COMBO_PROFILE_HEADER) => 3,
        _ => return Err("not a VibeConsole profile file".into()),
    };
    let line = lines.next().ok_or("missing profile line")?;
    let ["profile", name, apps, count] = line.split('\t').collect::<Vec<_>>()[..] else {
        return Err("invalid profile line".into());
    };
    let count: usize = count.parse()?;
    if count > 512 {
        return Err("too many overrides".into());
    }
    let mut profile = Profile {
        name: name.to_owned(),
        apps: if apps == "-" {
            Vec::new()
        } else {
            apps.split(',').map(str::to_owned).collect()
        },
        mappings: Vec::new(),
    };
    for n in 0..count {
        let line = lines
            .next()
            .ok_or("fewer overrides than the profile line says")?;
        let mapping = parse_mapping_line(line, CONFIG_VERSION, &config.midi_devices, true)
            .map_err(|e| format!("override {}: {e}", n + 1))?;
        if version < 2 && crate::gamepad::is_hard_trigger(mapping.control) {
            return Err(format!("override {}: a hard trigger needs a v2 profile", n + 1).into());
        }
        if version < 3 && crate::gamepad::combo_buttons(mapping.control).is_some() {
            return Err(format!("override {}: a combo needs a v3 profile", n + 1).into());
        }
        profile.mappings.push(mapping);
    }
    combos_fit(&profile.mappings, &config.tuning.layers)?;
    if lines.next().is_some() {
        return Err("more lines than the profile line says".into());
    }
    if config.profile(&profile.name).is_some() {
        return Err(format!("a profile named {} exists; delete it first", profile.name).into());
    }
    let mut all = config.profiles.clone();
    all.push(profile.clone());
    validate_profiles(&all)?;
    Ok(profile)
}
/// v7 ticket 26: the profile file inside Claude's reply (prose and code fences around it
/// are dropped), or None when there is none. Whatever comes back still goes through
/// `import_profile`, so nothing unchecked is ever saved.
pub fn profile_text_from_reply(reply: &str) -> Option<String> {
    let lines = reply.lines().collect::<Vec<_>>();
    let start = lines.iter().position(|l| {
        matches!(
            l.trim(),
            PROFILE_HEADER | HARD_PROFILE_HEADER | COMBO_PROFILE_HEADER
        )
    })?;
    let mut text = String::new();
    for line in &lines[start..] {
        if line.trim_start().starts_with("```") {
            break;
        }
        text.push_str(line.trim_end_matches('\r'));
        text.push('\n');
    }
    Some(text.trim_end().to_owned() + "\n")
}
/// v7 ticket 141: a device a profile can be made for, with every control it has by the
/// name the user sees, and the program (context) its overrides belong to.
pub struct ProfileDevice {
    pub name: &'static str,
    pub context: u8,
    pub controls: Vec<(Control, String)>,
}
impl ProfileDevice {
    /// v7.7 ticket 266: whether an override in `context` is on this device: the Akai's
    /// program, or any Xbox program and layer for the Xbox controller.
    pub fn holds(&self, context: u8) -> bool {
        self.context == context || (gamepad_context(self.context) && gamepad_context(context))
    }
}
pub const AKAI_NAME: &str = "Akai MPK mini 3";
pub const XBOX_NAME: &str = "Xbox controller";
/// The devices a profile can be asked for: the Akai's pads of the program in use (all 16 of
/// the verified program, else the pads this setup already maps, else the standard ones), and
/// the Xbox buttons that aren't VibeConsole's own.
pub fn profile_devices(
    config: &Config,
    context: u8,
    program: Option<&(u8, crate::feedback::Payload)>,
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
            context: GAMEPAD_CONTEXT,
            controls: xbox,
        },
    ]
}
fn override_line(device: &ProfileDevice, control: Control, name: &str) -> Result<String> {
    let mut mapping = Mapping::new(control, "Ctrl+T", "hold")?;
    mapping.context = device.context;
    mapping.label = name.to_owned();
    mapping_line(&mapping)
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
    let mut lines = format!("{PROFILE_HEADER}\nprofile\tExample\t{app}\t1\n");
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
pub fn doing_now(config: &Config, context: u8, control: Control) -> Option<Mapping> {
    default_on(config, context, control).cloned().or_else(|| {
        builtin_defaults(config)
            .into_iter()
            .find(|d| d.context == context && d.control == control)
    })
}
pub fn default_on(config: &Config, context: u8, control: Control) -> Option<&Mapping> {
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
        let action = match agent.host {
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
            Host::Herdr => crate::actions::Action::HerdrFocus(agent.name.clone()),
            // v7.7 ticket 182
            Host::Tmux => crate::actions::Action::TmuxJump(agent.window.clone()),
            // v7.9 ticket 141: no pad jump; Live › Go to opens Codex's terminal (ticket 143).
            Host::AppServer => continue,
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
         Prefer empty controls; the user confirms each replacement. Behaviour hold, keys -, no feedback. {NO_RISKY} Copy a control's line and change only the action; never invent a control. The controls:\n{controls}"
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
    let text = profile_text_from_reply(&reply)
        .ok_or("the reply has no mappings in VibeConsole's format")?;
    let mut bare = config.clone();
    bare.profiles.clear();
    let mut profile = import_profile(&text, &bare)?;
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
            crate::actions::Action::OrcaKeys(steps) => is_orca_needs_me(steps),
            crate::actions::Action::OrcaJump { agent, folder, .. } => {
                config.agents.iter().any(|a| {
                    a.host == Host::Orca
                        && (agent.strip_prefix('@') == Some(&a.name)
                            || &a.launch == agent
                                && config.agent_directory(a).ok().flatten().as_ref()
                                    == Some(folder))
                })
            }
            crate::actions::Action::HerdrFocus(name) => config
                .agents
                .iter()
                .any(|a| a.host == Host::Herdr && &a.name == name),
            crate::actions::Action::TmuxJump(window) => config
                .agents
                .iter()
                .any(|a| a.host == Host::Tmux && &a.window == window),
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
        let Some(text) = profile_text_from_reply(body) else {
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
            let program = match xbox_program(m.context) {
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
    akai_context: u8,
    xbox_program: u8,
) -> String {
    let akai_name = |context: u8| {
        akai_names
            .get(usize::from(context))
            .cloned()
            .unwrap_or_else(|| format!("Program {}", context + 1))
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
        text += &format!("- context {context}: {}\n", akai_name(context));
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
                    xbox_context(program, layer)
                )
            })
            .collect::<Vec<_>>();
        text += &format!(
            "- context {}: {} ({})\n",
            xbox_context(program, 1),
            xbox_name(program),
            layers.join(", ")
        );
    }
    text + "Put a change in the program whose name fits it; when the program in use has no free control, suggest another program by its name.\n"
}
/// v7.7 ticket 168: the agent CLIs Set up agents looks for on PATH (looked up, never run).
pub const AGENT_CLIS: [&str; 10] = [
    "claude", "codex", "opencode", "ollama", "gemini", "aider", "goose", "qwen", "copilot", "omp",
];
/// v7.7 ticket 168: which of [`AGENT_CLIS`] are executable files in a `PATH` directory.
pub fn clis_on_path(path_var: &str) -> Vec<String> {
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
                agent.dir = Some(folder(dir)?);
                agent.octave = crate::status::valid_octave(octave.parse()?)?;
                words.push(format!(
                    "Agent {name} runs {launch} in tmux in {dir}; octave light {octave}."
                ));
                new.agents.push(agent);
            }
            ["agent-dir", dir] => {
                new.agent_dir = Some(folder(dir)?);
                words.push(format!("Agents start in {dir} unless they say otherwise."));
            }
            ["light-folder", dir, octave] => {
                let octave = crate::status::valid_octave(octave.parse()?)?;
                new.light_folders.push((folder(dir)?, octave));
                words.push(format!("Sessions working in {dir} light octave {octave}."));
            }
            _ => {}
        }
    }
    if words.is_empty() {
        return Err("the reply proposes no agents or folders".into());
    }
    serialize_config(&new)?;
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
    for device in profile_devices(config, 0, None) {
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
/// v7 ticket 47: a program preset is the mappings of one program (`context`), both banks;
/// nothing else of the setup.
pub fn program_preset(config: &Config, context: u8) -> Config {
    Config {
        mappings: config
            .mappings
            .iter()
            .filter(|m| m.context == context)
            .cloned()
            .collect(),
        ..Config::default()
    }
}
/// v7 ticket 47: load a program preset into the program `context`: that program's mappings
/// are replaced and nothing else changes. A file holding more than one program, Xbox
/// mappings or profiles isn't a program preset and is refused whole.
pub fn apply_program_preset(config: &Config, preset: &Config, context: u8) -> Result<Config> {
    let mut contexts = preset.mappings.iter().map(|m| m.context);
    let first = contexts.next();
    if contexts.any(|c| Some(c) != first)
        || first.is_some_and(gamepad_context)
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
    let wm = "org.gnome.desktop.wm.keybindings";
    let tiles = "org.gnome.mutter.keybindings";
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
                Desktop("Overview", "org.gnome.mutter", "overlay-key", false),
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
            let why = "no Wispr Flow push-to-talk shortcut recorded (8 System › Hold to talk)";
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
        mapping.context = xbox_context(program, 1);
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
        let program = xbox_program(m.context).map_or(1, |(p, _)| p);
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
    serialize_config(&next)?;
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
        .chain((config.mappings.iter()).filter(|m| m.context == BUTTON_CONTEXT))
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
        if m.context != BUTTON_CONTEXT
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
pub fn overlay(all: &[Mapping], profile: Option<&Profile>, context: u8) -> Vec<Mapping> {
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
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Tuning {
    pub dead_zone: u8,
    pub trigger: u8,
    /// None preserves a legacy fire point of 100%, which leaves no room for a hard point.
    pub hard_point: Option<u8>,
    pub mouse_speed: u8,
    pub rumble: bool,
    /// v7 ticket 22: the stick that moves the pointer, if any. v7.9 ticket 10: only the
    /// session's copy (`Config::tuning_in`) holds the program in use's; it is saved per
    /// program in `Config::xbox_mouse`, and a loaded config's own is always Off.
    pub mouse: MouseStick,
    /// v7 ticket 75 (config v18): left then right stick, each Linear or Angle.
    pub sticks: [StickMode; 2],
    /// v7 ticket 108 (config v27): make the controller headset the default speaker and mic
    /// while it's plugged in. Off by default.
    pub headset: bool,
    /// v7.8 ticket 23 (devices.json v2): the layer 2 button, a `gamepad::BUTTONS` index
    /// (LB by default); never the Xbox button, View or Menu. v7.9 ticket 11 (devices.json
    /// v7): one button per layer, index 0 for layer 2 up to index 6 for layer 8, each once.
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
        for (ms, range, what) in [
            (self.hold_ms, HOLD_MS, "hold time"),
            (self.double_ms, DOUBLE_MS, "double-tap time"),
            (self.combo_ms, COMBO_MS, "combo time"),
        ] {
            if !range.contains(&ms) {
                return Err(format!(
                    "tuning: the {what} must be {}–{} ms",
                    range.start(),
                    range.end()
                )
                .into());
            }
        }
        if !RUMBLE_MS.contains(&self.rumble_ms) {
            return Err(format!(
                "tuning: rumble length must be {}–{} ms",
                RUMBLE_MS.start(),
                RUMBLE_MS.end()
            )
            .into());
        }
        // v7.8 ticket 23: the Xbox button cycles profiles and locks; View and Menu, held, pick
        // Xbox programs (so they never reach the layer switch).
        // v7.9 ticket 11: one button per layer 2–8, each once. v7.9 ticket 112: or none.
        if self.layers.len() > usize::from(XBOX_LAYERS - 1) {
            return Err("tuning: layers 2 to 8 need 0 to 7 layer buttons".into());
        }
        for (i, button) in self.layers.iter().enumerate() {
            let layer = i + 2;
            match crate::gamepad::BUTTONS
                .get(usize::from(*button))
                .map(|(_, name)| *name)
            {
                None => {
                    return Err(
                        format!("tuning: the layer {layer} button must be an Xbox button").into(),
                    );
                }
                Some("Xbox") => {
                    return Err(format!("tuning: the Xbox button can't be the layer {layer} button: it cycles profiles and locks").into());
                }
                Some(name @ ("View" | "Menu")) => {
                    return Err(format!(
                        "tuning: {name} can't be the layer {layer} button: held, it picks Xbox programs"
                    )
                    .into());
                }
                Some(name) => {
                    if let Some(first) = self.layers[..i].iter().position(|b| b == button) {
                        return Err(format!(
                            "tuning: {name} is already the layer {} button",
                            first + 2
                        )
                        .into());
                    }
                }
            }
        }
        for (stick, side, mouse) in [
            (0, "left", MouseStick::Left),
            (1, "right", MouseStick::Right),
        ] {
            self.sticks[stick].validate(side)?;
            if self.mouse == mouse && self.sticks[stick] != StickMode::Linear {
                return Err(format!(
                    "tuning: the {side} stick moves the pointer, so it can't be in angle mode"
                )
                .into());
            }
        }
        if self.dead_zone > 90 {
            return Err("tuning: dead zone must be 0–90%".into());
        }
        if !(1..=100).contains(&self.trigger) {
            return Err("tuning: trigger fire point must be 1–100%".into());
        }
        match self.hard_point {
            Some(hard) if (50..=100).contains(&hard) && hard > self.trigger => {}
            None if self.trigger == 100 => {}
            _ => {
                return Err(
                    "tuning: hard point must be 50–100% and above the trigger fire point".into(),
                );
            }
        }
        if !(1..=50).contains(&self.mouse_speed) {
            return Err("tuning: mouse speed must be 1–50".into());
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
            flow_shortcut: Vec::new(),
            tmux_app: None,
            dictation: Dictation::Flow,
            agent_dir: None,
            env: Vec::new(),
            vars: Vec::new(),
            status_lights: lights.status_lights,
            light_folders: lights.folders.clone(),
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
        }
    }
}
impl Default for Config {
    /// v7.7 ticket 196: the shipped JSON files (`core/defaults/`), not code.
    fn default() -> Self {
        crate::config::shipped().clone()
    }
}
/// The device column of a mapping line: the Akai's USB id, `midi` or `xbox`.
pub(crate) fn device_field(context: u8) -> &'static str {
    match context {
        c if gamepad_context(c) => "xbox",
        BUTTON_CONTEXT => "button",
        c if c >= DEVICE_CONTEXT => "midi",
        _ => DEVICE,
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
    pub fn device_context(&self, name: &str) -> Option<u8> {
        let index = self.midi_devices.iter().position(|d| d == name)?;
        Some(DEVICE_CONTEXT + u8::try_from(index).ok()?)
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
    if devices.len() > usize::from(u8::MAX - DEVICE_CONTEXT) + 1 {
        return Err("too many MIDI devices (16 at most)".into());
    }
    for (i, name) in devices.iter().enumerate() {
        if !valid_device_name(name) {
            return Err(format!("invalid MIDI device name {name:?}").into());
        }
        if devices[..i].contains(name) {
            return Err(format!("MIDI device {name} listed twice").into());
        }
    }
    if active.is_some_and(|a| !devices.contains(a)) {
        return Err("the active MIDI device isn't listed".into());
    }
    Ok(())
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Agent {
    pub name: String,
    pub launch: String,
    pub window: String,
    /// Working directory overriding the Settings default; `${NAME}` allowed.
    pub dir: Option<String>,
    /// Status lights: this agent's octave light (±1..±4), which says which agent it is.
    pub octave: i8,
    /// Where the agent lives (v7 ticket 49). Orca: `launch` is the Orca agent kind (e.g.
    /// `claude`) and the folder is its workspace. herdr: `name` is herdr's agent name.
    pub host: Host,
    /// v9 ticket 102: the one Orca session (`orcaSessionId`) this agent is, when several share
    /// its folder; None is the session of its kind in its folder.
    pub session: Option<String>,
}
/// Where an agent lives (v7 ticket 49). T3 Code has no supported way to send a prompt, so
/// it can't host one.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Host {
    #[default]
    Tmux,
    Orca,
    Herdr,
    /// v7.9 ticket 141: a Codex session VibeConsole runs through `codex app-server`.
    AppServer,
}
impl Host {
    pub fn text(self) -> &'static str {
        match self {
            Self::Tmux => "tmux",
            Self::Orca => "orca",
            Self::Herdr => "herdr",
            Self::AppServer => "app-server",
        }
    }
    pub(crate) fn parse(text: &str) -> Result<Self> {
        [Self::Tmux, Self::Orca, Self::Herdr, Self::AppServer]
            .into_iter()
            .find(|h| h.text() == text)
            .ok_or_else(|| {
                format!("unknown agent host {text:?}; expected tmux, orca, herdr or app-server")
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
    pub fn new(name: &str, launch: &str, window: &str) -> Result<Self> {
        if !simple_name(name)
            || !simple_name(window)
            || launch.trim().is_empty()
            || launch.len() > 4096
            || launch.chars().any(char::is_control)
        {
            return Err(
                "agent name/window must be simple names; launch must be one nonempty line".into(),
            );
        }
        Ok(Self {
            name: name.into(),
            launch: launch.into(),
            window: window.into(),
            dir: None,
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
    let mut names = HashSet::new();
    for (name, value) in list {
        if !variable_name(name) {
            return Err(format!("{kind} variable name {name:?} must be letters, digits and _, not starting with a digit").into());
        }
        if value.len() > 4096 || value.chars().any(char::is_control) {
            return Err(format!(
                "{kind} variable {name} must be one line without control characters"
            )
            .into());
        }
        if !names.insert(name) {
            return Err(format!("duplicate {kind} variable {name}").into());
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
/// v7.9 ticket 34: `${SELECTION}` and `${CLIPBOARD}` belong to prompt text only, so a save
/// refuses either word in an agent's launch line or folder, the default folder, or a command
/// or its folder (on any control, profile or step sequence). Checked at save, not at load: a
/// file saved before keeps loading. Names allow neither already (`simple_name`).
pub(crate) fn refuse_pasted_words(config: &Config) -> Result<()> {
    use crate::actions::{Step, has_pasted_word};
    let agents = config.agents.iter();
    let folders = agents.flat_map(|a| [Some(&a.launch), a.dir.as_ref()]);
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
    let fields = (folders.chain([config.agent_dir.as_ref()]).flatten())
        .map(String::as_str)
        .chain(commands.iter().flat_map(|(line, dir)| [*line, *dir]));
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
    let mut names = HashSet::new();
    let mut windows = HashSet::new();
    for agent in agents {
        Agent::new(&agent.name, &agent.launch, &agent.window)?;
        agent.dir.as_deref().map(directory_syntax).transpose()?;
        crate::status::valid_octave(agent.octave)?;
        if let Some(id) = &agent.session
            && (agent.host != Host::Orca || !crate::status::valid_id(id))
        {
            return Err(format!(
                "agent {}: its session must be an Orca session ID, on an Orca agent",
                agent.name
            )
            .into());
        }
        match agent.host {
            Host::Orca if !simple_name(&agent.launch) => {
                return Err(format!(
                    "Orca agent {}: its kind must be one simple name (e.g. claude), not a command",
                    agent.name
                )
                .into());
            }
            Host::Herdr if !herdr_name(&agent.name) => {
                return Err(format!(
                    "herdr agent {}: herdr names are lowercase letters, digits, _ and -",
                    agent.name
                )
                .into());
            }
            // The server runs `codex app-server`; launch flags would be dropped, so none.
            Host::AppServer if agent.launch != "codex" => {
                return Err(format!(
                    "app-server agent {}: only a Codex launch (codex, no flags) can run on app-server",
                    agent.name
                )
                .into());
            }
            _ => {}
        }
        if !names.insert(&agent.name) || !windows.insert(&agent.window) {
            return Err("agent names and tmux windows must be unique".into());
        }
    }
    Ok(())
}
impl Config {
    /// The agent's working directory: its override, else the Settings default, expanded and
    /// absolute. None keeps the earlier behavior (tmux's own default).
    pub fn agent_directory(&self, agent: &Agent) -> Result<Option<String>> {
        agent
            .dir
            .as_ref()
            .or(self.agent_dir.as_ref())
            .map(|dir| absolute_directory(dir, self))
            .transpose()
    }
    /// Every directory field must expand to an absolute path. Command lines are shell lines:
    /// their `${NAME}` is the shell's (user variables are exported to it), so not checked here.
    fn validate_references(&self) -> Result<()> {
        crate::passwords::validate(&self.passwords)?;
        for dir in self
            .agent_dir
            .iter()
            .chain(self.agents.iter().filter_map(|a| a.dir.as_ref()))
        {
            absolute_directory(dir, self)?;
        }
        for mapping in &self.mappings {
            for (_, dir) in mapping.action.commands() {
                absolute_directory(dir, self)?;
            }
        }
        // v7.8 ticket 25: a control's sound combo exists (so a used one can't be deleted).
        let profiles = self.profiles.iter().flat_map(|p| &p.mappings);
        for mapping in self.mappings.iter().chain(profiles) {
            if let crate::actions::Action::SoundCombo(name) = &mapping.action
                && !self.sound_combos.iter().any(|c| c.name == *name)
            {
                // The name the user sees ("Bank A Pad 5"), never a raw note number.
                let control = Some(mapping.label.clone())
                    .filter(|l| !l.is_empty())
                    .unwrap_or_else(|| mapping.control.label());
                return Err(
                    format!("{control} uses sound combo {name}, which doesn't exist").into(),
                );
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
    pub fn idle_for(&self, context: u8) -> Settings {
        if context == 0 {
            self.idle
        } else {
            self.program_idle.get(&context).copied().unwrap_or_default()
        }
    }
    pub fn set_idle(&mut self, context: u8, settings: Settings) -> Result<()> {
        if context > 7 {
            return Err("idle feedback requires Program 1–8".into());
        }
        settings.validate()?;
        if context == 0 {
            self.idle = settings;
        } else if settings.enabled() {
            self.program_idle.insert(context, settings);
        } else {
            self.program_idle.remove(&context);
        }
        Ok(())
    }
}

fn optional<T: std::str::FromStr>(value: &str) -> Result<Option<T>>
where
    T::Err: std::error::Error + 'static,
{
    if value == "-" {
        Ok(None)
    } else {
        Ok(Some(value.parse()?))
    }
}
fn arp(value: &str) -> Result<Option<bool>> {
    match value {
        "-" => Ok(None),
        "on" => Ok(Some(true)),
        "off" => Ok(Some(false)),
        _ => Err("arpeggiator must be on, off, or -".into()),
    }
}
fn arp_text(value: Option<bool>) -> &'static str {
    match value {
        None => "-",
        Some(true) => "on",
        Some(false) => "off",
    }
}
fn opt_text(value: Option<impl fmt::Display>) -> String {
    value.map(|n| n.to_string()).unwrap_or_else(|| "-".into())
}

/// One mapping line of a `version` config (also a profile file's override lines).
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
fn is_orca_needs_me(steps: &[crate::actions::Step]) -> bool {
    steps == orca_needs_me_steps().as_slice()
}
/// `hold_old`: the line comes from a file older than v7.9 ticket 79 (mappings.json v8, or
/// any TSV file): an action that must be held loads held (a safe default) instead of refused.
pub(crate) fn parse_mapping_line(
    line: &str,
    version: u32,
    midi_devices: &[String],
    hold_old: bool,
) -> Result<Mapping> {
    let fields: Vec<_> = line.split('\t').collect();
    if fields.len()
        != match version {
            1 => 6,
            2 => 9,
            3 => 13,
            4..=8 => 14,
            9 | 10 => 15,
            _ => 16,
        }
    {
        return Err("wrong mapping field count".into());
    }
    let (context, label, fields) = if version >= 3 {
        (fields[0].parse::<u8>()?, Some(fields[1]), &fields[3..])
    } else {
        (0, None, fields.as_slice())
    };
    let offset = usize::from(version >= 3);
    let (behavior, shortcut) = (fields[4 + offset], fields[5 + offset]);
    let [device, message, channel, note] = &fields[..4] else {
        unreachable!()
    };
    let other = context >= DEVICE_CONTEXT;
    if other && usize::from(context - DEVICE_CONTEXT) >= midi_devices.len() {
        return Err("mapping for an unlisted MIDI device".into());
    }
    if *device != device_field(context) || (version < 3 && *message != "note") {
        return Err("unsupported device or MIDI message type".into());
    }
    let pad = if version >= 3 {
        let message = match *message {
            "note" => crate::Message::Note,
            "cc" => crate::Message::Cc,
            "bend" => crate::Message::Bend,
            "button" if version >= 16 => crate::Message::Button,
            other => match other.strip_prefix("key:").map(str::parse) {
                Some(Ok(code)) => crate::Message::Key(code),
                _ => return Err("unsupported MIDI message type".into()),
            },
        };
        let control = Control {
            channel: channel.parse()?,
            id: note.parse()?,
            message,
            direction: fields[4].parse()?,
        };
        control.validate()?;
        if version < 35 && crate::gamepad::combo_buttons(control).is_some() {
            return Err("a two-button combo needs a v35 configuration".into());
        }
        control
    } else {
        Control::from_note(channel.parse()?, note.parse()?)
            .ok_or("unsupported pad channel or note")?
    };
    let action = if version >= 4 {
        if version < 22 && fields[10].starts_with("orca-keys:") {
            return Err("Orca keys need a v22 configuration".into());
        }
        if version < 23 && fields[10] == "nothing" {
            return Err("a silenced default needs a v23 configuration".into());
        }
        if version < 25 && fields[10].starts_with("saved-sequence:") {
            return Err("a saved sequence needs a v25 configuration".into());
        }
        if version < 36 && fields[10] == "openwhispr-assistant" {
            return Err("the OpenWhispr Voice Assistant needs a v36 configuration".into());
        }
        if version < 37 && fields[10].starts_with("tell-agent:") {
            return Err("Tell an agent needs a v37 configuration".into());
        }
        crate::actions::Action::parse(fields[10])?
    } else {
        crate::actions::Action::Shortcut
    };
    // v22 (v7 ticket 98): Orca's "needs me" saved by an older build becomes Orca keys, so
    // it never fires outside Orca.
    let action = match action {
        crate::actions::Action::Sequence(steps) if version < 22 && is_orca_needs_me(&steps) => {
            crate::actions::Action::OrcaKeys(steps)
        }
        action => action,
    };
    let mut mapping = if action == crate::actions::Action::Shortcut {
        if behavior == "tap" && version < 21 {
            return Err("the tap behavior needs a v21 configuration".into());
        }
        Mapping::new(pad, shortcut, behavior)?
    } else {
        // v7.9 ticket 33: Hold to talk is held while its control is.
        if behavior != action.behavior().to_string() || shortcut != "-" {
            return Err("invalid action shortcut/behavior fields".into());
        }
        Mapping::new_action(pad, line.split('\t').nth(2).unwrap().parse()?, action)?
    };
    mapping.context = context;
    if version < 24 && xbox_program(context).is_some_and(|(program, _)| program > 1) {
        return Err("Xbox programs 2–8 need a v24 configuration".into());
    }
    mapping.risky = match fields.get(11).filter(|_| version >= 9) {
        None | Some(&"-") => false,
        Some(&"risky") => true,
        Some(_) => return Err("expected risky or -".into()),
    };
    mapping.risky |= hold_old && mapping.action.must_hold();
    mapping.status = match fields.get(12).filter(|_| version >= 11) {
        None | Some(&"-") => false,
        Some(&"status") => true,
        Some(_) => return Err("expected status or -".into()),
    };
    if version >= 3 {
        mapping.input = line.split('\t').nth(2).unwrap().parse()?;
    }
    if let Some(label) = label {
        mapping.label = label.to_owned();
    }
    if version >= 2 {
        let octave = match fields[6 + offset] {
            "-" => None,
            value => {
                let (kind, n) = value.split_once(':').ok_or("invalid octave setting")?;
                Some(match kind {
                    "offset" => Octave::Offset(n.parse()?),
                    "absolute" => Octave::Absolute(n.parse()?),
                    _ => return Err("invalid octave mode".into()),
                })
            }
        };
        mapping.feedback = Feedback {
            octave,
            tempo: optional(fields[7 + offset])?,
            arp: arp(fields[8 + offset])?,
        };
        mapping.validate()?;
    }
    mapping.validate()?;
    Ok(mapping)
}

/// v7 ticket 86: `device-lights` (MPK, Xbox, DualSense switches), then an `xbox-pattern`
/// and a `ps5-pattern` per busy state, in `status::BUSY` order.
fn device_lights_text(p: &crate::status::DevicePatterns) -> String {
    use crate::status::{BUSY, LIGHTS, RUMBLES, word};
    let light = |l| word(&LIGHTS, l);
    let rumble = |r| word(&RUMBLES, r);
    let on = |b: bool| if b { "on" } else { "off" };
    let mut text = format!(
        "device-lights\t{}\t{}\t{}\n",
        on(p.on[0]),
        on(p.on[1]),
        on(p.on[2])
    );
    for (state, (l, r)) in BUSY.iter().zip(p.xbox) {
        text.push_str(&format!(
            "xbox-pattern\t{state}\t{}\t{}\n",
            light(l),
            rumble(r)
        ));
    }
    for (state, (c, l, r)) in BUSY.iter().zip(p.ps5) {
        text.push_str(&format!(
            "ps5-pattern\t{state}\t{c}\t{}\t{}\n",
            light(l),
            rumble(r)
        ));
    }
    // v26 (v7 ticket 113): the keyboard's switch and its LED pattern per state.
    text.push_str(&format!("keyboard-lights\t{}\n", on(p.keyboard_on)));
    for (state, l) in BUSY.iter().zip(p.keyboard) {
        text.push_str(&format!("keyboard-pattern\t{state}\t{}\n", light(l)));
    }
    // v28 (v7 ticket 128): the keyboard lights that show the pattern, or `auto`.
    let leds = crate::status::KEY_LEDS
        .iter()
        .zip(p.keyboard_leds)
        .filter(|(_, on)| *on)
        .map(|(name, _)| *name)
        .collect::<Vec<_>>();
    let leds = if leds.is_empty() {
        "auto".to_owned()
    } else {
        leds.join(",")
    };
    text.push_str(&format!("keyboard-leds\t{leds}\n"));
    // v29 (v7 ticket 132): the Xbox button light's brightness per state.
    let levels = p.xbox_brightness.map(|b| b.to_string());
    text.push_str(&format!("xbox-brightness\t{}\n", levels.join("\t")));
    // v32 (v7 ticket 128): the keyboard RGB switch, resting effect, brightness, then the
    // effect per state. v7.7 ticket 199: each device's lines hold the set it shows (its own,
    // else the shared one); reading them back makes the keyboard's the shared set.
    let words = |set: crate::status::RgbSet| set.states.map(crate::status::rgb_word).join("\t");
    let keyboard = p.rgb_set(0);
    text.push_str(&format!(
        "keyboard-rgb\t{}\t{}\t{}\t{}\n",
        on(p.rgb_devices[0].on),
        crate::status::rgb_word(keyboard.rest),
        p.rgb_brightness[0], // the TSV holds one level (v7.7 ticket 209 keeps four in lights.json)
        words(keyboard)
    ));
    // v34 (v7.7 ticket 189): each Razer accessory's switch, resting effect, then the effect
    // per state.
    for (i, (record, _, _)) in crate::status::ACCESSORIES.iter().enumerate() {
        let set = p.rgb_set(1 + i);
        text.push_str(&format!(
            "{record}\t{}\t{}\t{}\n",
            on(p.rgb_devices[1 + i].on),
            crate::status::rgb_word(set.rest),
            words(set)
        ));
    }
    // v34 (v7.7 ticket 190): the G502 logo's switch and effect per state.
    text.push_str(&format!(
        "mouse-rgb\t{}\t{}\n",
        on(p.rgb_devices[3].on),
        words(p.rgb_set(3))
    ));
    text
}
fn parse_device_lights(
    lines: &mut std::iter::Peekable<std::str::Lines>,
    version: u32,
) -> Result<crate::status::DevicePatterns> {
    use crate::status::{BUSY, COLOURS, LIGHTS, RUMBLES};
    let mut next = |record: &str| -> Result<Vec<String>> {
        let line = lines.next().ok_or(format!("missing {record}"))?;
        let fields = line.split('\t').map(str::to_owned).collect::<Vec<_>>();
        if fields[0] != record {
            return Err(format!("expected {record}, found {}", fields[0]).into());
        }
        Ok(fields[1..].to_vec())
    };
    let word = |w: &str| match w {
        "on" => Ok(true),
        "off" => Ok(false),
        _ => Err(format!("device-lights must be on or off, not {w}")),
    };
    let light = |w: &str| {
        LIGHTS
            .iter()
            .find(|(x, _)| *x == w)
            .map(|(_, l)| *l)
            .ok_or_else(|| {
                let words = LIGHTS.map(|(x, _)| x).join(", ");
                format!("light must be one of {words}, not {w}")
            })
    };
    // v7 ticket 133: a lock LED shows only on/off patterns.
    let keyboard_light = |w: &str| {
        crate::status::KEYBOARD_LIGHTS
            .iter()
            .find(|(x, _)| *x == w)
            .map(|(_, l)| *l)
            .ok_or_else(|| crate::status::keyboard_light_error(w))
    };
    let rumble = |w: &str| {
        RUMBLES
            .iter()
            .find(|(x, _)| *x == w)
            .map(|(_, r)| *r)
            .ok_or_else(|| format!("rumble must be off, short or long, not {w}"))
    };
    let mut p = crate::status::DevicePatterns::default();
    let [mpk, xbox, ps5] = &next("device-lights")?[..] else {
        return Err("expected device-lights MPK/Xbox/DualSense switches".into());
    };
    p.on = [word(mpk)?, word(xbox)?, word(ps5)?];
    for (i, state) in BUSY.iter().enumerate() {
        let [name, l, r] = &next("xbox-pattern")?[..] else {
            return Err("expected xbox-pattern state/light/rumble".into());
        };
        if name != state.as_str() {
            return Err(format!("xbox-pattern {state} expected, found {name}").into());
        }
        p.xbox[i] = (light(l)?, rumble(r)?);
    }
    for (i, state) in BUSY.iter().enumerate() {
        let [name, c, l, r] = &next("ps5-pattern")?[..] else {
            return Err("expected ps5-pattern state/colour/light/rumble".into());
        };
        if name != state.as_str() {
            return Err(format!("ps5-pattern {state} expected, found {name}").into());
        }
        let colour = COLOURS.iter().find(|x| **x == c).ok_or(format!(
            "light-bar colour must be one of {}, not {c}",
            COLOURS.join(", ")
        ))?;
        p.ps5[i] = (colour, light(l)?, rumble(r)?);
    }
    if version >= 26 {
        let [keyboard] = &next("keyboard-lights")?[..] else {
            return Err("expected keyboard-lights on/off".into());
        };
        p.keyboard_on = word(keyboard)?;
        for (i, state) in BUSY.iter().enumerate() {
            let [name, l] = &next("keyboard-pattern")?[..] else {
                return Err("expected keyboard-pattern state/light".into());
            };
            if *name != state.as_str() {
                return Err(format!("keyboard-pattern {state} expected, found {name}").into());
            }
            p.keyboard[i] = keyboard_light(l)?;
        }
    }
    if version >= 28 {
        let [leds] = &next("keyboard-leds")?[..] else {
            return Err("expected keyboard-leds auto or a list".into());
        };
        if leds != "auto" {
            for name in leds.split(',') {
                let i = crate::status::KEY_LEDS
                    .iter()
                    .position(|n| *n == name)
                    .ok_or_else(|| format!("keyboard-leds: unknown light {name}"))?;
                p.keyboard_leds[i] = true;
            }
        }
    }
    if version >= 29 {
        let levels = next("xbox-brightness")?;
        if levels.len() != BUSY.len() {
            return Err("expected xbox-brightness for each of the 4 states".into());
        }
        for (i, level) in levels.iter().enumerate() {
            p.xbox_brightness[i] = level
                .parse()
                .ok()
                .filter(|b| *b <= crate::status::XBOX_MAX_BRIGHTNESS)
                .ok_or_else(|| {
                    let max = crate::status::XBOX_MAX_BRIGHTNESS;
                    format!("xbox-brightness must be 0–{max}, not {level}")
                })?;
        }
    }
    if version >= 32 {
        let fields = next("keyboard-rgb")?;
        let [switch, rest, level, effects @ ..] = &fields[..] else {
            return Err(
                "expected keyboard-rgb on|off, resting effect, brightness and 4 effects".into(),
            );
        };
        if effects.len() != BUSY.len() {
            return Err("expected keyboard-rgb effects for each of the 4 states".into());
        }
        let switch = match switch.as_str() {
            "on" => true,
            "off" => false,
            other => return Err(format!("keyboard-rgb must be on or off, not {other}").into()),
        };
        // v7.7 ticket 199: the keyboard's effects become the shared set.
        p.rgb_shared.rest = crate::status::parse_rgb(rest)?;
        // v7.7 ticket 209: one level in the TSV, for every state.
        p.rgb_brightness = [level
            .parse()
            .map_err(|_| format!("keyboard-rgb brightness must be 0–255, not {level}"))?;
            4];
        for (slot, word) in p.rgb_shared.states.iter_mut().zip(effects) {
            *slot = crate::status::parse_rgb(word)?;
        }
        p.rgb_devices[0] = crate::status::RgbDevice {
            on: switch,
            own: None,
        };
    }
    if version >= 34 {
        // v7.7 ticket 199: a device whose effects differ from the keyboard's keeps them as
        // its own set.
        let shared = p.rgb_shared;
        for (i, (record, _, _)) in crate::status::ACCESSORIES.iter().enumerate() {
            let fields = next(record)?;
            let [switch, rest, effects @ ..] = &fields[..] else {
                return Err(
                    format!("expected {record} on|off, resting effect and 4 effects").into(),
                );
            };
            if effects.len() != BUSY.len() {
                return Err(format!("expected {record} effects for each of the 4 states").into());
            }
            let on = match switch.as_str() {
                "on" => true,
                "off" => false,
                other => return Err(format!("{record} must be on or off, not {other}").into()),
            };
            let parse = |w: &str| crate::status::parse_rgb(w).map_err(|e| format!("{record}: {e}"));
            let mut set = crate::status::RgbSet {
                rest: parse(rest)?,
                states: shared.states,
            };
            for (slot, word) in set.states.iter_mut().zip(effects) {
                *slot = parse(word)?;
            }
            p.rgb_devices[1 + i] = crate::status::RgbDevice {
                on,
                own: (set != shared).then_some(set),
            };
        }
        let fields = next("mouse-rgb")?;
        let [switch, effects @ ..] = &fields[..] else {
            return Err("expected mouse-rgb on|off and 4 effects".into());
        };
        if effects.len() != BUSY.len() {
            return Err("expected mouse-rgb effects for each of the 4 states".into());
        }
        let on = match switch.as_str() {
            "on" => true,
            "off" => false,
            other => return Err(format!("mouse-rgb must be on or off, not {other}").into()),
        };
        // The logo rests on its own stored lighting; its set keeps the shared resting one.
        let mut set = shared;
        for (slot, word) in set.states.iter_mut().zip(effects) {
            *slot = crate::status::parse_rgb(word).map_err(|e| format!("mouse-rgb: {e}"))?;
        }
        p.rgb_devices[3] = crate::status::RgbDevice {
            on,
            own: (set != shared).then_some(set),
        };
    }
    Ok(p)
}

pub(crate) fn parse_config(contents: &str) -> Result<Config> {
    let mut lines = contents.lines().peekable();
    // Files saved before the KeyAI → VibeConsole rename keep their old header.
    let version = lines.next().and_then(|header| {
        header
            .strip_prefix("vibeconsole-mappings-v")
            .or_else(|| header.strip_prefix("keyai-mappings-v"))
    });
    let version: u32 = match version {
        Some("1") => 1,
        Some("2") => 2,
        Some("3") => 3,
        Some("4") => 4,
        Some("5") => 5,
        Some("6") => 6,
        Some("7") => 7,
        Some("8") => 8,
        Some("9") => 9,
        Some("10") => 10,
        Some("11") => 11,
        Some("12") => 12,
        Some("13") => 13,
        Some("14") => 14,
        Some("15") => 15,
        Some("16") => 16,
        Some("17") => 17,
        Some("18") => 18,
        // v19 (v7 ticket 81): a prompt-sequence step may carry its own text (`prompt-own:`).
        Some("19") => 19,
        // v20 (v7 ticket 86): status-light switches and patterns per device.
        Some("20") => 20,
        // v21 (v7 ticket 96): the one-tap behavior (`tap`) for pads, keys and buttons.
        Some("21") => 21,
        // v22 (v7 ticket 98): Orca's keys sent only while Orca is focused (`orca-keys:`).
        Some("22") => 22,
        // v23 (v7 ticket 111): `nothing`, a silenced built-in Xbox default.
        Some("23") => 23,
        // v24 (v7 ticket 115): Xbox programs 2–8 and their names (`xbox-programs`).
        Some("24") => 24,
        // v25 (v7 ticket 116): saved prompt sequences (`sequences`, `saved-sequence:`).
        Some("25") => 25,
        // v26 (v7 ticket 113): the keyboard's agent light (`keyboard-lights`, `keyboard-pattern`).
        Some("26") => 26,
        // v27 (v7 ticket 108): `xbox-headset on|off`, use the controller headset.
        Some("27") => 27,
        // v28 (v7 ticket 128): `keyboard-leds`, which keyboard lights show the pattern.
        Some("28") => 28,
        // v29 (v7 ticket 132): `xbox-brightness`, the Xbox light's brightness per state.
        Some("29") => 29,
        // v30 (v7 ticket 133): the light words `slow-blink` and `fast-pulse`.
        Some("30") => 30,
        // v31 (v7 ticket 134): the Xbox light words `tempo-slow` and `tempo-fast`.
        Some("31") => 31,
        // v32 (v7 ticket 128): `keyboard-rgb`, the Razer keyboard's RGB per state.
        Some("32") => 32,
        // v33 (v7.7 ticket 149): `theme`, `ai-share-usage`, `seen-7.7`, `agents-view` and
        // `default-agent`.
        Some("33") => 33,
        // v34 (v7.7 tickets 189 and 190): `speakers-rgb` and `mousepad-rgb`, the Razer
        // accessories, and `mouse-rgb`, the Logitech G502's logo.
        Some("34") => 34,
        Some("35") => 35,
        Some("36") => 36,
        Some("37") => 37,
        _ => {
            return Err(
                "invalid configuration header; expected vibeconsole-mappings-v1..v37".into(),
            );
        }
    };
    let idle = if version >= 2 {
        let fields = lines
            .next()
            .ok_or("missing idle configuration")?
            .split('\t')
            .collect::<Vec<_>>();
        let ["idle", octave, tempo, arpeggiator] = fields.as_slice() else {
            return Err("expected idle octave/tempo/arpeggiator fields".into());
        };
        Settings {
            octave: optional(octave)?,
            tempo: optional(tempo)?,
            arp: arp(arpeggiator)?,
        }
        .validate()?
    } else {
        Settings::default()
    };
    let mut program_idle = std::collections::BTreeMap::new();
    if version >= 5 {
        for context in 1..8u8 {
            let fields = lines
                .next()
                .ok_or("missing program idle configuration")?
                .split('\t')
                .collect::<Vec<_>>();
            let ["program-idle", id, octave, tempo, arpeggiator] = fields.as_slice() else {
                return Err("expected program-idle context/octave/tempo/arpeggiator".into());
            };
            if id.parse::<u8>()? != context {
                return Err("program idle contexts must appear exactly once in order 1–7".into());
            }
            let settings = Settings {
                octave: optional(octave)?,
                tempo: optional(tempo)?,
                arp: arp(arpeggiator)?,
            }
            .validate()?;
            if settings.enabled() {
                program_idle.insert(context, settings);
            }
        }
    }
    let start_flow = if version >= 6 {
        match lines.next().ok_or("missing Flow startup setting")? {
            "start-flow\ton" => true,
            "start-flow\toff" => false,
            _ => return Err("expected start-flow on/off setting".into()),
        }
    } else {
        true
    };
    let mut agent_dir = None;
    let mut env = Vec::new();
    let mut vars = Vec::new();
    if version >= 12 {
        agent_dir = match lines
            .next()
            .ok_or("missing agent-dir setting")?
            .split_once('\t')
        {
            Some(("agent-dir", "-")) => None,
            Some(("agent-dir", dir)) => Some(dir.to_owned()),
            _ => return Err("expected agent-dir setting".into()),
        };
        for (list, header, record) in [
            (&mut env, "env", "env-var"),
            (&mut vars, "vars", "user-var"),
        ] {
            let count: usize = lines
                .next()
                .and_then(|l| l.strip_prefix(&format!("{header}\t")))
                .ok_or(format!("expected {header} count"))?
                .parse()?;
            for _ in 0..count.min(65) {
                let fields: Vec<_> = lines
                    .next()
                    .ok_or("missing variable")?
                    .split('\t')
                    .collect();
                let [kind, name, value] = fields.as_slice() else {
                    return Err("invalid variable record".into());
                };
                if *kind != record {
                    return Err(format!("expected {record} record").into());
                }
                list.push((name.to_string(), value.to_string()));
            }
        }
        validate_variables(&env, "startup")?;
        validate_variables(&vars, "user")?;
        agent_dir.as_deref().map(directory_syntax).transpose()?;
    }
    let status_lights = if version >= 13 {
        match lines.next().ok_or("missing status-lights setting")? {
            "status-lights\ton" => true,
            "status-lights\toff" => false,
            _ => return Err("expected status-lights on/off setting".into()),
        }
    } else {
        true
    };
    let defaults = Config::default();
    let (mut light_other, mut light_other_on, mut light_folders) =
        (defaults.light_other, false, Vec::new());
    let mut light_patterns = defaults.light_patterns;
    if version >= 15 {
        let fields: Vec<_> = lines
            .next()
            .ok_or("missing light-tempos")?
            .split('\t')
            .collect();
        let ["light-tempos", slow, fast] = fields.as_slice() else {
            return Err("expected light-tempos slow/fast".into());
        };
        (light_patterns.slow, light_patterns.fast) = (slow.parse()?, fast.parse()?);
        for (index, state) in crate::status::BUSY.iter().enumerate() {
            let fields: Vec<_> = lines
                .next()
                .ok_or("missing light-pattern")?
                .split('\t')
                .collect();
            let ["light-pattern", name, tempo, octave] = fields.as_slice() else {
                return Err("expected light-pattern state/tempo/octave".into());
            };
            if *name != state.as_str() {
                return Err(format!("light-pattern {state} expected, found {name}").into());
            }
            let tempo = crate::status::TEMPOS
                .iter()
                .find(|(t, _)| t == tempo)
                .ok_or("light-pattern tempo must be off, slow or fast")?
                .1;
            let octave = crate::status::OCTAVES
                .iter()
                .find(|(o, _)| o == octave)
                .ok_or("light-pattern octave must be off, steady, blink or alternate")?
                .1;
            light_patterns.states[index] = (tempo, octave);
        }
        light_patterns.validate()?;
    }
    if version >= 14 {
        // v14 stored tempos per source; v15 keeps only the octave (tempo = state).
        let fields: Vec<_> = lines
            .next()
            .ok_or("missing light-other setting")?
            .split('\t')
            .collect();
        let (on, octave) = match fields.as_slice() {
            ["light-other", on, octave, _, _] if version == 14 => (on, octave),
            ["light-other", on, octave] if version >= 15 => (on, octave),
            _ => return Err("expected light-other on/off/octave".into()),
        };
        light_other_on = match *on {
            "on" => true,
            "off" => false,
            _ => return Err("light-other must be on or off".into()),
        };
        light_other = crate::status::valid_octave(octave.parse()?)?;
        let count: usize = lines
            .next()
            .and_then(|l| l.strip_prefix("light-folders\t"))
            .ok_or("expected light-folders count")?
            .parse()?;
        for _ in 0..count.min(64) {
            let fields: Vec<_> = lines
                .next()
                .ok_or("missing light folder")?
                .split('\t')
                .collect();
            let (folder, octave) = match fields.as_slice() {
                ["light-folder", folder, octave, _, _] if version == 14 => (folder, octave),
                ["light-folder", folder, octave] if version >= 15 => (folder, octave),
                _ => return Err("invalid light-folder record".into()),
            };
            light_folders.push((folder.to_string(), octave.parse()?));
        }
        validate_light_folders(&light_folders)?;
    }
    let agents = if version >= 8 {
        let count: usize = lines
            .next()
            .ok_or("missing agent count")?
            .strip_prefix("agents\t")
            .ok_or("expected agents count")?
            .parse()?;
        if count > 64 {
            return Err("too many agents".into());
        }
        let mut agents = Vec::new();
        for _ in 0..count {
            let fields: Vec<_> = lines.next().ok_or("missing agent")?.split('\t').collect();
            let mut host = Host::Tmux;
            let (name, launch, window, dir, lights) = match fields.as_slice() {
                ["agent", name, launch, window] if version < 12 => {
                    (name, launch, window, None, None)
                }
                ["agent", name, launch, window, dir] if version == 12 => {
                    (name, launch, window, Some(dir), None)
                }
                ["agent", name, launch, window, dir, octave, hosted] if version >= 17 => {
                    host = Host::parse(hosted)?;
                    (name, launch, window, Some(dir), Some(octave))
                }
                ["agent", name, launch, window, dir, octave, thinking, input]
                    if (13..15).contains(&version) =>
                {
                    // Per-agent tempos became the shared slow/fast tempos (first agent's).
                    if agents.is_empty() {
                        (light_patterns.slow, light_patterns.fast) =
                            (thinking.parse()?, input.parse()?);
                    }
                    (name, launch, window, Some(dir), Some(octave))
                }
                ["agent", name, launch, window, dir, octave] if (15..17).contains(&version) => {
                    (name, launch, window, Some(dir), Some(octave))
                }
                _ => return Err("invalid agent record".into()),
            };
            let mut agent = Agent::new(name, launch, window)?;
            agent.host = host;
            agent.dir = dir.filter(|dir| **dir != "-").map(|dir| dir.to_string());
            if let Some(octave) = lights {
                agent.octave = octave.parse()?;
            }
            agents.push(agent);
        }
        agents
    } else {
        Config::default().agents
    };
    validate_agents(&agents)?;
    let mut tuning = if version >= 16 {
        let line = lines.next().ok_or("missing tuning")?;
        let ["tuning", dead_zone, trigger, speed, rumble, mouse] =
            line.split('\t').collect::<Vec<_>>()[..]
        else {
            return Err("expected tuning dead-zone/trigger/mouse-speed/rumble/mouse fields".into());
        };
        let trigger = trigger.parse()?;
        Tuning {
            layers: vec![crate::gamepad::LAYER_DEFAULT], // devices.json v2 only
            rumble_strength: RumbleStrength::Medium,     // devices.json v3 only
            rumble_ms: 300,
            rumble_triggers: false,
            hold_ms: 400,
            double_ms: 300,
            combo_ms: crate::mappings::DEFAULT_COMBO_MS,
            dead_zone: dead_zone.parse()?,
            trigger,
            hard_point: Tuning::default_hard_point(trigger),
            mouse_speed: speed.parse()?,
            rumble: match rumble {
                "on" => true,
                "off" => false,
                _ => return Err("tuning rumble must be on or off".into()),
            },
            mouse: match mouse {
                "off" => MouseStick::Off,
                "left" => MouseStick::Left,
                "right" => MouseStick::Right,
                _ => return Err("tuning mouse must be off, left or right".into()),
            },
            sticks: if version >= 18 {
                let line = lines.next().ok_or("missing sticks")?;
                let ["sticks", left, right] = line.split('\t').collect::<Vec<_>>()[..] else {
                    return Err("expected sticks left/right fields".into());
                };
                [StickMode::parse(left)?, StickMode::parse(right)?]
            } else {
                Default::default()
            },
            headset: if version >= 27 {
                match lines
                    .next()
                    .ok_or("missing xbox-headset")?
                    .split('\t')
                    .collect::<Vec<_>>()[..]
                {
                    ["xbox-headset", "on"] => true,
                    ["xbox-headset", "off"] => false,
                    _ => return Err("expected xbox-headset on or off".into()),
                }
            } else {
                false
            },
        }
        .validate()?
    } else {
        Tuning::default()
    };
    if version >= 35 {
        tuning.combo_ms = lines
            .next()
            .and_then(|line| line.strip_prefix("combo-time\t"))
            .ok_or("expected combo time")?
            .parse()?;
        tuning.clone().validate()?;
    }
    let device_lights = if version >= 20 {
        parse_device_lights(&mut lines, version)?
    } else {
        Default::default()
    };
    // v16 grew record by record during v7 (devices, profiles, lock, favourites): a v16 file
    // written before one existed loads it with its safe default instead of failing.
    let has = |lines: &mut std::iter::Peekable<std::str::Lines>, record: &str| {
        version >= 16 && lines.peek().is_some_and(|l| l.starts_with(record))
    };
    let (mut midi_devices, mut midi_active) = (Vec::new(), None);
    if has(&mut lines, "midi-devices\t") {
        let count: usize = lines
            .next()
            .and_then(|l| l.strip_prefix("midi-devices\t"))
            .ok_or("expected midi-devices count")?
            .parse()?;
        if count > 16 {
            return Err("too many MIDI devices (16 at most)".into());
        }
        for _ in 0..count {
            let name = lines
                .next()
                .and_then(|l| l.strip_prefix("midi-device\t"))
                .ok_or("expected midi-device record")?;
            midi_devices.push(name.to_owned());
        }
        let active = lines
            .next()
            .and_then(|l| l.strip_prefix("midi-active\t"))
            .ok_or("expected midi-active")?;
        midi_active = (active != "-").then(|| active.to_owned());
        validate_devices(&midi_devices, midi_active.as_ref())?;
    }
    // v24 (v7 ticket 115): the Xbox programs' names, `-` for "Program N".
    let mut xbox_names: [String; XBOX_PROGRAMS as usize] = Default::default();
    if has(&mut lines, "xbox-programs\t") {
        let line = lines.next().ok_or("expected xbox-programs")?;
        let names = line.split('\t').skip(1).collect::<Vec<_>>();
        if names.len() != usize::from(XBOX_PROGRAMS) {
            return Err("xbox-programs needs 8 names".into());
        }
        for (slot, name) in xbox_names.iter_mut().zip(names) {
            *slot = if name == "-" {
                String::new()
            } else {
                name.to_owned()
            };
        }
        validate_xbox_names(&xbox_names)?;
    }
    let parse_mapping = |line: &str| parse_mapping_line(line, version, &midi_devices, true);
    let mut profiles = Vec::new();
    if has(&mut lines, "profiles\t") {
        let count: usize = lines
            .next()
            .and_then(|l| l.strip_prefix("profiles\t"))
            .ok_or("expected profiles count")?
            .parse()?;
        if count > 32 {
            return Err("too many app profiles (32 at most)".into());
        }
        for _ in 0..count {
            let line = lines.next().ok_or("missing profile")?;
            let ["profile", name, apps, overrides] = line.split('\t').collect::<Vec<_>>()[..]
            else {
                return Err("invalid profile record".into());
            };
            let overrides: usize = overrides.parse()?;
            if overrides > 512 {
                return Err(format!("profile {name}: too many overrides").into());
            }
            let mut profile = Profile {
                name: name.to_owned(),
                apps: if apps == "-" {
                    Vec::new()
                } else {
                    apps.split(',').map(str::to_owned).collect()
                },
                mappings: Vec::new(),
            };
            for _ in 0..overrides {
                let line = lines.next().ok_or("missing profile override")?;
                profile
                    .mappings
                    .push(parse_mapping(line).map_err(|e| format!("profile {name}: {e}"))?);
            }
            profiles.push(profile);
        }
        validate_profiles(&profiles)?;
    }
    let lock = if has(&mut lines, "profile-lock\t") {
        match lines
            .next()
            .and_then(|l| l.strip_prefix("profile-lock\t"))
            .ok_or("expected profile-lock")?
        {
            "-" => None,
            "Default" => Some(Lock::Default),
            name if profiles.iter().any(|p| p.name == name) => Some(Lock::Profile(name.into())),
            _ => return Err("the locked profile doesn't exist".into()),
        }
    } else {
        None
    };
    let mut favourites = Vec::new();
    if has(&mut lines, "favourites\t") {
        let count: usize = lines
            .next()
            .and_then(|l| l.strip_prefix("favourites\t"))
            .ok_or("expected favourites count")?
            .parse()?;
        if count > 1024 {
            return Err("too many favourites".into());
        }
        for _ in 0..count {
            let key = lines
                .next()
                .and_then(|l| l.strip_prefix("favourite\t"))
                .ok_or("expected favourite record")?;
            favourites.push(key.to_owned());
        }
        validate_favourites(&favourites)?;
    }
    // v25 (v7 ticket 116): the saved prompt sequences.
    let mut sequences = Vec::new();
    if has(&mut lines, "sequences\t") {
        let count: usize = lines
            .next()
            .and_then(|l| l.strip_prefix("sequences\t"))
            .ok_or("expected sequences count")?
            .parse()?;
        if count > 256 {
            return Err("too many saved sequences (256 at most)".into());
        }
        for _ in 0..count {
            let line = lines.next().ok_or("missing saved sequence")?;
            let ["saved-sequence", name, steps] = line.split('\t').collect::<Vec<_>>()[..] else {
                return Err("invalid saved-sequence record".into());
            };
            let crate::actions::Action::PromptSequence(steps) =
                crate::actions::Action::parse(steps)?
            else {
                return Err("a saved sequence holds prompt steps".into());
            };
            sequences.push((name.to_owned(), steps));
        }
        validate_sequences(&sequences)?;
    }
    // Older files never showed "What moved in 7.7", so it shows once (ticket 155).
    let look = if version >= 33 {
        Look::parse(&mut lines)?
    } else {
        Look {
            seen_moved: false,
            ..Look::default()
        }
    };
    let mut mappings = Vec::new();
    let mut seen = HashSet::new();
    let mut labels = HashSet::new();
    for (index, line) in lines.enumerate() {
        let result = parse_mapping(line).and_then(|mapping| {
            if !seen.insert((mapping.context, mapping.control)) {
                return Err("duplicate control assignment in context".into());
            }
            if !labels.insert((mapping.context, mapping.label.clone())) {
                return Err("duplicate physical label in context".into());
            }
            Ok(mapping)
        });
        mappings
            .push(result.map_err(|error| format!("configuration line {}: {error}", index + 2))?);
    }
    for (i, mapping) in mappings.iter().enumerate() {
        for other in &mappings[..i] {
            if mapping.context == other.context
                && mapping.control.message == other.control.message
                && mapping.control.channel == other.control.channel
                && mapping.control.id == other.control.id
                && mapping.input != other.input
            {
                return Err(
                    "ambiguous source: one emitted control has conflicting input profiles".into(),
                );
            }
        }
        if mapping.input == Input::Piano
            && ((if mapping.context == 0 {
                idle.enabled()
            } else {
                program_idle
                    .get(&mapping.context)
                    .is_some_and(|s| s.enabled())
            }) || mappings
                .iter()
                .any(|m| m.context == mapping.context && m.feedback.enabled()))
        {
            return Err("piano context must leave musical feedback unchanged".into());
        }
    }
    mappings.sort_by_key(|mapping| (mapping.context, mapping.control));
    // v7 ticket 116: every pad's saved sequence exists in the library.
    for mapping in mappings
        .iter()
        .chain(profiles.iter().flat_map(|p| p.mappings.iter()))
    {
        if let crate::actions::Action::SavedSequence(name) = &mapping.action
            && !sequences.iter().any(|(n, _)| n == name)
        {
            return Err(format!(
                "{} uses saved sequence {name}, which doesn't exist",
                mapping.control.label()
            )
            .into());
        }
    }
    // v7.9 ticket 10: the old global mouse stick, in every program.
    let xbox_mouse = [std::mem::take(&mut tuning.mouse); XBOX_PROGRAMS as usize];
    Ok(Config {
        mappings,
        agents,
        idle,
        program_idle,
        start_flow,
        flow_shortcut: Vec::new(),
        tmux_app: None,
        dictation: Dictation::Flow,
        agent_dir,
        env,
        vars,
        status_lights,
        light_folders,
        light_other,
        light_other_on,
        light_patterns: light_patterns.validate()?,
        tuning,
        device_lights,
        midi_devices,
        button_devices: Vec::new(),
        midi_active,
        xbox_startup_program: 1, // The legacy TSV never saved the Xbox selection.
        xbox_names,
        xbox_mouse,
        profiles,
        lock,
        favourites,
        single_use: Vec::new(),
        prompt_categories: Vec::new(),
        sequences,
        step_sequences: Vec::new(), // the TSV never held them
        look,
        sound_combos: Vec::new(), // the TSV never held them
        hard_levels: Vec::new(),  // nor hard-press levels (v7.9 ticket 32)
        passwords: Vec::new(),    // nor saved passwords (v9 ticket 01)
    })
}

/// Folder sources: absolute, one line, each once, at most 64.
pub fn validate_light_folders(folders: &[(String, i8)]) -> Result<()> {
    let mut seen = HashSet::new();
    if folders.len() > 64 {
        return Err("too many status-light folders".into());
    }
    for (folder, octave) in folders {
        if !folder.starts_with('/') || folder.contains(['\t', '\n']) || folder.len() > 4096 {
            return Err(format!("status-light folder {folder:?} must be one absolute path").into());
        }
        if !seen.insert(folder.trim_end_matches('/')) {
            return Err(format!("status-light folder {folder} is listed twice").into());
        }
        crate::status::valid_octave(*octave)?;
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
    .map_err(crate::staged("file I/O"))
}
/// v7.7 ticket 198: a preset: the JSON format (`{`…) or an older TSV one.
fn load_file(path: &Path) -> Result<Config> {
    match fs::read_to_string(path) {
        Ok(text) if text.trim_start().starts_with('{') => {
            crate::config::from_preset(&text).map_err(|e| format!("{}: {e}", path.display()).into())
        }
        _ => load_tsv(path),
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
/// One TSV config file (any v1–v34); a missing file is the defaults.
pub fn load_tsv(path: &Path) -> Result<Config> {
    match fs::read_to_string(path) {
        Ok(contents) => {
            parse_config(&contents).map_err(|error| format!("{}: {error}", path.display()).into())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
        Err(error) => Err(error.into()),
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
        |m: &Mapping, l: u8| (xbox_program(m.context)).and_then(|(p, ml)| (ml == l).then_some(p));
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
                    let (p, l) = xbox_program(m.context)?;
                    (l == layer).then_some((p, m.control))
                })
                .collect::<Vec<_>>();
            list.retain(|m| {
                !xbox_program(m.context)
                    .is_some_and(|(p, l)| l == to && moving.contains(&(p, m.control)))
            });
        }
        list.retain_mut(|m| match xbox_program(m.context) {
            Some((p, l)) if l == layer => {
                to.map(|t| m.context = xbox_context(p, down(t))).is_some()
            }
            Some((p, l)) => {
                m.context = xbox_context(p, down(l));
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
    if xbox_program(mapping.context).is_some_and(|(_, layer)| layer == 1)
        && mapping.control.direction == 0
        && matches!(mapping.behavior, Behavior::Tap | Behavior::Trigger)
        && !mapping.risky
    {
        return Ok(());
    }
    Err(format!(
        "{} is the layer {layer} button, but it is assigned in {}: choose a Layer 1 tap that doesn't require a hold",
        Control::button(mapping.control.id).label(),
        program_label(mapping.context),
    )
    .into())
}

/// Assignments must belong to layers that exist and leave the layer buttons usable.
fn layer_button_free(config: &Config) -> Result<()> {
    let layers = &config.tuning.layers;
    let all = config.mappings.iter().map(|m| (m, None)).chain(
        config
            .profiles
            .iter()
            .flat_map(|p| p.mappings.iter().map(move |m| (m, Some(&p.name)))),
    );
    for (mapping, profile) in all {
        if xbox_program(mapping.context)
            .is_some_and(|(_, layer)| usize::from(layer) > layers.len() + 1)
        {
            return Err(format!(
                "{} {} has an assignment, but that layer has no layer button",
                program_label(mapping.context),
                mapping.control.label()
            )
            .into());
        }
        check_layer_tap(mapping, layers).map_err(|error| match profile {
            Some(name) => format!("{error} (profile {name})").into(),
            None => error,
        })?;
    }
    Ok(())
}

/// v7.9 ticket 33: Flow's push-to-talk shortcut is none, or keys as a shortcut saves them
/// (no mouse buttons or wheel: it is held on the keyboard).
pub fn flow_shortcut_valid(keys: &[String]) -> Result<()> {
    if keys.is_empty() {
        return Ok(());
    }
    if parse_shortcut(&keys.join("+"))? != keys
        || keys.iter().any(|k| MOUSE_KEYS.iter().any(|(m, _)| m == k))
    {
        return Err(format!(
            "Wispr Flow push-to-talk shortcut {:?}: keyboard keys only, as Select keys names them",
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
    let lists = std::iter::once((None, &config.mappings))
        .chain(config.profiles.iter().map(|p| (Some(&p.name), &p.mappings)));
    for (profile, list) in lists {
        for m in list {
            let Some(press) = crate::gamepad::press_of(m.control) else {
                continue;
            };
            let button = crate::gamepad::with_press(m.control, crate::gamepad::Press::Tap);
            let what = match press {
                crate::gamepad::Press::Hold => "hold",
                _ => "double-tap",
            };
            // Ticket 292: a CC's tap is the pedal's only (a knob turning up is direction 1 too).
            let tap = list.iter().find(|t| {
                t.context == m.context
                    && t.control == button
                    && (t.control.message != crate::Message::Cc || t.input == Input::Pedal)
            });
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
                && let Some(other) = list.iter().find(|o| {
                    o.context == m.context
                        && o.input != Input::Pedal
                        && o.control.message == crate::Message::Cc
                        && (o.control.channel, o.control.id) == (m.control.channel, m.control.id)
                })
            {
                return Err(format!(
                    "{name}'s {what} is on CC{}, but {} uses that CC ({place}): remove the {what} first",
                    m.control.id,
                    other.label
                )
                .into());
            }
            // v7.9 ticket 33: a double press belongs to Flow's own hands-free mode.
            if press == crate::gamepad::Press::Double
                && m.action == crate::actions::Action::HoldToTalk
            {
                return Err(format!(
                    "{}: Hold to talk can't be a double-tap: Wispr Flow takes a double press as hands-free ({place})",
                    name
                )
                .into());
            }
            if press == crate::gamepad::Press::Double
                && matches!(
                    m.action,
                    crate::actions::Action::OpenWhisprAssistant
                        | crate::actions::Action::TellAgent { .. }
                )
            {
                return Err(
                    format!("{}: Tell an agent needs a held control ({place})", name).into(),
                );
            }
            if crate::gamepad::is_layer_key(button, &config.tuning.layers) {
                return Err(
                    format!("{} is a layer button: it takes no {what} ({place})", name).into(),
                );
            }
            if let Some(tap) = tap.filter(|t| t.behavior == Behavior::Hold) {
                return Err(format!(
                    "{} holds its keys while pressed ({}), so it can't also have a {what} ({place}): change its press to tap or remove the {what}",
                    name,
                    tap.action_label()
                )
                .into());
            }
            if tap.is_some_and(|t| t.risky) {
                return Err(format!(
                    "{}'s press needs the one-second hold, so it can't also have a {what} ({place}): put the risky action on the hold",
                    name
                )
                .into());
            }
        }
    }
    Ok(())
}

fn combos_fit(mappings: &[Mapping], layers: &[u8]) -> Result<()> {
    for m in mappings {
        let Some(buttons) = crate::gamepad::combo_buttons(m.control) else {
            continue;
        };
        if !gamepad_context(m.context) && m.context != BUTTON_CONTEXT {
            return Err(format!("{} needs an Xbox program layer", m.control.label()).into());
        }
        if let Some(button) = (buttons.into_iter())
            .find(|b| b.message == crate::Message::Button && layers.contains(&b.id))
        {
            return Err(format!(
                "{} is a layer button: it takes no combo ({} in {})",
                button.label(),
                m.control.label(),
                program_label(m.context)
            )
            .into());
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
            return Err(format!("invalid favourite {key:?}").into());
        }
        if favourites[..i].contains(key) {
            return Err(format!("favourite {key} listed twice").into());
        }
    }
    Ok(())
}

/// One mapping as a config line (Default mappings and profile overrides alike).
pub(crate) fn mapping_line(mapping: &Mapping) -> Result<String> {
    mapping.validate()?;
    let feedback = mapping.feedback;
    let device = device_field(mapping.context);
    let octave = match feedback.octave {
        None => "-".into(),
        Some(Octave::Offset(n)) => format!("offset:{n}"),
        Some(Octave::Absolute(n)) => format!("absolute:{n}"),
    };
    Ok(format!(
        "{}\t{}\t{}\t{device}\t{}\t{}\t{}\t{}\t{}\t{}\t{octave}\t{}\t{}\t{}\t{}\t{}\n",
        mapping.context,
        mapping.label,
        mapping.input,
        mapping.control.message.field(),
        mapping.control.channel,
        mapping.control.id,
        mapping.control.direction,
        mapping.behavior,
        if mapping.keys.is_empty() {
            "-".into()
        } else {
            mapping.keys.join("+")
        },
        opt_text(feedback.tempo),
        arp_text(feedback.arp),
        mapping.action.encode(),
        if mapping.risky { "risky" } else { "-" },
        if mapping.status { "status" } else { "-" }
    ))
}
pub(crate) const CONFIG_VERSION: u32 = 37;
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
                .any(|agent| agent.host == Host::AppServer && agent.name == *name) =>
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
            "prompt {file}: {name} uses Codex app-server and requires Paste and Enter"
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

pub fn serialize_config(config: &Config) -> Result<String> {
    crate::button_devices::validate(&config.button_devices)?;
    // v7.9 ticket 41: keys belong to an added button device, and to Default only.
    if let Some(m) = (config.mappings.iter()).find(|m| {
        m.context == BUTTON_CONTEXT
            && m.control.channel <= crate::button_devices::KEYBOARD
            && usize::from(m.control.channel) > config.button_devices.len()
    }) {
        return Err(format!("{}: its button device isn't added", m.label).into());
    }
    for code in picked_keys(config) {
        let name = Control::key(crate::button_devices::KEYBOARD, code).label();
        if let Some(why) = crate::button_devices::unpickable(code) {
            return Err(format!("{name} can't be picked: {why}").into());
        }
    }
    // v9 ticket 117: any other control may send a picked key, but while that key itself is down
    // the desktop ignores a second press of it.
    for m in &config.mappings {
        for code in picked_keys_of(std::iter::once(m.control)) {
            if sends(&m.action, &m.keys, code, &config.step_sequences, 0) {
                let key = crate::button_devices::key_name(code);
                return Err(format!(
                    "{} sends {key} while you hold {key}, so it would never arrive",
                    m.label
                )
                .into());
            }
        }
    }
    if let Some(p) =
        (config.profiles.iter()).find(|p| p.mappings.iter().any(|m| m.context == BUTTON_CONTEXT))
    {
        return Err(format!(
            "profile {}: button-device keys are set in Default only",
            p.name
        )
        .into());
    }
    config.idle.validate()?;
    flow_shortcut_valid(&config.flow_shortcut)?;
    flow_rules(&config.flow_shortcut)?;
    layer_button_free(config)?;
    presses_fit(config)?;
    combos_fit(&config.mappings, &config.tuning.layers)?;
    for profile in &config.profiles {
        combos_fit(&profile.mappings, &config.tuning.layers)
            .map_err(|e| format!("profile {}: {e}", profile.name))?;
    }
    step_sequences_fit(config)?;
    // v7.9 ticket 32: one level per known device, each 1–127.
    let mut named = HashSet::new();
    for (device, level) in &config.hard_levels {
        if !(device == "Akai" || config.midi_devices.contains(device)) || !named.insert(device) {
            return Err(format!(
                "hard-press level for {device:?}: not a MIDI device here (or named twice)"
            )
            .into());
        }
        if !(1..=127).contains(level) {
            return Err(format!("hard-press level for {device}: {level} is not 1–127").into());
        }
    }
    if config.tuning.hard_point.is_none()
        && config
            .mappings
            .iter()
            .chain(config.profiles.iter().flat_map(|p| &p.mappings))
            .any(|m| crate::gamepad::is_hard_trigger(m.control))
    {
        return Err("tuning: lower the trigger fire point before assigning a hard press".into());
    }
    validate_agents(&config.agents)?;
    // v7.9 ticket 141: the app-server runs its thread in the agent's folder.
    for agent in config.agents.iter().filter(|a| a.host == Host::AppServer) {
        if config.agent_directory(agent)?.is_none() {
            return Err(format!(
                "app-server agent {} needs a folder; set one in Settings or Agents",
                agent.name
            )
            .into());
        }
    }
    validate_variables(&config.env, "startup")?;
    validate_variables(&config.vars, "user")?;
    config.validate_references()?;
    // v7.8 ticket 25: each sound combo is valid and named once.
    for (i, combo) in config.sound_combos.iter().enumerate() {
        combo.validate()?;
        if config.sound_combos[..i]
            .iter()
            .any(|c| c.name == combo.name)
        {
            return Err(format!("a second sound combo named {}", combo.name).into());
        }
    }
    let all_mappings = || {
        config
            .mappings
            .iter()
            .chain(config.profiles.iter().flat_map(|p| &p.mappings))
    };
    let version =
        if all_mappings().any(|m| matches!(m.action, crate::actions::Action::TellAgent { .. })) {
            CONFIG_VERSION
        } else if all_mappings().any(|m| m.action == crate::actions::Action::OpenWhisprAssistant) {
            36
        } else if config.tuning.combo_ms != DEFAULT_COMBO_MS
            || all_mappings().any(|m| crate::gamepad::combo_buttons(m.control).is_some())
        {
            35
        } else {
            34
        };
    let mut contents = format!(
        "vibeconsole-mappings-v{version}\nidle\t{}\t{}\t{}\n",
        opt_text(config.idle.octave),
        opt_text(config.idle.tempo),
        arp_text(config.idle.arp)
    );
    if config.program_idle.keys().any(|id| !(1..=7).contains(id)) {
        return Err("program idle context must be 1–7; original idle belongs to context 0".into());
    }
    for context in 1..8 {
        let idle = config.idle_for(context).validate()?;
        contents.push_str(&format!(
            "program-idle\t{context}\t{}\t{}\t{}\n",
            opt_text(idle.octave),
            opt_text(idle.tempo),
            arp_text(idle.arp)
        ));
    }
    contents.push_str(if config.start_flow {
        "start-flow\ton\n"
    } else {
        "start-flow\toff\n"
    });
    contents.push_str(&format!(
        "agent-dir\t{}\n",
        config.agent_dir.as_deref().unwrap_or("-")
    ));
    for (list, header, record) in [
        (&config.env, "env", "env-var"),
        (&config.vars, "vars", "user-var"),
    ] {
        contents.push_str(&format!("{header}\t{}\n", list.len()));
        for (name, value) in list {
            contents.push_str(&format!("{record}\t{name}\t{value}\n"));
        }
    }
    contents.push_str(if config.status_lights {
        "status-lights\ton\n"
    } else {
        "status-lights\toff\n"
    });
    let patterns = config.light_patterns.validate()?;
    contents.push_str(&format!(
        "light-tempos\t{}\t{}\n",
        patterns.slow, patterns.fast
    ));
    for (state, (tempo, octave)) in crate::status::BUSY.iter().zip(patterns.states) {
        contents.push_str(&format!(
            "light-pattern\t{state}\t{}\t{}\n",
            crate::status::tempo_word(tempo),
            crate::status::octave_word(octave)
        ));
    }
    crate::status::valid_octave(config.light_other)?;
    validate_light_folders(&config.light_folders)?;
    contents.push_str(&format!(
        "light-other\t{}\t{}\nlight-folders\t{}\n",
        if config.light_other_on { "on" } else { "off" },
        config.light_other,
        config.light_folders.len()
    ));
    for (folder, octave) in &config.light_folders {
        contents.push_str(&format!("light-folder\t{folder}\t{octave}\n"));
    }
    contents.push_str(&format!("agents\t{}\n", config.agents.len()));
    for agent in &config.agents {
        contents.push_str(&format!(
            "agent\t{}\t{}\t{}\t{}\t{}\t{}\n",
            agent.name,
            agent.launch,
            agent.window,
            agent.dir.as_deref().unwrap_or("-"),
            agent.octave,
            agent.host.text()
        ));
    }
    for program in 1..=XBOX_PROGRAMS {
        config
            .tuning_in(program)
            .validate()
            .map_err(|e| format!("{}: {e}", xbox_program_name(config, program)))?;
    }
    // ponytail: the TSV (validation and legacy only) keeps one mouse stick: Program 1's.
    let tuning = config.tuning_in(1).validate()?;
    contents.push_str(&format!(
        "tuning\t{}\t{}\t{}\t{}\t{}\nsticks\t{}\t{}\nxbox-headset\t{}\n",
        tuning.dead_zone,
        tuning.trigger,
        tuning.mouse_speed,
        if tuning.rumble { "on" } else { "off" },
        tuning.mouse.text(),
        tuning.sticks[0].text(),
        tuning.sticks[1].text(),
        if tuning.headset { "on" } else { "off" }
    ));
    if version >= 35 {
        contents.push_str(&format!("combo-time\t{}\n", tuning.combo_ms));
    }
    config.device_lights.validate()?;
    contents.push_str(&device_lights_text(&config.device_lights));
    contents.push_str(&format!("midi-devices\t{}\n", config.midi_devices.len()));
    for name in &config.midi_devices {
        contents.push_str(&format!("midi-device\t{name}\n"));
    }
    contents.push_str(&format!(
        "midi-active\t{}\n",
        config.midi_active.as_deref().unwrap_or("-")
    ));
    validate_devices(&config.midi_devices, config.midi_active.as_ref())?;
    validate_xbox_names(&config.xbox_names)?;
    contents.push_str(&format!(
        "xbox-programs\t{}\n",
        config
            .xbox_names
            .iter()
            .map(|n| if n.is_empty() { "-" } else { n.as_str() })
            .collect::<Vec<_>>()
            .join("\t")
    ));
    validate_profiles(&config.profiles)?;
    contents.push_str(&format!("profiles\t{}\n", config.profiles.len()));
    for profile in &config.profiles {
        contents.push_str(&format!(
            "profile\t{}\t{}\t{}\n",
            profile.name,
            if profile.apps.is_empty() {
                "-".to_owned()
            } else {
                profile.apps.join(",")
            },
            profile.mappings.len()
        ));
        for mapping in &profile.mappings {
            contents.push_str(&mapping_line(mapping)?);
        }
    }
    contents.push_str(&format!(
        "profile-lock\t{}\n",
        match &config.lock {
            None => "-",
            Some(Lock::Default) => "Default",
            Some(Lock::Profile(name)) => name,
        }
    ));
    validate_favourites(&config.favourites)?;
    contents.push_str(&format!("favourites\t{}\n", config.favourites.len()));
    for key in &config.favourites {
        contents.push_str(&format!("favourite\t{key}\n"));
    }
    validate_sequences(&config.sequences)?;
    contents.push_str(&format!("sequences\t{}\n", config.sequences.len()));
    for (name, steps) in &config.sequences {
        contents.push_str(&format!(
            "saved-sequence\t{name}\t{}\n",
            crate::actions::Action::PromptSequence(steps.clone()).encode()
        ));
    }
    contents.push_str(&config.look.text()?);
    for mapping in &config.mappings {
        contents.push_str(&mapping_line(mapping)?);
    }
    parse_config(&contents)?;
    Ok(contents)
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
    let config = load_config(path)?;
    save_config(path, &config_before_history(path, from, &config)?)
}

/// Resolve a history restore so callers can check the resulting setup before saving it.
pub fn config_before_history(path: &Path, from: &Path, current: &Config) -> Result<Config> {
    let mut config = current.clone();
    for (entry, _) in history(path) {
        config =
            crate::config::before(&entry, &config).map_err(|e| format!("{e}; nothing restored"))?;
        if entry == from {
            return Ok(config);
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
    .map_err(crate::staged("config save"))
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
        agent.dir = Some(folder.to_string_lossy().into_owned());
        let mut config = Config {
            agents: vec![agent],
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
            error.contains("work uses Codex app-server") && error.contains("Paste and Enter"),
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
        super::serialize_config(&super::load_config(path).unwrap()).unwrap()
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
        let devices = profile_devices(&Config::default(), 0, None);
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
        let older = crate::config::before(&newest, &config).unwrap();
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
        let program = |context: u8| {
            let line = capture.lines().filter(|l| !l.starts_with('#'));
            let payload: crate::feedback::Payload = line
                .clone()
                .nth(context as usize + 1)
                .unwrap()
                .split_whitespace()
                .map(|b| u8::from_str_radix(b, 16).unwrap())
                .collect::<Vec<_>>()
                .try_into()
                .unwrap();
            (context, payload)
        };
        let note = |channel, id| Control::note(channel, id).unwrap();
        let name = |control, context, p: &(u8, _)| control_name(control, None, context, Some(p));
        let cc = |id, direction| Control {
            channel: 1,
            id,
            message: crate::Message::Cc,
            direction,
        };
        // Live cross-checks recorded in archive/tickets/01-physical-control-names.md.
        let (p1, p2, p4) = (program(0), program(1), program(3));
        assert_eq!(name(note(1, 21), 1, &p2), "Bank A Pad 1");
        assert_eq!(name(note(1, 29), 1, &p2), "Bank B Pad 1");
        assert_eq!(name(note(2, 5), 0, &p1), "Bank A Pad 1");
        assert_eq!(name(note(10, 37), 3, &p4), "Bank A Pad 1");
        assert_eq!(name(cc(70, 1), 3, &p4), "Knob 1 increase");
        assert_eq!(name(cc(72, -1), 3, &p4), "Knob 3 decrease");
        // Fallbacks never guess.
        assert_eq!(
            name(note(10, 29), 1, &p2),
            "Note ch10 #29 (not on a pad in Program 2)"
        );
        assert_eq!(
            name(note(1, 21), 0, &p2),
            "Note ch1 #21 (Program 1 unverified)"
        );
        assert_eq!(
            control_name(note(1, 21), None, 1, None),
            "Note ch1 #21 (Program 2 unverified)"
        );
        assert_eq!(
            name(cc(99, 1), 3, &p4),
            "CC ch1 #99 increase (not on a knob in Program 4)"
        );
        let mut twice = p4;
        twice.1[0x24 + 3] = 37;
        assert_eq!(
            name(note(10, 37), 3, &twice),
            "Note ch10 #37 (on several pads in Program 4)"
        );
        // Piano keys and joysticks need no table; joysticks keep their observed side label.
        let piano = control_name(note(1, 60), Some(Input::Piano), 3, None);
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
            let piano = (good["mappings"].as_array().unwrap().iter())
                .find(|m| m["input"] == "piano")
                .unwrap()
                .clone();
            file["mappings"].as_array_mut().unwrap().push(piano);
        };
        for context in [0, 2] {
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
            let (saved, loaded) =
                refused(&format!("idle-{context}"), &good, &bad, &valid, &add_piano);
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
                &format!("mapping-{context}"),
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
        let piano = (read(&root.join("idle-0"))["mappings"]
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
                0,
                Settings {
                    tempo: Some(90),
                    ..Settings::default()
                },
            )
            .unwrap();
        let preset = root.join("preset.json");
        save_config(&preset, &config).unwrap();
        let mut file: Value = serde_json::from_str(&fs::read_to_string(&preset).unwrap()).unwrap();
        file["files"]["mappings.json"]["mappings"]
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
            file["profiles"][0]["mappings"][0]["input"] = "piano".into();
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
        assert_eq!(config.idle_for(0).tempo, Some(1));
        for context in 1..8 {
            assert!(!config.idle_for(context).enabled());
        }
        config
            .set_idle(
                1,
                Settings {
                    octave: Some(-1),
                    tempo: Some(120),
                    arp: Some(false),
                },
            )
            .unwrap();
        let mut pad = Mapping::new(Control::note(1, 21).unwrap(), "Shift", "hold").unwrap();
        pad.context = 1;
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
        isolated.mappings[0].context = 1;
        isolated.idle.tempo = Some(120);
        isolated.idle.arp = Some(true);
        save_config(&path, &isolated).unwrap();
        let saved = load_config(&path).unwrap();
        assert_eq!(saved.idle, isolated.idle);
        assert!(
            saved
                .mappings
                .iter()
                .any(|m| m.context == 1 && m.input == Input::Piano)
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
        custom.context = 1;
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
        second.context = xbox_context(2, 2);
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
        config.mappings.retain(|m| m.context == GAMEPAD_CONTEXT);
        config.xbox_names = Default::default();
        let old = before_v26(&serialize_config(&config).unwrap())
            .replace(DEFAULT_LOOK, "")
            .replace("vibeconsole-mappings-v34", "vibeconsole-mappings-v23")
            .replace("xbox-programs\t-\t-\t-\t-\t-\t-\t-\t-\n", "");
        let loaded = seen(parse_config(&old).unwrap());
        assert_eq!(loaded, config, "a v23 file loads as is");
        assert_eq!(xbox_program(loaded.mappings[0].context), Some((1, 1)));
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
            m.context = xbox_context(program, layer);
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
                .map(|m| (xbox_program(m.context).unwrap(), m.keys.join("+")))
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
                .all(|m| usize::from(xbox_program(m.context).unwrap().1)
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
        orca.dir = Some("/work/app".into());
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
        assert_eq!(context, DEVICE_CONTEXT + 1);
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
        bad.mappings[0].context = DEVICE_CONTEXT + 2;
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
        let set = overlay(&loaded.mappings, profile, 0);
        assert_eq!(set.len(), 2);
        assert_eq!(
            set.iter().find(|m| m.control == pad1).unwrap().keys,
            ["Ctrl", "T"]
        );
        assert_eq!(set.iter().find(|m| m.control == pad2).unwrap().keys, ["F2"]);
        assert_eq!(overlay(&loaded.mappings, None, 0), loaded.mappings);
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
        use evdev::KeyCode;
        let pad = Control::from_note(10, 36).unwrap();
        let default = vec![Mapping::new(pad, "F1", "hold").unwrap()];
        let profile = Profile {
            name: "Firefox".into(),
            apps: vec!["firefox.desktop".into()],
            mappings: vec![Mapping::new(pad, "F2", "hold").unwrap()],
        };
        let mut keyboard = crate::keyboard::Keyboard::new(&overlay(&default, None, 0)).unwrap();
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
                &overlay(&default, Some(&profile), 0),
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
                (KeyCode::KEY_F1, true),
                (KeyCode::KEY_F1, false),
                (KeyCode::KEY_F2, true),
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
        let devices = profile_devices(&config, 0, None);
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
    /// v7.7 ticket 175: the one-shot command is the binary, its fixed arguments (and
    /// Ollama's model), then the request as one argument; cycling skips agents that aren't
    /// installed or have no checked one-shot command (Oh My Pi).
    #[test]
    fn default_agent_one_shot_and_cycling() {
        let mut look = Look::default();
        let request = "a; rm -rf ~ \"quoted\"";
        assert_eq!(one_shot(&look, request).unwrap(), ["claude", "-p", request]);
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
        let devices = profile_devices(&with_pads, 0, None);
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
        let devices = profile_devices(&Config::default(), 0, None);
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
        let stick = |id: u8, context: u8| {
            let mut m = Mapping::new(Control::button(id), "PageDown", "hold").unwrap();
            m.context = context;
            m
        };
        let right_down = crate::gamepad::STICK_BASE + 5;
        let mut sticks = Profile {
            name: "AI".into(),
            apps: Vec::new(),
            mappings: vec![
                stick(right_down, GAMEPAD_CONTEXT),
                stick(right_down, xbox_context(2, 1)),
                stick(right_down, xbox_context(5, 2)),
            ],
        };
        check_profile_controls(&mut sticks, &devices).unwrap();
        assert_eq!(sticks.mappings[1].label, "Xbox Right stick down");
        let mut layer_key = Profile {
            mappings: vec![stick(4, xbox_context(2, 1))],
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
                Box::new(move |c| c.agents[0].dir = Some(word.into())),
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
        assert_eq!(config.agents[0].dir, None);
        assert!(config.env.is_empty() && config.vars.is_empty());
        let dir = std::env::temp_dir().join(format!("vibeconsole-settings-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("work")).unwrap();
        let path = dir.join("mappings.tsv");
        let work = dir.join("work").to_str().unwrap().to_owned();
        config.vars.push(("WORK".into(), work.clone()));
        config.env.push(("ANTHROPIC_MODEL".into(), "opus".into()));
        config.agent_dir = Some("${WORK}".into());
        config.agents[0].dir = Some(format!("{work}/../work"));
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
        plain.dir = None;
        assert_eq!(config.agent_directory(&plain).unwrap(), Some(work.clone()));
        // Invalid input is rejected before save; the file keeps its bytes.
        let before = config_bytes(&path);
        for bad in [
            |c: &mut Config| c.vars.push(("9BAD".into(), "x".into())),
            |c: &mut Config| c.env.push(("OK".into(), "two\nlines".into())),
            |c: &mut Config| c.vars.push(("WORK".into(), "dup".into())),
            |c: &mut Config| c.agent_dir = Some("relative/dir".into()),
            |c: &mut Config| c.agent_dir = Some(String::new()),
            |c: &mut Config| c.agents[0].dir = Some("${MISSING_VARIABLE_X}".into()),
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
                assert!(mappings.iter().all(|m| m.context == xbox_context(3, 1)));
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
        let error = super::serialize_config(&config).unwrap_err().to_string();
        assert!(
            error.contains("Hold to talk can't be a double-tap"),
            "{error}"
        );
        let mut shift = super::Mapping::new(a, "Shift", "tap").unwrap();
        shift.control = with_press(a, Press::Double);
        config.mappings = vec![talk(a), shift];
        let error = super::serialize_config(&config).unwrap_err().to_string();
        assert!(error.contains("holds its keys while pressed"), "{error}");
    }
}

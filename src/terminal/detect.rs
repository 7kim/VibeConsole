//! Detect: every control live, firing nothing; v9 ticket 18: the last press as Configure would save
//! it, what it does in a run, and what competes with it.

use super::*;
use crate::gamepad::{Press, combo_buttons, is_layer_key, press_of, takes_presses, with_press};
use mappings::Config;

/// What Detect shows of the last press and the last movement.
#[derive(Default)]
pub(super) struct Shown {
    /// The layer button held first, as in a run.
    holder: Option<Control>,
    press: Option<Pressed>,
    moved: Option<Moved>,
}
struct Pressed {
    control: Control,
    since: Instant,
    /// When it was let go.
    until: Option<Instant>,
    /// The second press of a double-tap.
    double: bool,
    layer: u8,
    holder: Option<Control>,
    velocity: Option<u8>,
}
struct Moved {
    control: Control,
    from: Option<u16>,
    to: u16,
}

impl Terminal {
    pub(super) fn refresh_detect_xbox(&mut self) {
        if self.gamepad.is_none() {
            self.detect_xbox = None;
            return;
        }
        // The in-process save count cannot see config edits and replacements by another process.
        // Identity and change time miss an in-place rewrite in the same timestamp tick; size
        // misses a same-length edit. The bytes themselves are what Detect last read.
        let stamp = |path: &Path| {
            path.metadata()
                .and_then(|file| {
                    use std::hash::{Hash, Hasher};
                    use vibeconsole_core::system::files;
                    let bytes = std::fs::read(path)?;
                    let mut hasher = std::collections::hash_map::DefaultHasher::new();
                    bytes.hash(&mut hasher);
                    Ok((
                        files::identity(&file),
                        files::changed(&file),
                        file.len(),
                        hasher.finish(),
                    ))
                })
                .map_err(|error| error.kind())
        };
        let dir = self.path.parent().unwrap_or(Path::new(""));
        let files = vibeconsole_core::config::FILES.map(|name| stamp(&dir.join(name)));
        let legacy = stamp(&self.path);
        if self.detect_xbox.as_ref().is_some_and(|xbox| {
            xbox.files == files
                && xbox.legacy == legacy
                && xbox.program == self.xbox_program
                && xbox.layer == self.layer
                && xbox.profile == self.profile
        }) {
            return;
        }

        let mut xbox = DetectXbox {
            files,
            legacy,
            program: self.xbox_program,
            layer: self.layer,
            profile: self.profile.clone(),
            program_name: String::new(),
            guide_mapped: None,
            lock: None,
        };
        if let Ok(config) = mappings::load_config(&self.path) {
            xbox.program_name = mappings::xbox_program_name(&config, self.xbox_program);
            xbox.guide_mapped =
                Some(self.xbox_layout_in(&config).iter().any(|m| {
                    m.control.direction == 2 && crate::gamepad::is_guide_press(m.control)
                }));
            xbox.lock = config.lock.map(|lock| match lock {
                mappings::Lock::Default => "Default".into(),
                mappings::Lock::Profile(name) => name,
            });
        }
        self.detect_xbox = Some(xbox);
    }

    pub(super) fn detect(&mut self) -> Result<()> {
        self.suspend(ModeCause::Opened(Page::Detect))?;
        if self.input.is_none() && !self.scripted() {
            match self.open_input() {
                Ok(input) => {
                    self.input = Some(input);
                    self.reset_input_lights();
                }
                // v7 ticket 44: an Xbox controller alone is enough to detect.
                Err(_) if self.gamepad.is_some() => {}
                Err(error) => return Err(error),
            }
        }
        // v7.8 ticket 26: the speed rows live only on this page; leaving (or an error) ends
        // any test, so nothing is measured while Run sends keys.
        self.speed = Some(self.speed_devices());
        self.detected_press = Shown::default();
        if let Some(pad) = &mut self.gamepad {
            pad.button_reported_at.clear();
        }
        let result = self.detect_loop();
        self.detect_xbox = None;
        self.speed = None;
        self.because(ModeCause::Closed(Page::Detect));
        if let Some(pad) = &mut self.gamepad {
            pad.reports = None;
        }
        result
    }
    pub(super) fn detect_loop(&mut self) -> Result<()> {
        loop {
            self.tick()?;
            self.speed_tick();
            self.refresh_detect_xbox();
            let live = self.input.is_some() || self.gamepad.is_some();
            let view = self.detection_view(self.size(), live);
            self.draw_frame(&view)?;
            if self.input.is_none() && self.gamepad.is_none() && !self.scripted() {
                return Err(stage(Stage::ControllerIo)(&self.error));
            }
            match self.key()? {
                Some(Key::Enter | Key::Escape) => return Ok(()),
                // Only the keyboard's T: controller buttons are what Detect is showing.
                Some(Key::Character(b't' | b'T')) => self.speed_start(),
                Some(Key::Character(b'k' | b'K')) => self.kept_view()?,
                _ => {}
            }
        }
    }
    /// A press or release while Detect is open.
    pub(super) fn detect_event(&mut self, event: &Event) {
        if self.speed.is_none() {
            return;
        }
        let now = self.clock.now();
        let layers = (self.gamepad.as_ref()).map_or_else(Vec::new, |p| p.tuning.layers.clone());
        let combo = Duration::from_millis(self.combo_time().into());
        let (hold_ms, double_ms) = self.detect_times();
        let [hold, double] = [hold_ms, double_ms].map(|ms| Duration::from_millis(ms.into()));
        // A hold that fired isn't the first press of a double-tap.
        let held = (self.detected_press.press.as_ref()).is_some_and(|last| {
            let up = last.until.unwrap_or(now);
            up.duration_since(last.since) >= hold
                && mappings::load_config(&self.path).is_ok_and(|config| {
                    let hold = with_press(crate::gamepad::decides_as(last.control), Press::Hold);
                    self.answer_of(&config, hold, last.layer).is_some()
                })
        });
        let shown = &mut self.detected_press;
        match event {
            Event::Press(control) => {
                let last = shown.press.take();
                let layer = (shown.holder)
                    .and_then(|holder| crate::gamepad::layer_of(holder, &layers))
                    .unwrap_or(1);
                let pair = last.as_ref().and_then(|last| {
                    (last.until.is_none()
                        && now.duration_since(last.since) <= combo
                        && !is_layer_key(last.control, &layers)
                        && !is_layer_key(*control, &layers))
                    .then(|| crate::gamepad::button_combo(last.control, *control))?
                });
                let again = last.as_ref().is_some_and(|last| {
                    let up = last.until.map(|up| now.duration_since(up));
                    !held
                        && last.control == *control
                        && !last.double
                        && up.is_some_and(|up| up < double)
                });
                shown.press = Some(Pressed {
                    control: pair.unwrap_or(*control),
                    since: now,
                    until: None,
                    double: again,
                    layer,
                    holder: shown.holder,
                    velocity: (self.detector.velocity)
                        .filter(|(pressed, _)| {
                            *pressed
                                == Control {
                                    direction: 0,
                                    ..*control
                                }
                                && control.message == crate::Message::Note
                        })
                        .map(|(_, velocity)| velocity),
                });
                shown.moved = None;
                shown.holder = crate::gamepad::layer_holder(shown.holder, *control, true, &layers);
            }
            Event::Release(control, _) => {
                shown.holder = crate::gamepad::layer_holder(shown.holder, *control, false, &layers);
                if let Some(press) = &mut shown.press
                    && (press.control == *control
                        || combo_buttons(press.control).is_some_and(|b| b.contains(control)))
                {
                    press.until.get_or_insert(now);
                }
            }
            _ => {}
        }
    }
    /// A knob or the joystick moved while Detect is open; `message` isn't in its values yet.
    pub(super) fn detect_moved(&mut self, message: [u8; 3]) {
        let channel = (message[0] & 15) + 1;
        let (kind, id, from, to) = match message[0] & 0xf0 {
            0xb0 => {
                let from = self.cc_values.get(&(channel, message[1]));
                let (from, to) = (from.map(|v| u16::from(*v)), u16::from(message[2]));
                (crate::Message::Cc, message[1], from, to)
            }
            0xe0 => {
                let to = u16::from(message[1]) | u16::from(message[2]) << 7;
                (crate::Message::Bend, 0, self.bend.map(|(_, v)| v), to)
            }
            _ => return,
        };
        // A mapped pedal is a press, not a movement.
        let pedal = (self.run_mappings.iter()).any(|m| {
            m.input == mappings::Input::Pedal
                && (m.control.message, m.control.channel, m.control.id) == (kind, channel, id)
        });
        if self.speed.is_none() || pedal || from == Some(to) && !self.relative(id) {
            return;
        }
        self.detected_press.press = None;
        self.detected_press.moved = Some(Moved {
            control: Control {
                message: kind,
                channel,
                id,
                direction: 0,
            },
            from,
            to,
        });
    }
    /// Whether knob CC `id` sends steps instead of its position, by the program.
    fn relative(&self, id: u8) -> bool {
        (self.program()).is_some_and(|(_, payload)| {
            (0..8).any(|k| payload[0x55 + 20 * k] == id && payload[0x54 + 20 * k] == 1)
        })
    }
    /// The hold and double-tap times, as a run reads them.
    fn detect_times(&self) -> (u16, u16) {
        match (&self.gamepad, mappings::load_config(&self.path)) {
            (None, Ok(config)) => (config.tuning.hold_ms, config.tuning.double_ms),
            _ => self.gesture_times(),
        }
    }
    /// What `control` does in a run, on Xbox layer `layer`.
    fn answer_of(&self, config: &Config, control: Control, layer: u8) -> Option<Mapping> {
        match control.message {
            crate::Message::Button => (self.controls().xbox_layer_in(config, layer).into_iter())
                .find(|m| m.control == control),
            crate::Message::Key(_) => (config.mappings.iter())
                .find(|m| m.context == mappings::Context::Buttons && m.control == control)
                .cloned(),
            _ if !self.modes.context_verified() => None,
            _ => self
                .run_mappings
                .iter()
                .find(|m| m.control == control)
                .cloned(),
        }
    }
    /// The last press or movement, what it fires, and what competes with it.
    pub(super) fn press_lines(&self) -> Vec<String> {
        if self.detected_press.press.is_none() && self.detected_press.moved.is_none() {
            return Vec::new();
        }
        let Ok(config) = mappings::load_config(&self.path) else {
            return Vec::new(); // the config's own error is on 8 System
        };
        match (&self.detected_press.press, &self.detected_press.moved) {
            (Some(press), _) => self.pressed_lines(&config, press),
            (None, Some(moved)) => self.moved_lines(&config, moved),
            _ => Vec::new(),
        }
    }
    fn pressed_lines(&self, config: &Config, press: &Pressed) -> Vec<String> {
        let (hold_ms, double_ms) = self.detect_times();
        let base = crate::gamepad::decides_as(press.control);
        let held = (press.until.unwrap_or_else(|| self.clock.now())).duration_since(press.since);
        let gesture = match takes_presses(base) {
            true if press.double => Some(Press::Double),
            true if held >= Duration::from_millis(hold_ms.into()) => Some(Press::Hold),
            true => Some(Press::Tap),
            false => None,
        };
        let layers = (self.gamepad.as_ref()).map_or(&[][..], |p| &p.tuning.layers);
        let mut said = Vec::new();
        // How hard: a pad by its velocity, a trigger by its pull so far.
        let mut hard = crate::gamepad::is_hard_trigger(press.control);
        if let Some(velocity) = press.velocity {
            hard = velocity >= self.hard_level;
            let level = self.hard_level;
            said.push(format!(
                "{} (hit {velocity}, hard from {level})",
                hit_kind(velocity, level)
            ));
        } else if let (Some(side), Some(pad)) =
            (crate::gamepad::trigger_side(press.control), &self.gamepad)
        {
            let pull = (pad.analog.trigger_peak[side] * 100.0).round() as u8;
            if let Some(point) = pad.tuning.hard_point {
                hard |= pull >= point;
                let kind = if hard { "hard" } else { "soft" };
                said.push(format!("{kind} (pulled {pull}%, hard from {point}%)"));
            }
        }
        if let Some(holder) = press.holder {
            let name = layer_label(holder.id);
            said.push(format!("layer {} ({name} held)", press.layer));
        } else if base.message == crate::Message::Button {
            said.push("layer 1".into());
        }
        let said_hard = hard && base.message == crate::Message::Note;
        // A pad's hold and double-tap don't depend on how hard it was.
        let saved = match gesture {
            Some(gesture @ (Press::Hold | Press::Double)) => with_press(base, gesture),
            _ if hard => Control {
                direction: 1,
                ..base
            },
            _ => base,
        };
        said.extend(gesture.map(|gesture| {
            match gesture {
                Press::Tap => "tap",
                Press::Hold => "hold",
                Press::Double => "double-tap",
            }
            .to_owned()
        }));
        if let Some(layer) = crate::gamepad::layer_of(base, layers) {
            said.push(format!("holds layer {layer}; its own action is on release"));
        }
        let mut lines = vec![format!("Press: {} · {}", self.name(base), said.join(" · "))];
        let answer = |control| self.answer_of(config, control, press.layer);
        // In a run a gesture with nothing on it is the press itself, hard or not.
        let hard = Control {
            direction: 1,
            ..base
        };
        let hard = said_hard.then(|| answer(hard)).flatten();
        let fired = answer(saved).or(hard).or_else(|| answer(base));
        let pair = combo_buttons(base).filter(|_| fired.is_none());
        lines.push(match &fired {
            Some(mapping) if mapping.risky && held < self.risky_from(mapping, hold_ms) => {
                let when = "only after a one-second hold";
                format!("Fires: {when}: {}", self.answered(config, mapping))
            }
            None if pair.is_some() => {
                let each = pair.into_iter().flatten().map(|button| {
                    let does = answer(button).map(|m| self.answered(config, &m));
                    let does = does.unwrap_or_else(|| "nothing".into());
                    format!("{}: {does}", self.name(button))
                });
                let each = each.collect::<Vec<_>>().join(" · ");
                format!("Fires: each its own, nothing is on the two together: {each}")
            }
            Some(mapping) => {
                let other = match mapping.control == saved {
                    true => String::new(),
                    false => format!(" ({} has nothing of its own)", self.name(saved)),
                };
                format!("Fires: {}{other}", self.answered(config, mapping))
            }
            None if base.message == crate::Message::Note && !self.modes.context_verified() => {
                "Fires: nothing until the Akai's program is detected".into()
            }
            None => "Fires: nothing (not mapped here)".into(),
        });
        let mut compete = Vec::new();
        if let Some(mapping) = &fired {
            compete.extend(self.beaten(config, mapping));
        }
        let others = [Press::Tap, Press::Hold, Press::Double]
            .map(|press| with_press(base, press))
            .into_iter()
            .filter(|c| takes_presses(base) && fired.as_ref().is_some_and(|m| m.control != *c))
            .filter_map(answer)
            .map(|m| {
                let gesture = match press_of(m.control) {
                    Some(Press::Hold) => format!("its hold ({hold_ms} ms)"),
                    Some(Press::Double) => format!("its double-tap ({double_ms} ms)"),
                    _ => "its tap".into(),
                };
                format!("{gesture} does {}", m.action_label())
            })
            .collect::<Vec<_>>();
        if !others.is_empty() {
            compete.push(format!(
                "{}; the press waits to tell them apart",
                others.join(", ")
            ));
        }
        if base.message == crate::Message::Button && combo_buttons(base).is_none() {
            let combos = (self.controls().xbox_layer_in(config, press.layer).iter())
                .filter(|m| combo_buttons(m.control).is_some_and(|b| b.contains(&base)))
                .map(|m| format!("{} does {}", m.control.label(), m.action_label()))
                .collect::<Vec<_>>();
            if !combos.is_empty() {
                compete.push(combos.join(", "));
            }
        }
        if let Some((_, payload)) = self
            .program()
            .filter(|_| base.message == crate::Message::Note)
        {
            let pads = mappings::pad_controls(&payload);
            let same = pads.iter().filter(|pad| **pad == Some(base)).count();
            if same > 1 {
                compete.push(format!(
                    "{same} pads send this note and share one assignment"
                ));
            }
        }
        lines.extend(compete.iter().map(|why| format!("⚠ Also: {why}")));
        lines
    }
    /// How long a risky `mapping` is held before it fires.
    fn risky_from(&self, mapping: &Mapping, hold_ms: u16) -> Duration {
        let decided = match press_of(mapping.control) {
            Some(Press::Hold) => Duration::from_millis(hold_ms.into()),
            _ => Duration::ZERO,
        };
        decided + Duration::from_secs(1)
    }
    fn moved_lines(&self, config: &Config, moved: &Moved) -> Vec<String> {
        let program = self.program();
        let relative =
            moved.control.message == crate::Message::Cc && self.relative(moved.control.id);
        // A relative knob sends its steps: 1–63 clockwise, 65–127 counterclockwise.
        let by = match (relative, moved.from) {
            (true, _) => i32::from(moved.to) - if moved.to > 64 { 128 } else { 0 },
            (false, from) => i32::from(moved.to) - i32::from(from.unwrap_or(moved.to)),
        };
        let on_it = (self.run_mappings.iter())
            .filter(|_| self.modes.context_verified())
            .filter(|m| {
                let own = moved.control;
                (m.control.message, m.control.channel, m.control.id)
                    == (own.message, own.channel, own.id)
            })
            .collect::<Vec<_>>();
        // A joystick's direction is its side of the middle, 0 inside its neutral zone.
        let side = on_it.iter().find_map(|m| match m.input {
            mappings::Input::Joystick {
                center,
                deadzone,
                hysteresis,
                ..
            } => {
                let side = i32::from(moved.to) - i32::from(center);
                Some(side.signum() * i32::from(side.abs() > i32::from(deadzone + hysteresis)))
            }
            _ => None,
        });
        let control = Control {
            direction: side.unwrap_or(by).signum() as i8,
            ..moved.control
        };
        let name = mappings::control_name(control, None, self.context, program.as_ref());
        let mut line = match (relative, moved.from) {
            (true, _) => format!("Moved: {name} · {by:+} · relative"),
            (false, Some(from)) => format!("Moved: {name} · {from} → {} ({by:+})", moved.to),
            (false, None) => format!("Moved: {name} · {} (its first value)", moved.to),
        };
        // A knob's prompt zones and value follow both ways.
        let fires =
            (on_it.iter()).filter(|m| m.control.direction == control.direction || m.action.dial());
        let mut fires = fires.collect::<Vec<_>>();
        if let Some(step) = fires.iter().find_map(|m| match m.input {
            mappings::Input::Knob { step } | mappings::Input::RelativeKnob { step } => Some(step),
            _ => None,
        }) {
            line += &format!(" · fires every {step}");
        }
        let mut lines = vec![line];
        if fires.is_empty() {
            lines.push(match self.modes.context_verified() {
                true if on_it.is_empty() => "Fires: nothing (not mapped here)".into(),
                true if side == Some(0) => "Fires: nothing (inside its neutral zone)".into(),
                true if control.direction == 0 => {
                    "Fires: nothing yet (its first value only says where it is)".into()
                }
                true => "Fires: nothing (only its other direction is mapped)".into(),
                false => "Fires: nothing until the Akai's program is detected".into(),
            });
            return lines;
        }
        let first = fires.remove(0);
        lines.push(format!("Fires: {}", self.answered(config, first)));
        lines.extend(
            self.beaten(config, first)
                .map(|why| format!("⚠ Also: {why}")),
        );
        lines.extend(
            (fires.iter()).map(|m| format!("⚠ Also: {} on the same message", m.action_label())),
        );
        if let Some((_, payload)) = &program
            && mappings::knob_or_joystick(payload, control) == (true, true)
        {
            lines.push("⚠ Also: a knob and the joystick both send this message".into());
        }
        lines
    }
    /// What `mapping` does, and the program or profile it comes from.
    fn answered(&self, config: &Config, mapping: &Mapping) -> String {
        let from = match self.profile_with(config, mapping) {
            Some(profile) => format!("profile {}", profile.name),
            None => mappings::program_label(mapping.context),
        };
        format!("{} · {from}", mapping.action_label())
    }
    /// The profile in use, when `mapping` is its own.
    pub(super) fn profile_with<'a>(
        &self,
        config: &'a Config,
        mapping: &Mapping,
    ) -> Option<&'a mappings::Profile> {
        config.profile(self.profile.as_deref()?).filter(|p| {
            (p.mappings.iter())
                .any(|m| m.context == mapping.context && m.control == mapping.control)
        })
    }
    /// The Default assignment that `mapping`, a profile's, wins over.
    fn beaten(&self, config: &Config, mapping: &Mapping) -> Option<String> {
        let profile = self.profile_with(config, mapping)?;
        let default = mappings::default_on(config, mapping.context, mapping.control)?;
        Some(format!(
            "Default does {}; profile {} wins",
            default.action_label(),
            profile.name
        ))
    }
}

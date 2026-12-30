//! The tab-separated text (v9 ticket 10): profile files, the mapping lines in AI replies, and
//! `mappings.tsv`, which v7.7 replaced with JSON files and is still moved from. Nothing in
//! memory or in the saved JSON goes through it.
use crate::feedback::{Feedback, Settings};
use crate::mappings::*;
use crate::{Control, DEVICE, Result};
use std::collections::HashSet;
use std::fmt;
use std::fs;
use std::path::Path;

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

pub(crate) const CONFIG_VERSION: u32 = 37;

/// One mapping as a config line (Default mappings and profile overrides alike).
pub(crate) fn mapping_line(mapping: &Mapping) -> Result<String> {
    mapping.validate()?;
    let feedback = mapping.feedback;
    let device = device_field(mapping.context);
    let octave = opt_text(feedback.octave);
    Ok(format!(
        "{}\t{}\t{}\t{device}\t{}\t{}\t{}\t{}\t{}\t{}\t{octave}\t{}\t{}\t{}\t{}\t{}\n",
        mapping.context.number(),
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
    let context = Context::try_from(context)?;
    if (context.device()).is_some_and(|d| d >= midi_devices.len()) {
        return Err("mapping for an unlisted MIDI device".into());
    }
    if *device != device_field(context) || (version < 3 && *message != "note") {
        return Err("unsupported device or MIDI message type".into());
    }
    let pad = if version >= 3 {
        let message = match crate::Message::parse(message)? {
            crate::Message::Button if version < 16 => {
                return Err("unsupported MIDI message type".into());
            }
            message => message,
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
        crate::actions::Action::Sequence(steps)
            if version < 22 && steps == orca_needs_me_steps() =>
        {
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
    if version < 24
        && context
            .xbox_program()
            .is_some_and(|(program, _)| program > 1)
    {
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
        mapping.feedback = Feedback {
            octave: match fields[6 + offset] {
                "-" => None,
                value => Some(value.parse()?),
            },
            tempo: optional(fields[7 + offset])?,
            arp: arp(fields[8 + offset])?,
        };
        mapping.validate()?;
    }
    mapping.validate()?;
    Ok(mapping)
}

/// The device column of a mapping line: the Akai's USB id, `midi` or `xbox`.
pub(crate) fn device_field(context: Context) -> &'static str {
    match context {
        Context::Xbox(..) => "xbox",
        Context::Buttons => "button",
        Context::Midi(_) => "midi",
        _ => DEVICE,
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

/// v7 ticket 86: `device-lights` (MPK, Xbox, DualSense switches), then an `xbox-pattern`
/// and a `ps5-pattern` per busy state, in `status::BUSY` order.
#[cfg(any(test, feature = "fakes"))]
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
    let mut agent_folders = Vec::new();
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
            let dir = dir.filter(|dir| **dir != "-").map(|dir| dir.to_string());
            (dir.as_deref().map(crate::mappings::directory_syntax)).transpose()?;
            agent_folders.push(dir);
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
            && (match mapping.context.slot() {
                Some(0) => idle.enabled(),
                slot => {
                    (slot.and_then(|slot| program_idle.get(&slot))).is_some_and(|s| s.enabled())
                }
            } || mappings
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
    let mut config = Config {
        mappings,
        agents,
        idle,
        program_idle,
        start_flow,
        stale_after_minutes: Config::default().stale_after_minutes, // the TSV never held it
        flow_shortcut: Vec::new(),
        app_shortcuts: Default::default(),
        tmux_app: None,
        dictation: Dictation::Flow,
        agent_dir,
        env,
        vars,
        status_lights,
        projects: Vec::new(), // from the folders below
        program_projects: Default::default(),
        prompt_projects: Default::default(),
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
        loaded: Default::default(),
        prompt_categories: Vec::new(),
        sequences,
        step_sequences: Vec::new(), // the TSV never held them
        look,
        sound_combos: Vec::new(), // the TSV never held them
        hard_levels: Vec::new(),  // nor hard-press levels (v7.9 ticket 32)
        passwords: Vec::new(),    // nor saved passwords (v9 ticket 01)
        varlock_dir: None,        // nor varlock's folder (v9 ticket 27)
        tmux_popup: false,
    };
    config.adopt_lights(light_folders);
    config.adopt_agents(agent_folders);
    Ok(config)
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

/// The last tab-separated config, for tests: they compare configs as this one text, and make
/// the old files that `load_tsv` still reads.
#[cfg(any(test, feature = "fakes"))]
pub fn serialize_config(config: &Config) -> Result<String> {
    config.validate()?;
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
    for context in 1..8 {
        let idle = config.idle_for(Context::akai(context));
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
    let patterns = config.light_patterns;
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
    contents.push_str(&format!(
        "light-other\t{}\t{}\nlight-folders\t{}\n",
        if config.light_other_on { "on" } else { "off" },
        config.light_other,
        config.light_folders().len()
    ));
    for (folder, octave) in config.light_folders() {
        contents.push_str(&format!("light-folder\t{folder}\t{octave}\n"));
    }
    contents.push_str(&format!("agents\t{}\n", config.agents.len()));
    for agent in &config.agents {
        contents.push_str(&format!(
            "agent\t{}\t{}\t{}\t{}\t{}\t{}\n",
            agent.name,
            agent.launch,
            agent.window,
            config.agent_folder(agent).unwrap_or("-"),
            agent.octave,
            agent.host.text()
        ));
    }
    // ponytail: the TSV keeps one mouse stick: Program 1's.
    let tuning = config.tuning_in(1);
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
    contents.push_str(&device_lights_text(&config.device_lights));
    contents.push_str(&format!("midi-devices\t{}\n", config.midi_devices.len()));
    for name in &config.midi_devices {
        contents.push_str(&format!("midi-device\t{name}\n"));
    }
    contents.push_str(&format!(
        "midi-active\t{}\n",
        config.midi_active.as_deref().unwrap_or("-")
    ));
    contents.push_str(&format!(
        "xbox-programs\t{}\n",
        config
            .xbox_names
            .iter()
            .map(|n| if n.is_empty() { "-" } else { n.as_str() })
            .collect::<Vec<_>>()
            .join("\t")
    ));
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
    contents.push_str(&format!("favourites\t{}\n", config.favourites.len()));
    for key in &config.favourites {
        contents.push_str(&format!("favourite\t{key}\n"));
    }
    contents.push_str(&format!("sequences\t{}\n", config.sequences.len()));
    for (name, steps) in &config.sequences {
        contents.push_str(&format!(
            "saved-sequence\t{name}\t{}\n",
            crate::actions::Action::PromptSequence(steps.clone()).encode()
        ));
    }
    contents.push_str(&config.look.text());
    for mapping in &config.mappings {
        contents.push_str(&mapping_line(mapping)?);
    }
    Ok(contents)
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
    #[cfg(any(test, feature = "fakes"))]
    fn text(&self) -> String {
        let agent = self.agent_label();
        let on = |b: bool| if b { "on" } else { "off" };
        let values = [
            self.theme.as_str(),
            on(self.share_usage),
            on(self.seen_moved),
            if self.agent_cards { "gallery" } else { "table" },
            agent.as_str(),
        ];
        Self::KEYS
            .iter()
            .zip(values)
            .map(|(key, value)| format!("{key}\t{value}\n"))
            .collect()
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Every kind of control and action in the full fixtures reads back from its line, and a
    /// profile from its file.
    #[test]
    fn mappings_and_profiles_read_back_from_their_text() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../testdata/config");
        let dir = std::env::temp_dir().join(format!("vibeconsole-exchange-{}", std::process::id()));
        for (devices, mappings) in [
            ("devices-v9-full.json", "mappings-v10-full.json"),
            ("devices-v11-full.json", "mappings-v17-full.json"),
        ] {
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            fs::copy(fixtures.join(devices), dir.join("devices.json")).unwrap();
            fs::copy(fixtures.join(mappings), dir.join("mappings.json")).unwrap();
            let config = load_config(&dir.join("mappings.tsv")).unwrap();
            assert!(!config.mappings.is_empty() && !config.profiles.is_empty());
            let profiled = config.profiles.iter().flat_map(|p| &p.mappings);
            for mapping in config.mappings.iter().chain(profiled) {
                let line = mapping_line(mapping).unwrap();
                let line = line.strip_suffix('\n').unwrap();
                let back = parse_mapping_line(line, CONFIG_VERSION, &config.midi_devices, false);
                // The text has no save time.
                let mapping = Mapping {
                    saved_at_ms: None,
                    ..mapping.clone()
                };
                assert_eq!(back.unwrap(), mapping, "{line}");
            }
            let taken = Config {
                midi_devices: config.midi_devices.clone(),
                tuning: config.tuning.clone(),
                sequences: config.sequences.clone(),
                step_sequences: config.step_sequences.clone(),
                sound_combos: config.sound_combos.clone(),
                ..Config::default()
            };
            for profile in &config.profiles {
                let text = export_profile(profile).unwrap();
                assert_eq!(&import_profile(&text, &taken).unwrap(), profile, "{text}");
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

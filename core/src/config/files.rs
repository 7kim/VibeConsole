//! The five config files as types (v9 ticket 10). Each type is the file as it is written today;
//! serde reads and writes it, and every error names the field. An older file is brought up to
//! today's shape first (`upgrade_…`), so nothing else knows about versions. mappings.json's own
//! grouping is in `groups`.
use super::groups::Groups;
use super::place::{Rows, at};
use super::*;
use crate::actions::Action;
use crate::feedback;
use crate::mappings::{Context, Dictation, Host, Input, Installer, Mapping, MouseStick, StickMode};
use crate::projects::Project;
use crate::status::{self, BUSY, DevicePatterns, Rgb, RgbDevice, RgbSet, Spoken};
use serde::de::{DeserializeOwned, Error as _, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::BTreeMap;

type Object = Map<String, Value>;

/// An error about one field.
pub(super) fn field(name: &str, what: impl std::fmt::Display) -> Box<dyn std::error::Error> {
    format!("field `{name}`: {what}").into()
}
/// Run a check whose error is about this field, or one it names in it ("" for the whole file).
pub(super) fn check<T>(name: &str, result: Result<T>) -> Result<T> {
    result.map_err(|e| Rows::default().named(at(name)(e)))
}
/// Read a typed value; `at` is where it is in the file ("" for the whole file).
pub(super) fn read<T: DeserializeOwned + Serialize>(value: &Value, at: &str) -> Result<T> {
    let read: T = serde_path_to_error::deserialize(value).map_err(|e| {
        let path = e.path().to_string();
        let what = e.into_inner().to_string();
        let named = |kind: &str| {
            let rest = what.strip_prefix(kind)?.strip_prefix(" field `")?;
            rest.split_once('`').map(|(name, _)| name)
        };
        let (name, what) = match (named("missing"), named("unknown")) {
            (Some(name), _) => (Some(name), "missing"),
            (_, Some(name)) => (Some(name), "unknown field"),
            _ => (None, what.as_str()),
        };
        // The root is "."; a missing or unknown field is named, not only what holds it.
        let mut parts = [at, path.as_str()]
            .into_iter()
            .filter(|p| !p.is_empty() && *p != ".")
            .collect::<Vec<_>>();
        parts.extend(name.filter(|n| path != *n && !path.ends_with(&format!(".{n}"))));
        field(&parts.join("."), what)
    })?;
    match list_for_object(value, &serde_json::to_value(&read)?, at) {
        Some(at) => Err(field(&at, "must be an object")),
        None => Ok(read),
    }
}
/// Where `value` has a list and the same thing written back is an object: serde reads a
/// struct from a list of its values too, with no names to check.
fn list_for_object(value: &Value, written: &Value, at: &str) -> Option<String> {
    let place = |key: &str| match at {
        "" => key.to_owned(),
        at => format!("{at}.{key}"),
    };
    match (value, written) {
        (Value::Array(_), Value::Object(_)) => Some(at.to_owned()),
        (Value::Array(list), Value::Array(written)) => (list.iter().zip(written).enumerate())
            .find_map(|(i, (v, w))| list_for_object(v, w, &format!("{at}[{i}]"))),
        (Value::Object(map), Value::Object(written)) => {
            (map.iter()).find_map(|(key, v)| list_for_object(v, written.get(key)?, &place(key)))
        }
        _ => None,
    }
}
/// A file's object and its version, when this build reads that version.
pub(super) fn versioned(value: &Value, newest: u64) -> Result<(&Object, u64)> {
    let map = (value.as_object()).ok_or_else(|| field("", "must be an object"))?;
    match map.get("version").and_then(Value::as_u64) {
        Some(n) if (1..=newest).contains(&n) => Ok((map, n)),
        Some(n) if n > newest => Err(field(
            "version",
            format!("{n} is from a newer VibeConsole (this one reads {newest})"),
        )),
        _ if newest == 1 => Err(field("version", "must be 1")),
        _ => Err(field("version", format!("must be 1 to {newest}"))),
    }
}

// ---- Values saved as their own word.

fn pick<T: Copy>(list: &[(&str, T)], word: &str) -> Result<T> {
    (list.iter().find(|(w, _)| *w == word))
        .map(|(_, value)| *value)
        .ok_or_else(|| {
            let words = list.iter().map(|(w, _)| *w).collect::<Vec<_>>();
            format!("must be one of {}, not {word:?}", words.join(", ")).into()
        })
}
/// Saves each type as the text `$to` gives and reads it back with `$from`.
macro_rules! words {
    ($($t:ty: $to:expr, $from:expr;)*) => {$(
        impl Serialize for $t {
            fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
                let to: fn(&$t) -> String = $to;
                s.serialize_str(&to(self))
            }
        }
        impl<'de> Deserialize<'de> for $t {
            fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
                let from: fn(&str) -> Result<$t> = $from;
                from(&String::deserialize(d)?).map_err(D::Error::custom)
            }
        }
    )*};
}
/// A lock light's pattern: only the on/off ones.
struct KeyLight(status::Light);
/// One of the light bar's colours.
struct BarColour(&'static str);
/// A place in `KEY_LEDS`.
struct KeyLed(usize);
/// A layer button, as a `gamepad::BUTTONS` index.
struct LayerButton(u8);
/// A mapping's arpeggiator: "on" or "off".
#[derive(Clone, Copy)]
struct Arp(bool);
const ARP: [(&str, bool); 2] = [("on", true), ("off", false)];
const MOUSE: [(&str, MouseStick); 3] = [
    ("off", MouseStick::Off),
    ("left", MouseStick::Left),
    ("right", MouseStick::Right),
];

words! {
    status::Tempo: |t| status::tempo_word(*t).into(), |w| pick(&status::TEMPOS, w);
    status::Octave: |o| status::octave_word(*o).into(), |w| pick(&status::OCTAVES, w);
    status::Light: |l| status::word(&status::LIGHTS, *l).into(), |w| pick(&status::LIGHTS, w);
    status::Rumble: |r| status::word(&status::RUMBLES, *r).into(), |w| pick(&status::RUMBLES, w);
    KeyLight: |l| status::word(&status::LIGHTS, l.0).into(),
        |w| pick(&status::KEYBOARD_LIGHTS, w).map(KeyLight);
    BarColour: |c| c.0.into(), |w| pick(&status::COLOURS.map(|c| (c, c)), w).map(BarColour);
    KeyLed: |l| status::KEY_LEDS[l.0].into(), |w| (status::KEY_LEDS.iter().position(|l| *l == w))
        .map(KeyLed)
        .ok_or_else(|| format!("must be one of {}", status::KEY_LEDS.join(", ")).into());
    Rgb: |e| status::rgb_word(*e), status::parse_rgb;
    Spoken: |s| s.as_str().into(), |w| w.parse().map_err(|_| "unknown spoken feedback".into());
    Dictation: |d| d.word().into(), |w| pick(&Dictation::ALL.map(|d| (d.word(), d)), w);
    MouseStick: |m| m.text().into(), |w| pick(&MOUSE, w);
    StickMode: StickMode::text, StickMode::parse;
    mappings::RumbleStrength: |r| r.word().into(), |w| pick(&mappings::RUMBLE_STRENGTHS, w);
    LayerButton: |b| (crate::gamepad::BUTTONS.get(usize::from(b.0)))
            .map_or("LB", |(_, name)| *name)
            .into(),
        |w| (crate::gamepad::BUTTONS.iter().position(|(_, n)| *n == w))
            .and_then(|i| u8::try_from(i).ok())
            .map(LayerButton)
            .ok_or_else(|| "must name an Xbox button, e.g. LB".into());
    Host: |h| h.text().into(), Host::parse;
    Installer: |i| i.word().into(), |w| Installer::parse(w)
        .ok_or_else(|| "must be auto, curl, bunx, npm or pnpm".into());
    Input: Input::to_string, str::parse;
    crate::Message: |m| m.field(), crate::Message::parse;
    mappings::Behavior: mappings::Behavior::to_string, str::parse;
    feedback::Octave: feedback::Octave::to_string, str::parse;
    Arp: |a| if a.0 { "on" } else { "off" }.into(), |w| pick(&ARP, w).map(Arp);
    Action: Action::encode, Action::parse;
}

// ---- Shapes serde doesn't have.

/// A field that may be null but not missing (serde takes a missing `Option` as null).
pub(crate) fn nullable<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> std::result::Result<Option<T>, D::Error> {
    Option::deserialize(d)
}
/// One value per busy state, in `status::BUSY` order, keyed by the state's word.
pub(crate) mod by_state {
    use super::*;
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields, rename_all = "kebab-case")]
    struct States<T> {
        needs_decision: T,
        needs_input: T,
        thinking: T,
        finished: T,
    }
    pub fn serialize<S: Serializer, T: Serialize>(
        values: &[T; 4],
        s: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        s.collect_map(BUSY.iter().map(|b| b.as_str()).zip(values))
    }
    pub fn deserialize<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
        d: D,
    ) -> std::result::Result<[T; 4], D::Error> {
        let s = States::deserialize(d)?;
        Ok([s.needs_decision, s.needs_input, s.thinking, s.finished])
    }
}
/// `(name, number)` pairs as an object, in their own order.
mod levels {
    use super::*;
    pub fn serialize<S: Serializer>(
        list: &[(String, u8)],
        s: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        s.collect_map(list.iter().map(|(name, level)| (name, level)))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> std::result::Result<Vec<(String, u8)>, D::Error> {
        struct Levels;
        impl<'de> Visitor<'de> for Levels {
            type Value = Vec<(String, u8)>;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an object of numbers 1–127")
            }
            fn visit_map<A: MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<Self::Value, A::Error> {
                let mut list = Vec::new();
                while let Some(entry) = map.next_entry()? {
                    list.push(entry);
                }
                Ok(list)
            }
        }
        d.deserialize_map(Levels)
    }
}
/// `Tuning::layers`: the layer buttons by name.
pub(crate) mod layer_buttons {
    use super::*;
    pub fn serialize<S: Serializer>(list: &[u8], s: S) -> std::result::Result<S::Ok, S::Error> {
        s.collect_seq(list.iter().map(|b| LayerButton(*b)))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<Vec<u8>, D::Error> {
        let list = Vec::<LayerButton>::deserialize(d)?;
        Ok(list.into_iter().map(|b| b.0).collect())
    }
}
/// `DevicePatterns::follows`: each device's agent, or "all".
mod follows {
    use super::*;
    const KEYS: [&str; 7] = {
        let mut keys = [""; 7];
        let mut i = 0;
        while i < keys.len() {
            keys[i] = status::FOLLOWERS[i].0;
            i += 1;
        }
        keys
    };
    pub fn serialize<S: Serializer>(
        list: &[Option<String>; 7],
        s: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        s.collect_map(
            KEYS.iter()
                .zip(list.iter().map(|f| f.as_deref().unwrap_or("all"))),
        )
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> std::result::Result<[Option<String>; 7], D::Error> {
        let mut map = std::collections::BTreeMap::<String, String>::deserialize(d)?;
        let mut out: [Option<String>; 7] = Default::default();
        for (slot, key) in out.iter_mut().zip(KEYS) {
            let name = map
                .remove(key)
                .ok_or_else(|| D::Error::missing_field(key))?;
            *slot = (name != "all").then_some(name);
        }
        match map.keys().next() {
            Some(key) => Err(D::Error::unknown_field(key, &KEYS)),
            None => Ok(out),
        }
    }
}

/// A named value: a startup or user variable.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Variable {
    name: String,
    value: String,
}
fn variables(list: &[(String, String)]) -> Vec<Variable> {
    (list.iter().cloned())
        .map(|(name, value)| Variable { name, value })
        .collect()
}
fn pairs(list: Vec<Variable>) -> Vec<(String, String)> {
    list.into_iter().map(|v| (v.name, v.value)).collect()
}

// ---- settings.json: theme, Agents view, notices seen, AI usage sharing, Flow at start,
// environment, spoken feedback, dictation and saved passwords' names.

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Settings {
    version: u64,
    theme: String,
    agents_view: String,
    share_usage: bool,
    seen_7_7: bool,
    seen_xbox_lock: bool,
    start_flow: bool,
    env: Vec<Variable>,
    spoken: Vec<Spoken>,
    flow_shortcut: Vec<String>,
    #[serde(deserialize_with = "nullable")]
    tmux_app: Option<String>,
    dictation: Dictation,
    passwords: Vec<crate::passwords::SavedPassword>,
    stale_after_minutes: u16,
    #[serde(deserialize_with = "nullable")]
    varlock_dir: Option<String>,
    tmux_popup: bool,
    app_shortcuts: BTreeMap<Dictation, Vec<String>>,
}
fn upgrade_settings(map: &mut Object, version: u64) -> Result<()> {
    for (added, key, before) in [
        (2, "spoken", json!([])),
        (3, "flow_shortcut", json!([])),
        (4, "tmux_app", Value::Null),
        (5, "dictation", json!(Dictation::Flow)),
        // v7.9 ticket 315: older files start once more after the update, to show its notice.
        (8, "seen_xbox_lock", json!(false)),
        (9, "passwords", json!([])),
        (10, "stale_after_minutes", json!(30)),
        (11, "varlock_dir", Value::Null),
        (12, "tmux_popup", json!(false)),
        (13, "app_shortcuts", json!({})),
    ] {
        if version < added {
            map.insert(key.into(), before);
        }
    }
    Ok(())
}
impl Settings {
    pub(super) fn of(config: &Config) -> Self {
        let look = &config.look;
        Self {
            version: SETTINGS_VERSION,
            theme: look.theme.clone(),
            agents_view: if look.agent_cards { "gallery" } else { "table" }.into(),
            share_usage: look.share_usage,
            seen_7_7: look.seen_moved,
            seen_xbox_lock: look.seen_xbox_lock,
            start_flow: config.start_flow,
            env: variables(&config.env),
            spoken: look.spoken.clone(),
            flow_shortcut: config.flow_shortcut.clone(),
            tmux_app: config.tmux_app.clone(),
            dictation: config.dictation,
            passwords: config.passwords.clone(),
            stale_after_minutes: config.stale_after_minutes,
            varlock_dir: config.varlock_dir.clone(),
            tmux_popup: config.tmux_popup,
            app_shortcuts: config.app_shortcuts.clone(),
        }
    }
    fn apply(self, config: &mut Config, version: u64) -> Result<()> {
        let env = pairs(self.env);
        check("env", mappings::validate_variables(&env, "startup"))?;
        check(
            "flow_shortcut",
            mappings::talk_shortcut_valid(Dictation::Flow, &self.flow_shortcut),
        )?;
        check(
            "app_shortcuts",
            mappings::app_shortcuts_valid(&self.app_shortcuts),
        )?;
        if (self.tmux_app.as_ref()).is_some_and(|id| !mappings::valid_app_id(id)) {
            return Err(field("tmux_app", "must be an app's desktop ID"));
        }
        // The dictation app choices grew: OpenWhispr with v6, Vocalinux with v7.
        let choices = match version {
            5 => 2,
            6 => 3,
            _ => Dictation::ALL.len(),
        };
        if !Dictation::ALL[..choices].contains(&self.dictation) {
            let what = format!("{} needs a newer settings version", self.dictation.name());
            return Err(field("dictation", what));
        }
        check("passwords", crate::passwords::validate(&self.passwords))?;
        if !mappings::STALE_MINUTES.contains(&self.stale_after_minutes) {
            return Err(field("stale_after_minutes", "must be 1 to 1440"));
        }
        config.stale_after_minutes = self.stale_after_minutes;
        if (self.varlock_dir.as_ref()).is_some_and(|dir| !crate::varlock::valid_folder(dir)) {
            return Err(field("varlock_dir", "must be an absolute path"));
        }
        config.varlock_dir = self.varlock_dir;
        config.tmux_popup = self.tmux_popup;
        let look = &mut config.look;
        // Lenient as in ticket 149: a theme or view this build doesn't know loads as its default
        // and says so, so a file from a newer build still opens.
        let mut unknown = Vec::new();
        look.theme = self.theme;
        if !mappings::THEMES.contains(&look.theme.as_str()) {
            let using = mappings::THEMES[0];
            unknown.push(format!("theme {:?} (using {using})", look.theme));
            look.theme = using.into();
        }
        look.agent_cards = self.agents_view == "gallery";
        if !matches!(self.agents_view.as_str(), "table" | "gallery") {
            unknown.push(format!("agents_view {:?} (using table)", self.agents_view));
        }
        if !unknown.is_empty() {
            look.notice = Some(format!("settings.json: unknown {}", unknown.join(", ")));
        }
        look.share_usage = self.share_usage;
        look.seen_moved = self.seen_7_7;
        look.seen_xbox_lock = self.seen_xbox_lock;
        look.spoken = self.spoken;
        config.app_shortcuts = self.app_shortcuts;
        config.flow_shortcut = self.flow_shortcut;
        // v7.9 ticket 252: one Flow can't use loads as none recorded, with a notice; Hold to talk
        // then says to record it again.
        if let Err(e) = mappings::flow_rules(&config.flow_shortcut) {
            config.flow_shortcut.clear();
            look.add_notice(format!(
                "settings.json: {e}; none recorded (record it again)"
            ));
        }
        config.start_flow = self.start_flow;
        config.tmux_app = self.tmux_app;
        config.dictation = self.dictation;
        config.passwords = self.passwords;
        config.env = env;
        Ok(())
    }
}

// ---- devices.json: MIDI and button devices, sound combos and stick tuning.

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Devices {
    version: u64,
    midi_devices: Vec<String>,
    button_devices: Vec<crate::button_devices::Identity>,
    #[serde(deserialize_with = "nullable")]
    midi_active: Option<String>,
    #[serde(with = "levels")]
    hard_press: Vec<(String, u8)>,
    xbox_startup_program: u64,
    sound_combos: Vec<crate::sound::Combo>,
    tuning: mappings::Tuning,
}
/// What devices.json held of the programs before v15; mappings.json v25 has it.
#[derive(Deserialize, Serialize)]
struct OldPrograms {
    /// Program 1's.
    idle: feedback::Settings,
    /// Programs 2–8's idle settings, by "1" to "7".
    program_idle: std::collections::BTreeMap<String, feedback::Settings>,
    xbox_programs: [String; mappings::XBOX_PROGRAMS as usize],
    xbox_mouse: [MouseStick; mappings::XBOX_PROGRAMS as usize],
}
impl OldPrograms {
    /// Take them out of an older file's object.
    fn take(map: &mut Object) -> Result<Self> {
        let own = ["idle", "program_idle", "xbox_programs", "xbox_mouse"];
        let own = (own.into_iter())
            .filter_map(|key| Some((key.to_owned(), map.shift_remove(key)?)))
            .collect::<Object>();
        read(&own.into(), "")
    }
    fn apply(mut self, config: &mut Config, old: &Rows) -> Result<()> {
        config.idle = check("idle", self.idle.validate())?;
        config.program_idle.clear();
        for context in 1..8u8 {
            let name = format!("program_idle.{context}");
            let settings = (self.program_idle.remove(&context.to_string()))
                .ok_or_else(|| field(&name, "missing"))?;
            check(&name, config.set_idle(Context::akai(context), settings))?;
        }
        if let Some(key) = self.program_idle.keys().next() {
            return Err(field(&format!("program_idle.{key}"), "unknown field"));
        }
        check(
            "xbox_programs",
            mappings::validate_xbox_names(&self.xbox_programs),
        )?;
        mice_fit(config, self.xbox_mouse).map_err(|e| old.named(e))?;
        config.xbox_names = self.xbox_programs;
        config.xbox_mouse = self.xbox_mouse;
        Ok(())
    }
}
/// Each Xbox program's mouse stick fits the tuning.
fn mice_fit(config: &Config, mice: [MouseStick; mappings::XBOX_PROGRAMS as usize]) -> Result<()> {
    for (i, mouse) in mice.into_iter().enumerate() {
        let mut each = config.tuning.clone();
        each.mouse = mouse;
        mappings::validate_tuning_in(each, i)?;
    }
    Ok(())
}
/// What an older devices file calls the fields `upgrade_devices` makes of its own.
fn old_names(version: u64) -> Rows {
    let mut names = Vec::new();
    if version < 7 {
        names.push((
            "tuning.layer_buttons[0]".into(),
            "tuning.layer_button".into(),
        ));
    }
    if version < 6 {
        let every = 0..mappings::XBOX_PROGRAMS;
        names.extend(every.map(|i| (format!("xbox_mouse[{i}]"), "tuning.mouse".into())));
    }
    Rows(names)
}
fn upgrade_devices(map: &mut Object, version: u64) -> Result<()> {
    if version < 12 && map.contains_key("button_devices") {
        return Err(field("button_devices", "requires devices version 12"));
    }
    for (added, key, before) in [
        (5, "sound_combos", json!([])),
        (9, "hard_press", json!({})),
        (12, "button_devices", json!([])),
        (13, "xbox_startup_program", json!(1)),
    ] {
        if version < added {
            map.insert(key.into(), before);
        }
    }
    let tuning = (map.get_mut("tuning")).ok_or_else(|| field("tuning", "missing"))?;
    let tuning = (tuning.as_object_mut()).ok_or_else(|| field("tuning", "must be an object"))?;
    let refused = |key: &str, what: &str| field(&format!("tuning.{key}"), what);
    // An older file holding one of these is refused, as any unknown field.
    for (added, key, before) in [
        (7, "layer_buttons", json!(["LB"])),
        (8, "hold_ms", json!(400)),
        (8, "double_ms", json!(300)),
        (11, "combo_ms", json!(mappings::DEFAULT_COMBO_MS)),
        (14, "rumble_triggers", json!(false)),
    ] {
        if version < added && tuning.insert(key.into(), before).is_some() {
            return Err(refused(key, "unknown field"));
        }
    }
    if version < 3 {
        tuning.insert("rumble_strength".into(), json!("medium"));
        tuning.insert("rumble_ms".into(), json!(300));
    }
    if version < 4 {
        let fire = tuning.get("trigger").and_then(Value::as_u64);
        let fire = fire.and_then(|t| u8::try_from(t).ok());
        let hard = fire.and_then(mappings::Tuning::default_hard_point);
        tuning.insert("hard_point".into(), json!(hard));
    }
    // v7.9 ticket 11: v2–v6 files have one layer button, for layer 2; v1 files LB.
    if version < 7 {
        let button = tuning.shift_remove("layer_button");
        if version > 1 {
            let button = button.ok_or_else(|| refused("layer_button", "missing"))?;
            read::<LayerButton>(&button, "tuning.layer_button")?;
            tuning.insert("layer_buttons".into(), json!([button]));
        }
    }
    if (7..10).contains(&version) && tuning.get("layer_buttons") == Some(&json!([])) {
        return Err(refused("layer_buttons", "needs 1 to 7 layer buttons"));
    }
    // v7.9 ticket 10: v1–v5 files hold one mouse stick, for every Xbox program.
    if version < 6 {
        let mouse = (tuning.shift_remove("mouse")).ok_or_else(|| refused("mouse", "missing"))?;
        read::<MouseStick>(&mouse, "tuning.mouse")?;
        let every = vec![mouse; usize::from(mappings::XBOX_PROGRAMS)];
        map.insert("xbox_mouse".into(), every.into());
    }
    Ok(())
}
impl Devices {
    pub(super) fn of(config: &Config) -> Self {
        Self {
            version: DEVICES_VERSION,
            midi_devices: config.midi_devices.clone(),
            button_devices: config.button_devices.clone(),
            midi_active: config.midi_active.clone(),
            hard_press: config.hard_levels.clone(),
            xbox_startup_program: config.xbox_startup_program.into(),
            sound_combos: config.sound_combos.clone(),
            tuning: config.tuning.clone(),
        }
    }
    fn apply(self, programs: Option<OldPrograms>, config: &mut Config, version: u64) -> Result<()> {
        let old = old_names(version);
        check(
            "button_devices",
            crate::button_devices::validate(&self.button_devices),
        )?;
        check(
            "",
            mappings::validate_devices(&self.midi_devices, self.midi_active.as_ref()),
        )?;
        config.tuning = (self.tuning.validate()).map_err(|e| old.named(at("tuning")(e)))?;
        if let Some(programs) = programs {
            programs.apply(config, &old)?;
        }
        for (i, combo) in self.sound_combos.iter().enumerate() {
            check(&format!("sound_combos[{i}]"), combo.validate())?;
        }
        config.midi_devices = self.midi_devices;
        config.button_devices = self.button_devices;
        config.midi_active = self.midi_active;
        config.hard_levels = self.hard_press;
        config.sound_combos = self.sound_combos;
        config.xbox_startup_program = u8::try_from(self.xbox_startup_program)
            .ok()
            .filter(|p| (1..=mappings::XBOX_PROGRAMS).contains(p))
            .unwrap_or(1);
        Ok(())
    }
}

// ---- mappings.json: what each control does: mappings, profiles and the lock, favourites,
// prompts used once and their categories, saved sequences and user variables.

/// One mapping. An Xbox trigger's hard press sits in its soft press's `hard`, or alone.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Row {
    context: Context,
    label: String,
    input: Input,
    message: crate::Message,
    channel: u8,
    id: u8,
    direction: i8,
    behavior: mappings::Behavior,
    /// The shortcut, joined with `+`.
    #[serde(deserialize_with = "nullable")]
    keys: Option<String>,
    #[serde(deserialize_with = "nullable")]
    octave: Option<feedback::Octave>,
    #[serde(deserialize_with = "nullable")]
    tempo: Option<u16>,
    #[serde(deserialize_with = "nullable")]
    arp: Option<Arp>,
    action: Action,
    risky: bool,
    status: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    saved_at_ms: Option<u64>,
}
impl Row {
    fn of(m: &Mapping) -> Self {
        Self {
            context: m.context,
            label: m.label.clone(),
            input: m.input,
            message: m.control.message,
            channel: m.control.channel,
            id: m.control.id,
            direction: m.control.direction,
            behavior: m.behavior.clone(),
            keys: (!m.keys.is_empty()).then(|| m.keys.join("+")),
            octave: m.feedback.octave,
            tempo: m.feedback.tempo,
            arp: m.feedback.arp.map(Arp),
            action: m.action.clone(),
            risky: m.risky,
            status: m.status,
            saved_at_ms: m.saved_at_ms,
        }
    }
    fn mapping(self, midi_devices: &[String]) -> Result<Mapping> {
        if (self.context.device()).is_some_and(|d| d >= midi_devices.len()) {
            return Err(at("context")("mapping for an unlisted MIDI device"));
        }
        let keys = (self.keys.as_deref())
            .map_or(Ok(Vec::new()), mappings::parse_shortcut)
            .map_err(at("keys"))?;
        let mapping = Mapping {
            control: crate::Control {
                channel: self.channel,
                id: self.id,
                message: self.message,
                direction: self.direction,
            },
            input: self.input,
            context: self.context,
            label: self.label,
            action: self.action,
            keys,
            behavior: self.behavior,
            feedback: feedback::Feedback {
                octave: self.octave,
                tempo: self.tempo,
                arp: self.arp.map(|a| a.0),
            },
            risky: self.risky,
            status: self.status,
            saved_at_ms: self.saved_at_ms,
        };
        mapping.validate()?;
        Ok(mapping)
    }
}
/// What in this mapping an older file can't hold: the version that brought it, its field and
/// its name.
fn newer_than(m: &Mapping, version: u64) -> Option<(u64, &'static str, &'static str)> {
    use crate::{Message, gamepad};
    let control = m.control;
    let press = gamepad::press_of(control).is_some();
    let note = control.message == Message::Note;
    [
        (7, "direction", "a hold or double-tap", press),
        (
            10,
            "direction",
            "a pad or key's hard press",
            note && control == crate::hard_press(control),
        ),
        (
            15,
            "direction",
            "a pad or key's hold or double-tap",
            note && press,
        ),
        (
            16,
            "direction",
            "a two-button combo",
            gamepad::combo_buttons(control).is_some(),
        ),
        (
            17,
            "action",
            "the OpenWhispr Voice Assistant",
            m.action == Action::OpenWhisprAssistant,
        ),
        (
            18,
            "direction",
            "a pedal's hold or double-tap",
            control.message == Message::Cc && press,
        ),
        (
            19,
            "action",
            "Tell an agent",
            matches!(m.action, Action::TellAgent { .. }),
        ),
        (
            20,
            "message",
            "a button-device key",
            matches!(control.message, Message::Key(_)),
        ),
        (
            22,
            "channel",
            "a key on your keyboard",
            m.context == Context::Buttons && control.channel > crate::button_devices::KEYBOARD,
        ),
    ]
    .into_iter()
    .find(|(since, _, _, used)| *used && version < *since)
    .map(|(since, name, what, _)| (since, name, what))
}
pub(super) fn rows(mappings: &[Mapping]) -> Result<Vec<Value>> {
    let mut rows = Vec::new();
    for m in mappings {
        let other = |direction| {
            let control = crate::Control {
                direction,
                ..m.control
            };
            (mappings.iter()).find(|n| n.context == m.context && n.control == control)
        };
        if crate::gamepad::is_hard_trigger(m.control) {
            if other(0).is_none() {
                rows.push(json!({"hard": Row::of(m)}));
            }
            continue;
        }
        let mut row = serde_json::to_value(Row::of(m))?;
        if crate::gamepad::trigger_side(m.control).is_some()
            && let Some(hard) = other(1)
        {
            row["hard"] = serde_json::to_value(Row::of(hard))?;
        }
        rows.push(row);
    }
    Ok(rows)
}
fn mappings_of(list: Vec<FileRow>, midi_devices: &[String], version: u64) -> Result<Vec<Placed>> {
    let one = |value: &Value, at: &str| -> Result<Mapping> {
        if version < 21 && value.get("saved_at_ms").is_some() {
            return Err(field(&format!("{at}.saved_at_ms"), "unknown field"));
        }
        // One line, no tabs: also what a profile file or an AI reply can hold.
        for (key, text) in value.as_object().into_iter().flatten() {
            if text
                .as_str()
                .is_some_and(|t| t.contains(['\t', '\n', '\r']))
            {
                let what = "must be one line without tabs";
                return Err(field(&format!("{at}.{key}"), what));
            }
        }
        let mut row = read::<Row>(value, at)?;
        // v7.9 ticket 79: a file from before v9 loads newly held actions held.
        row.risky |= version < 9 && row.action.must_hold();
        let mapping = check(at, row.mapping(midi_devices))?;
        match newer_than(&mapping, version) {
            Some((since, name, what)) => Err(field(
                &format!("{at}.{name}"),
                format!("{what} needs version {since}"),
            )),
            None => Ok(mapping),
        }
    };
    let mut out = Vec::new();
    for file_row in list {
        let (at, mut row) = (file_row.place, file_row.value);
        let hard = match row.as_object_mut() {
            Some(map) if version >= 3 => map.shift_remove("hard"),
            _ => None,
        };
        let alone = hard.is_some() && row.as_object().is_some_and(Map::is_empty);
        let soft = (!alone).then(|| one(&row, &at)).transpose()?;
        if (soft.as_ref()).is_some_and(|m| crate::gamepad::is_hard_trigger(m.control)) {
            let what = "hard presses belong in the hard field";
            return Err(field(&format!("{at}.direction"), what));
        }
        let hard = hard.map(|h| one(&h, &format!("{at}.hard"))).transpose()?;
        if let Some(hard) = &hard {
            let below = crate::Control {
                direction: 0,
                ..hard.control
            };
            let fits =
                (soft.as_ref()).is_none_or(|m| (m.context, m.control) == (hard.context, below));
            if !crate::gamepad::is_hard_trigger(hard.control) || !fits {
                let what = "needs a hard press on the same Xbox trigger and layer";
                return Err(field(&format!("{at}.hard"), what));
            }
        }
        let hard = hard.map(|m| (format!("{at}.hard"), m));
        for (place, mapping) in soft.map(|m| (at, m)).into_iter().chain(hard) {
            out.push(Placed {
                place,
                context: file_row.context.clone(),
                mapping,
            });
        }
    }
    Ok(out)
}

/// A mapping as the file holds it.
pub(super) struct FileRow {
    pub(super) place: String,
    /// The field that gives it its context.
    pub(super) context: String,
    pub(super) value: Value,
}
/// The mapping a [`FileRow`] is, or its hard press.
struct Placed {
    place: String,
    context: String,
    mapping: Mapping,
}
pub(super) fn in_list(list: Vec<Value>, at: &str) -> impl Iterator<Item = FileRow> {
    (list.into_iter().enumerate()).map(move |(i, value)| {
        let place = format!("{at}[{i}]");
        FileRow {
            context: format!("{place}.context"),
            place,
            value,
        }
    })
}

/// The rest of the file, and the mappings as files before v25 held them: one list, each with
/// its context.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Mappings {
    version: u64,
    vars: Vec<Variable>,
    mappings: Vec<Value>,
    profiles: Vec<Profile>,
    /// The locked profile's name, "Default", or null.
    #[serde(deserialize_with = "nullable")]
    lock: Option<String>,
    favourites: Vec<String>,
    single_use: Vec<String>,
    prompt_categories: Vec<Category>,
    prompt_projects: BTreeMap<String, String>,
    sequences: Vec<PromptSequence>,
    step_sequences: Vec<StepSequence>,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    name: String,
    apps: Vec<String>,
    mappings: Vec<Value>,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Category {
    name: String,
    prompts: Vec<String>,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct PromptSequence {
    name: String,
    sequence: Action,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct StepSequence {
    name: String,
    steps: Action,
}
fn upgrade_mappings(map: &mut Object, version: u64) -> Result<()> {
    for (added, key) in [
        (8, "step_sequences"),
        (14, "single_use"),
        (24, "prompt_categories"),
    ] {
        if version < added {
            map.insert(key.into(), json!([]));
        }
    }
    if version < 26 {
        map.insert("prompt_projects".into(), json!({}));
        for device in ["akai", "xbox"] {
            let programs = (map.get_mut(device))
                .and_then(|d| d.get_mut("programs"))
                .and_then(Value::as_array_mut);
            for program in (programs.into_iter().flatten()).filter_map(Value::as_object_mut) {
                program.insert("project".into(), Value::Null);
            }
        }
    }
    Ok(())
}
impl Mappings {
    pub(super) fn of(config: &Config) -> Result<Self> {
        Ok(Self {
            version: MAPPINGS_VERSION,
            vars: variables(&config.vars),
            mappings: Vec::new(),
            profiles: (config.profiles.iter())
                .map(|p| {
                    Ok(Profile {
                        name: p.name.clone(),
                        apps: p.apps.clone(),
                        mappings: Vec::new(),
                    })
                })
                .collect::<Result<_>>()?,
            lock: config.lock.as_ref().map(|lock| match lock {
                mappings::Lock::Default => "Default".into(),
                mappings::Lock::Profile(name) => name.clone(),
            }),
            favourites: config.favourites.clone(),
            single_use: config.single_use.clone(),
            prompt_categories: (config.prompt_categories.iter().cloned())
                .map(|(name, prompts)| Category { name, prompts })
                .collect(),
            prompt_projects: config.prompt_projects.clone(),
            sequences: (config.sequences.iter().cloned())
                .map(|(name, steps)| PromptSequence {
                    name,
                    sequence: Action::PromptSequence(steps),
                })
                .collect(),
            step_sequences: (config.step_sequences.iter().cloned())
                .map(|(name, steps)| StepSequence {
                    name,
                    steps: Action::Sequence(steps),
                })
                .collect(),
        })
    }
    /// The file as v25 has it: [`Groups`] where the mappings were.
    pub(super) fn grouped(config: &Config) -> Result<Object> {
        let mut groups = Groups::of(config)?;
        let mut overrides = std::mem::take(&mut groups.overrides).into_iter();
        let mut file = Object::new();
        let Value::Object(flat) = serde_json::to_value(Self::of(config)?)? else {
            return Err("mappings.json isn't an object".into());
        };
        for (key, mut value) in flat {
            match key.as_str() {
                "mappings" => {
                    if let Value::Object(groups) = serde_json::to_value(&groups)? {
                        file.extend(groups);
                    }
                    continue;
                }
                "profiles" => {
                    for profile in value.as_array_mut().into_iter().flatten() {
                        let profile = profile.as_object_mut().ok_or("a profile is an object")?;
                        profile.shift_remove("mappings");
                        profile.insert("overrides".into(), json!(overrides.next()));
                    }
                }
                _ => {}
            }
            file.insert(key, value);
        }
        Ok(file)
    }
    fn apply(self, groups: Option<Groups>, config: &mut Config, version: u64) -> Result<Rows> {
        use crate::actions::Step;
        let mut places = Rows::default();
        let (list, mut overrides) = match groups {
            Some(groups) => {
                let taken = groups.apply(config, &mut places)?;
                mice_fit(config, config.xbox_mouse).map_err(|e| places.named(e))?;
                taken
            }
            None => (in_list(self.mappings, "mappings").collect(), Vec::new()),
        };
        overrides.resize_with(self.profiles.len(), Vec::new);
        let mut placed = |at: &str, list: Vec<Placed>| {
            let each = list.into_iter().enumerate();
            each.map(|(i, row)| {
                let from = format!("{at}[{i}]");
                places.0.push((format!("{from}.context"), row.context));
                places.0.push((from, row.place));
                row.mapping
            })
            .collect::<Vec<_>>()
        };
        let vars = pairs(self.vars);
        check("vars", mappings::validate_variables(&vars, "user"))?;
        let devices = &config.midi_devices;
        let mut list = mappings_of(list, devices, version)?;
        list.sort_by_key(|row| (row.mapping.context, row.mapping.control));
        let list = placed("mappings", list);
        let mut profiles = Vec::new();
        for (i, (p, own)) in self.profiles.into_iter().zip(overrides).enumerate() {
            let at = format!("profiles[{i}].mappings");
            let list = in_list(p.mappings, &at).chain(own).collect();
            profiles.push(mappings::Profile {
                name: p.name,
                apps: p.apps,
                mappings: placed(&at, mappings_of(list, devices, version)?),
            });
        }
        (mappings::validate_profiles(&profiles)).map_err(|e| places.named(at("profiles")(e)))?;
        let lock = match self.lock {
            None => None,
            Some(name) if name == "Default" => Some(mappings::Lock::Default),
            Some(name) if profiles.iter().any(|p| p.name == name) => {
                Some(mappings::Lock::Profile(name))
            }
            Some(_) => return Err(field("lock", "the locked profile doesn't exist")),
        };
        check(
            "favourites",
            mappings::validate_favourites(&self.favourites),
        )?;
        let mut sequences = Vec::new();
        for (i, s) in self.sequences.into_iter().enumerate() {
            let Action::PromptSequence(steps) = s.sequence else {
                let name = format!("sequences[{i}].sequence");
                return Err(field(&name, "a saved sequence holds prompt steps"));
            };
            sequences.push((s.name, steps));
        }
        check("sequences", mappings::validate_sequences(&sequences))?;
        let mut step_sequences = Vec::new();
        for (i, s) in self.step_sequences.into_iter().enumerate() {
            let Action::Sequence(steps) = s.steps else {
                let name = format!("step_sequences[{i}].steps");
                return Err(field(&name, "a saved step sequence holds steps"));
            };
            step_sequences.push((s.name, steps));
        }
        // v7.9 ticket 13: v1–v7 files have no saved step sequences, so no steps that use one.
        let uses = |m: &Mapping| match &m.action {
            Action::Sequence(steps) | Action::PressSequence(steps) => steps
                .iter()
                .any(|s| matches!(s, Step::Run(_) | Step::NextPrompt(_))),
            _ => false,
        };
        if version < 8 && (list.iter().chain(profiles.iter().flat_map(|p| &p.mappings))).any(uses) {
            return Err(field(
                "version",
                "run: and next-prompt: steps need version 8",
            ));
        }
        check(
            "single_use",
            mappings::validate_single_use(&self.single_use),
        )?;
        let categories = (self.prompt_categories.into_iter())
            .map(|c| (c.name, c.prompts))
            .collect::<Vec<_>>();
        check(
            "prompt_categories",
            mappings::validate_categories(&categories),
        )?;
        for (prompt, project) in &self.prompt_projects {
            let field = |what| field(&format!("prompt_projects.{prompt}"), what);
            if !mappings::simple_name(prompt) {
                return Err(field("isn't a prompt name"));
            }
            if !mappings::simple_name(project) {
                return Err(field(crate::projects::NAME_RULE));
            }
        }
        config.prompt_projects = self.prompt_projects;
        config.vars = vars;
        config.mappings = list;
        config.profiles = profiles;
        config.lock = lock;
        config.favourites = self.favourites;
        config.single_use = self.single_use;
        config.prompt_categories = categories;
        config.sequences = sequences;
        config.step_sequences = step_sequences;
        Ok(places)
    }
}

// ---- agents.json: the agents, their default folder and the default agent.

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Agents {
    version: u64,
    /// By name, so an agent this build doesn't know still loads (as the default).
    default_agent: String,
    agent_model: String,
    agent_installer: Installer,
    #[serde(deserialize_with = "nullable")]
    agent_dir: Option<String>,
    projects: Vec<Project>,
    agents: Vec<mappings::Agent>,
}
/// Each agent's own folder, as files before v5 had it; the agents then name a project.
fn old_folders(map: &mut Object) -> Result<Vec<Option<String>>> {
    let agents = map.get_mut("agents").and_then(Value::as_array_mut);
    (agents.into_iter().flatten().enumerate())
        .map(|(i, agent)| {
            let Some(agent) = agent.as_object_mut() else {
                return Ok(None); // refused as an agent, by its place
            };
            let at = format!("agents[{i}].dir");
            let dir = agent
                .shift_remove("dir")
                .ok_or_else(|| field(&at, "missing"))?;
            let dir = read::<Option<String>>(&dir, &at)?;
            if let Some(dir) = &dir {
                check(&at, mappings::directory_syntax(dir))?;
            }
            agent.insert("project".into(), Value::Null);
            Ok(dir)
        })
        .collect()
}
fn upgrade_agents(map: &mut Object, version: u64) -> Result<()> {
    if version < 2 {
        map.insert("agent_installer".into(), json!(Installer::Auto));
    }
    if version < 4 {
        let agents = map.get_mut("agents").and_then(Value::as_array_mut);
        for agent in agents
            .into_iter()
            .flatten()
            .filter_map(Value::as_object_mut)
        {
            agent.insert("session".into(), Value::Null);
        }
    }
    if version < 5 {
        map.insert("projects".into(), json!([]));
    }
    Ok(())
}
impl Agents {
    pub(super) fn of(config: &Config) -> Self {
        Self {
            version: AGENTS_VERSION,
            default_agent: config.look.default_agent.name().into(),
            agent_model: config.look.agent_model.clone(),
            agent_installer: config.look.agent_installer,
            agent_dir: config.agent_dir.clone(),
            projects: config.projects.clone(),
            agents: config.agents.clone(),
        }
    }
    /// `folders`: each agent's own, from a file before v5.
    fn apply(self, folders: Vec<Option<String>>, config: &mut Config) -> Result<()> {
        use mappings::AgentKind;
        if let Some(dir) = &self.agent_dir {
            check("agent_dir", mappings::directory_syntax(dir))?;
        }
        check("projects", crate::projects::validate(&self.projects))?;
        check("agents", mappings::validate_agents(&self.agents))?;
        // Lenient as in ticket 149: an agent this build doesn't know loads as the default and
        // says so; a model belongs to Ollama only.
        let (agent, model) = (self.default_agent, self.agent_model);
        let known = AgentKind::parse(&agent);
        if known.is_some_and(|k| k != AgentKind::Ollama) && !model.is_empty() {
            return Err(field(
                "agent_model",
                "only Ollama has a model; leave it \"\"",
            ));
        }
        let look = &mut config.look;
        look.agent_installer = self.agent_installer;
        let valid = known.filter(|k| *k != AgentKind::Ollama || mappings::valid_model(&model));
        look.default_agent = valid.unwrap_or_default();
        look.agent_model = String::new();
        if valid.is_some() {
            look.agent_model = model;
        } else {
            look.add_notice(format!(
                "agents.json: unknown default_agent {agent:?} with model {model:?} (using {})",
                AgentKind::default()
            ));
        }
        config.agent_dir = self.agent_dir;
        config.agents = self.agents;
        // What `config` has so far came from a lights.json before v6: its folders join.
        let lit = std::mem::replace(&mut config.projects, self.projects);
        config.adopt_lights(
            (lit.into_iter())
                .filter_map(|p| Some((p.folder, p.light?)))
                .collect(),
        );
        config.adopt_agents(folders);
        Ok(())
    }
}

// ---- lights.json: the status lights switch, the MPK's tempos and patterns, light folders and
// other, the Xbox, DualSense and keyboard LED patterns, and the RGB devices.

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LightsFile {
    version: u64,
    status_lights: bool,
    other: Other,
    mpk: Mpk,
    xbox: Pad<XboxState>,
    ps5: Pad<Ps5State>,
    keyboard_leds: KeyLeds,
    rgb_shared: RgbSet,
    rgb_in_step: bool,
    rgb_step_period: u16,
    held_keys: bool,
    keyboard_rgb: KeyboardRgb,
    speakers_rgb: RgbDevice,
    mousepad_rgb: RgbDevice,
    mouse_rgb: RgbDevice,
    #[serde(with = "follows")]
    follows: [Option<String>; 7],
}
/// A light folder, as files before v6 had them: a project's now.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Folder {
    folder: String,
    octave: i8,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Other {
    on: bool,
    octave: i8,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Tempos {
    slow: u16,
    fast: u16,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct MpkState {
    tempo: status::Tempo,
    octave: status::Octave,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Mpk {
    on: bool,
    tempos: Tempos,
    #[serde(with = "by_state")]
    states: [MpkState; 4],
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct XboxState {
    light: status::Light,
    rumble: status::Rumble,
    brightness: u8,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Ps5State {
    colour: BarColour,
    light: status::Light,
    rumble: status::Rumble,
}
#[derive(Deserialize, Serialize)]
#[serde(
    deny_unknown_fields,
    bound(serialize = "T: Serialize", deserialize = "T: Deserialize<'de>")
)]
struct Pad<T> {
    on: bool,
    #[serde(with = "by_state")]
    states: [T; 4],
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct KeyLeds {
    on: bool,
    leds: Vec<KeyLed>,
    #[serde(with = "by_state")]
    states: [KeyLight; 4],
}
/// The keyboard is the one RGB device with a brightness, per state.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct KeyboardRgb {
    on: bool,
    #[serde(deserialize_with = "nullable")]
    own: Option<RgbSet>,
    #[serde(with = "by_state")]
    brightness: [u8; 4],
}
fn upgrade_lights(map: &mut Object, version: u64) -> Result<()> {
    // v7.7 ticket 209: version 1 held one keyboard brightness for all four states.
    if version < 2
        && let Some(brightness) = (map.get_mut("keyboard_rgb"))
            .and_then(Value::as_object_mut)
            .and_then(|k| k.get_mut("brightness"))
    {
        *brightness = (BUSY.iter())
            .map(|s| (s.to_string(), brightness.clone()))
            .collect::<Map<_, _>>()
            .into();
    }
    let everyone = (status::FOLLOWERS.iter())
        .map(|(key, _)| (key.to_string(), json!("all")))
        .collect::<Map<_, _>>();
    for (added, key, before) in [
        (3, "rgb_in_step", json!(true)),
        (4, "rgb_step_period", json!(status::STEP_PERIOD_MS)),
        (5, "follows", everyone.into()),
        (7, "held_keys", json!(true)),
    ] {
        if version < added {
            map.insert(key.into(), before);
        }
    }
    Ok(())
}
impl LightsFile {
    pub(super) fn of(config: &Config) -> Self {
        let d = &config.device_lights;
        let p = &config.light_patterns;
        Self {
            version: LIGHTS_VERSION,
            status_lights: config.status_lights,
            other: Other {
                on: config.light_other_on,
                octave: config.light_other,
            },
            mpk: Mpk {
                on: d.on[0],
                tempos: Tempos {
                    slow: p.slow,
                    fast: p.fast,
                },
                states: p.states.map(|(tempo, octave)| MpkState { tempo, octave }),
            },
            xbox: Pad {
                on: d.on[1],
                states: std::array::from_fn(|i| XboxState {
                    light: d.xbox[i].0,
                    rumble: d.xbox[i].1,
                    brightness: d.xbox_brightness[i],
                }),
            },
            ps5: Pad {
                on: d.on[2],
                states: d.ps5.map(|(colour, light, rumble)| Ps5State {
                    colour: BarColour(colour),
                    light,
                    rumble,
                }),
            },
            keyboard_leds: KeyLeds {
                on: d.keyboard_on,
                leds: (d.keyboard_leds.iter().enumerate())
                    .filter(|(_, on)| **on)
                    .map(|(i, _)| KeyLed(i))
                    .collect(),
                states: d.keyboard.map(KeyLight),
            },
            rgb_shared: d.rgb_shared,
            rgb_in_step: d.rgb_in_step,
            rgb_step_period: d.rgb_step_period,
            held_keys: d.held_keys,
            keyboard_rgb: KeyboardRgb {
                on: d.rgb_devices[0].on,
                own: d.rgb_devices[0].own,
                brightness: d.rgb_brightness,
            },
            speakers_rgb: d.rgb_devices[1],
            mousepad_rgb: d.rgb_devices[2],
            mouse_rgb: d.rgb_devices[3],
            follows: d.follows.clone(),
        }
    }
    fn lights(self, folders: Option<Vec<(String, i8)>>) -> Result<Lights> {
        check("other.octave", status::valid_octave(self.other.octave))?;
        let patterns = status::Patterns {
            slow: self.mpk.tempos.slow,
            fast: self.mpk.tempos.fast,
            states: self.mpk.states.map(|s| (s.tempo, s.octave)),
        };
        let patterns = check("mpk.tempos", patterns.validate())?;
        if !(1000..=20000).contains(&self.rgb_step_period) {
            return Err(field("rgb_step_period", "must be 1000 to 20000 (ms)"));
        }
        let mut keyboard_leds = [false; 4];
        for led in self.keyboard_leds.leds {
            keyboard_leds[led.0] = true;
        }
        let keyboard = RgbDevice {
            on: self.keyboard_rgb.on,
            own: self.keyboard_rgb.own,
        };
        let devices = DevicePatterns {
            on: [self.mpk.on, self.xbox.on, self.ps5.on],
            xbox_brightness: self.xbox.states.each_ref().map(|s| s.brightness),
            xbox: self.xbox.states.map(|s| (s.light, s.rumble)),
            ps5: self.ps5.states.map(|s| (s.colour.0, s.light, s.rumble)),
            keyboard_on: self.keyboard_leds.on,
            keyboard: self.keyboard_leds.states.map(|l| l.0),
            keyboard_leds,
            rgb_shared: self.rgb_shared,
            rgb_devices: [
                keyboard,
                self.speakers_rgb,
                self.mousepad_rgb,
                self.mouse_rgb,
            ],
            rgb_brightness: self.keyboard_rgb.brightness,
            rgb_in_step: self.rgb_in_step,
            rgb_step_period: self.rgb_step_period,
            held_keys: self.held_keys,
            follows: self.follows,
        };
        check("", devices.validate())?;
        Ok(Lights {
            status_lights: self.status_lights,
            patterns,
            folders,
            other: self.other.octave,
            other_on: self.other.on,
            devices,
        })
    }
}

/// A file's object as today's version has it, read as its type, with the version it was.
fn current<T: DeserializeOwned + Serialize>(
    value: &Value,
    newest: u64,
    upgrade: fn(&mut Object, u64) -> Result<()>,
) -> Result<(T, u64)> {
    let (map, version) = upgraded(value, newest, upgrade)?;
    Ok((read(&map.into_owned().into(), "")?, version))
}
fn upgraded(
    value: &Value,
    newest: u64,
    upgrade: fn(&mut Object, u64) -> Result<()>,
) -> Result<(std::borrow::Cow<'_, Object>, u64)> {
    let (map, version) = versioned(value, newest)?;
    let mut map = std::borrow::Cow::Borrowed(map);
    if version < newest {
        upgrade(map.to_mut(), version)?;
    }
    Ok((map, version))
}
pub(super) fn lights(value: &Value) -> Result<Lights> {
    let (map, version) = upgraded(value, LIGHTS_VERSION, upgrade_lights)?;
    let mut map = map.into_owned();
    let mut folders = None;
    if version < 6 {
        let old = (map.shift_remove("folders")).ok_or_else(|| field("folders", "missing"))?;
        let own: Vec<_> = (read::<Vec<Folder>>(&old, "folders")?.into_iter())
            .map(|f| (f.folder, f.octave))
            .collect();
        check("folders", mappings::validate_light_folders(&own))?;
        folders = Some(own);
    }
    read::<LightsFile>(&map.into(), "")?.lights(folders)
}
/// Apply one file's object onto `config`; where the file has its mappings, for
/// `Config::validate`'s errors.
pub(super) fn apply(file: &str, value: &Value, config: &mut Config) -> Result<Rows> {
    let applied = match file {
        "settings.json" => {
            let (settings, version) = current(value, SETTINGS_VERSION, upgrade_settings)?;
            Settings::apply(settings, config, version)
        }
        "devices.json" => {
            let (map, version) = upgraded(value, DEVICES_VERSION, upgrade_devices)?;
            let mut map = map.into_owned();
            let programs = (version < 15).then(|| OldPrograms::take(&mut map));
            let programs = programs.transpose()?;
            Devices::apply(read(&map.into(), "")?, programs, config, version)
        }
        "mappings.json" => {
            let (map, version) = upgraded(value, MAPPINGS_VERSION, upgrade_mappings)?;
            let mut map = map.into_owned();
            let groups = (version >= 25)
                .then(|| Groups::take(&mut map))
                .transpose()?;
            return Mappings::apply(read(&map.into(), "")?, groups, config, version);
        }
        "agents.json" => {
            let (map, version) = upgraded(value, AGENTS_VERSION, upgrade_agents)?;
            let mut map = map.into_owned();
            let folders = (version < 5).then(|| old_folders(&mut map)).transpose()?;
            Agents::apply(read(&map.into(), "")?, folders.unwrap_or_default(), config)
        }
        "lights.json" => {
            let lights = lights(value)?;
            config.status_lights = lights.status_lights;
            config.light_patterns = lights.patterns;
            // A file before v6 holds the light folders; a newer one says nothing of projects.
            if let Some(folders) = lights.folders {
                config.projects.iter_mut().for_each(|p| p.light = None);
                config.adopt_lights(folders);
            }
            config.light_other = lights.other;
            config.light_other_on = lights.other_on;
            config.device_lights = lights.devices;
            Ok(())
        }
        _ => Err(format!("unknown config file {file}").into()),
    };
    applied.map(|()| Rows::default())
}

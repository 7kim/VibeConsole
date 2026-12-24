//! mappings.json's own shape since v25 (v9 ticket 11): each mapping under what it belongs to.
//! Reading gives the rows as older files listed them, each with its context and its place.
use super::files::{FileRow, check, field, in_list, nullable, read, rows};
use super::place::{Rows, at};
use super::*;
use crate::context::{Context, LayerNo, LegacyNo};
use crate::feedback;
use crate::mappings::MouseStick;
use crate::projects::Device;
use serde::{Deserialize, Serialize};

type Object = Map<String, Value>;

/// How the file holds the mappings since v25: under what they belong to, so a
/// row has no `context` of its own. Program and layer numbers are the ones the menus show.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Groups {
    akai: Programs<AkaiProgram>,
    midi: Vec<MidiDevice>,
    xbox: Programs<XboxProgram>,
    /// Every button device's keys (`Context::Buttons`).
    buttons: Vec<Value>,
    /// The answer layer (`Context::Answer`).
    answer: Vec<Value>,
    /// Contexts from before programs were verified.
    legacy: Vec<Legacy>,
    #[serde(skip)]
    pub(super) overrides: Vec<Vec<Override>>,
}
const GROUPS: [&str; 6] = ["akai", "midi", "xbox", "buttons", "answer", "legacy"];
#[derive(Deserialize, Serialize)]
#[serde(
    deny_unknown_fields,
    bound(serialize = "T: Serialize", deserialize = "T: Deserialize<'de>")
)]
struct Programs<T> {
    programs: [T; mappings::XBOX_PROGRAMS as usize],
}
/// The Akai keeps its programs' names, so the file has none.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct AkaiProgram {
    slot: u8,
    #[serde(deserialize_with = "nullable")]
    project: Option<String>,
    idle: feedback::Settings,
    mappings: Vec<Value>,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct XboxProgram {
    slot: u8,
    name: String,
    #[serde(deserialize_with = "nullable")]
    project: Option<String>,
    mouse: MouseStick,
    layers: Vec<Layer>,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Layer {
    layer: u8,
    mappings: Vec<Value>,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct MidiDevice {
    device: String,
    mappings: Vec<Value>,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Legacy {
    context: u8,
    mappings: Vec<Value>,
}
/// A profile's mapping, with its context as [`context_word`] has it.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Override {
    context: String,
    mapping: Value,
}
/// `akai:3`, `xbox:2:1` (program, layer), `midi:1`, `buttons`, `answer` or `legacy:9`.
fn context_word(context: Context) -> String {
    match context {
        Context::Akai(slot) => format!("akai:{}", slot.get() + 1),
        Context::Xbox(slot, layer) => format!("xbox:{}:{}", slot.get() + 1, layer.get()),
        Context::Midi(device) => format!("midi:{}", device.get() + 1),
        Context::Buttons => "buttons".into(),
        Context::Answer => "answer".into(),
        Context::Legacy(n) => format!("legacy:{}", n.get()),
    }
}
fn parse_context(word: &str) -> Result<Context> {
    (0..=u8::MAX)
        .filter_map(|n| Context::try_from(n).ok())
        .find(|context| context_word(*context) == word)
        .ok_or_else(|| {
            "must be akai:1 to 8, xbox:<program>:<layer>, midi:1 to 16, answer or legacy:8 to 16"
                .into()
        })
}
/// A row with `context` put in, as files before v25 had it: one of its own is unknown now.
fn in_context(context: Context, held_by: String, mut row: FileRow) -> Result<FileRow> {
    let at = &row.place;
    let alone = |map: &Object| map.len() == 1 && map.contains_key("hard");
    let put = |row: &mut Value, at: &str| match row.as_object_mut() {
        Some(map) if map.contains_key("context") => {
            Err(field(&format!("{at}.context"), "unknown field"))
        }
        Some(map) => {
            map.insert("context".into(), json!(context));
            Ok(())
        }
        None => Ok(()), // refused as a row, by its place
    };
    if let Some(hard) = row.value.get_mut("hard") {
        put(hard, &format!("{at}.hard"))?;
    }
    if !row.value.as_object().is_some_and(alone) {
        put(&mut row.value, at)?;
    }
    row.context = held_by;
    Ok(row)
}
/// A row of `rows` as v25 holds it, and its context.
fn out_of_context(mut row: Value) -> Result<(Context, Value)> {
    let hard = row.get_mut("hard").and_then(Value::as_object_mut);
    let hard = hard.and_then(|m| m.shift_remove("context"));
    let own = row.as_object_mut().and_then(|m| m.shift_remove("context"));
    let context = own.or(hard).ok_or("a mapping without its context")?;
    Ok((serde_json::from_value(context)?, row))
}
impl Groups {
    pub(super) fn of(config: &Config) -> Result<Self> {
        let mut by_context = std::collections::BTreeMap::<Context, Vec<Value>>::new();
        for row in rows(&config.mappings)? {
            let (context, row) = out_of_context(row)?;
            by_context.entry(context).or_default().push(row);
        }
        let mut take = |context| by_context.remove(&context).unwrap_or_default();
        let akai = std::array::from_fn(|i| {
            let context = Context::akai(i as u8);
            AkaiProgram {
                slot: i as u8 + 1,
                project: config.program_projects[Device::Akai as usize][i].clone(),
                idle: config.idle_for(context),
                mappings: take(context),
            }
        });
        let xbox = std::array::from_fn(|i| XboxProgram {
            slot: i as u8 + 1,
            name: config.xbox_names[i].clone(),
            project: config.program_projects[Device::Xbox as usize][i].clone(),
            mouse: config.xbox_mouse[i],
            layers: (LayerNo::ALL)
                .map(|layer| Layer {
                    layer,
                    mappings: take(Context::xbox(i as u8 + 1, layer)),
                })
                .filter(|l| !l.mappings.is_empty())
                .collect(),
        });
        let midi = (config.midi_devices.iter().enumerate())
            .map(|(i, device)| MidiDevice {
                device: device.clone(),
                mappings: take(Context::midi(i)),
            })
            .filter(|d| !d.mappings.is_empty())
            .collect();
        let (buttons, answer) = (take(Context::Buttons), take(Context::Answer));
        let mut legacy = Vec::new();
        for (context, mappings) in by_context {
            let Context::Legacy(_) = context else {
                return Err(format!("a mapping for {} has no place", context_word(context)).into());
            };
            legacy.push(Legacy {
                context: context.number(),
                mappings,
            });
        }
        let overrides = (config.profiles.iter())
            .map(|p| {
                (rows(&p.mappings)?.into_iter())
                    .map(|row| {
                        let (context, mapping) = out_of_context(row)?;
                        let context = context_word(context);
                        Ok(Override { context, mapping })
                    })
                    .collect()
            })
            .collect::<Result<_>>()?;
        Ok(Self {
            akai: Programs { programs: akai },
            midi,
            xbox: Programs { programs: xbox },
            buttons,
            answer,
            legacy,
            overrides,
        })
    }
    /// Take them out of the file's object, which is then as before v25 without a mapping.
    pub(super) fn take(map: &mut Object) -> Result<Self> {
        if map.contains_key("mappings") {
            return Err(field("mappings", "unknown field"));
        }
        let own = (GROUPS.into_iter())
            .filter_map(|key| Some((key.to_owned(), map.shift_remove(key)?)))
            .collect::<Object>();
        let mut groups = read::<Self>(&own.into(), "")?;
        map.insert("mappings".into(), json!([]));
        let profiles = map.get_mut("profiles").and_then(Value::as_array_mut);
        for (i, profile) in profiles.into_iter().flatten().enumerate() {
            let Some(profile) = profile.as_object_mut() else {
                continue; // refused as a profile, by its place
            };
            if profile.contains_key("mappings") {
                return Err(field(&format!("profiles[{i}].mappings"), "unknown field"));
            }
            let at = format!("profiles[{i}].overrides");
            let list = (profile.shift_remove("overrides")).ok_or_else(|| field(&at, "missing"))?;
            groups.overrides.push(read(&list, &at)?);
            profile.insert("mappings".into(), json!([]));
        }
        Ok(groups)
    }
    /// Give `config` the programs' own settings; the Default rows and each profile's.
    pub(super) fn apply(
        self,
        config: &mut Config,
        places: &mut Rows,
    ) -> Result<(Vec<FileRow>, Vec<Vec<FileRow>>)> {
        let mut rows = Vec::new();
        // `held_by`: the group's field that says whose the rows are.
        let mut put = |context, list, at: &str, held_by: &str| -> Result<()> {
            for row in in_list(list, &format!("{at}.mappings")) {
                rows.push(in_context(context, format!("{at}.{held_by}"), row)?);
            }
            Ok(())
        };
        let slot = |slot: u8, i: usize, at: &str| match usize::from(slot) == i + 1 {
            true => Ok(()),
            false => Err(field(
                &format!("{at}.slot"),
                format!("must be {}: the programs are listed in order", i + 1),
            )),
        };
        let mut programs = crate::projects::Programs::default();
        for (i, program) in self.akai.programs.into_iter().enumerate() {
            let at = format!("akai.programs[{i}]");
            slot(program.slot, i, &at)?;
            let context = Context::akai(i as u8);
            check(
                &format!("{at}.idle"),
                config.set_idle(context, program.idle),
            )?;
            let idle = match i {
                0 => "idle".to_owned(),
                i => format!("program_idle.{i}"),
            };
            places.0.push((idle, format!("{at}.idle")));
            places
                .0
                .push((format!("akai_projects[{i}]"), format!("{at}.project")));
            programs[Device::Akai as usize][i] = program.project;
            put(context, program.mappings, &at, "slot")?;
        }
        for (i, device) in self.midi.into_iter().enumerate() {
            let at = format!("midi[{i}]");
            let index = (config.midi_devices.iter())
                .position(|d| *d == device.device)
                .ok_or_else(|| field(&format!("{at}.device"), "an unlisted MIDI device"))?;
            put(Context::midi(index), device.mappings, &at, "device")?;
        }
        let mut mice = config.xbox_mouse;
        for (i, program) in self.xbox.programs.into_iter().enumerate() {
            let at = format!("xbox.programs[{i}]");
            slot(program.slot, i, &at)?;
            places.0.extend([
                (format!("xbox_programs[{i}]"), format!("{at}.name")),
                (format!("xbox_mouse[{i}]"), format!("{at}.mouse")),
                (format!("xbox_projects[{i}]"), format!("{at}.project")),
            ]);
            programs[Device::Xbox as usize][i] = program.project;
            config.xbox_names[i] = program.name;
            mice[i] = program.mouse;
            for (l, layer) in program.layers.into_iter().enumerate() {
                let at = format!("{at}.layers[{l}]");
                let number = LayerNo::try_from(layer.layer);
                check(&format!("{at}.layer"), number)?;
                let context = Context::xbox(i as u8 + 1, layer.layer);
                put(context, layer.mappings, &at, "layer")?;
            }
        }
        mappings::validate_xbox_names(&config.xbox_names)
            .map_err(|e| places.named(at("xbox_programs")(e)))?;
        config.xbox_mouse = mice;
        (crate::projects::validate_programs(&programs)).map_err(|e| places.named(e))?;
        config.program_projects = programs;
        for (i, legacy) in self.legacy.into_iter().enumerate() {
            let at = format!("legacy[{i}]");
            let number = LegacyNo::try_from(legacy.context);
            let context = check(&format!("{at}.context"), number)?;
            put(Context::Legacy(context), legacy.mappings, &at, "context")?;
        }
        for (context, list, name) in [
            (Context::Buttons, self.buttons, "buttons"),
            (Context::Answer, self.answer, "answer"),
        ] {
            for row in in_list(list, name) {
                rows.push(in_context(context, row.place.clone(), row)?);
            }
        }
        let mut overrides = Vec::new();
        for (p, list) in self.overrides.into_iter().enumerate() {
            let each = list.into_iter().enumerate().map(|(i, o)| {
                let at = format!("profiles[{p}].overrides[{i}]");
                let place = format!("{at}.context");
                let context = check(&place, parse_context(&o.context))?;
                if (context.device()).is_some_and(|d| d >= config.midi_devices.len()) {
                    return Err(field(&place, "an unlisted MIDI device"));
                }
                let row = FileRow {
                    place: format!("{at}.mapping"),
                    context: String::new(),
                    value: o.mapping,
                };
                in_context(context, place, row)
            });
            overrides.push(each.collect::<Result<_>>()?);
        }
        Ok((rows, overrides))
    }
}

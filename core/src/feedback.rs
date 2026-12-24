use crate::config::place::{at, clash};
use crate::{Result, midi};
use std::fmt;
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread;
use std::time::Duration;

const OFFSETS: [usize; 4] = [0x13, 0x14, 0x1B, 0x1C];
const QUERY: [u8; 9] = [0xF0, 0x47, 0x7F, 0x49, 0x66, 0, 1, 0, 0xF7];
pub type Payload = [u8; 245];
type Reply = std::result::Result<Vec<u8>, String>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct State {
    pub octave: i8,
    pub tempo: u16,
    pub arp: bool,
}
impl State {
    pub fn validate(self) -> Result<Self> {
        if !(-4..=4).contains(&self.octave) || !(1..=300).contains(&self.tempo) {
            return Err("validation: octave must be -4..+4 and tempo 1..300 BPM".into());
        }
        Ok(self)
    }
    fn read(payload: &Payload) -> Result<Self> {
        if payload[0x13] > 8 || payload[0x14] > 1 {
            return Err("validation: invalid octave/arpeggiator fields".into());
        }
        Self {
            octave: payload[0x13] as i8 - 4,
            tempo: (payload[0x1B] as u16) << 7 | payload[0x1C] as u16,
            arp: payload[0x14] == 1,
        }
        .validate()
    }
}
impl fmt::Display for State {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "octave {:+}, tempo {} BPM ({}), arpeggiator {}",
            self.octave,
            self.tempo,
            if self.arp {
                "blink requested"
            } else {
                "stored, not blinking"
            },
            if self.arp { "On" } else { "Off" }
        )
    }
}

#[derive(Clone, Copy, Debug, Default, serde::Deserialize, Eq, PartialEq, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    #[serde(deserialize_with = "crate::config::files::nullable")]
    pub octave: Option<i8>,
    #[serde(deserialize_with = "crate::config::files::nullable")]
    pub tempo: Option<u16>,
    #[serde(deserialize_with = "crate::config::files::nullable")]
    pub arp: Option<bool>,
}
impl Settings {
    pub fn validate(self) -> Result<Self> {
        for (field, valid) in [
            ("octave", self.octave.is_none_or(|n| (-4..=4).contains(&n))),
            ("tempo", self.tempo.is_none_or(|n| (1..=300).contains(&n))),
        ] {
            if !valid {
                let what = "validation: invalid feedback: octave -4..+4, tempo 1..300";
                return Err(at(field)(what));
            }
        }
        Ok(self)
    }
    pub fn enabled(self) -> bool {
        self != Self::default()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Octave {
    Offset(i8),
    Absolute(i8),
}
impl fmt::Display for Octave {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Offset(n) => write!(f, "offset:{n}"),
            Self::Absolute(n) => write!(f, "absolute:{n}"),
        }
    }
}
impl std::str::FromStr for Octave {
    type Err = Box<dyn std::error::Error>;
    fn from_str(text: &str) -> Result<Self> {
        match text.split_once(':').ok_or("invalid octave setting")? {
            ("offset", n) => Ok(Self::Offset(n.parse()?)),
            ("absolute", n) => Ok(Self::Absolute(n.parse()?)),
            _ => Err("invalid octave mode".into()),
        }
    }
}
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Feedback {
    pub octave: Option<Octave>,
    pub tempo: Option<u16>,
    pub arp: Option<bool>,
}
impl Feedback {
    pub fn validate(self) -> Result<()> {
        let octave = self.octave.map(|value| match value {
            Octave::Offset(n) | Octave::Absolute(n) => n,
        });
        Settings {
            octave,
            tempo: self.tempo,
            arp: self.arp,
        }
        .validate()?;
        if self.tempo.is_some() && self.arp == Some(false) {
            let what = "validation: tempo blinking requires arpeggiator On";
            return Err(clash("tempo", "arp", what));
        }
        Ok(())
    }
    pub fn enabled(self) -> bool {
        self != Self::default()
    }
    /// The first field it sets, if any.
    pub(crate) fn field(self) -> Option<&'static str> {
        (self.octave.map(|_| "octave"))
            .or(self.tempo.map(|_| "tempo"))
            .or(self.arp.map(|_| "arp"))
    }
}
impl fmt::Display for Feedback {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut parts = Vec::new();
        if let Some(value) = self.octave {
            parts.push(match value {
                Octave::Offset(n) => format!("Octave offset {n:+}"),
                Octave::Absolute(n) => format!("Absolute octave {n:+}"),
            });
        }
        if let Some(bpm) = self.tempo {
            parts.push(format!("Tempo {bpm} BPM"));
        }
        if let Some(arp) = self.arp {
            parts.push(format!("Arpeggiator {}", if arp { "On" } else { "Off" }));
        }
        f.write_str(&if parts.is_empty() {
            "None".into()
        } else {
            parts.join(", ")
        })
    }
}

pub struct Resolver {
    mappings: Vec<crate::mappings::Mapping>,
    order: Vec<crate::Control>,
    baseline: State,
    idle: Settings,
    scheduled: Option<Settings>,
}
impl Resolver {
    pub fn new(
        mappings: &[crate::mappings::Mapping],
        baseline: State,
        idle: Settings,
    ) -> Result<Self> {
        baseline.validate()?;
        idle.validate()?;
        for mapping in mappings {
            mapping.validate()?;
        }
        Ok(Self {
            mappings: mappings.to_vec(),
            order: Vec::new(),
            baseline,
            idle,
            scheduled: None,
        })
    }
    pub fn transition(&mut self, pad: crate::Control, active: bool) -> Result<Option<Settings>> {
        // v7 ticket 43: Xbox buttons have no Akai lights; they never own feedback here.
        // v7.9 ticket 41: nor do button-device keys.
        if matches!(pad.message, crate::Message::Button | crate::Message::Key(_)) {
            return Ok(None);
        }
        self.order.retain(|p| *p != pad);
        if active {
            self.order.push(pad);
        }
        self.update()
    }
    pub fn clear(&mut self) -> Result<Option<Settings>> {
        self.order.clear();
        self.update()
    }
    /// v7 ticket 53: a new mapping set (an app profile change). Nothing stays active, and
    /// the lights follow the new set from the next press.
    pub fn replace(&mut self, mappings: &[crate::mappings::Mapping]) -> Result<Option<Settings>> {
        for mapping in mappings {
            mapping.validate()?;
        }
        self.mappings = mappings.to_vec();
        self.clear()
    }
    fn effective(&self) -> Result<Settings> {
        let mut result = Settings::default();
        let mut active_tempo = false;
        for pad in self.order.iter().rev() {
            let mapping = self
                .mappings
                .iter()
                .find(|m| m.control == *pad)
                .ok_or("validation: unknown active feedback owner")?;
            let feedback = mapping.feedback;
            if result.octave.is_none() {
                result.octave = match feedback.octave {
                    Some(Octave::Offset(n)) => Some(self.baseline.octave + n),
                    Some(Octave::Absolute(n)) => Some(n),
                    None => None,
                };
            }
            if result.tempo.is_none() {
                result.tempo = feedback.tempo;
            }
            if result.arp.is_none() {
                result.arp = feedback.arp;
            }
            active_tempo |= feedback.tempo.is_some();
        }
        result.octave = result.octave.or(self.idle.octave);
        result.tempo = result.tempo.or(self.idle.tempo);
        result.arp = result.arp.or(self.idle.arp);
        if active_tempo {
            result.arp = Some(true);
        }
        result.validate()
    }
    fn update(&mut self) -> Result<Option<Settings>> {
        let settings = self.effective()?;
        if self.scheduled == Some(settings) {
            return Ok(None);
        }
        self.scheduled = Some(settings);
        Ok(Some(settings))
    }
}

#[cfg(test)]
fn response(frame: &[u8]) -> Result<Payload> {
    program_response(frame, 0)
}

fn program_response(frame: &[u8], slot: u8) -> Result<Payload> {
    if frame.len() != 254
        || frame[..5] != [0xF0, 0x47, 0, 0x49, 0x67]
        || frame[7] != slot
        || frame[253] != 0xF7
    {
        return Err("controller I/O: wrong device/program or malformed program response".into());
    }
    if frame[1..253].iter().any(|byte| *byte > 127)
        || ((frame[5] as usize) << 7 | frame[6] as usize) != 246
    {
        return Err("controller I/O: invalid SysEx data/declared length".into());
    }
    let payload: Payload = frame[8..253].try_into()?;
    State::read(&payload)?;
    Ok(payload)
}
#[cfg(test)]
fn write_message(payload: &Payload) -> Result<Vec<u8>> {
    program_write_message(0, payload)
}

fn program_write_message(slot: u8, payload: &Payload) -> Result<Vec<u8>> {
    if slot > 8 {
        return Err("validation: program slot must be 0–8".into());
    }
    State::read(payload)?;
    if payload.iter().any(|byte| *byte > 127) {
        return Err("validation: payload must contain 7-bit data".into());
    }
    let mut message = vec![0xF0, 0x47, 0x7F, 0x49, 0x64, 1, 118, slot];
    message.extend(payload);
    message.push(0xF7);
    Ok(message)
}

// Own only fields we actually change, and refresh every full-payload write.
struct Owned {
    original: Payload,
    last: Payload,
    mask: [bool; 4],
    previous: Payload,
    uncertain: bool,
    /// A write was tried.
    changed: bool,
}
impl Owned {
    fn new(original: Payload) -> Self {
        Self {
            original,
            last: original,
            mask: [false; 4],
            previous: original,
            uncertain: false,
            changed: false,
        }
    }
    /// v9 ticket 132: after a crash, whether the Akai holds what was last written, or what was
    /// there before a write that may not have landed. Stricter than `prepare`: a crash can
    /// leave half a write.
    fn holds_our_write(&self, transport: &mut impl Transport) -> Result<()> {
        let fresh = transport.read()?;
        if fresh == self.last || self.uncertain && fresh == self.previous {
            return Ok(());
        }
        Err("controller I/O: the Akai doesn't hold what VibeConsole wrote; nothing was written after the crash".into())
    }
    fn prepare(&self, fresh: Payload, settings: Settings) -> Result<Payload> {
        settings.validate()?;
        if fresh
            .iter()
            .enumerate()
            .any(|(i, byte)| !OFFSETS.contains(&i) && *byte != self.last[i])
        {
            return Err("controller I/O: controller preset/settings changed externally; refusing stale feedback/restoration".into());
        }
        for (i, offset) in OFFSETS.iter().enumerate() {
            if self.mask[i]
                && fresh[*offset] != self.last[*offset]
                && !(self.uncertain && fresh[*offset] == self.previous[*offset])
            {
                return Err("controller I/O: controller state conflict: an owned field changed externally; paused without overwriting it".into());
            }
        }
        let mut next = fresh;
        for (i, offset) in OFFSETS.iter().enumerate() {
            if self.mask[i] {
                next[*offset] = self.original[*offset];
            }
        }
        if let Some(octave) = settings.octave {
            next[0x13] = (octave + 4) as u8;
        }
        if let Some(arp) = settings.arp {
            next[0x14] = u8::from(arp);
        }
        if let Some(tempo) = settings.tempo {
            next[0x1B] = (tempo >> 7) as u8;
            next[0x1C] = (tempo & 127) as u8;
        }
        State::read(&next)?;
        Ok(next)
    }
    fn attempting(&mut self, fresh: Payload, next: Payload) {
        for (i, offset) in OFFSETS.iter().enumerate() {
            if !self.mask[i] && next[*offset] != fresh[*offset] {
                self.original[*offset] = fresh[*offset];
                self.mask[i] = true;
            }
        }
        // Track attempted writes too: a failed transmission may have changed the device.
        self.previous = fresh;
        self.last = next;
        self.uncertain = true;
        self.changed = true;
    }
    fn confirmed(&mut self, next: Payload) {
        for (i, offset) in OFFSETS.iter().enumerate() {
            self.mask[i] &= next[*offset] != self.original[*offset];
        }
        self.last = next;
        self.previous = next;
        self.uncertain = false;
    }
}

trait Transport {
    fn stored_program(&mut self, _slot: u8) -> Result<Payload> {
        Err("controller I/O: stored-program queries unavailable".into())
    }
    /// v7.7 ticket 270: load stored program `slot` (1–8) into RAM, as /prog-select does.
    fn select_stored(&mut self, _slot: u8) -> Result<()> {
        Err("controller I/O: program selection unavailable".into())
    }
    fn read(&mut self) -> Result<Payload>;
    fn write(&mut self, payload: &Payload) -> Result<()>;
}
struct Hardware {
    output: midi::Output,
    replies: mpsc::Receiver<Reply>,
}
impl Hardware {
    fn send(&mut self, message: &[u8]) -> Result<()> {
        self.output.send(message)
    }
}
impl Transport for Hardware {
    fn stored_program(&mut self, slot: u8) -> Result<Payload> {
        self.read_slot(slot)
    }
    fn select_stored(&mut self, slot: u8) -> Result<()> {
        self.select_slot(slot)
    }
    fn read(&mut self) -> Result<Payload> {
        self.read_slot(0)
    }
    fn write(&mut self, payload: &Payload) -> Result<()> {
        self.write_slot(0, payload)
    }
}

trait Programs {
    fn read_slot(&mut self, slot: u8) -> Result<Payload>;
    fn select_slot(&mut self, slot: u8) -> Result<()>;
    fn write_slot(&mut self, slot: u8, payload: &Payload) -> Result<()>;
}
impl Programs for Hardware {
    fn write_slot(&mut self, slot: u8, payload: &Payload) -> Result<()> {
        self.send(&program_write_message(slot, payload)?)?;
        thread::sleep(Duration::from_millis(50));
        Ok(())
    }

    fn read_slot(&mut self, slot: u8) -> Result<Payload> {
        if slot > 8 {
            return Err("validation: program slot must be 0–8".into());
        }
        while self.replies.try_recv().is_ok() {}
        let mut query = QUERY;
        query[7] = slot;
        self.send(&query)?;
        let frame = self
            .replies
            .recv_timeout(Duration::from_secs(2))
            .map_err(|e| {
                let (stage, e) = crate::split_stage(&e, crate::Stage::ControllerIo);
                format!("{stage}: Program {slot} query failed: {e}")
            })?
            .map_err(io::Error::other)?;
        program_response(&frame, slot)
    }
    fn select_slot(&mut self, slot: u8) -> Result<()> {
        self.send(&selection_message(slot)?)?;
        // ponytail: same settling window as preset writes; replace with a verified ACK if available.
        thread::sleep(Duration::from_millis(50));
        Ok(())
    }
}
fn selection_message(slot: u8) -> Result<[u8; 9]> {
    if !(1..=8).contains(&slot) {
        return Err("validation: stored program must be 1–8".into());
    }
    Ok([0xf0, 0x47, 0x7f, 0x49, 0x62, 0, 1, slot, 0xf7])
}
fn select_program(transport: &mut impl Programs, context: u8) -> Result<Payload> {
    let slot = context
        .checked_add(1)
        .filter(|n| *n <= 8)
        .ok_or("validation: mapping context must be 0–7")?;
    let expected = transport.read_slot(slot)?;
    transport.select_slot(slot)?;
    if transport.read_slot(0)? != expected {
        return Err(
            "selected program RAM mismatch; selection unverified; output remains paused".into(),
        );
    }
    Ok(expected)
}
/// The RAM bytes VibeConsole writes for feedback: octave, arpeggiator, tempo (high, low).
const OWN_FIELDS: [usize; 4] = [0x13, 0x14, 0x1B, 0x1C];
/// v7.7 ticket 270: the one stored program RAM equals outside VibeConsole's own fields.
fn own_fields_match(ram: &Payload, programs: &[Payload]) -> Option<u8> {
    let same = |p: &Payload| (0..ram.len()).all(|i| OWN_FIELDS.contains(&i) || p[i] == ram[i]);
    let mut matches = programs.iter().enumerate().filter(|(_, p)| same(p));
    let (context, _) = matches.next()?;
    matches.next().is_none().then_some(context as u8)
}
fn identify_program(ram: &Payload, programs: &[Payload]) -> Option<u8> {
    let mut matches = programs
        .iter()
        .enumerate()
        .filter(|(_, preset)| *preset == ram);
    let (context, _) = matches.next()?;
    if matches.next().is_some() {
        None
    } else {
        Some(context as u8)
    }
}

pub enum ProgramObservation {
    Detected {
        context: Option<u8>,
        payload: Payload,
        names: Vec<String>,
    },
    Changed,
}

fn program_name(payload: &Payload) -> String {
    payload[..16]
        .iter()
        .take_while(|b| **b != 0)
        .map(|b| {
            if (32..=126).contains(b) {
                char::from(*b)
            } else {
                '?'
            }
        })
        .collect()
}
fn name_bytes(name: &str) -> Result<[u8; 16]> {
    if name.trim().is_empty() || name.len() > 16 || !name.bytes().all(|b| (32..=126).contains(&b)) {
        return Err("validation: Use 1–16 printable ASCII characters; name cannot be blank".into());
    }
    let mut bytes = [0; 16];
    bytes[..name.len()].copy_from_slice(name.as_bytes());
    Ok(bytes)
}
fn rename_program(transport: &mut impl Programs, slot: u8, name: &str) -> Result<()> {
    selection_message(slot)?;
    let name = name_bytes(name)?;
    let mut payload = transport.read_slot(slot)?;
    payload[..16].copy_from_slice(&name);
    transport.write_slot(slot, &payload).map_err(|e| {
        let (stage, e) = crate::split_stage(&e, crate::Stage::ControllerIo);
        format!("{stage}: Rename write uncertain: {e}; read the stored preset before retrying")
    })?;
    let readback = transport.read_slot(slot).map_err(|e| {
        let (stage, e) = crate::split_stage(&e, crate::Stage::ControllerIo);
        format!("{stage}: Rename readback failed; stored name uncertain: {e}")
    })?;
    if readback != payload {
        return Err("controller I/O: Rename readback mismatch; stored name uncertain".into());
    }
    Ok(())
}
/// Ticket 85: "Program N — <stored name>", exactly as saved; the default "Program N"
/// when the name is blank or can't be read.
fn program_title(slot: usize, payload: Option<&Payload>) -> String {
    match payload.map(program_name) {
        Some(name) if !name.trim().is_empty() => format!("Program {slot} — {name}"),
        _ => format!("Program {slot}"),
    }
}
fn program_names(transport: &mut impl Programs) -> Vec<String> {
    (1..=8)
        .map(|slot| program_title(slot.into(), transport.read_slot(slot).ok().as_ref()))
        .collect()
}
pub fn names(input: &mut midi::Input) -> Result<Vec<String>> {
    with_programs(input, |hardware| Ok(program_names(hardware)))
}
pub fn rename(input: &mut midi::Input, slot: u8, name: &str) -> Result<()> {
    with_programs(input, |hardware| rename_program(hardware, slot, name))
}

pub fn set_knob_mode(
    input: &mut midi::Input,
    context: u8,
    knob: u8,
    cc: u8,
    relative: bool,
) -> Result<Payload> {
    with_programs(input, |hardware| {
        change_knob_mode(hardware, context, knob, cc, relative)
    })
}

fn change_knob_mode(
    hardware: &mut impl Programs,
    context: u8,
    knob: u8,
    cc: u8,
    relative: bool,
) -> Result<Payload> {
    let slot = context
        .checked_add(1)
        .filter(|n| *n <= 8)
        .ok_or("validation: program must be 1–8")?;
    if !(1..=8).contains(&knob) {
        return Err("validation: knob must be 1–8".into());
    }
    (|| {
        let original = hardware.read_slot(slot)?;
        if hardware.read_slot(0)? != original {
            return Err(
                "current RAM differs from stored program; select it before changing knob mode"
                    .into(),
            );
        }
        let offset = 0x54 + 20 * usize::from(knob - 1);
        if original[offset + 1] != cc || original[offset] > 1 {
            return Err(
                "validation: knob CC or mode differs from the observed program; retry learning"
                    .into(),
            );
        }
        let mut next = original;
        next[offset] = u8::from(relative);
        if next == original {
            return Ok(next);
        }
        let changed = (|| -> Result<()> {
            hardware.write_slot(slot, &next)?;
            if hardware.read_slot(slot)? != next {
                return Err("controller I/O: stored knob-mode readback mismatch".into());
            }
            hardware.write_slot(0, &next)?;
            if hardware.read_slot(0)? != next {
                return Err("controller I/O: RAM knob-mode readback mismatch".into());
            }
            Ok(())
        })();
        if let Err(error) = changed {
            let restored = (|| -> Result<()> {
                hardware.write_slot(slot, &original)?;
                hardware.write_slot(0, &original)?;
                if hardware.read_slot(slot)? != original || hardware.read_slot(0)? != original {
                    return Err("controller I/O: restoration readback mismatch".into());
                }
                Ok(())
            })();
            let (stage, error) = crate::split_stage(&error, crate::Stage::ControllerIo);
            return Err(format!(
                "{stage}: Knob mode change failed: {error}; restore result: {restored:?}"
            )
            .into());
        }
        Ok(next)
    })()
}

// The feedback worker must be finished before borrowing its single response stream.
/// v7.9 ticket 206: every error it returns is staged, "controller I/O" unless it names one.
fn with_programs<T>(
    input: &mut midi::Input,
    operation: impl FnOnce(&mut Hardware) -> Result<T>,
) -> Result<T> {
    let output = input
        .output()
        .map_err(crate::staged(crate::Stage::ControllerIo))?;
    let replies = input
        .sysex
        .take()
        .ok_or("controller I/O: controller response stream already owned")?;
    let mut hardware = Hardware { output, replies };
    let result = operation(&mut hardware);
    input.sysex = Some(hardware.replies);
    result.map_err(crate::staged(crate::Stage::ControllerIo))
}
pub fn select(input: &mut midi::Input, context: u8) -> Result<Payload> {
    with_programs(input, |hardware| select_program(hardware, context))
}

fn apply(
    transport: &mut impl Transport,
    owned: &mut Owned,
    settings: Settings,
    current: impl Fn() -> bool,
    report: &mut impl FnMut(String),
) -> Result<()> {
    let fresh = transport.read()?;
    let next = owned.prepare(fresh, settings)?;
    if !current() {
        return Ok(());
    }
    if next == fresh {
        owned.confirmed(next);
        return Ok(());
    }
    owned.attempting(fresh, next);
    transport.write(&next)?;
    report(format!(
        "Sent Program 0 update: {} (physical effect unconfirmed)",
        State::read(&next)?
    ));
    let readback = transport.read()?;
    if readback != next {
        return Err(
            "controller I/O: controller read-back mismatch; update/restoration unconfirmed".into(),
        );
    }
    owned.confirmed(readback);
    report(format!(
        "Read-back verified: {} (persistence across unplug/reboot unmeasured)",
        State::read(&next)?
    ));
    Ok(())
}

#[derive(Default)]
struct Work {
    revision: u64,
    pending: Option<Settings>,
    stop: bool,
    abandon: bool,
    /// Once the worker ends: whether it tried to change the device.
    changed: bool,
    /// An emulated run asked the worker to crash (v9 ticket 132).
    crash: bool,
}
/// The work, also after a thread crashed holding it (v9 ticket 132): each field is set at once,
/// so none is half written.
fn locked(work: &Mutex<Work>) -> MutexGuard<'_, Work> {
    work.lock().unwrap_or_else(PoisonError::into_inner)
}
enum Notice {
    Program(ProgramObservation),
    Ready(State),
    Status(String),
    Failed(String),
}
/// v9 ticket 13 (ADR 0008): only a controller whose program was read and checked gives one,
/// so status lights can't be written to a program VibeConsole doesn't know. The worker holds
/// everything else back until its own check passed.
pub struct Verified(());
pub struct Controller {
    work: Arc<(Mutex<Work>, Condvar)>,
    worker: Option<thread::JoinHandle<std::result::Result<String, String>>>,
    notices: mpsc::Receiver<Notice>,
    pub baseline: Option<State>,
    pub program: Option<ProgramObservation>,
    pub status: String,
    /// The program's idle/per-pad feedback, last asked for through `set`.
    feedback: Settings,
    /// Status lights (ticket 14) own the fields while Some; `feedback` waits meanwhile.
    lights: Option<Settings>,
}
/// The worker's thread, as a crash names it.
pub const WORKER: &str = "akai-lights";
impl Controller {
    pub fn start(input: &mut midi::Input) -> Result<Self> {
        Self::start_verified(input, None)
    }
    pub fn start_verified(input: &mut midi::Input, expected: Option<Payload>) -> Result<Self> {
        let output = input
            .output()
            .map_err(crate::staged(crate::Stage::ControllerIo))?;
        let replies = input
            .sysex
            .take()
            .ok_or("controller I/O: controller response stream already owned")?;
        let hardware = Hardware { output, replies };
        Ok(Self::spawn_verified(hardware, expected))
    }
    pub fn start_follow(input: &mut midi::Input, selected: Option<(u8, Payload)>) -> Result<Self> {
        let output = input
            .output()
            .map_err(crate::staged(crate::Stage::ControllerIo))?;
        let replies = input
            .sysex
            .take()
            .ok_or("controller I/O: controller response stream already owned")?;
        Ok(Self::spawn_worker(
            Hardware { output, replies },
            selected.map(|(_, p)| p),
            true,
            selected.map(|(c, _)| c),
        ))
    }
    #[cfg(any(test, feature = "fakes"))]
    fn spawn(transport: impl Transport + Send + 'static) -> Self {
        Self::spawn_verified(transport, None)
    }
    /// A controller that answers like a verified Akai and counts writes (cli menu tests).
    #[cfg(any(test, feature = "fakes"))]
    pub fn fake_for_reset(writes: Arc<Mutex<usize>>) -> Self {
        struct Fake(Arc<Mutex<usize>>);
        impl Transport for Fake {
            fn read(&mut self) -> Result<Payload> {
                let mut payload = [0; 245];
                payload[0x13] = 4;
                payload[0x1C] = 120;
                Ok(payload)
            }
            fn write(&mut self, _: &Payload) -> Result<()> {
                *self.0.lock().unwrap() += 1;
                Ok(())
            }
        }
        Self::spawn(Fake(writes))
    }
    /// v9 ticket 04: a verified Akai whose Program 0 RAM is `ram`: a write lands there and
    /// reads back, so a test sees owned feedback written and put back.
    #[cfg(any(test, feature = "fakes"))]
    pub fn fake_ram(ram: Arc<Mutex<Payload>>) -> Self {
        Self::fake_losable(ram, Arc::default())
    }
    /// v9 ticket 131: `fake_ram` that is unplugged once `lost`.
    #[cfg(any(test, feature = "fakes"))]
    pub fn fake_losable(
        ram: Arc<Mutex<Payload>>,
        lost: Arc<std::sync::atomic::AtomicBool>,
    ) -> Self {
        struct Ram(Arc<Mutex<Payload>>, Arc<std::sync::atomic::AtomicBool>);
        impl Ram {
            fn there(&self) -> Result<std::sync::MutexGuard<'_, Payload>> {
                match self.1.load(std::sync::atomic::Ordering::Relaxed) {
                    true => Err("controller I/O: device unplugged".into()),
                    false => Ok(self.0.lock().unwrap()),
                }
            }
        }
        impl Transport for Ram {
            fn read(&mut self) -> Result<Payload> {
                Ok(*self.there()?)
            }
            fn write(&mut self, payload: &Payload) -> Result<()> {
                *self.there()? = *payload;
                Ok(())
            }
        }
        Self::spawn(Ram(ram, lost))
    }
    /// v7.7 ticket 204: a controller that was unplugged: every read and write fails.
    #[cfg(any(test, feature = "fakes"))]
    pub fn fake_lost() -> Self {
        struct Lost;
        impl Transport for Lost {
            fn read(&mut self) -> Result<Payload> {
                Err("controller I/O: device unplugged".into())
            }
            fn write(&mut self, _: &Payload) -> Result<()> {
                Err("controller I/O: device unplugged".into())
            }
        }
        Self::spawn(Lost)
    }
    fn spawn_verified(
        transport: impl Transport + Send + 'static,
        expected: Option<Payload>,
    ) -> Self {
        Self::spawn_worker(transport, expected, false, None)
    }
    fn spawn_worker(
        mut transport: impl Transport + Send + 'static,
        expected: Option<Payload>,
        follow: bool,
        selected: Option<u8>,
    ) -> Self {
        let work = Arc::new((Mutex::new(Work::default()), Condvar::new()));
        let shared = Arc::clone(&work);
        let (sender, notices) = mpsc::channel();
        let worker = thread::Builder::new().name(WORKER.into()).spawn(move || {
            let mut programs = Vec::new();
            if follow {
                for slot in 1..=8 {
                    if locked(&shared.0).stop {
                        return Ok("Detection cancelled; no writes".into());
                    }
                    match transport.stored_program(slot) {
                        Ok(payload) => programs.push(payload),
                        Err(error) => {
                            let _ = sender.send(Notice::Failed(format!(
                                "Program detection failed: {error}; no update sent"
                            )));
                            return Ok("No owned hardware fields to restore".into());
                        }
                    }
                }
            }
            let mut original = match transport.read() {
                Ok(payload) => payload,
                Err(error) => {
                    let (stage, error) = crate::split_stage(&error, crate::Stage::ControllerIo);
                    let _ = sender.send(Notice::Failed(format!(
                        "{stage}: Snapshot rejected: {error}; no update sent"
                    )));
                    return Ok("No owned hardware fields to restore".into());
                }
            };
            // v7.7 ticket 270 (a Safety Rules change the user agreed, 26 Nov 2026): RAM left
            // with VibeConsole's own feedback (e.g. after a lost link) and otherwise equal to
            // exactly one stored program: select that program, as /prog-select does, and read
            // back; it is adopted below only if it now matches exactly.
            if follow
                && expected.is_none()
                && identify_program(&original, &programs).is_none()
                && let Some(context) = own_fields_match(&original, &programs)
                && transport.select_stored(context + 1).is_ok()
                && let Ok(again) = transport.read()
            {
                original = again;
            }
            if expected.is_some_and(|expected| expected != original) {
                let _ = sender.send(Notice::Failed("RAM changed since verified selection; select /prog-select again; no update sent".into()));
                return Ok("No owned hardware fields to restore".into());
            }
            if follow {
                let context = selected.or_else(|| identify_program(&original, &programs));
                let names = programs
                    .iter()
                    .enumerate()
                    .map(|(i, p)| program_title(i + 1, Some(p)))
                    .collect();
                let _ = sender.send(Notice::Program(ProgramObservation::Detected {
                    context,
                    payload: original,
                    names,
                }));
            }
            let _ = sender.send(Notice::Ready(
                State::read(&original).expect("validated snapshot"),
            ));
            let mut owned = Owned::new(original);
            let mut report = |text| {
                let _ = sender.send(Notice::Status(text));
            };
            // v9 ticket 132: `owned` and the transport outlive a crash of the loop, which the
            // panic hook has noted. Not `catching`: it still ends the session.
            let looped = catch_unwind(AssertUnwindSafe(|| {
                loop {
                    let (lock, wake) = &*shared;
                    let mut request = locked(lock);
                    while request.pending.is_none() && !request.stop && !request.crash {
                        if follow {
                            let (next, timeout) = wake
                                .wait_timeout(request, Duration::from_millis(250))
                                .unwrap_or_else(PoisonError::into_inner);
                            request = next;
                            if timeout.timed_out() {
                                break;
                            }
                        } else {
                            request = (wake.wait(request)).unwrap_or_else(PoisonError::into_inner);
                        }
                    }
                    if request.crash {
                        panic!("the worker of the Akai's lights was asked to"); // the lock held
                    }
                    if request.stop {
                        break;
                    }
                    let settings = request.pending.take();
                    let revision = request.revision;
                    drop(request);
                    if follow {
                        match transport.read() {
                            Ok(fresh) if fresh == owned.last => {}
                            Ok(_) => {
                                let mut work = locked(lock);
                                work.abandon = true;
                                work.stop = true;
                                work.pending = None;
                                let _ = sender.send(Notice::Program(ProgramObservation::Changed));
                                break;
                            }
                            Err(error) => {
                                locked(lock).abandon = true;
                                let _ = sender.send(Notice::Failed(format!(
                                "Program monitoring failed: {error}; output must remain inactive"
                            )));
                                break;
                            }
                        }
                    }
                    let Some(settings) = settings else {
                        continue;
                    };
                    let current = || {
                        let work = locked(lock);
                        !work.stop && work.revision == revision
                    };
                    if let Err(error) =
                        apply(&mut transport, &mut owned, settings, current, &mut report)
                    {
                        if follow
                            && !owned.uncertain
                            && (error.to_string().contains("changed externally")
                                || error.to_string().contains("state conflict"))
                        {
                            // A physical switch can race the pre-write query. Discard the old baseline and re-detect.
                            locked(lock).abandon = true;
                            let _ = sender.send(Notice::Program(ProgramObservation::Changed));
                        } else {
                            if follow {
                                locked(lock).abandon = true;
                            }
                            let (stage, error) =
                                crate::split_stage(&error, crate::Stage::ControllerIo);
                            let _ = sender
                                .send(Notice::Failed(format!("{stage}: Feedback failed: {error}")));
                        }
                        break;
                    }
                }
            }));
            // Caller releases synthetic keys before stopping this worker.
            if looped.is_err() {
                let mut work = locked(&shared.0);
                while !work.stop {
                    work = (shared.1.wait(work)).unwrap_or_else(PoisonError::into_inner);
                }
            }
            let abandoned = {
                let mut work = locked(&shared.0);
                work.changed = owned.changed;
                work.abandon
            };
            if abandoned {
                return Ok("Preset changed externally; old feedback snapshot discarded without restoration".into());
            }
            if !owned.mask.iter().any(|owned| *owned) {
                return Ok("Restoration complete: no modified fields remain".into());
            }
            let sure = match looped {
                Ok(()) => Ok(()),
                Err(_) => owned.holds_our_write(&mut transport),
            };
            match sure.and_then(|()| {
                apply(
                    &mut transport,
                    &mut owned,
                    Settings::default(),
                    || true,
                    &mut report,
                )
            }) {
                Ok(()) => Ok("Owned hardware fields restored and read-back verified".into()),
                Err(error) => Err(format!(
                    "Hardware restoration unavailable/unconfirmed: {error}"
                )),
            }
        });
        Self {
            work,
            worker: Some(worker.expect("a thread for the Akai's lights")),
            notices,
            baseline: None,
            program: None,
            status: "Reading validated Program 0 snapshot; no writes yet".into(),
            feedback: Settings::default(),
            lights: None,
        }
    }
    /// The program's own feedback. Held back, not written, while status lights are on.
    pub fn set(&mut self, settings: Settings) -> Result<()> {
        settings.validate()?;
        self.feedback = settings;
        if self.lights.is_some() {
            return Ok(());
        }
        self.send(settings)
    }
    /// The proof [`Self::light`] asks for, once the program was read and checked.
    pub fn verified(&self) -> Option<Verified> {
        self.baseline.map(|_| Verified(()))
    }
    /// Status lights replace the program's feedback.
    pub fn light(&mut self, _: &Verified, lights: Settings) -> Result<()> {
        if self.lights == Some(lights) {
            return Ok(());
        }
        let settings = lights.validate()?;
        self.lights = Some(lights);
        self.send(settings)
    }
    /// The program's own feedback back in place of status lights; nothing is written without.
    pub fn unlight(&mut self) -> Result<()> {
        if self.lights.take().is_none() {
            return Ok(());
        }
        self.send(self.feedback.validate()?)
    }
    fn send(&mut self, settings: Settings) -> Result<()> {
        let (lock, wake) = &*self.work;
        let mut work = locked(lock);
        work.revision += 1;
        work.pending = Some(settings);
        wake.notify_one();
        Ok(())
    }
    /// v9 ticket 132: makes the worker crash, for a check of an emulated run.
    pub fn ask_crash(&mut self) {
        let (lock, wake) = &*self.work;
        locked(lock).crash = true;
        wake.notify_one();
    }
    pub fn poll(&mut self) -> Result<()> {
        while let Ok(notice) = self.notices.try_recv() {
            match notice {
                Notice::Program(observation) => self.program = Some(observation),
                Notice::Ready(state) => {
                    self.baseline = Some(state);
                    self.status = format!("Program 0 snapshot validated: {state}");
                }
                Notice::Status(text) => self.status = text,
                Notice::Failed(error) => {
                    self.status = error.clone();
                    return Err(crate::staged(crate::Stage::ControllerIo)(error)); // v7.9 ticket 206
                }
            }
        }
        Ok(())
    }
}
impl Controller {
    pub fn abandon(&mut self) -> Result<String> {
        locked(&self.work.0).abandon = true;
        self.finish()
    }
    pub fn finish(&mut self) -> Result<String> {
        let (lock, wake) = &*self.work;
        {
            let mut work = locked(lock);
            work.stop = true;
            work.pending = None;
            work.revision += 1;
            wake.notify_one();
        }
        match self.worker.take() {
            Some(worker) => worker
                .join()
                .map_err(
                    |_| "controller I/O: Feedback worker failed; hardware restoration unconfirmed",
                )?
                .map_err(crate::staged(crate::Stage::ControllerIo)),
            None => Ok("Controller worker already closed".into()),
        }
    }
    /// v9 ticket 131: `finish`, and what is then known of the lights, for the crash line.
    /// Waits for the worker: an Akai that doesn't answer gives up after 2 s a question.
    pub fn finish_after_crash(&mut self) -> String {
        let finished = self.finish();
        let work = locked(&self.work.0);
        match finished {
            Err(error) => format!("the Akai's lights aren't confirmed: {error}"),
            Ok(_) if !work.changed => NO_LIGHTS.into(),
            Ok(_) if work.abandon => {
                // Why the worker gave up, unless the session has already read and shown it.
                let failed = self.notices.try_iter().filter_map(|notice| match notice {
                    Notice::Failed(why) => Some(why),
                    _ => None,
                });
                let why = failed.last();
                let why = why.unwrap_or("its program changed or it stopped answering".into());
                format!("the Akai's lights aren't confirmed: {why}")
            }
            Ok(_) => "the Akai's lights restored and read back".into(),
        }
    }
}
/// What the crash line says when nothing on an Akai was VibeConsole's at the crash. It doesn't
/// say the Akai is as it was: an earlier restore may have failed, which had its own error.
pub const NO_LIGHTS: &str = "none of the Akai's lights were held";
impl Drop for Controller {
    fn drop(&mut self) {
        if self.worker.is_some() {
            match self.finish() {
                Ok(message) => crate::note(message),
                Err(error) => crate::note(error),
            }
        }
    }
}

pub fn read_only() -> Result<()> {
    let mut input = midi::Input::open()?;
    let mut controller = Controller::start(&mut input)?;
    loop {
        controller.poll()?;
        if let Some(state) = controller.baseline {
            println!(
                "Validated Program 0 snapshot: {state}\nQuery identifies Program 0; it does not prove which stored program is selected. No settings written."
            );
            return Ok(());
        }
        while input.next()?.is_some() {}
        thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn knob_mode_changes_only_one_byte_in_stored_program_and_ram() {
        struct Fake {
            stored: Payload,
            ram: Payload,
            fail_ram: bool,
        }
        impl Programs for Fake {
            fn read_slot(&mut self, slot: u8) -> Result<Payload> {
                Ok(if slot == 0 { self.ram } else { self.stored })
            }
            fn write_slot(&mut self, slot: u8, payload: &Payload) -> Result<()> {
                if slot == 0 {
                    if self.fail_ram {
                        self.fail_ram = false;
                        return Err("simulated RAM write failure".into());
                    }
                    self.ram = *payload;
                } else {
                    self.stored = *payload;
                }
                Ok(())
            }
            fn select_slot(&mut self, _slot: u8) -> Result<()> {
                Ok(())
            }
        }
        let mut original = [0u8; 245];
        original[0x55] = 16;
        let mut fake = Fake {
            stored: original,
            ram: original,
            fail_ram: false,
        };
        let changed = change_knob_mode(&mut fake, 0, 1, 16, true).unwrap();
        assert_eq!(changed[0x54], 1);
        assert_eq!(
            changed
                .iter()
                .zip(original)
                .filter(|(a, b)| **a != *b)
                .count(),
            1
        );
        assert_eq!(fake.stored, changed);
        assert_eq!(fake.ram, changed);
        assert_eq!(identify_program(&fake.ram, &[fake.stored]), Some(0));
        change_knob_mode(&mut fake, 0, 1, 16, false).unwrap();
        assert_eq!(fake.stored, original);
        assert_eq!(fake.ram, original);
        fake.fail_ram = true;
        assert!(change_knob_mode(&mut fake, 0, 1, 16, true).is_err());
        assert_eq!(fake.stored, original);
        assert_eq!(fake.ram, original);
        assert!(change_knob_mode(&mut fake, 0, 1, 17, true).is_err());
        assert_eq!(fake.stored, original);
    }
    fn payload() -> Payload {
        let mut p = [0; 245];
        p[0x13] = 4;
        p[0x1C] = 120;
        p
    }
    struct Fake {
        payload: Payload,
        writes: Vec<Payload>,
        fail: bool,
    }
    impl Transport for Fake {
        fn read(&mut self) -> Result<Payload> {
            Ok(self.payload)
        }
        fn write(&mut self, payload: &Payload) -> Result<()> {
            if self.fail {
                return Err("write failed".into());
            }
            self.payload = *payload;
            self.writes.push(*payload);
            Ok(())
        }
    }
    #[test]
    fn captured_program_selection_verifies_ram_and_rejects_uncertain_transitions() {
        struct Fake {
            slots: Vec<Payload>,
            ram: Payload,
            log: Vec<String>,
            mismatch: bool,
            fail: bool,
        }
        impl Programs for Fake {
            fn write_slot(&mut self, slot: u8, payload: &Payload) -> Result<()> {
                self.log.push(format!("write {slot}"));
                if !self.mismatch {
                    self.slots[slot as usize - 1] = *payload;
                }
                Ok(())
            }
            fn read_slot(&mut self, slot: u8) -> Result<Payload> {
                self.log.push(format!("read {slot}"));
                if self.fail && slot == 0 {
                    return Err("timeout".into());
                }
                Ok(if slot == 0 {
                    self.ram
                } else {
                    self.slots[slot as usize - 1]
                })
            }
            fn select_slot(&mut self, slot: u8) -> Result<()> {
                self.log.push(format!("select {slot}"));
                if !self.mismatch {
                    self.ram = self.slots[slot as usize - 1];
                }
                Ok(())
            }
        }
        let capture = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../testdata/mpk-mini3-programs.hex"
        ));
        let slots: Vec<Payload> = capture
            .lines()
            .filter(|line| !line.starts_with('#'))
            .map(|line| {
                line.split_whitespace()
                    .map(|b| u8::from_str_radix(b, 16).unwrap())
                    .collect::<Vec<_>>()
                    .try_into()
                    .unwrap()
            })
            .collect();
        assert_eq!(slots.len(), 9);
        let mut fake = Fake {
            ram: slots[0],
            slots: slots[1..9].to_vec(),
            log: vec![],
            mismatch: false,
            fail: false,
        };
        for context in 0..8 {
            fake.log.clear();
            select_program(&mut fake, context).unwrap();
            assert_eq!(
                fake.log,
                [
                    format!("read {}", context + 1),
                    format!("select {}", context + 1),
                    "read 0".into()
                ]
            );
            assert_eq!(selection_message(context + 1).unwrap()[7], context + 1);
        }
        assert_eq!(
            selection_message(3).unwrap(),
            [0xf0, 0x47, 0x7f, 0x49, 0x62, 0, 1, 3, 0xf7]
        );
        assert!(selection_message(0).is_err());
        assert!(select_program(&mut fake, 8).is_err());
        fake.mismatch = true;
        assert!(select_program(&mut fake, 0).is_err());
        fake.mismatch = false;
        fake.fail = true;
        assert!(select_program(&mut fake, 0).is_err());
        let mut frame = program_write_message(3, &fake.slots[2]).unwrap();
        frame[2] = 0;
        frame[4] = 0x67;
        assert_eq!(program_response(&frame, 3).unwrap(), fake.slots[2]);
        assert!(program_response(&frame, 0).is_err());
        frame.pop();
        assert!(program_response(&frame, 3).is_err());
        fake.fail = false;
        let before = fake.slots.clone();
        let ram = fake.ram;
        for invalid in ["", "   ", "12345678901234567", "bad\nname", "é"] {
            fake.log.clear();
            assert!(rename_program(&mut fake, 2, invalid).is_err());
            assert!(fake.log.is_empty());
        }
        rename_program(&mut fake, 2, "1234567890123456").unwrap();
        assert_eq!(program_name(&fake.slots[1]), "1234567890123456");
        rename_program(&mut fake, 2, "Test").unwrap();
        assert_eq!(&fake.slots[1][..16], b"Test\0\0\0\0\0\0\0\0\0\0\0\0");
        assert_eq!(&fake.slots[1][16..], &before[1][16..]);
        assert_eq!(fake.slots[0], before[0]);
        assert_eq!(fake.ram, ram); // stored rename does not overwrite live RAM
        fake.mismatch = true;
        assert!(rename_program(&mut fake, 2, "Other").is_err());
        struct Partial(Fake);
        impl Programs for Partial {
            fn read_slot(&mut self, slot: u8) -> Result<Payload> {
                if slot == 4 {
                    Err("unavailable".into())
                } else {
                    self.0.read_slot(slot)
                }
            }
            fn select_slot(&mut self, slot: u8) -> Result<()> {
                self.0.select_slot(slot)
            }
            fn write_slot(&mut self, slot: u8, payload: &Payload) -> Result<()> {
                self.0.write_slot(slot, payload)
            }
        }
        // Ticket 85: the stored name exactly as saved; unreadable or blank shows the default.
        fake.slots[2][..16].fill(0);
        let listed = program_names(&mut Partial(fake));
        assert_eq!(listed.len(), 8);
        assert_eq!(listed[1], "Program 2 — Test");
        assert_eq!(listed[2], "Program 3");
        assert_eq!(listed[3], "Program 4");
    }

    /// Ticket 14: status lights replace program feedback, hold back feedback changes while
    /// lit, write the feedback back when they end, and are restored on finish.
    #[test]
    fn status_lights_own_feedback_fields_until_released_and_restore_on_finish() {
        struct Device(Arc<Mutex<Payload>>);
        impl Transport for Device {
            fn read(&mut self) -> Result<Payload> {
                Ok(*self.0.lock().unwrap())
            }
            fn write(&mut self, payload: &Payload) -> Result<()> {
                *self.0.lock().unwrap() = *payload;
                Ok(())
            }
        }
        let ram = Arc::new(Mutex::new(payload()));
        let mut controller = Controller::spawn(Device(ram.clone()));
        let fields = || {
            let p = *ram.lock().unwrap();
            (
                p[0x13] as i8 - 4,
                (p[0x1B] as u16) << 7 | p[0x1C] as u16,
                p[0x14] == 1,
            )
        };
        let wait = |want: (i8, u16, bool)| {
            let deadline = Instant::now() + Duration::from_secs(2);
            while fields() != want {
                assert!(Instant::now() < deadline, "{:?} != {want:?}", fields());
                thread::sleep(Duration::from_millis(1));
            }
        };
        let octave = |n| Settings {
            octave: Some(n),
            ..Settings::default()
        };
        controller.set(octave(-1)).unwrap(); // idle feedback
        wait((-1, 120, false));
        let busy = Settings {
            octave: Some(1),
            tempo: Some(240),
            arp: Some(true),
        };
        while controller.verified().is_none() {
            controller.poll().unwrap();
        }
        let verified = controller.verified().unwrap();
        controller.light(&verified, busy).unwrap();
        wait((1, 240, true));
        controller.set(octave(2)).unwrap(); // a pad press while lit: held back
        thread::sleep(Duration::from_millis(50));
        assert_eq!(fields(), (1, 240, true));
        controller.unlight().unwrap(); // all agents idle: the pad's feedback comes back
        wait((2, 120, false));
        controller.light(&verified, busy).unwrap();
        wait((1, 240, true));
        controller.finish().unwrap(); // pause/program change/exit
        assert_eq!(*ram.lock().unwrap(), payload());
    }

    #[test]
    fn follow_identifies_unique_payloads_and_never_restores_across_external_switch() {
        struct Device {
            ram: Arc<Mutex<Payload>>,
            slots: Vec<Payload>,
            writes: Arc<Mutex<Vec<Payload>>>,
        }
        impl Transport for Device {
            fn stored_program(&mut self, slot: u8) -> Result<Payload> {
                Ok(self.slots[slot as usize - 1])
            }
            fn read(&mut self) -> Result<Payload> {
                Ok(*self.ram.lock().unwrap())
            }
            fn write(&mut self, payload: &Payload) -> Result<()> {
                *self.ram.lock().unwrap() = *payload;
                self.writes.lock().unwrap().push(*payload);
                Ok(())
            }
        }
        let slots = (0..8)
            .map(|i| {
                let mut p = payload();
                p[80] = i;
                p
            })
            .collect::<Vec<_>>();
        assert_eq!(identify_program(&slots[2], &slots), Some(2));
        assert_eq!(program_name(&slots[2]), program_name(&slots[3])); // names do not identify a slot
        let mut duplicate = slots.clone();
        duplicate[3] = duplicate[2];
        assert_eq!(identify_program(&slots[2], &duplicate), None);
        let mut unknown = slots[2];
        unknown[81] = 17;
        assert_eq!(identify_program(&unknown, &slots), None);
        let ram = Arc::new(Mutex::new(slots[2]));
        let writes = Arc::new(Mutex::new(Vec::new()));
        let mut controller = Controller::spawn_worker(
            Device {
                ram: ram.clone(),
                slots: slots.clone(),
                writes: writes.clone(),
            },
            None,
            true,
            None,
        );
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            controller.poll().unwrap();
            if let Some(ProgramObservation::Detected { context, .. }) = controller.program.take() {
                assert_eq!(context, Some(2));
                break;
            }
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        }
        assert!(writes.lock().unwrap().is_empty()); // detection never selects/writes hardware
        controller
            .set(Settings {
                octave: Some(1),
                ..Settings::default()
            })
            .unwrap();
        while writes.lock().unwrap().is_empty() {
            controller.poll().unwrap();
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        }
        thread::sleep(Duration::from_millis(300));
        controller.poll().unwrap();
        assert!(
            controller.program.is_none(),
            "own feedback must not look like a physical switch"
        );
        *ram.lock().unwrap() = slots[0]; // user selected Program 1 on hardware, with feedback owned in 3
        loop {
            controller.poll().unwrap();
            if matches!(controller.program.take(), Some(ProgramObservation::Changed)) {
                break;
            }
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        }
        // Even a late old-context update cannot write after the monitor observed the switch.
        controller
            .set(Settings {
                octave: Some(2),
                ..Settings::default()
            })
            .unwrap();
        // v9 ticket 131: nor does a crash then call its lights restored.
        assert_eq!(
            controller.finish_after_crash(),
            "the Akai's lights aren't confirmed: its program changed or it stopped answering"
        );
        assert_eq!(*ram.lock().unwrap(), slots[0]);
        assert_eq!(
            writes.lock().unwrap().len(),
            1,
            "no old-context restoration or queued write"
        );
    }

    /// v9 ticket 132: the worker crashed. What it wrote goes back once, when the Akai still
    /// holds exactly that (or what was there before a write that never landed); anything else
    /// is left alone and called unconfirmed.
    #[test]
    fn a_crashed_worker_restores_only_what_it_is_sure_of() {
        type Lands = fn(&mut Payload, &Payload);
        struct Device {
            ram: Arc<Mutex<Payload>>,
            writes: Arc<Mutex<usize>>,
            /// These writes land like this and crash; any later one is a good one.
            crashes: Vec<Lands>,
        }
        impl Transport for Device {
            fn read(&mut self) -> Result<Payload> {
                Ok(*self.ram.lock().unwrap())
            }
            fn write(&mut self, payload: &Payload) -> Result<()> {
                let crash = (!self.crashes.is_empty()).then(|| self.crashes.remove(0));
                crash.unwrap_or(|ram, next| *ram = *next)(&mut self.ram.lock().unwrap(), payload);
                *self.writes.lock().unwrap() += 1;
                assert!(crash.is_none(), "a bug in the middle of a write");
                Ok(())
            }
        }
        const RESTORED: &str = "the Akai's lights restored and read back";
        const UNSURE: &str = "the Akai's lights aren't confirmed: controller I/O: ";
        let whole: Lands = |ram, next| *ram = *next;
        let never: Lands = |_, _| ();
        let torn: Lands = |ram, next| ram[0x13] = next[0x13];
        let other = |ram: &mut Payload| ram[80] ^= 1; // another program picked on the Akai
        let octave = |ram: &mut Payload| ram[0x13] = 7; // a field VibeConsole owns
        let arp = |ram: &mut Payload| ram[0x14] ^= 1; // one it doesn't
        type Change = fn(&mut Payload);
        type Case = (
            &'static str,
            Vec<Lands>,
            Option<Change>,
            &'static str,
            usize,
        );
        let cases: [Case; 8] = [
            ("between writes", vec![], None, RESTORED, 2),
            ("the write landed", vec![whole], None, RESTORED, 2),
            ("the write never landed", vec![never], None, RESTORED, 1),
            ("half of it landed", vec![torn], None, UNSURE, 1),
            ("another program", vec![], Some(other), UNSURE, 1),
            ("its octave changed", vec![], Some(octave), UNSURE, 1),
            ("its arpeggiator changed", vec![], Some(arp), UNSURE, 1),
            (
                "the restore crashes too",
                vec![whole, never],
                None,
                UNSURE,
                2,
            ),
        ];
        for (name, crashes, change, says, wrote) in cases {
            let (ram, writes) = (Arc::new(Mutex::new(payload())), Arc::default());
            let between = crashes.is_empty();
            let mut controller = Controller::spawn(Device {
                ram: Arc::clone(&ram),
                writes: Arc::clone(&writes),
                crashes,
            });
            controller
                .set(Settings {
                    octave: Some(2),
                    tempo: Some(90),
                    arp: None,
                })
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(2);
            while *writes.lock().unwrap() == 0 {
                assert!(Instant::now() < deadline, "{name}");
                thread::sleep(Duration::from_millis(1));
            }
            if between {
                while !controller.status.starts_with("Read-back verified") {
                    controller.poll().unwrap();
                    assert!(Instant::now() < deadline, "{name}");
                    thread::sleep(Duration::from_millis(1));
                }
                controller.ask_crash();
            }
            // It waits for its caller, who lets the held keys go first.
            thread::sleep(Duration::from_millis(20));
            assert_eq!(*writes.lock().unwrap(), 1, "{name}: too early");
            if let Some(change) = change {
                change(&mut ram.lock().unwrap());
            }
            let found = *ram.lock().unwrap();
            let said = controller.finish_after_crash();
            assert!(said.starts_with(says), "{name}: {said}");
            assert_eq!(*writes.lock().unwrap(), wrote, "{name}");
            let left = if says == RESTORED { payload() } else { found };
            assert_eq!(*ram.lock().unwrap(), left, "{name}");
        }
    }

    /// v7.7 ticket 270: RAM that differs from exactly one stored program only in the fields
    /// VibeConsole writes (octave, arpeggiator, tempo) gets that program selected once, read
    /// back, and is adopted only on an exact match; any other difference, or two candidates,
    /// writes nothing.
    #[test]
    fn follow_reloads_a_program_that_differs_only_in_its_own_fields() {
        struct Device {
            ram: Arc<Mutex<Payload>>,
            slots: Vec<Payload>,
            selects: Arc<Mutex<Vec<u8>>>,
        }
        impl Transport for Device {
            fn stored_program(&mut self, slot: u8) -> Result<Payload> {
                Ok(self.slots[slot as usize - 1])
            }
            fn select_stored(&mut self, slot: u8) -> Result<()> {
                self.selects.lock().unwrap().push(slot);
                *self.ram.lock().unwrap() = self.slots[slot as usize - 1];
                Ok(())
            }
            fn read(&mut self) -> Result<Payload> {
                Ok(*self.ram.lock().unwrap())
            }
            fn write(&mut self, payload: &Payload) -> Result<()> {
                *self.ram.lock().unwrap() = *payload;
                Ok(())
            }
        }
        let slots = (0..8)
            .map(|i| {
                let mut p = payload();
                p[80] = i;
                p
            })
            .collect::<Vec<_>>();
        let detect = |ram: Payload, slots: Vec<Payload>| {
            let selects = Arc::new(Mutex::new(Vec::new()));
            let mut controller = Controller::spawn_worker(
                Device {
                    ram: Arc::new(Mutex::new(ram)),
                    slots,
                    selects: selects.clone(),
                },
                None,
                true,
                None,
            );
            let deadline = Instant::now() + Duration::from_secs(2);
            let context = loop {
                controller.poll().unwrap();
                if let Some(ProgramObservation::Detected { context, .. }) =
                    controller.program.take()
                {
                    break context;
                }
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(1));
            };
            controller.finish().unwrap();
            let selects = selects.lock().unwrap().clone();
            (context, selects)
        };
        // Program 2 with the arpeggiator and octave VibeConsole left on: reloaded, adopted.
        let mut lit = slots[1];
        lit[0x14] = 1 - lit[0x14].min(1);
        lit[0x13] = 7;
        assert_eq!(detect(lit, slots.clone()), (Some(1), vec![2]));
        // Another field differs too: nothing written, not detected.
        let mut other = lit;
        other[81] = 17;
        assert_eq!(detect(other, slots.clone()), (None, vec![]));
        // Two programs match outside those fields: nothing written.
        let mut twins = slots.clone();
        twins[3] = twins[1];
        twins[3][0x1C] = 99;
        assert_eq!(detect(lit, twins), (None, vec![]));
    }

    #[test]
    fn follow_refuses_unavailable_stored_programs_without_any_write() {
        struct Missing;
        impl Transport for Missing {
            fn read(&mut self) -> Result<Payload> {
                panic!("missing stored programs must stop startup")
            }
            fn write(&mut self, _: &Payload) -> Result<()> {
                panic!("must not write")
            }
        }
        let mut controller = Controller::spawn_worker(Missing, None, true, None);
        let deadline = Instant::now() + Duration::from_secs(1);
        while controller.poll().is_ok() {
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        assert!(controller.baseline.is_none());
        assert!(controller.program.is_none());
        controller.finish().unwrap();
    }

    #[test]
    fn controller_rejects_ram_that_changed_after_verified_program_selection() {
        let expected = payload();
        let mut changed = expected;
        changed[80] = 1;
        let mut controller = Controller::spawn_verified(
            Fake {
                payload: changed,
                writes: Vec::new(),
                fail: false,
            },
            Some(expected),
        );
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            if controller.poll().is_err() {
                break;
            }
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        assert!(controller.status.contains("select /prog-select again"));
        assert!(controller.baseline.is_none());
        controller.finish().unwrap();
    }

    #[test]
    fn failed_snapshot_and_readback_are_reported_without_claiming_restoration() {
        struct Unavailable;
        impl Transport for Unavailable {
            fn read(&mut self) -> Result<Payload> {
                Err("query timed out".into())
            }
            fn write(&mut self, _: &Payload) -> Result<()> {
                panic!("invalid snapshot must never write")
            }
        }
        let mut controller = Controller::spawn(Unavailable);
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            if controller.poll().is_err() {
                break;
            }
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        assert!(controller.baseline.is_none());
        assert!(controller.status.contains("no update sent"));
        controller.finish().unwrap();
        struct Mismatch(Fake);
        impl Transport for Mismatch {
            fn read(&mut self) -> Result<Payload> {
                self.0.read()
            }
            fn write(&mut self, p: &Payload) -> Result<()> {
                self.0.write(p)?;
                self.0.payload[100] ^= 1;
                Ok(())
            }
        }
        let mut transport = Mismatch(Fake {
            payload: payload(),
            writes: Vec::new(),
            fail: false,
        });
        let mut owned = Owned::new(payload());
        assert!(
            apply(
                &mut transport,
                &mut owned,
                Settings {
                    octave: Some(1),
                    ..Settings::default()
                },
                || true,
                &mut |_| {}
            )
            .is_err()
        );
        assert!(
            apply(
                &mut transport,
                &mut owned,
                Settings::default(),
                || true,
                &mut |_| {}
            )
            .is_err()
        );
        assert!(owned.uncertain); // a failed restoration readback cannot clear the ownership record
    }

    #[test]
    fn latest_owner_tempo_fallback_relative_octave_and_coupled_arpeggiator() {
        use crate::{Control, mappings::Mapping};
        let a = Control::from_note(10, 36).unwrap();
        let b = Control::from_note(10, 44).unwrap();
        let c = Control::from_note(10, 37).unwrap();
        let mut first = Mapping::new(a, "Shift", "hold").unwrap();
        first.feedback = Feedback {
            octave: Some(Octave::Offset(1)),
            tempo: Some(50),
            arp: Some(true),
        };
        let mut second = Mapping::new(b, "Ctrl", "toggle").unwrap();
        second.feedback = Feedback {
            octave: Some(Octave::Absolute(-1)),
            tempo: Some(240),
            arp: Some(true),
        };
        let mut off = Mapping::new(c, "Alt", "hold").unwrap();
        off.feedback.arp = Some(false);
        let idle = Settings {
            tempo: Some(120),
            arp: Some(true),
            ..Settings::default()
        };
        let mut resolver = Resolver::new(
            &[first.clone(), second, off],
            State {
                octave: 0,
                tempo: 120,
                arp: false,
            },
            idle,
        )
        .unwrap();
        let mut recorded = vec![resolver.clear().unwrap().unwrap().tempo.unwrap()];
        for (pad, active) in [(a, true), (b, true), (b, false), (a, false)] {
            recorded.push(
                resolver
                    .transition(pad, active)
                    .unwrap()
                    .unwrap()
                    .tempo
                    .unwrap(),
            );
        }
        assert_eq!(recorded, [120, 50, 240, 50, 120]);
        assert_eq!(
            resolver.transition(a, true).unwrap().unwrap().octave,
            Some(1)
        );
        assert!(resolver.transition(a, true).unwrap().is_none()); // duplicate request yields no changed write
        assert_eq!(resolver.transition(c, true).unwrap(), None); // active tempo still forces On
        assert_eq!(
            resolver.transition(a, false).unwrap().unwrap().arp,
            Some(false)
        );
        assert_eq!(resolver.clear().unwrap().unwrap(), idle);
        // v7.9 ticket 41: a button-device key never owns the Akai's lights.
        let key = crate::Control::key(0, 71);
        assert_eq!(resolver.transition(key, true).unwrap(), None);
        assert_eq!(resolver.transition(key, false).unwrap(), None);
        let mut boundary = Resolver::new(
            &[first],
            State {
                octave: 4,
                tempo: 120,
                arp: false,
            },
            Settings::default(),
        )
        .unwrap();
        assert!(boundary.transition(a, true).is_err());
        assert_eq!(boundary.clear().unwrap().unwrap(), Settings::default());
    }

    #[test]
    fn pending_hardware_query_does_not_delay_key_release() {
        use crate::{Control, Event, ReleaseType, keyboard::Keyboard, mappings::Mapping};
        struct Waiting {
            fake: Fake,
            reads: usize,
            entered: mpsc::Sender<()>,
            permit: mpsc::Receiver<()>,
        }
        impl Transport for Waiting {
            fn read(&mut self) -> Result<Payload> {
                self.reads += 1;
                if self.reads == 2 {
                    self.entered.send(())?;
                    self.permit.recv_timeout(Duration::from_secs(2))?;
                }
                self.fake.read()
            }
            fn write(&mut self, payload: &Payload) -> Result<()> {
                self.fake.write(payload)
            }
        }
        let (entered, incoming) = mpsc::channel();
        let (permit, release) = mpsc::channel();
        let mut controller = Controller::spawn(Waiting {
            fake: Fake {
                payload: payload(),
                writes: Vec::new(),
                fail: false,
            },
            reads: 0,
            entered,
            permit: release,
        });
        controller
            .set(Settings {
                tempo: Some(50),
                arp: Some(true),
                ..Settings::default()
            })
            .unwrap();
        incoming.recv_timeout(Duration::from_secs(1)).unwrap();
        let a = Control::from_note(10, 36).unwrap();
        let mut keyboard = Keyboard::new(&[Mapping::new(a, "Shift", "hold").unwrap()]).unwrap();
        let mut events = Vec::new();
        let mut emit = |key, down| {
            events.push((key, down));
            Ok(())
        };
        keyboard.observe(Event::Press(a), &mut emit).unwrap();
        keyboard
            .observe(Event::Release(a, ReleaseType::NoteOff), &mut emit)
            .unwrap();
        assert_eq!(
            events,
            [
                (crate::key::Key::KEY_LEFTSHIFT, true),
                (crate::key::Key::KEY_LEFTSHIFT, false)
            ]
        );
        permit.send(()).unwrap();
        controller.finish().unwrap();
    }

    #[test]
    fn protocol_preserves_unrelated_fields_rejects_bad_frames_and_restores_owned_fields() {
        let p = payload();
        let mut frame = write_message(&p).unwrap();
        frame[2] = 0;
        frame[4] = 0x67;
        assert_eq!(response(&frame).unwrap(), p);
        for index in [0, 1, 2, 3, 4, 5, 6, 7, 253] {
            let mut bad = frame.clone();
            bad[index] ^= 1;
            assert!(response(&bad).is_err());
        }
        assert!(response(&frame[..253]).is_err());
        let mut oversized = frame.clone();
        oversized.push(0);
        assert!(response(&oversized).is_err());
        let mut bad = frame.clone();
        bad[50] = 128;
        assert!(response(&bad).is_err());
        let mut hardware = Fake {
            payload: p,
            writes: Vec::new(),
            fail: false,
        };
        let mut owned = Owned::new(p);
        let mut reports = Vec::new();
        hardware.payload[100] = 7;
        assert!(
            owned
                .prepare(hardware.payload, Settings::default())
                .is_err()
        );
        hardware.payload[100] = p[100];
        apply(
            &mut hardware,
            &mut owned,
            Settings {
                octave: Some(1),
                tempo: Some(50),
                arp: Some(true),
            },
            || true,
            &mut |s| reports.push(s),
        )
        .unwrap();
        assert_eq!(hardware.payload[100], p[100]);
        assert_eq!(
            State::read(&hardware.payload).unwrap(),
            State {
                octave: 1,
                tempo: 50,
                arp: true
            }
        );
        hardware.payload[101] = 9;
        assert!(
            owned
                .prepare(hardware.payload, Settings::default())
                .is_err()
        );
        hardware.payload[101] = p[101];
        apply(
            &mut hardware,
            &mut owned,
            Settings::default(),
            || true,
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(
            State::read(&hardware.payload).unwrap(),
            State::read(&p).unwrap()
        );
        assert_eq!(hardware.payload[100], p[100]);
        assert_eq!(hardware.payload[101], p[101]);
        assert!(reports.iter().any(|s| s.starts_with("Sent")));
        assert!(reports.iter().any(|s| s.starts_with("Read-back")));
        apply(
            &mut hardware,
            &mut owned,
            Settings {
                octave: Some(-1),
                ..Settings::default()
            },
            || true,
            &mut |_| {},
        )
        .unwrap();
        hardware.payload[0x13] = 6;
        assert!(
            apply(
                &mut hardware,
                &mut owned,
                Settings::default(),
                || true,
                &mut |_| {}
            )
            .is_err()
        );
        assert_eq!(hardware.payload[0x13], 6);

        assert!(
            Settings {
                octave: Some(5),
                ..Settings::default()
            }
            .validate()
            .is_err()
        );
        let mut hardware2 = Fake {
            payload: p,
            writes: Vec::new(),
            fail: false,
        };
        let mut owned2 = Owned::new(p);
        hardware2.payload[0x1C] = 100; // tempo is not owned by an octave-only update
        apply(
            &mut hardware2,
            &mut owned2,
            Settings {
                octave: Some(1),
                ..Settings::default()
            },
            || true,
            &mut |_| {},
        )
        .unwrap();
        apply(
            &mut hardware2,
            &mut owned2,
            Settings::default(),
            || true,
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(hardware2.payload[0x1C], 100);
        hardware2.fail = true;
        assert!(
            apply(
                &mut hardware2,
                &mut owned2,
                Settings {
                    octave: Some(1),
                    ..Settings::default()
                },
                || true,
                &mut |_| {}
            )
            .is_err()
        );
        apply(
            &mut hardware2,
            &mut owned2,
            Settings::default(),
            || true,
            &mut |_| {},
        )
        .unwrap();
        assert!(!owned2.mask.iter().any(|v| *v));
        let before = hardware.writes.len();
        let snapshot = hardware.payload;
        apply(
            &mut hardware,
            &mut Owned::new(snapshot),
            Settings {
                octave: Some(-1),
                ..Settings::default()
            },
            || false,
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(hardware.writes.len(), before);
    }
}

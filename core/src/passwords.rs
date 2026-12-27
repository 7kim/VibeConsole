//! v9 ticket 01: saved passwords. The password lives in the system's own store (Secret Service,
//! Credential Manager or Keychain, through `keyring`), or varlock gives it (v9 ticket 27); the
//! config holds its name and the windows it may be typed into. Nothing here prints a password, its keys or its length.
use crate::Result;
use crate::actions::{Action, Step};
use crate::config::place::{at, clash};
use crate::key::Key;
use crate::mappings::{self, Config};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// What the store's and this module's errors name.
const STAGE: crate::Stage = crate::Stage::PasswordStore;
/// A password typed by keys is offered for the move from this many characters on.
const MIN_SPELLED: usize = 6;
/// PBKDF2-HMAC-SHA256 rounds for a new PIN (kept beside its hash, so it can grow later).
/// Tests use few: an unoptimized build takes seconds for the real number.
const ROUNDS: u32 = match cfg!(any(test, feature = "fakes")) {
    true => 100,
    false => 600_000,
};
/// Controller presses in a PIN. Fixed, so the last press submits it on any controller.
pub const PIN_PRESSES: usize = 6;
/// The longest wait after wrong PINs, in seconds.
const MAX_WAIT: u64 = 3600;

/// A password in memory. Its Debug never shows it.
#[derive(Clone, Eq, PartialEq)]
pub struct Secret(String);
impl Secret {
    pub fn new(text: String) -> Self {
        Self(text)
    }
}
impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(hidden)")
    }
}

/// A saved password as the config holds it: its name and the apps (desktop IDs) whose
/// windows it may be typed into. With `varlock` (v9 ticket 27) it isn't in the store: varlock
/// gives the item of that name at each press.
#[derive(Clone, Debug, serde::Deserialize, Eq, PartialEq, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct SavedPassword {
    pub name: String,
    pub apps: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub varlock: Option<String>,
}
pub fn validate(passwords: &[SavedPassword]) -> Result<()> {
    for (i, password) in passwords.iter().enumerate() {
        let SavedPassword {
            name,
            apps,
            varlock,
        } = password;
        let field = format!("[{i}].name");
        if !mappings::simple_name(name) {
            let what = "a saved password's name is letters, digits, ., - and _";
            return Err(at(field)(what));
        }
        if let Some(first) = passwords[..i].iter().position(|p| p.name == *name) {
            let what = format!("saved password {name} exists twice");
            return Err(clash(format!("[{first}].name"), field, what));
        }
        if apps.is_empty() {
            let what = format!("saved password {name} needs an allowed window");
            return Err(at(format!("[{i}].apps"))(what));
        }
        if let Some(bad) = apps.iter().position(|a| !mappings::valid_app_id(a)) {
            let what = format!("saved password {name}: invalid app ID {:?}", apps[bad]);
            return Err(at(format!("[{i}].apps[{bad}]"))(what));
        }
        if (varlock.as_ref()).is_some_and(|item| !crate::varlock::valid_item(item)) {
            let what = format!("saved password {name}: a varlock item is letters, digits and _");
            return Err(at(format!("[{i}].varlock"))(what));
        }
    }
    Ok(())
}

/// Where passwords and the PIN's hash are kept. `set` and `delete` either happen or fail whole.
pub trait Store: Send + Sync {
    fn get(&self, key: &str) -> Result<Option<String>>;
    fn set(&self, key: &str, value: &str) -> Result<()>;
    fn delete(&self, key: &str) -> Result<()>;
}
/// The system's store. With none available every call fails; nothing is written elsewhere.
struct System;
impl System {
    fn entry(key: &str) -> Result<keyring::Entry> {
        keyring::Entry::new("vibeconsole", key).map_err(Self::error)
    }
    /// Never the error's own text for a value it carries (`BadEncoding` holds the bytes).
    fn error(error: keyring::Error) -> Box<dyn std::error::Error> {
        use keyring::Error;
        match error {
            Error::NoDefaultStore => format!(
                "{STAGE}: unavailable: no system password store answers (GNOME Keyring or KDE Wallet); start one, then restart VibeConsole"
            ),
            Error::NoStorageAccess(e) => format!("{STAGE}: locked or refused: {e}"),
            Error::PlatformFailure(e) => format!("{STAGE}: {e}"),
            _ => format!("{STAGE}: the saved entry can't be used"),
        }
        .into()
    }
}
impl Store for System {
    fn get(&self, key: &str) -> Result<Option<String>> {
        match Self::entry(key)?.get_password() {
            Ok(value) => Ok(Some(value)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(Self::error(error)),
        }
    }
    fn set(&self, key: &str, value: &str) -> Result<()> {
        Self::entry(key)?.set_password(value).map_err(Self::error)
    }
    fn delete(&self, key: &str) -> Result<()> {
        match Self::entry(key)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(Self::error(error)),
        }
    }
}
/// In memory only: an emulated run's store (never the user's own), and the tests'.
#[derive(Default)]
pub struct Memory(Mutex<std::collections::BTreeMap<String, String>>);
impl Store for Memory {
    fn get(&self, key: &str) -> Result<Option<String>> {
        Ok(self.0.lock().unwrap().get(key).cloned())
    }
    fn set(&self, key: &str, value: &str) -> Result<()> {
        self.0.lock().unwrap().insert(key.into(), value.into());
        Ok(())
    }
    fn delete(&self, key: &str) -> Result<()> {
        self.0.lock().unwrap().remove(key);
        Ok(())
    }
}
/// The system's store; an emulated run and the tests never reach the user's own.
pub fn system_store() -> Arc<dyn Store> {
    match crate::emulated().is_some() || cfg!(any(test, feature = "fakes")) {
        true => Arc::new(Memory::default()),
        false => Arc::new(System),
    }
}

const PIN: &str = "pin";
fn key(name: &str) -> String {
    format!("password:{name}")
}
pub fn read(store: &dyn Store, name: &str) -> Result<Secret> {
    store.get(&key(name))?.map(Secret).ok_or_else(|| {
        format!("{STAGE}: {name} isn't in the password store; set it again in 8 System › Saved passwords").into()
    })
}
/// The names written, listed in the store itself: an undone config may no longer name one that
/// a forgotten PIN must still take with it.
const NAMES: &str = "names";
fn names(store: &dyn Store) -> Result<BTreeSet<String>> {
    let saved = store.get(NAMES)?.unwrap_or_default();
    Ok(saved.lines().map(str::to_owned).collect())
}
fn set_names(store: &dyn Store, names: &BTreeSet<String>) -> Result<()> {
    let names = names.iter().map(String::as_str).collect::<Vec<_>>();
    store.set(NAMES, &names.join("\n"))
}
pub fn write(store: &dyn Store, name: &str, secret: &Secret) -> Result<()> {
    let mut names = names(store)?;
    if names.insert(name.into()) {
        set_names(store, &names)?; // first: a password is never in the store unlisted
    }
    store.set(&key(name), &secret.0)
}
/// v9 ticket 27: what the store holds for a password varlock gives: the item the PIN's owner
/// chose. Forgetting the PIN takes it too, so an old entry put back by Undo types nothing. The
/// new line keeps it from ever being typed itself.
fn choice(item: &str) -> String {
    format!("varlock\n{item}")
}
/// Whether an item was ever chosen here ("used"), and whether the PIN was forgotten since
/// ("proof"). Kept for good, so deleting the password first changes nothing.
const VARLOCK: &str = "varlock";
pub fn choose_item(store: &dyn Store, name: &str, item: &str) -> Result<()> {
    if store.get(VARLOCK)?.is_none() {
        store.set(VARLOCK, "used")?;
    }
    write(store, name, &Secret(choice(item)))
}
pub fn item_chosen(store: &dyn Store, name: &str, item: &str) -> Result<()> {
    match store.get(&key(name))? {
        Some(saved) if saved == choice(item) => Ok(()),
        _ => Err(format!("{STAGE}: {name}'s varlock item {item} isn't confirmed with your PIN; choose it again in 8 System › Saved passwords").into()),
    }
}
/// Whether a new varlock item must be shown to be the user's own by typing it: a PIN was
/// forgotten, and varlock, unlike the store, still has every password.
pub fn items_need_proof(store: &dyn Store) -> Result<bool> {
    Ok(store.get(VARLOCK)?.is_some_and(|v| v != "used"))
}
pub fn forget(store: &dyn Store, name: &str) -> Result<()> {
    store.delete(&key(name))?;
    let mut names = names(store)?;
    match names.remove(name) {
        true => set_names(store, &names),
        false => Ok(()),
    }
}
/// Every password ever written, then the PIN: a refusal halfway keeps the PIN in front of
/// the rest.
pub fn forget_all(store: &dyn Store) -> Result<()> {
    if store.get(VARLOCK)?.is_some() {
        store.set(VARLOCK, "proof")?; // first: a refusal halfway must not lose it
    }
    for name in names(store)? {
        store.delete(&key(&name))?;
    }
    store.delete(NAMES)?;
    forget_pin(store)
}

fn hash(pin: &str, salt: &[u8], rounds: u32) -> Result<[u8; 32]> {
    let mut out = [0; 32];
    pbkdf2::pbkdf2::<pbkdf2::hmac::Hmac<sha2::Sha256>>(pin.as_bytes(), salt, rounds, &mut out)
        .map_err(|_| "validation: the PIN couldn't be hashed")?;
    Ok(out)
}
/// The PIN as stored: a salted slow hash, the wrong tries so far and when the next may come.
struct Pin {
    rounds: u32,
    salt: Vec<u8>,
    hash: Vec<u8>,
    wrong: u32,
    until: u64,
}
impl Pin {
    fn load(store: &dyn Store) -> Result<Option<Self>> {
        let Some(text) = store.get(PIN)? else {
            return Ok(None);
        };
        let bytes = |v: &Value| {
            (v.as_array()?.iter())
                .map(|b| b.as_u64()?.try_into().ok())
                .collect::<Option<Vec<u8>>>()
        };
        let parsed = serde_json::from_str::<Value>(&text).ok().and_then(|v| {
            Some(Self {
                rounds: v["rounds"].as_u64()?.try_into().ok().filter(|r| *r > 0)?,
                salt: bytes(&v["salt"])?,
                hash: bytes(&v["hash"])?,
                wrong: v["wrong"].as_u64()?.try_into().ok()?,
                until: v["until"].as_u64()?,
            })
        });
        parsed.map(Some).ok_or_else(|| {
            format!("{STAGE}: the saved PIN can't be read; forget it in 8 System › Saved passwords")
                .into()
        })
    }
    fn save(&self, store: &dyn Store) -> Result<()> {
        let value = json!({
            "rounds": self.rounds, "salt": self.salt, "hash": self.hash,
            "wrong": self.wrong, "until": self.until,
        });
        store.set(PIN, &value.to_string())
    }
    /// Seconds still to wait; never more than this many wrong tries earn, so a clock that
    /// was set back doesn't lock the user out.
    fn wait(&self, now: u64) -> u64 {
        self.until.saturating_sub(now).min(wait_after(self.wrong))
    }
}
/// 5 s after the first wrong PIN, twice as long after each next one, at most an hour.
fn wait_after(wrong: u32) -> u64 {
    match wrong {
        0 => 0,
        n => 5u64.saturating_mul(1 << (n - 1).min(20)).min(MAX_WAIT),
    }
}
pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}
pub fn has_pin(store: &dyn Store) -> Result<bool> {
    Ok(store.get(PIN)?.is_some())
}
pub fn forget_pin(store: &dyn Store) -> Result<()> {
    store.delete(PIN)
}
pub fn set_pin(store: &dyn Store, pin: &str) -> Result<()> {
    let mut salt = vec![0; 16];
    getrandom::fill(&mut salt).map_err(|e| format!("validation: no random salt: {e}"))?;
    Pin {
        rounds: ROUNDS,
        hash: hash(pin, &salt, ROUNDS)?.to_vec(),
        salt,
        wrong: 0,
        until: 0,
    }
    .save(store)
}
/// Whether a PIN may be entered now; the error says why not (none set, or still waiting).
pub fn pin_ready(store: &dyn Store, now: u64) -> Result<()> {
    let pin = Pin::load(store)?
        .ok_or("validation: no PIN is set; set one in 8 System › Saved passwords")?;
    match pin.wait(now) {
        0 => Ok(()),
        s => Err(format!("validation: wrong PIN before; try again in {s} s").into()),
    }
}
/// Checks the PIN. The try is counted before the hash is compared, so stopping VibeConsole
/// in between doesn't give a free one.
pub fn check_pin(store: &dyn Store, entered: &str, now: u64) -> Result<()> {
    // One try at a time: a check left running by a pause can't undo the next one's count.
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    pin_ready(store, now)?;
    let mut pin = Pin::load(store)?.ok_or("validation: no PIN is set")?;
    pin.wrong = pin.wrong.saturating_add(1);
    pin.until = now.saturating_add(wait_after(pin.wrong));
    pin.save(store)?;
    let given = hash(entered, &pin.salt, pin.rounds)?;
    let differs = (given.iter().zip(&pin.hash)).fold(0, |d, (a, b)| d | (a ^ b));
    if pin.hash.len() != given.len() || differs != 0 {
        return Err(format!(
            "validation: wrong PIN; try again in {} s",
            wait_after(pin.wrong)
        )
        .into());
    }
    (pin.wrong, pin.until) = (0, 0);
    pin.save(store)
}

/// What each key types on a keyboard layout VibeConsole knows: (character, Shift, key).
/// ponytail: `mappings::shift_symbols`' five layouts, without AltGr; read xkb's symbols files
/// if more are needed.
pub struct Layout {
    name: String,
    keys: Vec<(char, bool, Key)>,
}
impl Layout {
    /// `name` is the desktop's layout (`mappings::xkb_layout`); None: it couldn't be read.
    pub fn new(name: Option<&str>) -> Result<Self> {
        let name = name.ok_or("validation: unavailable: the keyboard layout couldn't be read")?;
        let symbols = mappings::shift_symbols(name).ok_or_else(|| {
            format!("validation: unavailable: VibeConsole can't type passwords on the {name} keyboard layout yet")
        })?;
        let mut keys = vec![(' ', false, Key::KEY_SPACE)];
        for c in 'a'..='z' {
            let at = match (name, c) {
                ("de", 'y') => 'z',
                ("de", 'z') => 'y',
                _ => c,
            };
            let code = crate::keyboard::key_code(&at.to_string())?;
            keys.extend([(c, false, code), (c.to_ascii_uppercase(), true, code)]);
        }
        for (digit, symbol) in "1234567890".chars().zip(symbols) {
            let code = crate::keyboard::key_code(&digit.to_string())?;
            keys.push((digit, false, code));
            keys.extend(symbol.chars().map(|s| (s, true, code)));
        }
        use Key as K;
        let pairs: &[(char, char, Key)] = match name {
            "us" => &[
                ('-', '_', K::KEY_MINUS),
                ('=', '+', K::KEY_EQUAL),
                ('[', '{', K::KEY_LEFTBRACE),
                (']', '}', K::KEY_RIGHTBRACE),
                ('\\', '|', K::KEY_BACKSLASH),
                (';', ':', K::KEY_SEMICOLON),
                ('\'', '"', K::KEY_APOSTROPHE),
                ('`', '~', K::KEY_GRAVE),
                (',', '<', K::KEY_COMMA),
                ('.', '>', K::KEY_DOT),
                ('/', '?', K::KEY_SLASH),
            ],
            "gb" => &[
                ('-', '_', K::KEY_MINUS),
                ('=', '+', K::KEY_EQUAL),
                ('[', '{', K::KEY_LEFTBRACE),
                (']', '}', K::KEY_RIGHTBRACE),
                ('#', '~', K::KEY_BACKSLASH),
                (';', ':', K::KEY_SEMICOLON),
                ('\'', '@', K::KEY_APOSTROPHE),
                ('\\', '|', K::KEY_102ND),
                (',', '<', K::KEY_COMMA),
                ('.', '>', K::KEY_DOT),
                ('/', '?', K::KEY_SLASH),
            ],
            "de" => &[
                (',', ';', K::KEY_COMMA),
                ('.', ':', K::KEY_DOT),
                ('-', '_', K::KEY_SLASH),
                ('+', '*', K::KEY_RIGHTBRACE),
                ('#', '\'', K::KEY_BACKSLASH),
                ('<', '>', K::KEY_102ND),
            ],
            // Spanish and Italian.
            _ => &[
                (',', ';', K::KEY_COMMA),
                ('.', ':', K::KEY_DOT),
                ('-', '_', K::KEY_SLASH),
                ('+', '*', K::KEY_RIGHTBRACE),
                ('\'', '?', K::KEY_MINUS),
                ('<', '>', K::KEY_102ND),
            ],
        };
        for &(plain, shifted, code) in pairs {
            keys.extend([(plain, false, code), (shifted, true, code)]);
        }
        Ok(Self {
            name: name.into(),
            keys,
        })
    }
    /// The layout the desktop reports: `gsettings get org.gnome.desktop.input-sources
    /// sources`' output. With several input sources it doesn't say which one is on, so none
    /// is guessed.
    pub fn reported(sources: Option<&str>) -> Result<Self> {
        if sources.is_some_and(|out| out.matches("('").count() > 1) {
            return Err("validation: more than one keyboard layout is set up, and the desktop doesn't say which one is on; keep one in Settings › Keyboard".into());
        }
        Self::new(sources.and_then(mappings::xkb_layout).as_deref())
    }
    /// What a shortcut's keys type, Shift or none held; None when any key types nothing known.
    pub fn typed(&self, keys: &[String]) -> Option<String> {
        let is_shift = |k: &str| matches!(k, "Shift" | "RightShift");
        let shift = keys.iter().any(|k| is_shift(k));
        (keys.iter().filter(|k| !is_shift(k)))
            .map(|name| {
                let code = crate::keyboard::key_code(name).ok()?;
                (self.keys.iter())
                    .find(|(_, s, k)| *s == shift && *k == code)
                    .map(|(c, _, _)| *c)
            })
            .collect()
    }
    /// The keys that type `secret`, or an error that says only that it can't be typed. With
    /// Caps Lock on (`caps`), Shift is swapped for the letters: the desktop swaps them back,
    /// and leaves digits and signs alone.
    pub fn strokes(&self, secret: &Secret, caps: bool) -> Result<Vec<(bool, Key)>> {
        (secret.0.chars())
            .map(|c| {
                let &(_, shift, code) = self.keys.iter().find(|(k, _, _)| *k == c)?;
                Some((shift != (caps && c.is_alphabetic()), code))
            })
            .collect::<Option<Vec<_>>>()
            .filter(|strokes| !strokes.is_empty())
            .ok_or_else(|| {
                format!(
                    "validation: the password has a character VibeConsole can't type on the {} keyboard layout",
                    self.name
                )
                .into()
            })
    }
}

/// Text a step sequence types key by key, and whether it ends with Enter.
#[derive(Debug, Eq, PartialEq)]
pub struct Spelled {
    pub text: Secret,
    enter: bool,
}
type Library = [(String, Vec<Step>)];
/// What `steps` type (`run:` steps expanded, waits skipped, several characters in one chord as
/// fast typing is recorded): Enter is a newline, and a step that does anything else a NUL.
fn typed(steps: &[Step], library: &Library, layout: &Layout) -> String {
    fn add(steps: &[Step], library: &Library, layout: &Layout, depth: usize, out: &mut String) {
        for step in steps {
            let inner = match step {
                Step::Run(name) if depth < 16 => library.iter().find(|(n, _)| n == name),
                _ => None,
            };
            match (step, inner) {
                (Step::Wait(_), _) => {}
                (_, Some((_, inner))) => add(inner, library, layout, depth + 1, out),
                (Step::Keys(keys), _) if *keys == ["Enter"] => out.push('\n'),
                (Step::Keys(keys), _) => match layout.typed(keys) {
                    Some(text) => out.push_str(&text),
                    None => out.push('\0'),
                },
                _ => out.push('\0'),
            }
        }
    }
    let mut out = String::new();
    add(steps, library, layout, 0, &mut out);
    out
}
/// The text `steps` spell. None: they do anything else, or it is too short to be a password.
fn spelled(steps: &[Step], library: &Library, layout: &Layout) -> Option<Spelled> {
    let typed = typed(steps, library, layout);
    let (text, enter) = match typed.strip_suffix('\n') {
        Some(text) => (text, true),
        None => (typed.as_str(), false),
    };
    let only_text = !text.contains(['\n', '\0']) && text.chars().count() >= MIN_SPELLED;
    only_text.then(|| Spelled {
        text: Secret(text.into()),
        enter,
    })
}
fn steps_of(action: &Action) -> &[Step] {
    match action {
        Action::Sequence(steps) | Action::PressSequence(steps) | Action::OrcaKeys(steps) => steps,
        _ => &[],
    }
}
/// Every text `action` spells, and how: all its steps, or (one step per press) all presses
/// together and each press alone, since only the user knows which of them is the password.
fn spelled_by(action: &Action, library: &Library, layout: &Layout) -> Vec<(Spelled, String)> {
    let whole =
        |steps: &[Step], how: &str| spelled(steps, library, layout).map(|s| (s, how.to_owned()));
    match action {
        Action::PressSequence(steps) if steps.len() > 1 => {
            (whole(steps, ", all its presses together").into_iter())
                .chain(steps.iter().enumerate().filter_map(|(i, step)| {
                    let how = format!(", press {} alone (its other presses are dropped)", i + 1);
                    whole(std::slice::from_ref(step), &how)
                }))
                .collect()
        }
        Action::Sequence(steps) | Action::PressSequence(steps) => {
            whole(steps, "").into_iter().collect()
        }
        _ => Vec::new(),
    }
}
/// Whether `action` spells `text`, and whether Enter follows it.
fn spells(action: &Action, text: &Secret, library: &Library, layout: &Layout) -> Option<bool> {
    (spelled_by(action, library, layout).into_iter())
        .find(|(s, _)| s.text == *text)
        .map(|(s, _)| s.enter)
}
/// Every saved step sequence `steps` run, at any depth.
fn runs(steps: &[Step], library: &Library, found: &mut BTreeSet<String>) {
    for step in steps {
        if let Step::Run(name) = step
            && found.insert(name.clone())
            && let Some((_, inner)) = library.iter().find(|(n, _)| n == name)
        {
            runs(inner, library, found);
        }
    }
}
fn runs_of(action: &Action, library: &Library) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    runs(steps_of(action), library, &mut found);
    found
}

/// Text typed key by key that could be a password, and where it is used (never the text).
pub struct Found {
    pub text: Secret,
    pub uses: Vec<String>,
}
pub fn find(config: &Config, layout: &Layout) -> Vec<Found> {
    let library = &config.step_sequences;
    let mut found: Vec<Found> = Vec::new();
    let mut used = BTreeSet::new();
    let mut add = |text: Secret, place: String| match found.iter_mut().find(|f| f.text == text) {
        Some(f) => f.uses.push(place),
        None => found.push(Found {
            text,
            uses: vec![place],
        }),
    };
    let profiles = (config.profiles.iter()).flat_map(|p| {
        p.mappings
            .iter()
            .map(move |m| (format!("profile {}: ", p.name), m))
    });
    for (profile, m) in (config.mappings.iter().map(|m| (String::new(), m))).chain(profiles) {
        for (s, how) in spelled_by(&m.action, library, layout) {
            used.extend(runs_of(&m.action, library));
            let place = mappings::program_label(m.context);
            add(
                s.text,
                format!("{profile}{place} {}{how}", m.uses_name(None)),
            );
        }
    }
    for (name, steps) in library.iter().filter(|(name, _)| !used.contains(name)) {
        if let Some(s) = spelled(steps, library, layout) {
            add(s.text, format!("saved step sequence {name}"));
        }
    }
    found
}

/// Replaces the keys that spell `text` by `password:<name>` in `config`, and drops the saved
/// step sequences only they used. Refused when other steps still need one of those. Returns
/// the dropped sequences as they are saved, for the copies' cleaning.
fn replace(config: &mut Config, text: &Secret, name: &str, layout: &Layout) -> Result<Vec<String>> {
    let library = config.step_sequences.clone();
    let mut gone = BTreeSet::new();
    let profiles = config.profiles.iter_mut().flat_map(|p| &mut p.mappings);
    for m in config.mappings.iter_mut().chain(profiles) {
        if let Some(enter) = spells(&m.action, text, &library, layout) {
            gone.extend(runs_of(&m.action, &library));
            m.action = Action::Password {
                name: name.into(),
                enter,
            };
            m.status = false; // a sequence can show its state; this can't
        }
    }
    for (name, steps) in &library {
        if spelled(steps, &library, layout).is_some_and(|s| s.text == *text) {
            gone.insert(name.clone());
            runs(steps, &library, &mut gone);
        }
    }
    let profiles = config.profiles.iter().flat_map(|p| &p.mappings);
    let mut kept = BTreeSet::new();
    for m in config.mappings.iter().chain(profiles) {
        kept.extend(runs_of(&m.action, &library));
    }
    for (_, steps) in library.iter().filter(|(n, _)| !gone.contains(n)) {
        runs(steps, &library, &mut kept);
    }
    let holds = |steps: &[Step]| typed(steps, &library, layout).contains(&text.0);
    let profiles = config.profiles.iter().flat_map(|p| &p.mappings);
    let mixed = (config.mappings.iter().chain(profiles))
        .filter(|m| holds(steps_of(&m.action)))
        .map(|m| {
            format!(
                "{} {}",
                mappings::program_label(m.context),
                m.uses_name(None)
            )
        })
        .chain(
            (library
                .iter()
                .filter(|(n, steps)| !gone.contains(n) && holds(steps)))
            .map(|(n, _)| format!("saved step sequence {n}")),
        )
        .collect::<Vec<_>>();
    if !mixed.is_empty() {
        return Err(format!(
            "validation: {} types it among other steps; change or remove that first. Nothing was changed",
            mixed.join("; ")
        )
        .into());
    }
    if let Some(shared) = gone.intersection(&kept).next() {
        return Err(format!(
            "validation: saved step sequence {shared} holds part of it and other steps run it too; remove it there first. Nothing was changed"
        )
        .into());
    }
    config.step_sequences.retain(|(n, _)| !gone.contains(n));
    // A star can name an action by its whole word.
    (config.favourites).retain(|star| {
        let word = star.split_once(':').map_or("", |(_, word)| word);
        !Action::parse(word).is_ok_and(|action| holds(steps_of(&action)))
    });
    Ok((library.into_iter())
        .filter(|(n, _)| gone.contains(n))
        .map(|(_, steps)| Action::Sequence(steps).encode())
        .collect())
}

/// One copy (a preset, a history step, a backup file) being cleaned. A copy may hold the
/// password in other steps than the config does today, so it is found by what they type.
struct Clean<'a> {
    text: &'a Secret,
    password: &'a str,
    layout: &'a Layout,
    /// The dropped step sequences, as they were saved.
    gone: &'a [String],
    /// Every saved text this replaced: none may be left in any file.
    removed: BTreeSet<String>,
}
/// A copy's own step sequences, and the names of those that are dropped from it.
#[derive(Default)]
struct Saved {
    library: Vec<(String, Vec<Step>)>,
    lost: BTreeSet<String>,
}
impl Clean<'_> {
    fn holds(&self, steps: &[Step], library: &Library) -> bool {
        typed(steps, library, self.layout).contains(&self.text.0)
    }
    /// The new action word for `saved`: the password's name when it spells it. Any other one
    /// that types it among other steps, or runs a dropped sequence, keeps its other steps, with
    /// a short wait in the place of those.
    fn action(&mut self, word: &str, saved: &Saved) -> Option<String> {
        let mut action = Action::parse(word).ok()?;
        if let Some(enter) = spells(&action, self.text, &saved.library, self.layout) {
            self.removed.insert(word.into());
            let name = self.password.into();
            return Some(Action::Password { name, enter }.encode());
        }
        let mixed = self.holds(steps_of(&action), &saved.library);
        let (Action::Sequence(steps) | Action::PressSequence(steps) | Action::OrcaKeys(steps)) =
            &mut action
        else {
            return None;
        };
        let mut changed = false;
        for step in steps {
            let goes = match step {
                Step::Run(name) => saved.lost.contains(name),
                Step::Keys(_) => {
                    let text = typed(std::slice::from_ref(step), &[], self.layout);
                    mixed && !text.contains(['\n', '\0'])
                }
                _ => false,
            };
            if goes {
                *step = Step::Wait(100);
                changed = true;
            }
        }
        changed.then(|| action.encode())
    }
    /// The step sequences a copy saves, when it is a mappings file.
    fn saved(&self, map: &serde_json::Map<String, Value>) -> Option<Saved> {
        fn actions(value: &Value, out: &mut Vec<Action>) {
            match value {
                Value::Object(map) => map.values().for_each(|v| actions(v, out)),
                Value::Array(list) => list.iter().for_each(|v| actions(v, out)),
                Value::String(word) => out.extend(Action::parse(word).ok()),
                _ => {}
            }
        }
        let library = (map.get("step_sequences")?.as_array()?.iter())
            .filter_map(|row| {
                let action = Action::parse(row["steps"].as_str()?).ok()?;
                Some((row["name"].as_str()?.to_owned(), steps_of(&action).to_vec()))
            })
            .collect::<Vec<_>>();
        let mut lost = BTreeSet::new();
        for (name, steps) in &library {
            let gone = self
                .gone
                .contains(&Action::Sequence(steps.clone()).encode());
            if gone || self.holds(steps, &library) {
                lost.insert(name.clone());
            }
        }
        let mut all = Vec::new();
        map.values().for_each(|v| actions(v, &mut all));
        for action in all.iter().filter(|a| self.holds(steps_of(a), &library)) {
            lost.extend(runs_of(action, &library)); // a part of it, under any steps
        }
        Some(Saved { library, lost })
    }
    fn value(&mut self, value: &mut Value, saved: &Saved) {
        match value {
            Value::Object(map) => {
                let own = self.saved(map);
                let saved = own.as_ref().unwrap_or(saved);
                if let Some(Value::Array(list)) = map.get_mut("step_sequences") {
                    list.retain(|row| {
                        !(row["name"].as_str()).is_some_and(|n| saved.lost.contains(n))
                    });
                }
                let before = map.get("action").cloned();
                map.values_mut().for_each(|child| self.value(child, saved));
                let now = map.get("action").and_then(Value::as_str);
                let moved = now.is_some_and(|w| w.starts_with("password:"));
                if moved
                    && map.get("action") != before.as_ref()
                    && let Some(status) = map.get_mut("status")
                {
                    *status = false.into(); // a sequence can show its state; this can't
                }
            }
            Value::Array(list) => list.iter_mut().for_each(|v| self.value(v, saved)),
            // A history step keeps each file's text in a string.
            Value::String(text) if text.trim_start().starts_with('{') => {
                if let Ok(mut inner) = serde_json::from_str::<Value>(text) {
                    let before = inner.clone();
                    self.value(&mut inner, saved);
                    if inner != before {
                        *text = format!("{inner:#}\n");
                    }
                }
            }
            Value::String(word) => {
                if let Some(new) = self.action(word, saved) {
                    *word = new;
                }
            }
            _ => {}
        }
    }
    /// The file's cleaned text; a `mappings.tsv` copy is cleaned field by field.
    fn file(&mut self, text: &str) -> String {
        if let Ok(mut value) = serde_json::from_str::<Value>(text) {
            let before = value.clone();
            self.value(&mut value, &Saved::default());
            return match value == before {
                true => text.into(),
                false => format!("{value:#}\n"),
            };
        }
        (text.split_inclusive('\n'))
            .map(|line| {
                (line.split('\t'))
                    .map(|field| {
                        let cut = field.trim_end_matches('\n');
                        match self.action(cut, &Saved::default()) {
                            Some(new) => format!("{new}{}", &field[cut.len()..]),
                            None => field.into(),
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("\t")
            })
            .collect()
    }
}
/// Every text file under `dir` that holds key steps. A linked file is read, to be refused when
/// it would need cleaning; a linked folder isn't followed.
fn copies(dir: &Path, out: &mut Vec<(PathBuf, String)>) -> Result<()> {
    let failed = |path: &Path, e: std::io::Error| format!("file I/O: {}: {e}", path.display());
    for entry in std::fs::read_dir(dir).map_err(|e| failed(dir, e))? {
        let entry = entry.map_err(|e| failed(dir, e))?;
        let (path, kind) = (entry.path(), entry.file_type().map_err(|e| failed(dir, e))?);
        if kind.is_dir() && entry.file_name() != "node_modules" {
            copies(&path, out)?;
        } else if kind.is_file() || path.is_file() {
            let bytes = std::fs::read(&path).map_err(|e| failed(&path, e))?;
            if let Ok(text) = String::from_utf8(bytes)
                && text.contains("keys:")
            {
                out.push((path, text));
            }
        }
    }
    Ok(())
}

/// The move: the keys that spell `text` become `password:<name>` in the config and in every
/// copy in its folder (history, presets, backups), in one all-or-nothing write that keeps no
/// history step. `entry` is the new saved password. The store is written first and put back
/// when the files can't be. Returns the copies that were cleaned.
pub fn move_spelled(
    path: &Path,
    store: &dyn Store,
    text: &Secret,
    entry: SavedPassword,
    layout: &Layout,
) -> Result<Vec<PathBuf>> {
    layout.strokes(text, false)?;
    let mut config = mappings::load_config(path).map_err(crate::staged(crate::Stage::FileIo))?;
    let gone = replace(&mut config, text, &entry.name, layout)?;
    let name = entry.name.clone();
    config.passwords.push(entry);
    let dir = path.parent().ok_or("configuration path has no parent")?;
    crate::config::recover(dir)?;
    // The copy from before an upgrade is cleaned like the others.
    crate::config::keep_older_files(path)?;
    let mut files = Vec::new();
    copies(dir, &mut files)?;
    let mut clean = Clean {
        text,
        password: &name,
        layout,
        gone: &gone,
        removed: gone.iter().cloned().collect(),
    };
    let mut written = Vec::new();
    for (file, old) in files {
        let new = clean.file(&old);
        if new != old && file.is_symlink() && !main_file(dir, &file) {
            return Err(format!(
                "validation: {} is a link to a file that holds it; replace the link by a copy or remove it. Nothing was changed",
                file.display()
            )
            .into());
        }
        written.push((file, new != old, new));
    }
    // Nothing that spelled it may be left, in any escaping a file uses.
    for saved in &clean.removed {
        // A short part (a lone Enter) is in many innocent places.
        let part = Action::parse(saved).map(|a| spelled(steps_of(&a), &[], layout));
        if !matches!(part, Ok(Some(_))) {
            continue;
        }
        let steps = (saved.split_once(':')).map_or(saved.as_str(), |(_, steps)| steps);
        let once = Value::from(steps).to_string();
        let once = &once[1..once.len() - 1];
        let twice = Value::from(once).to_string();
        let twice = &twice[1..twice.len() - 1];
        if let Some((file, _, _)) = (written.iter())
            .filter(|(file, _, _)| !main_file(dir, file))
            .find(|(_, _, new)| [steps, once, twice].iter().any(|n| new.contains(n)))
        {
            return Err(format!(
                "validation: {} holds it in a form VibeConsole can't clean; nothing was changed",
                file.display()
            )
            .into());
        }
    }
    let changed = (written.into_iter())
        .filter(|(file, changed, _)| *changed && !main_file(dir, file))
        .map(|(file, _, new)| (file, new))
        .collect::<Vec<_>>();
    let before = store.get(&key(&name))?;
    write(store, &name, text)?;
    if let Err(error) = crate::config::save_everywhere(path, &config, &changed) {
        let undone = match before {
            Some(old) => store.set(&key(&name), &old),
            None => forget(store, &name),
        };
        return Err(match undone {
            Ok(()) => error,
            Err(e) => format!("{error}; {name} also stayed in the password store: {e}").into(),
        });
    }
    Ok(changed.into_iter().map(|(file, _)| file).collect())
}
/// One of the config's own files, which the config itself writes.
fn main_file(dir: &Path, file: &Path) -> bool {
    file.parent() == Some(dir) && crate::config::FILES.iter().any(|f| file.ends_with(f))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Control;
    use crate::mappings::{Input, Mapping, Profile, load_config, save_config};
    use std::fs;

    /// A test password, and the chords that type it (fast typing records some as one).
    const TEST: &str = "Test7pass!";
    const FIRST: &str = "keys:Shift+T\u{1f}keys:E+S\u{1f}wait:100\u{1f}keys:T\u{1f}keys:7";
    const REST: &str = "keys:P\u{1f}keys:A\u{1f}keys:S\u{1f}keys:S\u{1f}keys:Shift+1";

    fn folder(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("vibeconsole-pw-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }
    fn us() -> Layout {
        Layout::new(Some("us")).unwrap()
    }
    fn steps(saved: &str) -> Vec<Step> {
        match Action::parse(&format!("sequence:{saved}")).unwrap() {
            Action::Sequence(steps) => steps,
            other => panic!("{other:?}"),
        }
    }
    fn pad(id: u8, action: &str) -> Mapping {
        let control = Control::from_note(10, id).unwrap();
        Mapping::new_action(control, Input::Pad, Action::parse(action).unwrap()).unwrap()
    }
    fn login() -> SavedPassword {
        SavedPassword {
            name: "login".into(),
            apps: vec!["org.gnome.Ptyxis.desktop".into()],
            varlock: None,
        }
    }
    /// A config folder with the password spelled in the mappings (through a saved step
    /// sequence), an app profile, its history, a preset and a hand-made backup.
    fn spelled_setup(name: &str) -> (PathBuf, Config) {
        let path = folder(name).join("mappings.tsv");
        let mut config = Config::default();
        config.mappings.retain(|m| m.control.channel != 10);
        config.step_sequences = vec![
            ("first".into(), steps(FIRST)),
            ("other".into(), steps("keys:Ctrl+C\u{1f}keys:Ctrl+V")),
        ];
        config
            .mappings
            .push(pad(36, &format!("sequence:run:first\u{1f}{REST}")));
        config
            .mappings
            .push(pad(37, "sequence:run:other\u{1f}keys:Enter"));
        config.profiles.push(Profile {
            name: "Term".into(),
            apps: vec!["org.gnome.Ptyxis.desktop".into()],
            mappings: vec![pad(
                38,
                &format!("sequence:{FIRST}\u{1f}{REST}\u{1f}keys:Enter"),
            )],
        });
        save_config(&path, &config).unwrap();
        let mut later = config.clone();
        later.mappings.push(pad(39, "output-mute"));
        save_config(&path, &later).unwrap(); // history now holds the first one
        let dir = path.parent().unwrap();
        fs::create_dir_all(dir.join("presets")).unwrap();
        save_config(&dir.join("presets/all.preset"), &later).unwrap();
        fs::copy(dir.join("mappings.json"), dir.join("mappings.json.bak-old")).unwrap();
        (path, later)
    }
    fn all_files(dir: &Path) -> Vec<(PathBuf, String)> {
        let mut out = Vec::new();
        for entry in fs::read_dir(dir).unwrap().flatten() {
            match entry.file_type().unwrap().is_dir() {
                true => out.extend(all_files(&entry.path())),
                false => out.push((entry.path(), fs::read_to_string(entry.path()).unwrap())),
            }
        }
        out.sort();
        out
    }

    /// The real system store, only ever on a private bus with its own keyring:
    /// `scripts/check-password-store.sh`.
    #[test]
    #[ignore = "needs scripts/check-password-store.sh's private D-Bus session"]
    fn the_system_store_keeps_replaces_and_forgets_or_says_it_is_missing() {
        let want = std::env::var("VIBECONSOLE_STORE_CHECK").expect("run the script");
        if want == "missing" {
            let error = read(&System, "login").unwrap_err().to_string();
            assert!(error.starts_with("password store: unavailable"), "{error}");
            let error = set_pin(&System, "x").unwrap_err().to_string();
            assert!(error.starts_with(STAGE.text()), "{error}");
            return;
        }
        assert!(read(&System, "login").is_err());
        for text in [TEST, "Other 2"] {
            write(&System, "login", &Secret::new(text.into())).unwrap();
            assert!(read(&System, "login").unwrap() == Secret::new(text.into()));
        }
        set_pin(&System, "AB").unwrap();
        check_pin(&System, "AB", 1).unwrap();
        assert!(check_pin(&System, "BB", 1).is_err() && pin_ready(&System, 1).is_err());
        forget(&System, "login").unwrap();
        forget(&System, "login").unwrap(); // already gone
        forget_pin(&System).unwrap();
        assert!(read(&System, "login").is_err() && !has_pin(&System).unwrap());
    }

    /// Box 1: the action and the saved password keep the name only.
    #[test]
    fn the_action_saves_loads_and_goes_through_a_preset_by_name_only() {
        let path = folder("round").join("mappings.tsv");
        let mut config = Config::default();
        config.mappings.retain(|m| m.control.channel != 10);
        config.mappings.push(pad(36, "password:login"));
        config.mappings.push(pad(37, "password:login:enter"));
        config.passwords.push(login());
        save_config(&path, &config).unwrap();
        assert_eq!(load_config(&path).unwrap(), config);
        let preset = path.with_file_name("all.preset");
        save_config(&preset, &config).unwrap();
        let loaded = load_config(&preset).unwrap();
        assert_eq!(loaded.mappings, config.mappings);
        // A preset can't widen the windows a password goes into: this setup's list stays.
        let mut wide = loaded;
        wide.passwords[0].apps.push("other.desktop".into());
        assert_eq!(
            mappings::apply_preset(&config, &wide).passwords,
            config.passwords
        );
        for bad in [
            "password:",
            "password:a b",
            "password:../x",
            "password:login:tab",
        ] {
            let action = Action::parse(bad);
            assert!(
                action.is_err() || action.unwrap().validate().is_err(),
                "{bad}"
            );
        }
        assert!(
            Action::parse("sequence:password:login").is_err()
                || Action::parse("sequence:password:login")
                    .unwrap()
                    .validate()
                    .is_err(),
            "never a step"
        );
        config.passwords[0].apps.clear();
        let error = save_config(&path, &config).unwrap_err().to_string();
        assert!(error.contains("needs an allowed window"), "{error}");
    }

    #[test]
    fn a_secret_never_shows_in_debug_and_each_layout_types_back_what_it_reads() {
        let secret = Secret::new(TEST.into());
        assert_eq!(format!("{secret:?}"), "Secret(hidden)");
        let strokes = us().strokes(&secret, false).unwrap();
        assert_eq!(strokes[0], (true, Key::KEY_T));
        assert_eq!(*strokes.last().unwrap(), (true, Key::KEY_1));
        let german = Layout::new(Some("de")).unwrap();
        let typed = german.strokes(&Secret::new("zY".into()), false).unwrap();
        assert_eq!(typed, [(false, Key::KEY_Y), (true, Key::KEY_Z)]);
        // Every character has one key, and every key one character.
        for name in ["us", "gb", "de", "es", "it"] {
            let keys = Layout::new(Some(name)).unwrap().keys;
            for (i, a) in keys.iter().enumerate() {
                for b in &keys[..i] {
                    assert!(
                        a.0 != b.0 && (a.1, a.2) != (b.1, b.2),
                        "{name}: {a:?} {b:?}"
                    );
                }
            }
        }
        let error = us()
            .strokes(&Secret::new("pässword".into()), false)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("can't type") && !error.contains('ä'),
            "{error}"
        );
        assert!(Layout::new(Some("us+dvorak")).is_err());
        assert!(Layout::new(None).is_err());
    }

    /// With Caps Lock on, a desktop types a letter key as if Shift were the other way round and
    /// every other key as before: each layout's every character must still arrive as itself.
    #[test]
    fn with_caps_lock_on_every_character_still_arrives_as_itself() {
        for name in ["us", "gb", "de", "es", "it"] {
            let layout = Layout::new(Some(name)).unwrap();
            for &(c, _, _) in &layout.keys {
                let strokes = layout.strokes(&Secret::new(c.into()), true).unwrap();
                let (shift, code) = strokes[0];
                let types = |shift| {
                    let mut keys = layout.keys.iter();
                    keys.find(|k| (k.1, k.2) == (shift, code)).map(|k| k.0)
                };
                let arrives = match types(false) {
                    Some(plain) if plain.is_alphabetic() => types(!shift),
                    _ => types(shift),
                };
                assert_eq!(arrives, Some(c), "{name}");
            }
        }
    }

    #[test]
    fn wrong_pins_wait_longer_and_the_wait_outlives_a_restart() {
        let store = Memory::default();
        let error = check_pin(&store, "ABABAB", 100).unwrap_err().to_string();
        assert!(error.contains("no PIN is set"), "{error}");
        set_pin(&store, "ABABAB").unwrap();
        assert!(!store.get(PIN).unwrap().unwrap().contains("ABABAB"));
        check_pin(&store, "ABABAB", 100).unwrap();
        for (now, wait) in [(100, 5), (105, 10), (115, 20)] {
            let error = check_pin(&store, "BBBBBB", now).unwrap_err().to_string();
            assert_eq!(
                error,
                format!("validation: wrong PIN; try again in {wait} s")
            );
        }
        // The right PIN too has to wait; everything is in the store, so a restart changes nothing.
        let error = check_pin(&store, "ABABAB", 120).unwrap_err().to_string();
        assert!(error.contains("try again in 15 s"), "{error}");
        // A clock set far back never locks longer than the wait itself.
        let error = pin_ready(&store, 0).unwrap_err().to_string();
        assert!(error.contains("try again in 20 s"), "{error}");
        check_pin(&store, "ABABAB", 135).unwrap();
        pin_ready(&store, 135).unwrap();
        assert_eq!(wait_after(60), MAX_WAIT);
    }

    /// Box 4: the move cleans the mappings, the profile, history, the preset and the backup.
    #[test]
    fn the_move_leaves_the_name_everywhere_and_the_password_nowhere() {
        let (path, before) = spelled_setup("move");
        let dir = path.parent().unwrap();
        let found = find(&before, &us());
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].uses.len(), 2, "{:?}", found[0].uses);
        assert!(found[0].text == Secret::new(TEST.into()));
        let store = Memory::default();
        let cleaned = move_spelled(&path, &store, &found[0].text, login(), &us()).unwrap();
        assert!(cleaned.len() >= 3, "{cleaned:?}");
        assert!(read(&store, "login").unwrap() == Secret::new(TEST.into()));
        let after = load_config(&path).unwrap();
        let action = |id: u8| {
            let all = after.mappings.iter().chain(&after.profiles[0].mappings);
            let m = all
                .clone()
                .find(|m| m.control.id == id && m.control.channel == 10);
            m.unwrap().action.encode()
        };
        assert_eq!(action(36), "password:login");
        assert_eq!(action(38), "password:login:enter");
        assert_eq!(action(37), "sequence:run:other\u{1f}keys:Enter");
        assert_eq!(after.step_sequences.len(), 1, "the other sequence stays");
        assert!(find(&after, &us()).is_empty());
        let preset = load_config(&dir.join("presets/all.preset")).unwrap();
        assert_eq!(preset.mappings, after.mappings);
        for (file, text) in all_files(dir) {
            let text = text
                .replace("\\\\u001f", "\u{1f}")
                .replace("\\u001f", "\u{1f}");
            assert!(
                !text.contains(FIRST) && !text.contains(REST),
                "{}",
                file.display()
            );
            assert!(!text.contains(TEST), "{}", file.display());
        }
    }

    #[test]
    fn a_move_that_fails_halfway_leaves_every_file_and_the_store_as_they_were() {
        struct Refuses;
        impl Store for Refuses {
            fn get(&self, _: &str) -> Result<Option<String>> {
                Ok(None)
            }
            fn set(&self, _: &str, _: &str) -> Result<()> {
                Err(format!("{STAGE}: locked").into())
            }
            fn delete(&self, _: &str) -> Result<()> {
                Ok(())
            }
        }
        let (path, before) = spelled_setup("half");
        let dir = path.parent().unwrap();
        let text = Secret::new(TEST.into());
        // The last file written can't be staged: the ones before it go back.
        let files = all_files(dir);
        let block = dir.join("presets/all.preset.tmp");
        fs::create_dir(&block).unwrap();
        let store = Memory::default();
        let error = move_spelled(&path, &store, &text, login(), &us()).unwrap_err();
        assert!(error.to_string().starts_with("file I/O"), "{error}");
        fs::remove_dir(&block).unwrap();
        assert_eq!(all_files(dir), files);
        assert!(
            read(&store, "login").is_err(),
            "the new entry was taken out again"
        );
        let error = move_spelled(&path, &Refuses, &text, login(), &us()).unwrap_err();
        assert!(error.to_string().starts_with(STAGE.text()), "{error}");
        assert_eq!(all_files(dir), files);
        assert_eq!(load_config(&path).unwrap(), before);
    }

    /// One step per press: press 1 runs the saved sequence, press 2 types something else. Both
    /// readings are offered; the one picked is moved, and no press is left in any copy.
    #[test]
    fn a_password_on_one_press_of_a_per_press_sequence_is_found_and_moved() {
        let (path, mut config) = spelled_setup("per-press");
        config
            .mappings
            .retain(|m| ![36, 37].contains(&m.control.id));
        config.profiles.clear();
        config.step_sequences = vec![("pw".into(), steps(&format!("{FIRST}\u{1f}{REST}")))];
        (config.mappings).push(pad(36, "sequence-per-press:run:pw\u{1f}keys:Q+W"));
        save_config(&path, &config).unwrap();
        let found = find(&config, &us());
        let uses = found.iter().map(|f| f.uses.join(";")).collect::<Vec<_>>();
        assert_eq!(found.len(), 2, "{uses:?}");
        assert!(uses[0].ends_with("all its presses together"), "{uses:?}");
        assert!(uses[1].contains("press 1 alone"), "{uses:?}");
        let store = Memory::default();
        move_spelled(&path, &store, &found[1].text, login(), &us()).unwrap();
        assert!(read(&store, "login").unwrap() == Secret::new(TEST.into()));
        let after = load_config(&path).unwrap();
        assert_eq!(action_of(&after, 36), "password:login");
        assert!(after.step_sequences.is_empty() && find(&after, &us()).is_empty());
        for (file, text) in all_files(path.parent().unwrap()) {
            let held = text.contains("keys:Shift+T") || text.contains("keys:Q+W");
            assert!(!held, "{}", file.display());
        }
    }
    fn action_of(config: &Config, id: u8) -> String {
        let mut all = config.mappings.iter();
        all.find(|m| m.control.id == id).unwrap().action.encode()
    }

    /// Review fix: the password among other steps. In the config that is refused by name; a copy
    /// keeps its other steps, however the password was split, timed or chorded there, and never
    /// types it from a control that didn't spell it.
    #[test]
    fn a_password_among_other_steps_is_refused_here_and_cleaned_in_a_copy() {
        let (path, config) = spelled_setup("mixed");
        let dir = path.parent().unwrap();
        let mut mixed = config.clone();
        let other = format!("sequence:keys:Ctrl+L\u{1f}{FIRST}\u{1f}{REST}");
        mixed.mappings.push(pad(40, &other));
        save_config(&path, &mixed).unwrap();
        let before = all_files(dir);
        let store = Memory::default();
        let text = Secret::new(TEST.into());
        let moved = |store: &Memory| move_spelled(&path, store, &text, login(), &us());
        let error = moved(&store).unwrap_err().to_string();
        assert!(error.contains("types it among other steps"), "{error}");
        assert!(!error.contains("Shift") && !error.contains(TEST), "{error}");
        assert!(all_files(dir) == before && read(&store, "login").is_err());

        // Split and timed in another way, in a preset only.
        mixed.step_sequences = vec![
            (
                "a".into(),
                steps("keys:Shift+T\u{1f}wait:300\u{1f}keys:E\u{1f}keys:S"),
            ),
            ("b".into(), steps("keys:T\u{1f}keys:7\u{1f}keys:P+A")),
        ];
        let end = "keys:S\u{1f}wait:200\u{1f}keys:S\u{1f}keys:Shift+1";
        mixed.mappings.retain(|m| ![36, 37].contains(&m.control.id));
        let split = format!("sequence:run:a\u{1f}run:b\u{1f}{end}");
        mixed.mappings.push(pad(36, &split));
        (mixed.mappings).push(pad(37, "sequence:run:a\u{1f}keys:Ctrl+A"));
        save_config(&dir.join("odd.preset"), &mixed).unwrap();
        save_config(&path, &config).unwrap();
        moved(&store).unwrap();
        let odd = load_config(&dir.join("odd.preset")).unwrap();
        assert!(odd.step_sequences.is_empty(), "both were parts of it");
        assert_eq!(action_of(&odd, 36), "password:login");
        assert_eq!(action_of(&odd, 37), "sequence:wait:100\u{1f}keys:Ctrl+A");
        assert!(action_of(&odd, 40).starts_with("sequence:keys:Ctrl+L\u{1f}wait:100"));
        for (file, text) in all_files(dir) {
            let held = text.contains("keys:Shift+T") || text.contains("keys:Shift+1");
            assert!(!held, "{}", file.display());
        }
    }

    /// Review fix: a linked copy is refused, never skipped in silence or written through.
    #[test]
    fn a_linked_copy_is_refused() {
        let (path, _) = spelled_setup("linked");
        let dir = path.parent().unwrap();
        let away = folder("linked-away").join("mine.preset");
        fs::rename(dir.join("presets/all.preset"), &away).unwrap();
        std::os::unix::fs::symlink(&away, dir.join("presets/all.preset")).unwrap();
        let before = (all_files(dir), fs::read(&away).unwrap());
        let store = Memory::default();
        let text = Secret::new(TEST.into());
        let error = move_spelled(&path, &store, &text, login(), &us()).unwrap_err();
        assert!(
            error.to_string().contains("all.preset is a link"),
            "{error}"
        );
        assert!((all_files(dir), fs::read(&away).unwrap()) == before);
    }

    /// Review fix: a password the config no longer names (undone) goes with the PIN too.
    #[test]
    fn a_forgotten_pin_takes_every_password_with_it() {
        let store = Memory::default();
        set_pin(&store, "AB").unwrap();
        for name in ["one", "two", "three"] {
            write(&store, name, &Secret::new(TEST.into())).unwrap();
        }
        forget(&store, "two").unwrap();
        forget_all(&store).unwrap();
        assert!(store.0.lock().unwrap().is_empty());
    }

    /// A saved part that another assignment runs too is named, and nothing changes.
    #[test]
    fn a_part_other_steps_need_stops_the_move() {
        let (path, mut config) = spelled_setup("shared");
        config
            .mappings
            .push(pad(40, "sequence:run:first\u{1f}keys:Ctrl+A"));
        save_config(&path, &config).unwrap();
        let files = all_files(path.parent().unwrap());
        let store = Memory::default();
        let text = Secret::new(TEST.into());
        let error = move_spelled(&path, &store, &text, login(), &us())
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("first") && error.contains("Nothing was changed"),
            "{error}"
        );
        assert_eq!(all_files(path.parent().unwrap()), files);
    }
}

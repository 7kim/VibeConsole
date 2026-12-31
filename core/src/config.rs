//! v7.7 tickets 194–198: the config as one JSON file per topic, beside where `mappings.tsv`
//! was. `Config` stays the one in-memory type: each file holds its part, read onto a base
//! and checked as it is applied, so an error names the file and the field.
use crate::mappings::{self, Config};
use crate::{Result, exchange};
use serde_json::{Map, Value, json};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

mod check;
pub(crate) mod files;
mod groups;
pub(crate) mod place;
mod store;
pub use check::check;
pub(crate) use store::keep_older_files;
use store::{Unfinished, saved_text, write_all};
pub use store::{recover, restore_copy, upgrade_copy};

/// Every file's format version.
pub const VERSION: u64 = 1;
/// A history step's version when it holds prompt renames (v9 ticket 130), and when it holds
/// project renames (v9 ticket 155); any other step, and every preset, is [`VERSION`].
const RENAMING_VERSION: u64 = 2;
const PROJECT_RENAMING_VERSION: u64 = 3;
/// settings.json's own version: v2 (v7.9 ticket 44) adds `spoken`, the spoken feedback
/// switched on; a version 1 file has none (all off). v3 (v7.9 ticket 33) adds
/// `flow_shortcut`, Wispr Flow's push-to-talk shortcut; older files have none recorded. v4
/// (v7.9 ticket 36) adds `tmux_app`, the app tmux agents are shown in; older files have none.
/// v5 (v7.9 ticket 106) adds `dictation`, the app Hold to talk drives; older files: Wispr Flow.
/// v6 (v7.9 ticket 108) adds OpenWhispr to the dictation app choices; v7 (ticket 109) Vocalinux.
/// v9 (v9 ticket 01) adds `passwords`: saved passwords' names and allowed windows, never the
/// passwords; older files have none. v10 (v9 ticket 13) adds `stale_after_minutes`, when an
/// unconfirmed agent's report is too old to count; older files: 30. v11 (v9 ticket 27) adds
/// `varlock_dir` and a saved password's `varlock`; older files have neither. v12 (v9 ticket 24)
/// adds `tmux_popup`, whether tmux agents (since v9 ticket 185 Rex ones too) pop up; older files: off. v13 (v9 ticket 06)
/// adds `app_shortcuts`, the other dictation apps' own push-to-talk shortcuts; `flow_shortcut`
/// stays Wispr Flow's, and older files have none for the others.
pub const SETTINGS_VERSION: u64 = 13;
/// v7.7 ticket 209: lights.json's own version: 2 holds the keyboard RGB brightness per
/// state; a version 1 file's single brightness loads into all four. Ticket 212: 3 holds
/// `rgb_in_step`; older files load it on (the shipped default). Ticket 237: 4 holds
/// `rgb_step_period` (ms); older files load 4000. v7.8 ticket 28: 5 holds `follows` (each
/// device's agent, or "all"); older files load "all". v9 ticket 17: 6 has no `folders`: they
/// are agents.json's projects. v9 ticket 206: 7 holds `held_keys`, whether a held key shows on
/// the lights; older files load it on.
pub const LIGHTS_VERSION: u64 = 7;
/// v7.8: mappings.json's own version: 2 holds v7.8's new action words (ticket 10: `media:…`);
/// a version 1 file loads as it is (it has none of them). An older VibeConsole refuses a
/// version 2 file by its version, not by an unknown word.
/// v3 adds a trigger's optional hard-press mapping. v4 (ticket 25) adds `sound-combo:<name>`.
/// v5 (v7.9 ticket 11) may hold Xbox layers 3–8 (contexts 176–223); older files have none.
/// v6 may hold the Xbox button (v7.9 ticket 19) and `open-vibeconsole` (ticket 25); older
/// files have neither, so the Xbox button keeps its built-in behaviour.
/// v7 (v7.9 ticket 27) may hold a button's hold and double-tap (direction 2 and 3); older
/// files have every mapping a press.
/// v8 (v7.9 ticket 13) adds `step_sequences` (step sequences saved by name) and the `run:`
/// and `next-prompt:` steps; older files have neither.
/// v9 (v7.9 ticket 79): every command, Empty trash and an app that closes on its second
/// press must be held; an older file loads them held instead of being refused.
/// v10 (v7.9 ticket 32) may hold a pad or key's hard press (a note with direction 1).
/// v11 (v7.9 ticket 107) may hold `agent-knob:` (an Effort or Model knob); older files have
/// none.
/// v12 (v7.9 ticket 33) may hold `hold-to-talk` and the `pedal` input; older files have
/// neither.
/// v13 (v7.9 ticket 36) may hold `answer` and the answer layer (context 175); older files have
/// neither, so the answer layer is its defaults.
/// v14 (v7.9 ticket 15) adds `single_use`, the prompts that move to Done once sent; older
/// files have none.
/// v15 (v7.9 ticket 28) may hold a pad or key's hold and double-tap (a note with direction 2
/// or 3); older files have none.
/// v16 adds two-button combo mappings; older files have none.
/// v17 (v7.9 ticket 108) adds the held OpenWhispr Voice Assistant action.
/// v18 (v7.9 ticket 272) may hold a pedal's hold and double-tap (a CC with direction 2 or 3);
/// older files have none.
/// v19 (v7.9 ticket 35) adds the held Tell an agent action.
/// v20 (v7.9 ticket 41) adds button-device keys; older files have none.
/// v21 (v7.9 ticket 305) stores the last editor save time on dated assignments.
/// v22 (v7.9 ticket 333) adds keys picked on the user's own keyboard; older files have none.
/// v23 (v9 ticket 01) adds `password:<name>`; older files have none.
/// v24 (v9 ticket 26) adds `prompt_categories`; older files have none (every prompt in Saved
/// prompts).
/// v25 (v9 ticket 11) holds the mappings under what they belong to (`akai.programs`,
/// `xbox.programs` with their layers, `midi`, `buttons`, `answer`, `legacy`), a profile's as
/// `overrides` with their context as a word, and takes the programs' idle settings and the
/// Xbox programs' names and mouse sticks from devices.json.
/// v26 (v9 ticket 17) adds each program's `project` and `prompt_projects`, the project a saved
/// prompt was written for; older files have none. It may hold `project:<name>`,
/// `needs-me:project`, `handoff:<name>` and `@project` as an agent.
/// v27 (v9 ticket 20) may hold `herdr:<command>`; older files have none.
/// v28 (v9 ticket 23) may hold `new-chat:` and `codex-chat:`; older files have none.
/// v29 (v9 ticket 166) may hold `rex-attach:<agent>`; older files have none.
/// v30 (v9 ticket 188) may hold `what-needs-me`; older files have none.
pub const MAPPINGS_VERSION: u64 = 30;
/// devices.json: v2 (v7.8 ticket 23) adds the tuning's `layer_button`; v1 loads with LB.
/// v3 (v7.8 ticket 24) adds `rumble_strength` and `rumble_ms`; older ones load medium, 300 ms.
/// v4 adds the hard point. Older files keep their fire point and get a compatible default.
/// v5 (v7.8 ticket 25) adds `sound_combos`; older files load none.
/// v6 (v7.9 ticket 10) moves the tuning's `mouse` to `xbox_mouse`, one per Xbox program;
/// older files give every program their one `mouse`.
/// v7 (v7.9 ticket 11) holds `layer_buttons`, one per layer 2–8, for `layer_button`; older
/// files have their one layer 2 button.
/// v8 (v7.9 ticket 27) adds `hold_ms` and `double_ms`; older files load 400 and 300 ms.
/// v9 (v7.9 ticket 32) adds `hard_press`, each MIDI device's hard-press level; older files
/// have none (every device at 100).
/// v10 (v7.9 ticket 112) allows an empty `layer_buttons` (no layers); older files never
/// held one, and an empty list in them is refused.
/// v11 adds `combo_ms`; older files load 50 ms.
/// v12 (v7.9 ticket 40) adds locally authorized button devices.
/// v13 (v7.9 ticket 301) saves the startup Xbox program; older files start at Program 1.
/// v14 (v9 ticket 68) adds `rumble_triggers`; older files load it off.
/// v15 (v9 ticket 11) has no `idle`, `program_idle`, `xbox_programs` and `xbox_mouse`:
/// mappings.json v25 has them.
pub const DEVICES_VERSION: u64 = 15;
/// agents.json: v2 (v7.8 ticket 47) adds `agent_installer`; v1 files load Auto. v3 (v7.9
/// ticket 141) adds host `app-server`; v2 files load unchanged. v4 (v9 ticket 102) adds an Orca
/// agent's `session`; older files load none. v5 (v9 ticket 17) adds `projects`, and an agent names
/// one as its `project`; an older file's folders (`dir`, and lights.json's) become projects. v6 (v9
/// ticket 21) adds host `t3-code`; v5 files load unchanged. v7 (v9 ticket 22) adds host `rex`; v6
/// files load unchanged. v8 (v9 ticket 103) adds host `orca-bot`, whose `session` is the bot's ID;
/// v7 files load unchanged.
pub const AGENTS_VERSION: u64 = 8;
/// The version this VibeConsole saves `file` as.
fn newest(file: &str) -> u64 {
    match file {
        "settings.json" => SETTINGS_VERSION,
        "devices.json" => DEVICES_VERSION,
        "lights.json" => LIGHTS_VERSION,
        "mappings.json" => MAPPINGS_VERSION,
        _ => AGENTS_VERSION,
    }
}
/// The files, in the order they are applied: each one's references (variables, MIDI
/// devices, idle settings) are in place before it is checked.
pub const FILES: [&str; 5] = [
    "settings.json",
    "devices.json",
    "lights.json",
    "mappings.json",
    "agents.json",
];

/// The config folder of the main config path (`…/vibeconsole/mappings.tsv`).
fn folder(path: &Path) -> Result<&Path> {
    path.parent()
        .ok_or_else(|| "configuration path has no parent".into())
}

/// Read the config: the files over the shipped defaults, or, when none exists yet, the
/// one-time move from `mappings.tsv`. After the move `mappings.tsv` is only the backup it was
/// moved from (ticket 197): never read or written again.
pub fn load(path: &Path) -> Result<Config> {
    let dir = folder(path)?;
    if on_disk(dir)?.iter().all(Option::is_none) && path.exists() {
        let config = exchange::load_tsv(path)?;
        move_from_tsv(dir, &config)?;
        // The move is this process's own write: what it wrote is what it knows.
        if let (Ok(mut known), Ok(disk)) = (KNOWN.lock(), on_disk(dir)) {
            known.insert(dir.to_path_buf(), disk);
        }
        return Ok(config);
    }
    let config = read_files(dir, Config::default())?;
    known(dir);
    Ok(config)
}
/// v7.9 ticket 205: the user's Reload. What is on disk becomes what this process knows, so
/// its next save goes ahead; a config that doesn't load, or changes while it loads, changes
/// nothing.
pub fn reload(path: &Path) -> Result<Config> {
    let dir = folder(path)?;
    let disk = on_disk(dir)?;
    // Review of ticket 205: never the one-time move from the mappings.tsv backup.
    if disk.iter().all(Option::is_none) {
        return Err("file I/O: no saved configuration to reload; nothing changed".into());
    }
    let config = load(path)?;
    let mut known = KNOWN.lock().map_err(|_| "file I/O: config lock poisoned")?;
    if on_disk(dir)? != disk {
        return Err(
            "file I/O: saved configuration changed while it was reloaded; reload again".into(),
        );
    }
    known.insert(dir.to_path_buf(), disk);
    Ok(config)
}
/// The same config, reading only: a `mappings.tsv` not moved yet is read as it is and left
/// for the session (which holds the owner lock) to move. For hooks and read-only commands.
pub fn peek(path: &Path) -> Result<Config> {
    let dir = folder(path)?;
    match on_disk(dir)?.iter().any(Option::is_some) {
        true => read_files(dir, Config::default()),
        false => exchange::load_tsv(path),
    }
}

/// Apply each file that exists onto `config`, checking the whole config after each.
fn read_files(dir: &Path, mut config: Config) -> Result<Config> {
    config.loaded = Loaded(Some(saves_in(dir))); // before reading: never newer than what is read
    let unfinished = Unfinished::read(dir)?;
    for file in FILES {
        read_file(dir, file, unfinished.as_ref(), &mut config)?;
    }
    Ok(config)
}
/// Apply one file onto `config` and check the whole config; false when it doesn't exist.
fn read_file(
    dir: &Path,
    file: &str,
    unfinished: Option<&Unfinished>,
    config: &mut Config,
) -> Result<bool> {
    let path = dir.join(file);
    let Some(text) = saved_text(dir, file, unfinished)? else {
        return Ok(false);
    };
    let value: Value =
        serde_json::from_str(&text).map_err(|e| format!("file I/O: {}: {e}", path.display()))?;
    let validation = |e: Box<dyn std::error::Error>| {
        format!("validation: {}: {}", path.display(), crate::unstaged(&e))
    };
    apply(file, &value, config).map_err(validation)?;
    Ok(true)
}
/// Apply one file's value onto `config` and check the whole config; an error names its fields.
fn apply(file: &str, value: &Value, config: &mut Config) -> Result<()> {
    let rows = files::apply(file, value, config)?;
    config.validate().map_err(|e| rows.named_in(value, e))
}

/// v7.7 ticket 197: for `doctor`: each config file and whether it loaded, then the mapping
/// count. Only reads: a `mappings.tsv` not moved yet is left for the next start.
pub fn report(path: &Path) -> Vec<String> {
    let Ok(dir) = folder(path) else {
        return vec!["Config: the configuration path has no folder".into()];
    };
    let count =
        |config: &Config| format!("Configuration: {} valid mappings", config.mappings.len());
    if !FILES.iter().any(|f| dir.join(f).exists()) {
        return match path.exists() {
            false => vec!["Config: no files yet; the shipped defaults are in use".into()],
            true => vec![
                format!(
                    "Config: {} not moved yet; VibeConsole moves it into {} at its next start",
                    path.display(),
                    FILES.join(", ")
                ),
                match exchange::load_tsv(path) {
                    Ok(config) => count(&config),
                    Err(e) => format!("Configuration: {e}"),
                },
            ],
        };
    }
    let mut lines = Vec::new();
    let mut config = Config::default();
    let mut refused = false;
    let unfinished = match Unfinished::read(dir) {
        Ok(unfinished) => unfinished,
        Err(e) => return vec![format!("Config: {e}")],
    };
    for file in FILES {
        let state = if refused {
            "not checked (an earlier file was refused)".to_owned()
        } else {
            match read_file(dir, file, unfinished.as_ref(), &mut config) {
                Ok(true) => "loaded".to_owned(),
                Ok(false) => "missing: its shipped defaults are in use".to_owned(),
                Err(e) => {
                    refused = true;
                    format!("refused: {e}")
                }
            }
        };
        lines.push(format!("Config {file}: {state}"));
    }
    lines.extend(check::unfinished_line(unfinished.as_ref()).map(|line| format!("Config: {line}")));
    if let Some(line) = on_disk(dir)
        .ok()
        .and_then(|texts| check::half_moved(path, &texts))
    {
        lines.push(line);
    } else if path.exists() {
        lines.push("Config mappings.tsv: the backup it was moved from; no longer read".into());
    }
    if !refused {
        lines.push(count(&config));
    }
    lines
}

/// The one-time move: write every file from the `mappings.tsv` config, load them back and
/// compare; any failure removes what it wrote. `mappings.tsv` is never touched.
fn move_from_tsv(dir: &Path, config: &Config) -> Result<()> {
    let result = (|| -> Result<()> {
        let mut files = Vec::new();
        for file in FILES {
            files.push((dir.join(file), Some(text(file, config)?)));
        }
        write_all(dir, &files, None)?;
        let same = read_files(dir, Config::default()).and_then(|back| {
            for file in FILES {
                if text(file, &back)? != text(file, config)? {
                    return Err(format!("{file} loads back different from mappings.tsv").into());
                }
            }
            Ok(())
        });
        if same.is_err() {
            for (path, _) in files {
                let _ = fs::remove_file(path);
            }
        }
        same
    })();
    result.map_err(|e| format!("config move from mappings.tsv: {e}; nothing was written").into())
}

/// Save the config: every file whose text changed, each atomically, all or none. The files
/// it replaced go to history as one step (ticket 197).
pub fn save(path: &Path, config: &Config) -> Result<()> {
    save_with(path, config, &[], Some(&Renames::default()))
}
/// v9 ticket 01: save the config and `copies` (other files' new text) together, all or none,
/// keeping no history step: what they replace held a password.
pub(crate) fn save_everywhere(
    path: &Path,
    config: &Config,
    copies: &[(PathBuf, String)],
) -> Result<()> {
    save_with(path, config, copies, None)
}
/// `history`: the renames this save's step holds; None: no step.
fn save_with(
    path: &Path,
    config: &Config,
    copies: &[(PathBuf, String)],
    history: Option<&Renames>,
) -> Result<()> {
    let dir = folder(path)?;
    let without = without_used(dir, config).map_err(|e| format!("validation: {e}"))?;
    let config = without.as_ref().unwrap_or(config);
    // The whole config is checked with every rule before any file is written.
    mappings::refuse_pasted_words(config).map_err(|e| format!("validation: {e}"))?;
    mappings::refuse_app_server_paste(config, Some(path))
        .map_err(crate::staged(crate::Stage::Validation))?;
    config.validate().map_err(|e| format!("validation: {e}"))?;
    let mut files = Vec::new();
    for file in FILES {
        files.push((dir.join(file), Some(text(file, config)?)));
    }
    // v7.9 ticket 173: another process's change is never saved over, nor taken in by a save
    // that loaded it first.
    // A folder with no config file left has nothing to lose.
    // v9 ticket 105: another VibeConsole process saves only before or after this one. Without
    // the lock (no runtime folder) the check below still catches all but the same instant.
    let lock = crate::status::state_dir().ok().and_then(|state| {
        fs::create_dir_all(&state).ok()?;
        let lock = fs::File::create(state.join("config-save.lock")).ok()?;
        lock.lock().ok().map(|()| lock)
    });
    let mut known = KNOWN.lock().map_err(|_| "file I/O: config lock poisoned")?;
    let disk = on_disk(dir)?;
    if disk.iter().any(Option::is_some) && known.get(dir).is_some_and(|text| *text != disk) {
        return Err(
            "file I/O: saved configuration changed outside this session; reload before saving (Mappings › Reload from disk)"
                .into(),
        );
    }
    let now = files.iter().map(|(_, text)| text.clone()).collect();
    let copies = copies
        .iter()
        .map(|(file, text)| (file.clone(), Some(text.clone())));
    files.extend(copies);
    keep_older_files(path)?;
    let step = mappings::history_dir(path);
    write_all(dir, &files, history.map(|renames| (&*step, renames)))?;
    known.insert(dir.to_path_buf(), now);
    drop(known);
    drop(lock);
    // v7.9 ticket 52: counted only once every file is in place (a refused save isn't).
    if let Ok(mut saves) = SAVES.lock() {
        *saves.entry(dir.to_path_buf()).or_default() += 1;
    }
    Ok(())
}
/// v7.9 ticket 173: per config folder, the files' text as this process last saved them, or
/// first loaded them (None: no file); a save refuses when the disk differs. Nothing known yet
/// (the first save of a process that never loaded) saves as before.
static KNOWN: std::sync::Mutex<std::collections::BTreeMap<PathBuf, Vec<Option<String>>>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());
/// Each file's text as the last whole save left it.
fn on_disk(dir: &Path) -> Result<Vec<Option<String>>> {
    let unfinished = Unfinished::read(dir)?;
    (FILES.iter())
        .map(|file| saved_text(dir, file, unfinished.as_ref()))
        .collect()
}
/// Tests: a fresh process, which knows nothing of `path`'s folder yet (a file written by hand
/// stands for another process or an older install).
#[cfg(test)]
pub fn forget(path: &Path) {
    if let (Ok(dir), Ok(mut known)) = (folder(path), KNOWN.lock()) {
        known.remove(dir);
    }
}
/// The first load of a folder in this process is what it knows; later loads change nothing,
/// so a load before a save can't take in another process's change.
fn known(dir: &Path) {
    if let (Ok(mut known), Ok(disk)) = (KNOWN.lock(), on_disk(dir)) {
        known.entry(dir.to_path_buf()).or_insert(disk);
    }
}
/// v7.9 ticket 52: successful saves per config folder in this process, so a running session
/// rebuilds what it shows from the saved config at once, every save path alike.
static SAVES: std::sync::Mutex<std::collections::BTreeMap<PathBuf, u64>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());
pub fn saves(path: &Path) -> u64 {
    folder(path).map_or(0, saves_in)
}
fn saves_in(dir: &Path) -> u64 {
    SAVES
        .lock()
        .ok()
        .and_then(|s| s.get(dir).copied())
        .unwrap_or(0)
}
/// v9 ticket 205: how many saves there were when a config was read from its folder; None: it was
/// made some other way. Two configs that differ only in this are equal.
#[derive(Clone, Copy, Debug, Default)]
pub struct Loaded(Option<u64>);
impl PartialEq for Loaded {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}
impl Eq for Loaded {}
/// A single-use prompt used up in this process: the number of saves once it was, its name and
/// what used it until then.
type UsedUp = (u64, String, Vec<String>);
/// Per config folder. Another process's are refused with its save.
static USED: std::sync::Mutex<std::collections::BTreeMap<PathBuf, Vec<UsedUp>>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());
fn uses(config: &Config, prompt: &str) -> Vec<String> {
    mappings::uses_of(config, None, &|a| a.prompt_files().contains(&prompt))
}
/// `prompts` of `before` were sent, saved without and moved to Done. A menu may still hold a
/// config from before that: its save doesn't bring them back.
pub fn used_up(path: &Path, before: &Config, prompts: &[&str]) {
    if let (Ok(dir), Ok(mut used)) = (folder(path), USED.lock()) {
        let now = saves_in(dir);
        let used = used.entry(dir.to_path_buf()).or_default();
        used.extend((prompts.iter()).map(|name| (now, (*name).to_owned(), uses(before, name))));
    }
}
/// `config` without the prompts used up since it was loaded; None: there are none. One that the
/// change itself uses somewhere new is refused: dropping it would report a change that isn't there.
fn without_used(dir: &Path, config: &Config) -> Result<Option<Config>> {
    let Some(loaded) = config.loaded.0 else {
        return Ok(None);
    };
    let used = USED.lock().map_err(|_| "file I/O: config lock poisoned")?;
    let mut since = Vec::new();
    for (_, name, before) in (used.get(dir).into_iter().flatten()).filter(|(at, ..)| *at > loaded) {
        if uses(config, name).iter().any(|own| !before.contains(own)) {
            return Err(
                format!("prompt {name} was used up meanwhile; nothing saved, try again").into(),
            );
        }
        since.push(&**name);
    }
    if since.is_empty() {
        return Ok(None);
    }
    let mut config = config.clone();
    config.forget_prompts(&since)?;
    Ok(Some(config))
}
/// v7.9 ticket 97: the config on disk is exactly what this process last saved there (ticket
/// 173: or first loaded), so no other process has changed it since.
pub fn saved_here(path: &Path) -> bool {
    let Ok(dir) = folder(path) else { return false };
    let Ok(disk) = on_disk(dir) else { return false };
    KNOWN.lock().ok().is_some_and(|k| k.get(dir) == Some(&disk))
}

/// v9 ticket 105: `vibeconsole agent-add` and its kin save beside a running session. They leave
/// the marks of the files before and after, so that the session takes in exactly that change by
/// itself; any other change made outside it still waits for Reload.
pub fn save_beside_a_session(path: &Path, config: &Config) -> Result<()> {
    let dir = folder(path)?;
    let mark_of = |dir: &Path| {
        let known = KNOWN.lock().map_err(|_| "file I/O: config lock poisoned")?;
        Ok::<_, Box<dyn std::error::Error>>(known.get(dir).map(mark))
    };
    let before = mark_of(dir)?;
    save(path, config)?;
    let (Some(before), Some(after)) = (before, mark_of(dir)?) else {
        return Ok(());
    };
    let mut marks = agent_changes(dir);
    if marks.last() != Some(&before) {
        marks = vec![before];
    }
    marks.push(after);
    // Saved either way: without the marks the session asks for a Reload, as for any other change.
    let _ = crate::status::state_dir().and_then(|state| {
        fs::create_dir_all(&state)?;
        crate::actions::write_atomic(&state.join(changes_file(dir)), &(marks.join("\n") + "\n"))
    });
    Ok(())
}
/// One file for each config folder: a try-out's must not end the real one's marks.
fn changes_file(dir: &Path) -> String {
    format!("config-changes-{}", mark(dir))
}
fn agent_changes(dir: &Path) -> Vec<String> {
    let text = crate::status::state_dir()
        .and_then(|state| Ok(fs::read_to_string(state.join(changes_file(dir)))?))
        .unwrap_or_default();
    text.lines().map(str::to_owned).collect()
}
fn mark(what: impl std::hash::Hash) -> String {
    use std::hash::{DefaultHasher, Hasher};
    let mut hasher = DefaultHasher::new();
    what.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}
/// Whether the files on disk are what this process knows plus changes of
/// [`save_beside_a_session`], and nothing else. The disk is read only when there may be one.
pub fn only_agents_changed(path: &Path) -> bool {
    let Ok(dir) = folder(path) else { return false };
    let marks = agent_changes(dir);
    let Some(last) = marks.last() else {
        return false;
    };
    let known = (KNOWN.lock().ok()).and_then(|known| known.get(dir).map(mark));
    known.is_some_and(|known| known != *last && marks.contains(&known))
        && on_disk(dir).is_ok_and(|disk| mark(&disk) == *last)
}

/// One history step: the text each changed file had before. A file that didn't exist yet
/// has nothing to put back, so a first save leaves no step. Presets have no history. v9 ticket
/// 130: a step also holds what its save renamed, even when no config file named it.
fn keep_history(dir: &Path, replaced: &[(&Path, String)], renames: &Renames) -> Result<()> {
    let files = replaced
        .iter()
        .filter_map(|(path, old)| {
            let name = path.file_name()?.to_string_lossy().into_owned();
            FILES.contains(&name.as_str()).then_some(())?;
            Some((name, json!(old)))
        })
        .collect::<Map<_, _>>();
    if files.is_empty() && *renames == Renames::default() {
        return Ok(());
    }
    let mut snapshot = json!({"version": VERSION, "files": files});
    if !renames.prompts.is_empty() {
        snapshot["version"] = json!(RENAMING_VERSION);
        snapshot["renamed"] = json!(renames.prompts);
    }
    if !renames.projects.is_empty() {
        snapshot["version"] = json!(PROJECT_RENAMING_VERSION);
        snapshot["renamed_projects"] = json!(renames.projects);
        snapshot["projects"] = json!(renames.names);
    }
    fs::create_dir_all(dir)?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    write_new(
        &dir.join(format!("{stamp:020}.json")),
        serde_json::to_string_pretty(&snapshot)?.as_bytes(),
    )?;
    for (old, _) in mappings::history_in(dir).iter().skip(mappings::HISTORY) {
        fs::remove_file(old)?;
    }
    Ok(())
}

/// An old name and the new one.
pub type Rename = (String, String);
/// The prompts and projects a save renames, each kind in the order it is done. Neither changes
/// what the other does.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Renames {
    pub prompts: Vec<Rename>,
    pub projects: Vec<Rename>,
    /// Every project's name after the save, when it renames one ([`save_renaming`] fills it in):
    /// Undo tells by it that a name came or went without a save of ours.
    names: Vec<String>,
}
/// The setup before one or more saves: its config, and the renames that lead back to it,
/// in the order they are made ([`save_renaming`] does both).
#[derive(Clone, Debug)]
pub struct Earlier {
    pub config: Config,
    pub renames: Renames,
}

/// The setup before the save that wrote this history entry, from the config after it: a
/// JSON entry holds the files that save replaced; an old `.tsv` entry the whole config.
pub fn before(entry: &Path, after: &Config) -> Result<Earlier> {
    let raw = fs::read_to_string(entry).map_err(|e| format!("history: {e}"))?;
    if entry.extension().is_some_and(|e| e == "tsv") {
        let config = exchange::parse_config(&raw).map_err(|e| format!("history: {e}"))?;
        let renames = Renames::default();
        return Ok(Earlier { config, renames });
    }
    let mut config = after.clone();
    let snapshot: Value = serde_json::from_str(&raw).map_err(|e| format!("history: {e}"))?;
    let mut old = Bundle::<String>::read(&snapshot, PROJECT_RENAMING_VERSION)
        .map_err(|e| format!("history: {e}"))?;
    let mut renames = Renames::default();
    for (from, to) in old.renamed.into_iter().rev() {
        simple_names(&from, &to).map_err(|e| format!("history: {e}"))?;
        renames.prompts.push((to, from));
    }
    for (from, to) in old.renamed_projects.into_iter().rev() {
        if let Some(name) = [&from, &to].iter().find(|n| !mappings::simple_name(n)) {
            return Err(format!("history: {name:?} isn't a project name").into());
        }
        // Every save of ours has a step, so these take a change made some other way.
        if old.projects.contains(&to) && after.project(&to).is_none() {
            return Err(format!("history: there is no project called {to} any more").into());
        }
        if !old.projects.contains(&from) && after.project(&from).is_some() {
            return Err(format!("history: a project is called {from} already").into());
        }
        renames.projects.push((to, from));
    }
    // v9 ticket 17: an agents.json with projects has them all; older ones only add to them.
    let has_projects = |text: &String| {
        serde_json::from_str::<Value>(text).is_ok_and(|v| v.get("projects").is_some())
    };
    if old.files.get("agents.json").is_some_and(has_projects) {
        config.projects.clear();
    }
    // In load order, so each file's references are in place.
    for file in FILES {
        let Some(text) = old.files.remove(file) else {
            continue;
        };
        let value = serde_json::from_str(&text).map_err(|e| format!("history: {file}: {e}"))?;
        files::apply(file, &value, &mut config).map_err(|e| format!("history: {file}: {e}"))?;
    }
    config.validate().map_err(|e| format!("history: {e}"))?;
    Ok(Earlier { config, renames })
}

/// v9 ticket 10: saved prompt `from` is called `to`: its file, and every place the config and
/// (ticket 121) the presets name it, in one save. A name in use is refused and a failed save
/// changes nothing: the prompt has both names until the config is saved, so no pad ever names a
/// missing file. Only removing the old name can fail after that: the error says so, and the
/// rename stands.
pub fn rename_prompt(path: &Path, from: &str, to: &str) -> Result<()> {
    simple_names(from, to)?;
    let mut config = mappings::load_config(path)?;
    config.rename_prompt(from, to);
    let renames = Renames {
        prompts: vec![(from.into(), to.into())],
        ..Renames::default()
    };
    save_renaming(path, &config, &renames).map(|_| ())
}
/// Save `config`, which has the new names, with each renamed prompt's file, the presets that use
/// one of them and the current project's name, all or none, as one history step (v9 tickets 130
/// and 155: so Undo takes back all of it). Returns the presets that stay as they are: they can't
/// be read, or use both names of a project.
pub fn save_renaming(path: &Path, config: &Config, renames: &Renames) -> Result<Vec<String>> {
    let mut files = Vec::new();
    let dir = crate::actions::prompts_dir_for(path)?;
    for (from, to) in &renames.prompts {
        simple_names(from, to)?;
        files.push((dir.join(from), dir.join(to)));
    }
    let (mut copies, unreadable) = match *renames == Renames::default() {
        true => Default::default(),
        false => renamed_presets(&folder(path)?.join("presets"), renames)?,
    };
    copies.extend(crate::projects::renamed_current(path, &renames.projects));
    let mut renames = renames.clone();
    if !renames.projects.is_empty() {
        renames.names = (config.projects.iter()).map(|p| p.name.clone()).collect();
    }
    rename_files(&files, || {
        save_with(path, config, &copies, Some(&renames))
            .map_err(crate::staged(crate::Stage::ConfigSave))
    })?;
    Ok(unreadable)
}
/// v9 ticket 17: save `config`, whose project `from` is called `to` now, with the presets whose
/// controls name it and the current project ([`save_renaming`]).
pub fn save_project_rename(
    path: &Path,
    config: &Config,
    from: &str,
    to: &str,
) -> Result<Vec<String>> {
    let renames = Renames {
        projects: vec![(from.into(), to.into())],
        ..Renames::default()
    };
    save_renaming(path, config, &renames)
}
/// v9 ticket 10: a prompt in Done (`done`, the prompts folder's) gets a new name, and its note
/// with it. No config names a prompt in Done.
pub fn rename_done_prompt(done: &Path, from: &str, to: &str) -> Result<()> {
    simple_names(from, to)?;
    let notes = done.join("notes");
    let mut files = vec![(done.join(from), done.join(to))];
    if notes.join(from).exists() {
        files.push((notes.join(from), notes.join(to)));
    } else if notes.join(to).exists() {
        // A leftover note of the new name would become this prompt's.
        return Err(format!("validation: a note named {to} already exists").into());
    }
    rename_files(&files, || Ok(()))
}
/// v9 ticket 155: prompt `name` goes from Done back to the prompts folder `dir` once `save`, the
/// config's part, is done; a name in use or a failed save leaves it in Done.
pub fn restore_done_prompt(
    dir: &Path,
    name: &str,
    save: impl FnOnce() -> Result<()>,
) -> Result<()> {
    simple_names(name, name)?;
    rename_files(&[(dir.join(DONE).join(name), dir.join(name))], save)
}
/// The folder in the prompts folder that holds the used ones, so no prompt's name.
pub const DONE: &str = "done";
/// Prompt names stay in their folder.
fn simple_names(from: &str, to: &str) -> Result<()> {
    let bad = |name: &&&str| !mappings::simple_name(name) || **name == DONE;
    match [from, to].iter().find(bad) {
        Some(name) => Err(format!("validation: {name:?} isn't a prompt name").into()),
        None => Ok(()),
    }
}
/// Each file, in order, gets its new name beside the old one, `between` runs, then the old names
/// go. A new name in use, or any failure up to there, takes the new names back. An old name that
/// a later file takes goes at once; that happens only when going back past renames that used a
/// name twice, and a kill before the save then leaves the old config with the new names.
fn rename_files(files: &[(PathBuf, PathBuf)], between: impl FnOnce() -> Result<()>) -> Result<()> {
    let undo = |made: &[(PathBuf, PathBuf)]| {
        for (from, to) in made.iter().rev() {
            // Never the only name left, also when another program made a new `from`.
            let file = |path| {
                fs::symlink_metadata(path)
                    .map(|m| crate::system::files::identity(&m))
                    .ok()
            };
            if fs::hard_link(to, from).is_ok() || file(from) == file(to) {
                let _ = fs::remove_file(to);
            }
        }
    };
    let needed_later = |i: usize| files[i + 1..].iter().any(|(_, to)| *to == files[i].0);
    for (i, (from, to)) in files.iter().enumerate() {
        let linked = fs::hard_link(from, to);
        let made = i + usize::from(linked.is_ok());
        if let Err(e) = linked.and_then(|()| match needed_later(i) {
            true => fs::remove_file(from),
            false => Ok(()),
        }) {
            undo(&files[..made]);
            let old = from.file_name().unwrap_or_default().display();
            let name = to.file_name().unwrap_or_default().display();
            return Err(match e.kind() {
                std::io::ErrorKind::AlreadyExists => {
                    format!("validation: a prompt or note named {name} already exists").into()
                }
                std::io::ErrorKind::NotFound => {
                    format!("validation: there is no prompt or note named {old} any more").into()
                }
                _ => format!("file I/O: cannot rename {old} to {name}: {e}").into(),
            });
        }
    }
    between().inspect_err(|_| undo(files))?;
    for (_, (from, _)) in (files.iter().enumerate()).filter(|(i, _)| !needed_later(*i)) {
        fs::remove_file(from).map_err(|e| {
            let from = from.display();
            format!("file I/O: saved, but the old copy {from} could not be removed: {e}")
        })?;
    }
    Ok(())
}

/// Create a new file (owner-only) with these bytes, synced; an existing file is an error.
fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = crate::system::files::owner_only(&mut OpenOptions::new())
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| format!("cannot create {}: {e}", path.display()))?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

/// A file's text: its part of the config, pretty JSON.
pub fn text(file: &str, config: &Config) -> Result<String> {
    let json = match file {
        "settings.json" => serde_json::to_string_pretty(&files::Settings::of(config)),
        "lights.json" => serde_json::to_string_pretty(&files::LightsFile::of(config)),
        "devices.json" => serde_json::to_string_pretty(&files::Devices::of(config)),
        "mappings.json" => serde_json::to_string_pretty(&files::Mappings::grouped(config)?),
        "agents.json" => serde_json::to_string_pretty(&files::Agents::of(config)),
        _ => return Err(format!("unknown config file {file}").into()),
    }?;
    Ok(json + "\n")
}

/// A history entry or a preset: config files by name, each as `T`.
#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Bundle<T> {
    #[serde(rename = "version")]
    _version: u64,
    files: std::collections::BTreeMap<String, T>,
    /// Only in a history step: the prompts its save renamed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    renamed: Vec<Rename>,
    /// The same for projects.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    renamed_projects: Vec<Rename>,
    /// With those: every project's name after the save.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    projects: Vec<String>,
}
impl<T: serde::de::DeserializeOwned + serde::Serialize> Bundle<T> {
    fn read(value: &Value, newest: u64) -> Result<Self> {
        let (_, version) = files::versioned(value, newest)?;
        let bundle: Self = files::read(value, "")?;
        for (name, since) in [
            ("renamed", RENAMING_VERSION),
            ("renamed_projects", PROJECT_RENAMING_VERSION),
            ("projects", PROJECT_RENAMING_VERSION),
        ] {
            if version < since && value.get(name).is_some() {
                return Err(format!("field `{name}`: unknown field").into());
            }
        }
        match (bundle.files.keys()).find(|k| !FILES.contains(&k.as_str())) {
            Some(k) => Err(format!("field `files.{k}`: unknown field").into()),
            None => Ok(bundle),
        }
    }
}

/// v7.7 ticket 198: a preset file: every config file's JSON in one file. Presets hold the
/// whole setup as before; loading one still merges only what `apply_preset` takes.
pub fn preset_text(config: &Config) -> Result<String> {
    mappings::refuse_pasted_words(config).map_err(|e| format!("validation: {e}"))?;
    mappings::refuse_app_server_paste(config, None)
        .map_err(crate::staged(crate::Stage::Validation))?;
    loadable_preset_text(config)
}
/// [`preset_text`] without the rules that hold only for something new: a preset saved before
/// them still loads, so changing only a name in it must still work (v9 ticket 121).
fn loadable_preset_text(config: &Config) -> Result<String> {
    config.validate().map_err(|e| format!("validation: {e}"))?;
    // Button devices and their keys belong to this machine (v7.9 tickets 40, 41).
    let mut config = config.clone();
    config.button_devices.clear();
    (config.mappings).retain(|m| m.context != mappings::Context::Buttons);
    let mut files = Map::new();
    for file in FILES {
        let value: Value = serde_json::from_str(&text(file, &config)?)?;
        files.insert(file.into(), value);
    }
    let preset = json!({"version": VERSION, "files": files});
    Ok(serde_json::to_string_pretty(&preset)? + "\n")
}
/// A preset file read back: its files over the shipped defaults, checked like a load.
pub fn from_preset(text: &str) -> Result<Config> {
    let value: Value = serde_json::from_str(text)?;
    let preset = Bundle::<Value>::read(&value, VERSION)?;
    let mut config = Config::default();
    for file in FILES {
        if let Some(part) = preset.files.get(file) {
            let named = |e: Box<dyn std::error::Error>| format!("{file}: {e}");
            apply(file, part, &mut config).map_err(named)?;
        }
    }
    Ok(config)
}
/// Save a preset atomically (never into history: a preset isn't the config).
pub fn save_preset(path: &Path, config: &Config) -> Result<()> {
    let dir = folder(path)?;
    let text = preset_text(config)?;
    write_all(dir, &[(path.to_path_buf(), Some(text))], None)
}
/// A one-program preset's ending.
pub const PROGRAM: &str = ".program-preset";
/// A preset's name: its file's, without the ending.
pub fn preset_name(file: &str) -> &str {
    file.trim_end_matches(PROGRAM).trim_end_matches(".preset")
}
/// The preset files in `dir` (`.preset`, v7 ticket 47: `.program-preset`), sorted; files
/// only, so a preset never reaches outside its folder.
pub fn preset_files(dir: &Path) -> Vec<String> {
    let mut files = fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|name| name.ends_with(".preset") || name.ends_with(PROGRAM))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    files.sort();
    files
}
/// v7.9 ticket 56: each saved preset whose mappings `names`, with its uses, and each preset
/// that can't be read, as unreadable. Presets are only read, never changed. Ticket 105: only
/// what loading brings in (`apply_preset`: mappings and app profiles), never a preset's own
/// saved sequences. Ticket 181: but with `config`'s (the main config's) sequences, which loading
/// keeps, so a control running one the delete empties is listed; those sequences' own steps
/// are the main config's uses, listed once under "Used by", never under a preset. Ticket 308:
/// `program`, the verified program, names a preset's pads as it does the main config's.
pub fn preset_uses(
    path: &Path,
    config: &Config,
    program: Option<&(mappings::Context, crate::feedback::Payload)>,
    names: &dyn Fn(&crate::actions::Action) -> bool,
) -> Vec<String> {
    let dir = path.with_file_name("presets");
    let mut main = config.clone();
    main.mappings.clear();
    main.profiles.clear();
    let own = mappings::uses_of(&main, program, names);
    let mut found = Vec::new();
    for file in preset_files(&dir) {
        let name = preset_name(&file);
        match mappings::load_config(&dir.join(&file)) {
            Ok(mut preset) => {
                preset.sequences = config.sequences.clone();
                preset.step_sequences = config.step_sequences.clone();
                let mut uses = mappings::uses_of(&preset, program, names);
                uses.retain(|used| !own.contains(used));
                if !uses.is_empty() {
                    found.push(format!("preset {name}: {}", uses.join(", ")));
                }
            }
            Err(_) => found.push(format!("preset {name}: unreadable")),
        }
    }
    found
}
/// Files with their new text.
type Texts = Vec<(PathBuf, String)>;
/// v9 ticket 121: the presets in `dir` whose controls use a name in `renames`, with
/// their text once it has the new one; and the ones that stay as they are ([`save_renaming`]).
fn renamed_presets(dir: &Path, renames: &Renames) -> Result<(Texts, Vec<String>)> {
    let (mut changed, mut kept) = (Vec::new(), Vec::new());
    for file in preset_files(dir) {
        let path = dir.join(&file);
        let Ok(old) = mappings::load_config(&path) else {
            kept.push(preset_name(&file).into());
            continue;
        };
        let mut new = old.clone();
        // Only what loading a preset brings in counts as using a name (`apply_preset`): any other
        // rename leaves it as it is, on the way back too.
        let same = |a: &Config, b: &Config| a.mappings == b.mappings && a.profiles == b.profiles;
        for (from, to) in &renames.prompts {
            let mut next = new.clone();
            next.rename_prompt(from, to);
            if !same(&next, &new) {
                new = next;
            }
        }
        let mut both = None;
        for (from, to) in &renames.projects {
            let uses = |name: &String| {
                (new.mappings.iter())
                    .chain(new.profiles.iter().flat_map(|p| &p.mappings))
                    .any(|m| m.action.projects().contains(&name.as_str()))
            };
            match (uses(from), uses(to)) {
                (false, _) => {}
                (true, true) => both = both.or(Some(to)),
                (true, false) => {
                    new.remove_project(to); // a leftover no control uses
                    new.rename_project(from, to);
                }
            }
        }
        // One name for two projects could never be told apart again.
        if let Some(to) = both {
            kept.push(format!("{} (it uses another {to})", preset_name(&file)));
            continue;
        }
        if !same(&new, &old) {
            let text = loadable_preset_text(&new).map_err(|e| format!("{e} (preset {file})"))?;
            changed.push((path, text));
        }
    }
    Ok((changed, kept))
}

// ---- the shipped defaults

/// The light parts of the config; the shipped defaults are one of these.
pub struct Lights {
    pub status_lights: bool,
    pub patterns: crate::status::Patterns,
    /// None: a file of v6 or later, which has none.
    pub folders: Option<Vec<(String, i8)>>,
    pub other: i8,
    pub other_on: bool,
    pub devices: crate::status::DevicePatterns,
}
/// The shipped light defaults (`core/defaults/lights.json`, built in): every default light
/// colour and effect; no code literal holds one.
pub fn shipped_lights() -> &'static Lights {
    static SHIPPED: std::sync::OnceLock<Lights> = std::sync::OnceLock::new();
    SHIPPED.get_or_init(|| {
        let value = serde_json::from_str(include_str!("../defaults/lights.json"))
            .expect("shipped lights.json is JSON (checked by a test)");
        files::lights(&value).expect("shipped lights.json is valid (checked by a test)")
    })
}

/// The shipped defaults besides the lights (`core/defaults/`, built in).
const SHIPPED: [(&str, &str); 4] = [
    ("settings.json", include_str!("../defaults/settings.json")),
    ("devices.json", include_str!("../defaults/devices.json")),
    ("mappings.json", include_str!("../defaults/mappings.json")),
    ("agents.json", include_str!("../defaults/agents.json")),
];
/// v7.7 ticket 196: `Config::default()`: the shipped files over a blank config, so no
/// default value is a code literal.
pub fn shipped() -> &'static Config {
    static SHIPPED_CONFIG: std::sync::OnceLock<Config> = std::sync::OnceLock::new();
    SHIPPED_CONFIG.get_or_init(|| {
        let mut config = Config::blank();
        for (file, text) in SHIPPED {
            let value = serde_json::from_str(text).expect("shipped files are JSON (a test checks)");
            files::apply(file, &value, &mut config)
                .expect("shipped files are valid (a test checks)");
        }
        config
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    /// v7.9 ticket 10: a devices.json value as v5 and older held it: one `tuning.mouse`
    /// (Program 1's), no `xbox_mouse`; ticket 11: one `layer_button` (layer 2's).
    fn before_v6(devices: &mut Value) {
        if let Some(first) = devices.as_object_mut().unwrap().remove("xbox_mouse") {
            devices["tuning"]["mouse"] = first[0].clone();
        }
        let tuning = devices["tuning"].as_object_mut().unwrap();
        if let Some(layers) = tuning.remove("layer_buttons") {
            tuning.insert("layer_button".into(), layers[0].clone());
        }
        before_v8(devices);
    }
    /// v7.9 ticket 27: a devices.json before v8 has no hold and double-tap times.
    fn before_v8(devices: &mut Value) {
        before_v12(devices);
        let tuning = devices["tuning"].as_object_mut().unwrap();
        tuning.remove("hold_ms");
        tuning.remove("double_ms");
        tuning.remove("combo_ms");
    }

    fn before_v12(devices: &mut Value) {
        let devices = devices.as_object_mut().unwrap();
        let tuning = devices["tuning"].as_object_mut().unwrap();
        tuning.remove("rumble_triggers");
        devices.remove("button_devices");
        devices.remove("xbox_startup_program");
    }

    /// Every file under `dir`, with its bytes.
    pub(crate) fn whole_folder(dir: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
        let mut files = std::collections::BTreeMap::new();
        for entry in fs::read_dir(dir).unwrap().flatten() {
            match entry.file_type().unwrap().is_dir() {
                true => files.append(&mut whole_folder(&entry.path())),
                false => _ = files.insert(entry.path(), fs::read(entry.path()).unwrap()),
            }
        }
        files
    }
    /// Two whole setups that differ in every file: a program with a mapping, its idle settings
    /// and its Xbox names, the agent it reaches and that agent's light.
    pub(crate) fn two_setups() -> [Config; 2] {
        let first = agents_changed();
        let mut second = lit();
        second.look.theme = "Nord".into();
        second.start_flow = !first.start_flow;
        second.xbox_names[2] = "Second".into();
        second.tuning.combo_ms = 90;
        second.agents = vec![mappings::Agent::new("second", "codex", "second").unwrap()];
        let pad = crate::Control::from_note(10, 40).unwrap();
        second.mappings = vec![mappings::Mapping::new(pad, "F7", "tap").unwrap()];
        [first, second]
    }
    /// v9 ticket 11: write a saved folder's two files as mappings.json v24 and devices.json v14
    /// had them: one flat list of mappings, the programs' own settings in devices.json.
    pub(crate) fn before_v25(dir: &Path) {
        let read = |file: &str| -> Value {
            serde_json::from_str(&fs::read_to_string(dir.join(file)).unwrap()).unwrap()
        };
        let (mut m, mut d) = (read("mappings.json"), read("devices.json"));
        let mut list = Vec::new();
        let mut put = |context: usize, rows: &Value| {
            for row in rows.as_array().unwrap() {
                list.push(with_context(context, row));
            }
        };
        let (akai, xbox) = (m["akai"]["programs"].take(), m["xbox"]["programs"].take());
        for i in 0..8 {
            put(i, &akai[i]["mappings"]);
        }
        for group in m["legacy"].as_array().unwrap() {
            put(
                group["context"].as_u64().unwrap() as usize,
                &group["mappings"],
            );
        }
        put(174, &m["buttons"]);
        put(175, &m["answer"]);
        for i in (0..8).rev() {
            for layer in xbox[i]["layers"].as_array().unwrap().iter().rev() {
                put(
                    xbox_context(i, layer["layer"].as_u64().unwrap() as usize),
                    &layer["mappings"],
                );
            }
        }
        for group in m["midi"].as_array().unwrap() {
            let devices = d["midi_devices"].as_array().unwrap();
            let at = devices.iter().position(|d| *d == group["device"]).unwrap();
            put(240 + at, &group["mappings"]);
        }
        list.sort_by_key(|row| {
            let hard = row["hard"]["context"].as_u64();
            row["context"].as_u64().or(hard)
        });
        let file = m.as_object_mut().unwrap();
        for key in ["akai", "midi", "xbox", "buttons", "answer", "legacy"] {
            file.remove(key).unwrap();
        }
        file.insert("mappings".into(), json!(list));
        file.insert("version".into(), json!(24));
        for profile in file["profiles"].as_array_mut().unwrap() {
            let rows = (profile["overrides"].as_array().unwrap().iter())
                .map(|o| {
                    let word = o["context"].as_str().unwrap();
                    let numbers = (word.split(':').skip(1))
                        .map(|n| n.parse().unwrap())
                        .collect::<Vec<usize>>();
                    let context = match (word.split(':').next().unwrap(), &numbers[..]) {
                        ("akai", [slot]) => slot - 1,
                        ("xbox", [slot, layer]) => xbox_context(slot - 1, *layer),
                        ("midi", [n]) => 239 + n,
                        ("answer", []) => 175,
                        ("legacy", [n]) => *n,
                        _ => panic!("{word}"),
                    };
                    with_context(context, &o["mapping"])
                })
                .collect::<Vec<_>>();
            profile.as_object_mut().unwrap().remove("overrides");
            profile["mappings"] = json!(rows);
        }
        d["version"] = json!(14);
        d["idle"] = akai[0]["idle"].clone();
        for i in 1..8 {
            d["program_idle"][i.to_string()] = akai[i]["idle"].clone();
        }
        let each = |key: &str| json!((0..8).map(|i| xbox[i][key].clone()).collect::<Vec<_>>());
        d["xbox_programs"] = each("name");
        d["xbox_mouse"] = each("mouse");
        for (file, value) in [("mappings.json", m), ("devices.json", d)] {
            fs::write(dir.join(file), format!("{value:#}\n")).unwrap();
            super::forget(&dir.join(file));
        }
    }
    fn xbox_context(program: usize, layer: usize) -> usize {
        match layer {
            1 | 2 => 239 - program * 2 - (layer - 1),
            layer => 223 - program * 6 - (layer - 3),
        }
    }
    fn with_context(context: usize, row: &Value) -> Value {
        let mut row = row.clone();
        let hard = row.get_mut("hard").and_then(Value::as_object_mut);
        let alone = hard.is_some_and(|hard| {
            hard.insert("context".into(), json!(context));
            true
        }) && row.as_object().unwrap().len() == 1;
        if !alone {
            row["context"] = json!(context);
        }
        row
    }

    pub(crate) fn folder(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("vibeconsole-config-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// v7.9 ticket 333.
    #[test]
    fn keyboard_keys_round_trip_and_only_the_picked_ones_are_caught() {
        use crate::{Control, button_devices::KEYBOARD, gamepad, mappings::Mapping};
        let key = |code| Control::key(KEYBOARD, code);
        let (kp7, f9) = (key(71), key(67));
        let combo = gamepad::button_combo(kp7, f9).unwrap();
        let mut config = Config::default();
        for control in [gamepad::with_press(kp7, gamepad::Press::Hold), combo] {
            (config.mappings).push(Mapping::new(control, "Ctrl+V", "tap").unwrap());
        }
        assert_eq!(kp7.label(), "Keyboard Numpad 7");
        assert!(config.mappings[0].to_string().contains("Your keyboard"));
        assert_eq!(mappings::picked_keys(&config), [67, 71]);

        let dir = folder("keyboard-keys");
        let path = dir.join("mappings.tsv");
        mappings::save_config(&path, &config).unwrap();
        let loaded = mappings::load_config(&path).unwrap();
        assert_eq!(mappings::picked_keys(&loaded), [67, 71]);
        before_v25(&dir);
        let saved = fs::read_to_string(dir.join("mappings.json")).unwrap();
        fs::write(
            dir.join("mappings.json"),
            saved.replace("\"version\": 24", "\"version\": 21"),
        )
        .unwrap();
        let refused = mappings::load_config(&path).unwrap_err().to_string();
        assert!(refused.contains("needs version 22"), "{refused}");
        fs::write(dir.join("mappings.json"), &saved).unwrap();
        let preset = from_preset(&preset_text(&loaded).unwrap()).unwrap();
        assert!(preset.mappings.is_empty(), "this keyboard's keys stay here");

        // Refused, and the saved file stays: a key the user can't do without.
        for (control, keys, why) in [
            (key(1), "Ctrl+V", "menus need Esc"),
            (key(42), "Ctrl+V", "Shift"),
        ] {
            let mut bad = loaded.clone();
            bad.mappings
                .push(Mapping::new(control, keys, "tap").unwrap());
            let error = mappings::save_config(&path, &bad).unwrap_err().to_string();
            assert!(error.contains(why), "{error}");
        }
        assert_eq!(
            fs::read_to_string(dir.join("mappings.json")).unwrap(),
            saved
        );
        // v9 ticket 117: a pad may send a picked key, on its own or as a step.
        use crate::actions::{Action, Step};
        let pad = Control::from_note(10, 36).unwrap();
        let mut sends = loaded.clone();
        (sends.mappings).push(Mapping::new(pad, "F9", "hold").unwrap());
        let other = Control::from_note(10, 37).unwrap();
        let mut steps = Mapping::new(other, "F9", "tap").unwrap();
        steps.behavior = mappings::Behavior::Trigger;
        steps.action = Action::Sequence(vec![Step::Keys(vec!["F9".into()])]);
        steps.keys.clear();
        sends.mappings.push(steps);
        mappings::save_config(&path, &sends).unwrap();
        let saved = mappings::load_config(&path).unwrap();
        assert!(sends.mappings.iter().all(|m| saved.mappings.contains(m)));
        // But not F9 itself: it is still down then, and the desktop ignores a second press.
        let mut itself = sends.clone();
        (itself.mappings).push(Mapping::new(f9, "F9", "tap").unwrap());
        let mut by_name = sends;
        by_name.step_sequences = vec![("jump".into(), vec![Step::Keys(vec!["F9".into()])])];
        let mut runs = Mapping::new(f9, "F8", "tap").unwrap();
        runs.behavior = mappings::Behavior::Trigger;
        runs.action = Action::Sequence(vec![Step::Run("jump".into())]);
        runs.keys.clear();
        by_name.mappings.push(runs);
        for bad in [itself, by_name] {
            let error = mappings::save_config(&path, &bad).unwrap_err().to_string();
            assert!(error.contains("sends F9 while you hold F9"), "{error}");
        }

        // Removing a button device leaves the keyboard's keys where they are.
        let mut fewer = loaded.clone();
        fewer.button_devices.push(crate::button_devices::Identity {
            name: "Pedal".into(),
            bus: 3,
            vendor: 1,
            product: 2,
            serial: None,
        });
        mappings::remove_button_device(&mut fewer, 0);
        assert_eq!(fewer.mappings, loaded.mappings);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn button_device_keys_round_trip_stay_local_and_follow_their_device() {
        use crate::{Control, button_devices::Identity, gamepad, mappings::Mapping};
        let id = |name: &str| Identity {
            name: name.into(),
            bus: 3,
            vendor: 1,
            product: 2,
            serial: Some(name.into()),
        };
        let mut config = Config {
            button_devices: vec![id("Left"), id("Right")],
            ..Default::default()
        };
        let (kp7, ok) = (Control::key(0, 71), Control::key(1, 352)); // KEY_KP7, KEY_OK (>255)
        let combo = gamepad::button_combo(kp7, Control::key(0, 352)).unwrap();
        for control in [
            kp7,
            gamepad::with_press(kp7, gamepad::Press::Hold),
            combo,
            ok,
        ] {
            config
                .mappings
                .push(Mapping::new(control, "Shift", "tap").unwrap());
        }
        assert_eq!(kp7.label(), "Numpad 7");
        assert_eq!(combo.label(), "Numpad 7 + Ok");
        assert_eq!(
            gamepad::combo_buttons(combo),
            Some([kp7, Control::key(0, 352)])
        );
        assert!(
            gamepad::button_combo(kp7, ok).is_none(),
            "keys on two devices"
        );
        assert_eq!(ok.label(), "Device 2 Ok", "a second device's keys name it");
        // Both devices' keys starred: the removed one's ★ goes, the other's follows its key.
        config.favourites = vec![
            mappings::favourite_key(&config.mappings[0]),
            mappings::favourite_key(&config.mappings[3]),
        ];
        let dir = folder("button-keys");
        let path = dir.join("mappings.tsv");
        mappings::save_config(&path, &config).unwrap();
        let loaded = mappings::load_config(&path).unwrap();
        assert_eq!(loaded.mappings.len(), 4);
        assert!(loaded.mappings.iter().any(|m| m.control == combo));

        before_v25(&dir);
        let saved = fs::read_to_string(dir.join("mappings.json")).unwrap();
        let older = saved.replace("\"version\": 24", "\"version\": 19");
        fs::write(dir.join("mappings.json"), older).unwrap();
        let refused = mappings::load_config(&path).unwrap_err().to_string();
        assert!(refused.contains("needs version 20"), "{refused}");
        fs::write(dir.join("mappings.json"), saved).unwrap();

        let preset = from_preset(&preset_text(&loaded).unwrap()).unwrap();
        assert!(preset.button_devices.is_empty() && preset.mappings.is_empty());
        let applied = mappings::apply_preset(&loaded, &preset);
        assert_eq!(
            applied.mappings, loaded.mappings,
            "the preset keeps local keys"
        );

        let mut fewer = loaded.clone();
        assert_eq!(mappings::remove_button_device(&mut fewer, 0), id("Left"));
        let moved = Mapping {
            control: Control::key(0, 352),
            label: "Ok".into(),
            ..loaded
                .mappings
                .iter()
                .find(|m| m.control == ok)
                .unwrap()
                .clone()
        };
        assert_eq!(fewer.mappings, std::slice::from_ref(&moved));
        assert_eq!(fewer.favourites, [mappings::favourite_key(&moved)]);
        mappings::save_config(&path, &fewer).unwrap();

        let mut orphan = fewer.clone();
        orphan.button_devices.clear();
        assert!(mappings::save_config(&path, &orphan).is_err());
        let mut profiled = fewer;
        profiled.profiles.push(mappings::Profile {
            name: "Editor".into(),
            apps: vec!["org.gnome.TextEditor.desktop".into()],
            mappings: vec![moved],
        });
        profiled.mappings.clear();
        assert!(mappings::save_config(&path, &profiled).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    /// A v15 file (from the mappings tests) with Flow off and one startup variable: older
    /// files have no theme or view lines, and later sections load as their defaults.
    pub(crate) const OLDER: &str = "vibeconsole-mappings-v15\nidle\t-\t-\t-\nprogram-idle\t1\t-\t-\t-\nprogram-idle\t2\t-\t-\t-\nprogram-idle\t3\t-\t-\t-\nprogram-idle\t4\t-\t-\t-\nprogram-idle\t5\t-\t-\t-\nprogram-idle\t6\t-\t-\t-\nprogram-idle\t7\t-\t-\t-\nstart-flow\toff\nagent-dir\t-\nenv\t1\nenv-var\tEDITOR\tvim\nvars\t0\nstatus-lights\ton\nlight-tempos\t50\t240\nlight-pattern\tneeds-decision\tfast\talternate\nlight-pattern\tneeds-input\tfast\tsteady\nlight-pattern\tthinking\tslow\toff\nlight-pattern\tfinished\toff\tblink\nlight-other\toff\t2\nlight-folders\t0\nagents\t2\nagent\tclaude\tclaude\tclaude\t-\t1\nagent\tcodex\tcodex\tcodex\t-\t-1\n0\tBank A Pad 1\tpad\t09e8:1049\tnote\t10\t36\t0\thold\tShift\t-\t-\t-\tshortcut\t-\t-\n";

    /// A config whose settings all differ from the defaults.
    fn changed() -> Config {
        let mut config = Config::default();
        config.look.theme = "Nord".into();
        config.look.agent_cards = true;
        config.look.share_usage = true;
        config.look.seen_moved = false;
        config.look.seen_xbox_lock = false;
        config.start_flow = false;
        config.stale_after_minutes = 45;
        config.env = vec![("EDITOR".into(), "hx".into()), ("A_1".into(), "x y".into())];
        config
    }

    /// v7.8 ticket 28: lights.json v5 keeps which agent each device follows ("all" for every
    /// agent); a v4 file (none) loads every agent; a bad name is refused.
    #[test]
    fn lights_follows_round_trips_and_older_files_follow_every_agent() {
        let dir = folder("follows");
        let path = dir.join("mappings.tsv");
        let mut config = Config::default();
        config.device_lights.follows[2] = Some("claude".into());
        config.device_lights.follows[4] = Some("orca-claude".into());
        mappings::save_config(&path, &config).unwrap();
        let text = fs::read_to_string(dir.join("lights.json")).unwrap();
        let saved: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(saved["version"], LIGHTS_VERSION);
        assert_eq!(saved["follows"]["keyboard_leds"], "claude");
        assert_eq!(saved["follows"]["speakers_rgb"], "orca-claude");
        assert_eq!(saved["follows"]["mpk"], "all");
        assert_eq!(
            mappings::load_config(&path).unwrap().device_lights,
            config.device_lights
        );
        let mut bad = config.clone();
        bad.device_lights.follows[0] = Some("../x".into());
        assert!(mappings::save_config(&path, &bad).is_err());
        assert_eq!(
            fs::read_to_string(dir.join("lights.json")).unwrap(),
            text,
            "kept"
        );
        let start = text.find(",\n  \"follows\"").unwrap();
        let v4 = format!("{}\n}}\n", &text[..start])
            .replace("\"version\": 7", "\"version\": 4")
            .replacen("{\n", "{\n  \"folders\": [],\n", 1);
        fs::write(dir.join("lights.json"), v4).unwrap();
        let older = mappings::load_config(&path).unwrap().device_lights.follows;
        assert!(older.iter().all(Option::is_none), "{older:?}");
        fs::remove_dir_all(dir).unwrap();
    }

    /// v7.8 ticket 24: devices.json v3 keeps the rumble strength and length; a v2 file (none)
    /// loads medium, 300 ms; an out-of-range length is refused and the file kept.
    #[test]
    fn rumble_tuning_saves_loads_and_older_files_get_the_defaults() {
        let dir = folder("rumble-tuning");
        let path = dir.join("mappings.tsv");
        let mut config = Config::default();
        config.tuning.rumble_strength = mappings::RumbleStrength::Strong;
        config.tuning.rumble_ms = 1200;
        mappings::save_config(&path, &config).unwrap();
        before_v25(&dir);
        let text = fs::read_to_string(dir.join("devices.json")).unwrap();
        let mut saved: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(saved["version"], 14);
        assert_eq!(saved["tuning"]["rumble_strength"], "strong");
        assert_eq!(saved["tuning"]["rumble_ms"], 1200);
        assert_eq!(mappings::load_config(&path).unwrap().tuning, config.tuning);
        let mut long = config.clone();
        long.tuning.rumble_ms = 5000;
        assert!(mappings::save_config(&path, &long).is_err());
        assert_eq!(fs::read_to_string(dir.join("devices.json")).unwrap(), text);
        saved["version"] = json!(2);
        before_v6(&mut saved);
        let tuning = saved["tuning"].as_object_mut().unwrap();
        for key in ["rumble_strength", "rumble_ms", "hard_point"] {
            tuning.remove(key);
        }
        fs::write(dir.join("devices.json"), saved.to_string()).unwrap();
        let older = mappings::load_config(&path).unwrap().tuning;
        assert_eq!(
            (older.rumble_strength, older.rumble_ms),
            (mappings::RumbleStrength::Medium, 300)
        );
        fs::remove_dir_all(dir).unwrap();
    }

    /// v9 ticket 68: devices.json v14 keeps the trigger rumble setting; a v13 file loads it off,
    /// and one that names it is refused.
    #[test]
    fn trigger_rumble_saves_loads_and_is_off_in_older_files() {
        let dir = folder("trigger-rumble");
        let (path, file) = (dir.join("mappings.tsv"), dir.join("devices.json"));
        let mut config = Config::default();
        assert!(!config.tuning.rumble_triggers, "off by default");
        config.tuning.rumble_triggers = true;
        mappings::save_config(&path, &config).unwrap();
        assert!(mappings::load_config(&path).unwrap().tuning.rumble_triggers);
        before_v25(&dir);
        let mut saved: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        saved["version"] = json!(13);
        fs::write(&file, saved.to_string()).unwrap();
        let error = mappings::load_config(&path).unwrap_err().to_string();
        assert!(error.contains("rumble_triggers"), "{error}");
        let tuning = saved["tuning"].as_object_mut().unwrap();
        tuning.remove("rumble_triggers");
        fs::write(&file, saved.to_string()).unwrap();
        let older = mappings::load_config(&path).unwrap().tuning;
        assert!(!older.rumble_triggers);
        fs::remove_dir_all(dir).unwrap();
    }
    /// v7.8 ticket 25: devices.json v5 keeps the sound combos; a v4 file (none) loads none; a
    /// bad name or a combo named twice is refused and the file kept; a stray field is named.
    #[test]
    fn sound_combos_save_load_and_older_files_have_none() {
        let dir = folder("sound-combos");
        let path = dir.join("mappings.tsv");
        let mut config = Config::default();
        let named = |name: &str, label: &str| crate::sound::Named {
            name: name.into(),
            label: label.into(),
        };
        config.sound_combos = vec![
            crate::sound::Combo {
                name: "headset".into(),
                speaker: named("alsa_output.hyperx", "HyperX Analog Stereo"),
                mic: named("alsa_input.hyperx", "HyperX Mono"),
                mode: Some(crate::sound::CardMode {
                    card: named("alsa_card.hyperx", "HyperX"),
                    mode: named(
                        "output:analog-stereo+input:mono-fallback",
                        "Analog Stereo Output + Mono Input",
                    ),
                }),
            },
            crate::sound::Combo {
                name: "desk".into(),
                speaker: named("alsa_output.nommo", "Nommo Chroma"),
                mic: named("alsa_input.webcam", "C922"),
                mode: None,
            },
        ];
        mappings::save_config(&path, &config).unwrap();
        before_v25(&dir);
        let text = fs::read_to_string(dir.join("devices.json")).unwrap();
        let mut saved: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(saved["version"], 14);
        assert_eq!(
            saved["sound_combos"][0]["mode"]["card"]["name"],
            "alsa_card.hyperx"
        );
        assert_eq!(saved["sound_combos"][1]["mode"], Value::Null);
        assert_eq!(
            mappings::load_config(&path).unwrap().sound_combos,
            config.sound_combos
        );
        for bad in ["../up", "desk"] {
            let mut next = config.clone();
            next.sound_combos[0].name = bad.into();
            assert!(mappings::save_config(&path, &next).is_err(), "{bad}");
            assert_eq!(
                fs::read_to_string(dir.join("devices.json")).unwrap(),
                text,
                "{bad}"
            );
        }
        // A pad using the headset combo: deleting the combo is refused, naming the pad.
        let mut used = config.clone();
        used.mappings = vec![
            mappings::Mapping::new_action(
                crate::Control::from_note(10, 36).unwrap(),
                mappings::Input::Pad,
                crate::actions::Action::SoundCombo("headset".into()),
            )
            .unwrap(),
        ];
        mappings::save_config(&path, &used).unwrap();
        used.sound_combos.remove(0);
        let error = mappings::save_config(&path, &used).unwrap_err().to_string();
        let pad = used.mappings[0].label.clone();
        assert!(!pad.is_empty() && !pad.contains("note"), "{pad}");
        assert!(
            error.contains(&format!(
                "{pad} uses sound combo headset, which doesn't exist"
            )),
            "{error}"
        );
        mappings::save_config(&path, &config).unwrap();
        saved["sound_combos"][0]["volume"] = json!(5);
        fs::write(dir.join("devices.json"), saved.to_string()).unwrap();
        let error = mappings::load_config(&path).unwrap_err().to_string();
        assert!(
            error.contains("devices.json") && error.contains("volume"),
            "{error}"
        );
        saved["version"] = json!(4);
        before_v6(&mut saved);
        saved.as_object_mut().unwrap().remove("sound_combos");
        fs::write(dir.join("devices.json"), saved.to_string()).unwrap();
        assert!(
            mappings::load_config(&path)
                .unwrap()
                .sound_combos
                .is_empty()
        );
        fs::remove_dir_all(dir).unwrap();
    }

    /// v7.8 ticket 23: devices.json v2 keeps the layer 2 button; a v1 file loads with LB;
    /// with RB as the layer button LB is mappable and RB is refused by name, as are the Xbox
    /// button, View and Menu as the layer button. A refused save keeps the files.
    #[test]
    fn layer_button_saves_loads_and_refuses_what_it_must() {
        use crate::{Control, gamepad::LAYER_DEFAULT};
        let dir = folder("layer-button");
        let path = dir.join("mappings.tsv");
        let (lb, rb) = (Control::button(4), Control::button(5));
        let mut config = Config::default();
        assert_eq!(config.tuning.layers, [LAYER_DEFAULT], "LB by default");
        config.tuning.layers = vec![5];
        let on = |control| {
            let mut m = mappings::Mapping::new(control, "F3", "hold").unwrap();
            m.context = mappings::Context::xbox(1, 1);
            m
        };
        config.mappings.push(on(lb));
        mappings::save_config(&path, &config).unwrap();
        let saved: Value =
            serde_json::from_str(&fs::read_to_string(dir.join("devices.json")).unwrap()).unwrap();
        assert_eq!(saved["version"], DEVICES_VERSION);
        assert_eq!(saved["tuning"]["layer_buttons"], json!(["RB"]));
        let loaded = mappings::load_config(&path).unwrap();
        assert_eq!(loaded.tuning.layers, [5]);
        assert_eq!(
            loaded.mappings[0].control, lb,
            "the old layer button is mappable"
        );
        // RB has an assignment once it's the layer button: refused, nothing written.
        let before = fs::read(dir.join("devices.json")).unwrap();
        let mut taken = loaded.clone();
        taken.mappings.push(on(rb));
        let error = mappings::save_config(&path, &taken)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("RB is the layer 2 button, but it is assigned in Xbox controller"),
            "{error}"
        );
        assert_eq!(fs::read(dir.join("devices.json")).unwrap(), before);
        for (layer, name) in [
            (10, "Xbox button"),
            (8, "View"),
            (9, "Menu"),
            (40, "an Xbox button"),
        ] {
            let mut bad = loaded.clone();
            bad.tuning.layers = vec![layer];
            let error = mappings::save_config(&path, &bad).unwrap_err().to_string();
            assert!(error.contains(name), "{name}: {error}");
        }
        // v7.9 ticket 11: a v6 devices.json (one `layer_button`) loads with it as the only
        // layer button.
        before_v25(&dir);
        let file = dir.join("devices.json");
        let mut v6: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        v6["version"] = json!(6);
        before_v8(&mut v6);
        v6["tuning"]
            .as_object_mut()
            .unwrap()
            .remove("layer_buttons");
        v6["tuning"]["layer_button"] = json!("RB");
        fs::write(&file, v6.to_string()).unwrap();
        assert_eq!(mappings::load_config(&path).unwrap().tuning.layers, [5]);
        // An older devices.json (v1, no layer_button) loads with LB.
        let mut v1 = v6;
        v1["version"] = json!(1);
        for key in ["layer_button", "rumble_strength", "rumble_ms"] {
            v1["tuning"].as_object_mut().unwrap().remove(key);
        }
        before_v6(&mut v1);
        fs::write(dir.join("devices.json"), v1.to_string()).unwrap();
        let mut older = mappings::load_config(&path);
        // (Its LB mapping is now on the layer button: the file names it rather than load.)
        let error = older.as_mut().unwrap_err().to_string();
        assert!(error.contains("LB is the layer 2 button"), "{error}");
        fs::remove_dir_all(dir).unwrap();
    }

    /// v7.9 ticket 13: saved step sequences and the run:/next-prompt: steps round-trip
    /// (mappings.json v8). Refused, naming it, and the last valid files stay: a sequence that
    /// runs itself directly or through another (the cycle named), a run of an unknown saved
    /// step sequence, a next prompt of an unknown prompt sequence; in a v7 file, those steps.
    /// v7.9 ticket 78: a control whose sequence runs a saved step sequence holding a step
    /// that must be held (Suspend), directly or two levels down, must be held itself: saved
    /// held it loads held; unheld it is refused at save (the last valid file stays) and at
    /// load, naming the control and the saved sequence.
    #[test]
    fn a_sequence_running_a_held_saved_sequence_must_be_held() {
        use crate::actions::{Action, Step, System};
        let dir = folder("held-through-run");
        let path = dir.join("mappings.tsv");
        let pad = crate::Control::from_note(10, 36).unwrap();
        let mut config = Config {
            step_sequences: vec![
                (
                    "off".into(),
                    vec![Step::Do(Action::System(System::Suspend))],
                ),
                ("outer".into(), vec![Step::Run("off".into())]),
            ],
            ..Config::default()
        };
        for name in ["off", "outer"] {
            let run = Action::Sequence(vec![Step::Keys(vec!["F1".into()]), Step::Run(name.into())]);
            let mut held = mappings::Mapping::new_action(pad, mappings::Input::Pad, run).unwrap();
            held.risky = true;
            config.mappings = vec![held];
            mappings::save_config(&path, &config).unwrap();
            assert!(
                mappings::load_config(&path).unwrap().mappings[0].risky,
                "{name}"
            );
            let text = fs::read_to_string(dir.join("mappings.json")).unwrap();

            let mut unheld = config.clone();
            unheld.mappings[0].risky = false;
            let error = mappings::save_config(&path, &unheld)
                .unwrap_err()
                .to_string();
            assert!(
                error.contains(&pad.label()) && error.contains(name) && error.contains("held"),
                "{error}"
            );
            assert_eq!(fs::read_to_string(dir.join("mappings.json")).unwrap(), text);

            // A file that says it isn't held is refused when it's read, never run unheld.
            let mut saved: Value = serde_json::from_str(&text).unwrap();
            saved["akai"]["programs"][0]["mappings"][0]["risky"] = json!(false);
            fs::write(dir.join("mappings.json"), saved.to_string()).unwrap();
            let error = mappings::load_config(&path).unwrap_err().to_string();
            assert!(
                error.contains(&pad.label()) && error.contains(name),
                "{error}"
            );
            fs::write(dir.join("mappings.json"), &text).unwrap();
        }
        fs::remove_dir_all(dir).unwrap();
    }

    /// v7.9 ticket 82: the two Fedora updates are held commands in core: as a control, a
    /// sequence step or inside a saved sequence, unheld they are refused at save (the last
    /// valid file stays) and at load, naming the control; held they round-trip.
    #[test]
    fn fedora_updates_must_be_held_wherever_they_sit() {
        use crate::actions::{Action, Step, UPDATES};
        let dir = folder("updates-held");
        let path = dir.join("mappings.tsv");
        let pad = crate::Control::from_note(10, 36).unwrap();
        for (line, _) in UPDATES {
            let update = Action::Command {
                window: "updates".into(),
                dir: "/tmp".into(),
                line: line.into(),
            };
            let forms = [
                (update.clone(), Vec::new()),
                (Action::Sequence(vec![Step::Do(update.clone())]), Vec::new()),
                (
                    Action::Sequence(vec![Step::Run("upd".into())]),
                    vec![("upd".to_owned(), vec![Step::Do(update.clone())])],
                ),
            ];
            for (action, library) in forms {
                let mut config = Config {
                    step_sequences: library,
                    ..Config::default()
                };
                let made = mappings::Mapping::new_action(pad, mappings::Input::Pad, action.clone())
                    .unwrap();
                config.mappings = vec![made];
                config.mappings[0].risky = true;
                mappings::save_config(&path, &config).unwrap();
                assert!(
                    mappings::load_config(&path).unwrap().mappings[0].risky,
                    "{action:?}"
                );
                let text = fs::read_to_string(dir.join("mappings.json")).unwrap();

                let mut unheld = config.clone();
                unheld.mappings[0].risky = false;
                let error = mappings::save_config(&path, &unheld)
                    .unwrap_err()
                    .to_string();
                assert!(error.contains("held"), "{action:?}: {error}");
                assert_eq!(fs::read_to_string(dir.join("mappings.json")).unwrap(), text);

                let mut saved: Value = serde_json::from_str(&text).unwrap();
                saved["akai"]["programs"][0]["mappings"][0]["risky"] = json!(false);
                fs::write(dir.join("mappings.json"), saved.to_string()).unwrap();
                let error = mappings::load_config(&path).unwrap_err().to_string();
                assert!(error.contains("held"), "{action:?}: {error}");
                assert!(error.contains(&pad.label()), "names the control: {error}");
                fs::write(dir.join("mappings.json"), &text).unwrap();
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }

    /// v7.9 ticket 79, the user's choice (30 Nov 2026): Empty trash, an app that closes on
    /// its second press and any command are always held. Unheld in a current file they are
    /// refused at load; an older file (mappings.json v8) loads them held. A command as a
    /// sequence step stays opt-in (not chosen).
    #[test]
    fn chosen_actions_are_always_held_and_older_files_load_them_held() {
        use crate::actions::{Action, Step, System};
        let dir = folder("forced-holds");
        let path = dir.join("mappings.tsv");
        let pad = crate::Control::from_note(10, 36).unwrap();
        let command = Action::Command {
            window: "w".into(),
            dir: "/tmp".into(),
            line: "make test".into(),
        };
        let chosen = [
            Action::System(System::EmptyTrash),
            Action::AppToggle {
                path: "/usr/share/applications/org.gnome.Nautilus.desktop".into(),
                close: true,
            },
            command.clone(),
        ];
        for action in chosen {
            let made =
                mappings::Mapping::new_action(pad, mappings::Input::Pad, action.clone()).unwrap();
            assert!(made.risky, "{action:?} starts held");
            let config = Config {
                mappings: vec![made],
                ..Config::default()
            };
            mappings::save_config(&path, &config).unwrap();
            assert!(mappings::load_config(&path).unwrap().mappings[0].risky);
            before_v25(&dir);
            let text = fs::read_to_string(dir.join("mappings.json")).unwrap();
            let mut saved: Value = serde_json::from_str(&text).unwrap();
            saved["mappings"][0]["risky"] = json!(false);
            fs::write(dir.join("mappings.json"), saved.to_string()).unwrap();
            super::forget(&dir.join("mappings.json"));
            let error = mappings::load_config(&path).unwrap_err().to_string();
            assert!(
                error.contains("held") && error.contains(&pad.label()),
                "{error}"
            );
            // The same in a file from before the change: loads held (a safe default).
            saved["version"] = json!(8);
            fs::write(dir.join("mappings.json"), saved.to_string()).unwrap();
            super::forget(&dir.join("mappings.json"));
            assert!(
                mappings::load_config(&path).unwrap().mappings[0].risky,
                "{action:?}"
            );
        }
        // Not chosen: a sequence with a command step can still fire on a press.
        let step = Action::Sequence(vec![Step::Do(command)]);
        let made = mappings::Mapping::new_action(pad, mappings::Input::Pad, step).unwrap();
        assert!(!made.risky);
        let config = Config {
            mappings: vec![made],
            ..Config::default()
        };
        mappings::save_config(&path, &config).unwrap();
        assert!(!mappings::load_config(&path).unwrap().mappings[0].risky);
        fs::remove_dir_all(dir).unwrap();
    }

    /// v7.9 ticket 32: a pad's hard press and each MIDI device's hard-press level save and
    /// load; a level outside 1–127 or for an unknown device is refused; an older devices.json
    /// loads every level at the default (100); a hard press in an older mappings.json is refused.
    #[test]
    fn hard_presses_and_levels_round_trip() {
        let dir = folder("hard-press");
        let path = dir.join("mappings.tsv");
        let pad = crate::Control::from_note(10, 36).unwrap();
        let config = Config {
            midi_devices: vec!["Launchpad".into()],
            hard_levels: vec![("Akai".into(), 90), ("Launchpad".into(), 120)],
            mappings: vec![
                mappings::Mapping::new(pad, "Shift", "hold").unwrap(),
                mappings::Mapping::new(crate::hard_press(pad), "Ctrl", "hold").unwrap(),
            ],
            ..Config::default()
        };
        mappings::save_config(&path, &config).unwrap();
        let loaded = mappings::load_config(&path).unwrap();
        assert_eq!(loaded.hard_levels, config.hard_levels);
        assert_eq!(loaded.mappings, config.mappings);
        assert_eq!(loaded.hard_level(), 90, "the Akai is the device in use");
        assert_eq!(Config::default().hard_level(), crate::HARD_LEVEL);

        for bad in [
            vec![("Akai".to_owned(), 0)],
            vec![("Akai".into(), 128)],
            vec![("Nope".into(), 90)],
        ] {
            let mut refused = config.clone();
            refused.hard_levels = bad.clone();
            assert!(mappings::save_config(&path, &refused).is_err(), "{bad:?}");
        }
        before_v25(&dir);
        let devices = fs::read_to_string(dir.join("devices.json")).unwrap();
        let mut old: Value = serde_json::from_str(&devices).unwrap();
        old["version"] = json!(8);
        before_v12(&mut old);
        old.as_object_mut().unwrap().remove("hard_press");
        old["tuning"].as_object_mut().unwrap().remove("combo_ms");
        fs::write(dir.join("devices.json"), old.to_string()).unwrap();
        assert!(mappings::load_config(&path).unwrap().hard_levels.is_empty());
        fs::write(dir.join("devices.json"), &devices).unwrap();

        let text = fs::read_to_string(dir.join("mappings.json")).unwrap();
        let mut old: Value = serde_json::from_str(&text).unwrap();
        old["version"] = json!(9);
        fs::write(dir.join("mappings.json"), old.to_string()).unwrap();
        let error = mappings::load_config(&path).unwrap_err().to_string();
        assert!(error.contains("hard press needs version 10"), "{error}");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn saved_step_sequences_round_trip_and_cycles_are_refused() {
        use crate::actions::{Action, Step, Target};
        let dir = folder("step-sequences");
        let path = dir.join("mappings.tsv");
        let keys = |k: &str| Step::Keys(vec![k.into()]);
        let mut config = Config::default();
        let prompt = |file: &str| Action::Prompt {
            file: file.into(),
            target: Target::Focused { shift: false },
            enter: true,
        };
        config.sequences = vec![("notes".into(), vec![prompt("plan"), prompt("notes")])];
        config.step_sequences = vec![
            ("inner".into(), vec![keys("F2"), keys("F3")]),
            (
                "outer".into(),
                vec![Step::Run("inner".into()), Step::NextPrompt("notes".into())],
            ),
        ];
        let pad = crate::Control::from_note(10, 36).unwrap();
        config.mappings = vec![
            mappings::Mapping::new_action(
                pad,
                mappings::Input::Pad,
                Action::Sequence(vec![keys("F1"), Step::Run("outer".into())]),
            )
            .unwrap(),
        ];
        mappings::save_config(&path, &config).unwrap();
        assert_eq!(mappings::load_config(&path).unwrap(), config);
        let saved: Value =
            serde_json::from_str(&fs::read_to_string(dir.join("mappings.json")).unwrap()).unwrap();
        assert_eq!(saved["version"], json!(MAPPINGS_VERSION));
        assert_eq!(saved["step_sequences"][1]["name"], "outer");
        let text = fs::read_to_string(dir.join("mappings.json")).unwrap();
        let refused = |change: &dyn Fn(&mut Config)| {
            let mut bad = config.clone();
            change(&mut bad);
            let error = mappings::save_config(&path, &bad).unwrap_err().to_string();
            assert_eq!(fs::read_to_string(dir.join("mappings.json")).unwrap(), text);
            error
        };
        let direct = refused(&|c| c.step_sequences[0].1.push(Step::Run("inner".into())));
        assert!(
            direct.contains("can't contain themselves: inner → inner"),
            "{direct}"
        );
        let indirect = refused(&|c| c.step_sequences[0].1.push(Step::Run("outer".into())));
        assert!(indirect.contains("inner → outer → inner"), "{indirect}");
        let unknown = refused(&|c| c.step_sequences[1].1.push(Step::Run("gone".into())));
        assert!(
            unknown.contains(
                "saved step sequence outer runs saved step sequence gone, which doesn't exist"
            ),
            "{unknown}"
        );
        let no_prompts = refused(&|c| c.sequences.clear());
        assert!(
            no_prompts.contains("sends the next prompt of notes, which doesn't exist"),
            "{no_prompts}"
        );
        // A v7 file can't hold them.
        before_v25(&dir);
        let text = fs::read_to_string(dir.join("mappings.json")).unwrap();
        let mut v7: Value = serde_json::from_str(&text).unwrap();
        v7["version"] = json!(7);
        v7.as_object_mut().unwrap().remove("step_sequences");
        fs::write(dir.join("mappings.json"), v7.to_string()).unwrap();
        let error = mappings::load_config(&path).unwrap_err().to_string();
        assert!(
            error.contains("run: and next-prompt: steps need version 8"),
            "{error}"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    /// v7.9 ticket 27: a button's tap, hold and double-tap, and the two times, round-trip
    /// (mappings.json v7, devices.json v8). Older files: a v6 mappings.json has every mapping a
    /// press (a hold in it is refused), a v7 devices.json loads 400 and 300 ms. Refused, naming
    /// the button: a tap that holds its keys or is risky beside a hold or double-tap, a hold on
    /// a layer button, times out of range; the last valid files stay.
    #[test]
    fn taps_holds_and_double_taps_round_trip_and_old_files_are_presses() {
        use crate::gamepad::{Press, with_press};
        let dir = folder("presses");
        let path = dir.join("mappings.tsv");
        let a = crate::Control::button(0);
        let mut config = Config::default();
        config.tuning.hold_ms = 550;
        config.tuning.double_ms = 250;
        config.mappings = vec![
            mappings::Mapping::new(a, "F1", "tap").unwrap(),
            mappings::Mapping::new(with_press(a, Press::Hold), "F2", "hold").unwrap(),
            mappings::Mapping::new(with_press(a, Press::Double), "F3", "tap").unwrap(),
        ];
        mappings::save_config(&path, &config).unwrap();
        assert_eq!(mappings::load_config(&path).unwrap(), config);
        let read = |file: &str| -> Value {
            serde_json::from_str(&fs::read_to_string(dir.join(file)).unwrap()).unwrap()
        };
        let (devices, saved) = (read("devices.json"), read("mappings.json"));
        assert_eq!(
            (saved["version"].clone(), devices["version"].clone()),
            (json!(MAPPINGS_VERSION), json!(DEVICES_VERSION))
        );
        assert_eq!(
            (
                devices["tuning"]["hold_ms"].clone(),
                devices["tuning"]["double_ms"].clone()
            ),
            (json!(550), json!(250))
        );
        let directions = (saved["xbox"]["programs"][0]["layers"][0]["mappings"]
            .as_array()
            .unwrap()
            .iter())
        .map(|m| m["direction"].clone())
        .collect::<Vec<_>>();
        assert_eq!(directions, [json!(0), json!(2), json!(3)]);
        // Refused, and the last valid files stay.
        let text = fs::read_to_string(dir.join("mappings.json")).unwrap();
        let refused = |change: &dyn Fn(&mut Config)| {
            let mut bad = config.clone();
            change(&mut bad);
            let error = mappings::save_config(&path, &bad).unwrap_err().to_string();
            assert_eq!(fs::read_to_string(dir.join("mappings.json")).unwrap(), text);
            error
        };
        let held = refused(&|c| c.mappings[0] = mappings::Mapping::new(a, "F1", "hold").unwrap());
        assert!(
            held.contains("Xbox A holds its keys while pressed")
                && held.contains("change its press to tap"),
            "{held}"
        );
        let risky = refused(&|c| c.mappings[0].risky = true);
        assert!(
            risky.contains("put the risky action on the hold"),
            "{risky}"
        );
        let lb = crate::Control::button(crate::gamepad::LAYER_DEFAULT);
        let layer = refused(&|c| {
            c.mappings
                .push(mappings::Mapping::new(with_press(lb, Press::Hold), "F4", "tap").unwrap())
        });
        assert!(
            layer.contains("Xbox LB is a layer button: it takes no hold"),
            "{layer}"
        );
        let slow = refused(&|c| c.tuning.hold_ms = 1000);
        assert!(slow.contains("hold time must be 200–900 ms"), "{slow}");
        // A v6 mappings.json is presses only; a hold in one is refused by its version.
        before_v25(&dir);
        let (devices, mut v6) = (read("devices.json"), read("mappings.json"));
        v6["version"] = json!(6);
        fs::write(dir.join("mappings.json"), v6.to_string()).unwrap();
        let error = mappings::load_config(&path).unwrap_err().to_string();
        assert!(
            error.contains("a hold or double-tap needs version 7"),
            "{error}"
        );
        v6["mappings"].as_array_mut().unwrap().truncate(1);
        fs::write(dir.join("mappings.json"), v6.to_string()).unwrap();
        let mut v7 = devices.clone();
        v7["version"] = json!(7);
        before_v8(&mut v7);
        fs::write(dir.join("devices.json"), v7.to_string()).unwrap();
        let old = mappings::load_config(&path).unwrap();
        assert_eq!(old.mappings, config.mappings[..1]);
        assert_eq!((old.tuning.hold_ms, old.tuning.double_ms), (400, 300));
        fs::remove_dir_all(dir).unwrap();
    }

    /// v7.9 ticket 11: devices.json v7 saves one button per layer and mappings.json v5 an
    /// assignment on layer 3 (context 223); both load back equal. A v5 devices.json loads
    /// with LB as the only layer button, a v4 mappings.json as it is.
    #[test]
    fn layer_buttons_and_layer_3_round_trip_and_old_files_have_lb_only() {
        use crate::{Control, gamepad::LAYER_DEFAULT};
        let dir = folder("eight-layers");
        let path = dir.join("mappings.tsv");
        let mut config = Config::default();
        config.tuning.layers = vec![LAYER_DEFAULT, 5]; // LB layer 2, RB layer 3
        let mut a = mappings::Mapping::new(Control::button(0), "F3", "tap").unwrap();
        a.context = mappings::Context::xbox(1, 3);
        config.mappings.push(a);
        mappings::save_config(&path, &config).unwrap();
        assert_eq!(mappings::load_config(&path).unwrap(), config);
        let read = |file: &str| -> Value {
            serde_json::from_str(&fs::read_to_string(dir.join(file)).unwrap()).unwrap()
        };
        let (devices, saved) = (read("devices.json"), read("mappings.json"));
        assert_eq!(
            (devices["version"].clone(), saved["version"].clone()),
            (json!(DEVICES_VERSION), json!(MAPPINGS_VERSION))
        );
        assert_eq!(devices["tuning"]["layer_buttons"], json!(["LB", "RB"]));
        assert_eq!(saved["xbox"]["programs"][0]["layers"][0]["layer"], 3);
        before_v25(&dir);
        let (devices, saved) = (read("devices.json"), read("mappings.json"));
        assert_eq!(saved["mappings"][0]["context"], 223);
        // Older files: devices.json v5 (one layer_button, LB), mappings.json v4 (no layer 3).
        let mut old = devices;
        old["version"] = json!(5);
        old["tuning"]
            .as_object_mut()
            .unwrap()
            .remove("layer_buttons");
        old["tuning"]["layer_button"] = json!("LB");
        before_v6(&mut old);
        fs::write(dir.join("devices.json"), old.to_string()).unwrap();
        let mut v4 = saved;
        v4["version"] = json!(4);
        v4["mappings"] = json!([]);
        fs::write(dir.join("mappings.json"), v4.to_string()).unwrap();
        let loaded = mappings::load_config(&path).unwrap();
        assert_eq!(
            loaded.tuning.layers,
            [LAYER_DEFAULT],
            "LB is the only layer button"
        );
        assert!(loaded.mappings.is_empty());
        fs::remove_dir_all(dir).unwrap();
    }

    /// v7.9 ticket 112: no layer buttons saves as devices.json v10 with an empty list and
    /// loads as none (never LB again); LB's assignment loads as an ordinary button's. A v9
    /// file loads with its layer buttons unchanged (an empty list there is refused, as
    /// before) and saves as v10.
    #[test]
    fn no_layer_buttons_round_trip_and_a_v9_file_keeps_its_layers() {
        use crate::Control;
        let dir = folder("no-layers");
        let path = dir.join("mappings.tsv");
        let mut config = Config::default();
        config.tuning.layers = Vec::new();
        let mut lb = mappings::Mapping::new(Control::button(4), "F3", "tap").unwrap();
        lb.context = mappings::Context::xbox(1, 1);
        config.mappings.push(lb);
        mappings::save_config(&path, &config).unwrap();
        let file = dir.join("devices.json");
        let read =
            || -> Value { serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap() };
        let saved = read();
        assert_eq!(saved["version"], json!(DEVICES_VERSION));
        assert_eq!(saved["tuning"]["layer_buttons"], json!([]));
        assert_eq!(mappings::load_config(&path).unwrap(), config);
        // A v9 file: its layer buttons load unchanged; saved again, it is current.
        config.tuning.layers = vec![5, 6];
        config.mappings.clear();
        mappings::save_config(&path, &config).unwrap();
        before_v25(&dir);
        let mut v9 = read();
        v9["version"] = json!(9);
        before_v12(&mut v9);
        v9["tuning"].as_object_mut().unwrap().remove("combo_ms");
        fs::write(&file, v9.to_string()).unwrap();
        super::forget(&file);
        let loaded = mappings::load_config(&path).unwrap();
        assert_eq!(loaded.tuning.layers, [5, 6]);
        mappings::save_config(&path, &loaded).unwrap();
        assert_eq!(read()["version"], json!(DEVICES_VERSION));
        // A v9 file never held an empty list: refused, naming the field.
        v9["tuning"]["layer_buttons"] = json!([]);
        fs::write(&file, v9.to_string()).unwrap();
        super::forget(&file);
        let error = mappings::load_config(&path).unwrap_err().to_string();
        assert!(error.contains("layer_buttons"), "{error}");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn invalid_combos_and_windows_leave_the_last_config_on_disk() {
        use crate::{Control, gamepad::button_combo};
        let dir = folder("reserved-combos");
        let path = dir.join("mappings.tsv");
        let (x, y) = (Control::button(2), Control::button(3));
        assert!(button_combo(x, x).is_none());
        for reserved in [8, 9, 10] {
            // View, Menu and Xbox
            assert!(button_combo(x, Control::button(reserved)).is_none());
        }
        let mut config = Config::default();
        let combo = button_combo(x, y).unwrap();
        let mut mapping = mappings::Mapping::new(combo, "F6", "tap").unwrap();
        mapping.context = mappings::Context::xbox(1, 1);
        config.mappings.push(mapping.clone());
        mappings::save_config(&path, &config).unwrap();
        assert_eq!(mappings::load_config(&path).unwrap(), config);
        let devices = fs::read(dir.join("devices.json")).unwrap();
        let mappings = fs::read(dir.join("mappings.json")).unwrap();

        config.tuning.layers = vec![y.id];
        let error = mappings::save_config(&path, &config)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("Xbox Y is a layer button: it takes no combo"),
            "{error}"
        );
        config.tuning.layers.clear();
        config.tuning.combo_ms = 101;
        let error = mappings::save_config(&path, &config)
            .unwrap_err()
            .to_string();
        assert!(error.contains("combo time must be 20–100 ms"), "{error}");
        assert_eq!(fs::read(dir.join("devices.json")).unwrap(), devices);
        assert_eq!(fs::read(dir.join("mappings.json")).unwrap(), mappings);
        fs::remove_dir_all(dir).unwrap();
    }

    /// v7.9 ticket 173: saves by this process, one after another and after its own load,
    /// succeed; a save after another process rewrote the config writes nothing and names
    /// the stage, and a load in between doesn't take the change in.
    #[test]
    fn a_save_refuses_a_config_changed_outside_this_process() {
        let dir = folder("outside");
        let path = dir.join("mappings.tsv");
        let mut config = Config::default();
        mappings::save_config(&path, &config).unwrap(); // the first save: nothing known yet
        super::forget(&path); // a new process: its own load, then its saves
        let mut config2 = mappings::load_config(&path).unwrap();
        config2.look.theme = "Dracula".into();
        mappings::save_config(&path, &config2).unwrap();
        config2.look.theme = "Nord".into();
        mappings::save_config(&path, &config2).unwrap();
        // Another process saves its own theme.
        config.look.theme = "Gruvbox Dark".into();
        fs::write(
            dir.join("settings.json"),
            text("settings.json", &config).unwrap(),
        )
        .unwrap();
        let files = || FILES.map(|f| fs::read_to_string(dir.join(f)).ok());
        let outside = files();
        let history = fs::read_dir(mappings::history_dir(&path)).unwrap().count();
        config2.look.theme = "One Dark".into();
        let error = mappings::save_config(&path, &config2)
            .unwrap_err()
            .to_string();
        assert!(
            error.starts_with("file I/O: saved configuration changed outside this session"),
            "{error}"
        );
        let loaded = mappings::load_config(&path).unwrap();
        assert_eq!(loaded.look.theme, "Gruvbox Dark");
        assert!(
            mappings::save_config(&path, &loaded).is_err(),
            "a load doesn't take it in"
        );
        assert_eq!(files(), outside, "nothing written");
        assert_eq!(
            fs::read_dir(mappings::history_dir(&path)).unwrap().count(),
            history
        );
        // v7.9 ticket 205: the user's Reload takes it in; the next save goes ahead.
        let mut reloaded = super::reload(&path).unwrap();
        assert_eq!(reloaded.look.theme, "Gruvbox Dark");
        reloaded.look.theme = "Nord".into();
        mappings::save_config(&path, &reloaded).unwrap();
        assert_eq!(mappings::load_config(&path).unwrap().look.theme, "Nord");
        // A config on disk that doesn't load changes nothing: saves still go ahead.
        let good = files();
        fs::write(dir.join("settings.json"), "{ not json").unwrap();
        assert!(super::reload(&path).is_err());
        fs::write(dir.join("settings.json"), good[0].as_deref().unwrap()).unwrap();
        mappings::save_config(&path, &reloaded).unwrap();
        // Every config file gone, the old mappings.tsv backup left (ticket 197): Reload
        // refuses, never moves the backup in, and nothing changes (review of ticket 205).
        fs::write(
            &path,
            exchange::serialize_config(&Config::default()).unwrap(),
        )
        .unwrap();
        for file in FILES {
            fs::remove_file(dir.join(file)).unwrap();
        }
        let error = super::reload(&path).unwrap_err().to_string();
        assert!(error.starts_with("file I/O: "), "{error}");
        assert_eq!(files(), [None, None, None, None, None], "nothing moved in");
        let error = super::reload(&path).unwrap_err().to_string();
        assert!(
            error.starts_with("file I/O: "),
            "a second Reload too: {error}"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    /// Ticket 194: settings.json saves and loads back equal, and holds what it says.
    #[test]
    fn settings_json_round_trips() {
        let dir = folder("round-trip");
        let path = dir.join("mappings.tsv");
        let config = changed();
        mappings::save_config(&path, &config).unwrap();
        assert_eq!(mappings::load_config(&path).unwrap(), config);
        let saved: Value =
            serde_json::from_str(&fs::read_to_string(dir.join("settings.json")).unwrap()).unwrap();
        assert_eq!(saved["version"], SETTINGS_VERSION);
        assert_eq!(saved["theme"], "Nord");
        assert_eq!(saved["agents_view"], "gallery");
        assert_eq!(saved["env"][0]["name"], "EDITOR");
        // A change in settings.json alone is what loads.
        let edited = fs::read_to_string(dir.join("settings.json"))
            .unwrap()
            .replace("\"Nord\"", "\"Dracula\"");
        fs::write(dir.join("settings.json"), edited).unwrap();
        super::forget(&dir.join("settings.json"));
        assert_eq!(mappings::load_config(&path).unwrap().look.theme, "Dracula");
        // v7.9 ticket 44: the spoken feedback switched on round-trips; a v1 file has none.
        let mut spoken = config.clone();
        spoken.look.spoken = vec![crate::status::Spoken::Pause, crate::status::Spoken::Input];
        mappings::save_config(&path, &spoken).unwrap();
        assert_eq!(
            mappings::load_config(&path).unwrap().look.spoken,
            [crate::status::Spoken::Pause, crate::status::Spoken::Input]
        );
        let mut v1: Value =
            serde_json::from_str(&fs::read_to_string(dir.join("settings.json")).unwrap()).unwrap();
        v1["version"] = json!(1);
        v1.as_object_mut().unwrap().remove("spoken");
        fs::write(dir.join("settings.json"), v1.to_string()).unwrap();
        super::forget(&dir.join("settings.json"));
        assert!(mappings::load_config(&path).unwrap().look.spoken.is_empty());
        // v7.9 ticket 106: Handy as the dictation app round-trips; a v4 file has none: Flow.
        let mut handy = config.clone();
        handy.dictation = mappings::Dictation::Handy;
        mappings::save_config(&path, &handy).unwrap();
        let saved = fs::read_to_string(dir.join("settings.json")).unwrap();
        assert!(saved.contains("\"dictation\": \"handy\""), "{saved}");
        assert_eq!(
            mappings::load_config(&path).unwrap().dictation,
            mappings::Dictation::Handy
        );
        let mut v4: Value = serde_json::from_str(&saved).unwrap();
        v4["version"] = json!(4);
        v4.as_object_mut().unwrap().remove("dictation");
        fs::write(dir.join("settings.json"), v4.to_string()).unwrap();
        super::forget(&dir.join("settings.json"));
        assert_eq!(
            mappings::load_config(&path).unwrap().dictation,
            mappings::Dictation::Flow
        );
    }

    /// v7.9 ticket 15: mappings.json v14 keeps which prompts are single use; a v13 file has
    /// none; a name that could leave the prompts folder is refused naming the field.
    #[test]
    fn single_use_prompts_round_trip_and_older_files_have_none() {
        let dir = folder("single-use");
        let path = dir.join("mappings.tsv");
        let config = Config {
            single_use: vec!["fix-bug".into()],
            ..Config::default()
        };
        mappings::save_config(&path, &config).unwrap();
        before_v25(&dir);
        let text = fs::read_to_string(dir.join("mappings.json")).unwrap();
        assert!(
            text.contains("\"single_use\": [\n    \"fix-bug\"\n  ]"),
            "{text}"
        );
        assert_eq!(
            mappings::load_config(&path).unwrap().single_use,
            ["fix-bug"]
        );
        let mut v13: Value = serde_json::from_str(&text).unwrap();
        v13["version"] = json!(13);
        v13.as_object_mut().unwrap().remove("single_use");
        fs::write(dir.join("mappings.json"), v13.to_string()).unwrap();
        super::forget(&dir.join("mappings.json"));
        assert!(mappings::load_config(&path).unwrap().single_use.is_empty());
        let mut bad: Value = serde_json::from_str(&text).unwrap();
        bad["single_use"] = json!(["../x"]);
        fs::write(dir.join("mappings.json"), bad.to_string()).unwrap();
        super::forget(&dir.join("mappings.json"));
        let error = mappings::load_config(&path).unwrap_err().to_string();
        assert!(error.contains("single_use"), "{error}");
    }

    /// v9 ticket 26: mappings.json v24 keeps the prompt categories in order; a v23 file has
    /// none; a bad name, a name twice or a prompt in two categories is refused naming the
    /// field.
    #[test]
    fn prompt_categories_round_trip_and_older_files_have_none() {
        let dir = folder("prompt-categories");
        let path = dir.join("mappings.tsv");
        let categories = vec![
            (
                "Workflows".to_owned(),
                vec!["plan".to_owned(), "review".to_owned()],
            ),
            ("Commands".to_owned(), vec!["mcp".to_owned()]),
        ];
        let config = Config {
            prompt_categories: categories.clone(),
            ..Config::default()
        };
        mappings::save_config(&path, &config).unwrap();
        assert_eq!(
            mappings::load_config(&path).unwrap().prompt_categories,
            categories
        );
        before_v25(&dir);
        let text = fs::read_to_string(dir.join("mappings.json")).unwrap();
        let load = |value: &Value| {
            fs::write(dir.join("mappings.json"), value.to_string()).unwrap();
            super::forget(&dir.join("mappings.json"));
            mappings::load_config(&path)
        };
        let mut v23: Value = serde_json::from_str(&text).unwrap();
        v23["version"] = json!(23);
        v23.as_object_mut().unwrap().remove("prompt_categories");
        assert!(load(&v23).unwrap().prompt_categories.is_empty());
        for bad in [
            json!([{"name": "", "prompts": []}]),
            json!([{"name": "A\nB", "prompts": []}]),
            json!([{"name": "A", "prompts": []}, {"name": "A", "prompts": []}]),
            json!([{"name": "A", "prompts": ["../x"]}]),
            json!([{"name": "A", "prompts": ["p"]}, {"name": "B", "prompts": ["p"]}]),
        ] {
            let mut file: Value = serde_json::from_str(&text).unwrap();
            file["prompt_categories"] = bad.clone();
            let error = load(&file).unwrap_err().to_string();
            assert!(error.contains("prompt_categories"), "{bad}: {error}");
        }
        // Review: a save never writes a list that wouldn't load.
        super::forget(&dir.join("mappings.json"));
        mappings::save_config(&path, &config).unwrap();
        let before = fs::read_to_string(dir.join("mappings.json")).unwrap();
        let twice = Config {
            prompt_categories: vec![
                ("A".into(), vec!["p".into()]),
                ("B".into(), vec!["p".into()]),
            ],
            ..Config::default()
        };
        let error = mappings::save_config(&path, &twice)
            .unwrap_err()
            .to_string();
        assert!(
            error.starts_with("validation: ") && error.contains("one category"),
            "{error}"
        );
        assert_eq!(
            fs::read_to_string(dir.join("mappings.json")).unwrap(),
            before
        );
    }

    /// v7.9 ticket 28: a pad's hold and double-tap round-trip in v15; a v14 file holding one
    /// is refused naming the field.
    #[test]
    fn a_pads_hold_and_double_tap_need_version_15() {
        use crate::gamepad::{Press, with_press};
        let dir = folder("pad-presses");
        let path = dir.join("mappings.tsv");
        let pad = crate::Control::from_note(10, 36).unwrap();
        let config = Config {
            mappings: vec![
                mappings::Mapping::new(pad, "F5", "tap").unwrap(),
                mappings::Mapping::new(with_press(pad, Press::Hold), "F6", "tap").unwrap(),
                mappings::Mapping::new(with_press(pad, Press::Double), "F7", "tap").unwrap(),
            ],
            ..Config::default()
        };
        mappings::save_config(&path, &config).unwrap();
        assert_eq!(
            mappings::load_config(&path).unwrap().mappings,
            config.mappings
        );
        before_v25(&dir);
        let text = fs::read_to_string(dir.join("mappings.json")).unwrap();
        let mut old: Value = serde_json::from_str(&text).unwrap();
        old["version"] = json!(14);
        fs::write(dir.join("mappings.json"), old.to_string()).unwrap();
        super::forget(&dir.join("mappings.json"));
        let error = mappings::load_config(&path).unwrap_err().to_string();
        assert!(
            error.contains("hold or double-tap needs version 15"),
            "{error}"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    /// v7.9 ticket 272: a pedal's hold and double-tap (CC direction 2 and 3) round-trip in
    /// v18; a v17 file holding one is refused naming the field.
    #[test]
    fn a_pedals_hold_and_double_tap_need_version_18() {
        use crate::gamepad::{Press, with_press};
        let dir = folder("pedal-presses");
        let path = dir.join("mappings.tsv");
        let pedal = crate::Control {
            message: crate::Message::Cc,
            channel: 1,
            id: 64,
            direction: 1,
        };
        let mut config = Config::default();
        for (press, key) in [
            (Press::Tap, "F5"),
            (Press::Hold, "F6"),
            (Press::Double, "F7"),
        ] {
            let mut m = mappings::Mapping::new(with_press(pedal, press), key, "tap").unwrap();
            m.input = mappings::Input::Pedal;
            m.label = format!("Pedal (CC64 channel 1) {press:?}");
            config.mappings.push(m);
        }
        assert_eq!(with_press(pedal, Press::Tap), pedal);
        mappings::save_config(&path, &config).unwrap();
        assert_eq!(
            mappings::load_config(&path).unwrap().mappings,
            config.mappings
        );
        before_v25(&dir);
        let text = fs::read_to_string(dir.join("mappings.json")).unwrap();
        let mut old: Value = serde_json::from_str(&text).unwrap();
        old["version"] = json!(17);
        fs::write(dir.join("mappings.json"), old.to_string()).unwrap();
        super::forget(&dir.join("mappings.json"));
        let error = mappings::load_config(&path).unwrap_err().to_string();
        assert!(
            error.contains("a pedal's hold or double-tap needs version 18"),
            "{error}"
        );
        // A knob on the same CC can't keep the pedal's hold: refused, the file kept.
        mappings::save_config(&path, &config).unwrap();
        let before = fs::read(dir.join("mappings.json")).unwrap();
        let mut knob = config.clone();
        knob.mappings[0] = mappings::Mapping::new(
            crate::Control {
                direction: -1,
                ..pedal
            },
            "Ctrl+Z",
            "pulse",
        )
        .unwrap();
        knob.mappings[0].input = mappings::Input::Knob { step: 4 };
        let error = mappings::save_config(&path, &knob).unwrap_err().to_string();
        assert!(error.contains("uses that CC"), "{error}");
        assert_eq!(fs::read(dir.join("mappings.json")).unwrap(), before);
        fs::remove_dir_all(dir).unwrap();
    }

    /// v7.9 ticket 285: a pedal's hold in the Default set with a knob on the same CC in an app
    /// profile, or the other way round, never runs: profiles hold Akai pads and Xbox buttons
    /// only, so both are refused on save naming the profile, and the saved file stays as it
    /// was. Fails if profiles ever hold knobs or pedals: then check the Default set and each
    /// profile together (`overlay`), as ticket 272 checks one set.
    #[test]
    fn a_pedal_press_and_a_profile_knob_on_one_cc_are_refused() {
        use crate::gamepad::{Press, with_press};
        let dir = folder("pedal-profile-cc");
        let path = dir.join("mappings.tsv");
        let pedal = crate::Control {
            message: crate::Message::Cc,
            channel: 1,
            id: 64,
            direction: 1,
        };
        let mut hold = mappings::Mapping::new(with_press(pedal, Press::Hold), "F6", "tap").unwrap();
        hold.input = mappings::Input::Pedal;
        hold.label = "Pedal hold".into();
        let knob_control = crate::Control {
            direction: -1,
            ..pedal
        };
        let mut knob = mappings::Mapping::new(knob_control, "Ctrl+Z", "pulse").unwrap();
        knob.input = mappings::Input::Knob { step: 4 };
        knob.label = "Knob 4".into();
        mappings::save_config(&path, &Config::default()).unwrap();
        let before = fs::read(dir.join("mappings.json")).unwrap();
        for (default, profiled) in [(hold.clone(), knob.clone()), (knob, hold)] {
            let config = Config {
                mappings: vec![default],
                profiles: vec![mappings::Profile {
                    name: "Writing".into(),
                    apps: vec!["org.gnome.TextEditor.desktop".into()],
                    mappings: vec![profiled],
                }],
                ..Config::default()
            };
            let error = mappings::save_config(&path, &config)
                .unwrap_err()
                .to_string();
            assert!(
                error.starts_with("validation: ") && error.contains("profile Writing"),
                "{error}"
            );
            assert_eq!(fs::read(dir.join("mappings.json")).unwrap(), before);
        }
        fs::remove_dir_all(dir).unwrap();
    }

    /// v7.9 ticket 292: a knob on a pedal's CC is refused naming the pedal once, by its
    /// tap's label (or its hold's without " hold"), and the knob; a knob turning up (also
    /// direction 1) is never taken for the pedal's tap. The file stays.
    #[test]
    fn a_knob_on_a_pedals_cc_names_the_pedal_once() {
        use crate::gamepad::{Press, with_press};
        let dir = folder("pedal-cc-share-name");
        let path = dir.join("mappings.tsv");
        let pedal = crate::Control {
            message: crate::Message::Cc,
            channel: 1,
            id: 64,
            direction: 1,
        };
        let mut tap = mappings::Mapping::new(pedal, "F5", "tap").unwrap();
        tap.input = mappings::Input::Pedal;
        tap.label = "Pedal (CC64 channel 1)".into();
        let mut hold = mappings::Mapping::new(with_press(pedal, Press::Hold), "F6", "tap").unwrap();
        hold.input = mappings::Input::Pedal;
        hold.label = "Pedal (CC64 channel 1) hold".into();
        let knob = |direction| {
            let control = crate::Control { direction, ..pedal };
            let mut knob = mappings::Mapping::new(control, "Ctrl+Z", "pulse").unwrap();
            knob.input = mappings::Input::Knob { step: 4 };
            knob.label = "Knob 4".into();
            knob
        };
        mappings::save_config(&path, &Config::default()).unwrap();
        let before = fs::read(dir.join("mappings.json")).unwrap();
        for list in [vec![tap, hold.clone(), knob(-1)], vec![hold, knob(1)]] {
            let config = Config {
                mappings: list,
                ..Config::default()
            };
            let error = mappings::save_config(&path, &config)
                .unwrap_err()
                .to_string();
            assert!(
                error.starts_with(
                    "validation: Pedal (CC64 channel 1)'s hold is on CC64, but Knob 4 uses that CC"
                ) && error.matches("Pedal (CC64").count() == 1,
                "{error}"
            );
            assert_eq!(fs::read(dir.join("mappings.json")).unwrap(), before);
        }
        fs::remove_dir_all(dir).unwrap();
    }

    /// v7.9 ticket 286: a pedal whose tap holds its keys and that has a hold is refused naming
    /// the pedal by its saved label, as lists do, never by its raw CC identity; the file stays.
    #[test]
    fn a_pedal_error_names_the_pedal_by_its_label() {
        use crate::gamepad::{Press, with_press};
        let dir = folder("pedal-error-name");
        let path = dir.join("mappings.tsv");
        let pedal = crate::Control {
            message: crate::Message::Cc,
            channel: 1,
            id: 64,
            direction: 1,
        };
        let mut tap = mappings::Mapping::new(pedal, "Shift", "hold").unwrap();
        tap.input = mappings::Input::Pedal;
        tap.label = "Pedal (CC64 channel 1)".into();
        let mut hold = mappings::Mapping::new(with_press(pedal, Press::Hold), "F6", "tap").unwrap();
        hold.input = mappings::Input::Pedal;
        hold.label = "Pedal (CC64 channel 1) hold".into();
        mappings::save_config(&path, &Config::default()).unwrap();
        let before = fs::read(dir.join("mappings.json")).unwrap();
        let config = Config {
            mappings: vec![tap, hold],
            ..Config::default()
        };
        let error = mappings::save_config(&path, &config)
            .unwrap_err()
            .to_string();
        assert!(
            error.starts_with("validation: Pedal (CC64 channel 1) holds its keys")
                && !error.contains("cc channel"),
            "{error}"
        );
        assert_eq!(fs::read(dir.join("mappings.json")).unwrap(), before);
        fs::remove_dir_all(dir).unwrap();
    }

    /// `agents` (an agents.json) as before v5: each agent's folder instead of its project.
    fn before_v5(agents: &mut Value) {
        let map = agents.as_object_mut().unwrap();
        let projects = map.remove("projects").unwrap();
        for agent in map["agents"].as_array_mut().unwrap() {
            let agent = agent.as_object_mut().unwrap();
            let name = agent.remove("project").unwrap();
            let project = (projects.as_array().unwrap().iter()).find(|p| p["name"] == name);
            agent.insert(
                "dir".into(),
                project.map_or(json!(null), |p| p["folder"].clone()),
            );
        }
    }

    /// v9 ticket 17: an older setup's agent folders and light folders become one project per
    /// folder, with nothing lost and nothing written until the next save.
    #[test]
    fn agent_and_light_folders_become_projects_with_nothing_lost() {
        let dir = folder("projects");
        let path = dir.join("mappings.tsv");
        mappings::save_config(&path, &Config::default()).unwrap();
        let (agents, lights) = (dir.join("agents.json"), dir.join("lights.json"));
        let read = |file: &Path| -> Value {
            serde_json::from_str(&fs::read_to_string(file).unwrap()).unwrap()
        };
        let mut old = read(&agents);
        old["version"] = 4.into();
        before_v5(&mut old);
        old["agents"][0]["dir"] = "/work/site/".into();
        old["agents"][1]["dir"] = "/home/site".into();
        fs::write(&agents, old.to_string()).unwrap();
        let mut lit = read(&lights);
        lit["version"] = 5.into();
        lit["folders"] = json!([
            {"folder": "/work/site", "octave": -3},
            {"folder": "/work/my notes", "octave": 2}
        ]);
        fs::write(&lights, lit.to_string()).unwrap();
        super::forget(&agents);
        super::forget(&lights);
        let before = whole_folder(&dir);
        let loaded = mappings::load_config(&path).unwrap();
        assert_eq!(whole_folder(&dir), before, "written on the next save only");
        let projects = (loaded.projects.iter())
            .map(|p| (p.name.as_str(), p.folder.as_str(), p.light))
            .collect::<Vec<_>>();
        assert_eq!(
            projects,
            [
                ("site", "/work/site", Some(-3)),
                ("my-notes", "/work/my notes", Some(2)),
                ("site-2", "/home/site", None),
            ]
        );
        let of = |i: usize| loaded.agents[i].project.as_deref();
        assert_eq!((of(0), of(1)), (Some("site"), Some("site-2")));
        mappings::save_config(&path, &loaded).unwrap();
        super::forget(&agents);
        super::forget(&lights);
        assert_eq!(mappings::load_config(&path).unwrap(), loaded);
        assert_eq!(read(&agents)["version"], AGENTS_VERSION);
        assert!(read(&lights).get("folders").is_none());
        // Undo reads back what each save replaced: the upgrade, then a change of a light only,
        // then one of the projects only. None loses a project or keeps one that wasn't there.
        let undone = |after: &Config| {
            let steps = fs::read_dir(mappings::history_dir(&path)).unwrap();
            let files = steps.map(|e| e.unwrap().path()).filter(|p| p.is_file());
            super::before(&files.max().unwrap(), after).unwrap().config
        };
        assert_eq!(undone(&loaded).projects, loaded.projects);
        let mut dimmer = loaded.clone();
        dimmer.light_other_on = !dimmer.light_other_on;
        mappings::save_config(&path, &dimmer).unwrap();
        assert_eq!(undone(&dimmer), loaded);
        let mut more = dimmer.clone();
        more.projects[2].light = Some(1);
        more.projects
            .push(crate::projects::Project::new("api", "/work/api"));
        more.projects[3].light = Some(4);
        mappings::save_config(&path, &more).unwrap();
        assert_eq!(undone(&more), dimmer);
        fs::remove_dir_all(dir).unwrap();
    }

    /// v9 ticket 17: a renamed project's name changes in the saved presets that use it, too.
    #[test]
    fn a_project_rename_reaches_the_presets() {
        let dir = folder("project-presets");
        let path = dir.join("mappings.tsv");
        let mut config = Config {
            projects: vec![crate::projects::Project::new("site", "/work/site")],
            ..Config::default()
        };
        let start = crate::actions::Action::parse("project:site").unwrap();
        let pad = crate::Control::from_note(10, 36).unwrap();
        config.mappings =
            vec![mappings::Mapping::new_action(pad, mappings::Input::Pad, start).unwrap()];
        mappings::save_config(&path, &config).unwrap();
        let preset = dir.join("presets").join("mine.preset");
        fs::create_dir_all(preset.parent().unwrap()).unwrap();
        mappings::save_config(&preset, &config).unwrap();
        config.rename_project("site", "shop");
        assert!(
            save_project_rename(&path, &config, "site", "shop")
                .unwrap()
                .is_empty()
        );
        let loaded = mappings::load_config(&preset).unwrap();
        assert_eq!(loaded.mappings[0].action.projects(), ["shop"]);
        fs::remove_dir_all(dir).unwrap();
    }

    /// v9 ticket 17: a project has one program per device; a rename follows it everywhere, and
    /// a removal leaves no program or prompt naming it.
    #[test]
    fn a_projects_programs_prompts_and_controls_follow_it() {
        use crate::actions::{Action, ProjectDo};
        use crate::projects::{Device, Project};
        let dir = folder("project-names");
        let path = dir.join("mappings.tsv");
        let mut config = Config {
            projects: vec![Project::new("site", "/work/site")],
            ..Config::default()
        };
        config.program_projects = Default::default();
        config.program_projects[0][2] = Some("site".into());
        config.program_projects[1][4] = Some("site".into());
        config
            .prompt_projects
            .insert("review".into(), "site".into());
        config.agents[0].project = Some("site".into());
        let start = Action::Project(ProjectDo::Start("site".into()));
        let pad = crate::Control::from_note(10, 36).unwrap();
        let start = mappings::Mapping::new_action(pad, mappings::Input::Pad, start).unwrap();
        config.mappings.push(start);
        mappings::save_config(&path, &config).unwrap();
        assert_eq!(mappings::load_config(&path).unwrap(), config);
        let mut twice = config.clone();
        twice.program_projects[1][0] = Some("site".into());
        let error = mappings::save_config(&path, &twice)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("Xbox Prog 1 and Prog 5 both belong to project site"),
            "{error}"
        );
        config.rename_project("site", "shop");
        assert!(!format!("{config:?}").contains("\"site\""), "{config:?}");
        mappings::save_config(&path, &config).unwrap();
        let of = |config: &Config| Device::ALL.map(|d| config.program_of(d, "shop"));
        assert_eq!(of(&config), [Some(3), Some(5)]);
        config.remove_project("shop");
        assert_eq!(of(&config), [None, None]);
        assert!(config.prompt_projects.is_empty());
        fs::remove_dir_all(dir).unwrap();
    }

    /// v7.8 ticket 47: agents.json v2 keeps the agent installer; a v1 file (none saved)
    /// loads Auto; an unknown method is refused by name and the last valid file stays.
    #[test]
    fn agents_json_keeps_the_installer_and_v1_loads_auto() {
        let dir = folder("installer");
        let path = dir.join("mappings.tsv");
        let mut config = changed();
        config.look.agent_installer = mappings::Installer::Npm;
        mappings::save_config(&path, &config).unwrap();
        assert_eq!(mappings::load_config(&path).unwrap(), config);
        let file = dir.join("agents.json");
        let saved: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(saved["version"], AGENTS_VERSION);
        assert_eq!(saved["agent_installer"], "npm");
        let mut v1 = saved.clone();
        v1["version"] = 1.into();
        v1.as_object_mut().unwrap().remove("agent_installer");
        before_v5(&mut v1);
        fs::write(&file, serde_json::to_string_pretty(&v1).unwrap()).unwrap();
        let loaded = mappings::load_config(&path).unwrap();
        assert_eq!(loaded.look.agent_installer, mappings::Installer::Auto);
        assert_eq!(loaded.agents, config.agents);
        let mut bad = saved;
        bad["agent_installer"] = "yarn".into();
        fs::write(&file, serde_json::to_string_pretty(&bad).unwrap()).unwrap();
        let error = mappings::load_config(&path).unwrap_err().to_string();
        assert!(error.contains("agent_installer"), "{error}");
    }

    /// v9 ticket 102: agents.json v4 saves the Orca session an agent names; a v3 file, which has
    /// none, loads unchanged; a bad ID, or one on an agent outside Orca, is refused by name.
    #[test]
    fn agents_json_v4_keeps_the_chosen_orca_session_and_v3_loads_without_one() {
        let dir = folder("orca-session");
        let path = dir.join("mappings.tsv");
        let mut config = agents_changed();
        mappings::save_config(&path, &config).unwrap();
        let file = dir.join("agents.json");
        super::forget(&file);
        assert_eq!(mappings::load_config(&path).unwrap(), config);
        let mut v3: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(v3["version"], AGENTS_VERSION);
        v3["version"] = 3.into();
        for agent in v3["agents"].as_array_mut().unwrap() {
            agent.as_object_mut().unwrap().remove("session");
        }
        before_v5(&mut v3);
        fs::write(&file, serde_json::to_string_pretty(&v3).unwrap()).unwrap();
        super::forget(&file);
        let at = |config: &Config, name: &str| {
            config.agents.iter().position(|a| a.name == name).unwrap()
        };
        let review = at(&config, "review");
        config.agents[review].session = None;
        assert_eq!(mappings::load_config(&path).unwrap(), config);
        let helper = at(&config, "helper");
        for (agent, id) in [
            (review, "--all"),
            (review, ""),
            (review, "a b"),
            (helper, "ok-1"),
        ] {
            let mut bad = config.clone();
            bad.agents[agent].session = Some(id.into());
            let error = mappings::save_config(&path, &bad).unwrap_err().to_string();
            assert!(error.contains(&bad.agents[agent].name), "{error}");
            assert!(error.contains("session"), "{error}");
        }
        fs::remove_dir_all(dir).unwrap();
    }

    /// v7.9 ticket 141: agents.json v3 saves host app-server; a v2 file loads unchanged.
    /// app-server with a non-Codex launch, or with no folder, is refused naming the agent,
    /// and the last valid file stays.
    /// v9 ticket 21: a v5 file loads unchanged; host `t3-code` round-trips in v6, and a wrong
    /// model or no folder is refused at save with the last valid file kept.
    #[test]
    fn agents_json_v6_has_t3_code_and_v5_loads_unchanged() {
        let dir = folder("t3-code-host");
        let path = dir.join("mappings.tsv");
        let config = changed();
        mappings::save_config(&path, &config).unwrap();
        let file = dir.join("agents.json");
        let mut v5: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        v5["version"] = 5.into();
        fs::write(&file, serde_json::to_string_pretty(&v5).unwrap()).unwrap();
        super::forget(&file);
        assert_eq!(mappings::load_config(&path).unwrap(), config);

        let mut t3 = mappings::Agent::new("t3", "codex/gpt-5.5", "t3").unwrap();
        t3.host = mappings::Host::T3;
        t3.project = Some("work".into());
        let mut with = config;
        with.projects
            .push(crate::projects::Project::new("work", "/work"));
        with.agents.push(t3);
        mappings::save_config(&path, &with).unwrap();
        let good = fs::read_to_string(&file).unwrap();
        let saved: Value = serde_json::from_str(&good).unwrap();
        assert_eq!(saved["version"], AGENTS_VERSION);
        let last = saved["agents"].as_array().unwrap().last().unwrap();
        assert_eq!(last["host"], "t3-code");
        assert_eq!(mappings::load_config(&path).unwrap(), with);

        let mut model = with.clone();
        model.agents.last_mut().unwrap().launch = "claude".into();
        let mut no_folder = with.clone();
        no_folder.agents.last_mut().unwrap().project = None;
        for (bad, says) in [
            (model, "T3 Code agent t3: its model must be provider/model"),
            (no_folder, "t3-code agent t3 needs a folder"),
        ] {
            let error = mappings::save_config(&path, &bad).unwrap_err().to_string();
            assert!(error.contains(says), "{error}");
            assert_eq!(fs::read_to_string(&file).unwrap(), good);
        }
        fs::remove_dir_all(dir).unwrap();
    }

    /// v9 ticket 22: a v6 file loads unchanged; host `rex` round-trips in v7, without a folder too.
    #[test]
    fn agents_json_v7_has_rex_and_v6_loads_unchanged() {
        let dir = folder("rex-host");
        let path = dir.join("mappings.tsv");
        let mut config = changed();
        mappings::save_config(&path, &config).unwrap();
        let file = dir.join("agents.json");
        let mut v6: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        v6["version"] = 6.into();
        fs::write(&file, serde_json::to_string_pretty(&v6).unwrap()).unwrap();
        super::forget(&file);
        assert_eq!(mappings::load_config(&path).unwrap(), config);

        let mut rex = mappings::Agent::new("rx", "claude --model opus", "rx").unwrap();
        rex.host = mappings::Host::Rex;
        config.agents.push(rex);
        mappings::save_config(&path, &config).unwrap();
        let saved: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(saved["version"], AGENTS_VERSION);
        let last = saved["agents"].as_array().unwrap().last().unwrap();
        assert_eq!(last["host"], "rex");
        assert_eq!(mappings::load_config(&path).unwrap(), config);
        fs::remove_dir_all(dir).unwrap();
    }

    /// v9 ticket 103: a v7 file loads unchanged; a bot is saved by its Orca ID in v8, and one
    /// without a usable ID is refused with the last valid file kept.
    #[test]
    fn agents_json_v8_has_orca_bots_and_v7_loads_unchanged() {
        let dir = folder("orca-bot-host");
        let path = dir.join("mappings.tsv");
        let mut config = changed();
        mappings::save_config(&path, &config).unwrap();
        let file = dir.join("agents.json");
        let mut v7: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        v7["version"] = 7.into();
        fs::write(&file, serde_json::to_string_pretty(&v7).unwrap()).unwrap();
        super::forget(&file);
        assert_eq!(mappings::load_config(&path).unwrap(), config);

        let mut bot = mappings::Agent::new("bug", "claude", "bug").unwrap();
        bot.host = mappings::Host::OrcaBot;
        bot.session = Some("ea430a85-7272-4d7b".into());
        config.agents.push(bot);
        mappings::save_config(&path, &config).unwrap();
        let good = fs::read_to_string(&file).unwrap();
        let saved: Value = serde_json::from_str(&good).unwrap();
        assert_eq!(saved["version"], 8);
        let last = saved["agents"].as_array().unwrap().last().unwrap();
        assert_eq!(
            (&last["host"], &last["session"]),
            (&"orca-bot".into(), &"ea430a85-7272-4d7b".into())
        );
        super::forget(&file);
        assert_eq!(mappings::load_config(&path).unwrap(), config);
        for id in [None, Some("--all"), Some("a b")] {
            let mut bad = config.clone();
            bad.agents.last_mut().unwrap().session = id.map(Into::into);
            let error = mappings::save_config(&path, &bad).unwrap_err().to_string();
            assert!(error.contains("agent bug: its session must be"), "{error}");
            assert_eq!(fs::read_to_string(&file).unwrap(), good);
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn mappings_json_v27_has_herdrs_window_and_v26_loads_unchanged() {
        let dir = folder("herdr-window");
        let path = dir.join("mappings.tsv");
        let mut config = changed();
        mappings::save_config(&path, &config).unwrap();
        let file = dir.join("mappings.json");
        let mut v26: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        v26["version"] = 26.into();
        fs::write(&file, serde_json::to_string_pretty(&v26).unwrap()).unwrap();
        super::forget(&file);
        assert_eq!(mappings::load_config(&path).unwrap(), config);

        let pad = crate::Control::from_note(10, 36).unwrap();
        let sidebar = crate::actions::Action::parse("herdr:sidebar").unwrap();
        let row = mappings::Mapping::new_action(pad, mappings::Input::Pad, sidebar).unwrap();
        config.mappings.push(row);
        mappings::save_config(&path, &config).unwrap();
        let saved: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(saved["version"], MAPPINGS_VERSION);
        super::forget(&file);
        assert_eq!(mappings::load_config(&path).unwrap(), config);
        assert!(
            crate::actions::Action::parse("herdr:app.reset")
                .and_then(|a| a.validate())
                .is_err()
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn mappings_json_v28_has_the_apps_sessions_and_v27_loads_unchanged() {
        let dir = folder("chat-apps");
        let path = dir.join("mappings.tsv");
        let mut config = changed();
        mappings::save_config(&path, &config).unwrap();
        let file = dir.join("mappings.json");
        let mut v27: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        v27["version"] = 27.into();
        fs::write(&file, serde_json::to_string_pretty(&v27).unwrap()).unwrap();
        super::forget(&file);
        assert_eq!(mappings::load_config(&path).unwrap(), config);

        let new = |note, saved: &str| {
            let pad = crate::Control::from_note(10, note).unwrap();
            let action = crate::actions::Action::parse(saved).unwrap();
            mappings::Mapping::new_action(pad, mappings::Input::Pad, action).unwrap()
        };
        let session = "new-chat:claude:review:${PROJECT_DIR}/a:b";
        let chat = "codex-chat:0199a213-81c0-7800-8aa1-bbab2a035a53";
        config.mappings.extend([new(36, session), new(37, chat)]);
        mappings::save_config(&path, &config).unwrap();
        let saved: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(saved["version"], MAPPINGS_VERSION);
        super::forget(&file);
        assert_eq!(mappings::load_config(&path).unwrap(), config);

        // A folder of an unknown variable is refused, and the saved file stays.
        let before = fs::read(&file).unwrap();
        config
            .mappings
            .push(new(38, "new-chat:codex:review:${NOWHERE}"));
        let error = mappings::save_config(&path, &config).unwrap_err();
        assert!(error.to_string().contains("NOWHERE"), "{error}");
        assert_eq!(fs::read(&file).unwrap(), before);
        fs::remove_dir_all(dir).unwrap();
    }

    /// v9 ticket 166: a button and a step with a jump to a Rex agent; a bad name keeps the last
    /// valid file.
    #[test]
    fn mappings_json_v29_has_the_rex_jump_and_v28_loads_unchanged() {
        let dir = folder("rex-jump");
        let path = dir.join("mappings.tsv");
        let mut config = changed();
        mappings::save_config(&path, &config).unwrap();
        let file = dir.join("mappings.json");
        let mut v28: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        v28["version"] = 28.into();
        fs::write(&file, serde_json::to_string_pretty(&v28).unwrap()).unwrap();
        super::forget(&file);
        assert_eq!(mappings::load_config(&path).unwrap(), config);

        let jump = crate::actions::Action::RexAttach("tee".into());
        let step = crate::actions::Step::Do(jump.clone());
        for (note, action) in [
            (36, jump),
            (37, crate::actions::Action::Sequence(vec![step])),
        ] {
            let pad = crate::Control::from_note(10, note).unwrap();
            (config.mappings)
                .push(mappings::Mapping::new_action(pad, mappings::Input::Pad, action).unwrap());
        }
        mappings::save_config(&path, &config).unwrap();
        let text = fs::read_to_string(&file).unwrap();
        let saved: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(saved["version"], MAPPINGS_VERSION);
        assert!(text.contains("\"rex-attach:tee\""), "{text}");
        super::forget(&file);
        assert_eq!(mappings::load_config(&path).unwrap(), config);

        for bad in ["", "a b", "../tee", "tee;x"] {
            let bad = format!("rex-attach:{bad}");
            assert!(crate::actions::Action::parse(&bad).is_err(), "{bad}");
            let hand = text.replacen("rex-attach:tee", &bad, 1);
            fs::write(&file, &hand).unwrap();
            super::forget(&file);
            assert!(mappings::load_config(&path).is_err(), "{bad}");
            assert_eq!(fs::read_to_string(&file).unwrap(), hand);
        }
        fs::remove_dir_all(dir).unwrap();
    }

    /// v9 ticket 188.
    #[test]
    fn mappings_json_v30_has_what_needs_me_and_v29_loads_unchanged() {
        let dir = folder("what-needs-me");
        let path = dir.join("mappings.tsv");
        let mut config = changed();
        mappings::save_config(&path, &config).unwrap();
        let file = dir.join("mappings.json");
        let mut v29: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        v29["version"] = 29.into();
        fs::write(&file, serde_json::to_string_pretty(&v29).unwrap()).unwrap();
        super::forget(&file);
        assert_eq!(mappings::load_config(&path).unwrap(), config);

        let action = crate::actions::Action::WhatNeedsMe;
        let pad = crate::Control::from_note(10, 36).unwrap();
        (config.mappings)
            .push(mappings::Mapping::new_action(pad, mappings::Input::Pad, action).unwrap());
        mappings::save_config(&path, &config).unwrap();
        let text = fs::read_to_string(&file).unwrap();
        let saved: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(saved["version"], 30);
        assert!(text.contains("\"what-needs-me\""), "{text}");
        super::forget(&file);
        assert_eq!(mappings::load_config(&path).unwrap(), config);
        // The session shows it; the worker, which runs steps, can't.
        let step = "sequence:what-needs-me";
        assert!(crate::actions::Action::parse(step).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn agents_json_v3_has_app_server_and_v2_loads_unchanged() {
        let dir = folder("app-server-host");
        let path = dir.join("mappings.tsv");
        let config = changed();
        mappings::save_config(&path, &config).unwrap();
        let file = dir.join("agents.json");
        let saved: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        let mut v2 = saved.clone();
        v2["version"] = 2.into();
        for agent in v2["agents"].as_array_mut().unwrap() {
            agent.as_object_mut().unwrap().remove("session");
        }
        before_v5(&mut v2);
        fs::write(&file, serde_json::to_string_pretty(&v2).unwrap()).unwrap();
        super::forget(&file);
        assert_eq!(mappings::load_config(&path).unwrap(), config);

        let mut cx = mappings::Agent::new("cx", "codex", "cx").unwrap();
        cx.host = mappings::Host::AppServer;
        cx.project = Some("work".into());
        let mut with = config.clone();
        with.projects
            .push(crate::projects::Project::new("work", "/work"));
        with.agents.push(cx.clone());
        mappings::save_config(&path, &with).unwrap();
        let saved: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(
            saved["agents"].as_array().unwrap().last().unwrap()["host"],
            "app-server"
        );
        assert_eq!(mappings::load_config(&path).unwrap(), with);

        // Each refused at load (the file edited by hand) and at save, naming the agent.
        let good = fs::read_to_string(&file).unwrap();
        let mut not_codex = with.clone();
        not_codex.agents.last_mut().unwrap().launch = "claude".into();
        let mut no_folder = with.clone();
        no_folder.agents.last_mut().unwrap().project = None;
        for (bad, says) in [
            (not_codex, "app-server agent cx: only a Codex launch"),
            (no_folder, "app-server agent cx needs a folder"),
        ] {
            let save = mappings::save_config(&path, &bad).unwrap_err().to_string();
            assert!(save.contains(says), "{save}");
            assert_eq!(
                fs::read_to_string(&file).unwrap(),
                good,
                "the last valid file stays"
            );
            let mut text: Value = serde_json::from_str(&good).unwrap();
            let last = text["agents"].as_array_mut().unwrap().last_mut().unwrap();
            last["launch"] = bad.agents.last().unwrap().launch.clone().into();
            last["project"] = json!(bad.agents.last().unwrap().project);
            fs::write(&file, text.to_string()).unwrap();
            super::forget(&file);
            let load = mappings::load_config(&path).unwrap_err().to_string();
            assert!(load.contains(says), "{load}");
            fs::write(&file, &good).unwrap();
            super::forget(&file);
        }
    }

    /// Ticket 194: a v34 and an older `mappings.tsv` move into settings.json once, equal to
    /// what the TSV held, and the TSV stays byte for byte.
    #[test]
    fn settings_move_from_v34_and_older_tsv() {
        let v34 = exchange::serialize_config(&changed()).unwrap();
        let v15 = OLDER;
        for (name, tsv) in [("v34", v34.as_str()), ("v15", v15)] {
            let dir = folder(&format!("move-{name}"));
            let path = dir.join("mappings.tsv");
            fs::write(&path, tsv).unwrap();
            let from_tsv = exchange::load_tsv(&path).unwrap();
            let loaded = mappings::load_config(&path).unwrap();
            assert_eq!(loaded, from_tsv, "{name}");
            assert!(dir.join("settings.json").exists(), "{name}");
            assert_eq!(
                fs::read_to_string(&path).unwrap(),
                tsv,
                "{name}: TSV untouched"
            );
            // Loaded again, now from settings.json: the same.
            assert_eq!(mappings::load_config(&path).unwrap(), from_tsv, "{name}");
            assert_eq!(
                fs::read_to_string(&path).unwrap(),
                tsv,
                "{name}: TSV untouched"
            );
        }
        let dir = folder("move-v15-check");
        let path = dir.join("mappings.tsv");
        fs::write(&path, v15).unwrap();
        let loaded = mappings::load_config(&path).unwrap();
        assert!(!loaded.start_flow);
        assert_eq!(loaded.env, vec![("EDITOR".into(), "vim".into())]);
    }

    /// A staging file left by a save killed before its rename doesn't block the next save.
    #[test]
    fn a_leftover_staging_file_does_not_block_saving() {
        let dir = folder("leftover");
        let path = dir.join("mappings.tsv");
        fs::write(dir.join("settings.json.tmp"), "half").unwrap();
        mappings::save_config(&path, &changed()).unwrap();
        assert_eq!(mappings::load_config(&path).unwrap().look.theme, "Nord");
        assert!(!dir.join("settings.json.tmp").exists());
    }

    /// v7.9 ticket 252: a settings.json whose Flow shortcut breaks Flow's own rules (no
    /// modifier, over three keys, both sides of one modifier) loads with no shortcut recorded
    /// and a notice naming it and why; the file stays as it was until the next save.
    #[test]
    fn a_flow_shortcut_flow_cant_use_loads_as_none_with_a_notice() {
        let dir = folder("flow-rules");
        let path = dir.join("mappings.tsv");
        mappings::save_config(&path, &changed()).unwrap();
        let file = dir.join("settings.json");
        let good = fs::read_to_string(&file).unwrap();
        for (keys, why) in [
            ("[\"A\"]", "needs a modifier"),
            (
                "[\"Ctrl\", \"Shift\", \"Alt\", \"A\"]",
                "at most three keys",
            ),
            ("[\"Ctrl\", \"RightCtrl\"]", "left and right"),
        ] {
            let bad = good.replace(
                "\"flow_shortcut\": []",
                &format!("\"flow_shortcut\": {keys}"),
            );
            assert_ne!(bad, good);
            fs::write(&file, &bad).unwrap();
            let loaded = mappings::load_config(&path).unwrap();
            assert!(loaded.flow_shortcut.is_empty(), "{keys}");
            let notice = loaded.look.notice.unwrap_or_default();
            assert!(
                notice.contains("settings.json") && notice.contains("Flow") && notice.contains(why),
                "{keys}: {notice}"
            );
            assert_eq!(fs::read_to_string(&file).unwrap(), bad, "nothing rewritten");
        }
        // Caps Lock alone is one Flow takes for push to talk.
        let caps = good.replace("\"flow_shortcut\": []", "\"flow_shortcut\": [\"CapsLock\"]");
        fs::write(&file, &caps).unwrap();
        let loaded = mappings::load_config(&path).unwrap();
        assert_eq!(loaded.flow_shortcut, ["CapsLock"]);
        assert!(loaded.look.notice.is_none());
        fs::remove_dir_all(dir).unwrap();
    }

    /// v7.9 ticket 260: a settings.json at version 3 (before `tmux_app`) loads with no app for
    /// tmux agents and saves back at today's version with `"tmux_app": null`; a version 4 file
    /// without `tmux_app` is refused naming it and stays as it was.
    #[test]
    fn a_v3_settings_file_loads_with_no_tmux_app_and_v4_needs_it() {
        let dir = folder("settings-v3");
        let path = dir.join("mappings.tsv");
        let mut config = changed();
        config.flow_shortcut = vec!["CapsLock".into()];
        config.tmux_app = Some("org.gnome.Ptyxis.desktop".into());
        mappings::save_config(&path, &config).unwrap();
        let file = dir.join("settings.json");
        let older = |version: u64| {
            let mut value: Value =
                serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
            let map = value.as_object_mut().unwrap();
            map.insert("version".into(), version.into());
            map.remove("tmux_app");
            map.remove("dictation"); // v5
            serde_json::to_string_pretty(&value).unwrap()
        };
        let (v3, v4) = (older(3), older(4));

        fs::write(&file, &v4).unwrap();
        let error = mappings::load_config(&path).unwrap_err().to_string();
        assert!(
            error.contains("settings.json") && error.contains("`tmux_app`"),
            "{error}"
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), v4, "nothing rewritten");

        fs::write(&file, &v3).unwrap();
        // Edited outside VibeConsole, so taken in as the user's Reload does before a save.
        let loaded = reload(&path).unwrap();
        assert_eq!(loaded.tmux_app, None);
        assert_eq!(
            loaded.flow_shortcut,
            ["CapsLock"],
            "v3 keeps Flow's shortcut"
        );
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            v3,
            "loading writes nothing"
        );
        mappings::save_config(&path, &loaded).unwrap();
        let saved: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(saved["version"], SETTINGS_VERSION);
        assert_eq!(saved["tmux_app"], Value::Null);
        assert_eq!(mappings::load_config(&path).unwrap().tmux_app, None);
        fs::remove_dir_all(dir).unwrap();
    }

    /// v9 ticket 24: a settings.json at version 11 (before `tmux_popup`) loads with it off, and a
    /// version 12 file without it is refused by name.
    #[test]
    fn a_v11_settings_file_loads_with_the_pop_up_off_and_v12_needs_it() {
        let dir = folder("settings-v11");
        let path = dir.join("mappings.tsv");
        let mut config = changed();
        config.tmux_popup = true;
        mappings::save_config(&path, &config).unwrap();
        assert!(mappings::load_config(&path).unwrap().tmux_popup);
        let file = dir.join("settings.json");
        let without = |version: u64| {
            let mut value: Value =
                serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
            let map = value.as_object_mut().unwrap();
            map.insert("version".into(), version.into());
            map.remove("tmux_popup");
            serde_json::to_string_pretty(&value).unwrap()
        };
        let (v11, v12) = (without(11), without(12));
        fs::write(&file, v12).unwrap();
        let error = mappings::load_config(&path).unwrap_err().to_string();
        assert!(error.contains("`tmux_popup`"), "{error}");
        fs::write(&file, v11).unwrap();
        assert!(!reload(&path).unwrap().tmux_popup);
        fs::remove_dir_all(dir).unwrap();
    }

    /// v9 ticket 01: a settings.json at version 8 (before `passwords`) loads with none, and a
    /// version 9 file without them is refused by name.
    #[test]
    fn a_v8_settings_file_loads_with_no_passwords_and_v9_needs_them() {
        let dir = folder("settings-v8");
        let path = dir.join("mappings.tsv");
        let mut config = changed();
        config.passwords = vec![crate::passwords::SavedPassword {
            name: "login".into(),
            apps: vec!["org.gnome.Ptyxis.desktop".into()],
            varlock: None,
        }];
        mappings::save_config(&path, &config).unwrap();
        assert_eq!(mappings::load_config(&path).unwrap(), config);
        let file = dir.join("settings.json");
        let older = |version: u64| {
            let mut value: Value =
                serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
            value["version"] = version.into();
            value.as_object_mut().unwrap().remove("passwords");
            value.to_string()
        };
        let (v8, v9) = (older(8), older(9));
        fs::write(&file, v9).unwrap();
        let error = mappings::load_config(&path).unwrap_err().to_string();
        assert!(error.contains("`passwords`"), "{error}");
        fs::write(&file, v8).unwrap();
        assert!(reload(&path).unwrap().passwords.is_empty());
        fs::remove_dir_all(dir).unwrap();
    }

    /// v9 ticket 27: the varlock folder and a password's item are saved; a version 10 file loads
    /// with neither, and a version 11 one without the folder's field is refused by name.
    #[test]
    fn varlocks_folder_and_items_are_saved_and_a_v10_settings_file_has_none() {
        let dir = folder("settings-v10");
        let path = dir.join("mappings.tsv");
        let mut config = changed();
        config.varlock_dir = Some("/home/u/secrets".into());
        config.passwords = vec![crate::passwords::SavedPassword {
            name: "login".into(),
            apps: vec!["org.gnome.Ptyxis.desktop".into()],
            varlock: Some("LOGIN_PW".into()),
        }];
        mappings::save_config(&path, &config).unwrap();
        assert_eq!(mappings::load_config(&path).unwrap(), config);
        let file = dir.join("settings.json");
        let saved = fs::read_to_string(&file).unwrap();
        let edited = |edit: &dyn Fn(&mut Value)| {
            let mut value: Value = serde_json::from_str(&saved).unwrap();
            edit(&mut value);
            fs::write(&file, value.to_string()).unwrap();
        };
        for (edit, named) in [
            (
                &(|v: &mut Value| v["varlock_dir"] = "secrets".into()) as &dyn Fn(&mut Value),
                "varlock_dir",
            ),
            (&|v| v["passwords"][0]["varlock"] = "*".into(), "varlock"),
            (
                &|v| drop(v.as_object_mut().unwrap().remove("varlock_dir")),
                "`varlock_dir`",
            ),
        ] {
            edited(edit);
            let error = mappings::load_config(&path).unwrap_err().to_string();
            assert!(error.contains(named), "{error}");
        }
        edited(&|v| {
            v["version"] = 10.into();
            v.as_object_mut().unwrap().remove("varlock_dir");
            v["passwords"][0].as_object_mut().unwrap().remove("varlock");
        });
        let old = reload(&path).unwrap();
        assert_eq!(
            (&old.varlock_dir, &old.passwords[0].varlock),
            (&None, &None)
        );
        fs::remove_dir_all(dir).unwrap();
    }

    /// v7.9 ticket 282: a settings.json at version 2 (before `flow_shortcut`) loads with no
    /// Flow shortcut recorded and no notice, and saves back at today's version with
    /// `"flow_shortcut": []`; a version 3 file without `flow_shortcut` is refused naming it.
    #[test]
    fn a_v2_settings_file_loads_with_no_flow_shortcut_and_v3_needs_it() {
        let dir = folder("settings-v2");
        let path = dir.join("mappings.tsv");
        let mut config = changed();
        config.flow_shortcut = vec!["CapsLock".into()];
        mappings::save_config(&path, &config).unwrap();
        let file = dir.join("settings.json");
        let older = |version: u64| {
            let mut value: Value =
                serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
            let map = value.as_object_mut().unwrap();
            map.insert("version".into(), version.into());
            for later in ["flow_shortcut", "tmux_app", "dictation"] {
                map.remove(later); // v3, v4, v5
            }
            serde_json::to_string_pretty(&value).unwrap()
        };
        let (v2, v3) = (older(2), older(3));

        fs::write(&file, &v3).unwrap();
        let error = mappings::load_config(&path).unwrap_err().to_string();
        assert!(
            error.contains("settings.json") && error.contains("`flow_shortcut`"),
            "{error}"
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), v3, "nothing rewritten");

        fs::write(&file, &v2).unwrap();
        // Edited outside VibeConsole, so taken in as the user's Reload does before a save.
        let loaded = reload(&path).unwrap();
        assert!(
            loaded.flow_shortcut.is_empty(),
            "{:?}",
            loaded.flow_shortcut
        );
        assert_eq!(loaded.look.notice, None, "no notice for an older file");
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            v2,
            "loading writes nothing"
        );
        mappings::save_config(&path, &loaded).unwrap();
        let saved: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(saved["version"], SETTINGS_VERSION);
        assert_eq!(saved["flow_shortcut"], json!([]));
        assert!(
            mappings::load_config(&path)
                .unwrap()
                .flow_shortcut
                .is_empty()
        );
        fs::remove_dir_all(dir).unwrap();
    }

    /// v9 ticket 06: each dictation app keeps its own push-to-talk shortcut over switches and a
    /// restart. An older file's one is Wispr Flow's, whichever app it had selected.
    #[test]
    fn each_dictation_app_keeps_its_own_shortcut() {
        use mappings::Dictation::{Flow, Handy, OpenWhispr, Vocalinux};
        let dir = folder("app-shortcuts");
        let path = dir.join("mappings.tsv");
        let file = dir.join("settings.json");
        let mut config = changed();
        for (app, keys) in [(Flow, vec!["CapsLock"]), (Handy, vec!["Ctrl", "Space"])] {
            config.dictation = app;
            config.set_talk_shortcut(crate::actions::strings(&keys));
            mappings::save_config(&path, &config).unwrap();
            config = mappings::load_config(&path).unwrap();
        }
        for (app, keys) in [
            (Flow, "CapsLock"),
            (OpenWhispr, ""),
            (Handy, "Ctrl+Space"),
            (Vocalinux, ""),
            (Flow, "CapsLock"),
        ] {
            config.dictation = app;
            mappings::save_config(&path, &config).unwrap();
            config = mappings::load_config(&path).unwrap();
            assert_eq!(config.talk_shortcut().join("+"), keys, "{}", app.name());
        }
        // One cleared leaves the other's.
        config.set_talk_shortcut(Vec::new());
        mappings::save_config(&path, &config).unwrap();
        let good = fs::read_to_string(&file).unwrap();
        let saved: Value = serde_json::from_str(&good).unwrap();
        assert_eq!(saved["flow_shortcut"], json!([]));
        assert_eq!(saved["app_shortcuts"], json!({"handy": ["Ctrl", "Space"]}));

        // Refused, and the file stays as it was: an app it doesn't know, Flow's in the wrong
        // place, keys that are none, an empty one.
        for (bad, says) in [
            (json!({"dictate-o-matic": ["Ctrl"]}), "app_shortcuts"),
            (json!({"wispr-flow": ["Ctrl"]}), "Wispr Flow"),
            (json!({"handy": ["MouseLeft"]}), "Handy"),
            (json!({"handy": ["Hyper"]}), "app_shortcuts"),
            (json!({"handy": []}), "Handy"),
        ] {
            let mut value = saved.clone();
            value["app_shortcuts"] = bad;
            let text = serde_json::to_string_pretty(&value).unwrap();
            fs::write(&file, &text).unwrap();
            let error = mappings::load_config(&path).unwrap_err().to_string();
            assert!(
                error.contains("settings.json") && error.contains(says),
                "{says}: {error}"
            );
            assert_eq!(fs::read_to_string(&file).unwrap(), text);
        }
        fs::write(&file, &good).unwrap();
        config.app_shortcuts.insert(Handy, vec!["MouseLeft".into()]);
        assert!(mappings::save_config(&path, &config).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), good, "a failed save");

        // Version 12 had one shortcut, Flow's, also with another app selected.
        let mut old = saved;
        old["version"] = json!(12);
        old["dictation"] = json!("openwhispr");
        old["flow_shortcut"] = json!(["CapsLock"]);
        old.as_object_mut().unwrap().remove("app_shortcuts");
        fs::write(&file, serde_json::to_string_pretty(&old).unwrap()).unwrap();
        let mut loaded = reload(&path).unwrap();
        assert_eq!(loaded.look.notice, None);
        assert!(loaded.talk_shortcut().is_empty(), "none for OpenWhispr");
        loaded.dictation = Flow;
        assert_eq!(loaded.talk_shortcut(), ["CapsLock"]);
        mappings::save_config(&path, &loaded).unwrap();
        let saved: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(saved["version"], SETTINGS_VERSION);
        assert_eq!(saved["app_shortcuts"], json!({}));
        fs::remove_dir_all(dir).unwrap();
    }

    /// Ticket 194: an invalid settings.json is refused naming the file and the field, and
    /// stays as it was; a failed save keeps the last valid files; a failed move writes
    /// nothing.
    #[test]
    fn invalid_settings_json_is_refused_and_failed_saves_keep_the_last_files() {
        let dir = folder("invalid");
        let path = dir.join("mappings.tsv");
        mappings::save_config(&path, &changed()).unwrap();
        let file = dir.join("settings.json");
        let good = fs::read_to_string(&file).unwrap();
        for (bad, field) in [
            (
                good.replace("\"start_flow\": false", "\"start_flow\": \"no\""),
                "start_flow",
            ),
            (good.replace("\"EDITOR\"", "\"1BAD\""), "env"),
            (good.replace("\"seen_7_7\"", "\"seen_77\""), "seen_77"),
            (
                good.replace(
                    &format!("\"version\": {SETTINGS_VERSION}"),
                    &format!("\"version\": {}", SETTINGS_VERSION + 1),
                ),
                "version",
            ),
            (
                good.replace(
                    &format!("\"version\": {SETTINGS_VERSION}"),
                    "\"version\": 5",
                )
                .replace(
                    "\"dictation\": \"wispr-flow\"",
                    "\"dictation\": \"openwhispr\"",
                ),
                "dictation",
            ),
            // v7.9 ticket 109: Vocalinux needs settings v7.
            (
                good.replace(
                    &format!("\"version\": {SETTINGS_VERSION}"),
                    "\"version\": 6",
                )
                .replace(
                    "\"dictation\": \"wispr-flow\"",
                    "\"dictation\": \"vocalinux\"",
                ),
                "dictation",
            ),
            // v7.9 ticket 106: the dictation app is one of the known words.
            (
                good.replace("\"dictation\": \"wispr-flow\"", "\"dictation\": \"sh\""),
                "dictation",
            ),
            // v7.9 ticket 36: the app tmux agents are shown in is a desktop ID.
            (
                good.replace("\"tmux_app\": null", "\"tmux_app\": \"sh -c x\""),
                "tmux_app",
            ),
            // v7.9 ticket 33: Flow's shortcut is keyboard keys a shortcut can hold.
            (
                good.replace(
                    "\"flow_shortcut\": []",
                    "\"flow_shortcut\": [\"MouseLeft\"]",
                ),
                "flow_shortcut",
            ),
            (
                good.replace("\"flow_shortcut\": []", "\"flow_shortcut\": [\"Hyper\"]"),
                "flow_shortcut",
            ),
            (
                good.replace("\"spoken\": []", "\"spoken\": [\"prompts\"]"),
                "spoken",
            ),
            (good.replace("\"start_flow\": false,", ""), "start_flow"),
        ] {
            fs::write(&file, &bad).unwrap();
            let error = mappings::load_config(&path).unwrap_err().to_string();
            assert!(
                error.contains("settings.json") && error.contains(&format!("`{field}")),
                "{field}: {error}"
            );
            assert_eq!(fs::read_to_string(&file).unwrap(), bad, "nothing rewritten");
        }
        fs::write(&file, "{ not json").unwrap();
        let error = mappings::load_config(&path).unwrap_err().to_string();
        assert!(error.contains("settings.json"), "{error}");
        fs::write(&file, &good).unwrap();

        // A save that can't be staged changes no file.
        fs::create_dir(dir.join("settings.json.tmp")).unwrap();
        let mut next = changed();
        next.look.theme = "Dracula".into();
        next.start_flow = true;
        assert!(mappings::save_config(&path, &next).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), good);
        assert!(!path.exists(), "mappings.tsv is never written (ticket 197)");
        fs::remove_dir(dir.join("settings.json.tmp")).unwrap();
        mappings::save_config(&path, &next).unwrap();
        assert_eq!(mappings::load_config(&path).unwrap(), next);

        // A move that can't write leaves no file behind and names the stage.
        let dir = folder("failed-move");
        let path = dir.join("mappings.tsv");
        fs::write(&path, exchange::serialize_config(&changed()).unwrap()).unwrap();
        let before = fs::read_dir(&dir).unwrap().count();
        let mut perms = fs::metadata(&dir).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o500);
        fs::set_permissions(&dir, perms.clone()).unwrap();
        // (Skipped when the tests run as root, which can write into a read-only folder.)
        let writable = fs::File::create(dir.join("probe")).is_ok();
        let _ = fs::remove_file(dir.join("probe"));
        let result = (!writable).then(|| mappings::load_config(&path));
        std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o700);
        fs::set_permissions(&dir, perms).unwrap();
        if let Some(result) = result {
            let error = result.unwrap_err().to_string();
            assert!(error.contains("config move from mappings.tsv"), "{error}");
            assert_eq!(fs::read_dir(&dir).unwrap().count(), before);
        }
    }

    /// Lights that differ from the shipped ones in every part.
    fn lit() -> Config {
        use crate::status::{Light, Octave, Rgb, Rumble, Tempo};
        let mut config = Config {
            status_lights: false,
            projects: vec![crate::projects::Project {
                light: Some(-3),
                ..crate::projects::Project::new("work", "/home/me/work")
            }],
            light_other: 4,
            light_other_on: true,
            ..Config::default()
        };
        config.light_patterns.slow = 33;
        config.light_patterns.states[2] = (Tempo::Fast, Octave::Alternate);
        let d = &mut config.device_lights;
        d.on = [false, true, false];
        d.xbox[0] = (Light::TempoSlow, Rumble::Long);
        d.xbox_brightness = [1, 2, 3, 50];
        d.ps5[3] = ("purple", Light::Steady, Rumble::Off);
        d.keyboard_on = true;
        d.keyboard = [Light::Steady; 4];
        d.keyboard_leds = [true, false, false, true];
        // Ticket 199: a shared set with own colours and settings, an override on the speakers
        // and the mouse, every device on.
        d.rgb_shared = crate::status::RgbSet {
            rest: Rgb::Static([18, 52, 86]),
            states: [
                Rgb::Wave(Some(2)),
                Rgb::Reactive([0, 0, 255], Some(4)),
                Rgb::Breath(
                    [255, 136, 0],
                    crate::status::Timing {
                        period: Some(3000),
                        form: Some(1),
                        intensity: Some(50),
                    },
                ),
                Rgb::BreathTwo([1, 2, 3], [250, 251, 252]),
            ],
        };
        d.rgb_brightness = [200, 120, 60, 20];
        d.rgb_in_step = false; // not the default, so the round trip shows it (ticket 212)
        d.rgb_step_period = 6000; // nor this (ticket 237)
        d.held_keys = false; // nor this (v9 ticket 206)
        for device in &mut d.rgb_devices {
            device.on = true;
        }
        let mut own = d.rgb_shared;
        own.states[0] = Rgb::BreathRandom;
        d.rgb_devices[1].own = Some(own);
        own.states = [Rgb::Static([9, 9, 9]); 4];
        d.rgb_devices[3].own = Some(own);
        config
    }

    /// Ticket 195: lights.json round-trips every light part, moves from a v34 and an older
    /// `mappings.tsv` (leaving it byte for byte), and a broken one is refused by file and
    /// field without being rewritten.
    #[test]
    fn lights_json_round_trips_moves_and_refuses() {
        let dir = folder("lights");
        let path = dir.join("mappings.tsv");
        mappings::save_config(&path, &lit()).unwrap();
        assert_eq!(mappings::load_config(&path).unwrap(), lit());
        let file = dir.join("lights.json");
        let good = fs::read_to_string(&file).unwrap();
        assert!(good.contains("\"reactive #0000ff speed=4\""), "{good}");
        for (bad, field) in [
            (
                good.replace(
                    "\"reactive #0000ff speed=4\"",
                    "\"reactive #0000ff speed=5\"",
                ),
                "rgb_shared.states.needs-input",
            ),
            (
                good.replace("\"brightness\": 50", "\"brightness\": 51"),
                "xbox",
            ),
            (
                good.replace("\"needs-decision\": 200", "\"needs-decision\": 300"),
                "keyboard_rgb.brightness.needs-decision",
            ),
            (good.replace("\"slow\": 33", "\"slow\": 0"), "mpk.tempos"),
            (good.replace("\"finished\"", "\"done\""), "mpk.states.done"),
            (
                good.replace("\"tempo\": \"fast\"", "\"tempo\": \"quick\""),
                "mpk.states.needs-decision.tempo",
            ),
        ] {
            fs::write(&file, &bad).unwrap();
            super::forget(&file);
            let error = mappings::load_config(&path).unwrap_err().to_string();
            assert!(
                error.contains("lights.json") && error.contains(&format!("`{field}")),
                "{field}: {error}"
            );
            assert_eq!(fs::read_to_string(&file).unwrap(), bad);
        }

        // v7.7 ticket 209: a version 1 file's one keyboard brightness loads into all four
        // states, and the next save writes version 2 with one per state.
        let v1 = good
            .replace("\"version\": 7", "\"version\": 1")
            .replacen("{\n", "{\n  \"folders\": [],\n", 1)
            .replace("  \"rgb_in_step\": false,\n", "")
            .replace("  \"rgb_step_period\": 6000,\n", "");
        let at = v1.find("\"brightness\": {").unwrap();
        let end = at + v1[at..].find('}').unwrap() + 1;
        let v1 = format!("{}\"brightness\": 77{}", &v1[..at], &v1[end..]);
        fs::write(&file, &v1).unwrap();
        super::forget(&file);
        let old = mappings::load_config(&path).unwrap();
        assert_eq!(old.device_lights.rgb_brightness, [77; 4]);
        mappings::save_config(&path, &old).unwrap();
        let saved = fs::read_to_string(&file).unwrap();
        assert!(
            saved.contains("\"version\": 7") && saved.contains("\"thinking\": 77"),
            "{saved}"
        );
        // v7.7 ticket 212: a version 2 file (no rgb_in_step) loads it on, and the next save
        // writes version 3 with it; a version 3 file without it is refused, naming the field.
        assert!(
            good.contains("  \"rgb_in_step\": false,\n"),
            "the test's own value"
        );
        let v2 = good
            .replace("\"version\": 7", "\"version\": 2")
            .replacen("{\n", "{\n  \"folders\": [],\n", 1)
            .replace("  \"rgb_in_step\": false,\n", "")
            .replace("  \"rgb_step_period\": 6000,\n", "");
        fs::write(&file, &v2).unwrap();
        super::forget(&file);
        let old = mappings::load_config(&path).unwrap();
        assert!(old.device_lights.rgb_in_step);
        mappings::save_config(&path, &old).unwrap();
        let saved = fs::read_to_string(&file).unwrap();
        assert!(
            saved.contains("\"version\": 7") && saved.contains("\"rgb_in_step\": true"),
            "{saved}"
        );
        // v7.7 ticket 237: a version 3 file (no rgb_step_period) loads 4000; a version 4
        // file with 25000, or without it, is refused naming the field.
        assert!(good.contains("  \"rgb_step_period\": 6000,\n"), "{good}");
        let v3 = good
            .replace("\"version\": 7", "\"version\": 3")
            .replacen("{\n", "{\n  \"folders\": [],\n", 1)
            .replace("  \"rgb_step_period\": 6000,\n", "");
        fs::write(&file, &v3).unwrap();
        super::forget(&file);
        assert_eq!(
            mappings::load_config(&path)
                .unwrap()
                .device_lights
                .rgb_step_period,
            4000
        );
        for bad in [
            good.replace("\"rgb_step_period\": 6000", "\"rgb_step_period\": 25000"),
            good.replace("  \"rgb_step_period\": 6000,\n", ""),
        ] {
            fs::write(&file, &bad).unwrap();
            super::forget(&file);
            let error = mappings::load_config(&path).unwrap_err().to_string();
            assert!(
                error.contains("lights.json") && error.contains("rgb_step_period"),
                "{error}"
            );
        }
        let missing = good.replace("  \"rgb_in_step\": false,\n", "");
        fs::write(&file, &missing).unwrap();
        super::forget(&file);
        let error = mappings::load_config(&path).unwrap_err().to_string();
        assert!(
            error.contains("lights.json") && error.contains("rgb_in_step"),
            "{error}"
        );
        fs::write(&file, &good).unwrap();
        super::forget(&file);

        // v9 ticket 206: a version 6 file (no held_keys) loads it on, and the next save writes
        // version 7 with it; a version 7 file without it is refused, naming the field.
        assert!(good.contains("  \"held_keys\": false,\n"), "{good}");
        let missing = good.replace("  \"held_keys\": false,\n", "");
        fs::write(&file, &missing).unwrap();
        super::forget(&file);
        let error = mappings::load_config(&path).unwrap_err().to_string();
        assert!(
            error.contains("lights.json") && error.contains("held_keys"),
            "{error}"
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), missing);
        let v6 = missing.replace("\"version\": 7", "\"version\": 6");
        fs::write(&file, &v6).unwrap();
        super::forget(&file);
        let old = mappings::load_config(&path).unwrap();
        assert!(old.device_lights.held_keys);
        mappings::save_config(&path, &old).unwrap();
        let saved = fs::read_to_string(&file).unwrap();
        assert!(
            saved.contains("\"version\": 7") && saved.contains("\"held_keys\": true"),
            "{saved}"
        );
        fs::write(&file, &good).unwrap();
        super::forget(&file);

        let v34 = exchange::serialize_config(&lit()).unwrap();
        for (name, tsv) in [("v34", v34.as_str()), ("v15", OLDER)] {
            let dir = folder(&format!("lights-move-{name}"));
            let path = dir.join("mappings.tsv");
            fs::write(&path, tsv).unwrap();
            super::forget(&path);
            let from_tsv = exchange::load_tsv(&path).unwrap();
            assert_eq!(mappings::load_config(&path).unwrap(), from_tsv, "{name}");
            assert!(dir.join("lights.json").exists());
            assert_eq!(mappings::load_config(&path).unwrap(), from_tsv, "{name}");
            assert_eq!(
                fs::read_to_string(&path).unwrap(),
                tsv,
                "{name}: TSV untouched"
            );
        }
    }

    /// Tickets 195–197: every shipped default parses, validates as a whole config, and is
    /// exactly what a fresh config saves.
    #[test]
    fn shipped_defaults_parse_and_validate() {
        let config = Config::default();
        exchange::serialize_config(&config).unwrap();
        for (file, shipped) in SHIPPED {
            let mut from = Config::default();
            files::apply(file, &serde_json::from_str(shipped).unwrap(), &mut from).unwrap();
            assert_eq!(from, config, "{file}");
            assert_eq!(text(file, &config).unwrap(), shipped, "{file}");
        }
        let value: Value = serde_json::from_str(include_str!("../defaults/lights.json")).unwrap();
        let lights = files::lights(&value).unwrap();
        let config = Config::default();
        assert_eq!(config.device_lights, lights.devices);
        assert_eq!(config.light_patterns, lights.patterns);
        exchange::serialize_config(&config).unwrap();
        assert_eq!(
            text("lights.json", &config).unwrap(),
            include_str!("../defaults/lights.json"),
            "the shipped file is in the saved format"
        );
    }

    /// A config using every part of mappings.json and devices.json: an Akai pad with
    /// feedback, an Xbox button in program 2, another MIDI device, a profile and the lock, a
    /// favourite, a saved sequence a pad uses, a user variable a command folder uses, idle
    /// settings, Xbox names and stick tuning.
    fn controls() -> Config {
        use crate::actions::{Action, Target};
        use mappings::{Input, Lock, Mapping, Profile, StickMode};
        let mut config = Config {
            midi_devices: vec!["Launchkey".into()],
            midi_active: Some("Launchkey".into()),
            ..Config::default()
        };
        config.idle.tempo = Some(90);
        config
            .set_idle(
                mappings::Context::akai(3),
                crate::feedback::Settings {
                    octave: Some(-2),
                    ..Default::default()
                },
            )
            .unwrap();
        config.xbox_names[1] = "Browser".into();
        config.tuning.dead_zone = 20;
        // v7.9 ticket 10: the right stick is the mouse except in Program 2.
        config.xbox_mouse = [mappings::MouseStick::Right; mappings::XBOX_PROGRAMS as usize];
        config.xbox_mouse[1] = mappings::MouseStick::Off;
        config.tuning.sticks[0] = StickMode::Angle(vec![(50, 80), (330, 30)]);
        config.tuning.headset = true;
        config.vars = vec![("PROJ".into(), "/home/me/project".into())];
        let pad = |note| crate::Control::from_note(10, note).unwrap();
        let mut akai = Mapping::new(pad(36), "Ctrl+T", "tap").unwrap();
        akai.label = "Bank A Pad 1".into();
        akai.context = mappings::Context::akai(1);
        akai.feedback.tempo = Some(120);
        let step = |file: &str| Action::Prompt {
            file: file.into(),
            target: Target::Agent("claude".into()),
            enter: true,
        };
        config.sequences = vec![("notes".into(), vec![step("plan"), step("notes")])];
        let seq = Mapping::new_action(pad(37), Input::Pad, Action::SavedSequence("notes".into()))
            .unwrap();
        let command = Mapping::new_action(
            pad(38),
            Input::Pad,
            Action::parse("command:dev:${PROJ}/web:make").unwrap(),
        )
        .unwrap();
        let mut xbox = Mapping::new(crate::Control::button(0), "Enter", "tap").unwrap();
        xbox.context = mappings::Context::xbox(2, 1);
        let mut other = Mapping::new(crate::Control::note(1, 60).unwrap(), "F5", "hold").unwrap();
        other.context = mappings::Context::midi(0);
        other.label = "Launchkey note 60".into();
        config.mappings = vec![akai, seq, command, xbox, other];
        config.mappings.sort_by_key(|m| (m.context, m.control));
        let mut firefox = Mapping::new(pad(36), "Ctrl+W", "tap").unwrap();
        firefox.label = "Bank A Pad 1".into();
        config.profiles = vec![Profile {
            name: "Firefox".into(),
            apps: vec!["firefox.desktop".into()],
            mappings: vec![firefox],
        }];
        config.lock = Some(Lock::Profile("Firefox".into()));
        config.favourites = vec![mappings::profile_favourite_key("Firefox")];
        exchange::serialize_config(&config).unwrap();
        config
    }

    /// Ticket 196: mappings.json and devices.json round-trip, move from a v34 and an older
    /// `mappings.tsv` (byte for byte unchanged), and a broken one is refused by file and
    /// field without being rewritten.
    #[test]
    /// v7.8 ticket 10: mappings.json version 1 (before v7.8's words) loads as it is, a media
    /// action saves as version 2 and loads back, and a version from a newer VibeConsole is
    /// refused by its version.
    fn mappings_json_holds_media_and_loads_version_1() {
        let dir = folder("media");
        let path = dir.join("mappings.tsv");
        let mut config = Config::default();
        let volume = mappings::Mapping::new_action(
            crate::Control::from_note(10, 36).unwrap(),
            mappings::Input::Pad,
            crate::actions::Action::Volume { up: true, step: 5 },
        )
        .unwrap();
        config.mappings = vec![volume.clone()];
        mappings::save_config(&path, &config).unwrap();
        let current = format!("\"version\": {MAPPINGS_VERSION}");
        let saved = fs::read_to_string(dir.join("mappings.json")).unwrap();
        assert!(saved.contains(&current), "{saved}");
        before_v25(&dir);
        let saved = fs::read_to_string(dir.join("mappings.json")).unwrap();
        let old = saved.replace("\"version\": 24", "\"version\": 1");
        fs::write(dir.join("mappings.json"), &old).unwrap();
        super::forget(&dir.join("mappings.json"));
        assert_eq!(
            mappings::load_config(&path).unwrap().mappings,
            std::slice::from_ref(&volume)
        );
        let mut media = volume.clone();
        media.action = crate::actions::Action::Media(crate::actions::Media::Next);
        config.mappings = vec![media.clone()];
        mappings::save_config(&path, &config).unwrap();
        let saved = fs::read_to_string(dir.join("mappings.json")).unwrap();
        assert!(saved.contains("\"media:next\""), "{saved}");
        assert_eq!(mappings::load_config(&path).unwrap().mappings, [media]);
        let newer = saved.replace(&current, &format!("\"version\": {}", MAPPINGS_VERSION + 1));
        fs::write(dir.join("mappings.json"), newer).unwrap();
        super::forget(&dir.join("mappings.json"));
        let error = mappings::load_config(&path).unwrap_err().to_string();
        assert!(error.contains("newer VibeConsole"), "{error}");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn dual_trigger_mappings_round_trip_and_are_checked() {
        use crate::Control;
        use mappings::{Context, Mapping, Profile};
        let dir = folder("dual-trigger-mappings");
        let path = dir.join("mappings.tsv");
        let rt = Control::button(7);
        let soft = Mapping::new(rt, "A", "hold").unwrap();
        let hard = Mapping::new(Control { direction: 1, ..rt }, "B", "tap").unwrap();
        let mut layer2 = hard.clone();
        layer2.context = Context::xbox(1, 2);
        let profile = Profile {
            name: "Browser".into(),
            apps: vec![],
            mappings: vec![hard.clone()],
        };
        let mut config = Config {
            mappings: vec![layer2, soft, hard.clone()],
            profiles: vec![profile.clone()],
            ..Config::default()
        };
        config.tuning.hard_point = Some(95);
        mappings::save_config(&path, &config).unwrap();
        assert_eq!(mappings::load_config(&path).unwrap(), config);
        let text = fs::read_to_string(dir.join("mappings.json")).unwrap();
        let json: Value = serde_json::from_str(&text).unwrap();
        let layers = &json["xbox"]["programs"][0]["layers"];
        assert_eq!(layers[0]["layer"], 1);
        assert_eq!(layers[0]["mappings"][0]["keys"], "A");
        assert_eq!(layers[0]["mappings"][0]["hard"]["keys"], "B");
        assert_eq!(layers[1]["layer"], 2);
        assert_eq!(layers[1]["mappings"][0]["hard"]["keys"], "B");
        let exported = exchange::export_profile(&profile).unwrap();
        assert_eq!(
            exchange::import_profile(&exported, &Config::default()).unwrap(),
            profile
        );

        config.tuning.hard_point = Some(config.tuning.trigger);
        assert!(mappings::save_config(&path, &config).is_err());
        assert_eq!(fs::read_to_string(dir.join("mappings.json")).unwrap(), text);
        assert_eq!(
            mappings::load_config(&path).unwrap().tuning.hard_point,
            Some(95)
        );
        let mut damaged = json;
        damaged["xbox"]["programs"][0]["layers"][0]["mappings"][0]["hard"]["id"] = json!(6);
        fs::write(dir.join("mappings.json"), damaged.to_string()).unwrap();
        let error = mappings::load_config(&path).unwrap_err().to_string();
        assert!(error.contains("same Xbox trigger and layer"), "{error}");
        fs::remove_dir_all(dir).unwrap();
    }

    /// v7.9 ticket 10: devices.json v6 saves one mouse stick per Xbox program; a v5 file
    /// gives every program its one `mouse`; a new config starts with none; a bad list is
    /// refused, naming the field.
    #[test]
    fn mouse_stick_per_program_round_trips_and_older_files_keep_theirs() {
        use mappings::MouseStick::{Off, Right};
        let dir = folder("mouse-per-program");
        let path = dir.join("mappings.tsv");
        let mut config = Config::default();
        assert_eq!(
            config.xbox_mouse, [Off; 8],
            "a new config: no program has a mouse stick"
        );
        config.xbox_mouse[0] = Right;
        mappings::save_config(&path, &config).unwrap();
        let text = fs::read_to_string(dir.join("mappings.json")).unwrap();
        let mut today: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(today["xbox"]["programs"][0]["mouse"], "right");
        assert_eq!(today["xbox"]["programs"][1]["mouse"], "off");
        today["xbox"]["programs"][2]["mouse"] = json!("up");
        fs::write(dir.join("mappings.json"), today.to_string()).unwrap();
        let error = mappings::load_config(&path).unwrap_err().to_string();
        assert!(error.contains("xbox.programs[2].mouse"), "{error}");
        fs::write(dir.join("mappings.json"), text).unwrap();
        before_v25(&dir);
        let file = dir.join("devices.json");
        let mut saved: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(saved["version"], 14);
        assert_eq!(
            saved["xbox_mouse"],
            json!(["right", "off", "off", "off", "off", "off", "off", "off"])
        );
        assert!(
            saved["tuning"].get("mouse").is_none(),
            "no global mouse any more"
        );
        assert_eq!(mappings::load_config(&path).unwrap(), config);
        for bad in [
            json!(["right"]),
            json!(["up", "off", "off", "off", "off", "off", "off", "off"]),
        ] {
            let mut wrong = saved.clone();
            wrong["xbox_mouse"] = bad;
            fs::write(&file, wrong.to_string()).unwrap();
            let error = mappings::load_config(&path).unwrap_err().to_string();
            assert!(error.contains("xbox_mouse"), "{error}");
        }
        saved["version"] = json!(5);
        before_v6(&mut saved);
        assert_eq!(saved["tuning"]["mouse"], "right");
        fs::write(&file, saved.to_string()).unwrap();
        assert_eq!(
            mappings::load_config(&path).unwrap().xbox_mouse,
            [Right; 8],
            "every program keeps it"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn legacy_devices_keep_their_trigger_fire_point() {
        let dir = folder("legacy-trigger-point");
        let path = dir.join("mappings.tsv");
        mappings::save_config(&path, &Config::default()).unwrap();
        before_v25(&dir);
        let text = fs::read_to_string(dir.join("devices.json")).unwrap();
        let mut legacy: Value = serde_json::from_str(&text).unwrap();
        legacy["version"] = json!(3);
        before_v6(&mut legacy);
        legacy["tuning"]
            .as_object_mut()
            .unwrap()
            .remove("hard_point");
        for (fire, hard) in [(30, Some(90)), (95, Some(96)), (100, None)] {
            legacy["tuning"]["trigger"] = json!(fire);
            mappings::save_config(&path, &Config::default()).unwrap();
            before_v25(&dir);
            fs::write(dir.join("devices.json"), legacy.to_string()).unwrap();
            super::forget(&dir.join("devices.json"));
            let config = mappings::load_config(&path).unwrap();
            assert_eq!(
                (config.tuning.trigger, config.tuning.hard_point),
                (fire, hard)
            );
            mappings::save_config(&path, &config).unwrap();
            assert_eq!(mappings::load_config(&path).unwrap().tuning, config.tuning);
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn mappings_and_devices_json_round_trip_move_and_refuse() {
        let dir = folder("controls");
        let path = dir.join("mappings.tsv");
        mappings::save_config(&path, &controls()).unwrap();
        assert_eq!(mappings::load_config(&path).unwrap(), controls());
        let read = |file: &str| fs::read_to_string(dir.join(file)).unwrap();
        let (good_m, good_d) = (read("mappings.json"), read("devices.json"));
        assert!(good_m.contains("\"label\": \"Bank A Pad 1\""), "{good_m}");
        assert!(good_m.contains("\"Browser\""), "{good_m}");
        let cases = [
            (
                "mappings.json",
                good_m.replace("\"message\": \"note\"", "\"message\": \"drum\""),
                "akai.programs[0].mappings[",
            ),
            (
                "mappings.json",
                good_m.replace("\"lock\": \"Firefox\"", "\"lock\": \"Chrome\""),
                "lock",
            ),
            (
                "mappings.json",
                good_m.replace("\"Bank A Pad 1\"", "\"Bank\\tA\""),
                "label",
            ),
            (
                "mappings.json",
                good_m.replace("\"name\": \"notes\"", "\"name\": \"other\""),
                "mappings.json",
            ),
            (
                "mappings.json",
                good_m.replace("/home/me/project", "relative"),
                "${PROJ}/web",
            ),
            (
                "mappings.json",
                good_m.replace("\"Browser\"", "\"-\""),
                "xbox.programs[1].name",
            ),
            (
                "devices.json",
                good_d.replace("\"dead_zone\": 20", "\"dead_zone\": 95"),
                "tuning",
            ),
            (
                "devices.json",
                good_d.replace(
                    "\"midi_active\": \"Launchkey\"",
                    "\"midi_active\": \"nano\"",
                ),
                "midi_active",
            ),
        ];
        for (file, bad, field) in cases {
            fs::write(dir.join(file), &bad).unwrap();
            let error = mappings::load_config(&path).unwrap_err().to_string();
            assert!(
                error.starts_with("validation: ") && error.contains(file) && error.contains(field),
                "{field}: {error}"
            );
            assert_eq!(read(file), bad);
            fs::write(
                dir.join(file),
                if file == "devices.json" {
                    &good_d
                } else {
                    &good_m
                },
            )
            .unwrap();
        }
        let saved = dir.join("mappings.json");
        for invalid in [b"{ invalid".as_slice(), b"\xff"] {
            fs::write(&saved, invalid).unwrap();
            let error = mappings::load_config(&path).unwrap_err().to_string();
            assert!(
                error.starts_with("file I/O: ") && error.contains("mappings.json"),
                "{error}"
            );
            assert_eq!(fs::read(&saved).unwrap(), invalid);
        }
        fs::write(&saved, &good_m).unwrap();
        assert_eq!(mappings::load_config(&path).unwrap(), controls());

        let v34 = exchange::serialize_config(&controls()).unwrap();
        for (name, tsv) in [("v34", v34.as_str()), ("v15", OLDER)] {
            let dir = folder(&format!("controls-move-{name}"));
            let path = dir.join("mappings.tsv");
            fs::write(&path, tsv).unwrap();
            let from_tsv = exchange::load_tsv(&path).unwrap();
            assert_eq!(mappings::load_config(&path).unwrap(), from_tsv, "{name}");
            assert!(dir.join("mappings.json").exists() && dir.join("devices.json").exists());
            assert_eq!(mappings::load_config(&path).unwrap(), from_tsv, "{name}");
            assert_eq!(
                fs::read_to_string(&path).unwrap(),
                tsv,
                "{name}: TSV untouched"
            );
        }
    }

    /// Every part of agents.json changed: an agent with its own folder on Orca, one on
    /// herdr, the default folder, and Ollama with a model as the default agent.
    fn agents_changed() -> Config {
        let mut config = controls();
        let mut orca = mappings::Agent::new("review", "claude", "review").unwrap();
        orca.host = mappings::Host::Orca;
        orca.project = Some(config.adopt_folder("${PROJ}/api"));
        orca.octave = 3;
        orca.session = Some("bd42e81a-e5ef".into());
        let mut herdr = mappings::Agent::new("helper", "codex", "helper").unwrap();
        herdr.host = mappings::Host::Herdr;
        herdr.octave = -2;
        config.agents.extend([orca, herdr]);
        config.agent_dir = Some("/home/me".into());
        config.look.default_agent = mappings::AgentKind::Ollama;
        config.look.agent_model = "qwen2.5-coder:7b".into();
        exchange::serialize_config(&config).unwrap();
        config
    }

    /// Ticket 197: agents.json round-trips and refuses by file and field; a full v34
    /// `mappings.tsv` moves into the five files and loads back equal to it; after the move
    /// no save touches `mappings.tsv`, and doctor names each file.
    #[test]
    fn agents_json_and_the_full_move_retire_mappings_tsv() {
        let dir = folder("agents");
        let path = dir.join("mappings.tsv");
        mappings::save_config(&path, &agents_changed()).unwrap();
        assert_eq!(mappings::load_config(&path).unwrap(), agents_changed());
        let file = dir.join("agents.json");
        let good = fs::read_to_string(&file).unwrap();
        for (bad, field) in [
            (good.replace("\"orca\"", "\"t3\""), "agents[2].host"),
            (
                good.replace(
                    "\"helper\",\n      \"launch\"",
                    "\"review\",\n      \"launch\"",
                ),
                "agents",
            ),
            (good.replace("\"octave\": 3", "\"octave\": 9"), "agents"),
            (good.replace("\"/home/me\"", "\"\""), "agent_dir"),
            (good.replace("\"Ollama\"", "\"Codex\""), "agent_model"),
        ] {
            fs::write(&file, &bad).unwrap();
            let error = mappings::load_config(&path).unwrap_err().to_string();
            assert!(
                error.contains("agents.json") && error.contains(field),
                "{field}: {error}"
            );
            assert_eq!(fs::read_to_string(&file).unwrap(), bad);
        }
        // An agent this build doesn't know loads as the default and says so.
        fs::write(&file, good.replace("\"Ollama\"", "\"Grok\"")).unwrap();
        let lenient = mappings::load_config(&path).unwrap();
        assert_eq!(lenient.look.default_agent, mappings::AgentKind::ClaudeCode);
        assert!(
            lenient
                .look
                .notice
                .unwrap()
                .contains("agents.json: unknown default_agent")
        );
        fs::write(&file, &good).unwrap();

        // The full move: every part from one v34 file, nothing lost, the TSV kept.
        let mut all = agents_changed();
        all.agents[2].session = None; // the TSV has none (v9 ticket 102)
        let (lights, settings) = (lit(), changed());
        all.status_lights = lights.status_lights;
        // The light folders are read before the agents, so their projects come first.
        all.projects.splice(0..0, lights.projects);
        all.light_other = lights.light_other;
        all.light_other_on = lights.light_other_on;
        all.light_patterns = lights.light_patterns;
        all.device_lights = lights.device_lights;
        // The TSV holds one keyboard brightness for every state (ticket 209).
        all.device_lights.rgb_brightness = [200; 4];
        // It has no Keep effects in step: on, as shipped (ticket 212).
        all.device_lights.rgb_in_step = true;
        all.device_lights.rgb_step_period = 4000; // nor an in-step period (ticket 237)
        all.device_lights.held_keys = true; // nor the held keys' switch (v9 ticket 206)
        // The TSV holds one mouse stick: every Xbox program gets it (v7.9 ticket 10).
        all.xbox_mouse = [all.xbox_mouse[0]; mappings::XBOX_PROGRAMS as usize];
        all.look.theme = settings.look.theme;
        all.look.agent_cards = true;
        all.start_flow = false;
        all.env = settings.env;
        let tsv = exchange::serialize_config(&all).unwrap();
        let dir = folder("full-move");
        let path = dir.join("mappings.tsv");
        fs::write(&path, &tsv).unwrap();
        assert_eq!(mappings::load_config(&path).unwrap(), all);
        for file in FILES {
            assert!(dir.join(file).exists(), "{file}");
        }
        assert_eq!(
            mappings::load_config(&path).unwrap(),
            all,
            "loaded back from five files"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), tsv);
        // Saves after the move never touch it.
        let mut next = all.clone();
        next.look.theme = "Dracula".into();
        next.mappings.pop();
        next.device_lights.rgb_devices[0].on = false;
        mappings::save_config(&path, &next).unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            tsv,
            "mappings.tsv is the backup"
        );
        assert_eq!(mappings::load_config(&path).unwrap(), next);
        let shown = report(&path).join("\n");
        for file in FILES {
            assert!(shown.contains(&format!("Config {file}: loaded")), "{shown}");
        }
        assert!(
            shown.contains("mappings.tsv: the backup it was moved from"),
            "{shown}"
        );
        fs::write(dir.join("lights.json"), "{}").unwrap();
        let shown = report(&path).join("\n");
        assert!(shown.contains("Config lights.json: refused: "), "{shown}");
        assert!(
            shown.contains("Config mappings.json: not checked"),
            "{shown}"
        );
    }

    /// Ticket 198: a preset is every config file's JSON in one file: it round-trips whole,
    /// a broken part is refused naming its file and field, and it never enters history.
    #[test]
    fn presets_hold_every_file_in_the_new_format() {
        let dir = folder("preset");
        let file = dir.join("Work.preset");
        let config = agents_changed();
        mappings::save_config(&file, &config).unwrap();
        assert_eq!(mappings::load_config(&file).unwrap(), config);
        let text = fs::read_to_string(&file).unwrap();
        for name in FILES {
            assert!(text.contains(&format!("\"{name}\"")), "{name}");
        }
        fs::write(&file, text.replace("\"headset\": true", "\"headset\": 1")).unwrap();
        let error = mappings::load_config(&file).unwrap_err().to_string();
        assert!(
            error.contains("devices.json: field `tuning.headset`"),
            "{error}"
        );
        assert!(!dir.join("history").exists(), "a preset isn't the config");
    }

    /// Refactor groundwork (8 Dec 2026): every devices.json and mappings.json version that
    /// VibeConsole shipped (its defaults, taken from git; from mappings v13 on, also a row of
    /// what that version added) and a full setup saved as mappings
    /// v10 and devices v9 keep loading, and save back at today's versions unchanged. A version
    /// bump without its fixture fails here.
    #[test]
    fn every_older_devices_and_mappings_file_loads_and_saves_as_current() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../testdata/config");
        let mut sets = Vec::new();
        for (file, newest) in [("devices", DEVICES_VERSION), ("mappings", MAPPINGS_VERSION)] {
            for version in 1..=newest {
                sets.push(vec![(
                    format!("{file}.json"),
                    format!("{file}-v{version}.json"),
                )]);
            }
        }
        sets.push(vec![
            ("devices.json".into(), "devices-v9-full.json".into()),
            ("mappings.json".into(), "mappings-v10-full.json".into()),
        ]);
        // v7.9 ticket 258: a full setup at the current versions, written for the repo.
        sets.push(vec![
            ("devices.json".into(), "devices-v11-full.json".into()),
            ("mappings.json".into(), "mappings-v17-full.json".into()),
        ]);
        // v9 ticket 11: the same setup as v25 groups it (converted by a script, not by a save).
        sets.push(vec![
            ("devices.json".into(), "devices-v15-full.json".into()),
            ("mappings.json".into(), "mappings-v25-full.json".into()),
        ]);
        let mut full = Vec::new();
        for (i, set) in sets.iter().enumerate() {
            let dir = folder(&format!("fixture-{i}"));
            let path = dir.join("mappings.tsv");
            for (name, fixture) in set {
                fs::copy(fixtures.join(fixture), dir.join(name))
                    .unwrap_or_else(|e| panic!("{fixture}: {e}"));
            }
            let loaded = mappings::load_config(&path).unwrap_or_else(|e| panic!("{set:?}: {e}"));
            mappings::save_config(&path, &loaded).unwrap_or_else(|e| panic!("{set:?}: {e}"));
            for (file, version) in [
                ("devices.json", DEVICES_VERSION),
                ("mappings.json", MAPPINGS_VERSION),
            ] {
                let text = fs::read_to_string(dir.join(file)).unwrap();
                let saved: Value = serde_json::from_str(&text).unwrap();
                assert_eq!(saved["version"], json!(version), "{set:?}: {file}");
            }
            assert_eq!(mappings::load_config(&path).unwrap(), loaded, "{set:?}");
            let contexts = (loaded.mappings.iter())
                .map(|m| m.context)
                .collect::<std::collections::BTreeSet<_>>();
            if set.iter().any(|(_, f)| f == "mappings-v10-full.json") {
                let numbers = contexts.iter().map(|c| c.number());
                assert!(numbers.eq([0, 1, 7, 223, 237, 239, 240]));
                assert_eq!((loaded.mappings.len(), loaded.profiles.len()), (15, 2));
                assert_eq!(loaded.midi_devices, ["Launchkey"]);
            }
            if set.iter().any(|(_, f)| {
                f.ends_with("-full.json") && !f.contains("-v10-") && !f.contains("-v9-")
            }) {
                full.push(loaded.clone());
                use crate::{actions::Action, gamepad, mappings::Input};
                let controls = || loaded.mappings.iter().map(|m| m.control);
                let has = |a: &Action| loaded.mappings.iter().any(|m| m.action == *a);
                let note_press = |p| {
                    controls().any(|c| {
                        c.message == crate::Message::Note && gamepad::press_of(c) == Some(p)
                    })
                };
                let button_press = |p| {
                    controls().any(|c| {
                        c.message == crate::Message::Button && gamepad::press_of(c) == Some(p)
                    })
                };
                for press in [gamepad::Press::Hold, gamepad::Press::Double] {
                    assert!(note_press(press) && button_press(press), "{press:?}");
                }
                assert!(
                    controls().any(|c| gamepad::combo_buttons(c).is_some()),
                    "a combo"
                );
                assert!(
                    contexts
                        .iter()
                        .filter_map(|&c| c.xbox_program())
                        .any(|(program, layer)| program > 1 && layer >= 3),
                    "a layer 3–8 mapping in program 2"
                );
                assert!(
                    contexts.contains(&mappings::Context::Answer),
                    "the answer layer"
                );
                assert!(
                    contexts.contains(&mappings::Context::midi(0)),
                    "another MIDI device"
                );
                assert!(controls().any(|c| c.message == crate::Message::Note && c.direction == 1));
                assert!(loaded.mappings.iter().any(|m| m.input == Input::Pedal));
                for action in [
                    Action::HoldToTalk,
                    Action::Answer,
                    Action::OpenVibeConsole,
                    Action::OpenWhisprAssistant,
                ] {
                    assert!(has(&action), "{action:?}");
                }
                assert!(
                    loaded
                        .mappings
                        .iter()
                        .any(|m| matches!(m.action, Action::AgentKnob { .. }))
                );
                assert!(!loaded.single_use.is_empty() && loaded.step_sequences.len() >= 2);
                assert!(!loaded.profiles.is_empty() && !loaded.sequences.is_empty());
                assert_eq!(
                    (loaded.tuning.layers.len(), loaded.tuning.combo_ms),
                    (2, 70)
                );
            }
        }
        assert_eq!(full.len(), 2);
        assert_eq!(full[0], full[1], "v17 and v25 hold the same setup");
    }

    /// Every value in `value` by its path, objects and lists included, the root left out.
    fn paths(value: &Value, at: &[String], out: &mut Vec<Vec<String>>) {
        let children: Vec<(String, &Value)> = match value {
            Value::Object(map) => map.iter().map(|(k, v)| (k.clone(), v)).collect(),
            Value::Array(list) => (list.iter().enumerate())
                .map(|(i, v)| (i.to_string(), v))
                .collect(),
            _ => Vec::new(),
        };
        for (key, child) in children {
            let path = [at, &[key]].concat();
            out.push(path.clone());
            paths(child, &path, out);
        }
    }
    fn at<'a>(mut value: &'a mut Value, path: &[String]) -> &'a mut Value {
        for key in path {
            value = match value {
                Value::Array(list) => &mut list[key.parse::<usize>().unwrap()],
                value => &mut value[key.as_str()],
            };
        }
        value
    }

    /// v9 ticket 10: what a deleted prompt left under the new name goes, so the renamed prompt
    /// isn't listed twice and doesn't become single use.
    #[test]
    fn a_renamed_prompt_doesnt_take_over_what_a_deleted_one_left() {
        let dir = folder("rename-leftover");
        let path = dir.join("mappings.tsv");
        fs::create_dir_all(dir.join("prompts")).unwrap();
        for (single, expected) in [
            (vec!["plan"], vec![]),
            (vec!["review", "plan"], vec!["plan"]),
        ] {
            fs::write(dir.join("prompts/review"), "Review it").unwrap();
            let names = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
            let config = Config {
                single_use: names(&single),
                prompt_categories: vec![
                    ("Old".into(), names(&["plan"])),
                    ("Now".into(), names(&["review"])),
                ],
                ..Config::default()
            };
            mappings::save_config(&path, &config).unwrap();
            super::rename_prompt(&path, "review", "plan").unwrap();
            let saved = mappings::load_config(&path).unwrap();
            assert_eq!(saved.single_use, names(&expected));
            assert_eq!(saved.prompt_categories[0].1, names(&[]));
            assert_eq!(saved.prompt_categories[1].1, names(&["plan"]));
            fs::remove_file(dir.join("prompts/plan")).unwrap();
        }
        for bad in ["../plan", ".plan", ""] {
            let error = super::rename_prompt(&path, "review", bad).unwrap_err();
            assert!(error.to_string().starts_with("validation: "), "{error}");
        }
        fs::remove_dir_all(dir).unwrap();
    }

    /// v9 ticket 10: the JSON files keep the limits the text format has.
    #[test]
    fn too_many_overrides_or_saved_sequences_are_refused_at_save() {
        let step = crate::actions::Action::Prompt {
            file: "review".into(),
            target: crate::actions::Target::Focused { shift: false },
            enter: false,
        };
        let mut config = Config {
            sequences: (0..257)
                .map(|n| (format!("s{n}"), vec![step.clone()]))
                .collect(),
            ..Config::default()
        };
        let error = config.validate().unwrap_err().to_string();
        assert!(error.contains("256 at most"), "{error}");
        config.sequences.truncate(256);
        config.validate().unwrap();
        config.profiles = vec![mappings::Profile {
            name: "Many".into(),
            apps: Vec::new(),
            mappings: (0..513_u16)
                .map(|n| {
                    let pad = crate::Control::note(1 + (n / 128) as u8, (n % 128) as u8).unwrap();
                    mappings::Mapping::new(pad, "F2", "tap").unwrap()
                })
                .collect(),
        }];
        let error = config.validate().unwrap_err().to_string();
        assert!(error.contains("too many overrides"), "{error}");
    }

    /// Every fixture and a full config's own files: the file, its name here, what it holds and
    /// the config it is read onto.
    fn file_sets() -> Vec<(&'static str, String, Value, Config)> {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../testdata/config");
        let read = |name: &str| -> Value {
            serde_json::from_str(&fs::read_to_string(fixtures.join(name)).unwrap()).unwrap()
        };
        let mut sets = Vec::new();
        for entry in fs::read_dir(&fixtures).unwrap().flatten() {
            let name = entry.file_name().into_string().unwrap();
            let mut base = Config::default();
            // A full mappings file uses its devices file's MIDI devices and tuning.
            let devices = match name.as_str() {
                "mappings-v10-full.json" => Some("devices-v9-full.json"),
                "mappings-v17-full.json" => Some("devices-v11-full.json"),
                "mappings-v25-full.json" => Some("devices-v15-full.json"),
                _ => None,
            };
            if let Some(devices) = devices {
                files::apply("devices.json", &read(devices), &mut base).unwrap();
            }
            let file = match name.starts_with("devices") {
                true => "devices.json",
                false => "mappings.json",
            };
            sets.push((file, name.clone(), read(&name), base));
        }
        for config in [lit(), changed(), controls(), agents_changed()] {
            // In load order, each onto the files before it.
            let mut base = Config::default();
            for file in FILES {
                let value = serde_json::from_str(&text(file, &config).unwrap()).unwrap();
                let before = base.clone();
                files::apply(file, &value, &mut base).unwrap();
                sets.push((file, format!("today's {file}"), value, before));
            }
        }
        sets
    }
    /// A file's value read onto `base` and checked, as a load does.
    fn load(file: &str, value: &Value, base: &Config) -> crate::Result<Config> {
        let mut config = base.clone();
        super::apply(file, value, &mut config)?;
        Ok(config)
    }

    /// v9 ticket 10 (enhancement 8): in every fixture and a full config's own files, each field
    /// in turn is given a wrong value, left out, or joined by one nobody knows. Each is refused
    /// naming the field, and the files on disk stay as they were.
    #[test]
    fn a_broken_field_is_refused_by_file_and_field_and_nothing_is_saved() {
        let sets = file_sets();
        let mut broken = 0;
        for (file, name, good, base) in &sets {
            let load = |value: &Value| load(file, value, base);
            load(good).unwrap_or_else(|e| panic!("{name}: {e}"));
            let mut refused = |value: &Value, path: &[String], how: &str| {
                let place = path.join(".");
                let error = match load(value) {
                    Err(e) => e.to_string(),
                    Ok(_) => panic!("{name}: {place} {how}: loaded"),
                };
                // The field's own name, or the one that holds a list's item.
                let field = path.iter().rfind(|k| k.parse::<u8>().is_err()).unwrap();
                assert!(
                    error.contains(field.as_str()),
                    "{name}: {place} {how}: {error}"
                );
                broken += 1;
            };
            let mut all = vec![Vec::new()];
            paths(good, &[], &mut all);
            for path in &all {
                let mut value = good.clone();
                if let Value::Object(map) = at(&mut value, path) {
                    map.insert("nobody_knows".into(), json!(true));
                    refused(
                        &value,
                        &[path, &["nobody_knows".into()][..]].concat(),
                        "added",
                    );
                }
                let Some((key, holder)) = path.split_last() else {
                    continue;
                };
                let mut value = good.clone();
                let good_is_object = at(&mut value, path).is_object();
                let field = at(&mut value, path);
                if let Value::Object(map) = field {
                    // Its values without their names: a list is never read as an object.
                    *field = map.values().cloned().collect();
                    refused(&value, path, "a list");
                }
                let field = at(&mut value, path);
                *field = match field {
                    Value::Array(_) if good_is_object => json!("wrong"),
                    _ => json!({"wrong": 1}),
                };
                refused(&value, path, "wrong");
                let mut value = good.clone();
                let holder_is_levels = holder.last().is_some_and(|k| k == "hard_press");
                // The only fields a row may do without.
                // The keys of `prompt_projects` are the user's prompts.
                let optional = ["saved_at_ms", "hard", "mode"].contains(&key.as_str())
                    || holder == ["prompt_projects"];
                if let Value::Object(map) = at(&mut value, holder)
                    && !holder_is_levels
                    && !optional
                {
                    map.shift_remove(key);
                    refused(&value, path, "left out");
                }
            }
        }
        assert!(broken > 5000, "only {broken} broken fields tried");

        // The same through the disk: the error names the file, and no file changes.
        let dir = folder("broken-field");
        let path = dir.join("mappings.tsv");
        mappings::save_config(&path, &controls()).unwrap();
        for file in FILES {
            let good = fs::read_to_string(dir.join(file)).unwrap();
            let mut value: Value = serde_json::from_str(&good).unwrap();
            value["nobody_knows"] = json!(1);
            fs::write(dir.join(file), value.to_string()).unwrap();
            let before = on_disk(&dir).unwrap();
            let error = mappings::load_config(&path).unwrap_err().to_string();
            assert!(error.starts_with("validation: "), "{error}");
            assert!(
                error.contains(file) && error.contains("field `nobody_knows`"),
                "{error}"
            );
            assert_eq!(on_disk(&dir).unwrap(), before, "{file}: nothing is saved");
            fs::write(dir.join(file), good).unwrap();
        }
        mappings::load_config(&path).unwrap();
        fs::remove_dir_all(dir).unwrap();
    }

    /// v9 ticket 122: in the same files, each number and each word is given values that aren't
    /// allowed. One is refused naming exactly that field, and no error names a field the file
    /// hasn't got.
    #[test]
    fn each_value_not_allowed_is_refused_by_its_exact_field() {
        // Read as the nearest allowed choice, with a notice or as the default (v9 ticket 10).
        let lenient = [
            "theme",
            "agents_view",
            "default_agent",
            "agent_model",
            "xbox_startup_program",
        ];
        let mut tried = 0;
        std::thread::scope(|scope| {
            let sets = file_sets();
            let checks = (sets.into_iter())
                .map(|(file, name, good, base)| {
                    scope.spawn(move || {
                        let mut all = Vec::new();
                        paths(&good, &[], &mut all);
                        all.iter()
                            .filter(|path| !lenient.contains(&path[0].as_str()))
                            .filter(|path| not_allowed(file, &name, &good, &base, path))
                            .count()
                    })
                })
                .collect::<Vec<_>>();
            for check in checks {
                tried += check.join().expect("its own message is above");
            }
        });
        assert!(tried > 1800, "only {tried} fields tried");
    }
    /// Whether the field at `path` is a number or a word; if so, a value that isn't allowed is
    /// refused naming it.
    fn not_allowed(file: &str, name: &str, good: &Value, base: &Config, path: &[String]) -> bool {
        let mut value = good.clone();
        let wrong = match at(&mut value, path) {
            Value::Number(_) => [0, -1, 1, 5, 99, 127, 255, 301, 9999, 70_000, i64::MIN]
                .map(|n| json!(n))
                .to_vec(),
            Value::String(_) => ["no such word", "", "\u{7}", "a\tb"]
                .map(|w| json!(w))
                .to_vec(),
            _ => return false,
        };
        let mut place = String::new();
        for key in path {
            match key.parse::<u16>() {
                Ok(i) if path[0] != "program_idle" => place += &format!("[{i}]"),
                _ if place.is_empty() => place += key,
                _ => place += &format!(".{key}"),
            }
        }
        let (mut named, mut seen) = (false, Vec::new());
        for wrong in wrong {
            *at(&mut value, path) = wrong.clone();
            let Err(error) = load(file, &value, base) else {
                continue;
            };
            let error = error.to_string();
            let fields = (error.strip_prefix("field"))
                .map(|e| e.trim_start_matches(['s', ' ']))
                .and_then(|e| e.split_once(": "))
                .unwrap_or_else(|| panic!("{name}: {place} is {wrong}: no field: {error}"))
                .0;
            for field in fields.split(" and ") {
                let field = field.trim_matches('`');
                let pointer = field.replace("].", "/").replace(['.', '[', ']'], "/");
                let pointer = format!("/{}", pointer.trim_end_matches('/'));
                assert!(
                    // Another version needs, or doesn't know, other fields.
                    value.pointer(&pointer).is_some() || place == "version",
                    "{name}: {place} is {wrong}: `{field}` isn't in the file: {error}"
                );
                named |= field == place;
            }
            seen.push(format!("{wrong}: {error}"));
        }
        assert!(named, "{name}: {place} is never named: {seen:#?}");
        true
    }

    /// v9 ticket 122: where one rule reads several fields, the one that doesn't fit is named,
    /// both of a clash, and an older file's own name for it.
    #[test]
    fn a_rule_on_several_fields_names_the_one_that_doesnt_fit() {
        let row = |context: mappings::Context, input: &str, message: &str, id: u8| {
            json!({"context": context.number(), "label": format!("{message} {id}"),
                "input": input, "message": message, "channel": 1, "id": id, "direction": 0,
                "behavior": "trigger", "keys": null, "octave": null, "tempo": null, "arp": null,
                "action": "output-mute", "risky": false, "status": false})
        };
        let with = |mut row: Value, changes: Value| {
            for (key, value) in changes.as_object().unwrap() {
                row[key] = value.clone();
            }
            row
        };
        let xbox = mappings::Context::try_from(239).unwrap();
        let akai = mappings::Context::akai(0);
        let lb = Config::default().tuning.layers[0];
        let mut low = [crate::Control::button(0), crate::Control::button(lb)];
        low.sort_by_key(|c| c.id);
        let combo = crate::gamepad::button_combo(low[0], low[1]).unwrap();
        let keys = [57, 58].map(|code| crate::Control::key(crate::button_devices::KEYBOARD, code));
        let keys = crate::gamepad::button_combo(keys[0], keys[1]).unwrap();
        let steps = |name: &str, steps: &str| json!({"name": name, "steps": steps});
        let run = |name: &str| {
            crate::actions::Action::Sequence(vec![crate::actions::Step::Run(name.into())]).encode()
        };
        for (key, entries, fields) in [
            (
                "mappings",
                vec![with(
                    row(xbox, "pad", "button", combo.id),
                    json!({"direction": combo.direction}),
                )],
                "field `mappings[0].direction`:",
            ),
            (
                "mappings",
                vec![with(
                    row(xbox, "pad", "button", lb),
                    json!({"behavior": "hold", "action": "shortcut", "keys": "F1"}),
                )],
                "field `mappings[0].behavior`:",
            ),
            (
                "mappings",
                vec![with(row(xbox, "pad", "button", lb), json!({"risky": true}))],
                "field `mappings[0].risky`:",
            ),
            (
                "mappings",
                vec![with(
                    row(
                        mappings::Context::Buttons,
                        "pad",
                        &keys.message.field(),
                        keys.id,
                    ),
                    json!({"direction": keys.direction, "channel": keys.channel}),
                )],
                "field `mappings[0].id`:",
            ),
            (
                "mappings",
                vec![
                    with(row(akai, "piano", "note", 60), json!({"channel": 2})),
                    with(
                        row(akai, "pad", "note", 36),
                        json!({"channel": 10, "octave": "offset:1", "action": "shortcut",
                            "behavior": "tap", "keys": "F1"}),
                    ),
                ],
                "fields `mappings[1].octave` and `mappings[0].input`:",
            ),
            (
                "step_sequences",
                vec![steps("a", &run("b")), steps("b", &run("b"))],
                "field `step_sequences[1].steps`:",
            ),
        ] {
            let base = Config::default();
            let mut value: Value =
                serde_json::from_str(include_str!("../../testdata/config/mappings-v24.json"))
                    .unwrap();
            value[key] = entries.into();
            let error = load("mappings.json", &value, &base).unwrap_err();
            assert!(error.to_string().starts_with(fields), "{fields} {error}");
        }
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../testdata/config");
        for (name, changes, fields) in [
            (
                "devices-v5.json",
                json!({"layer_button": "View"}),
                "field `tuning.layer_button`:",
            ),
            (
                "devices-v5.json",
                json!({"mouse": "left", "sticks": ["angle:0-90", "linear"]}),
                "fields `tuning.mouse` and `tuning.sticks[0]`:",
            ),
        ] {
            let mut value: Value =
                serde_json::from_str(&fs::read_to_string(fixtures.join(name)).unwrap()).unwrap();
            value["tuning"] = with(value["tuning"].clone(), changes);
            let error = load("devices.json", &value, &Config::default()).unwrap_err();
            assert!(error.to_string().starts_with(fields), "{fields} {error}");
        }
    }

    /// v9 ticket 122: a value of the right type that isn't allowed is refused by file and exact
    /// field, a clash by both fields (as the file orders them), and nothing is saved.
    #[test]
    fn a_value_not_allowed_is_refused_by_its_exact_field() {
        let dir = folder("not-allowed");
        let path = dir.join("mappings.tsv");
        let pad = |id| mappings::Mapping::new(crate::Control::note(10, id).unwrap(), "F1", "tap");
        let key = crate::Control::note(10, 60).unwrap();
        let mut config = Config {
            mappings: vec![pad(36).unwrap(), pad(37).unwrap()],
            profiles: vec![mappings::Profile {
                name: "Editor".into(),
                apps: vec!["editor.desktop".into()],
                mappings: vec![mappings::Mapping::new(key, "F2", "tap").unwrap()],
            }],
            agents: vec![
                mappings::Agent::new("claude", "claude", "one").unwrap(),
                mappings::Agent::new("codex", "codex", "two").unwrap(),
            ],
            hard_levels: vec![("Akai".into(), 90)],
            ..Config::default()
        };
        config.profiles[0].mappings[0].input = mappings::Input::Pad;
        mappings::save_config(&path, &config).unwrap();
        // Written by hand: the rows in another order than VibeConsole saves them.
        let file = dir.join("mappings.json");
        let mut value: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        value["akai"]["programs"][0]["mappings"]
            .as_array_mut()
            .unwrap()
            .reverse();
        fs::write(&file, value.to_string()).unwrap();
        mappings::load_config(&path).unwrap();
        let label = value["akai"]["programs"][0]["mappings"][1]["label"].clone();
        for (file, at, wrong, fields) in [
            (
                "lights.json",
                "/follows/xbox",
                json!("no name"),
                &["follows.xbox"][..],
            ),
            (
                "lights.json",
                "/xbox/states/thinking/brightness",
                json!(99),
                &["xbox.states.thinking.brightness"],
            ),
            (
                "lights.json",
                "/mpk/tempos/fast",
                json!(0),
                &["mpk.tempos.fast"],
            ),
            (
                "devices.json",
                "/hard_press/Akai",
                json!(0),
                &["hard_press.Akai"],
            ),
            (
                "devices.json",
                "/tuning/hold_ms",
                json!(1),
                &["tuning.hold_ms"],
            ),
            (
                "mappings.json",
                "/akai/programs/0/mappings/0/channel",
                json!(99),
                &["akai.programs[0].mappings[0].channel"],
            ),
            (
                "mappings.json",
                "/akai/programs/0/mappings/0/risky",
                json!("yes"),
                &["akai.programs[0].mappings[0].risky"],
            ),
            (
                "mappings.json",
                "/akai/programs/0/mappings/0/label",
                label,
                &[
                    "akai.programs[0].mappings[0].label",
                    "akai.programs[0].mappings[1].label",
                ],
            ),
            (
                "mappings.json",
                "/akai/programs/0/mappings/0/id",
                json!(36),
                &[
                    "akai.programs[0].mappings[0]",
                    "akai.programs[0].mappings[1]",
                ],
            ),
            (
                "mappings.json",
                "/profiles/0/overrides/0/mapping/input",
                json!("piano"),
                &["profiles[0].overrides[0].mapping.input"],
            ),
            (
                "agents.json",
                "/agents/0/name",
                json!("a b"),
                &["agents[0].name"],
            ),
            (
                "agents.json",
                "/agents/1/name",
                json!("claude"),
                &["agents[0].name", "agents[1].name"],
            ),
        ] {
            let good = fs::read_to_string(dir.join(file)).unwrap();
            let mut value: Value = serde_json::from_str(&good).unwrap();
            *value.pointer_mut(at).unwrap() = wrong;
            fs::write(dir.join(file), value.to_string()).unwrap();
            let before = on_disk(&dir).unwrap();
            let error = mappings::load_config(&path).unwrap_err().to_string();
            assert!(error.starts_with("validation: "), "{error}");
            assert!(error.contains(&format!("{file}: field")), "{at}: {error}");
            for field in fields {
                assert!(error.contains(&format!("`{field}`")), "{at}: {error}");
            }
            assert_eq!(on_disk(&dir).unwrap(), before, "{file}: nothing is saved");
            fs::write(dir.join(file), good).unwrap();
        }
        mappings::load_config(&path).unwrap();
        // The rules' own words, which the menus show, name no field.
        config.agents[0].name = "a b".into();
        let error = config.validate().unwrap_err().to_string();
        assert!(error.starts_with("agent name/window"), "{error}");
        fs::remove_dir_all(dir).unwrap();
    }
}

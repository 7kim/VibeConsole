//! v7.7 tickets 194–198: the config as one JSON file per topic, beside where `mappings.tsv`
//! was. `Config` stays the one in-memory type: each file holds its part, read onto a base
//! and checked as it is applied, so an error names the file and the field.
use crate::Result;
use crate::mappings::{self, Config};
use serde_json::{Map, Value, json};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

/// Every file's format version.
pub const VERSION: u64 = 1;
/// settings.json's own version: v2 (v7.9 ticket 44) adds `spoken`, the spoken feedback
/// switched on; a version 1 file has none (all off). v3 (v7.9 ticket 33) adds
/// `flow_shortcut`, Wispr Flow's push-to-talk shortcut; older files have none recorded. v4
/// (v7.9 ticket 36) adds `tmux_app`, the app tmux agents are shown in; older files have none.
/// v5 (v7.9 ticket 106) adds `dictation`, the app Hold to talk drives; older files: Wispr Flow.
/// v6 (v7.9 ticket 108) adds OpenWhispr to the dictation app choices; v7 (ticket 109) Vocalinux.
/// v9 (v9 ticket 01) adds `passwords`: saved passwords' names and allowed windows, never the
/// passwords; older files have none.
pub const SETTINGS_VERSION: u64 = 9;
/// v7.7 ticket 209: lights.json's own version: 2 holds the keyboard RGB brightness per
/// state; a version 1 file's single brightness loads into all four. Ticket 212: 3 holds
/// `rgb_in_step`; older files load it on (the shipped default). Ticket 237: 4 holds
/// `rgb_step_period` (ms); older files load 4000. v7.8 ticket 28: 5 holds `follows` (each
/// device's agent, or "all"); older files load "all".
pub const LIGHTS_VERSION: u64 = 5;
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
pub const MAPPINGS_VERSION: u64 = 24;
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
pub const DEVICES_VERSION: u64 = 14;
/// agents.json: v2 (v7.8 ticket 47) adds `agent_installer`; v1 files load Auto. v3 (v7.9
/// ticket 141) adds host `app-server`; v2 files load unchanged. v4 (v9 ticket 102) adds an Orca
/// agent's `session`; older files load none.
pub const AGENTS_VERSION: u64 = 4;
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
    if !FILES.iter().any(|f| dir.join(f).exists()) && path.exists() {
        let config = mappings::load_tsv(path)?;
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
    match FILES.iter().any(|f| dir.join(f).exists()) {
        true => read_files(dir, Config::default()),
        false => mappings::load_tsv(path),
    }
}

/// Apply each file that exists onto `config`, checking the whole config after each.
fn read_files(dir: &Path, mut config: Config) -> Result<Config> {
    for file in FILES {
        read_file(dir, file, &mut config)?;
    }
    Ok(config)
}
/// Apply one file onto `config` and check the whole config; false when it doesn't exist.
fn read_file(dir: &Path, file: &str, config: &mut Config) -> Result<bool> {
    let path = dir.join(file);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(format!("file I/O: {}: {e}", path.display()).into()),
    };
    let value: Value =
        serde_json::from_str(&text).map_err(|e| format!("file I/O: {}: {e}", path.display()))?;
    let validation = |e: Box<dyn std::error::Error>| {
        format!("validation: {}: {}", path.display(), crate::unstaged(&e))
    };
    apply(file, &value, config).map_err(validation)?;
    mappings::serialize_config(config).map_err(validation)?;
    Ok(true)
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
                match mappings::load_tsv(path) {
                    Ok(config) => count(&config),
                    Err(e) => format!("Configuration: {e}"),
                },
            ],
        };
    }
    let mut lines = Vec::new();
    let mut config = Config::default();
    let mut refused = false;
    for file in FILES {
        let state = if refused {
            "not checked (an earlier file was refused)".to_owned()
        } else {
            match read_file(dir, file, &mut config) {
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
    if path.exists() {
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
    let mut written = Vec::new();
    let result = (|| -> Result<()> {
        for file in FILES {
            let path = dir.join(file);
            write_new(&path, text(file, config)?.as_bytes())?;
            written.push(path);
        }
        let back = read_files(dir, Config::default())?;
        for file in FILES {
            if text(file, &back)? != text(file, config)? {
                return Err(format!("{file} loads back different from mappings.tsv").into());
            }
        }
        Ok(())
    })();
    if let Err(e) = result {
        for path in written {
            let _ = fs::remove_file(path);
        }
        return Err(format!("config move from mappings.tsv: {e}; nothing was written").into());
    }
    Ok(())
}

/// Save the config: every file whose text changed, each atomically, all or none. The files
/// it replaced go to history as one step (ticket 197).
pub fn save(path: &Path, config: &Config) -> Result<()> {
    save_with(path, config, &[], true)
}
/// v9 ticket 01: save the config and `copies` (other files' new text) together, all or none,
/// keeping no history step: what they replace held a password.
pub(crate) fn save_everywhere(
    path: &Path,
    config: &Config,
    copies: &[(PathBuf, String)],
) -> Result<()> {
    save_with(path, config, copies, false)
}
fn save_with(
    path: &Path,
    config: &Config,
    copies: &[(PathBuf, String)],
    history: bool,
) -> Result<()> {
    let dir = folder(path)?;
    // The whole config is checked with every rule before any file is written.
    mappings::refuse_pasted_words(config).map_err(|e| format!("validation: {e}"))?;
    mappings::refuse_app_server_paste(config, Some(path)).map_err(crate::staged("validation"))?;
    mappings::serialize_config(config).map_err(|e| format!("validation: {e}"))?;
    let mut files = Vec::new();
    for file in FILES {
        files.push((dir.join(file), text(file, config)?));
    }
    // v9 ticket 26 review: the prompt categories by the rules they load by, so a saved file
    // always loads.
    let categories = json!({"prompt_categories": categories_json(config)});
    prompt_categories(&Obj::new(&categories, "")?).map_err(|e| format!("validation: {e}"))?;
    // v7.9 ticket 173: another process's change is never saved over, nor taken in by a save
    // that loaded it first.
    // A folder with no config file left has nothing to lose.
    // ponytail: checked in this process only; another process saving between this check and
    // the renames below still wins the race. A flock on the folder if that is ever seen.
    let mut known = KNOWN.lock().map_err(|_| "file I/O: config lock poisoned")?;
    let disk = on_disk(dir)?;
    if disk.iter().any(Option::is_some) && known.get(dir).is_some_and(|text| *text != disk) {
        return Err(
            "file I/O: saved configuration changed outside this session; reload before saving (Mappings › Reload from disk)"
                .into(),
        );
    }
    let own = files.len();
    files.extend_from_slice(copies);
    let history = history.then(|| mappings::history_dir(path));
    write_all(&files, history.as_deref())?;
    files.truncate(own);
    known.insert(
        dir.to_path_buf(),
        files.iter().map(|(_, t)| Some(t.clone())).collect(),
    );
    drop(known);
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
/// Each file's text, None when it doesn't exist; a file that exists but can't be read is an
/// error, never taken for a missing one.
fn on_disk(dir: &Path) -> Result<Vec<Option<String>>> {
    FILES
        .iter()
        .map(|f| match fs::read_to_string(dir.join(f)) {
            Ok(text) => Ok(Some(text)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("file I/O: {}: {e}", dir.join(f).display()).into()),
        })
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
    let Ok(dir) = folder(path) else { return 0 };
    SAVES
        .lock()
        .ok()
        .and_then(|s| s.get(dir).copied())
        .unwrap_or(0)
}
/// v7.9 ticket 97: the config on disk is exactly what this process last saved there (ticket
/// 173: or first loaded), so no other process has changed it since.
pub fn saved_here(path: &Path) -> bool {
    let Ok(dir) = folder(path) else { return false };
    let Ok(disk) = on_disk(dir) else { return false };
    KNOWN.lock().ok().is_some_and(|k| k.get(dir) == Some(&disk))
}

/// Write each changed file through a staging file, then rename them all; if a rename fails
/// the files already renamed get their old text back, so nothing is saved partially.
fn write_all(files: &[(PathBuf, String)], history: Option<&Path>) -> Result<()> {
    let changed = files
        .iter()
        .filter(|(path, text)| fs::read(path).ok().as_deref() != Some(text.as_bytes()))
        .collect::<Vec<_>>();
    if let Some((first, _)) = changed.first() {
        fs::create_dir_all(first.parent().ok_or("configuration path has no parent")?)?;
    }
    let mut staged: Vec<PathBuf> = Vec::new();
    let unstage = |staged: &[PathBuf]| {
        for temporary in staged {
            let _ = fs::remove_file(temporary);
        }
    };
    for (path, text) in &changed {
        // `<its whole name>.tmp`, so `mappings.json` and `mappings.json.bak` never share one.
        let mut temporary = path.clone().into_os_string();
        temporary.push(".tmp");
        let temporary = PathBuf::from(temporary);
        // A save killed before its rename leaves this behind; only the owner-lock holder
        // saves, so it's stale and would block every later save.
        let _ = fs::remove_file(&temporary);
        if let Err(e) = write_new(&temporary, text.as_bytes()) {
            unstage(&staged);
            return Err(format!(
                "file I/O: cannot save {}: {e}; saved config unchanged",
                path.display()
            )
            .into());
        }
        staged.push(temporary);
    }
    let mut done: Vec<(&PathBuf, Option<Vec<u8>>)> = Vec::new();
    for ((path, _), temporary) in changed.iter().zip(&staged) {
        let old = fs::read(path).ok();
        if let Err(e) = fs::rename(temporary, path) {
            unstage(&staged);
            // Put each renamed file back the same atomic way: stage the old text, rename.
            let mut unrestored = Vec::new();
            for (path, old) in done.into_iter().rev() {
                let restored = match old {
                    Some(old) => {
                        let back = path.with_extension("restore.tmp");
                        let _ = fs::remove_file(&back);
                        write_new(&back, &old).and_then(|()| Ok(fs::rename(&back, path)?))
                    }
                    None => fs::remove_file(path).map_err(Into::into),
                };
                if let Err(r) = restored {
                    unrestored.push(format!("{} ({r})", path.display()));
                }
            }
            let state = match unrestored.is_empty() {
                true => "saved config unchanged".to_string(),
                false => format!("could not put back {}", unrestored.join(", ")),
            };
            return Err(format!("file I/O: cannot save {}: {e}; {state}", path.display()).into());
        }
        done.push((path, old));
    }
    // v7.7 ticket 163: what this save replaced goes to history; best effort, never blocks.
    if let Some(dir) = history.filter(|_| !done.is_empty()) {
        let _ = keep_history(dir, &done);
    }
    Ok(())
}

/// One history step: the text each changed file had before. A file that didn't exist yet
/// has nothing to put back, so a first save leaves no step.
fn keep_history(dir: &Path, replaced: &[(&PathBuf, Option<Vec<u8>>)]) -> Result<()> {
    let files = replaced
        .iter()
        .filter_map(|(path, old)| {
            let name = path.file_name()?.to_string_lossy().into_owned();
            Some((name, json!(String::from_utf8_lossy(old.as_ref()?))))
        })
        .collect::<Map<_, _>>();
    if files.is_empty() {
        return Ok(());
    }
    let snapshot = json!({"version": VERSION, "files": files});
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

/// The config before the save that wrote this history entry, from the config after it: a
/// JSON entry holds the files that save replaced; an old `.tsv` entry the whole config.
pub fn before(entry: &Path, after: &Config) -> Result<Config> {
    let raw = fs::read_to_string(entry).map_err(|e| format!("history: {e}"))?;
    if entry.extension().is_some_and(|e| e == "tsv") {
        return mappings::parse_config(&raw).map_err(|e| format!("history: {e}").into());
    }
    let mut config = after.clone();
    let snapshot: Value = serde_json::from_str(&raw).map_err(|e| format!("history: {e}"))?;
    let top = Obj::top(&snapshot).map_err(|e| format!("history: {e}"))?;
    top.only(&["version", "files"])?;
    let files = top.obj("files")?;
    files.only(&FILES)?;
    // In load order, so each file's references are in place.
    for file in FILES.iter().filter(|f| files.map.contains_key(**f)) {
        let value =
            serde_json::from_str(files.str(file)?).map_err(|e| format!("history: {file}: {e}"))?;
        apply(file, &value, &mut config).map_err(|e| format!("history: {file}: {e}"))?;
    }
    mappings::serialize_config(&config).map_err(|e| format!("history: {e}"))?;
    Ok(config)
}

/// Create a new file (owner-only) with these bytes, synced; an existing file is an error.
fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| format!("cannot create {}: {e}", path.display()))?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

/// A file's text: its part of the config, pretty JSON.
pub fn text(file: &str, config: &Config) -> Result<String> {
    let value = match file {
        "settings.json" => settings(config),
        "lights.json" => lights(config),
        "devices.json" => devices(config),
        "mappings.json" => mappings_json(config)?,
        "agents.json" => agents(config),
        _ => return Err(format!("unknown config file {file}").into()),
    };
    Ok(serde_json::to_string_pretty(&value)? + "\n")
}

fn apply(file: &str, value: &Value, config: &mut Config) -> Result<()> {
    let at = match file {
        "lights.json" => Obj::top_of(value, LIGHTS_VERSION)?,
        "mappings.json" => Obj::top_of(value, MAPPINGS_VERSION)?,
        "devices.json" => Obj::top_of(value, DEVICES_VERSION)?,
        "agents.json" => Obj::top_of(value, AGENTS_VERSION)?,
        "settings.json" => Obj::top_of(value, SETTINGS_VERSION)?,
        _ => Obj::top(value)?,
    };
    match file {
        "settings.json" => apply_settings(&at, config),
        "devices.json" => apply_devices(&at, config),
        "mappings.json" => apply_mappings(&at, config),
        "agents.json" => apply_agents(&at, config),
        "lights.json" => {
            let lights = Lights::read(&at)?;
            config.status_lights = lights.status_lights;
            config.light_patterns = lights.patterns;
            config.light_folders = lights.folders;
            config.light_other = lights.other;
            config.light_other_on = lights.other_on;
            config.device_lights = lights.devices;
            Ok(())
        }
        _ => Err(format!("unknown config file {file}").into()),
    }
}

/// A JSON object being read, with the path of its fields for error messages.
struct Obj<'a> {
    map: &'a Map<String, Value>,
    at: String,
}
impl<'a> Obj<'a> {
    fn top(value: &'a Value) -> Result<Self> {
        Self::top_of(value, VERSION)
    }
    /// A file whose versions 1 to `newest` all load (older ones with safe defaults).
    fn top_of(value: &'a Value, newest: u64) -> Result<Self> {
        let obj = Self::new(value, "")?;
        match obj.map.get("version").and_then(Value::as_u64) {
            Some(n) if (1..=newest).contains(&n) => Ok(obj),
            Some(n) if n > newest => Err(format!(
                "field `version`: {n} is from a newer VibeConsole (this one reads {newest})"
            )
            .into()),
            _ if newest == 1 => Err("field `version`: must be 1".into()),
            _ => Err(format!("field `version`: must be 1 to {newest}").into()),
        }
    }
    fn new(value: &'a Value, at: &str) -> Result<Self> {
        let map = value
            .as_object()
            .ok_or_else(|| format!("field `{}`: must be an object", at.trim_end_matches('.')))?;
        Ok(Self {
            map,
            at: at.to_owned(),
        })
    }
    fn name(&self, key: &str) -> String {
        format!("{}{key}", self.at)
    }
    fn err(&self, key: &str, what: &str) -> Box<dyn std::error::Error> {
        format!("field `{}`: {what}", self.name(key)).into()
    }
    /// The keys this object may have; any other is a typo and refused.
    fn only(&self, keys: &[&str]) -> Result<()> {
        match self.map.keys().find(|k| !keys.contains(&k.as_str())) {
            Some(k) => Err(self.err(k, "unknown field")),
            None => Ok(()),
        }
    }
    fn get(&self, key: &str) -> Result<&'a Value> {
        self.map.get(key).ok_or_else(|| self.err(key, "missing"))
    }
    fn bool(&self, key: &str) -> Result<bool> {
        self.get(key)?
            .as_bool()
            .ok_or_else(|| self.err(key, "must be true or false"))
    }
    fn str(&self, key: &str) -> Result<&'a str> {
        self.get(key)?
            .as_str()
            .ok_or_else(|| self.err(key, "must be a string"))
    }
    fn list(&self, key: &str) -> Result<&'a Vec<Value>> {
        self.get(key)?
            .as_array()
            .ok_or_else(|| self.err(key, "must be a list"))
    }
    /// Each item of a list of objects, with its path (`env[2].`).
    fn objects(&self, key: &str) -> Result<Vec<Obj<'a>>> {
        self.list(key)?
            .iter()
            .enumerate()
            .map(|(i, v)| Obj::new(v, &format!("{}[{i}].", self.name(key))))
            .collect()
    }
    /// An object field, with its path.
    fn obj(&self, key: &str) -> Result<Obj<'a>> {
        Obj::new(self.get(key)?, &format!("{}.", self.name(key)))
    }
    /// A whole number in the range of `T`.
    fn int<T: TryFrom<i64>>(&self, key: &str) -> Result<T> {
        self.get(key)?
            .as_i64()
            .and_then(|n| T::try_from(n).ok())
            .ok_or_else(|| self.err(key, "must be a whole number in range"))
    }
    /// One of a list's words, as its value.
    fn pick<T: Copy>(&self, key: &str, list: &[(&'static str, T)]) -> Result<T> {
        let word = self.str(key)?;
        list.iter()
            .find(|(w, _)| *w == word)
            .map(|(_, v)| *v)
            .ok_or_else(|| {
                let words = list.iter().map(|(w, _)| *w).collect::<Vec<_>>();
                self.err(
                    key,
                    &format!("must be one of {}, not {word:?}", words.join(", ")),
                )
            })
    }
    /// An object with exactly the four busy states as keys, in `status::BUSY` order.
    fn states(&self, key: &str) -> Result<Obj<'a>> {
        let states = self.obj(key)?;
        let words = crate::status::BUSY.map(crate::status::AgentState::as_str);
        states.only(&words)?;
        for word in words {
            states.get(word)?;
        }
        Ok(states)
    }
    /// Run a check whose error is about this field.
    fn check<T>(&self, key: &str, result: Result<T>) -> Result<T> {
        result.map_err(|e| self.err(key, &e.to_string()))
    }
}

/// A list of `(name, value)` pairs as `[{"name": …, "value": …}]`.
fn pairs_json(list: &[(String, String)]) -> Value {
    list.iter()
        .map(|(name, value)| json!({"name": name, "value": value}))
        .collect()
}
fn pairs(at: &Obj, key: &str) -> Result<Vec<(String, String)>> {
    at.objects(key)?
        .iter()
        .map(|item| {
            item.only(&["name", "value"])?;
            Ok((item.str("name")?.to_owned(), item.str("value")?.to_owned()))
        })
        .collect()
}

/// v7.7 ticket 198: a preset file: every config file's JSON in one file. Presets hold the
/// whole setup as before; loading one still merges only what `apply_preset` takes.
pub fn preset_text(config: &Config) -> Result<String> {
    mappings::refuse_pasted_words(config).map_err(|e| format!("validation: {e}"))?;
    mappings::refuse_app_server_paste(config, None).map_err(crate::staged("validation"))?;
    mappings::serialize_config(config).map_err(|e| format!("validation: {e}"))?;
    // Button devices and their keys belong to this machine (v7.9 tickets 40, 41).
    let mut config = config.clone();
    config.button_devices.clear();
    (config.mappings).retain(|m| m.context != mappings::BUTTON_CONTEXT);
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
    let top = Obj::top(&value)?;
    top.only(&["version", "files"])?;
    let files = top.obj("files")?;
    files.only(&FILES)?;
    let mut config = Config::default();
    for file in FILES {
        if let Some(part) = files.map.get(file) {
            let named = |e: Box<dyn std::error::Error>| format!("{file}: {e}");
            apply(file, part, &mut config).map_err(named)?;
            mappings::serialize_config(&config).map_err(named)?;
        }
    }
    Ok(config)
}
/// Save a preset atomically (never into history: a preset isn't the config).
pub fn save_preset(path: &Path, config: &Config) -> Result<()> {
    write_all(&[(path.to_path_buf(), preset_text(config)?)], None)
}

// ---- settings.json (ticket 194): theme, Agents view, seen-7.7, AI usage sharing, Flow at
// start, environment.

fn settings(config: &Config) -> Value {
    let look = &config.look;
    json!({
        "version": SETTINGS_VERSION,
        "theme": look.theme,
        "agents_view": if look.agent_cards { "gallery" } else { "table" },
        "share_usage": look.share_usage,
        "seen_7_7": look.seen_moved,
        "seen_xbox_lock": look.seen_xbox_lock,
        "start_flow": config.start_flow,
        "env": pairs_json(&config.env),
        "spoken": look.spoken.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
        "flow_shortcut": config.flow_shortcut,
        "tmux_app": config.tmux_app,
        "dictation": config.dictation.word(),
        "passwords": (config.passwords.iter())
            .map(|p| json!({"name": p.name, "apps": p.apps}))
            .collect::<Vec<_>>(),
    })
}
fn apply_settings(at: &Obj, config: &mut Config) -> Result<()> {
    at.only(&[
        "version",
        "theme",
        "agents_view",
        "share_usage",
        "seen_7_7",
        "seen_xbox_lock",
        "start_flow",
        "env",
        "spoken",
        "flow_shortcut",
        "tmux_app",
        "dictation",
        "passwords",
    ])?;
    let env = pairs(at, "env")?;
    // v7.9 ticket 44: v1 files have no spoken feedback (all off).
    let spoken = if at.int::<u64>("version")? >= 2 {
        (at.list("spoken")?.iter())
            .map(|word| {
                (word
                    .as_str()
                    .and_then(|w| w.parse::<crate::status::Spoken>().ok()))
                .ok_or_else(|| at.err("spoken", "unknown spoken feedback"))
            })
            .collect::<Result<Vec<_>>>()?
    } else {
        Vec::new()
    };
    at.check("env", mappings::validate_variables(&env, "startup"))?;
    let look = &mut config.look;
    // Lenient as in ticket 149: a theme or view this build doesn't know loads as its default
    // and says so, so a file from a newer build still opens.
    let mut unknown = Vec::new();
    let theme = at.str("theme")?;
    if mappings::THEMES.contains(&theme) {
        look.theme = theme.into();
    } else {
        look.theme = mappings::THEMES[0].into();
        unknown.push(format!("theme {theme:?} (using {})", mappings::THEMES[0]));
    }
    match at.str("agents_view")? {
        "table" => look.agent_cards = false,
        "gallery" => look.agent_cards = true,
        other => {
            look.agent_cards = false;
            unknown.push(format!("agents_view {other:?} (using table)"));
        }
    }
    look.share_usage = at.bool("share_usage")?;
    look.seen_moved = at.bool("seen_7_7")?;
    // v7.9 ticket 315: older files start once more after the update, to show its notice.
    look.seen_xbox_lock = at.int::<u64>("version")? >= 8 && at.bool("seen_xbox_lock")?;
    if !unknown.is_empty() {
        look.notice = Some(format!("settings.json: unknown {}", unknown.join(", ")));
    }
    look.spoken = spoken;
    config.start_flow = at.bool("start_flow")?;
    // v7.9 ticket 33: older files have no Flow shortcut recorded.
    config.flow_shortcut = match at.int::<u64>("version")? >= 3 {
        true => (at.list("flow_shortcut")?.iter())
            .map(|key| {
                (key.as_str().map(str::to_owned))
                    .ok_or_else(|| at.err("flow_shortcut", "a key name is text"))
            })
            .collect::<Result<Vec<_>>>()?,
        false => Vec::new(),
    };
    at.check(
        "flow_shortcut",
        mappings::flow_shortcut_valid(&config.flow_shortcut),
    )?;
    // v7.9 ticket 252: one Flow can't use loads as none recorded, with a notice; Hold to talk
    // then says to record it again.
    if let Err(e) = mappings::flow_rules(&config.flow_shortcut) {
        config.flow_shortcut.clear();
        let dropped = format!("settings.json: {e}; none recorded (record it again)");
        look.notice = Some(match look.notice.take() {
            Some(notice) => format!("{notice}; {dropped}"),
            None => dropped,
        });
    }
    // v7.9 ticket 36: older files name no app for tmux agents (A then always needs the hold).
    config.tmux_app = match at.int::<u64>("version")? >= 4 {
        true => match at.get("tmux_app")? {
            Value::Null => None,
            _ => Some(at.str("tmux_app")?.to_owned()),
        },
        false => None,
    };
    if let Some(id) = &config.tmux_app {
        at.check(
            "tmux_app",
            mappings::valid_app_id(id)
                .then_some(())
                .ok_or_else(|| "must be an app's desktop ID".into()),
        )?;
    }
    // v7.9 ticket 106: older files drive Wispr Flow, as before.
    let version = at.int::<u64>("version")?;
    let dictations = mappings::Dictation::ALL.map(|d| (d.word(), d));
    config.dictation = match version {
        7.. => at.pick("dictation", &dictations)?,
        6 => at.pick("dictation", &dictations[..3])?,
        5 => at.pick("dictation", &dictations[..2])?,
        _ => mappings::Dictation::Flow,
    };
    config.passwords = match version {
        9.. => (at.objects("passwords")?.iter())
            .map(|p| {
                p.only(&["name", "apps"])?;
                let apps = (p.list("apps")?.iter())
                    .map(|a| a.as_str().map(str::to_owned))
                    .collect::<Option<Vec<_>>>()
                    .ok_or_else(|| p.err("apps", "must be strings"))?;
                let name = p.str("name")?.to_owned();
                Ok(crate::passwords::SavedPassword { name, apps })
            })
            .collect::<Result<Vec<_>>>()?,
        _ => Vec::new(),
    };
    at.check("passwords", crate::passwords::validate(&config.passwords))?;
    config.env = env;
    Ok(())
}

// ---- devices.json (ticket 196): MIDI devices and the active one, idle settings and each
// program's, the Xbox programs' names, stick tuning and the headset.

fn idle_json(idle: crate::feedback::Settings) -> Value {
    json!({"octave": idle.octave, "tempo": idle.tempo, "arp": idle.arp})
}
fn idle(at: &Obj, key: &str) -> Result<crate::feedback::Settings> {
    let idle = at.obj(key)?;
    idle.only(&["octave", "tempo", "arp"])?;
    let optional = |field: &str| -> Result<Option<&Value>> {
        let value = idle.get(field)?;
        Ok((!value.is_null()).then_some(value))
    };
    let settings = crate::feedback::Settings {
        octave: optional("octave")?
            .map(|_| idle.int("octave"))
            .transpose()?,
        tempo: optional("tempo")?.map(|_| idle.int("tempo")).transpose()?,
        arp: optional("arp")?.map(|_| idle.bool("arp")).transpose()?,
    };
    at.check(key, settings.validate())
}
const MOUSE: [(&str, mappings::MouseStick); 3] = [
    ("off", mappings::MouseStick::Off),
    ("left", mappings::MouseStick::Left),
    ("right", mappings::MouseStick::Right),
];

fn devices(config: &Config) -> Value {
    let t = &config.tuning;
    let programs = (1..8u8)
        .map(|c| (c.to_string(), idle_json(config.idle_for(c))))
        .collect::<Map<_, _>>();
    json!({
        "version": DEVICES_VERSION,
        "midi_devices": config.midi_devices,
        "button_devices": config.button_devices.iter().map(|d| json!({
            "name": d.name,
            "bus": d.bus,
            "vendor": d.vendor,
            "product": d.product,
            "serial": d.serial,
        })).collect::<Vec<_>>(),
        "midi_active": config.midi_active,
        "hard_press": config.hard_levels.iter().map(|(d, l)| (d.clone(), json!(l))).collect::<Map<_, _>>(),
        "idle": idle_json(config.idle),
        "program_idle": programs,
        "xbox_startup_program": config.xbox_startup_program,
        "xbox_programs": config.xbox_names,
        "xbox_mouse": config.xbox_mouse.map(mappings::MouseStick::text),
        "sound_combos": config.sound_combos.iter().map(|c| json!({
            "name": c.name,
            "speaker": named_json(&c.speaker),
            "mic": named_json(&c.mic),
            "mode": c.mode.as_ref().map(|m| json!({
                "card": named_json(&m.card),
                "mode": named_json(&m.mode),
            })),
        })).collect::<Vec<_>>(),
        "tuning": {
            "dead_zone": t.dead_zone,
            "trigger": t.trigger,
            "hard_point": t.hard_point,
            "mouse_speed": t.mouse_speed,
            "rumble": t.rumble,
            "sticks": [t.sticks[0].text(), t.sticks[1].text()],
            "headset": t.headset,
            "layer_buttons": t.layers.iter().map(|b| crate::gamepad::BUTTONS
                .get(usize::from(*b))
                .map_or("LB", |(_, name)| *name)).collect::<Vec<_>>(),
            "rumble_strength": t.rumble_strength.word(),
            "rumble_ms": t.rumble_ms,
            "rumble_triggers": t.rumble_triggers,
            "hold_ms": t.hold_ms,
            "double_ms": t.double_ms,
            "combo_ms": t.combo_ms,
        },
    })
}
fn apply_devices(at: &Obj, config: &mut Config) -> Result<()> {
    at.only(&[
        "version",
        "midi_devices",
        "button_devices",
        "midi_active",
        "hard_press",
        "idle",
        "program_idle",
        "xbox_programs",
        "xbox_startup_program",
        "xbox_mouse",
        "sound_combos",
        "tuning",
    ])?;
    let version = at.int::<u64>("version")?;
    if version < 12 && at.map.contains_key("button_devices") {
        return Err(at.err("button_devices", "requires devices version 12"));
    }
    let buttons = if version < 12 {
        Vec::new()
    } else {
        at.objects("button_devices")?
            .into_iter()
            .map(|d| {
                d.only(&["name", "bus", "vendor", "product", "serial"])?;
                Ok(crate::button_devices::Identity {
                    name: d.str("name")?.into(),
                    bus: d.int("bus")?,
                    vendor: d.int("vendor")?,
                    product: d.int("product")?,
                    serial: match d.get("serial")? {
                        Value::Null => None,
                        _ => Some(d.str("serial")?.into()),
                    },
                })
            })
            .collect::<Result<Vec<_>>>()?
    };
    at.check("button_devices", crate::button_devices::validate(&buttons))?;
    let strings = |key: &str| -> Result<Vec<String>> {
        at.list(key)?
            .iter()
            .enumerate()
            .map(|(i, v)| {
                v.as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| at.err(&format!("{key}[{i}]"), "must be a string"))
            })
            .collect()
    };
    let midi_devices = strings("midi_devices")?;
    let midi_active = match at.get("midi_active")? {
        Value::Null => None,
        _ => Some(at.str("midi_active")?.to_owned()),
    };
    at.check(
        "midi_devices",
        mappings::validate_devices(&midi_devices, midi_active.as_ref()),
    )?;
    let idle_settings = idle(at, "idle")?;
    let programs = at.obj("program_idle")?;
    let keys = (1..8).map(|c: u8| c.to_string()).collect::<Vec<_>>();
    programs.only(&keys.iter().map(String::as_str).collect::<Vec<_>>())?;
    let mut program_idle = std::collections::BTreeMap::new();
    for (context, key) in (1..8u8).zip(&keys) {
        // As in the TSV: a program whose idle changes nothing follows the original idle.
        let settings = idle(&programs, key)?;
        if settings.enabled() {
            program_idle.insert(context, settings);
        }
    }
    let names = strings("xbox_programs")?;
    let xbox_names: [String; mappings::XBOX_PROGRAMS as usize] = names
        .try_into()
        .map_err(|_| at.err("xbox_programs", "needs 8 names (\"\" for Program N)"))?;
    at.check("xbox_programs", mappings::validate_xbox_names(&xbox_names))?;
    let t = at.obj("tuning")?;
    let mut keys = vec![
        "dead_zone",
        "trigger",
        "hard_point",
        "mouse_speed",
        "rumble",
        "sticks",
        "headset",
        "rumble_strength",
        "rumble_ms",
    ];
    if version >= 8 {
        keys.extend(["hold_ms", "double_ms"]);
    }
    if version >= 11 {
        keys.push("combo_ms");
    }
    if version >= 14 {
        keys.push("rumble_triggers");
    }
    if version < 6 {
        keys.push("mouse");
    }
    keys.push(if version < 7 {
        "layer_button"
    } else {
        "layer_buttons"
    });
    t.only(&keys)?;
    // v7.9 ticket 10: v1–v5 files hold one mouse stick, for every Xbox program.
    let xbox_mouse = if version < 6 {
        [t.pick("mouse", &MOUSE)?; mappings::XBOX_PROGRAMS as usize]
    } else {
        let list = at.list("xbox_mouse")?;
        if list.len() != usize::from(mappings::XBOX_PROGRAMS) {
            return Err(at.err("xbox_mouse", "needs 8 sticks: off, left or right"));
        }
        let mut sticks = [mappings::MouseStick::Off; mappings::XBOX_PROGRAMS as usize];
        for (i, (slot, value)) in sticks.iter_mut().zip(list).enumerate() {
            *slot = (MOUSE.iter())
                .find(|(word, _)| value.as_str() == Some(word))
                .map(|(_, stick)| *stick)
                .ok_or_else(|| at.err(&format!("xbox_mouse[{i}]"), "must be off, left or right"))?;
        }
        sticks
    };
    let sticks = t.list("sticks")?;
    let stick = |i: usize| -> Result<mappings::StickMode> {
        let text = sticks
            .get(i)
            .and_then(Value::as_str)
            .ok_or_else(|| t.err("sticks", "must be two strings, left then right"))?;
        t.check(&format!("sticks[{i}]"), mappings::StickMode::parse(text))
    };
    if sticks.len() != 2 {
        return Err(t.err("sticks", "must be two strings, left then right"));
    }
    let trigger = t.int("trigger")?;
    let hard_point = if at.int::<u64>("version")? < 4 {
        mappings::Tuning::default_hard_point(trigger)
    } else if t.get("hard_point")?.is_null() {
        None
    } else {
        Some(t.int("hard_point")?)
    };
    let tuning = mappings::Tuning {
        dead_zone: t.int("dead_zone")?,
        trigger,
        hard_point,
        mouse_speed: t.int("mouse_speed")?,
        rumble: t.bool("rumble")?,
        mouse: mappings::MouseStick::Off, // the session's copy holds the program's
        sticks: [stick(0)?, stick(1)?],
        headset: t.bool("headset")?,
        // v7.8 ticket 24: v1 and v2 files have none: medium, 300 ms, as before.
        rumble_strength: match at.int::<u64>("version")? {
            ..=2 => mappings::RumbleStrength::Medium,
            _ => t.pick("rumble_strength", &mappings::RUMBLE_STRENGTHS)?,
        },
        rumble_ms: match at.int::<u64>("version")? {
            ..=2 => 300,
            _ => t.int("rumble_ms")?,
        },
        rumble_triggers: version >= 14 && t.bool("rumble_triggers")?,
        // v7.9 ticket 27: v1–v7 files have none: 400 and 300 ms.
        hold_ms: if version < 8 { 400 } else { t.int("hold_ms")? },
        double_ms: if version < 8 {
            300
        } else {
            t.int("double_ms")?
        },
        combo_ms: if version < 11 {
            mappings::DEFAULT_COMBO_MS
        } else {
            t.int("combo_ms")?
        },
        // v7.8 ticket 23: v1 files have none: LB, as before. v7.9 ticket 11: v2–v6 files
        // have one, for layer 2.
        layers: match version {
            1 => vec![crate::gamepad::LAYER_DEFAULT],
            2..=6 => vec![layer_button(&t, "layer_button", t.get("layer_button")?)?],
            _ => {
                let list = t.list("layer_buttons")?;
                if version < 10 && list.is_empty() {
                    return Err(t.err("layer_buttons", "needs 1 to 7 layer buttons"));
                }
                (list.iter().enumerate())
                    .map(|(i, v)| layer_button(&t, &format!("layer_buttons[{i}]"), v))
                    .collect::<Result<_>>()?
            }
        },
    };
    config.tuning = at.check("tuning", tuning.validate())?;
    for (program, mouse) in (1..).zip(xbox_mouse) {
        let mut each = config.tuning.clone();
        each.mouse = mouse;
        at.check(&format!("xbox_mouse[{}]", program - 1), each.validate())?;
    }
    config.xbox_mouse = xbox_mouse;
    config.sound_combos = match at.int::<u64>("version")? {
        ..=4 => Vec::new(),
        _ => sound_combos(at)?,
    };
    config.hard_levels = match at.int::<u64>("version")? {
        ..=8 => Vec::new(),
        _ => {
            let levels = at.obj("hard_press")?;
            (levels.map.iter())
                .map(|(device, level)| {
                    let level = level.as_u64().and_then(|l| u8::try_from(l).ok());
                    level
                        .map(|l| (device.clone(), l))
                        .ok_or_else(|| levels.err(device, "must be a number 1–127"))
                })
                .collect::<Result<_>>()?
        }
    };
    config.midi_devices = midi_devices;
    config.button_devices = buttons;
    config.midi_active = midi_active;
    config.idle = idle_settings;
    config.program_idle = program_idle;
    config.xbox_names = xbox_names;
    config.xbox_startup_program = if version >= 13 {
        let program: u64 = at.int("xbox_startup_program")?;
        if (1..=u64::from(mappings::XBOX_PROGRAMS)).contains(&program) {
            program as u8
        } else {
            1
        }
    } else {
        1
    };
    Ok(())
}

/// A layer button by its name (`LB`), as a `gamepad::BUTTONS` index.
fn layer_button(t: &Obj, key: &str, value: &Value) -> Result<u8> {
    (value.as_str())
        .and_then(|name| crate::gamepad::BUTTONS.iter().position(|(_, n)| *n == name))
        .and_then(|i| u8::try_from(i).ok())
        .ok_or_else(|| t.err(key, "must name an Xbox button, e.g. LB"))
}
fn named_json(named: &crate::sound::Named) -> Value {
    json!({"name": named.name, "label": named.label})
}
/// v7.8 ticket 25: devices.json's `sound_combos`, each checked (a name used twice is refused
/// by `serialize_config`, with the rest of the config).
fn sound_combos(at: &Obj) -> Result<Vec<crate::sound::Combo>> {
    use crate::sound::{CardMode, Combo, Named};
    let mut combos = Vec::new();
    for (i, value) in at.list("sound_combos")?.iter().enumerate() {
        let key = format!("sound_combos[{i}]");
        let err = |what: &str| at.err(&key, what);
        let fields = |value: &Value, allowed: &[&str], what: &str| -> Result<()> {
            let object = value
                .as_object()
                .ok_or_else(|| err(&format!("{what} must be an object")))?;
            match object.keys().find(|k| !allowed.contains(&k.as_str())) {
                Some(k) => Err(err(&format!("{what}: unknown field `{k}`"))),
                None => Ok(()),
            }
        };
        let text = |value: &Value, name: &str| -> Result<String> {
            value[name]
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| err(&format!("needs `{name}` as a string")))
        };
        let named = |value: &Value, what: &str| -> Result<Named> {
            fields(value, &["name", "label"], what)?;
            Ok(Named {
                name: text(value, "name")?,
                label: text(value, "label")?,
            })
        };
        fields(value, &["name", "speaker", "mic", "mode"], "a combo")?;
        let mode = match &value["mode"] {
            Value::Null => None,
            mode => {
                fields(mode, &["card", "mode"], "mode")?;
                Some(CardMode {
                    card: named(&mode["card"], "mode.card")?,
                    mode: named(&mode["mode"], "mode.mode")?,
                })
            }
        };
        let combo = Combo {
            name: text(value, "name")?,
            speaker: named(&value["speaker"], "speaker")?,
            mic: named(&value["mic"], "mic")?,
            mode,
        };
        combos.push(at.check(&key, combo.validate().map(|()| combo))?);
    }
    Ok(combos)
}

// ---- mappings.json (ticket 196): what each control does: mappings, profiles and the lock,
// favourites, saved sequences and user variables.

/// A mapping's fields, in its TSV record's column order; `device` follows from `context`
/// and isn't saved.
const COLUMNS: [&str; 16] = [
    "context",
    "label",
    "input",
    "device",
    "message",
    "channel",
    "id",
    "direction",
    "behavior",
    "keys",
    "octave",
    "tempo",
    "arp",
    "action",
    "risky",
    "status",
];
const NUMBERS: [&str; 5] = ["context", "channel", "id", "direction", "tempo"];
/// Columns whose `-` (nothing) is saved as null.
const OPTIONAL: [&str; 4] = ["keys", "octave", "tempo", "arp"];

fn mapping_json(mapping: &mappings::Mapping) -> Result<Value> {
    let line = mappings::mapping_line(mapping)?;
    let mut out = Map::new();
    for (column, field) in COLUMNS.iter().zip(line.trim_end_matches('\n').split('\t')) {
        let value = match *column {
            "device" => continue,
            "risky" | "status" => Value::Bool(field != "-"),
            c if OPTIONAL.contains(&c) && field == "-" => Value::Null,
            c if NUMBERS.contains(&c) => json!(field.parse::<i64>()?),
            _ => Value::String(field.into()),
        };
        out.insert(column.to_string(), value);
    }
    if let Some(saved_at) = mapping.saved_at_ms {
        out.insert("saved_at_ms".into(), json!(saved_at));
    }
    Ok(out.into())
}
/// A mapping object read back through the TSV record's own parser, so every rule stays.
fn mapping(
    at: &Obj,
    midi_devices: &[String],
    allow_hard: bool,
    hold_old: bool,
    allow_saved_at: bool,
) -> Result<mappings::Mapping> {
    let mut keys = COLUMNS
        .iter()
        .copied()
        .filter(|c| *c != "device")
        .collect::<Vec<_>>();
    if allow_hard {
        keys.push("hard");
    }
    if allow_saved_at {
        keys.push("saved_at_ms");
    }
    at.only(&keys)?;
    let context: u8 = at.int("context")?;
    let mut fields = Vec::new();
    for column in COLUMNS {
        let field = match column {
            "device" => mappings::device_field(context).to_owned(),
            "risky" => (if at.bool(column)? { "risky" } else { "-" }).to_owned(),
            "status" => (if at.bool(column)? { "status" } else { "-" }).to_owned(),
            c if OPTIONAL.contains(&c) && at.get(c)?.is_null() => "-".to_owned(),
            c if NUMBERS.contains(&c) => at.int::<i64>(c)?.to_string(),
            c => {
                let text = at.str(c)?;
                if text.contains(['\t', '\n', '\r']) {
                    return Err(at.err(c, "must be one line without tabs"));
                }
                text.to_owned()
            }
        };
        fields.push(field);
    }
    let line = fields.join("\t");
    let mut mapping =
        mappings::parse_mapping_line(&line, mappings::CONFIG_VERSION, midi_devices, hold_old)
            .map_err(|e| format!("field `{}`: {e}", at.at.trim_end_matches('.')))?;
    if at.map.contains_key("saved_at_ms") {
        mapping.saved_at_ms = Some(at.int("saved_at_ms")?);
    }
    Ok(mapping)
}

fn mappings_json(config: &Config) -> Result<Value> {
    let list = |mappings: &[mappings::Mapping]| -> Result<Vec<Value>> {
        let mut rows = Vec::new();
        for m in mappings {
            let other = |direction| {
                mappings.iter().find(|n| {
                    n.context == m.context
                        && n.control
                            == crate::Control {
                                direction,
                                ..m.control
                            }
                })
            };
            if crate::gamepad::is_hard_trigger(m.control) {
                if other(0).is_none() {
                    rows.push(json!({"hard": mapping_json(m)?}));
                }
                continue;
            }
            let mut row = mapping_json(m)?;
            if crate::gamepad::trigger_side(m.control).is_some()
                && let Some(hard) = other(1)
            {
                row["hard"] = mapping_json(hard)?;
            }
            rows.push(row);
        }
        Ok(rows)
    };
    let profiles = config
        .profiles
        .iter()
        .map(|p| Ok(json!({"name": p.name, "apps": p.apps, "mappings": list(&p.mappings)?})))
        .collect::<Result<Vec<_>>>()?;
    let sequences = config
        .sequences
        .iter()
        .map(|(name, steps)| {
            let encoded = crate::actions::Action::PromptSequence(steps.clone()).encode();
            json!({"name": name, "sequence": encoded})
        })
        .collect::<Vec<_>>();
    let step_sequences = (config.step_sequences.iter())
        .map(|(name, steps)| {
            let encoded = crate::actions::Action::Sequence(steps.clone()).encode();
            json!({"name": name, "steps": encoded})
        })
        .collect::<Vec<_>>();
    Ok(json!({
        "version": MAPPINGS_VERSION,
        "vars": pairs_json(&config.vars),
        "mappings": list(&config.mappings)?,
        "profiles": profiles,
        "lock": match &config.lock {
            None => Value::Null,
            Some(mappings::Lock::Default) => "Default".into(),
            Some(mappings::Lock::Profile(name)) => name.as_str().into(),
        },
        "favourites": config.favourites,
        "single_use": config.single_use,
        "prompt_categories": categories_json(config),
        "sequences": sequences,
        "step_sequences": step_sequences,
    }))
}
fn apply_mappings(at: &Obj, config: &mut Config) -> Result<()> {
    at.only(&[
        "version",
        "vars",
        "mappings",
        "profiles",
        "lock",
        "favourites",
        "single_use",
        "prompt_categories",
        "sequences",
        "step_sequences",
    ])?;
    let vars = pairs(at, "vars")?;
    at.check("vars", mappings::validate_variables(&vars, "user"))?;
    let allow_hard = at.int::<u64>("version")? >= 3;
    // v7.9 ticket 27: holds and double-taps come with v7; an older file has every mapping a press.
    let allow_presses = at.int::<u64>("version")? >= 7;
    let allow_hard_notes = at.int::<u64>("version")? >= 10;
    let allow_note_presses = at.int::<u64>("version")? >= 15;
    let allow_combos = at.int::<u64>("version")? >= 16;
    let allow_assistant = at.int::<u64>("version")? >= 17;
    let allow_pedal_presses = at.int::<u64>("version")? >= 18;
    let allow_tell_agent = at.int::<u64>("version")? >= 19;
    let allow_keys = at.int::<u64>("version")? >= 20;
    let allow_keyboard = at.int::<u64>("version")? >= 22;
    // v7.9 ticket 79: a file from before v9 loads newly held actions held.
    let hold_old = at.int::<u64>("version")? < 9;
    let allow_saved_at = at.int::<u64>("version")? >= 21;
    let read = |at: &Obj, key: &str| -> Result<Vec<mappings::Mapping>> {
        let mut list = Vec::new();
        for row in at.objects(key)? {
            let mut soft = None;
            if !allow_hard || row.map.len() != 1 || !row.map.contains_key("hard") {
                let m = mapping(
                    &row,
                    &config.midi_devices,
                    allow_hard,
                    hold_old,
                    allow_saved_at,
                )?;
                if !allow_tell_agent && matches!(m.action, crate::actions::Action::TellAgent { .. })
                {
                    return Err(row.err("action", "Tell an agent needs version 19"));
                }
                if !allow_keys && matches!(m.control.message, crate::Message::Key(_)) {
                    return Err(row.err("message", "a button-device key needs version 20"));
                }
                if !allow_keyboard
                    && m.context == mappings::BUTTON_CONTEXT
                    && m.control.channel > crate::button_devices::KEYBOARD
                {
                    return Err(row.err("channel", "a key on your keyboard needs version 22"));
                }
                if !allow_assistant && m.action == crate::actions::Action::OpenWhisprAssistant {
                    return Err(
                        row.err("action", "the OpenWhispr Voice Assistant needs version 17")
                    );
                }
                if crate::gamepad::is_hard_trigger(m.control) {
                    return Err(row.err("direction", "hard presses belong in the hard field"));
                }
                if !allow_combos && crate::gamepad::combo_buttons(m.control).is_some() {
                    return Err(row.err("direction", "a two-button combo needs version 16"));
                }
                if !allow_presses && crate::gamepad::press_of(m.control).is_some() {
                    return Err(row.err("direction", "a hold or double-tap needs version 7"));
                }
                if !allow_pedal_presses
                    && m.control.message == crate::Message::Cc
                    && crate::gamepad::press_of(m.control).is_some()
                {
                    return Err(
                        row.err("direction", "a pedal's hold or double-tap needs version 18")
                    );
                }
                if !allow_note_presses
                    && m.control.message == crate::Message::Note
                    && crate::gamepad::press_of(m.control).is_some()
                {
                    return Err(row.err(
                        "direction",
                        "a pad or key's hold or double-tap needs version 15",
                    ));
                }
                if !allow_hard_notes
                    && m.control == crate::hard_press(m.control)
                    && m.control.message == crate::Message::Note
                {
                    return Err(row.err("direction", "a pad or key's hard press needs version 10"));
                }
                soft = Some((m.context, m.control));
                list.push(m);
            }
            if allow_hard && row.map.contains_key("hard") {
                let hard_row = row.obj("hard")?;
                let hard = mapping(
                    &hard_row,
                    &config.midi_devices,
                    false,
                    hold_old,
                    allow_saved_at,
                )?;
                if !allow_tell_agent
                    && matches!(hard.action, crate::actions::Action::TellAgent { .. })
                {
                    return Err(hard_row.err("action", "Tell an agent needs version 19"));
                }
                if !allow_assistant && hard.action == crate::actions::Action::OpenWhisprAssistant {
                    return Err(
                        hard_row.err("action", "the OpenWhispr Voice Assistant needs version 17")
                    );
                }
                if !crate::gamepad::is_hard_trigger(hard.control)
                    || soft.is_some_and(|(context, control)| {
                        context != hard.context
                            || control
                                != crate::Control {
                                    direction: 0,
                                    ..hard.control
                                }
                    })
                {
                    return Err(row.err(
                        "hard",
                        "needs a hard press on the same Xbox trigger and layer",
                    ));
                }
                list.push(hard);
            }
        }
        Ok(list)
    };
    let mut list = read(at, "mappings")?;
    list.sort_by_key(|m| (m.context, m.control));
    let mut profiles = Vec::new();
    for p in at.objects("profiles")? {
        p.only(&["name", "apps", "mappings"])?;
        let apps = p
            .list("apps")?
            .iter()
            .map(|a| {
                a.as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| p.err("apps", "must be strings"))
            })
            .collect::<Result<Vec<_>>>()?;
        profiles.push(mappings::Profile {
            name: p.str("name")?.to_owned(),
            apps,
            mappings: read(&p, "mappings")?,
        });
    }
    at.check("profiles", mappings::validate_profiles(&profiles))?;
    let lock = match at.get("lock")? {
        Value::Null => None,
        _ => match at.str("lock")? {
            "Default" => Some(mappings::Lock::Default),
            name if profiles.iter().any(|p| p.name == name) => {
                Some(mappings::Lock::Profile(name.into()))
            }
            _ => return Err(at.err("lock", "the locked profile doesn't exist")),
        },
    };
    let favourites = at
        .list("favourites")?
        .iter()
        .map(|f| {
            f.as_str()
                .map(str::to_owned)
                .ok_or_else(|| at.err("favourites", "must be strings"))
        })
        .collect::<Result<Vec<_>>>()?;
    at.check("favourites", mappings::validate_favourites(&favourites))?;
    let mut sequences = Vec::new();
    for item in at.objects("sequences")? {
        item.only(&["name", "sequence"])?;
        let action = item.check(
            "sequence",
            crate::actions::Action::parse(item.str("sequence")?),
        )?;
        let crate::actions::Action::PromptSequence(steps) = action else {
            return Err(item.err("sequence", "a saved sequence holds prompt steps"));
        };
        sequences.push((item.str("name")?.to_owned(), steps));
    }
    at.check("sequences", mappings::validate_sequences(&sequences))?;
    // v7.9 ticket 13: v1–v7 files have no saved step sequences (and no steps that use one).
    let mut step_sequences = Vec::new();
    if at.int::<u64>("version")? >= 8 {
        for item in at.objects("step_sequences")? {
            item.only(&["name", "steps"])?;
            let action = item.check("steps", crate::actions::Action::parse(item.str("steps")?))?;
            let crate::actions::Action::Sequence(steps) = action else {
                return Err(item.err("steps", "a saved step sequence holds steps"));
            };
            step_sequences.push((item.str("name")?.to_owned(), steps));
        }
    } else {
        use crate::actions::{Action, Step};
        let uses = (list.iter().chain(profiles.iter().flat_map(|p| &p.mappings))).any(|m| match &m
            .action
        {
            Action::Sequence(steps) | Action::PressSequence(steps) => steps
                .iter()
                .any(|s| matches!(s, Step::Run(_) | Step::NextPrompt(_))),
            _ => false,
        });
        if uses {
            return Err(at.err("version", "run: and next-prompt: steps need version 8"));
        }
    }
    config.vars = vars;
    config.mappings = list;
    config.profiles = profiles;
    config.lock = lock;
    config.favourites = favourites;
    // v7.9 ticket 15: prompt names, each a simple name in the prompts folder, once each.
    config.single_use = match at.int::<u64>("version")? >= 14 {
        true => at
            .list("single_use")?
            .iter()
            .map(|n| match n.as_str() {
                Some(n) if mappings::simple_name(n) => Ok(n.to_owned()),
                _ => Err(at.err("single_use", "must be prompt names")),
            })
            .collect::<Result<Vec<_>>>()?,
        false => Vec::new(),
    };
    let mut seen = std::collections::HashSet::new();
    if !config.single_use.iter().all(|n| seen.insert(n)) {
        return Err(at.err("single_use", "names a prompt twice"));
    }
    config.prompt_categories = match at.int::<u64>("version")? >= 24 {
        true => prompt_categories(at)?,
        false => Vec::new(),
    };
    config.sequences = sequences;
    config.step_sequences = step_sequences;
    Ok(())
}

fn categories_json(config: &Config) -> Value {
    (config.prompt_categories.iter())
        .map(|(name, prompts)| json!({"name": name, "prompts": prompts}))
        .collect()
}
/// v9 ticket 26: each category a name (one line, at most 40 characters, once) and its
/// prompts, each a prompt name in at most one category.
fn prompt_categories(at: &Obj) -> Result<Vec<(String, Vec<String>)>> {
    let mut seen = std::collections::HashSet::new();
    let mut list: Vec<(String, Vec<String>)> = Vec::new();
    for row in at.objects("prompt_categories")? {
        row.only(&["name", "prompts"])?;
        let name = row.str("name")?;
        if !mappings::category_name(name) {
            return Err(row.err("name", mappings::CATEGORY_NAME_RULE));
        }
        if list.iter().any(|(n, _)| n == name) {
            return Err(row.err("name", "names a category twice"));
        }
        let mut prompts = Vec::new();
        for p in row.list("prompts")? {
            match p.as_str() {
                Some(p) if mappings::simple_name(p) && seen.insert(p.to_owned()) => {
                    prompts.push(p.to_owned())
                }
                Some(p) if mappings::simple_name(p) => {
                    return Err(row.err("prompts", "a prompt is in one category at most"));
                }
                _ => return Err(row.err("prompts", "must be prompt names")),
            }
        }
        list.push((name.to_owned(), prompts));
    }
    Ok(list)
}

// ---- agents.json (ticket 197): the agents, their default folder and the default agent.

fn agents(config: &Config) -> Value {
    let agents = config
        .agents
        .iter()
        .map(|a| {
            json!({
                "name": a.name,
                "launch": a.launch,
                "window": a.window,
                "dir": a.dir,
                "octave": a.octave,
                "host": a.host.text(),
                "session": a.session,
            })
        })
        .collect::<Vec<_>>();
    json!({
        "version": AGENTS_VERSION,
        "default_agent": config.look.default_agent.name(),
        "agent_model": config.look.agent_model,
        "agent_installer": config.look.agent_installer.word(),
        "agent_dir": config.agent_dir,
        "agents": agents,
    })
}
fn apply_agents(at: &Obj, config: &mut Config) -> Result<()> {
    at.only(&[
        "version",
        "default_agent",
        "agent_model",
        "agent_installer",
        "agent_dir",
        "agents",
    ])?;
    // v7.8 ticket 47: a v1 file has no installer: Auto.
    let installer = if at.int::<u64>("version")? >= 2 {
        let word = at.str("agent_installer")?;
        at.check(
            "agent_installer",
            mappings::Installer::parse(word)
                .ok_or_else(|| "must be auto, curl, bunx, npm or pnpm".into()),
        )?
    } else {
        mappings::Installer::Auto
    };
    config.look.agent_installer = installer;
    let optional = |at: &Obj, key: &str| -> Result<Option<String>> {
        match at.get(key)? {
            Value::Null => Ok(None),
            _ => Ok(Some(at.str(key)?.to_owned())),
        }
    };
    let agent_dir = optional(at, "agent_dir")?;
    if let Some(dir) = &agent_dir {
        at.check("agent_dir", mappings::directory_syntax(dir))?;
    }
    let mut agents = Vec::new();
    for a in at.objects("agents")? {
        a.only(&[
            "name", "launch", "window", "dir", "octave", "host", "session",
        ])?;
        let mut agent = a.check(
            "name",
            mappings::Agent::new(a.str("name")?, a.str("launch")?, a.str("window")?),
        )?;
        agent.dir = optional(&a, "dir")?;
        if let Some(dir) = &agent.dir {
            a.check("dir", mappings::directory_syntax(dir))?;
        }
        agent.octave = a.int("octave")?;
        agent.host = a.check("host", mappings::Host::parse(a.str("host")?))?;
        if at.int::<u64>("version")? >= 4 {
            agent.session = optional(&a, "session")?;
        }
        agents.push(agent);
    }
    at.check("agents", mappings::validate_agents(&agents))?;
    // Lenient as in ticket 149: an agent this build doesn't know loads as the default and
    // says so; a model belongs to Ollama only.
    let (agent, model) = (at.str("default_agent")?, at.str("agent_model")?);
    let known = mappings::AgentKind::parse(agent);
    if known.is_some_and(|k| k != mappings::AgentKind::Ollama) && !model.is_empty() {
        return Err(at.err("agent_model", "only Ollama has a model; leave it \"\""));
    }
    let look = &mut config.look;
    if let Some(kind) =
        known.filter(|k| *k != mappings::AgentKind::Ollama || mappings::valid_model(model))
    {
        look.default_agent = kind;
        look.agent_model = model.into();
    } else {
        look.default_agent = mappings::AgentKind::default();
        look.agent_model = String::new();
        let unknown = format!(
            "agents.json: unknown default_agent {agent:?} with model {model:?} (using {})",
            mappings::AgentKind::default()
        );
        look.notice = Some(match look.notice.take() {
            Some(notice) => format!("{notice}; {unknown}"),
            None => unknown,
        });
    }
    config.agent_dir = agent_dir;
    config.agents = agents;
    Ok(())
}

// ---- lights.json (ticket 195): status lights switch, the MPK's tempos and patterns, light
// folders and other, the Xbox, DualSense and keyboard LED patterns, and the RGB devices.

/// The light parts of the config; the shipped defaults are one of these.
pub struct Lights {
    pub status_lights: bool,
    pub patterns: crate::status::Patterns,
    pub folders: Vec<(String, i8)>,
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
        Obj::top_of(&value, LIGHTS_VERSION)
            .and_then(|at| Lights::read(&at))
            .expect("shipped lights.json is valid (checked by a test)")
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
            apply(file, &value, &mut config).expect("shipped files are valid (a test checks)");
        }
        config
    })
}

fn lights(config: &Config) -> Value {
    use crate::status::{BUSY, KEY_LEDS, LIGHTS, RUMBLES, octave_word, rgb_word, tempo_word, word};
    let d = &config.device_lights;
    let p = &config.light_patterns;
    let by_state = |values: Vec<Value>| -> Value {
        BUSY.iter()
            .map(|s| s.to_string())
            .zip(values)
            .collect::<Map<_, _>>()
            .into()
    };
    let set = |set: &crate::status::RgbSet| {
        json!({
            "rest": rgb_word(set.rest),
            "states": by_state(set.states.iter().map(|e| rgb_word(*e).into()).collect()),
        })
    };
    let leds = KEY_LEDS
        .iter()
        .zip(d.keyboard_leds)
        .filter(|(_, on)| *on)
        .map(|(name, _)| *name)
        .collect::<Vec<_>>();
    // v7.7 ticket 199: one shared set; each device's switch and its own set or null.
    let device = |i: usize| {
        let own = d.rgb_devices[i].own.as_ref().map(set);
        let mut out = json!({"on": d.rgb_devices[i].on, "own": own});
        if i == 0 {
            out["brightness"] = by_state(d.rgb_brightness.map(|b| json!(b)).to_vec());
        }
        out
    };
    json!({
        "version": LIGHTS_VERSION,
        "status_lights": config.status_lights,
        "folders": config.light_folders.iter()
            .map(|(folder, octave)| json!({"folder": folder, "octave": octave}))
            .collect::<Vec<_>>(),
        "other": {"on": config.light_other_on, "octave": config.light_other},
        "mpk": {
            "on": d.on[0],
            "tempos": {"slow": p.slow, "fast": p.fast},
            "states": by_state(p.states.iter().map(|(t, o)| {
                json!({"tempo": tempo_word(*t), "octave": octave_word(*o)})
            }).collect()),
        },
        "xbox": {
            "on": d.on[1],
            "states": by_state(d.xbox.iter().zip(d.xbox_brightness).map(|((l, r), b)| {
                json!({"light": word(&LIGHTS, *l), "rumble": word(&RUMBLES, *r), "brightness": b})
            }).collect()),
        },
        "ps5": {
            "on": d.on[2],
            "states": by_state(d.ps5.iter().map(|(c, l, r)| {
                json!({"colour": c, "light": word(&LIGHTS, *l), "rumble": word(&RUMBLES, *r)})
            }).collect()),
        },
        "keyboard_leds": {
            "on": d.keyboard_on,
            "leds": leds,
            "states": by_state(d.keyboard.iter().map(|l| word(&LIGHTS, *l).into()).collect()),
        },
        "rgb_shared": set(&d.rgb_shared),
        "rgb_in_step": d.rgb_in_step,
        "rgb_step_period": d.rgb_step_period,
        "keyboard_rgb": device(0),
        "speakers_rgb": device(1),
        "mousepad_rgb": device(2),
        "mouse_rgb": device(3),
        "follows": crate::status::FOLLOWERS
            .iter()
            .zip(&d.follows)
            .map(|((key, _), follows)| (key.to_string(), json!(follows.as_deref().unwrap_or("all"))))
            .collect::<Map<_, _>>(),
    })
}

impl Lights {
    fn read(at: &Obj) -> Result<Self> {
        use crate::status::{BUSY, COLOURS, KEY_LEDS, LIGHTS, OCTAVES, RUMBLES, TEMPOS};
        at.only(&[
            "version",
            "status_lights",
            "folders",
            "other",
            "mpk",
            "xbox",
            "ps5",
            "keyboard_leds",
            "rgb_shared",
            "rgb_in_step",
            "rgb_step_period",
            "keyboard_rgb",
            "speakers_rgb",
            "mousepad_rgb",
            "mouse_rgb",
            "follows",
        ])?;
        let rgb = |at: &Obj, key: &str| at.check(key, crate::status::parse_rgb(at.str(key)?));
        // v7.7 ticket 199: a set: the resting effect and one effect per state.
        let set = |at: &Obj| -> Result<crate::status::RgbSet> {
            at.only(&["rest", "states"])?;
            let states = at.states("states")?;
            let mut out = [crate::status::Rgb::Off; 4];
            for (slot, state) in out.iter_mut().zip(BUSY) {
                *slot = rgb(&states, state.as_str())?;
            }
            Ok(crate::status::RgbSet {
                rest: rgb(at, "rest")?,
                states: out,
            })
        };
        let folders = at
            .objects("folders")?
            .iter()
            .map(|f| {
                f.only(&["folder", "octave"])?;
                Ok((f.str("folder")?.to_owned(), f.int("octave")?))
            })
            .collect::<Result<Vec<_>>>()?;
        at.check("folders", mappings::validate_light_folders(&folders))?;
        let other = at.obj("other")?;
        other.only(&["on", "octave"])?;
        let other_octave = other.int("octave")?;
        other.check("octave", crate::status::valid_octave(other_octave))?;

        let mpk = at.obj("mpk")?;
        mpk.only(&["on", "tempos", "states"])?;
        let tempos = mpk.obj("tempos")?;
        tempos.only(&["slow", "fast"])?;
        let mpk_states = mpk.states("states")?;
        let mut states = [(crate::status::Tempo::Off, crate::status::Octave::Off); 4];
        for (slot, state) in states.iter_mut().zip(BUSY) {
            let s = mpk_states.obj(state.as_str())?;
            s.only(&["tempo", "octave"])?;
            *slot = (s.pick("tempo", &TEMPOS)?, s.pick("octave", &OCTAVES)?);
        }
        let patterns = crate::status::Patterns {
            slow: tempos.int("slow")?,
            fast: tempos.int("fast")?,
            states,
        };
        let patterns = mpk.check("tempos", patterns.validate())?;

        let xbox = at.obj("xbox")?;
        xbox.only(&["on", "states"])?;
        let xbox_states = xbox.states("states")?;
        let ps5 = at.obj("ps5")?;
        ps5.only(&["on", "states"])?;
        let ps5_states = ps5.states("states")?;
        let keys = at.obj("keyboard_leds")?;
        keys.only(&["on", "leds", "states"])?;
        let key_states = keys.states("states")?;
        let rgb_shared = set(&at.obj("rgb_shared")?)?;
        let mut rgb_devices = [crate::status::RgbDevice {
            on: false,
            own: None,
        }; 4];
        let mut rgb_brightness = [0; 4];
        for (i, (slot, (key, ..))) in rgb_devices
            .iter_mut()
            .zip(crate::status::RGB_DEVICES)
            .enumerate()
        {
            let d = at.obj(key)?;
            d.only(if i == 0 {
                &["on", "own", "brightness"]
            } else {
                &["on", "own"]
            })?;
            if i == 0 {
                // v7.7 ticket 209: one per state; version 1 held one for all four.
                rgb_brightness = if at.int::<u64>("version")? == 1 {
                    [d.int("brightness")?; 4]
                } else {
                    let levels = d.states("brightness")?;
                    let mut out = [0; 4];
                    for (slot, state) in out.iter_mut().zip(BUSY) {
                        *slot = levels.int(state.as_str())?;
                    }
                    out
                };
            }
            let own = match d.get("own")? {
                Value::Null => None,
                _ => Some(set(&d.obj("own")?)?),
            };
            *slot = crate::status::RgbDevice {
                on: d.bool("on")?,
                own,
            };
        }

        let mut xbox_patterns = [(crate::status::Light::Off, crate::status::Rumble::Off); 4];
        let mut brightness = [0u8; 4];
        let mut ps5_patterns = [("", crate::status::Light::Off, crate::status::Rumble::Off); 4];
        let mut keyboard = [crate::status::Light::Off; 4];
        for (i, state) in BUSY.iter().enumerate() {
            let x = xbox_states.obj(state.as_str())?;
            x.only(&["light", "rumble", "brightness"])?;
            xbox_patterns[i] = (x.pick("light", &LIGHTS)?, x.pick("rumble", &RUMBLES)?);
            brightness[i] = x.int("brightness")?;
            let p = ps5_states.obj(state.as_str())?;
            p.only(&["colour", "light", "rumble"])?;
            let colours = COLOURS.map(|c| (c, c));
            ps5_patterns[i] = (
                p.pick("colour", &colours)?,
                p.pick("light", &LIGHTS)?,
                p.pick("rumble", &RUMBLES)?,
            );
            keyboard[i] = key_states.pick(state.as_str(), &crate::status::KEYBOARD_LIGHTS)?;
        }
        let mut keyboard_leds = [false; 4];
        for (i, led) in keys.list("leds")?.iter().enumerate() {
            let name = led.as_str().unwrap_or_default();
            let index = KEY_LEDS.iter().position(|k| *k == name).ok_or_else(|| {
                keys.err(
                    &format!("leds[{i}]"),
                    &format!("must be one of {}", KEY_LEDS.join(", ")),
                )
            })?;
            keyboard_leds[index] = true;
        }
        let devices = crate::status::DevicePatterns {
            on: [mpk.bool("on")?, xbox.bool("on")?, ps5.bool("on")?],
            xbox: xbox_patterns,
            ps5: ps5_patterns,
            keyboard_on: keys.bool("on")?,
            keyboard,
            keyboard_leds,
            xbox_brightness: brightness,
            rgb_shared,
            rgb_devices,
            rgb_brightness,
            // v7.7 ticket 212: versions 1 and 2 had none: on, as shipped.
            rgb_in_step: at.int::<u64>("version")? < 3 || at.bool("rgb_in_step")?,
            // v7.7 ticket 237: 1000–20000 ms; versions 1–3 had none: the shipped 4000.
            rgb_step_period: if at.int::<u64>("version")? < 4 {
                crate::status::STEP_PERIOD_MS
            } else {
                let period: u16 = at.int("rgb_step_period")?;
                if !(1000..=20000).contains(&period) {
                    return Err(at.err("rgb_step_period", "must be 1000 to 20000 (ms)"));
                }
                period
            },
            // v7.8 ticket 28: versions 1–4 had none: every agent.
            follows: if at.int::<u64>("version")? < 5 {
                Default::default()
            } else {
                let follows = at.obj("follows")?;
                let keys = crate::status::FOLLOWERS.map(|(key, _)| key);
                follows.only(&keys)?;
                let mut out: [Option<String>; 7] = Default::default();
                for (slot, key) in out.iter_mut().zip(keys) {
                    let name = follows.str(key)?;
                    *slot = (name != "all").then(|| name.to_owned());
                }
                out
            },
        };
        at.check("xbox", devices.validate())?;
        Ok(Self {
            status_lights: at.bool("status_lights")?,
            patterns,
            folders,
            other: other_octave,
            other_on: other.bool("on")?,
            devices,
        })
    }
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

    fn folder(name: &str) -> PathBuf {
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
        let saved = fs::read_to_string(dir.join("mappings.json")).unwrap();
        let newest = format!("\"version\": {MAPPINGS_VERSION}");
        fs::write(
            dir.join("mappings.json"),
            saved.replace(&newest, "\"version\": 21"),
        )
        .unwrap();
        let refused = mappings::load_config(&path).unwrap_err().to_string();
        assert!(refused.contains("needs version 22"), "{refused}");
        fs::write(dir.join("mappings.json"), &saved).unwrap();
        let preset = from_preset(&preset_text(&loaded).unwrap()).unwrap();
        assert!(preset.mappings.is_empty(), "this keyboard's keys stay here");

        // Refused, and the saved file stays: a key the user can't do without, and a pad that
        // sends a picked key (the desktop would swallow it).
        for (control, keys, why) in [
            (key(1), "Ctrl+V", "menus need Esc"),
            (key(42), "Ctrl+V", "Shift"),
            (
                Control::from_note(10, 36).unwrap(),
                "F9",
                "picked on your keyboard",
            ),
        ] {
            let mut bad = loaded.clone();
            bad.mappings
                .push(Mapping::new(control, keys, "tap").unwrap());
            let error = mappings::save_config(&path, &bad).unwrap_err().to_string();
            assert!(error.contains(why), "{error}");
        }
        // The same for every other way of sending it: a step, a saved step sequence, Hold to
        // talk and a media key. With Ctrl it arrives, so that stays allowed.
        use crate::actions::{Action, Media, Step};
        let pad = Control::from_note(10, 36).unwrap();
        let with = |action: Action| {
            let mut config = loaded.clone();
            let mut mapping = Mapping::new(pad, "Ctrl+V", "tap").unwrap();
            mapping.behavior = mappings::Behavior::Trigger;
            mapping.action = action;
            mapping.keys.clear();
            config.mappings.push(mapping);
            config
        };
        let f9 = || vec![Step::Keys(vec!["F9".into()])];
        let mut saved_steps = loaded.clone();
        saved_steps.step_sequences = vec![("jump".into(), f9())];
        let mut flow = loaded.clone();
        flow.flow_shortcut = vec!["F9".into()];
        let mut media = with(Action::Media(Media::PlayPause));
        (media.mappings).push(Mapping::new(key(164), "Ctrl+V", "tap").unwrap());
        for bad in [with(Action::Sequence(f9())), saved_steps, flow, media] {
            let error = mappings::save_config(&path, &bad).unwrap_err().to_string();
            assert!(error.contains("picked on your keyboard"), "{error}");
        }
        let ctrl = Step::Keys(vec!["Ctrl".into(), "F9".into()]);
        mappings::serialize_config(&with(Action::Sequence(vec![ctrl]))).unwrap();
        assert_eq!(
            fs::read_to_string(dir.join("mappings.json")).unwrap(),
            saved
        );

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

        let saved = fs::read_to_string(dir.join("mappings.json")).unwrap();
        let older = saved.replace(
            &format!("\"version\": {MAPPINGS_VERSION}"),
            "\"version\": 19",
        );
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
        assert_eq!(saved["version"], 5);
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
        let v4 = format!("{}\n}}\n", &text[..start]).replace("\"version\": 5", "\"version\": 4");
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
        let text = fs::read_to_string(dir.join("devices.json")).unwrap();
        let mut saved: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(saved["version"], DEVICES_VERSION);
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
        let text = fs::read_to_string(dir.join("devices.json")).unwrap();
        let mut saved: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(saved["version"], DEVICES_VERSION);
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
            m.context = mappings::GAMEPAD_CONTEXT;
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
            saved["mappings"][0]["risky"] = json!(false);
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
                saved["mappings"][0]["risky"] = json!(false);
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
        let mut v7 = saved.clone();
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
        let directions = (saved["mappings"].as_array().unwrap().iter())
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
        let mut v6 = saved.clone();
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
        a.context = mappings::xbox_context(1, 3);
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
        lb.context = mappings::GAMEPAD_CONTEXT;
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
        mapping.context = mappings::GAMEPAD_CONTEXT;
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
            mappings::serialize_config(&Config::default()).unwrap(),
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
        assert_eq!(v3["version"], 4);
        v3["version"] = 3.into();
        for agent in v3["agents"].as_array_mut().unwrap() {
            agent.as_object_mut().unwrap().remove("session");
        }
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
        fs::write(&file, serde_json::to_string_pretty(&v2).unwrap()).unwrap();
        super::forget(&file);
        assert_eq!(mappings::load_config(&path).unwrap(), config);

        let mut cx = mappings::Agent::new("cx", "codex", "cx").unwrap();
        cx.host = mappings::Host::AppServer;
        cx.dir = Some("/work".into());
        let mut with = config.clone();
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
        no_folder.agents.last_mut().unwrap().dir = None;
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
            last["dir"] = json!(bad.agents.last().unwrap().dir);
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
        let v34 = mappings::serialize_config(&changed()).unwrap();
        let v15 = OLDER;
        for (name, tsv) in [("v34", v34.as_str()), ("v15", v15)] {
            let dir = folder(&format!("move-{name}"));
            let path = dir.join("mappings.tsv");
            fs::write(&path, tsv).unwrap();
            let from_tsv = mappings::load_tsv(&path).unwrap();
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

    /// v7.9 ticket 259: a save whose rename fails after devices.json and mappings.json were
    /// already replaced puts both back byte for byte (and every other file stays as it was),
    /// names the stage and leaves no temporary file. `save`'s own check reads every file
    /// first, so a folder in agents.json's place would stop it before any rename; the shared
    /// writer every save goes through is driven with the save's own file list instead.
    #[test]
    fn a_rename_failing_after_the_first_files_keeps_every_files_last_bytes() {
        let dir = folder("mid-rename");
        let path = dir.join("mappings.tsv");
        let mut good = changed();
        good.agents = vec![mappings::Agent::new("claude", "claude", "claude").unwrap()];
        mappings::save_config(&path, &good).unwrap();
        let bytes = |dir: &Path| FILES.map(|f| (f, fs::read(dir.join(f)).ok()));
        let before = bytes(&dir);
        let mut next = good.clone();
        next.tuning.combo_ms = 80; // devices.json
        next.vars = vec![("PROJ".into(), "/tmp/project".into())]; // mappings.json
        next.agents
            .push(mappings::Agent::new("codex", "codex", "codex").unwrap()); // agents.json
        let files = FILES
            .iter()
            .map(|f| (dir.join(f), text(f, &next).unwrap()))
            .collect::<Vec<_>>();
        // agents.json is renamed last; a folder holding a file there can't be replaced.
        fs::remove_file(dir.join("agents.json")).unwrap();
        fs::create_dir_all(dir.join("agents.json/kept")).unwrap();
        let history = dir.join("history");
        let error = write_all(&files, Some(&history)).unwrap_err().to_string();
        assert!(
            error.starts_with("file I/O: cannot save")
                && error.contains("agents.json")
                && error.ends_with("saved config unchanged"),
            "{error}"
        );
        let after = bytes(&dir);
        for ((file, was), (_, now)) in before.iter().zip(&after) {
            if *file != "agents.json" {
                assert_eq!(now, was, "{file} keeps its last bytes");
            }
        }
        for file in ["devices.json", "mappings.json"] {
            assert!(
                text(file, &next).unwrap().as_bytes()
                    != before
                        .iter()
                        .find(|(f, _)| *f == file)
                        .unwrap()
                        .1
                        .as_deref()
                        .unwrap(),
                "{file} was part of the save"
            );
        }
        let left = (fs::read_dir(&dir).unwrap())
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".tmp"))
            .collect::<Vec<_>>();
        assert!(left.is_empty(), "{left:?}");
        assert!(!history.exists(), "a failed save keeps no history step");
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
        fs::write(&path, mappings::serialize_config(&changed()).unwrap()).unwrap();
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
            light_folders: vec![("/home/me/work".into(), -3)],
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
            (good.replace("\"octave\": -3", "\"octave\": 7"), "folders"),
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
            .replace("\"version\": 5", "\"version\": 1")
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
            saved.contains("\"version\": 5") && saved.contains("\"thinking\": 77"),
            "{saved}"
        );
        // v7.7 ticket 212: a version 2 file (no rgb_in_step) loads it on, and the next save
        // writes version 3 with it; a version 3 file without it is refused, naming the field.
        assert!(
            good.contains("  \"rgb_in_step\": false,\n"),
            "the test's own value"
        );
        let v2 = good
            .replace("\"version\": 5", "\"version\": 2")
            .replace("  \"rgb_in_step\": false,\n", "")
            .replace("  \"rgb_step_period\": 6000,\n", "");
        fs::write(&file, &v2).unwrap();
        super::forget(&file);
        let old = mappings::load_config(&path).unwrap();
        assert!(old.device_lights.rgb_in_step);
        mappings::save_config(&path, &old).unwrap();
        let saved = fs::read_to_string(&file).unwrap();
        assert!(
            saved.contains("\"version\": 5") && saved.contains("\"rgb_in_step\": true"),
            "{saved}"
        );
        // v7.7 ticket 237: a version 3 file (no rgb_step_period) loads 4000; a version 4
        // file with 25000, or without it, is refused naming the field.
        assert!(good.contains("  \"rgb_step_period\": 6000,\n"), "{good}");
        let v3 = good
            .replace("\"version\": 5", "\"version\": 3")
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

        let v34 = mappings::serialize_config(&lit()).unwrap();
        for (name, tsv) in [("v34", v34.as_str()), ("v15", OLDER)] {
            let dir = folder(&format!("lights-move-{name}"));
            let path = dir.join("mappings.tsv");
            fs::write(&path, tsv).unwrap();
            super::forget(&path);
            let from_tsv = mappings::load_tsv(&path).unwrap();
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
        mappings::serialize_config(&config).unwrap();
        for (file, shipped) in SHIPPED {
            let mut blank = Config::blank();
            apply(file, &serde_json::from_str(shipped).unwrap(), &mut blank).unwrap();
            assert_eq!(text(file, &config).unwrap(), shipped, "{file}");
        }
        let value: Value = serde_json::from_str(include_str!("../defaults/lights.json")).unwrap();
        let lights = Lights::read(&Obj::top_of(&value, LIGHTS_VERSION).unwrap()).unwrap();
        let config = Config::default();
        assert_eq!(config.device_lights, lights.devices);
        assert_eq!(config.light_patterns, lights.patterns);
        mappings::serialize_config(&config).unwrap();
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
                3,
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
        akai.context = 1;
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
        xbox.context = mappings::xbox_context(2, 1);
        let mut other = Mapping::new(crate::Control::note(1, 60).unwrap(), "F5", "hold").unwrap();
        other.context = mappings::DEVICE_CONTEXT;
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
        mappings::serialize_config(&config).unwrap();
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
        let saved = fs::read_to_string(dir.join("mappings.json")).unwrap();
        let current = format!("\"version\": {MAPPINGS_VERSION}");
        assert!(saved.contains(&current), "{saved}");
        let old = saved.replace(&current, "\"version\": 1");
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
        use mappings::{GAMEPAD_LAYER_2, Mapping, Profile};
        let dir = folder("dual-trigger-mappings");
        let path = dir.join("mappings.tsv");
        let rt = Control::button(7);
        let soft = Mapping::new(rt, "A", "hold").unwrap();
        let hard = Mapping::new(Control { direction: 1, ..rt }, "B", "tap").unwrap();
        let mut layer2 = hard.clone();
        layer2.context = GAMEPAD_LAYER_2;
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
        assert_eq!(json["mappings"][0]["hard"]["context"], GAMEPAD_LAYER_2);
        assert_eq!(json["mappings"][1]["keys"], "A");
        assert_eq!(json["mappings"][1]["hard"]["keys"], "B");
        let exported = mappings::export_profile(&profile).unwrap();
        assert_eq!(
            mappings::import_profile(&exported, &Config::default()).unwrap(),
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
        damaged["mappings"][1]["hard"]["id"] = json!(6);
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
        let file = dir.join("devices.json");
        let mut saved: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(saved["version"], DEVICES_VERSION);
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
        let mut legacy = devices(&Config::default());
        legacy["version"] = json!(3);
        before_v6(&mut legacy);
        legacy["tuning"]
            .as_object_mut()
            .unwrap()
            .remove("hard_point");
        for (fire, hard) in [(30, Some(90)), (95, Some(96)), (100, None)] {
            legacy["tuning"]["trigger"] = json!(fire);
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
        assert!(good_d.contains("\"Browser\""), "{good_d}");
        let cases = [
            (
                "mappings.json",
                good_m.replace("\"message\": \"note\"", "\"message\": \"drum\""),
                "mappings[0]",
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
                "devices.json",
                good_d.replace("\"Browser\",", ""),
                "xbox_programs",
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
                "midi_devices",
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

        let v34 = mappings::serialize_config(&controls()).unwrap();
        for (name, tsv) in [("v34", v34.as_str()), ("v15", OLDER)] {
            let dir = folder(&format!("controls-move-{name}"));
            let path = dir.join("mappings.tsv");
            fs::write(&path, tsv).unwrap();
            let from_tsv = mappings::load_tsv(&path).unwrap();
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
        orca.dir = Some("${PROJ}/api".into());
        orca.octave = 3;
        orca.session = Some("bd42e81a-e5ef".into());
        let mut herdr = mappings::Agent::new("helper", "codex", "helper").unwrap();
        herdr.host = mappings::Host::Herdr;
        herdr.octave = -2;
        config.agents.extend([orca, herdr]);
        config.agent_dir = Some("/home/me".into());
        config.look.default_agent = mappings::AgentKind::Ollama;
        config.look.agent_model = "qwen2.5-coder:7b".into();
        mappings::serialize_config(&config).unwrap();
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
        all.light_folders = lights.light_folders;
        all.light_other = lights.light_other;
        all.light_other_on = lights.light_other_on;
        all.light_patterns = lights.light_patterns;
        all.device_lights = lights.device_lights;
        // The TSV holds one keyboard brightness for every state (ticket 209).
        all.device_lights.rgb_brightness = [200; 4];
        // It has no Keep effects in step: on, as shipped (ticket 212).
        all.device_lights.rgb_in_step = true;
        all.device_lights.rgb_step_period = 4000; // nor an in-step period (ticket 237)
        // The TSV holds one mouse stick: every Xbox program gets it (v7.9 ticket 10).
        all.xbox_mouse = [all.xbox_mouse[0]; mappings::XBOX_PROGRAMS as usize];
        all.look.theme = settings.look.theme;
        all.look.agent_cards = true;
        all.start_flow = false;
        all.env = settings.env;
        let tsv = mappings::serialize_config(&all).unwrap();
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
                assert_eq!(contexts, [0, 1, 7, 223, 237, 239, 240].into());
                assert_eq!((loaded.mappings.len(), loaded.profiles.len()), (15, 2));
                assert_eq!(loaded.midi_devices, ["Launchkey"]);
            }
            if set.iter().any(|(_, f)| f == "mappings-v17-full.json") {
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
                        .filter_map(|&c| mappings::xbox_program(c))
                        .any(|(program, layer)| program > 1 && layer >= 3),
                    "a layer 3–8 mapping in program 2"
                );
                assert!(
                    contexts.contains(&mappings::ANSWER_CONTEXT),
                    "the answer layer"
                );
                assert!(
                    contexts.contains(&mappings::DEVICE_CONTEXT),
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
    }
}

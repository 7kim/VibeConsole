//! Wispr Flow on Linux: its launchers, its processes (read from `/proc`, never guessed from
//! names), and whether its helper has VibeConsole's keyboard.
use crate::flow::{
    Approved, CANCELLED, DEFERRED, QUIT_LIMIT, Shortcuts, Step, WAIT_LIMIT, guard_quit, normalized,
    repair, shortcut_line,
};
use crate::{
    Result,
    actions::{catalog, data_roots, dispatch_bytes, launch, my_processes, strings},
};
use std::{
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const PROC: &str = "/proc";
/// Flow's launchers, preferred first: the official AppImage's, then the old unofficial RPM's.
const ENTRIES: [&str; 2] = ["ai.wispr.Flow.desktop", "wispr-flow.desktop"];
const STALE: &str =
    "stale Flow helper is running without the app; log out and in (or end it), then retry";
const MISSING: &str = "not installed (no visible ai.wispr.Flow.desktop or wispr-flow.desktop)";
/// Flow's visible launchers, in [`ENTRIES`]' order.
type Launchers = [Option<String>; 2];
fn entries(apps: &[(String, String)]) -> Launchers {
    ENTRIES.map(|id| {
        apps.iter()
            .find(|(_, path)| Path::new(path).file_name().is_some_and(|n| n == id))
            .map(|(_, path)| path.clone())
    })
}
fn launchers() -> Result<Launchers> {
    Ok(entries(&catalog()?))
}
/// The launcher VibeConsole opens when no Flow runs.
fn launcher() -> Result<Option<String>> {
    Ok(launchers()?.into_iter().flatten().next())
}
/// wispr-flow ticket 06: the launcher to open: one that runs the running Flow itself (`quits`,
/// its [`quitter`]), never another installation's; with none running, the preferred one there.
/// `None`: Flow isn't installed.
fn chosen(launchers: Launchers, quits: Option<&Path>) -> Result<Option<String>> {
    let mut found = launchers.into_iter().flatten().peekable();
    let Some(quits) = quits.filter(|_| found.peek().is_some()) else {
        return Ok(found.next());
    };
    let own = found.find(|path| opens(path).iter().any(|p| same_file(p, quits)));
    own.map(Some).ok_or_else(|| {
        format!("no visible launcher opens the running Wispr Flow ({}), so a repair could switch it for another; quit it and open the one you want", quits.display()).into()
    })
}
/// v7.9 ticket 33: whether Wispr Flow's app is running now (read from /proc; never started).
pub fn running() -> Result<bool> {
    Ok(!processes(Path::new(PROC))?.main.is_empty())
}
/// Whether a running Flow can stay as it is for VibeConsole's new keyboard: `None` when it
/// can't, or doesn't run; `Some(false)` while it is still starting. Only the official AppImage
/// can: it takes keys through the desktop's shortcut portal, where the old RPM's helper must
/// open each new keyboard, which it does at its start.
pub fn ready_as_is() -> Result<Option<bool>> {
    Ok(portal_helper(&processes(Path::new(PROC))?))
}
/// The official AppImage Flow in one read: `None` when its app doesn't run, else whether its
/// helper (which receives the shortcut) runs too.
fn portal_helper(p: &Procs) -> Option<bool> {
    (p.portal && !p.main.is_empty()).then_some(!p.helper.is_empty())
}
/// v9 ticket 05: what doctor and 8 System › Dictation health say of Wispr Flow, given the
/// push-to-talk shortcut saved in VibeConsole: the launcher it starts and whether Flow runs,
/// Flow's version, and whether the desktop gives Flow the shortcut and nothing else has it.
/// Read only: nothing is launched, quit, repaired or rebound.
pub fn health(saved: &[String], run: Run) -> Vec<String> {
    health_in(
        Path::new(PROC),
        launchers(),
        crate::mappings::config_base(),
        ["XDG_SESSION_TYPE", "XDG_CURRENT_DESKTOP"]
            .map(|name| std::env::var(name).unwrap_or_default())
            .each_ref()
            .map(String::as_str),
        saved,
        &launcher_ids(),
        run,
    )
}

/// The clash section of Dictation health, on its own for 8 System's background refresh.
pub fn shortcut_clash_lines(desktop: &str, saved: &[String], run: Run) -> Vec<String> {
    let list = crate::mappings::config_base()
        .map(|dir| dir.join(APPROVED))
        .map_err(|error| error.to_string());
    clash_lines(
        desktop,
        list,
        saved,
        &launcher_ids(),
        &extension_roots(),
        run,
    )
}

fn launcher_ids() -> Vec<String> {
    // GNOME keeps removed apps' shortcuts. Only a visible launcher confirms the app.
    catalog()
        .unwrap_or_default()
        .iter()
        .filter_map(|(_, path)| Some(Path::new(path).file_stem()?.to_str()?.to_owned()))
        .collect()
}
/// v9 ticket 05: whether a [`health`] line means dictation can't work as it is: a problem, or
/// a Flow that isn't installed, isn't running, or runs without what takes its shortcut.
pub fn blocks(line: &str) -> bool {
    line.starts_with("Problem · ")
        || (line.strip_prefix("Wispr Flow: "))
            .is_some_and(|state| !state.ends_with(READY_AS_IS) && !state.ends_with(UNVERIFIED))
}
/// Said of a running RPM Flow: its helper reads the keyboard, which can't be seen working.
const UNVERIFIED: &str = "keyboard capture unverified; test your Flow shortcut in an editor";
/// `[session, desktop]`: as `XDG_SESSION_TYPE` and `XDG_CURRENT_DESKTOP` give them.
fn health_in(
    proc: &Path,
    launchers: Result<Launchers>,
    config: Result<PathBuf>,
    [session, desktop]: [&str; 2],
    saved: &[String],
    apps: &[String],
    run: Run,
) -> Vec<String> {
    let launchers = launchers.map_err(|e| e.to_string());
    let again = || -> Result<Launchers> { Ok(launchers.clone()?) };
    let config = config.map_err(|e| e.to_string());
    let mut lines = vec![doctor_in(proc, again())];
    lines.push(match config.clone().and_then(|c| version(&c)) {
        Ok(version) => format!("Wispr Flow version: {version} (last launched, as Flow records it)"),
        Err(why) => format!("Wispr Flow version: unavailable ({why})"),
    });
    if saved.is_empty() {
        lines.push("Problem · Flow shortcut: none recorded, so Hold to talk is refused; record Flow's push-to-talk shortcut in 8 System › Hold to talk › Push-to-talk shortcut".into());
        return lines;
    }
    let list = config.map(|c| c.join(APPROVED));
    let official =
        processes(proc).and_then(|p| package(&p, || Ok(again()?.into_iter().flatten().next())));
    let shortcuts = shortcuts_in(official, session, run, |run| {
        approved(desktop, &list.clone()?, run)
    });
    lines.extend(shortcut_line(&shortcuts, saved));
    lines.extend(clash_lines(
        desktop,
        list,
        saved,
        apps,
        &extension_roots(),
        run,
    ));
    lines
}
/// Where Flow notes the version it last launched as: information, never a problem by itself.
const VERSION: &str = "Wispr Flow/db-health.json";
fn version(config: &Path) -> std::result::Result<String, String> {
    let text = fs::read_to_string(config.join(VERSION))
        .map_err(|e| format!("file I/O: Flow's db-health.json: {e}"))?;
    let found: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| format!("validation: Flow's db-health.json: {e}"))?;
    let version = found["lastLaunchedVersion"].as_str().unwrap_or_default();
    match (1..=32).contains(&version.len())
        && version.bytes().all(|b| b.is_ascii_digit() || b == b'.')
    {
        true => Ok(version.to_owned()),
        false => {
            Err("validation: Flow's db-health.json holds no version VibeConsole can read".into())
        }
    }
}
fn doctor_in(proc: &Path, launchers: Result<Launchers>) -> String {
    let procs = processes(proc);
    // A Flow that can't be told from others is named by the repair's own refusal.
    let quits = (procs.as_ref().ok())
        .and_then(|p| p.main.first())
        .and_then(|main| quitter(main).ok());
    let launcher = launchers
        .map(|found| chosen(found, quits.as_deref()).unwrap_or_else(|e| Some(e.to_string())));
    summary(launcher, procs)
}
fn summary(launcher: Result<Option<String>>, procs: Result<Procs>) -> String {
    let path = match launcher {
        Ok(Some(path)) => path,
        Ok(None) => return format!("Wispr Flow: {MISSING}"),
        Err(e) => {
            return format!(
                "Wispr Flow: launcher probe failed: {e}; check the installed desktop launcher and retry"
            );
        }
    };
    let state = match procs {
        Ok(p) if p.main.is_empty() && !p.helper.is_empty() => STALE.into(),
        Ok(p) if p.main.is_empty() => "not running; select Start or repair Wispr Flow".to_owned(),
        Ok(p) if portal_helper(&p) == Some(true) => format!("running; {READY_AS_IS}"),
        Ok(p) if p.portal => "running; waiting for the portal helper; if it stays absent, select Start or repair Wispr Flow".into(),
        Ok(p) if p.helper.is_empty() => "running; keyboard helper absent; select Start or repair Wispr Flow".into(),
        Ok(_) => format!("running; {UNVERIFIED}"),
        Err(e) => format!("process probe failed: {e}; check the running Flow apps and retry"),
    };
    format!("Wispr Flow: {path} · {state}")
}
/// Asks the desktop for its GlobalShortcuts portal, which it has only where it can bind them.
const SHORTCUT_PORTAL: [&str; 12] = [
    "gdbus",
    "call",
    "--session",
    "--timeout",
    "2",
    "--dest",
    "org.freedesktop.portal.Desktop",
    "--object-path",
    "/org/freedesktop/portal/desktop",
    "--method",
    "org.freedesktop.DBus.Properties.Get",
    "org.freedesktop.portal.GlobalShortcuts",
];
/// What runs a program and gives its output.
type Run<'a> = &'a mut dyn FnMut(&[&str]) -> Result<String>;
/// wispr-flow ticket 03: what Flow can bind in this session. Read only: no shortcut is asked
/// for or changed.
pub fn shortcuts(run: Run) -> Shortcuts {
    shortcuts_in(
        processes(Path::new(PROC)).and_then(|p| package(&p, launcher)),
        &std::env::var("XDG_SESSION_TYPE").unwrap_or_default(),
        run,
        |run| {
            let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
            let config = crate::mappings::config_base().map_err(|e| e.to_string())?;
            approved(&desktop, &config.join(APPROVED), run)
        },
    )
}
/// The shortcuts Flow's helper has the desktop's approval for, in the configuration folder:
/// `{"always":["ptt:20", …], …}` (seen with Flow 1.6.1898), each an action and the key codes
/// set in Flow. GNOME keeps the keys the user approved under the same name.
const APPROVED: &str = "Wispr Flow/linux-helper-approved-shortcuts";
const GNOME_APPROVED: &str = "org.gnome.settings-daemon.global-shortcuts.application:/org/gnome/settings-daemon/global-shortcuts/ai.wispr.Flow/";
/// wispr-flow ticket 08: what the desktop approved for Flow's push-to-talk, or why that isn't
/// known. `list`: the [`APPROVED`] file, which tells Flow's current entries from stale ones
/// GNOME still keeps. Read only.
fn approved(desktop: &str, list: &Path, run: Run) -> std::result::Result<Approved, String> {
    if !desktop.split(':').any(|d| d == "GNOME") {
        return Err("only GNOME's approved shortcuts can be read".into());
    }
    let list = listed(list)?;
    let current = (list["always"].as_array().into_iter().flatten())
        .filter_map(|id| id.as_str())
        .filter(|id| id.starts_with("ptt:") && !id.contains('\''))
        .collect::<Vec<_>>();
    if current.is_empty() {
        return Err("Flow lists no approved push-to-talk shortcut".into());
    }
    let mut get = |schema, key| {
        // A hung one is stopped, so the answer (and the menu that waits for it) always comes.
        run(&["timeout", "-k", "1", "2", "gsettings", "get", schema, key])
            .map_err(|e| format!("process: GNOME's settings: {}", crate::unstaged(&e)))
    };
    const INPUT: &str = "org.gnome.desktop.input-sources";
    let kept = get(GNOME_APPROVED, "shortcuts")?;
    let sources = get(INPUT, "sources")?;
    let options = get(INPUT, "xkb-options")?;
    let mut approved = Approved {
        bindings: Vec::new(),
        unread: Vec::new(),
        us_layout: sources.trim() == "[('xkb', 'us')]",
        remapped: options.contains('\''),
    };
    for id in current {
        // `('ptt:20', {'shortcuts': <['<Control>space']>, 'description': <'…'>}), …`
        let bindings = (kept.split_once(&format!("('{id}', {{")))
            .and_then(|(_, entry)| entry.split("})").next())
            .and_then(|entry| entry.split_once("'shortcuts': <[")?.1.split_once("]>"))
            .map_or("", |(bindings, _)| bindings);
        for binding in bindings.split('\'').skip(1).step_by(2) {
            match crate::mappings::gnome_shortcut(&format!("'{binding}'"))
                .and_then(|keys| crate::mappings::parse_shortcut(&keys).ok())
            {
                Some(keys) => approved.bindings.push(keys),
                None => approved.unread.push(binding.to_owned()),
            }
        }
    }
    match approved.bindings.is_empty() && approved.unread.is_empty() {
        true => Err("GNOME keeps no approved keys for Flow's push-to-talk".into()),
        false => Ok(approved),
    }
}
/// The [`APPROVED`] file: Flow's current shortcut entries by group.
fn listed(list: &Path) -> std::result::Result<serde_json::Value, String> {
    let text = fs::read_to_string(list)
        .map_err(|e| format!("file I/O: Flow's list of approved shortcuts: {e}"))?;
    serde_json::from_str(&text)
        .map_err(|e| format!("validation: Flow's list of approved shortcuts: {e}"))
}
/// GNOME keeps each app's approved shortcuts at this path, then its ID.
const GNOME_APPS: &str = "org.gnome.settings-daemon.global-shortcuts.application:/org/gnome/settings-daemon/global-shortcuts/";
const MEDIA_KEYS: &str = "org.gnome.settings-daemon.plugins.media-keys";
/// A custom shortcut's settings, then its path.
const CUSTOM: &str = "org.gnome.settings-daemon.plugins.media-keys.custom-keybinding:";
/// GNOME's own keyboard shortcuts (Settings › Keyboard › Shortcuts).
const KEYBINDINGS: [&str; 5] = [
    "org.gnome.desktop.wm.keybindings",
    "org.gnome.shell.keybindings",
    "org.gnome.mutter.keybindings",
    "org.gnome.mutter.wayland.keybindings",
    MEDIA_KEYS,
];
/// The set strings of a GVariant list: `['<Control>space', '']` (an empty one is unset).
fn quoted(list: &str) -> impl Iterator<Item = &str> {
    list.split('\'')
        .skip(1)
        .step_by(2)
        .filter(|s| !s.is_empty())
}
/// One app's entries as GNOME keeps them: (ID, its bindings list, what it does).
/// `[('ptt:20', {'shortcuts': <['<Control>space']>, 'description': <'…'>}), …]`.
fn app_entries(kept: &str) -> Vec<(&str, &str, &str)> {
    (kept.split("('").skip(1))
        .filter_map(|entry| {
            let (id, rest) = entry.split_once("', {")?;
            let rest = rest.split("})").next()?;
            let after = |key: &str, end| Some(rest.split_once(key)?.1.split_once(end)?.0);
            let bindings = after("'shortcuts': <[", "]>").unwrap_or_default();
            Some((id, bindings, after("'description': <'", "'>").unwrap_or(id)))
        })
        .collect()
}
/// A name GNOME's settings path may end in: no quote, slash or space.
fn plain(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-+:".contains(&b))
}

fn extension_roots() -> Vec<PathBuf> {
    data_roots()
        .iter()
        .map(|p| p.join("gnome-shell/extensions"))
        .collect()
}

/// Read a printed string array. Keep escapes in the value so validation rejects them.
fn string_array(reply: &str) -> Option<Vec<&str>> {
    let reply = reply.trim();
    let mut rest = reply
        .strip_prefix("@as ")
        .unwrap_or(reply)
        .strip_prefix('[')?
        .strip_suffix(']')?
        .trim();
    let mut entries = Vec::new();
    while !rest.is_empty() {
        let quote = match rest.as_bytes()[0] {
            quote @ (b'\'' | b'"') => quote,
            _ => return None,
        };
        let mut escaped = false;
        let end = rest.as_bytes()[1..].iter().position(|&byte| {
            let closes = byte == quote && !escaped;
            escaped = byte == b'\\' && !escaped;
            closes
        })? + 1;
        entries.push(&rest[1..end]);
        rest = rest[end + 1..].trim_start();
        if !rest.is_empty() {
            rest = rest.strip_prefix(',')?.trim_start();
        }
    }
    Some(entries)
}

fn extension_settings(roots: &[PathBuf], uuid: &str) -> Result<(String, PathBuf, Vec<String>)> {
    if matches!(uuid, "." | "..") || !uuid.split('@').all(plain) {
        return Err("validation: invalid extension ID".into());
    }
    let dir = roots
        .iter()
        .map(|root| root.join(uuid))
        .find_map(|dir| match fs::symlink_metadata(&dir) {
            Ok(meta) if meta.is_dir() => Some(Ok(dir)),
            Ok(_) => Some(Err("validation: extension folder is not a directory".into())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => Some(Err(crate::stage::staged_at(
                crate::Stage::FileIo,
                "extension folder",
            )(error))),
        })
        .ok_or("discovery: extension folder not found")??;
    let read_file = |path: &Path| -> Result<()> {
        if !fs::symlink_metadata(path)
            .map_err(crate::stage::staged_at(
                crate::Stage::FileIo,
                "extension schema or metadata",
            ))?
            .is_file()
        {
            return Err("validation: extension schema or metadata is not a regular file".into());
        }
        Ok(())
    };
    let metadata = dir.join("metadata.json");
    read_file(&metadata)?;
    let metadata: serde_json::Value = serde_json::from_str(&fs::read_to_string(metadata).map_err(
        crate::stage::staged_at(crate::Stage::FileIo, "extension metadata"),
    )?)
    .map_err(crate::stage::staged_at(
        crate::Stage::Validation,
        "extension metadata",
    ))?;
    let name = metadata["name"]
        .as_str()
        .filter(|name| !name.trim().is_empty() && !name.chars().any(char::is_control))
        .unwrap_or(uuid)
        .to_owned();
    let schemas = dir.join("schemas");
    if !fs::symlink_metadata(&schemas)
        .map_err(crate::stage::staged_at(
            crate::Stage::FileIo,
            "schema directory",
        ))?
        .is_dir()
    {
        return Err("validation: extension schema directory is not a directory".into());
    }
    read_file(&schemas.join("gschemas.compiled"))?;
    let mut ids = Vec::new();
    if let Some(schema) = metadata.get("settings-schema") {
        ids.push(
            schema
                .as_str()
                .ok_or("validation: extension schema ID is not a string")?
                .to_owned(),
        );
    }
    // An extension can ship a separate keybindings schema beside its primary schema.
    for entry in fs::read_dir(&schemas).map_err(crate::stage::staged_at(
        crate::Stage::FileIo,
        "schema directory",
    ))? {
        let entry = entry.map_err(crate::stage::staged_at(
            crate::Stage::FileIo,
            "schema directory",
        ))?;
        let name = entry.file_name();
        if let Some(id) = name
            .to_str()
            .and_then(|name| name.strip_suffix(".gschema.xml"))
        {
            ids.push(id.to_owned());
        }
    }
    if ids.is_empty()
        || ids.iter().any(|id| {
            !plain(id)
                || id.starts_with('-')
                || id.contains(':')
                || id.split('.').any(str::is_empty)
        })
    {
        return Err("validation: no readable extension schema ID".into());
    }
    ids.sort_unstable();
    ids.dedup();
    Ok((name, schemas, ids))
}

fn extension_clashes(
    roots: &[PathBuf],
    get: &mut impl FnMut(&[&str]) -> std::result::Result<String, String>,
    same: impl Fn(&str) -> bool,
    found: &mut Vec<String>,
    unseen: &mut Vec<String>,
) -> std::result::Result<(), String> {
    let enabled = get(&["get", "org.gnome.shell", "enabled-extensions"])?;
    let ids = string_array(&enabled).ok_or_else(|| {
        format!("validation: GNOME enabled extensions: unexpected list {enabled:?}")
    })?;
    if ids.is_empty() {
        return Ok(());
    }
    match get(&["get", "org.gnome.shell", "disable-user-extensions"])?.trim() {
        "true" => return Ok(()),
        "false" => {}
        _ => return Err("validation: GNOME disable-user-extensions is not a boolean".into()),
    }
    let disabled = get(&["get", "org.gnome.shell", "disabled-extensions"])?;
    let disabled =
        string_array(&disabled).ok_or("validation: GNOME disabled extensions: unexpected list")?;
    for uuid in ids.into_iter().filter(|id| !disabled.contains(id)) {
        let (name, schemas, ids) = match extension_settings(roots, uuid) {
            Ok(settings) => settings,
            Err(error) => {
                unseen.push(format!("GNOME extension {uuid:?}: {error}"));
                continue;
            }
        };
        let Some(directory) = schemas.to_str() else {
            unseen.push(format!(
                "GNOME extension {uuid:?}: validation: schema directory is not UTF-8"
            ));
            continue;
        };
        for schema in ids {
            match get(&["--schemadir", directory, "list-recursively", &schema]) {
                Ok(text) => {
                    for line in text.lines() {
                        let Some((key, value)) = line
                            .strip_prefix(&schema)
                            .and_then(|line| line.strip_prefix(' '))
                            .and_then(|line| line.split_once(' '))
                        else {
                            continue;
                        };
                        if string_array(value).is_some_and(|values| values.into_iter().any(&same)) {
                            found.push(format!("{key} ({name})"));
                        }
                    }
                }
                Err(error) => {
                    unseen.push(format!("GNOME extension {uuid:?} schema {schema}: {error}"))
                }
            }
        }
    }
    Ok(())
}
/// v9 ticket 05 (wispr-flow 17): what else holds `keys` in GNOME: its own shortcuts, custom
/// ones, and every app's approved ones, Flow's other actions too. Flow's push-to-talk is the
/// intended binding; an entry Flow no longer lists (`list`) or an empty binding is inactive.
/// What can't be read is said, never counted as a clash; so is another app's binding when it
/// has no visible launcher (`apps`, desktop IDs), as GNOME keeps removed apps' shortcuts.
/// IBus's switch keys and enabled extensions' GSettings bindings also count. Read only.
fn clash_lines(
    desktop: &str,
    list: std::result::Result<PathBuf, String>,
    keys: &[String],
    apps: &[String],
    extensions: &[PathBuf],
    run: Run,
) -> Vec<String> {
    if !desktop.split(':').any(|d| d == "GNOME") {
        return vec!["Shortcut clashes: unavailable (only GNOME's shortcuts can be read)".into()];
    }
    let saved = normalized(keys);
    let same = |binding: &str| {
        crate::mappings::gnome_shortcut(&format!("'{binding}'"))
            .and_then(|k| crate::mappings::parse_shortcut(&k).ok())
            .is_some_and(|k| normalized(&k) == saved)
    };
    let mut get = |args: &[&str]| {
        // --schemadir otherwise falls back to system schemas with the same ID.
        let command: &[&str] = if args.first() == Some(&"--schemadir") {
            &[
                "env",
                "-u",
                "GSETTINGS_SCHEMA_DIR",
                "XDG_DATA_HOME=/dev/null",
                "XDG_DATA_DIRS=/dev/null",
                "gsettings",
            ]
        } else {
            &["gsettings"]
        };
        let all = [&["timeout", "-k", "1", "2"][..], command, args].concat();
        run(&all).map_err(|e| format!("process: GNOME's settings: {}", crate::unstaged(&e)))
    };
    let (mut found, mut unseen, mut customs) = (Vec::new(), Vec::new(), Vec::<String>::new());
    let mut maybe = Vec::new();
    match get(&["get", "org.freedesktop.ibus.general.hotkey", "triggers"]) {
        Ok(text) => match string_array(&text) {
            Some(keys) if keys.iter().copied().any(same) => {
                found.push("input-method switch (IBus)".into())
            }
            Some(_) => {}
            None => unseen.push("validation: IBus switch shortcuts: unexpected list".into()),
        },
        Err(error) => unseen.push(format!("IBus switch shortcuts: {error}")),
    }
    if let Err(error) = extension_clashes(extensions, &mut get, same, &mut found, &mut unseen) {
        unseen.push(format!("GNOME extensions: {error}"));
    }
    for schema in KEYBINDINGS {
        let text = match get(&["list-recursively", schema]) {
            Ok(text) => text,
            Err(e) => {
                unseen.push(e);
                continue;
            }
        };
        // `<schema> <key> ['<Alt>space']`
        for line in text.lines() {
            let mut words = line.splitn(3, ' ').skip(1);
            let (Some(key), Some(value)) = (words.next(), words.next()) else {
                continue;
            };
            if schema == MEDIA_KEYS && key == "custom-keybindings" {
                customs.extend(quoted(value).map(str::to_owned));
            } else if quoted(value).any(same) {
                found.push(format!("{key} (GNOME's keyboard shortcuts)"));
            }
        }
    }
    for path in &customs {
        if !path.split('/').all(|n| n.is_empty() || plain(n)) {
            unseen.push(format!(
                "a custom shortcut at {path:?}, a path VibeConsole doesn't read"
            ));
            continue;
        }
        let custom = format!("{CUSTOM}{path}");
        match get(&["get", &custom, "binding"]) {
            Ok(binding) if quoted(&binding).any(same) => {
                let name = get(&["get", &custom, "name"]).unwrap_or_default();
                let name = quoted(&name).next().unwrap_or(path).to_owned();
                found.push(format!("{name} (a custom shortcut)"));
            }
            Ok(_) => {}
            Err(e) => unseen.push(e),
        }
    }
    let flow = list.and_then(|list| listed(&list));
    let kept_apps = get(&[
        "get",
        "org.gnome.settings-daemon.global-shortcuts",
        "applications",
    ]);
    let kept_apps = kept_apps.unwrap_or_else(|e| {
        unseen.push(e);
        String::new()
    });
    for app in quoted(&kept_apps) {
        if !plain(app) {
            unseen.push(format!(
                "the shortcuts of {app:?}, an app ID VibeConsole doesn't read"
            ));
            continue;
        }
        let kept = match get(&["get", &format!("{GNOME_APPS}{app}/"), "shortcuts"]) {
            Ok(kept) => kept,
            Err(e) => {
                unseen.push(e);
                continue;
            }
        };
        for (id, bindings, what) in app_entries(&kept) {
            if !quoted(bindings).any(same) {
                continue;
            }
            if app != "ai.wispr.Flow" {
                match apps.iter().any(|a| a == app) {
                    true => found.push(format!("{what} ({app})")),
                    false => maybe.push(format!("{what} ({app})")),
                }
                continue;
            }
            match &flow {
                _ if id.starts_with("ptt:") => {} // the push-to-talk itself
                Ok(list) => {
                    let groups = list.as_object().into_iter().flat_map(|g| g.values());
                    let ids = groups.flat_map(|g| g.as_array().into_iter().flatten());
                    if ids.filter_map(|i| i.as_str()).any(|i| i == id) {
                        found.push(format!("{what} (Wispr Flow)"));
                    }
                }
                Err(e) => unseen.push(format!(
                    "whether Wispr Flow's other shortcuts are current: {e}"
                )),
            }
        }
    }
    let shown = keys.join("+");
    let mut lines: Vec<String> = (found.iter())
        .map(|who| format!("Problem · Shortcut clash: {shown} is also {who}; change one of them in GNOME Settings › Keyboard › Shortcuts or in that app (VibeConsole changes neither)"))
        .collect();
    lines.extend(maybe.iter().map(|who| format!("Shortcut clash, if that app is still installed: {shown} is also {who}; no launcher for it is visible, so GNOME may only be keeping its old shortcut")));
    let why = unseen.join("; ");
    match (found.is_empty(), unseen.is_empty()) {
        (true, true) => lines.push(format!(
            "Shortcut clashes: none for {shown} in GNOME's keyboard shortcuts, custom shortcuts, apps' approved shortcuts, IBus switch keys and enabled extensions' GSettings keybindings"
        )),
        (true, false) => lines.push(format!(
            "Shortcut clashes: none seen for {shown}, but not all could be read ({why})"
        )),
        (false, false) => lines.push(format!("Shortcut clashes: not all could be read ({why})")),
        (false, true) => {}
    }
    lines
}
/// Whether the Flow in use is the official AppImage: the one that runs, else the launcher's.
fn package(
    procs: &Procs,
    launcher: impl FnOnce() -> Result<Option<String>>,
) -> Result<Option<bool>> {
    if !procs.main.is_empty() {
        return Ok(Some(procs.portal));
    }
    Ok(launcher()?.map(|path| path.ends_with(ENTRIES[0])))
}
fn shortcuts_in(
    official: Result<Option<bool>>,
    session: &str,
    run: Run,
    approved: impl FnOnce(Run) -> std::result::Result<Approved, String>,
) -> Shortcuts {
    let why = match (official, session) {
        (Err(e), _) => format!("which Wispr Flow is used: {e}"),
        (Ok(None), _) => "Wispr Flow is not installed".into(),
        // The RPM's helper reads the keyboard itself; on X11 Flow grabs the keys.
        (Ok(Some(false)), _) | (_, "x11") => return Shortcuts::Any,
        (_, "wayland") => match run(&[&SHORTCUT_PORTAL[..], &["version"]].concat()) {
            Ok(reply) if reply.contains("uint32 ") => return Shortcuts::Portal(approved(run)),
            Ok(_) => "unexpected reply from the desktop's shortcut portal".into(),
            Err(e) => format!(
                "process: the desktop's shortcut portal: {}",
                crate::unstaged(&e)
            ),
        },
        _ => "the session type (Wayland or X11) isn't known".into(),
    };
    Shortcuts::Unknown(why)
}
pub fn installed() -> Result<bool> {
    Ok(launcher()?.is_some())
}

/// v9 ticket 95: whether the desktop opens the Flow VibeConsole would launch by itself at
/// login. Entries are only read, never run or changed; what can't be read counts as none.
/// ponytail: `OnlyShowIn`, `NotShowIn` and `TryExec` aren't read; one they keep from starting
/// costs one 5 s wait.
pub fn opens_at_login() -> bool {
    opens_at_login_in(launcher().ok().flatten(), &autostart_dirs())
}
/// `dirs`: the login entry folders, first wins: an entry hides a later folder's of its name.
fn opens_at_login_in(launcher: Option<String>, dirs: &[PathBuf]) -> bool {
    let mut flows = launcher.map_or_else(Vec::new, |path| opens(&path));
    flows.retain(is_flow);
    let mut seen = std::collections::HashSet::new();
    (dirs.iter())
        .filter_map(|dir| fs::read_dir(dir).ok())
        .flatten()
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|e| e == "desktop"))
        .filter(|entry| entry.path().is_file()) // reading a pipe would hang
        .filter(|entry| seen.insert(entry.file_name()))
        .filter_map(|entry| fs::read_to_string(entry.path()).ok())
        .any(|text| {
            let fields = crate::actions::entry_fields(&text);
            fields.get("Hidden") != Some(&"true")
                && fields.get("X-GNOME-Autostart-enabled") != Some(&"false")
                && (programs(&text).iter()).any(|p| flows.iter().any(|flow| same_file(p, flow)))
        })
}
/// The desktop's login entry folders, the user's first.
fn autostart_dirs() -> Vec<PathBuf> {
    let system = std::env::var_os("XDG_CONFIG_DIRS")
        .filter(|dirs| !dirs.is_empty())
        .unwrap_or_else(|| "/etc/xdg".into());
    (crate::mappings::config_base().into_iter())
        .chain(std::env::split_paths(&system))
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("autostart"))
        .collect()
}

// The old unofficial RPM: fixed paths; its helper reads keyboard devices.
const RPM_APP: &str = "/usr/lib/wispr-flow/wispr-flow";
const RPM_COMMAND: &str = "/usr/bin/wispr-flow";
const RPM_HELPER: &str = "/usr/lib/wispr-flow/resources/Release/wispr-flow-linux-helper";
/// The official AppImage's helper opens no keyboard device (seen in /proc, Flow 1.6.1898): it
/// binds Flow's shortcuts through the desktop's GlobalShortcuts portal (X11: a key grab).
pub const READY_AS_IS: &str =
    "portal helper ready; dictation remains unverified; test your Flow shortcut in an editor";
const PORTAL: &str = "it takes keys through the desktop's shortcut portal, not from keyboard devices, so whether it hears VibeConsole's keyboard can't be checked";
/// What a process is to Wispr Flow, from its executable.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Exe {
    RpmApp,
    RpmHelper,
    AppImageApp,
    AppImageHelper,
}
/// The start of the folder name an AppImage runs from without FUSE (extract-and-run).
const EXTRACTED: &[u8] = b"appimage_extracted_";
/// The AppImage runs from a mount folder named `.mount_<6 letters><random>` that changes at
/// each launch, or from an [`EXTRACTED`] one, so only its layout is matched, never a fixed path.
/// Copies share the extracted folder and the first to exit deletes it: Linux then adds
/// ` (deleted)` to the path of a Flow still running from it.
fn exe_kind(exe: &Path) -> Option<Exe> {
    let deleted = (exe.to_str()).and_then(|p| p.strip_suffix(" (deleted)"));
    let image = deleted.map_or(exe, Path::new);
    let mounted = |up: usize| {
        (image.ancestors().nth(up))
            .and_then(Path::file_name)
            .map(|n| n.as_encoded_bytes())
            .is_some_and(|n| {
                n.starts_with(EXTRACTED) || deleted.is_none() && n.starts_with(b".mount_")
            })
    };
    if exe == Path::new(RPM_APP) {
        Some(Exe::RpmApp)
    } else if exe == Path::new(RPM_HELPER) {
        Some(Exe::RpmHelper)
    } else if image.file_name().is_some_and(|n| n == "Wispr Flow") && mounted(1) {
        Some(Exe::AppImageApp)
    } else if image.ends_with("resources/rust-native-helper/wispr-flow-helper") && mounted(3) {
        Some(Exe::AppImageHelper)
    } else {
        None
    }
}
/// The AppImage a running official Flow came from: `APPIMAGE` in its AppRun's environment
/// (the app itself doesn't keep it). Only an absolute path is taken, and only if `APPDIR` is
/// `mount`, the app's own folder: any other parent may be another program's AppImage.
fn appimage(environ: &[u8], mount: &Path) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let var = |name: &[u8]| {
        (environ.split(|b| *b == 0))
            .find_map(|v| v.strip_prefix(name))
            .map(|p| PathBuf::from(std::ffi::OsStr::from_bytes(p)))
    };
    // /proc gives `mount` with symlinks resolved; APPDIR may go through one (a linked TMPDIR).
    var(b"APPDIR=").filter(|d| d == mount || d.canonicalize().is_ok_and(|d| d == mount))?;
    var(b"APPIMAGE=").filter(|p| p.is_absolute())
}
/// The program whose `--quit-app` asks the running Flow (`main`, its /proc folder) to quit,
/// which also tells its installation from any other:
/// the RPM's command, or the AppImage that started it, as the official Quit action runs it.
/// An extracted Flow is refused: every copy unpacks into one folder and deletes it on exit, so
/// the copy that asks, or the reopened Flow, could lose its files.
fn quitter(main: &Path) -> Result<PathBuf> {
    let exe = fs::read_link(main.join("exe"))?;
    if exe == Path::new(RPM_APP) {
        return Ok(RPM_COMMAND.into());
    }
    let folder = exe.parent().and_then(Path::file_name);
    if folder.is_some_and(|n| n.as_encoded_bytes().starts_with(EXTRACTED)) {
        return Err("this Flow runs from an extracted AppImage (no FUSE), which VibeConsole can't quit and reopen safely".into());
    }
    let ppid = parent(&fs::read_to_string(main.join("stat"))?).unwrap_or_default();
    (fs::read(main.with_file_name(ppid).join("environ")).ok())
        .and_then(|env| appimage(&env, exe.parent()?))
        .filter(|p| p.is_file())
        .ok_or_else(|| "the running AppImage's path is unknown (its parent process isn't this Flow's AppRun, or gives no usable APPIMAGE)".into())
}
/// Whether two paths name one file, through any symlink.
fn same_file(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}
/// The programs and files a launcher's `Exec` names: absolute paths as they are, the rest as
/// found on PATH. Read only: nothing here is run.
fn opens(launcher: &str) -> Vec<PathBuf> {
    programs(&fs::read_to_string(launcher).unwrap_or_default())
}
/// [`opens`], from the launcher's text.
fn programs(text: &str) -> Vec<PathBuf> {
    let fields = crate::actions::entry_fields(text);
    let exec = fields.get("Exec").copied().unwrap_or_default();
    let path = std::env::var_os("PATH").unwrap_or_default();
    // Quoted arguments are every second piece.
    (exec.split('"').enumerate())
        .flat_map(|(i, piece)| match i % 2 {
            1 => vec![piece],
            _ => piece.split_whitespace().collect(),
        })
        .filter_map(|word| match word {
            RPM_APP => Some(RPM_COMMAND.into()),
            _ if word.starts_with('/') => Some(word.into()),
            _ => (std::env::split_paths(&path))
                .map(|dir| dir.join(word))
                .find(|p| p.is_file()),
        })
        .collect()
}
/// Whether a program a launcher names is a Flow: the RPM's command, or an AppImage.
fn is_flow(p: &PathBuf) -> bool {
    p == Path::new(RPM_COMMAND)
        || (p.canonicalize().as_ref().unwrap_or(p).extension()).is_some_and(|e| e == "AppImage")
}
/// Whether the Flow that came up (`new`, its [`quitter`]) may be what `launcher` opens: no when
/// that names another Flow; one that names none (a script) can't tell.
fn may_open(launcher: &str, new: &Path) -> bool {
    let named = opens(launcher);
    named.iter().any(|p| same_file(p, new)) || !named.iter().any(is_flow)
}
fn main_args(args: &[u8]) -> bool {
    !args
        .split(|b| *b == 0 || b.is_ascii_whitespace())
        .any(|s| s.starts_with(b"--type="))
}
/// Parent PID from `/proc/<pid>/stat` ("pid (comm) state ppid ..."; comm may hold spaces).
fn parent(stat: &str) -> Option<String> {
    Some(
        stat.rsplit_once(')')?
            .1
            .split_whitespace()
            .nth(1)?
            .to_string(),
    )
}
/// A child the Flow app has just forked keeps the app's exe and arguments until it execs.
/// Only a candidate whose parent is not another candidate owns Flow.
fn owners(candidates: Vec<(PathBuf, String)>) -> Vec<PathBuf> {
    let pids: Vec<String> = candidates
        .iter()
        .map(|(p, _)| {
            p.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    candidates
        .into_iter()
        .filter(|(_, ppid)| !pids.contains(ppid))
        .map(|(p, _)| p)
        .collect()
}
/// Flow's running app (at most one owner) and helpers, as /proc folders; `portal`: the
/// official AppImage's, whose helper reads no keyboard device.
struct Procs {
    main: Vec<PathBuf>,
    helper: Vec<Helper>,
    portal: bool,
}
/// A helper's /proc folder, and whether it is the official AppImage's.
type Helper = (PathBuf, bool);
/// `proc`: `/proc`; tests: a made-up one.
fn processes(proc: &Path) -> Result<Procs> {
    let mut main = Vec::new();
    let mut portal_apps = Vec::new();
    let mut helpers = Vec::new();
    for p in my_processes(proc)? {
        let Ok(exe) = fs::read_link(p.join("exe")) else {
            continue;
        };
        let Some(kind) = exe_kind(&exe) else {
            continue;
        };
        if matches!(kind, Exe::RpmHelper | Exe::AppImageHelper) {
            helpers.push((p, kind == Exe::AppImageHelper));
        } else {
            // The process may exit while we look; that is not an error.
            let (Ok(args), Ok(stat)) = (
                fs::read(p.join("cmdline")),
                fs::read_to_string(p.join("stat")),
            ) else {
                continue;
            };
            if main_args(&args) {
                if kind == Exe::AppImageApp {
                    portal_apps.push(p.clone());
                }
                main.push((p, parent(&stat).unwrap_or_default()));
            }
        }
    }
    let apps = owners(main).into_iter().map(|p| {
        let portal = portal_apps.contains(&p);
        (p, portal)
    });
    one_package(apps.collect(), helpers)
}
/// `processes`' decision; each process comes with whether it is the official AppImage's.
/// A running app's package decides `portal`, and only that package's helpers count (the
/// other's may be a leftover). With no app, every helper is listed.
fn one_package(apps: Vec<(PathBuf, bool)>, helpers: Vec<Helper>) -> Result<Procs> {
    if apps.len() > 1 {
        return Err("multiple Flow owners; resolve manually before repair".into());
    }
    let owner = apps.first().map(|(_, portal)| *portal);
    Ok(Procs {
        portal: owner.unwrap_or_else(|| helpers.iter().any(|(_, portal)| *portal)),
        main: apps.into_iter().map(|(p, _)| p).collect(),
        helper: (helpers.into_iter())
            .filter(|(_, portal)| owner.is_none_or(|o| o == *portal))
            .collect(),
    })
}
/// Whether the app read in `before` has quit: no app runs, and no helper of its package, also
/// one started since. A leftover helper of the other package isn't waited for.
fn stopped(before: &Procs, now: &Procs) -> bool {
    now.main.is_empty() && now.helper.iter().all(|h| h.1 != before.portal)
}
/// Whether a launched Flow is up: its app runs (until then a listed helper is a leftover), and
/// its helper has `node` open. The AppImage's opens no keyboard: its start is all there is to see.
fn ready(flow: &Procs, node: &Path) -> Result<bool> {
    if flow.main.is_empty() {
        return Ok(false);
    }
    if flow.portal {
        return Ok(!flow.helper.is_empty());
    }
    capture(node, &flow.helper)
}
fn capture(node: &Path, helpers: &[Helper]) -> Result<bool> {
    let keyboard = fs::metadata(node).map_err(|e| format!("inspect current keyboard: {e}"))?;
    let mut unknown = None;
    for (helper, _) in helpers {
        let fds = match fs::read_dir(helper.join("fd")) {
            Ok(fds) => fds,
            Err(e) => {
                unknown = Some(e);
                continue;
            }
        };
        for fd in fds {
            match fd.and_then(|fd| fs::metadata(fd.path())) {
                Ok(m)
                    if m.dev() == keyboard.dev()
                        && m.ino() == keyboard.ino()
                        && m.rdev() == keyboard.rdev() =>
                {
                    return Ok(true);
                }
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => unknown = Some(e),
            }
        }
    }
    match unknown {
        Some(e) => Err(format!("inspect helper descriptors: {e}").into()),
        None => Ok(false),
    }
}
/// v7.7 ticket 214: whether Flow's helper has `node` (VibeConsole's keyboard) open now,
/// read from /proc only; Flow is never started or stopped. No helper: it can't hear. A
/// running AppImage helper opens no keyboard, so that is an error: it can't be checked.
pub fn hears(node: &Path) -> Result<bool> {
    hears_in(&processes(Path::new(PROC))?, node)
}
fn hears_in(flow: &Procs, node: &Path) -> Result<bool> {
    if flow.portal && !flow.helper.is_empty() {
        return Err(PORTAL.into());
    }
    capture(node, &flow.helper)
}
/// Whether PulseAudio's or PipeWire's recording streams (`pactl`'s JSON) include Flow's.
fn recording(streams: &[u8]) -> bool {
    let streams = serde_json::from_slice::<Vec<serde_json::Value>>(streams).unwrap_or_default();
    streams.iter().any(|s| {
        let props = &s["properties"];
        (props["application.process.binary"]
            .as_str()
            .is_some_and(|name| name.eq_ignore_ascii_case("wispr-flow"))
            || props["application.name"]
                .as_str()
                .is_some_and(|name| name.eq_ignore_ascii_case("Wispr Flow")))
            && s["corked"] != true
    })
}
fn recording_streams(cancelled: &impl Fn() -> bool) -> Result<Vec<u8>> {
    dispatch_bytes(
        crate::program("pactl"),
        &strings(&["--format=json", "list", "source-outputs"]),
        cancelled,
        262144,
        Duration::from_secs(1),
    )
}
pub fn check_quit(confirmed: bool, cancelled: &impl Fn() -> bool) -> Result<()> {
    may_quit(&recording_streams(cancelled).unwrap_or_default(), confirmed)
}
/// v9 ticket 63: whether a Flow stuck at startup may be quit with nobody asked: only when the
/// recording streams could be read and none is Flow's.
pub fn check_quit_unasked() -> Result<()> {
    quit_unasked(recording_streams(&|| false))
}
fn quit_unasked(streams: Result<Vec<u8>>) -> Result<()> {
    let readable = |s: &Vec<u8>| serde_json::from_slice::<Vec<serde_json::Value>>(s).is_ok();
    match streams {
        Ok(streams) if readable(&streams) => may_quit(&streams, true),
        _ => Err(format!(
            "{DEFERRED}: can't tell whether Flow is recording; finish dictating and confirm repair in System"
        )
        .into()),
    }
}
fn may_quit(streams: &[u8], confirmed: bool) -> Result<()> {
    guard_quit(recording(streams), confirmed)
}
pub(crate) fn start_or_repair(
    node: &Path,
    cancelled: &impl Fn() -> bool,
    confirmed: bool,
) -> Result<String> {
    start_or_repair_in(
        Path::new(PROC),
        launchers(),
        node,
        cancelled,
        || check_quit(confirmed, cancelled),
        // Flow's Electron second-instance handler quits the app on --quit-app.
        // ponytail: inspected RPM paths and AppImage layout; recheck when Flow packaging changes.
        |quitter| {
            let args = strings(&["--quit-app"]);
            dispatch_bytes(crate::program(quitter), &args, cancelled, 65536, QUIT_LIMIT).map(drop)
        },
        |path, stop| launch(path, &stop).map(drop),
    )
}
/// `start_or_repair` on the processes in `proc`, with what it runs injected: `quit` gets the
/// program to ask, `open` the launcher and when to give up on it.
fn start_or_repair_in(
    proc: &Path,
    launchers: Result<Launchers>,
    node: &Path,
    cancelled: &impl Fn() -> bool,
    check_quit: impl FnOnce() -> Result<()>,
    mut quit: impl FnMut(&Path) -> Result<()>,
    mut open: impl FnMut(&str, &dyn Fn() -> bool) -> Result<()>,
) -> Result<String> {
    // The launcher to open, the Flow that runs, and the program that quits it.
    let found = (|| -> Result<(String, Procs, Option<PathBuf>)> {
        let launchers = launchers.map_err(|e| format!("Flow launcher probe: {e}"))?;
        let before = processes(proc).map_err(|e| format!("Flow process probe: {e}"))?;
        if before.main.is_empty() && !before.helper.is_empty() {
            // --quit-app needs a running app; never guess what a lone helper belongs to.
            return Err(STALE.into());
        }
        let quits = (before.main.first().map(|main| quitter(main)).transpose())
            .map_err(|e| format!("Flow process probe: {e}"))?;
        let path = chosen(launchers, quits.as_deref())
            .map_err(|e| format!("Flow launcher probe: {e}"))?
            .ok_or_else(|| format!("Wispr Flow is {MISSING}"))?;
        if !node.exists() {
            return Err("current keyboard device is unavailable".into());
        }
        Ok((path, before, quits))
    })();
    let (running, found) = match found {
        Ok(found) => (Ok(!found.1.main.is_empty()), Some(found)),
        Err(e) => (Err(e), None),
    };
    // v9 ticket 92: a Flow this repair quit is opened though cancelled, but a cancel never holds
    // a stop up longer than WAIT_LIMIT, the launch included.
    let cancelled_at = std::cell::OnceCell::new();
    let overdue = || cancelled() && cancelled_at.get_or_init(Instant::now).elapsed() >= WAIT_LIMIT;
    let mut portal = false;
    repair(running, WAIT_LIMIT, cancelled, check_quit, |step| {
        let (path, before, quits) = found.as_ref().ok_or("Flow wasn't found")?;
        match step {
            Step::Quit => {
                let quits = quits.as_ref().ok_or("Flow wasn't found")?;
                let now = processes(proc)?;
                if now.main != before.main || !same_file(quits, &quitter(&now.main[0])?) {
                    return Err(
                        "the running Flow changed since it was checked, so nothing was quit; retry"
                            .into(),
                    );
                }
                if cancelled() {
                    return Err(CANCELLED.into());
                }
                match quit(quits) {
                    // Cut short by the cancel: Flow may have got the request already.
                    Err(_) if cancelled() => {}
                    asked => asked?,
                }
            }
            Step::Stopped => {
                overdue(); // notes when a cancel came
                return match processes(proc) {
                    // The quit request the cancel cut short may still show as another Flow.
                    Err(_) if cancelled() => Ok(false),
                    now => Ok(stopped(before, &now?)),
                };
            }
            Step::Launch if quits.is_some() => open(path, &overdue)?,
            Step::Launch => open(path, cancelled)?,
            Step::Ready => {
                let now = processes(proc)?;
                let right = match (now.main.first().map(|main| quitter(main)), quits) {
                    (Some(Ok(new)), Some(quits)) => same_file(quits, &new),
                    (Some(Ok(new)), None) => may_open(path, &new),
                    // It may be exiting: a repaired Flow counts only once it's known.
                    (Some(Err(_)), Some(_)) => return Ok(false),
                    // An extracted AppImage can be started, though never repaired.
                    (Some(Err(_)), None) | (None, _) => true,
                };
                if !right {
                    return Err(format!(
                        "another Wispr Flow came up than {path} opens; it was left running"
                    )
                    .into());
                }
                portal = now.portal;
                return ready(&now, node);
            }
        }
        Ok(true)
    })?;
    Ok(match portal {
        true => format!("Flow: {READY_AS_IS}"),
        false => "Flow helper opened the current keyboard; dictation remains unverified.".into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// v9 ticket 63: unasked, an unknown answer leaves Flow alone, as a recording one does.
    #[test]
    fn a_stuck_flow_is_quit_unasked_only_when_seen_not_recording() {
        let flow = br#"[{"properties":{"application.name":"Wispr Flow"},"corked":false}]"#;
        assert!(quit_unasked(Ok(b"[]".to_vec())).is_ok());
        for unsure in [
            Ok(flow.to_vec()),
            Ok(Vec::new()),
            Ok(b"not json".to_vec()),
            Err("no pactl".into()),
        ] {
            let error = quit_unasked(unsure).unwrap_err().to_string();
            assert!(error.starts_with(DEFERRED), "{error}");
        }
    }

    #[test]
    fn flow_is_quit_only_when_confirmed_and_not_recording() {
        for (streams, expected) in [
            (
                r#"[{"corked":false,"properties":{"application.process.binary":"wispr-flow"}}]"#,
                true,
            ),
            (
                r#"[{"corked":false,"properties":{"application.name":"Wispr Flow"}}]"#,
                true,
            ),
            (
                r#"[{"corked":true,"properties":{"application.name":"Wispr Flow"}}]"#,
                false,
            ),
            (
                r#"[{"corked":false,"properties":{"application.name":"OBS"}}]"#,
                false,
            ),
            ("[]", false),
            ("pactl: no such file", false),
        ] {
            let may =
                |confirmed| may_quit(streams.as_bytes(), confirmed).map_err(|e| e.to_string());
            assert_eq!(may(true).is_ok(), !expected, "{streams}");
            let refused = may(false).unwrap_err();
            assert_eq!(refused.contains("is recording"), expected, "{streams}");
        }
    }

    const IMAGE: &str = "/tmp/.mount_WisprFomNGkN";
    const IMAGE_HELPER: &str = "resources/rust-native-helper/wispr-flow-helper";

    /// A made-up `/proc`, with a file for VibeConsole's keyboard and one for the AppImage.
    struct Tree(PathBuf);
    impl Tree {
        fn new(name: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("vibeconsole-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(root.join("proc")).unwrap();
            for file in ["keyboard", "Flow.AppImage", "Other.AppImage"] {
                fs::write(root.join(file), "").unwrap();
            }
            let tree = Self(root);
            tree.entry(ENTRIES[0], "Flow.AppImage");
            tree.entry(ENTRIES[1], "/usr/bin/wispr-flow");
            tree
        }
        /// Launcher `id`, which runs `program` (one of the files here, or an absolute path).
        fn entry(&self, id: &str, program: &str) {
            self.exec(id, &format!("\"{}\" %u", self.0.join(program).display()));
        }
        fn exec(&self, id: &str, exec: &str) {
            let text = format!("[Desktop Entry]\nExec={exec}\n");
            fs::write(self.0.join(id), text).unwrap();
        }
        /// The launchers here, as the catalogue gives them.
        fn launchers(&self) -> Launchers {
            ENTRIES.map(|id| {
                let path = self.0.join(id);
                path.exists().then(|| path.to_str().unwrap().to_owned())
            })
        }
        fn proc(&self) -> PathBuf {
            self.0.join("proc")
        }
        /// Login entry `id` in the autostart folder `dir`, which runs `program`.
        fn login(&self, dir: &str, id: &str, program: &str, more: &str) {
            fs::create_dir_all(self.0.join(dir)).unwrap();
            let program = self.0.join(program);
            let text = format!("[Desktop Entry]\nExec={} --x\n{more}\n", program.display());
            fs::write(self.0.join(dir).join(id), text).unwrap();
        }
        fn opens_at_login(&self) -> bool {
            let dirs = ["user", "system"].map(|dir| self.0.join(dir));
            opens_at_login_in(self.launchers().into_iter().flatten().next(), &dirs)
        }
        fn start(&self, pid: u32, parent: u32, exe: &str) {
            let p = self.proc().join(pid.to_string());
            fs::create_dir_all(p.join("fd")).unwrap();
            std::os::unix::fs::symlink(exe, p.join("exe")).unwrap();
            fs::write(p.join("cmdline"), format!("{exe}\0")).unwrap();
            fs::write(p.join("stat"), format!("{pid} (wispr flow) S {parent} 1 2")).unwrap();
        }
        fn end(&self, pid: u32) {
            fs::remove_dir_all(self.proc().join(pid.to_string())).unwrap();
        }
        /// The RPM's app (10) and helper (11), which has the keyboard open.
        fn rpm(&self) {
            self.start(10, 1, RPM_APP);
            self.rpm_helper(11);
        }
        fn rpm_helper(&self, pid: u32) {
            self.start(pid, 10, RPM_HELPER);
            let fd = self.proc().join(format!("{pid}/fd/3"));
            std::os::unix::fs::symlink(self.0.join("keyboard"), fd).unwrap();
        }
        /// The AppImage's AppRun (20), app (21), a child it just forked (22) and helper (23).
        fn image(&self, mount: &str) {
            self.image_from("Flow.AppImage", mount);
        }
        fn image_from(&self, file: &str, mount: &str) {
            self.start(20, 1, "/tmp/runtime");
            let env = format!("APPDIR={mount}\0APPIMAGE={}\0", self.0.join(file).display());
            fs::write(self.proc().join("20/environ"), env).unwrap();
            self.start(21, 20, &format!("{mount}/Wispr Flow"));
            self.start(22, 21, &format!("{mount}/Wispr Flow"));
            self.start(23, 21, &format!("{mount}/{IMAGE_HELPER}"));
        }
        /// Repairs the Flow here: the result, and what was asked of the desktop. The quit ends
        /// the `ends` processes, the launch brings up `opens`.
        fn repair(
            &self,
            ends: &[u32],
            opens: fn(&Self),
        ) -> (std::result::Result<String, String>, Vec<String>) {
            self.repair_while(ends, opens, |_| ())
        }
        /// [`Self::repair`], with `meanwhile` happening while the user is asked to confirm.
        fn repair_while(
            &self,
            ends: &[u32],
            opens: fn(&Self),
            meanwhile: fn(&Self),
        ) -> (std::result::Result<String, String>, Vec<String>) {
            let asked = std::cell::RefCell::new(Vec::new());
            let result = start_or_repair_in(
                &self.proc(),
                Ok(self.launchers()),
                &self.0.join("keyboard"),
                &|| false,
                || {
                    meanwhile(self);
                    Ok(())
                },
                |program| {
                    let shown = program.strip_prefix(&self.0).unwrap_or(program);
                    asked.borrow_mut().push(format!("quit {}", shown.display()));
                    ends.iter().for_each(|pid| self.end(*pid));
                    Ok(())
                },
                |path, _| {
                    let id = Path::new(path).strip_prefix(&self.0).unwrap();
                    asked.borrow_mut().push(format!("open {}", id.display()));
                    opens(self);
                    Ok(())
                },
            );
            (result.map_err(|e| e.to_string()), asked.into_inner())
        }
    }
    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Whole process trees: the right Flow is asked to quit, the other package's leftover
    /// helper neither blocks the repair nor passes for the new Flow's, and the result says
    /// what was seen.
    #[test]
    fn a_repair_quits_the_flow_that_runs_and_reopens_it_beside_leftovers() {
        let hears = "Flow helper opened the current keyboard; dictation remains unverified.";
        let portal = format!("Flow: {READY_AS_IS}");
        let image: fn(&Tree) = |t| t.image(IMAGE);
        let asks = |steps: &[&str]| steps.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let rpm_asks = asks(&["quit /usr/bin/wispr-flow", "open wispr-flow.desktop"]);
        let image_asks = asks(&["quit Flow.AppImage", "open ai.wispr.Flow.desktop"]);

        // Both packages are installed: the one that runs is the one reopened.
        let tree = Tree::new("flow-tree-rpm");
        tree.rpm();
        let rpm = tree.repair(&[10, 11], Tree::rpm);
        assert_eq!(rpm, (Ok(hears.into()), rpm_asks.clone()));

        let tree = Tree::new("flow-tree-image");
        tree.image(IMAGE);
        assert_eq!(portal_helper(&processes(&tree.proc()).unwrap()), Some(true));
        assert_eq!(
            tree.repair(&[21, 22, 23, 20], image),
            (Ok(portal.clone()), image_asks.clone())
        );

        // Mixed: the RPM's app beside a leftover AppImage helper (30), which stays.
        let tree = Tree::new("flow-tree-mixed");
        tree.rpm();
        tree.start(30, 1, &format!("{IMAGE}/{IMAGE_HELPER}"));
        assert_eq!(
            portal_helper(&processes(&tree.proc()).unwrap()),
            None,
            "the RPM's can't stay as it is"
        );
        let rpm = tree.repair(&[10, 11], Tree::rpm);
        assert_eq!(rpm, (Ok(hears.into()), rpm_asks));
        assert!(tree.proc().join("30").exists());

        // The other way round, the AppImage's own helper (23) a moment after its app: only
        // that one makes it ready.
        let tree = Tree::new("flow-tree-mixed-image");
        tree.image(IMAGE);
        tree.rpm_helper(30);
        let late: fn(&Tree) = |t| {
            t.image(IMAGE);
            let proc = t.proc();
            fs::rename(proc.join("23"), proc.join("late")).unwrap();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(150));
                fs::rename(proc.join("late"), proc.join("23")).unwrap();
            });
        };
        assert_eq!(
            tree.repair(&[21, 22, 23, 20], late),
            (Ok(portal.clone()), image_asks)
        );
        assert!(tree.proc().join("23").exists(), "ready before its helper");

        // Not running: the official one is opened, or the only one there; nothing is quit.
        let tree = Tree::new("flow-tree-none");
        tree.start(40, 1, "/opt/other/Wispr Flow");
        let opened = asks(&["open ai.wispr.Flow.desktop"]);
        assert_eq!(tree.repair(&[], image), (Ok(portal), opened));
        let tree = Tree::new("flow-tree-none-rpm");
        fs::remove_file(tree.0.join(ENTRIES[0])).unwrap();
        let opened = asks(&["open wispr-flow.desktop"]);
        assert_eq!(tree.repair(&[], Tree::rpm), (Ok(hears.into()), opened));
    }

    /// v9 ticket 92: a cancel while Flow is asked to quit, or after, still opens the same Flow
    /// once, when it has closed; the launcher isn't told to stop. A cancel before the request,
    /// or a quit that failed on its own, quits and launches nothing.
    #[test]
    fn a_flow_quit_by_a_cancelled_repair_is_opened_again_once() {
        #[derive(Clone, Copy, PartialEq, Debug)]
        enum Cancel {
            BeforeQuit,
            DuringQuit,
            WhileClosing,
            QuitFailed,
        }
        for when in [
            Cancel::BeforeQuit,
            Cancel::DuringQuit,
            Cancel::WhileClosing,
            Cancel::QuitFailed,
        ] {
            let tree = Tree::new(&format!("flow-tree-{when:?}"));
            tree.rpm();
            let cancelled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let set = |on: &std::sync::atomic::AtomicBool| {
                on.store(true, std::sync::atomic::Ordering::SeqCst)
            };
            let asked = std::cell::RefCell::new(Vec::new());
            let result = start_or_repair_in(
                &tree.proc(),
                Ok(tree.launchers()),
                &tree.0.join("keyboard"),
                &|| cancelled.load(std::sync::atomic::Ordering::SeqCst),
                || {
                    if when == Cancel::BeforeQuit {
                        set(&cancelled);
                    }
                    Ok(())
                },
                |_| {
                    asked.borrow_mut().push("quit".to_owned());
                    if when == Cancel::QuitFailed {
                        return Err("refused".into());
                    }
                    // What a cancelled quit request leaves for a moment: a second Flow app.
                    if when == Cancel::DuringQuit {
                        tree.image(IMAGE);
                    }
                    let (proc, later) = (tree.proc(), cancelled.clone());
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_millis(100));
                        set(&later);
                        std::thread::sleep(Duration::from_millis(100));
                        for pid in ["10", "11", "20", "21", "22", "23"] {
                            let _ = fs::remove_dir_all(proc.join(pid));
                        }
                    });
                    if when == Cancel::DuringQuit {
                        set(&cancelled);
                        return Err("action cancelled".into());
                    }
                    Ok(())
                },
                |path, stop| {
                    let id = Path::new(path).strip_prefix(&tree.0).unwrap();
                    assert!(!stop(), "{when:?}: the launcher would be killed");
                    asked.borrow_mut().push(format!("open {}", id.display()));
                    Ok(())
                },
            );
            let error = result.unwrap_err().to_string();
            let asked = asked.into_inner();
            match when {
                Cancel::BeforeQuit => assert!(asked.is_empty(), "{asked:?}"),
                Cancel::QuitFailed => assert_eq!(asked, ["quit"]),
                _ => assert_eq!(asked, ["quit", "open wispr-flow.desktop"], "{when:?}"),
            }
            let said = error.contains("Flow operation cancelled");
            assert_eq!(said, when != Cancel::QuitFailed, "{when:?}: {error}");
        }
    }

    /// wispr-flow ticket 06: a running Flow that couldn't be reopened as the same installation
    /// isn't quit: its own launcher is missing, its launcher opens another AppImage, or another
    /// Flow took its place while the user was asked.
    #[test]
    fn a_repair_never_quits_a_flow_it_couldnt_reopen_as_the_same_installation() {
        const NO_OWN: &str = "no visible launcher opens the running Wispr Flow";
        type Case = (&'static str, &'static str, fn(&Tree), fn(&Tree));
        let no = |_: &Tree| ();
        let cases: [Case; 9] = [
            (
                "rpm-redirected",
                NO_OWN,
                |t| {
                    t.rpm();
                    t.entry(ENTRIES[1], "Flow.AppImage");
                },
                no,
            ),
            (
                "script",
                NO_OWN,
                |t| {
                    t.image(IMAGE);
                    t.exec(ENTRIES[0], "/bin/true --flow");
                },
                no,
            ),
            (
                "other-link",
                NO_OWN,
                |t| {
                    t.image(IMAGE);
                    let link = t.0.join("flow");
                    std::os::unix::fs::symlink(t.0.join("Other.AppImage"), link).unwrap();
                    t.entry(ENTRIES[0], "flow");
                },
                no,
            ),
            (
                "rpm-launcher",
                NO_OWN,
                |t| {
                    t.rpm();
                    fs::remove_file(t.0.join(ENTRIES[1])).unwrap();
                },
                no,
            ),
            (
                "image-launcher",
                NO_OWN,
                |t| {
                    t.image(IMAGE);
                    fs::remove_file(t.0.join(ENTRIES[0])).unwrap();
                },
                no,
            ),
            (
                "other-image",
                NO_OWN,
                |t| {
                    t.image(IMAGE);
                    t.entry(ENTRIES[0], "Other.AppImage");
                },
                no,
            ),
            ("changed-package", "running Flow changed", Tree::rpm, |t| {
                t.end(10);
                t.end(11);
                t.image(IMAGE);
            }),
            (
                "changed-image",
                "running Flow changed",
                |t| t.image(IMAGE),
                |t| {
                    [20, 21, 22, 23].iter().for_each(|pid| t.end(*pid));
                    t.image_from("Other.AppImage", "/tmp/.mount_WisprXyZ123");
                },
            ),
            ("changed-quit", "running Flow changed", Tree::rpm, |t| {
                t.end(10);
                t.end(11);
            }),
        ];
        for (name, why, build, meanwhile) in cases {
            let tree = Tree::new(&format!("flow-same-{name}"));
            build(&tree);
            let (result, asked) = tree.repair_while(&[], |_| (), meanwhile);
            let error = result.unwrap_err();
            assert!(error.contains(why), "{name}: {error}");
            assert!(error.contains(". Recovery:"), "{name}: {error}");
            assert_eq!(asked, Vec::<String>::new(), "{name}");
        }
    }

    /// wispr-flow ticket 06: what a launcher runs decides which Flow it opens, not its file
    /// name: through a symlink, after `env`, or the AppImage under the old RPM's name.
    #[test]
    fn a_launcher_is_known_by_the_flow_it_runs() {
        let portal = format!("Flow: {READY_AS_IS}");
        type Case = (&'static str, fn(&Tree), &'static str);
        let cases: [Case; 3] = [
            (
                "link",
                |t| {
                    std::os::unix::fs::symlink(t.0.join("Flow.AppImage"), t.0.join("flow"))
                        .unwrap();
                    t.entry(ENTRIES[0], "flow");
                },
                ENTRIES[0],
            ),
            (
                "env",
                |t| {
                    let image = t.0.join("Flow.AppImage");
                    t.exec(ENTRIES[0], &format!("env A=1 {} %u", image.display()));
                },
                ENTRIES[0],
            ),
            (
                "name",
                |t| {
                    t.entry(ENTRIES[0], "Other.AppImage");
                    t.entry(ENTRIES[1], "Flow.AppImage");
                },
                ENTRIES[1],
            ),
        ];
        for (name, build, id) in cases {
            let tree = Tree::new(&format!("flow-known-{name}"));
            build(&tree);
            tree.image(IMAGE);
            let repaired = tree.repair(&[20, 21, 22, 23], |t| t.image(IMAGE));
            let asked = vec!["quit Flow.AppImage".to_owned(), format!("open {id}")];
            assert_eq!(repaired, (Ok(portal.clone()), asked), "{name}");
        }
        // Started by a launcher that names no Flow (a script): whichever comes up is taken.
        let tree = Tree::new("flow-known-script");
        tree.exec(ENTRIES[0], "/bin/true --flow");
        assert_eq!(tree.repair(&[], |t| t.image(IMAGE)).0, Ok(portal));
        // A bare command is the one on PATH.
        tree.exec(ENTRIES[0], "sh -c x");
        let found = opens(tree.0.join(ENTRIES[0]).to_str().unwrap());
        assert!(
            found[0].is_absolute() && found[0].ends_with("sh"),
            "{found:?}"
        );
    }

    /// v9 ticket 95: a login entry counts when it is on and opens the Flow VibeConsole would
    /// launch, whatever its name; the user's hides the system's of the same name.
    #[test]
    fn a_login_entry_counts_only_when_it_is_on_and_opens_the_same_flow() {
        type Case = (&'static str, fn(&Tree), bool);
        let cases: [Case; 10] = [
            ("missing", |_| (), false),
            (
                "on",
                |t| {
                    let on = "X-GNOME-Autostart-enabled=true";
                    t.login("user", ENTRIES[0], "Flow.AppImage", on)
                },
                true,
            ),
            (
                "renamed",
                |t| t.login("user", "dictation.desktop", "Flow.AppImage", ""),
                true,
            ),
            (
                "system",
                |t| t.login("system", ENTRIES[0], "Flow.AppImage", ""),
                true,
            ),
            (
                "hidden",
                |t| t.login("user", ENTRIES[0], "Flow.AppImage", "Hidden=true"),
                false,
            ),
            (
                "off",
                |t| {
                    let off = "X-GNOME-Autostart-enabled=false";
                    t.login("user", ENTRIES[0], "Flow.AppImage", off)
                },
                false,
            ),
            (
                "hidden-over-system",
                |t| {
                    t.login("system", ENTRIES[0], "Flow.AppImage", "");
                    t.login("user", ENTRIES[0], "Flow.AppImage", "Hidden=true");
                },
                false,
            ),
            (
                "another-flow",
                |t| t.login("user", ENTRIES[0], "Other.AppImage", ""),
                false,
            ),
            (
                "another-app",
                |t| {
                    t.exec(ENTRIES[0], "env A=1 /x/Flow.AppImage");
                    t.login("user", "app.desktop", "/usr/bin/env", "");
                },
                false,
            ),
            (
                "unreadable",
                |t| {
                    fs::create_dir_all(t.0.join("user").join(ENTRIES[0])).unwrap();
                    fs::write(t.0.join("user/bad.desktop"), [0xff, 0xfe]).unwrap();
                },
                false,
            ),
        ];
        for (name, build, expected) in cases {
            let tree = Tree::new(&format!("flow-login-{name}"));
            build(&tree);
            assert_eq!(tree.opens_at_login(), expected, "{name}");
        }
        // The user's folder is read before the system's.
        let dirs = autostart_dirs();
        let own = crate::mappings::config_base().unwrap().join("autostart");
        assert_eq!(dirs[0], own);
        assert!(dirs.len() > 1 && dirs.iter().all(|dir| dir.ends_with("autostart")));
        // No launcher: there is no Flow VibeConsole would launch.
        let tree = Tree::new("flow-login-no-launcher");
        tree.login("user", ENTRIES[0], "Flow.AppImage", "");
        for id in ENTRIES {
            fs::remove_file(tree.0.join(id)).unwrap();
        }
        assert!(!tree.opens_at_login());
    }

    /// wispr-flow ticket 06: `doctor` names the launcher a repair would open, and when there is
    /// none still says whether Flow runs.
    #[test]
    fn doctor_names_the_running_flows_launcher() {
        let tree = Tree::new("flow-doctor");
        let line = || doctor_in(&tree.proc(), Ok(tree.launchers()));
        assert!(
            line().contains("ai.wispr.Flow.desktop · not running"),
            "{}",
            line()
        );
        tree.rpm();
        assert!(
            line().contains("/wispr-flow.desktop · running"),
            "{}",
            line()
        );
        fs::remove_file(tree.0.join(ENTRIES[1])).unwrap();
        let line = line();
        assert!(
            line.contains("no visible launcher opens the running Wispr Flow")
                && line.contains("· running;"),
            "{line}"
        );
    }

    /// wispr-flow ticket 06: another installation coming up in place of the one that was
    /// opened is an error, never a repaired Flow, and it is left running.
    #[test]
    fn another_flow_in_place_of_the_opened_one_is_not_a_repair() {
        let rpm_ends: &[u32] = &[10, 11];
        let image_ends: &[u32] = &[20, 21, 22, 23];
        type Case<'a> = (&'a str, fn(&Tree), &'a [u32], fn(&Tree), u32);
        let cases: [Case; 6] = [
            (
                "started-file",
                |_| (),
                &[],
                |t| t.image_from("Other.AppImage", IMAGE),
                21,
            ),
            ("rpm", Tree::rpm, rpm_ends, |t| t.image(IMAGE), 21),
            ("image", |t| t.image(IMAGE), image_ends, Tree::rpm, 10),
            (
                "file",
                |t| t.image(IMAGE),
                image_ends,
                |t| t.image_from("Other.AppImage", IMAGE),
                21,
            ),
            ("started", |_| (), &[], Tree::rpm, 10),
            (
                "started-rpm",
                |t| fs::remove_file(t.0.join(ENTRIES[0])).unwrap(),
                &[],
                |t| t.image(IMAGE),
                21,
            ),
        ];
        for (name, build, ends, opens, left) in cases {
            let tree = Tree::new(&format!("flow-wrong-{name}"));
            build(&tree);
            let (result, asked) = tree.repair(ends, opens);
            let error = result.expect_err(name);
            assert!(error.contains("another Wispr Flow"), "{name}: {error}");
            assert!(error.contains(". Recovery:"), "{name}: {error}");
            assert_eq!(asked.len(), if ends.is_empty() { 1 } else { 2 }, "{name}");
            assert!(tree.proc().join(left.to_string()).exists(), "{name}");
        }
    }

    /// A lone helper, two Flows, an extracted AppImage and a parent that isn't Flow's AppRun:
    /// nothing is quit or opened, and the reason comes with the recovery steps.
    #[test]
    fn a_flow_that_cant_be_told_apart_is_left_alone() {
        let extracted = "/tmp/appimage_extracted_0123456789abcdef0123456789abcdef";
        type Case<'a> = (&'a str, &'a str, &'a dyn Fn(&Tree));
        let cases: [Case; 5] = [
            ("stale-rpm", STALE, &|t| t.rpm_helper(11)),
            ("stale-image", STALE, &|t| {
                t.start(23, 1, &format!("{IMAGE}/{IMAGE_HELPER}"))
            }),
            ("two", "multiple Flow owners", &|t| {
                t.rpm();
                t.image(IMAGE);
            }),
            ("extracted", "extracted AppImage", &|t| t.image(extracted)),
            ("orphan", "path is unknown", &|t| {
                t.image(IMAGE);
                fs::write(
                    t.proc().join("20/environ"),
                    "APPIMAGE=/home/u/Other.AppImage\0",
                )
                .unwrap();
            }),
        ];
        for (name, why, build) in cases {
            let tree = Tree::new(&format!("flow-tree-{name}"));
            build(&tree);
            let (result, asked) = tree.repair(&[], |_| ());
            let error = result.unwrap_err();
            assert!(error.contains(why), "{name}: {error}");
            assert!(error.contains(". Recovery:"), "{name}: {error}");
            assert_eq!(asked, Vec::<String>::new(), "{name}");
        }
        // Nothing to reopen, or no keyboard yet to open: a running Flow isn't quit.
        let tree = Tree::new("flow-tree-missing");
        tree.rpm();
        let keyboard = tree.0.join("keyboard");
        for (launcher, node, why) in [
            (Ok([None, None]), &keyboard, "Wispr Flow is not installed"),
            (
                Err("bad entry".into()),
                &keyboard,
                "Flow launcher probe: bad entry",
            ),
            (
                Ok(tree.launchers()),
                &tree.0.join("gone"),
                "keyboard device is unavailable",
            ),
        ] {
            let never = || panic!("{why}: touched");
            let error = start_or_repair_in(
                &tree.proc(),
                launcher,
                node,
                &|| false,
                || Ok(()),
                |_| never(),
                |_, _| never(),
            );
            let error = error.unwrap_err().to_string();
            assert!(error.contains(why), "{error}");
        }
    }

    #[test]
    fn flow_is_known_by_its_arguments_and_its_parent() {
        assert!(main_args(
            b"/usr/lib/wispr-flow/wispr-flow --class=Wispr Flow\0"
        ));
        assert!(!main_args(
            b"/usr/lib/wispr-flow/wispr-flow --type=zygote\0"
        ));
        assert!(!main_args(
            b"/usr/lib/wispr-flow/wispr-flow\0--type=renderer\0"
        ));
        assert_eq!(RPM_APP, "/usr/lib/wispr-flow/wispr-flow");
        // A just-forked child of the app is not a second owner; two unrelated apps still are.
        assert_eq!(
            parent("162291 (wispr flow) S 161243 1 2").as_deref(),
            Some("161243")
        );
        let candidate =
            |pid: &str, ppid: &str| (PathBuf::from(format!("/proc/{pid}")), ppid.to_string());
        assert_eq!(
            owners(vec![
                candidate("161243", "3733"),
                candidate("162291", "161243")
            ]),
            [PathBuf::from("/proc/161243")]
        );
        assert_eq!(
            owners(vec![candidate("10", "1"), candidate("20", "1")]).len(),
            2
        );
        assert_eq!(
            RPM_HELPER,
            "/usr/lib/wispr-flow/resources/Release/wispr-flow-linux-helper"
        );
    }
    /// wispr-flow ticket 03: the desktop limits Flow's shortcut only where the official AppImage
    /// asks its portal on Wayland. The old RPM and X11 have no such limit. Anything not
    /// established is unknown, with why, and the portal is asked only when it decides.
    #[test]
    fn what_flow_can_bind_is_known_only_from_its_package_session_and_portal() {
        let shortcuts_in = |official, session, portal: fn() -> Result<String>| {
            shortcuts_in(official, session, &mut |_| portal(), |_| {
                Err("unread".into())
            })
        };
        let portal = || Ok("(<uint32 1>,)\n".to_owned());
        let unasked = || panic!("the portal was asked");
        for session in ["wayland", "x11", ""] {
            let rpm = shortcuts_in(Ok(Some(false)), session, unasked);
            assert_eq!(rpm, Shortcuts::Any);
        }
        assert_eq!(
            shortcuts_in(Ok(Some(true)), "wayland", portal),
            Shortcuts::Portal(Err("unread".into()))
        );
        assert_eq!(shortcuts_in(Ok(Some(true)), "x11", unasked), Shortcuts::Any);
        for (found, why) in [
            (shortcuts_in(Ok(Some(true)), "", unasked), "session type"),
            (shortcuts_in(Ok(Some(true)), "tty", unasked), "session type"),
            (shortcuts_in(Ok(None), "wayland", unasked), "not installed"),
            (
                shortcuts_in(Err("multiple Flow owners".into()), "wayland", unasked),
                "multiple Flow owners",
            ),
            (
                shortcuts_in(
                    Ok(Some(true)),
                    "wayland",
                    || Err("No such interface".into()),
                ),
                "No such interface",
            ),
            (
                shortcuts_in(Ok(Some(true)), "wayland", || Ok(String::new())),
                "unexpected",
            ),
        ] {
            let Shortcuts::Unknown(said) = found else {
                panic!("{why}: {found:?}")
            };
            assert!(said.contains(why), "{why}: {said}");
        }
        // The Flow that runs decides, then the launcher VibeConsole would start.
        let procs = |portal, main: &[&str]| Procs {
            main: main.iter().map(PathBuf::from).collect(),
            helper: Vec::new(),
            portal,
        };
        let (image, rpm) = ("/a/ai.wispr.Flow.desktop", "/a/wispr-flow.desktop");
        for (procs, launcher, portal) in [
            (procs(false, &["1"]), Some(image), Some(false)),
            (procs(true, &["1"]), Some(rpm), Some(true)),
            (procs(false, &[]), Some(image), Some(true)),
            (procs(true, &[]), Some(rpm), Some(false)), // only the other's leftover helper
            (procs(false, &[]), None, None),
        ] {
            let found = package(&procs, || Ok(launcher.map(str::to_owned))).unwrap();
            assert_eq!(found, portal, "{launcher:?}");
        }
    }
    /// wispr-flow ticket 08: GNOME's answer as read on 20 Dec 2026, where Flow asked for Caps
    /// Lock (key code 20) and the user approved Ctrl+Space. Only Flow's current entries count;
    /// what can't be read is unknown, with why, and nothing but `get` is run.
    #[test]
    fn the_push_to_talk_gnome_approved_is_read_for_flows_current_entries() {
        const KEPT: &str = "[('ptt:20', {'shortcuts': <['<Control>space']>, 'description': <'Dictate while held'>}), ('open_scratchpad:160+32', {'shortcuts': <['<Shift>space']>, 'description': <'Open the scratchpad'>})]";
        let tree = Tree::new("flow-approved");
        let list = tree.0.join("approved");
        let keyboard = std::cell::Cell::new(("[('xkb', 'us')]", "@as []"));
        let read = |desktop: &str, flow: &str, kept: std::result::Result<&str, &str>| {
            fs::write(&list, flow).unwrap();
            approved(desktop, &list, &mut |args| {
                assert_eq!(args[..6], ["timeout", "-k", "1", "2", "gsettings", "get"]);
                match args[7] {
                    "shortcuts" => kept.map(str::to_owned).map_err(Into::into),
                    "sources" => Ok(keyboard.get().0.into()),
                    "xkb-options" => Ok(keyboard.get().1.into()),
                    key => panic!("{key}"),
                }
            })
        };
        let shown = |flow: &str, kept: &str| read("GNOME", flow, Ok(kept)).map(|a| a.shown());
        let flow = r#"{"always":["open_scratchpad:160+32","ptt:20"],"dictation":["dismiss:27"]}"#;
        let found = read("ubuntu:GNOME", flow, Ok(KEPT)).unwrap();
        assert_eq!(found.bindings, [["Ctrl", "Space"]]);
        assert!(found.us_layout && !found.remapped);
        // Any other layout or input method may be the one in use; an option may move keys.
        for (sources, options, us_layout, remapped) in [
            ("[('xkb', 'us'), ('xkb', 'de')]", "@as []", false, false),
            ("[('xkb', 'us'), ('ibus', 'anthy')]", "[]", false, false),
            ("[('xkb', 'us')]", "['altwin:swap_alt_win']", true, true),
        ] {
            keyboard.set((sources, options));
            let found = read("GNOME", flow, Ok(KEPT)).unwrap();
            assert_eq!(
                (found.us_layout, found.remapped),
                (us_layout, remapped),
                "{sources}"
            );
        }
        keyboard.set(("[('xkb', 'us')]", "@as []"));
        // Several keys for one entry, several entries, and a stale one Flow no longer lists.
        let stale = "[('ptt:120', {'shortcuts': <['F9']>}), ('ptt:20', {'description': <'x'>, 'shortcuts': <['Caps_Lock', '<Hyper>x']>}), ('ptt:162+68', {'shortcuts': <['<Primary>d']>})]";
        assert_eq!(shown(flow, stale).unwrap(), "CapsLock or <Hyper>x");
        let two = r#"{"always":["ptt:162+68","ptt:20"]}"#;
        assert_eq!(shown(two, stale).unwrap(), "Ctrl+D or CapsLock or <Hyper>x");

        for (found, why) in [
            (read("KDE", flow, Ok(KEPT)), "only GNOME's"),
            (read("GNOME", "{", Ok(KEPT)), "Flow's list"),
            (
                read("GNOME", r#"{"always":[]}"#, Ok(KEPT)),
                "no approved push-to-talk",
            ),
            (read("GNOME", flow, Err("No such schema")), "No such schema"),
            (
                read("GNOME", flow, Ok("@a(sa{sv}) []")),
                "keeps no approved keys",
            ),
            (
                read("GNOME", flow, Ok("[('ptt:20', {'shortcuts': <@as []>})]")),
                "keeps no",
            ),
            (
                read("GNOME", r#"{"always":["ptt:65"]}"#, Ok(KEPT)),
                "keeps no",
            ),
        ] {
            let said = found.expect_err(why);
            assert!(said.contains(why), "{why}: {said}");
        }
        // A folder can't be read as a file, as root or not.
        let denied = approved("GNOME", &tree.0, &mut |_| panic!("nothing to compare"));
        assert!(denied.unwrap_err().contains("file I/O: Flow's list"));
    }
    /// The official AppImage (Flow 1.6.1898): its launcher wins over the old RPM's, its app and
    /// helper are known in any mount folder, its quit goes to the AppImage that started it, and
    /// its helper (keys through the desktop's shortcut portal) is never called deaf or hearing.
    #[test]
    fn official_appimage_flow_is_found_quit_and_reported_without_device_capture() {
        let app = |id: &str, dir: &str| ("Wispr Flow".to_owned(), format!("{dir}/{id}"));
        let official = app("ai.wispr.Flow.desktop", "/home/u/.local/share/applications");
        let old = app("wispr-flow.desktop", "/usr/share/applications");
        let other = app("org.gnome.Nautilus.desktop", "/usr/share/applications");
        assert_eq!(
            entries(&[old.clone(), official.clone(), other.clone()]),
            [Some(official.1.clone()), Some(old.1.clone())]
        );
        assert_eq!(entries(&[other.clone(), old.clone()]), [None, Some(old.1)]);
        assert_eq!(entries(&[other]), [None, None]);

        use Exe::*;
        let extracted = "/tmp/appimage_extracted_0123456789abcdef0123456789abcdef";
        for mount in [
            extracted,
            "/tmp/.mount_WisprFomNGkN",
            "/run/user/1000/.mount_WisprFab12Z",
        ] {
            assert_eq!(
                exe_kind(&PathBuf::from(format!("{mount}/Wispr Flow"))),
                Some(AppImageApp)
            );
            assert_eq!(
                exe_kind(&PathBuf::from(format!(
                    "{mount}/resources/rust-native-helper/wispr-flow-helper"
                ))),
                Some(AppImageHelper)
            );
            assert_eq!(
                exe_kind(&PathBuf::from(format!("{mount}/chrome_crashpad_handler"))),
                None
            );
        }
        assert_eq!(exe_kind(Path::new(RPM_APP)), Some(RpmApp));
        assert_eq!(exe_kind(Path::new(RPM_HELPER)), Some(RpmHelper));
        // An image already unmounted reads as "/Wispr Flow": an orphan, not a running Flow.
        assert_eq!(exe_kind(Path::new("/Wispr Flow")), None);
        assert_eq!(exe_kind(Path::new("/opt/other/Wispr Flow")), None);
        assert_eq!(
            exe_kind(Path::new(
                "/opt/x/resources/rust-native-helper/wispr-flow-helper"
            )),
            None
        );

        // Another copy's exit deletes the extracted folder under a running Flow, which stays known;
        // no other folder's deleted program does.
        let deleted = |path: &str| exe_kind(&PathBuf::from(format!("{path} (deleted)")));
        let helper = "resources/rust-native-helper/wispr-flow-helper";
        assert_eq!(
            deleted(&format!("{extracted}/Wispr Flow")),
            Some(AppImageApp)
        );
        assert_eq!(
            deleted(&format!("{extracted}/{helper}")),
            Some(AppImageHelper)
        );
        for path in [
            "/tmp/.mount_WisprFomNGkN/Wispr Flow",
            &format!("/tmp/.mount_WisprFomNGkN/{helper}"),
            "/opt/other/Wispr Flow",
            "/Wispr Flow",
            RPM_APP,
            RPM_HELPER,
        ] {
            assert_eq!(deleted(path), None, "{path}");
        }

        // AppRun's environment names the AppImage; only an absolute path is taken, and only from
        // the AppRun of this Flow's own mount folder, never another AppImage that is its parent.
        let quitter = |env: &[u8]| appimage(env, Path::new("/tmp/.mount_WisprFomNGkN"));
        assert_eq!(
            quitter(
                b"APPDIR=/tmp/.mount_WisprFomNGkN\0APPIMAGE=/home/u/WisprFlow.AppImage\0ARGV0=x\0"
            ),
            Some(PathBuf::from("/home/u/WisprFlow.AppImage"))
        );
        for env in [
            &b"APPDIR=/tmp/.mount_OtherAb12Cd\0APPIMAGE=/home/u/Other.AppImage\0"[..],
            b"APPIMAGE=/home/u/Other.AppImage\0",
            b"APPDIR=/tmp/.mount_WisprFomNGkN\0APPIMAGE=WisprFlow.AppImage\0",
            b"APPDIR=/tmp/.mount_WisprFomNGkN\0REDIRECT_APPIMAGE=/x\0",
        ] {
            assert_eq!(quitter(env), None, "{}", String::from_utf8_lossy(env));
        }
        // /proc gives the folder with symlinks resolved; APPDIR may still go through one (TMPDIR).
        let root = std::env::temp_dir().join(format!("vibeconsole-appdir-{}", std::process::id()));
        for (real, link) in [("tmp", "link"), ("other", "other-link")] {
            fs::create_dir_all(root.join(real).join(".mount_Wispr1")).unwrap();
            std::os::unix::fs::symlink(root.join(real), root.join(link)).unwrap();
        }
        let mount = root.join("tmp/.mount_Wispr1").canonicalize().unwrap();
        let [same, other, gone] = ["link", "other-link", "gone"].map(|link| {
            let dir = root.join(link).join(".mount_Wispr1");
            let env = format!("APPDIR={}\0APPIMAGE=/home/u/F.AppImage\0", dir.display());
            appimage(env.as_bytes(), &mount)
        });
        // An extracted Flow is never quit, though its AppRun names the AppImage like any other.
        let env = format!("APPDIR={extracted}\0APPIMAGE=/home/u/F.AppImage\0");
        assert!(appimage(env.as_bytes(), Path::new(extracted)).is_some());
        let refused = ["Wispr Flow", "Wispr Flow (deleted)"].map(|app| {
            let main = root.join(app);
            fs::create_dir(&main).unwrap();
            std::os::unix::fs::symlink(format!("{extracted}/{app}"), main.join("exe")).unwrap();
            super::quitter(&main)
        });
        fs::remove_dir_all(&root).unwrap();
        for refused in refused {
            let refused = refused.unwrap_err().to_string();
            assert!(refused.contains("extracted AppImage"), "{refused}");
        }
        assert_eq!(same, Some(PathBuf::from("/home/u/F.AppImage")));
        assert_eq!((other, gone), (None, None));

        let procs = |main: bool, portal: bool| Procs {
            main: main
                .then(|| PathBuf::from("/proc/10"))
                .into_iter()
                .collect(),
            helper: main
                .then(|| (PathBuf::from("/proc/11"), portal))
                .into_iter()
                .collect(),
            portal,
        };
        let path = || Ok(Some(official.1.clone()));
        let mut alone = procs(true, true);
        alone.helper.clear();
        assert!(summary(path(), Ok(alone)).contains("waiting for the portal helper"));
        let line = summary(path(), Ok(procs(true, true)));
        assert!(line.contains("dictation remains unverified"));
        assert!(
            line.starts_with(
                "Wispr Flow: /home/u/.local/share/applications/ai.wispr.Flow.desktop · running"
            ) && line.contains("portal helper ready"),
            "{line}"
        );
        assert_eq!(
            summary(path(), Ok(procs(false, false))),
            "Wispr Flow: /home/u/.local/share/applications/ai.wispr.Flow.desktop · not running; select Start or repair Wispr Flow"
        );
        assert!(summary(path(), Ok(procs(true, false))).contains("keyboard capture unverified"));
        assert!(
            summary(path(), Err("multiple Flow owners".into()))
                .contains("process probe failed: multiple Flow owners")
        );
        assert_eq!(
            summary(Ok(None), Ok(procs(false, false))),
            format!("Wispr Flow: {MISSING}")
        );
        assert!(MISSING.contains("ai.wispr.Flow.desktop"));
        assert!(PORTAL.contains("shortcut portal"));
    }
    /// Without a helper no Flow hears the keyboard, the AppImage's included; with one, only the
    /// RPM's can be checked.
    #[test]
    fn flow_without_a_helper_is_deaf_and_an_appimage_helper_cant_be_checked() {
        let heard = |helper: bool, portal: bool| {
            let flow = Procs {
                main: vec!["/nonexistent/10".into()],
                helper: helper
                    .then(|| (PathBuf::from("/nonexistent/11"), portal))
                    .into_iter()
                    .collect(),
                portal,
            };
            hears_in(&flow, Path::new("/dev/null")).map_err(|e| e.to_string())
        };
        assert_eq!(heard(true, true), Err(PORTAL.to_owned()));
        assert!(heard(true, false).unwrap_err().contains("inspect helper"));
        assert_eq!(heard(false, false), Ok(false), "RPM");
        assert_eq!(heard(false, true), Ok(false), "AppImage");
    }
    /// One read tells the AppImage's app with its helper, the app alone, and neither apart.
    #[test]
    fn appimage_flow_is_read_with_or_without_its_helper() {
        let read = |app: bool, helper: bool, portal: bool| {
            let proc = |on: bool| on.then(|| PathBuf::from("/proc/10"));
            portal_helper(&Procs {
                main: proc(app).into_iter().collect(),
                helper: proc(helper).map(|p| (p, portal)).into_iter().collect(),
                portal,
            })
        };
        assert_eq!(read(true, true, true), Some(true));
        assert_eq!(read(true, false, true), Some(false));
        assert_eq!(read(false, true, true), None, "a helper without its app");
        assert_eq!(read(false, false, false), None);
        assert_eq!(read(true, true, false), None, "the RPM's Flow");
    }
    /// The running app's package decides: the other package's leftover helper doesn't count.
    /// With no app, every helper is listed.
    #[test]
    fn a_leftover_helper_of_the_other_flow_package_is_not_the_running_flows() {
        const RPM: bool = false;
        const APPIMAGE: bool = true;
        // Apps 10, 11; helpers 20, 21. Gives the app count, the helpers' numbers and `portal`.
        let read = |apps: &[bool], helpers: &[bool]| {
            let procs = |first: usize, kinds: &[bool]| {
                (kinds.iter().enumerate())
                    .map(|(i, kind)| (PathBuf::from((first + i).to_string()), *kind))
                    .collect()
            };
            one_package(procs(10, apps), procs(20, helpers))
                .map(|p| {
                    let helper: Vec<_> = p
                        .helper
                        .iter()
                        .map(|(h, _)| h.display().to_string())
                        .collect();
                    (p.main.len(), helper.join(" "), p.portal)
                })
                .map_err(|e| e.to_string())
        };
        let is = |apps: usize, helpers: &str, portal: bool| Ok((apps, helpers.to_owned(), portal));
        let mut wrong = Vec::new();
        for (name, got, expected) in [
            (
                "RPM, both helpers",
                read(&[RPM], &[APPIMAGE, RPM]),
                is(1, "21", false),
            ),
            (
                "RPM, AppImage helper",
                read(&[RPM], &[APPIMAGE]),
                is(1, "", false),
            ),
            (
                "AppImage, RPM helper",
                read(&[APPIMAGE], &[RPM]),
                is(1, "", true),
            ),
            (
                "AppImage, its helper",
                read(&[APPIMAGE], &[APPIMAGE]),
                is(1, "20", true),
            ),
            ("RPM, its helper", read(&[RPM], &[RPM]), is(1, "20", false)),
            ("no app, RPM helper", read(&[], &[RPM]), is(0, "20", false)),
            (
                "no app, AppImage helper",
                read(&[], &[APPIMAGE]),
                is(0, "20", true),
            ),
            (
                "no app, both helpers",
                read(&[], &[RPM, APPIMAGE]),
                is(0, "20 21", true),
            ),
            ("nothing", read(&[], &[]), is(0, "", false)),
            (
                "two owners",
                read(&[RPM, APPIMAGE], &[]),
                Err("multiple Flow owners; resolve manually before repair".to_owned()),
            ),
        ] {
            if got != expected {
                wrong.push(format!("{name}: {got:?}, not {expected:?}"));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }
    /// After a quit, the app and every helper of its package must be gone, also one that
    /// started meanwhile (22). A leftover helper of the other package (21) may never go.
    #[test]
    fn a_quit_flow_has_stopped_once_its_own_app_and_helper_are_gone() {
        for portal in [false, true] {
            let procs = |main: &[&str], helper: &[(&str, bool)]| Procs {
                main: main.iter().map(PathBuf::from).collect(),
                helper: helper.iter().map(|(p, kind)| (p.into(), *kind)).collect(),
                portal,
            };
            let (own, other, new) = (("20", portal), ("21", !portal), ("22", portal));
            let stopped = |main: &[&str], helper: &[(&str, bool)]| {
                stopped(&procs(&["10"], &[own]), &procs(main, helper))
            };
            assert!(stopped(&[], &[]), "everything gone");
            assert!(!stopped(&["10"], &[]), "app still there");
            assert!(!stopped(&[], &[own, other]), "own helper still there");
            assert!(stopped(&[], &[other]), "only the other package's leftover");
            assert!(!stopped(&[], &[new, other]), "own package's new helper");
        }
    }
    /// A launched Flow is ready only once its app runs: until then a listed helper is a
    /// leftover. This test is the RPM's helper, with a temporary file as the keyboard.
    #[test]
    fn a_launched_flow_is_ready_only_with_its_app_and_helper() {
        let node =
            std::env::temp_dir().join(format!("vibeconsole-flow-ready-{}", std::process::id()));
        let open = fs::File::create(&node).unwrap();
        let ready = |app: bool, helper: bool, portal: bool| {
            let proc = |on: bool| on.then(|| PathBuf::from("/proc/self"));
            let flow = Procs {
                main: proc(app).into_iter().collect(),
                helper: proc(helper).map(|p| (p, portal)).into_iter().collect(),
                portal,
            };
            ready(&flow, &node).unwrap()
        };
        let mut wrong = Vec::new();
        let mut check = |name: &str, got: bool, expected: bool| {
            if got != expected {
                wrong.push(format!("{name}: {got}"));
            }
        };
        check(
            "no app, leftover AppImage helper",
            ready(false, true, true),
            false,
        );
        check(
            "no app, leftover RPM helper",
            ready(false, true, false),
            false,
        );
        check("AppImage app and helper", ready(true, true, true), true);
        check("AppImage app alone", ready(true, false, true), false);
        check(
            "RPM app, helper has the keyboard",
            ready(true, true, false),
            true,
        );
        check("RPM app alone", ready(true, false, false), false);
        let helpers = [
            ("/nonexistent/helper".into(), false),
            ("/proc/self".into(), false),
        ];
        assert!(capture(&node, &helpers).unwrap());
        drop(open);
        check(
            "RPM app, helper without the keyboard",
            ready(true, true, false),
            false,
        );
        fs::remove_file(&node).unwrap();
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// GNOME's answers for [`health_in`] and [`clashes`]: Flow approved Ctrl+Space for push-to-
    /// talk, and nothing else has it. `set` changes one answer: (schema or app, its value).
    struct Gnome(std::cell::RefCell<Vec<(String, String)>>);
    impl Gnome {
        fn new() -> Self {
            let kept = "[('ptt:162+32', {'shortcuts': <['<Control>space']>, 'description': <'Dictate while held'>}), ('open_scratchpad:160+32', {'shortcuts': <['<Shift>space']>, 'description': <'Open the scratchpad'>}), ('polish_old:1', {'shortcuts': <['<Control>space']>, 'description': <'Polish, an old entry'>})]";
            let answers = [
                (
                    "applications",
                    "['open-whispr', 'anomaly.hex', 'ai.wispr.Flow']",
                ),
                ("ai.wispr.Flow", kept),
                (
                    "open-whispr",
                    "[('dictation', {'shortcuts': <['F8']>, 'description': <'Hold while speaking'>})]",
                ),
                (
                    "anomaly.hex",
                    "[('dictation-x', {'shortcuts': <['<Control><Alt>space']>, 'description': <'Dictation'>})]",
                ),
                (
                    "org.gnome.desktop.wm.keybindings",
                    "org.gnome.desktop.wm.keybindings activate-window-menu ['<Alt>space']\norg.gnome.desktop.wm.keybindings maximize @as []\norg.gnome.desktop.wm.keybindings minimize ['']",
                ),
                (
                    "org.gnome.shell.keybindings",
                    "org.gnome.shell.keybindings toggle-overview ['<Super>s']",
                ),
                ("org.gnome.mutter.keybindings", ""),
                (
                    "org.gnome.mutter.wayland.keybindings",
                    "org.gnome.mutter.wayland.keybindings switch-to-session-1 ['<Primary><Alt>F1']",
                ),
                (
                    "org.gnome.settings-daemon.plugins.media-keys",
                    "org.gnome.settings-daemon.plugins.media-keys calculator ['']\norg.gnome.settings-daemon.plugins.media-keys custom-keybindings ['/custom/one/']",
                ),
                ("/custom/one/ binding", "'<Super>e'"),
                ("/custom/one/ name", "'Files'"),
                ("sources", "[('xkb', 'us')]"),
                ("xkb-options", "@as []"),
                ("triggers", "@as []"),
                ("enabled-extensions", "@as []"),
                ("disabled-extensions", "@as []"),
                ("disable-user-extensions", "false"),
            ];
            Self(std::cell::RefCell::new(
                (answers.iter())
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
            ))
        }
        fn set(&self, key: &str, value: &str) {
            let mut answers = self.0.borrow_mut();
            answers.retain(|(k, _)| k != key);
            answers.push((key.into(), value.into()));
        }
        /// Runs nothing: only reads are answered; anything else fails the test.
        fn run(&self, args: &[&str]) -> Result<String> {
            if args.first() == Some(&"gdbus") {
                assert_eq!(
                    args[args.len() - 2..],
                    ["org.freedesktop.portal.GlobalShortcuts", "version"]
                );
                return self.answer("portal");
            }
            assert_eq!(
                args[..5],
                ["timeout", "-k", "1", "2", "gsettings"],
                "{args:?}"
            );
            let key = match args[5..] {
                [
                    "get",
                    "org.gnome.settings-daemon.global-shortcuts",
                    "applications",
                ] => "applications".into(),
                ["get", schema, "shortcuts"] if schema.starts_with(GNOME_APPS) => {
                    schema[GNOME_APPS.len()..].trim_end_matches('/').to_owned()
                }
                ["get", schema, key] if schema.starts_with(CUSTOM) => {
                    format!("{} {key}", &schema[CUSTOM.len()..])
                }
                ["get", "org.gnome.desktop.input-sources", key] => key.into(),
                ["get", "org.freedesktop.ibus.general.hotkey", "triggers"] => "triggers".into(),
                ["get", "org.gnome.shell", key] => key.into(),
                ["list-recursively", schema] => schema.into(),
                _ => panic!("not a read: {args:?}"),
            };
            self.answer(&key)
        }
        fn answer(&self, key: &str) -> Result<String> {
            let answers = self.0.borrow();
            match answers.iter().find(|(k, _)| k == key) {
                Some((_, v)) if v.starts_with("ERR ") => Err(v[4..].to_owned().into()),
                Some((_, v)) => Ok(v.clone()),
                None if key == "portal" => Ok("(<uint32 1>,)".into()),
                None => Err(format!("No such schema “{key}”").into()),
            }
        }
    }
    const FLOW_LIST: &str =
        r#"{"always":["open_scratchpad:160+32","ptt:162+32"],"dictation":["dismiss:27"]}"#;

    #[test]
    fn gnome_extension_clashes_only_read_enabled_local_schemas() {
        let tree = Tree::new("extension-clashes");
        let root = tree.0.join("extensions");
        let schema = "org.gnome.shell.extensions.example";
        for (uuid, id, compiled) in [
            ("active@example", Some(schema), true),
            ("disabled@example", Some(schema), true),
            ("not-listed@example", Some(schema), true),
            ("missing@example", Some(schema), false),
            ("bad-schema@example", Some("org.example:/outside/"), true),
            ("fallback@example", None, true),
        ] {
            let dir = root.join(uuid);
            fs::create_dir_all(dir.join("schemas")).unwrap();
            let mut metadata = serde_json::json!({ "name": uuid });
            if let Some(id) = id {
                metadata["settings-schema"] = id.into();
            } else {
                fs::write(
                    dir.join("schemas").join(format!("{schema}.gschema.xml")),
                    "",
                )
                .unwrap();
            }
            fs::write(dir.join("metadata.json"), metadata.to_string()).unwrap();
            if compiled {
                fs::write(dir.join("schemas/gschemas.compiled"), "").unwrap();
            }
        }
        std::os::unix::fs::symlink(root.join("active@example"), root.join("linked@example"))
            .unwrap();
        let gnome = Gnome::new();
        gnome.set("enabled-extensions", "['active@example', 'disabled@example', 'missing@example', 'bad-schema@example', 'fallback@example', '../escape', '..', \"bad'uuid\", 'linked@example']");
        gnome.set("disabled-extensions", "['disabled@example']");
        let keys = crate::mappings::parse_shortcut("Ctrl+Space").unwrap();
        let scan = |called: &mut Vec<String>| {
            clash_lines(
                "GNOME",
                Err("no Flow list".into()),
                &keys,
                &[],
                std::slice::from_ref(&root),
                &mut |args| {
                    if let [
                        "timeout",
                        "-k",
                        "1",
                        "2",
                        "env",
                        "-u",
                        "GSETTINGS_SCHEMA_DIR",
                        "XDG_DATA_HOME=/dev/null",
                        "XDG_DATA_DIRS=/dev/null",
                        "gsettings",
                        "--schemadir",
                        dir,
                        "list-recursively",
                        id,
                    ] = args
                    {
                        assert_eq!(*id, schema);
                        let uuid = Path::new(dir)
                            .parent()
                            .unwrap()
                            .file_name()
                            .unwrap()
                            .to_str()
                            .unwrap();
                        assert!(
                            ["active@example", "fallback@example"].contains(&uuid),
                            "{args:?}"
                        );
                        called.push(uuid.into());
                        return Ok(format!("{schema} open-menu ['<Control>space']"));
                    }
                    gnome.run(args)
                },
            )
        };
        let mut called = Vec::new();
        let lines = scan(&mut called);
        assert_eq!(called, ["active@example", "fallback@example"]);
        for name in &called {
            assert!(
                lines.iter().any(|line| line.starts_with(&format!(
                    "Problem · Shortcut clash: Ctrl+Space is also open-menu ({name})"
                ))),
                "{lines:?}"
            );
        }
        let unread = lines
            .iter()
            .find(|line| line.contains("not all could be read"))
            .unwrap();
        for name in [
            "missing@example",
            "bad-schema@example",
            "../escape",
            "\"..\"",
            "bad'uuid",
            "linked@example",
        ] {
            assert!(unread.contains(name), "{name}: {unread}");
        }
        assert!(
            !lines.iter().any(
                |line| line.contains("disabled@example") || line.contains("not-listed@example")
            )
        );

        gnome.set("disable-user-extensions", "true");
        called.clear();
        let lines = scan(&mut called);
        assert!(called.is_empty(), "{called:?}");
        assert!(
            lines.iter().all(|line| !line.starts_with("Problem · ")),
            "{lines:?}"
        );
    }

    /// v9 ticket 05 (wispr-flow 17): a clash is another active binding of the saved keys,
    /// whatever its spelling: the desktop's, a custom one, another app's, or Flow's own other
    /// actions. Flow's push-to-talk itself, entries Flow no longer lists and empty bindings are
    /// not; what can't be read is said, never counted. Only reads are run.
    #[test]
    fn a_shortcut_clash_is_named_only_when_an_active_binding_is_seen() {
        let tree = Tree::new("flow-clashes");
        let list = tree.0.join("approved");
        fs::write(&list, FLOW_LIST).unwrap();
        let keys = |s: &str| crate::mappings::parse_shortcut(s).unwrap();
        let gnome = Gnome::new();
        let check = |desktop: &str, saved: &str| {
            let apps = ["open-whispr", "anomaly.hex", "ai.wispr.Flow"].map(String::from);
            clash_lines(
                desktop,
                Ok(list.clone()),
                &keys(saved),
                &apps,
                &[],
                &mut |args| gnome.run(args),
            )
        };
        let none = check("GNOME", "Ctrl+Space");
        assert_eq!(
            none,
            [
                "Shortcut clashes: none for Ctrl+Space in GNOME's keyboard shortcuts, custom shortcuts, apps' approved shortcuts, IBus switch keys and enabled extensions' GSettings keybindings"
            ]
        );
        // Each case: one answer changed, and the clash it shows (None: still none).
        for (key, value, saved, clash) in [
            (
                "triggers",
                "['<Control>space']",
                "Ctrl+Space",
                Some("input-method switch (IBus)"),
            ),
            (
                "anomaly.hex",
                "[('dictation-x', {'shortcuts': <['<Primary>space']>, 'description': <'Dictation'>})]",
                "Ctrl+Space",
                Some("Dictation (anomaly.hex)"),
            ),
            (
                "anomaly.hex",
                "[('dictation-x', {'shortcuts': <['<Ctrl>space']>, 'description': <'Dictation'>})]",
                "RightCtrl+Space",
                Some("Dictation (anomaly.hex)"),
            ),
            (
                "anomaly.hex",
                "[('dictation-x', {'shortcuts': <['<Control><Alt>space']>, 'description': <'Dictation'>})]",
                "Alt+Ctrl+Space",
                Some("Dictation (anomaly.hex)"),
            ),
            (
                "ai.wispr.Flow",
                "[('ptt:162+32', {'shortcuts': <['<Control>space']>}), ('open_scratchpad:160+32', {'shortcuts': <['<Control>space']>, 'description': <'Open the scratchpad'>})]",
                "Ctrl+Space",
                Some("Open the scratchpad (Wispr Flow)"),
            ),
            (
                "org.gnome.desktop.wm.keybindings",
                "org.gnome.desktop.wm.keybindings activate-window-menu ['<Control>space']",
                "Ctrl+Space",
                Some("activate-window-menu (GNOME's keyboard shortcuts)"),
            ),
            (
                "/custom/one/ binding",
                "'<Control>space'",
                "Ctrl+Space",
                Some("Files (a custom shortcut)"),
            ),
            // The same keys, but inactive: an old Flow entry, an empty desktop binding.
            (
                "ai.wispr.Flow",
                "[('ptt:1', {'shortcuts': <['<Control>space']>}), ('gone:9', {'shortcuts': <['<Control>space']>})]",
                "Ctrl+Space",
                None,
            ),
            (
                "org.gnome.desktop.wm.keybindings",
                "org.gnome.desktop.wm.keybindings minimize ['']",
                "Ctrl+Space",
                None,
            ),
        ] {
            let gnome_before = gnome.0.borrow().clone();
            gnome.set(key, value);
            let lines = check("GNOME", saved);
            *gnome.0.borrow_mut() = gnome_before;
            match clash {
                Some(clash) => {
                    let said = format!(
                        "Problem · Shortcut clash: {} is also {clash}",
                        keys(saved).join("+")
                    );
                    assert!(
                        lines.iter().any(|l| l.starts_with(&said)),
                        "{key}: {lines:?}"
                    );
                    assert!(
                        lines.iter().all(|l| !l.contains("none for")),
                        "{key}: {lines:?}"
                    );
                }
                None => assert!(
                    lines[0].starts_with("Shortcut clashes: none"),
                    "{key}: {lines:?}"
                ),
            }
        }
        // An app with no launcher may be gone: said, not counted.
        gnome.set("applications", "['old.app', 'ai.wispr.Flow']");
        gnome.set(
            "old.app",
            "[('talk', {'shortcuts': <['<Control>space']>, 'description': <'Talk'>})]",
        );
        let gone = check("GNOME", "Ctrl+Space");
        assert!(gone.iter().all(|l| !l.starts_with("Problem")), "{gone:?}");
        assert!(
            gone[0].starts_with(
                "Shortcut clash, if that app is still installed: Ctrl+Space is also Talk (old.app)"
            ),
            "{gone:?}"
        );
        // An app ID that isn't plain is said, not skipped.
        gnome.set("applications", "['odd id']");
        let odd = check("GNOME", "Ctrl+Space");
        assert!(
            odd[0].contains("but not all could be read") && odd[0].contains("odd id"),
            "{odd:?}"
        );
        gnome.set(
            "applications",
            "['open-whispr', 'anomaly.hex', 'ai.wispr.Flow']",
        );
        // What can't be read is said, and never makes a clash.
        let only = check("KDE", "Ctrl+Space");
        assert_eq!(
            only,
            ["Shortcut clashes: unavailable (only GNOME's shortcuts can be read)"]
        );
        gnome.set("org.gnome.shell.keybindings", "ERR dbus: denied");
        gnome.set(
            "anomaly.hex",
            "[('dictation-x', {'shortcuts': <['<Control>space']>, 'description': <'Dictation'>})]",
        );
        let partly = check("GNOME", "Ctrl+Space");
        assert!(
            partly[0].starts_with("Problem · Shortcut clash: Ctrl+Space is also Dictation"),
            "{partly:?}"
        );
        assert!(
            partly[1].starts_with("Shortcut clashes: not all could be read (")
                && partly[1].contains("denied"),
            "{partly:?}"
        );
        // Flow's list unreadable: its other entries can't be told current, so none is a clash.
        fs::remove_file(&list).unwrap();
        gnome.set("anomaly.hex", "[]");
        let unlisted = check("GNOME", "Ctrl+Space");
        assert!(
            unlisted[0].starts_with(
                "Shortcut clashes: none seen for Ctrl+Space, but not all could be read"
            ) && unlisted[0].contains("Flow's list"),
            "{unlisted:?}"
        );
    }

    /// v9 ticket 05 (wispr-flow 10, 15): doctor's and Dictation health's Flow lines for every
    /// installation, offline (a made-up /proc, launchers and GNOME). A remount or a new version
    /// alone changes nothing to worry about; a renamed helper, a removed launcher or a desktop
    /// without the shortcut portal each says what it changed; an unknown version is unavailable.
    #[test]
    fn the_compatibility_suite_reads_each_installation_offline() {
        let keys = crate::mappings::parse_shortcut("Ctrl+Space").unwrap();
        let gnome = Gnome::new();
        type Case = (&'static str, fn(&Tree), &'static str);
        let renamed: fn(&Tree) = |t| {
            t.start(20, 1, "/tmp/runtime");
            t.start(21, 20, &format!("{IMAGE}/Wispr Flow"));
            t.start(
                23,
                21,
                &format!("{IMAGE}/resources/rust-native-helper/flow-helper-2"),
            );
        };
        let cases: [Case; 9] = [
            (
                "AppImage",
                |t| t.image(IMAGE),
                "running; portal helper ready",
            ),
            (
                "AppImage, remounted",
                |t| t.image("/tmp/.mount_WisprFq81xZ"),
                "running; portal helper ready",
            ),
            ("RPM", Tree::rpm, "running; keyboard capture unverified"),
            (
                "mixed: AppImage and an RPM leftover",
                |t| {
                    t.image(IMAGE);
                    t.start(11, 1, RPM_HELPER)
                },
                "running; portal helper ready",
            ),
            (
                "missing",
                |t| {
                    fs::remove_file(t.0.join(ENTRIES[0])).unwrap();
                    fs::remove_file(t.0.join(ENTRIES[1])).unwrap()
                },
                "not installed",
            ),
            (
                "extracted",
                |t| t.image("/tmp/appimage_extracted_0a1b2c"),
                "running; portal helper ready",
            ),
            (
                "stale helper",
                |t| t.start(23, 1, &format!("{IMAGE}/{IMAGE_HELPER}")),
                "stale Flow helper",
            ),
            (
                "renamed helper",
                renamed,
                "running; waiting for the portal helper",
            ),
            (
                "removed launcher",
                |t| {
                    t.image(IMAGE);
                    fs::remove_file(t.0.join(ENTRIES[0])).unwrap();
                    fs::remove_file(t.0.join(ENTRIES[1])).unwrap()
                },
                "not installed",
            ),
        ];
        let apps = ["anomaly.hex".to_owned()];
        let read_with = |tree: &Tree, session: &str, keys: &[String]| {
            health_in(
                &tree.proc(),
                Ok(tree.launchers()),
                Ok(tree.0.join("config")),
                [session, "GNOME"],
                keys,
                &apps,
                &mut |args| gnome.run(args),
            )
        };
        let read = |tree: &Tree, session: &str| read_with(tree, session, &keys);
        let new = |name| {
            let tree = Tree::new(name);
            fs::create_dir_all(tree.0.join("config/Wispr Flow")).unwrap();
            fs::write(tree.0.join("config").join(APPROVED), FLOW_LIST).unwrap();
            fs::write(
                tree.0.join("config/Wispr Flow/db-health.json"),
                r#"{"lastLaunchedVersion":"1.6.1898"}"#,
            )
            .unwrap();
            tree
        };
        let mut wrong = Vec::new();
        // Whether each stops dictation: missing, a stale helper, no helper, no launcher do.
        let stops = [false, false, false, false, true, false, true, true, true];
        for ((name, setup, state), stops) in cases.into_iter().zip(stops) {
            let tree = new("flow-suite");
            setup(&tree);
            let lines = read(&tree, "wayland");
            if !lines[0].contains(state)
                || blocks(&lines[0]) != stops
                || lines[1] != "Wispr Flow version: 1.6.1898 (last launched, as Flow records it)"
            {
                wrong.push(format!("{name}: {lines:#?}"));
            }
            // An update alone: the same lines but the version, and nothing more to worry about.
            fs::write(
                tree.0.join("config/Wispr Flow/db-health.json"),
                r#"{"lastLaunchedVersion":"1.7.20"}"#,
            )
            .unwrap();
            let updated = read(&tree, "wayland");
            let problems =
                |lines: &[String]| lines.iter().filter(|l| l.starts_with("Problem")).count();
            if updated[1] != "Wispr Flow version: 1.7.20 (last launched, as Flow records it)"
                || updated[..1] != lines[..1]
                || updated[2..] != lines[2..]
                || problems(&updated) != problems(&lines)
            {
                wrong.push(format!("{name}, updated: {updated:#?}"));
            }
        }
        // A remount is the same installation: the same lines.
        let [a, b] = [IMAGE, "/tmp/.mount_WisprFq81xZ"].map(|mount| {
            let tree = new("flow-suite-mount");
            tree.image(mount);
            read(&tree, "wayland")
        });
        assert_eq!(a, b);
        assert!(a.iter().all(|l| !l.starts_with("Problem")), "{a:#?}");
        assert!(
            a.iter().any(|l| l.contains("the desktop approved it")),
            "{a:#?}"
        );
        assert!(a.iter().all(|l| !blocks(l)), "{a:#?}");
        // No shortcut recorded: Hold to talk is refused, a problem, with where to fix it.
        let tree = new("flow-suite-unrecorded");
        tree.image(IMAGE);
        let unrecorded = read_with(&tree, "wayland", &[]);
        let last = unrecorded.last().unwrap();
        assert!(
            last.starts_with("Problem · Flow shortcut: none recorded")
                && last.contains("8 System › Hold to talk › Push-to-talk shortcut")
                && blocks(last),
            "{unrecorded:#?}"
        );
        // Unsupported here: no session type, no portal, no version on record.
        let tree = new("flow-suite-platform");
        tree.image(IMAGE);
        let unknown = read(&tree, "");
        assert!(
            unknown
                .iter()
                .any(|l| l.contains("not verified") && l.contains("session type")),
            "{unknown:#?}"
        );
        gnome.set(
            "portal",
            "ERR No such interface “org.freedesktop.portal.GlobalShortcuts”",
        );
        let portal = read(&tree, "wayland");
        assert!(
            portal
                .iter()
                .any(|l| l.contains("not verified") && l.contains("No such interface")),
            "{portal:#?}"
        );
        fs::remove_file(tree.0.join("config/Wispr Flow/db-health.json")).unwrap();
        let version = &read(&tree, "wayland")[1];
        assert!(
            version.starts_with("Wispr Flow version: unavailable (file I/O: Flow's db-health.json"),
            "{version}"
        );
        fs::write(
            tree.0.join("config/Wispr Flow/db-health.json"),
            r#"{"lastLaunchedVersion":"1.6; rm -rf"}"#,
        )
        .unwrap();
        let version = &read(&tree, "wayland")[1];
        assert!(
            version.starts_with("Wispr Flow version: unavailable (validation:"),
            "{version}"
        );
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }
}

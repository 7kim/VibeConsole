//! v9 ticket 11: how a save reaches the disk. Files that belong together are replaced as one
//! set: until all are in place [`JOURNAL`] holds what each held before and gets, so a writer
//! that stops anywhere leaves the old set or the new one, never a mix. Also the copies kept in history when
//! a newer VibeConsole first saves over older files, and putting one back.
//!
//! This covers a stopped process, not a power cut: the folder itself isn't synced.
use super::{Config, FILES, Renames, keep_history, on_disk, read_files, write_new};
use crate::{Result, Stage, mappings, staged};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

/// In the config folder only while a save replaces its files.
pub(super) const JOURNAL: &str = ".unfinished-save.json";

/// What a save gives one file, and what it held before (None: no file).
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Change {
    old: Option<String>,
    new: Option<String>,
}
/// A save under way or stopped: its files, by path in the folder.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Record {
    version: u64,
    files: BTreeMap<String, Change>,
}
/// A save that stopped before all its files were in place.
pub(super) struct Unfinished {
    /// What each file that is still as the save found or left it held before.
    files: BTreeMap<String, Option<String>>,
    /// Files changed since by someone else: used as they are.
    pub(super) changed_since: Vec<String>,
}
impl Unfinished {
    /// The save that stopped in `dir`, if one did. Only reads.
    pub(super) fn read(dir: &Path) -> Result<Option<Self>> {
        let Some(record) = Record::read(dir)? else {
            return Ok(None);
        };
        let (mut files, mut changed_since) = (BTreeMap::new(), Vec::new());
        let mut in_place = true;
        for (file, Change { old, new }) in record.files {
            let now = read_text(&dir.join(&file)).map_err(staged(Stage::ConfigRecovery))?;
            if now == old || now == new {
                in_place &= now == new;
                files.insert(file, old);
            } else {
                changed_since.push(file);
            }
        }
        Ok((!in_place).then_some(Self {
            files,
            changed_since,
        }))
    }
    /// The files that go back to what they held.
    pub(super) fn files(&self) -> impl Iterator<Item = &str> {
        self.files.keys().map(String::as_str)
    }
}
impl Record {
    fn read(dir: &Path) -> Result<Option<Self>> {
        let path = dir.join(JOURNAL);
        let refused = |why: String| {
            let path = path.display();
            staged(Stage::ConfigRecovery)(format!(
                "a save stopped halfway and its record {path} can't be used: {why}; nothing changed. Move that file aside to use the config files as they are"
            ))
        };
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(refused(e.to_string())),
        };
        let journal: Self = serde_json::from_str(&text).map_err(|e| refused(e.to_string()))?;
        if journal.version != 1 {
            return Err(refused(format!("its version is {}", journal.version)));
        }
        // It only ever writes inside the folder.
        let inside = |name: &String| {
            let mut parts = Path::new(name).components();
            !name.is_empty() && parts.all(|c| matches!(c, Component::Normal(_)))
        };
        match journal.files.keys().find(|name| !inside(name)) {
            Some(name) => Err(refused(format!("{name:?} isn't in the config folder"))),
            None => Ok(Some(journal)),
        }
    }
}
/// `file`'s text as the last whole save left it; None when it doesn't exist. A file that exists
/// but can't be read is an error, never taken for a missing one.
pub(super) fn saved_text(
    dir: &Path,
    file: &str,
    unfinished: Option<&Unfinished>,
) -> Result<Option<String>> {
    match unfinished.and_then(|u| u.files.get(file)) {
        Some(old) => Ok(old.clone()),
        None => read_text(&dir.join(file)),
    }
}
fn read_text(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("file I/O: {}: {e}", path.display()).into()),
    }
}
/// `<its whole name>.tmp`, so `mappings.json` and `mappings.json.bak` never share one.
fn staging(path: &Path) -> PathBuf {
    let mut name = path.to_path_buf().into_os_string();
    name.push(".tmp");
    name.into()
}
fn stage(path: &Path, text: &str) -> Result<()> {
    let temporary = staging(path);
    // A save killed before its rename leaves this behind; only the owner-lock holder saves, so
    // it's stale and would block every later save.
    let _ = fs::remove_file(&temporary);
    write_new(&temporary, text.as_bytes())
}
fn remove(path: &Path) -> std::io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}
/// Put back the set a stopped save in `dir` was replacing; a file someone changed since is left
/// alone, and the save's record then goes to history, so no text is lost. For whoever may write
/// the config (it holds the owner lock); everyone else reads that set through [`saved_text`].
/// Stopped itself, it does the same again next time.
pub fn recover(dir: &Path) -> Result<()> {
    let unfinished = Unfinished::read(dir)?;
    let changed_since = (unfinished.as_ref()).is_some_and(|u| !u.changed_since.is_empty());
    let files = unfinished.map(|u| u.files).unwrap_or_default();
    put_back(dir, &files, changed_since)
}
fn put_back(dir: &Path, files: &BTreeMap<String, Option<String>>, keep_record: bool) -> Result<()> {
    let put_back = || -> Result<()> {
        for (file, old) in files {
            let path = dir.join(file);
            match old {
                Some(old) if read_text(&path).ok().flatten().as_ref() != Some(old) => {
                    stage(&path, old)?;
                    fs::rename(staging(&path), &path)?;
                }
                Some(_) => {}
                None => remove(&path)?,
            }
            let _ = fs::remove_file(staging(&path));
            checkpoint()?;
        }
        let journal = dir.join(JOURNAL);
        if keep_record {
            let history = dir.join("history");
            fs::create_dir_all(&history)?;
            let kept = history.join(format!("stopped-save-{}", stamp()?));
            return Ok(fs::rename(&journal, kept)?);
        }
        Ok(remove(&journal)?)
    };
    put_back().map_err(|e| {
        let e = crate::unstaged(&e);
        staged(Stage::ConfigRecovery)(format!(
            "a save stopped halfway and the files before it could not be put back: {e}; VibeConsole tries again at its next start or save"
        ))
    })
}

/// A file and its new text (None: remove it).
pub(super) type NewText = (PathBuf, Option<String>);
/// Give each file in `dir` its new text, all or none: every text is staged first, and a failure
/// puts back the ones already replaced.
pub(super) fn write_all(
    dir: &Path,
    files: &[NewText],
    history: Option<(&Path, &Renames)>,
) -> Result<()> {
    recover(dir)?;
    let failed = |path: &Path, e: &dyn std::fmt::Display, state: &str| {
        let e = crate::unstaged(&e);
        format!("file I/O: cannot save {}: {e}; {state}", path.display())
    };
    let unchanged = "saved config unchanged";
    let mut changed = Vec::new();
    for (path, new) in files {
        let old = read_text(path).map_err(|e| failed(path, &e, unchanged))?;
        if old != *new {
            changed.push((path, new, old));
        }
    }
    let unstage = || {
        for (path, _, _) in &changed {
            let _ = fs::remove_file(staging(path));
        }
    };
    let journal = dir.join(JOURNAL);
    let stage_all = |at: &mut PathBuf| -> Result<()> {
        for (path, new, _) in &changed {
            *at = path.to_path_buf();
            fs::create_dir_all(path.parent().ok_or("configuration path has no parent")?)?;
            if let Some(new) = new {
                stage(path, new)?;
            }
        }
        // One file is replaced whole by its own rename.
        if changed.len() > 1 {
            let mut files = BTreeMap::new();
            for (path, new, old) in &changed {
                let name = path.strip_prefix(dir)?.to_str().ok_or("not a text path")?;
                let (old, new) = (old.clone(), (*new).clone());
                files.insert(name.to_owned(), Change { old, new });
            }
            *at = journal.clone();
            stage(
                &journal,
                &serde_json::to_string(&Record { version: 1, files })?,
            )?;
            fs::rename(staging(&journal), &journal)?;
        }
        Ok(())
    };
    let mut at = dir.to_path_buf();
    if let Err(e) = stage_all(&mut at) {
        let error = failed(&at, &e, unchanged);
        unstage();
        let _ = fs::remove_file(staging(&journal));
        return Err(error.into());
    }
    let replace_all = |at: &mut PathBuf| -> Result<()> {
        for (path, new, _) in &changed {
            *at = path.to_path_buf();
            checkpoint()?;
            match new {
                Some(_) => fs::rename(staging(path), path)?,
                None => remove(path)?,
            }
            checkpoint()?;
        }
        // From here on the new set is the saved one.
        if changed.len() > 1 {
            *at = journal.clone();
            fs::remove_file(&journal)?;
        }
        Ok(())
    };
    if let Err(e) = replace_all(&mut at) {
        unstage();
        let old = (changed.iter()).filter_map(|(path, _, old)| {
            let name = path.strip_prefix(dir).ok()?.to_str()?;
            Some((name.to_owned(), old.clone()))
        });
        return Err(match put_back(dir, &old.collect(), false) {
            Ok(()) => failed(&at, &e, unchanged),
            Err(r) => failed(&at, &e, &r.to_string()),
        }
        .into());
    }
    // v7.7 ticket 163: what this save replaced goes to history; best effort, never blocks.
    if let Some((dir, renames)) = history {
        let replaced = (changed.into_iter())
            .filter_map(|(path, _, old)| Some((path.as_path(), old?)))
            .collect::<Vec<_>>();
        let _ = keep_history(dir, &replaced, renames);
    }
    Ok(())
}

/// Copies of the five files, in the history folder: from before a newer format's first save
/// (`config restore` puts the newest back), and from before a restore.
const UPGRADE: &str = "before-upgrade-";
const RESTORE: &str = "before-restore-";

fn stamp() -> Result<String> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
    Ok(format!("{:020}", now.as_nanos()))
}
/// Copy the five files as they are saved now into a folder of their own.
fn copy_set(path: &Path, kind: &str, texts: &[Option<String>]) -> Result<PathBuf> {
    let to = mappings::history_dir(path).join(format!("{kind}{}", stamp()?));
    let making = staging(&to);
    let make = || -> Result<()> {
        fs::create_dir_all(&making)?;
        for (file, text) in FILES.iter().zip(texts) {
            if let Some(text) = text {
                write_new(&making.join(file), text.as_bytes())?;
            }
        }
        Ok(fs::rename(&making, &to)?)
    };
    if let Err(e) = make() {
        let _ = fs::remove_dir_all(&making);
        let to = to.display();
        return Err(format!(
            "file I/O: cannot keep a copy of the config files in {to}: {e}; saved config unchanged"
        )
        .into());
    }
    Ok(to)
}
/// The newest copy from before an upgrade.
pub(super) fn newest_copy(path: &Path) -> Option<PathBuf> {
    let whole = |name: &str| {
        (name.strip_prefix(UPGRADE)).is_some_and(|s| s.bytes().all(|b| b.is_ascii_digit()))
    };
    (fs::read_dir(mappings::history_dir(path)).ok()?.flatten())
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter(|e| e.file_name().to_str().is_some_and(whole))
        .map(|e| e.path())
        .max()
}
/// Before the first save over files of an older format: keep them as they are. The copy isn't
/// a history step, so newer steps never push it out.
pub(crate) fn keep_older_files(path: &Path) -> Result<()> {
    let texts = on_disk(super::folder(path)?)?;
    let older = |(file, text): (&&str, &Option<String>)| {
        let value = serde_json::from_str::<serde_json::Value>(text.as_deref()?).ok()?;
        Some(value["version"].as_u64()? < super::newest(file))
    };
    if !FILES.iter().zip(&texts).any(|f| older(f) == Some(true)) {
        return Ok(());
    }
    // Already kept: that save failed, or the copy was put back.
    if newest_copy(path).is_some_and(|copy| on_disk(&copy).is_ok_and(|kept| kept == texts)) {
        return Ok(());
    }
    copy_set(path, UPGRADE, &texts).map(|_| ())
}
/// The copy [`restore_copy`] puts back.
pub fn upgrade_copy(path: &Path) -> Result<PathBuf> {
    newest_copy(path).ok_or_else(|| {
        "validation: no copy from before an upgrade in the history folder; nothing changed".into()
    })
}
/// Put the files from before the last upgrade back; the ones they replace are copied first.
/// Returns that copy's folder. For whoever holds the owner lock.
pub fn restore_copy(path: &Path) -> Result<PathBuf> {
    let dir = super::folder(path)?;
    let copy = upgrade_copy(path)?;
    let old = on_disk(&copy)?;
    if old.iter().all(Option::is_none) {
        return Err(format!("validation: {} is empty; nothing changed", copy.display()).into());
    }
    read_files(&copy, Config::default()).map_err(|e| format!("{e}; nothing changed"))?;
    recover(dir)?;
    let aside = copy_set(path, RESTORE, &on_disk(dir)?)?;
    let files = (FILES.iter().zip(old))
        .map(|(file, text)| (dir.join(file), text))
        .collect::<Vec<_>>();
    // Its history step keeps the older steps' chain whole, so Undo still works after it.
    write_all(
        dir,
        &files,
        Some((&mappings::history_dir(path), &Renames::default())),
    )?;
    Ok(aside)
}

/// Tests stop the writer here: before and after each replacement.
#[cfg(not(test))]
fn checkpoint() -> std::io::Result<()> {
    Ok(())
}
#[cfg(test)]
use tests::checkpoint;

#[cfg(test)]
mod tests {
    use super::super::{MAPPINGS_VERSION, tests as config_tests};
    use super::*;
    use std::cell::Cell;

    #[derive(Clone, Copy, PartialEq)]
    enum Stop {
        Fail,
        Kill,
    }
    thread_local!(static STOP: Cell<Option<(usize, Stop)>> = const { Cell::new(None) });
    pub(super) fn checkpoint() -> std::io::Result<()> {
        match STOP.get() {
            Some((0, stop)) => {
                STOP.set(None);
                if stop == Stop::Kill {
                    // SAFETY: ends this child process, as a kill from outside would.
                    unsafe { libc::raise(libc::SIGKILL) };
                }
                Err(std::io::Error::other("stopped by the test"))
            }
            Some((n, stop)) => {
                STOP.set(Some((n - 1, stop)));
                Ok(())
            }
            None => Ok(()),
        }
    }
    type Set = [Option<String>; 5];
    fn set(dir: &Path) -> Set {
        FILES.map(|f| fs::read_to_string(dir.join(f)).ok())
    }
    fn put(dir: &Path, set: &Set) {
        let _ = fs::remove_dir_all(dir);
        fs::create_dir_all(dir).unwrap();
        for (file, text) in FILES.iter().zip(set) {
            if let Some(text) = text {
                fs::write(dir.join(file), text).unwrap();
            }
        }
        super::super::forget(&dir.join("mappings.tsv"));
    }
    /// Two whole setups that differ in every file, as saved now.
    fn setups(name: &str) -> (PathBuf, [Config; 2], [Set; 2]) {
        let dir = config_tests::folder(name);
        let path = dir.join("mappings.tsv");
        let configs = config_tests::two_setups();
        let sets = configs.each_ref().map(|config| {
            put(&dir, &Default::default());
            mappings::save_config(&path, config).unwrap();
            set(&dir)
        });
        for i in 0..5 {
            assert_ne!(sets[0][i], sets[1][i], "{} differs", FILES[i]);
        }
        (dir, configs, sets)
    }
    /// The old setup as files of the version before this format, one of them missing.
    fn older(dir: &Path, set: &Set, missing: Option<&str>) -> Set {
        put(dir, set);
        config_tests::before_v25(dir);
        if let Some(file) = missing {
            fs::remove_file(dir.join(file)).unwrap();
        }
        super::super::forget(&dir.join("mappings.tsv"));
        self::set(dir)
    }

    /// The record of a save from `old` to `new`.
    fn stopped(old: &Set, new: &Set) -> String {
        let files = FILES
            .iter()
            .zip(old.iter().zip(new))
            .map(|(file, (old, new))| {
                let (old, new) = (old.clone(), new.clone());
                (file.to_string(), Change { old, new })
            });
        let files = files.collect();
        serde_json::to_string(&Record { version: 1, files }).unwrap()
    }

    /// The process the next test kills: one save or restore in the folder it's given.
    #[test]
    #[ignore = "run by a_killed_writer_leaves_one_whole_set"]
    fn writer_to_kill() {
        let Ok(dir) = std::env::var("VIBECONSOLE_TEST_WRITER") else {
            return;
        };
        let path = Path::new(&dir).join("mappings.tsv");
        let at = std::env::var("VIBECONSOLE_TEST_STOP").unwrap();
        STOP.set(Some((at.parse().unwrap(), Stop::Kill)));
        if std::env::var_os("VIBECONSOLE_TEST_RESTORE").is_some() {
            restore_copy(&path).unwrap();
        } else {
            mappings::load_config(&path).unwrap();
            mappings::save_config(&path, &config_tests::two_setups()[1]).unwrap();
        }
    }
    fn run_writer(dir: &Path, at: usize, restore: bool) -> bool {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child
            .args([
                "--exact",
                "config::store::tests::writer_to_kill",
                "--ignored",
            ])
            .env("VIBECONSOLE_TEST_WRITER", dir)
            .env("VIBECONSOLE_TEST_STOP", at.to_string());
        if restore {
            child.env("VIBECONSOLE_TEST_RESTORE", "1");
        }
        use std::os::unix::process::ExitStatusExt;
        let done = child.output().unwrap();
        let killed = done.status.signal() == Some(libc::SIGKILL);
        let said = String::from_utf8_lossy(&done.stdout).into_owned();
        assert!(
            killed || (done.status.success() && said.contains("1 passed")),
            "{said}"
        );
        killed
    }

    /// A writer killed before and after each replacement, in a save over older files (all
    /// there, or one missing) and in a restore: what is read, and what the next owner has on
    /// disk, is one whole set; again after that too.
    #[test]
    fn a_killed_writer_leaves_one_whole_set() {
        std::thread::scope(|scope| {
            for (missing, restore) in [
                (None, false),
                (Some("lights.json"), false),
                (None, true),
                (Some("lights.json"), true),
            ] {
                scope.spawn(move || {
                    let name = format!("killed-{}-{restore}", missing.is_some());
                    let (dir, configs, [first, new]) = setups(&name);
                    let path = dir.join("mappings.tsv");
                    let old = older(&dir, &first, missing);
                    let old_config = mappings::load_config(&path).unwrap();
                    let (from, to, configs) = match restore {
                        false => (&old, &new, [&old_config, &configs[1]]),
                        true => (&new, &old, [&configs[1], &old_config]),
                    };
                    let mut kills = 0;
                    for at in 0.. {
                        put(&dir, from);
                        if restore {
                            let texts = old.to_vec();
                            copy_set(&path, UPGRADE, &texts).unwrap();
                        }
                        let killed = run_writer(&dir, at, restore);
                        super::super::forget(&path);
                        // Read without the owner lock, nothing changes on disk.
                        let before = config_tests::whole_folder(&dir);
                        let read = mappings::read_config(&path).unwrap();
                        assert_eq!(config_tests::whole_folder(&dir), before);
                        // Killed after the last file: all of it is there.
                        let done = !killed || at == 9;
                        assert_eq!(read, *configs[usize::from(done)], "{name} at {at}");
                        for again in 0..2 {
                            recover(&dir).unwrap();
                            let whole = if done { to } else { from };
                            assert!(set(&dir) == *whole, "{name} at {at}, {again}");
                            assert!(!dir.join(JOURNAL).exists());
                            assert_eq!(mappings::load_config(&path).unwrap(), read);
                        }
                        if !killed {
                            break;
                        }
                        kills += 1;
                    }
                    assert_eq!(kills, 10, "before and after each of the five files");
                    fs::remove_dir_all(dir).unwrap();
                });
            }
        });
    }

    /// Enhancement 9: a replacement that fails, at each of the five files, puts every file back,
    /// and a recovery that is stopped goes on where it was.
    #[test]
    fn a_failed_replacement_at_any_file_keeps_every_file() {
        let (dir, configs, [old, new]) = setups("failed-replacement");
        let path = dir.join("mappings.tsv");
        for at in 0..10 {
            put(&dir, &old);
            mappings::load_config(&path).unwrap();
            STOP.set(Some((at, Stop::Fail)));
            let error = mappings::save_config(&path, &configs[1]).unwrap_err();
            let error = error.to_string();
            assert!(
                error.starts_with("file I/O: cannot save")
                    && error.contains(FILES[at / 2])
                    && error.ends_with("saved config unchanged"),
                "{error}"
            );
            let files = config_tests::whole_folder(&dir);
            assert_eq!(files.len(), 5, "nothing else is left: {files:?}");
            assert!(set(&dir) == old, "at {at}");
            mappings::save_config(&path, &configs[1]).unwrap();
            assert!(set(&dir) == new, "the next save works");
        }
        // The record of a save stopped after two files; its recovery stops too.
        put(&dir, &old);
        for file in &FILES[..2] {
            let at = FILES.iter().position(|f| f == file).unwrap();
            fs::write(dir.join(file), new[at].as_ref().unwrap()).unwrap();
        }
        let record = stopped(&old, &new);
        fs::write(dir.join(JOURNAL), &record).unwrap();
        STOP.set(Some((1, Stop::Fail)));
        let error = recover(&dir).unwrap_err().to_string();
        assert!(error.starts_with("config recovery: "), "{error}");
        assert_eq!(mappings::read_config(&path).unwrap(), configs[0]);
        recover(&dir).unwrap();
        assert!(set(&dir) == old);
        // Files changed since the stop are nobody's to undo: one hand edit stays beside the old
        // files, and once every file moved on, all stay. The record goes to history.
        fs::write(dir.join(JOURNAL), &record).unwrap();
        fs::write(dir.join(FILES[1]), new[1].as_ref().unwrap()).unwrap();
        let edited = old[0].as_ref().unwrap().replace("\n}", "\n\n}");
        assert_ne!(Some(&edited), old[0].as_ref());
        fs::write(dir.join(FILES[0]), &edited).unwrap();
        let said = super::super::report(&path).join("\n");
        assert!(
            said.contains(&format!("{} changed since", FILES[0])),
            "{said}"
        );
        assert_eq!(mappings::read_config(&path).unwrap(), configs[0]);
        recover(&dir).unwrap();
        let mut mended = old.clone();
        mended[0] = Some(edited);
        assert!(set(&dir) == mended && !dir.join(JOURNAL).exists());
        let kept = fs::read_dir(dir.join("history")).unwrap().next().unwrap();
        assert_eq!(fs::read_to_string(kept.unwrap().path()).unwrap(), record);
        assert!(mappings::history(&path).is_empty(), "not a step to undo");
        fs::write(dir.join(JOURNAL), &record).unwrap();
        let mut later = new.clone();
        later[0] = mended[0].clone();
        for (file, text) in FILES.iter().zip(&later) {
            fs::write(dir.join(file), text.as_ref().unwrap()).unwrap();
        }
        recover(&dir).unwrap();
        assert!(set(&dir) == later && !dir.join(JOURNAL).exists());
        // A record that leaves the folder, or can't be read, is refused and nothing changes.
        for bad in [
            r#"{"version":1,"files":{"../settings.json":{"old":"x","new":null}}}"#,
            r#"{"version":1,"files":{"/tmp/settings.json":{"old":null,"new":"x"}}}"#,
            r#"{"version":2,"files":{}}"#,
            "{",
        ] {
            fs::write(dir.join(JOURNAL), bad).unwrap();
            let before = config_tests::whole_folder(&dir);
            for error in [
                recover(&dir).unwrap_err(),
                mappings::load_config(&path).unwrap_err(),
                mappings::save_config(&path, &configs[1]).unwrap_err(),
            ] {
                let error = error.to_string();
                assert!(
                    error.starts_with("config recovery: ") && error.contains(JOURNAL),
                    "{error}"
                );
            }
            assert_eq!(config_tests::whole_folder(&dir), before);
        }
        fs::remove_dir_all(dir).unwrap();
    }

    /// The first save over older files keeps them, once, where newer saves don't push them out;
    /// a restore puts them back, keeps what it replaces, and can be undone. A copy that can't be
    /// kept refuses the save.
    #[test]
    fn older_files_are_kept_before_the_first_save_and_come_back() {
        let (dir, configs, [first, _]) = setups("older-kept");
        let path = dir.join("mappings.tsv");
        let error = restore_copy(&path).unwrap_err().to_string();
        assert!(error.contains("no copy from before an upgrade"), "{error}");
        let old = older(&dir, &first, None);
        let old_config = mappings::load_config(&path).unwrap();
        assert_eq!(old_config, configs[0], "every value moved");
        assert!(set(&dir) == old, "loading changes nothing");
        fs::write(dir.join("history"), "in the way").unwrap();
        let error = mappings::save_config(&path, &configs[1]).unwrap_err();
        assert!(
            error.to_string().contains("saved config unchanged"),
            "{error}"
        );
        assert!(set(&dir) == old);
        fs::remove_file(dir.join("history")).unwrap();

        mappings::save_config(&path, &configs[1]).unwrap();
        for combo_ms in 60..75 {
            let mut next = configs[1].clone();
            next.tuning.combo_ms = combo_ms;
            mappings::save_config(&path, &next).unwrap();
        }
        let copy = newest_copy(&path).unwrap();
        assert!(set(&copy) == old, "as they were, byte for byte");
        assert_eq!(mappings::history(&path).len(), mappings::HISTORY);
        let copies = |kind: &str| {
            (fs::read_dir(dir.join("history")).unwrap().flatten())
                .filter(|e| e.file_name().to_string_lossy().starts_with(kind))
                .count()
        };
        assert_eq!(copies(UPGRADE), 1, "once");

        let newest = set(&dir);
        super::super::forget(&path);
        let aside = restore_copy(&path).unwrap();
        assert!(set(&dir) == old && set(&aside) == newest);
        assert_eq!(mappings::load_config(&path).unwrap(), old_config);
        // Undo takes the restore back; it is a first save over older files again.
        let last = mappings::history(&path)[0].0.clone();
        mappings::restore(&path, &last).unwrap();
        assert!(set(&dir) == newest);
        assert_eq!((copies(UPGRADE), copies(RESTORE)), (1, 1));
        let value: serde_json::Value = serde_json::from_str(newest[3].as_ref().unwrap()).unwrap();
        assert_eq!(value["version"], MAPPINGS_VERSION);
        fs::remove_dir_all(dir).unwrap();
    }
}

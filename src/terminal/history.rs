//! 2 Mappings' Undo last change and History.

use super::*;
use vibeconsole_core::config::{Earlier, before, save_renaming};

/// What a save changed: `older` is the setup before it, `newer` the config after it.
fn change(older: &Earlier, newer: &mappings::Config) -> String {
    let renamed = (older.renames.iter().rev())
        .map(|(new, old)| format!("prompt {old} renamed to {new}"))
        .collect::<Vec<_>>();
    let summary = mappings::change_summary(&older.config, newer);
    match older.config.mappings == newer.mappings {
        _ if renamed.is_empty() => summary,
        true => renamed.join(", "),
        false => format!("{}; {summary}", renamed.join(", ")),
    }
}
/// v7.7 ticket 163: the newest history entry against `current`: `14:02 · <what changed>`.
pub(super) fn last_change(
    path: &Path,
    current: &mappings::Config,
) -> Result<Option<(Earlier, String)>> {
    let Some((file, secs)) = mappings::history(path).into_iter().next() else {
        return Ok(None);
    };
    let older = before(&file, current).map_err(stage(Stage::FileIo))?;
    let change = format!("{} · {}", clock(secs), change(&older, current));
    Ok(Some((older, change)))
}
/// Save the setup `next`, its prompt renames included (v9 ticket 130). Presets that couldn't
/// follow them are named, until Back. False: Esc at a question, nothing saved.
fn put_back(
    ui: &mut impl Ui,
    path: &Path,
    current: &mappings::Config,
    next: Earlier,
) -> Result<bool> {
    let Earlier { config, renames } = next;
    let mut unreadable = Vec::new();
    let saved = save_with_agent_folders(ui, current, config, &mut |config| {
        unreadable = save_renaming(path, config, &renames)?;
        Ok(())
    });
    // Also after an error that came after the save (the old file couldn't be removed).
    if mappings::load_config(path).is_ok_and(|now| now != *current) {
        let mut renamed = current.clone();
        // One at a time: a later rename may use a name an earlier one freed.
        for (from, to) in &renames {
            let old = renamed.clone();
            renamed.rename_prompt(from, to);
            ui.renamed_prompt(&old, &renamed);
        }
    }
    if !unreadable.is_empty() {
        let title = format!(
            "The prompt has its other name again. Presets that can't be read stay as they are: {}",
            unreadable.join(", ")
        );
        choose(ui, &title, &strings(&["Back"]))?;
    }
    saved
}
/// v7.7 ticket 163: Undo: put back the file the last save replaced (atomically; the undo
/// itself lands in history, so Undo again redoes it).
pub(super) fn undo_last(ui: &mut impl Ui, path: &Path) -> Result<Option<String>> {
    let current = mappings::load_config(path)?;
    let (next, change) =
        last_change(path, &current)?.ok_or("validation: history: nothing to undo yet")?;
    let saved = put_back(ui, path, &current, next)?;
    Ok(saved.then(|| format!("Undone: {change}. Undo again to redo it.")))
}
/// v7.7 ticket 163: History: the last ten saves, each `HH:MM · what that save changed`;
/// Enter puts one back (which can be undone too).
pub(super) fn history_menu(ui: &mut impl Ui, path: &Path) -> Result<Option<String>> {
    let entries = mappings::history(path);
    if entries.is_empty() {
        choose(ui, "History: no saves yet.", &strings(&["Back"]))?;
        return Ok(None);
    }
    let current = mappings::load_config(path)?;
    let mut newer = current.clone();
    let mut rows = Vec::new();
    for (file, secs) in &entries {
        // An unreadable entry ends the list: every older row would be compared against it.
        let older = match before(file, &newer) {
            Ok(older) => older,
            Err(e) => {
                rows.push(format!("{} · (unreadable: {e})", clock(*secs)));
                break;
            }
        };
        rows.push(format!("{} · {}", clock(*secs), change(&older, &newer)));
        newer = older.config;
    }
    let Some(index) = choose(
        ui,
        "History · your last 10 saves, newest first · Enter puts the setup back to before that save",
        &rows,
    )?
    else {
        return Ok(None);
    };
    let next = mappings::config_before_history(path, &entries[index].0, &current)?;
    let saved = put_back(ui, path, &current, next)?;
    Ok(saved.then(|| {
        format!(
            "Put back: before {}. Undo to go forward again.",
            rows[index]
        )
    }))
}

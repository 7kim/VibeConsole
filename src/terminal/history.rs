//! 2 Mappings' Undo last change and History.

use super::*;
use vibeconsole_core::config::{Earlier, Renames, before, save_renaming};
use vibeconsole_core::session::gather::{change, last_change};

/// Save the setup `next`, its renames included (v9 tickets 130 and 155). Presets that couldn't
/// follow them are named, until Back. Returns what to say (`done`, unless a sent prompt
/// stays in Done); None: Esc at a question, nothing saved.
fn put_back(
    ui: &mut impl Ui,
    path: &Path,
    current: &mappings::Config,
    next: Earlier,
    done: String,
) -> Result<Option<String>> {
    let Earlier {
        mut config,
        mut renames,
    } = next;
    let sent = keep_used_up(path, &mut config, &mut renames)?;
    // The step being put back is the send's own: saving would write nothing.
    if !sent.is_empty() && config == *current && renames == Default::default() {
        return Ok(Some(format!(
            "Nothing changed: sent already, in 4 Prompts › Done: {sent}. History goes further back."
        )));
    }
    let mut unreadable = Vec::new();
    let saved = save_with_agent_folders(ui, current, config, &mut |config| {
        unreadable = save_renaming(path, config, &renames)?;
        Ok(())
    });
    // Also after an error that came after the save (the old file couldn't be removed).
    if mappings::load_config(path).is_ok_and(|now| now != *current) {
        let mut renamed = current.clone();
        // One at a time: a later rename may use a name an earlier one freed.
        for (from, to) in &renames.prompts {
            let old = renamed.clone();
            renamed.rename_prompt(from, to);
            ui.renamed_prompt(&old, &renamed);
        }
        for (from, to) in &renames.projects {
            let old = renamed.clone();
            renamed.rename_project(from, to);
            ui.renamed_prompt(&old, &renamed);
        }
    }
    if !unreadable.is_empty() {
        let kept = unreadable.join(", ");
        let title = match renames.projects.is_empty() {
            true => format!(
                "The prompt has its other name again. Presets that can't be read stay as they are: {kept}"
            ),
            false => format!(
                "The other names are back. Presets that can't be changed stay as they are: {kept}"
            ),
        };
        choose(ui, &title, &strings(&["Back"]))?;
    }
    Ok(saved?.then(|| match sent.is_empty() {
        true => done,
        false => format!("{done} Sent already, stays in 4 Prompts › Done: {sent}."),
    }))
}
/// A prompt sent once since `config` was saved, marked single-use in it or only later, has its
/// file in Done, and putting back moves no file: it stays used up, with no rename left to make.
/// Returns those names.
fn keep_used_up(
    path: &Path,
    config: &mut mappings::Config,
    renames: &mut Renames,
) -> Result<String> {
    let dir = crate::actions::prompts_dir_for(path)?;
    let (mut sent, mut gone) = (Vec::new(), BTreeSet::new());
    for name in &config.prompts_named() {
        // Its file's name now: back through the renames still to be made.
        let (mut file, mut chain) = (name, Vec::new());
        for (i, (from, to)) in renames.prompts.iter().enumerate().rev() {
            if to == file {
                file = from;
                chain.push(i);
            }
        }
        if !dir.join(file).is_file() && dir.join(DONE).join(file).is_file() {
            sent.push(name.clone());
            gone.extend(chain);
        }
    }
    for i in gone.into_iter().rev() {
        renames.prompts.remove(i);
    }
    let names = sent.iter().map(String::as_str).collect::<Vec<_>>();
    config.forget_prompts(&names)?;
    Ok(names.join(", "))
}
/// v7.7 ticket 163: Undo: put back the file the last save replaced (atomically; the undo
/// itself lands in history, so Undo again redoes it).
pub(super) fn undo_last(ui: &mut impl Ui, path: &Path) -> Result<Option<String>> {
    let current = mappings::load_config(path)?;
    let (next, change) =
        last_change(path, &current)?.ok_or("validation: history: nothing to undo yet")?;
    let done = format!("Undone: {change}. Undo again to redo it.");
    put_back(ui, path, &current, next, done)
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
    let done = format!(
        "Put back: before {}. Undo to go forward again.",
        rows[index]
    );
    put_back(ui, path, &current, next, done)
}

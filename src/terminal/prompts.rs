//! 4 Prompts' pages: the saved prompts, their categories, and Done.

use super::*;

/// Saved prompts beside the configuration, sorted; editor scratch files are hidden.
/// The saved prompts in `dir`; none while it doesn't exist. A read: it creates nothing (v9
/// ticket 51: the status refresh reads it, so Dictation health once made `prompts/`).
pub(super) fn prompt_files(dir: &Path) -> Result<Vec<String>> {
    let read = match std::fs::read_dir(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        read => read.map_err(stage(Stage::FileIo))?,
    };
    let mut files = read
        .filter_map(|e| e.ok())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| mappings::simple_name(name) && dir.join(name).is_file())
        .collect::<Vec<_>>();
    files.sort();
    Ok(files)
}

/// What a prompt name may be: it can't leave the prompts folder (v7.9 ticket 15: nor be
/// the Done folder's name).
pub(super) const PROMPT_NAME_RULE: &str =
    "prompt names are letters, digits, '-', '_' and '.', not starting with '.', and not done";
pub(super) fn prompt_name(name: &str) -> bool {
    mappings::simple_name(name) && name != DONE
}

/// Edit (or create) prompt `name` on a hidden copy, then rename it into place: a failed or
/// empty edit keeps the old prompt.
pub(super) fn edit_prompt(ui: &mut impl Ui, dir: &Path, name: &str) -> Result<()> {
    edit_prompt_from(ui, dir, name, None, None).map(|_| ())
}
/// `start` (v7.7 ticket 169): the text a new prompt opens with, e.g. one an agent wrote.
/// `config` (v7.9 ticket 284): a saved prompt's config, so the page switches its Single use,
/// saved before the text so a failed config save keeps both; never for Done notes.
pub(super) fn edit_prompt_from(
    ui: &mut impl Ui,
    dir: &Path,
    name: &str,
    start: Option<&str>,
    config: Option<&Path>,
) -> Result<bool> {
    if !prompt_name(name) {
        return Err(PROMPT_NAME_RULE.into());
    }
    let target = dir.join(name);
    let scratch = dir.join(format!(".{name}.edit"));
    let result = (|| -> Result<bool> {
        let was = match config {
            Some(path) => Some(
                (mappings::load_config(path)
                    .map_err(stage(Stage::FileIo))?
                    .single_use)
                    .iter()
                    .any(|n| n == name),
            ),
            None => None,
        };
        let mut single = was;
        // A new prompt starts empty; an existing one that cannot be read is never replaced.
        let old = match std::fs::read(&target) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => start
                .map(|t| format!("{t}\n").into_bytes())
                .unwrap_or_default(),
            other => other?,
        };
        std::fs::create_dir_all(dir)?; // the first prompt makes the folder
        std::fs::write(&scratch, old)?;
        if !prompt_box(ui, &format!("Prompt {name}"), &scratch, single.as_mut())? {
            return Ok(false); // Esc: the saved prompt (or none) stays
        }
        if std::fs::read(&scratch)?.iter().all(u8::is_ascii_whitespace) {
            return Err("validation: prompt is empty; nothing saved".into());
        }
        if let (Some(path), Some(single)) = (config, single) {
            set_single_use(path, name, single)?;
        }
        if let Err(error) = std::fs::rename(&scratch, &target) {
            // The text failed after the flag was saved: put the flag back.
            if let (Some(path), Some(was)) = (config, was) {
                let _ = set_single_use(path, name, was);
            }
            return Err(error.into());
        }
        Ok(true)
    })();
    let _ = std::fs::remove_file(&scratch);
    result.map_err(stage(Stage::FileIo))
}

/// Agents → Prompts: list, read, create, edit, delete (ticket 13), rename (v9 ticket 10).
pub(super) fn prompts_menu(ui: &mut impl Ui, path: &Path) -> Result<()> {
    let dir = crate::actions::prompts_dir_for(path)?;
    loop {
        let files = prompt_files(&dir)?;
        let mut rows = files.clone();
        rows.push("New prompt".into());
        rows.push("Saved prompt sequences…".into()); // v7 ticket 116
        rows.push(format!("Done ({})…", done_files(&dir)?.len())); // v7.9 ticket 15
        let categories = mappings::load_config(path).map_err(stage(Stage::FileIo))?;
        rows.push(format!(
            "Categories ({})…",
            categories.prompt_categories.len()
        )); // v9 ticket 26
        let Some(index) = choose(ui, &format!("Prompts in {}", dir.display()), &rows)? else {
            return Ok(());
        };
        if index == files.len() + 3 {
            categories_menu(ui, path)?;
            continue;
        }
        prompt_choice(ui, path, index)?;
    }
}
/// One row of the Prompts list (v7.7 ticket 152: also a row of 4 Prompts): prompt `index`,
/// then New prompt, Saved prompt sequences, Done (v7.9 ticket 15).
pub(super) fn prompt_choice(ui: &mut impl Ui, path: &Path, index: usize) -> Result<()> {
    let dir = crate::actions::prompts_dir_for(path)?;
    let files = prompt_files(&dir)?;
    if index == files.len() + 2 {
        return done_menu(ui, &dir);
    }

    if index == files.len() + 1 {
        saved_sequences_menu(ui, path)?;
        return Ok(());
    }
    let result = if index == files.len() {
        let mut name = String::new();
        while let Some(entered) = text_entry(ui, "New prompt name", &name)? {
            name = entered;
            if files.contains(&name) {
                not_saved(ui, &format!("validation: prompt {name} already exists"))?;
            } else if !prompt_name(&name) {
                not_saved(ui, &format!("validation: {PROMPT_NAME_RULE}"))?;
            } else {
                match write_new_prompt(ui, path, &dir, &name) {
                    Ok(_) => break,
                    Err(error) => not_saved(ui, &error)?,
                }
            }
        }
        Ok(())
    } else if let Some(name) = files.get(index) {
        loop {
            // v7.9 ticket 15: a single-use prompt says so.
            let config = mappings::load_config(path).map_err(stage(Stage::FileIo))?;
            let single = config.single_use.contains(name);
            // v9 ticket 26: and its category.
            let category = (config.prompt_categories.iter())
                .find(|(_, prompts)| prompts.contains(name))
                .map_or("none", |(category, _)| category.as_str());
            let (title, switch) = match single {
                true => (
                    format!("Prompt {name} (single use: moves to Done once sent)"),
                    "Single use · on",
                ),
                false => (format!("Prompt {name}"), "Single use · off"),
            };
            let category = format!("Category · {category}");
            let project = config.prompt_projects.get(name);
            let project = format!("Project · {}", project.map_or("none", String::as_str));
            let rows = strings(&[
                "Read", "Edit", "Delete", switch, &category, "Rename", &project, "Back",
            ]);
            match choose(ui, &title, &rows)? {
                Some(0) => {
                    let text = std::fs::read_to_string(dir.join(name))
                        .unwrap_or_else(|e| format!("(unreadable: {e})"));
                    choose(ui, &format!("{name}\n\n{text}"), &strings(&["Back"]))?;
                }
                Some(1) => match edit_prompt_from(ui, &dir, name, None, Some(path)) {
                    Ok(true) => break Ok(()),
                    Ok(false) => {}
                    Err(error) => not_saved(ui, &error)?,
                },
                Some(2) => match delete_prompt(ui, path, &dir, name) {
                    Ok(false) => {}
                    done => break done.map(|_| ()),
                },
                // v7.9 ticket 271: switch Single use on the config as it is now (a send or
                // another instance may have saved since the menu was drawn); a failed save
                // keeps the flag as it was; a prompt gone meanwhile is never flagged.
                Some(3) if !dir.join(name).is_file() => {
                    break Err("file I/O: that prompt is gone; reopen Prompts".into());
                }
                Some(3) => {
                    if let Err(error) = set_single_use(path, name, !single) {
                        not_saved(ui, &error)?;
                    }
                }
                Some(4) => {
                    let mut rows = vec!["None · Saved prompts".to_owned()];
                    rows.extend(config.prompt_categories.iter().map(|(c, _)| c.clone()));
                    let title = format!("Category for prompt {name}: the pane it shows in");
                    if let Some(i) = choose(ui, &title, &rows)?
                        && let Err(error) =
                            set_prompt_category(path, &dir, name, (i > 0).then(|| rows[i].as_str()))
                    {
                        not_saved(ui, &error)?;
                    }
                }
                Some(5) => match rename_prompt(ui, path, &dir, name) {
                    Ok(false) => {}
                    done => break done.map(|_| ()),
                },
                Some(6) => {
                    if let Err(error) = prompt_project_menu(ui, path, name) {
                        not_saved(ui, &error)?;
                    }
                }
                _ => break Ok(()),
            }
        }
    } else {
        // The folder changed since the list was shown (an agent or editor removed a file).
        Err("file I/O: that prompt is gone; reopen Prompts".into())
    };
    if let Err(error) = result {
        not_saved(ui, &error)?;
    }
    Ok(())
}

/// v9 ticket 26: prompt `name` into its category in the config as it is now, or (None)
/// into none, in one save; a prompt or category gone meanwhile changes nothing.
pub(super) fn set_prompt_category(
    path: &Path,
    dir: &Path,
    name: &str,
    category: Option<&str>,
) -> Result<()> {
    if !dir.join(name).is_file() {
        return Err("file I/O: that prompt is gone; reopen Prompts".into());
    }
    edit_categories(path, |list| place_prompt_in_category(list, name, category))
}
pub(super) fn place_prompt_in_category(
    list: &mut [(String, Vec<String>)],
    name: &str,
    category: Option<&str>,
) -> Result<()> {
    let index = category
        .map(|category| {
            list.iter()
                .position(|(c, _)| c == category)
                .ok_or("file I/O: that category is gone; reopen Categories")
        })
        .transpose()?;
    for (_, prompts) in list.iter_mut() {
        prompts.retain(|p| p != name);
    }
    if let Some(index) = index {
        list[index].1.push(name.to_owned());
    }
    Ok(())
}

pub(super) fn prompt_category_step<'a>(
    config: &'a mappings::Config,
    name: &str,
) -> (Option<&'a str>, Option<&'a str>) {
    let list = &config.prompt_categories;
    let from = list
        .iter()
        .position(|(_, prompts)| prompts.iter().any(|p| p == name));
    let to = list.get(from.map_or(0, |i| i + 1));
    (
        from.map(|i| list[i].0.as_str()),
        to.map(|(name, _)| name.as_str()),
    )
}

/// Identify the prompt and its next pane from the frame the user saw.
pub(super) struct PromptCategoryMove {
    name: String,
    from: Option<String>,
    to: Option<String>,
    single_use: bool,
}
impl Terminal {
    pub(super) fn prompt_category_move(&self, target: Option<Open>) -> Option<PromptCategoryMove> {
        let name = self.pages.movable_prompt(target)?;
        let config = self.pages.view.as_ref()?;
        let (from, to) = prompt_category_step(config, name);
        Some(PromptCategoryMove {
            name: name.clone(),
            from: from.map(str::to_owned),
            to: to.map(str::to_owned),
            single_use: config.single_use.contains(name),
        })
    }
    pub(super) fn move_prompt_to_next_category(
        &mut self,
        picked: &PromptCategoryMove,
    ) -> Result<String> {
        let name = &picked.name;
        let dir = crate::actions::prompts_dir_for(&self.path)?;
        if !dir.join(name).is_file() {
            return Err(format!("file I/O: prompt {name} is gone").into());
        }
        let mut config = mappings::load_config(&self.path)?;
        if picked.single_use || config.single_use.contains(name) {
            return Ok(format!("{name} stays in Single use."));
        }
        let (from, to) = (picked.from.as_deref(), picked.to.as_deref());
        if [from, to].into_iter().flatten().any(|name| {
            !config
                .prompt_categories
                .iter()
                .any(|(category, _)| category == name)
        }) {
            return Err("file I/O: the prompt's previous or next category is gone".into());
        }
        if prompt_category_step(&config, name) != (from, to) {
            return Err("file I/O: prompt categories changed; press M again".into());
        }
        if from.is_none() && to.is_none() {
            return Ok("There are no prompt categories to move into.".into());
        }
        place_prompt_in_category(&mut config.prompt_categories, name, to)?;
        mappings::save_config(&self.path, &config)?;
        self.read_view(Some(config));
        if let Some(index) = self
            .pages
            .prompt_names
            .iter()
            .take(ROWS - 3)
            .position(|item| item == name)
        {
            let target = Some(Open::Command(PROMPT + index));
            if let Some(row) = self
                .tab_panes(3, 80, usize::MAX)
                .into_iter()
                .flat_map(|(_, entries)| entries)
                .position(|(_, open)| open == target)
            {
                self.menu = row;
            }
        }
        Ok(format!(
            "Moved {name} to {}.",
            to.unwrap_or("Saved prompts")
        ))
    }
}
/// v9 ticket 26: one change to the prompt categories, on the config as it is now, saved once.
pub(super) fn edit_categories(
    path: &Path,
    change: impl FnOnce(&mut Vec<(String, Vec<String>)>) -> Result<()>,
) -> Result<()> {
    let mut config = mappings::load_config(path).map_err(stage(Stage::FileIo))?;
    change(&mut config.prompt_categories)?;
    mappings::save_config(path, &config).map_err(stage(Stage::ConfigSave))
}
/// v9 ticket 26: Prompts › Categories, the user's own, each its own pane on 4 Prompts in this
/// order. Deleting one puts its prompts back in Saved prompts; no prompt or pad goes.
pub(super) fn categories_menu(ui: &mut impl Ui, path: &Path) -> Result<()> {
    loop {
        let list = (mappings::load_config(path).map_err(stage(Stage::FileIo))?).prompt_categories;
        let mut rows = (list.iter())
            .map(|(name, prompts)| format!("{name} ({})", prompts.len()))
            .collect::<Vec<_>>();
        rows.push("New category".into());
        let title = "Prompt categories: each is its own pane on 4 Prompts, in this order";
        let Some(index) = choose(ui, title, &rows)? else {
            return Ok(());
        };
        let Some((name, prompts)) = list.get(index) else {
            category_name_entry(ui, path, None)?;
            continue;
        };
        let rows = strings(&["Rename", "Move up", "Move down", "Delete", "Back"]);
        let title = format!("Category {name} ({} prompts)", prompts.len());
        let moved = |by: isize| {
            edit_categories(path, |list| {
                let at = (list.iter().position(|(n, _)| n == name))
                    .ok_or("file I/O: that category is gone; reopen Categories")?;
                if let Some(to) = at.checked_add_signed(by).filter(|to| *to < list.len()) {
                    list.swap(at, to);
                }
                Ok(())
            })
        };
        let result = loop {
            break match choose(ui, &title, &rows)? {
                Some(0) => category_name_entry(ui, path, Some(name)),
                Some(1) => moved(-1),
                Some(2) => moved(1),
                Some(3) => {
                    let count = match prompts.len() {
                        1 => "its 1 prompt goes".to_owned(),
                        n => format!("its {n} prompts go"),
                    };
                    let title = format!(
                        "Delete category {name}?\nNo prompt or pad is deleted: {count} back to Saved prompts."
                    );
                    match question(ui, &title, &strings(&["Cancel", "Delete"]))? {
                        Some(1) => edit_categories(path, |list| {
                            list.retain(|(n, _)| n != name);
                            Ok(())
                        }),
                        _ => continue,
                    }
                }
                _ => Ok(()),
            };
        };
        if let Err(error) = result {
            not_saved(ui, &error)?;
        }
    }
}
/// v9 ticket 26: a new category's name, or category `old`'s new one; asked again until it is
/// saved or Esc. A name taken is refused.
pub(super) fn category_name_entry(ui: &mut impl Ui, path: &Path, old: Option<&str>) -> Result<()> {
    let mut name = old.unwrap_or_default().to_owned();
    while let Some(entered) = text_entry(ui, "Category name", &name)? {
        name = entered;
        let saved = edit_categories(path, |list| {
            if !mappings::category_name(&name) {
                return Err(format!("validation: {}", mappings::CATEGORY_NAME_RULE).into());
            }
            if list
                .iter()
                .any(|(n, _)| *n == name && Some(n.as_str()) != old)
            {
                return Err(format!("validation: a category named {name} already exists").into());
            }
            match old {
                None => list.push((name.clone(), Vec::new())),
                Some(old) => {
                    let (n, _) = (list.iter_mut().find(|(n, _)| n == old))
                        .ok_or("file I/O: that category is gone; reopen Categories")?;
                    *n = name.clone();
                }
            }
            Ok(())
        });
        match saved {
            Ok(()) => return Ok(()),
            Err(error) => not_saved(ui, &error)?,
        }
    }
    Ok(())
}

/// v7.9 ticket 15: single-use prompts once sent, in the prompts folder's `done/`, each with
/// a note in `done/notes/` (agent, time, session id) where the user writes the result.
pub(super) use vibeconsole_core::config::DONE;
/// The prompts in Done; none (and no folder made) before the first single-use prompt is sent.
pub(super) fn done_files(dir: &Path) -> Result<Vec<String>> {
    match dir.join(DONE).is_dir() {
        true => prompt_files(&dir.join(DONE)),
        false => Ok(Vec::new()),
    }
}
/// Prompts › Done: each one can be read, its note opened for the result, or restored as a
/// normal prompt (refused if that name is taken). VibeConsole never reads the agent's reply.
pub(super) fn done_menu(ui: &mut impl Ui, dir: &Path) -> Result<()> {
    loop {
        let files = done_files(dir)?;
        let title = format!("Done: single-use prompts once sent ({})", files.len());
        let Some(name) = choose(ui, &title, &files)?.and_then(|i| files.get(i)) else {
            return Ok(());
        };
        done_action(ui, dir, name)?;
    }
}

pub(super) fn done_action(ui: &mut impl Ui, dir: &Path, name: &str) -> Result<()> {
    if !prompt_name(name) {
        return Err(format!("validation: {PROMPT_NAME_RULE}").into());
    }
    let done = dir.join(DONE);
    let notes = done.join("notes");
    if done.is_symlink()
        || notes.is_symlink()
        || notes.join(name).is_symlink()
        || done.join(name).is_symlink()
        || !done.join(name).is_file()
    {
        return not_saved(ui, &"file I/O: Done prompt unavailable");
    }
    let rows = [
        "Read",
        "Open the note (write the result)",
        "Restore",
        "Delete",
        "Rename",
        "Back",
    ];
    let result = match choose(ui, &format!("Done: {name}"), &strings(&rows))? {
        Some(0) => {
            let read = |p: &Path| {
                std::fs::read_to_string(p).unwrap_or_else(|e| format!("(unreadable: {e})"))
            };
            let text = format!(
                "{}\n\nNote:\n{}",
                read(&done.join(name)),
                read(&notes.join(name))
            );
            choose(ui, &format!("{name}\n\n{text}"), &strings(&["Back"])).map(|_| ())
        }
        Some(1) => edit_prompt(ui, &notes, name),
        Some(2) if dir.join(name).exists() => Err(format!(
            "validation: a prompt named {name} already exists; rename or delete it first"
        )
        .into()),
        Some(2) => std::fs::rename(done.join(name), dir.join(name)).map_err(stage(Stage::FileIo)),
        Some(3)
            if question(
                ui,
                &format!("Delete done prompt {name} and its note?"),
                &strings(&["Cancel", "Delete"]),
            )? == Some(1) =>
        {
            delete_done(ui, &done, name)
        }
        Some(4) => match new_prompt_name(ui, name)? {
            Some(new) => vibeconsole_core::config::rename_done_prompt(&done, name, &new),
            None => Ok(()),
        },
        _ => Ok(()),
    };
    if let Err(error) = result {
        not_saved(ui, &error)?;
    }
    Ok(())
}

pub(super) fn delete_done(ui: &mut impl Ui, done: &Path, name: &str) -> Result<()> {
    let remove = || -> std::io::Result<Option<PathBuf>> {
        let prompt = done.join(name);
        let note = done.join("notes").join(name);
        if !note.try_exists()? {
            return std::fs::remove_file(prompt).map(|_| None);
        }
        // Keep the prompt recoverable until its note is removed.
        let pending = done.join(format!(".{name}.deleting"));
        // A cleanup that failed before left its pending copy of an already deleted prompt.
        // Only a plain file is removed; anything else stays and the link below names it.
        match std::fs::symlink_metadata(&pending) {
            Ok(meta) if meta.file_type().is_file() => std::fs::remove_file(&pending)?,
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        std::fs::hard_link(&prompt, &pending)?;
        if let Err(error) = std::fs::remove_file(&prompt) {
            std::fs::remove_file(pending)?;
            return Err(error);
        }
        if let Err(error) = std::fs::remove_file(note) {
            std::fs::hard_link(&pending, prompt)?;
            std::fs::remove_file(pending)?;
            return Err(error);
        }
        Ok(Some(pending))
    };
    if let Some(pending) = remove().map_err(stage(Stage::FileIo))?
        && let Err(error) = std::fs::remove_file(&pending)
    {
        choose(
            ui,
            &format!(
                "Deleted {name} and its note. File cleanup failed for {} ({error})",
                pending.display()
            ),
            &strings(&["Back"]),
        )?;
    }
    Ok(())
}

/// v7.9 ticket 08: Delete lists every use of prompt `name`, asks, then clears those uses in
/// one config save and removes the file only after it succeeded. Whether it was deleted.
pub(super) fn delete_prompt(ui: &mut impl Ui, path: &Path, dir: &Path, name: &str) -> Result<bool> {
    let mut config = mappings::load_config(path).map_err(stage(Stage::FileIo))?;
    let names = |a: &crate::actions::Action| a.prompt_files().contains(&name);
    let users = mappings::uses_of(&config, ui.program().as_ref(), &names);
    if !confirm_delete(ui, path, &config, &names, "prompt", name, &users)? {
        return Ok(false);
    }
    let single = config.single_use.iter().any(|n| n == name);
    let categorized = (config.prompt_categories.iter()).any(|(_, ps)| ps.iter().any(|p| p == name));
    let project = config.prompt_projects.remove(name).is_some();
    if !users.is_empty() || single || categorized || project {
        mappings::clear_uses(&mut config, &names).map_err(stage(Stage::Validation))?;
        config.single_use.retain(|n| n != name); // v7.9 ticket 15
        for (_, prompts) in &mut config.prompt_categories {
            prompts.retain(|p| p != name); // v9 ticket 26
        }
        mappings::save_config(path, &config).map_err(stage(Stage::ConfigSave))?;
        ui.applied().map_err(stage(Stage::ControllerIo))?;
    }
    std::fs::remove_file(dir.join(name)).map_err(stage(Stage::FileIo))?;
    Ok(true)
}

/// v9 ticket 10: a new name for prompt `name`, asked until it is one a prompt may have; None:
/// Esc, or the name it has.
fn new_prompt_name(ui: &mut impl Ui, name: &str) -> Result<Option<String>> {
    let mut new = name.to_owned();
    while let Some(entered) = text_entry(ui, "New name", &new)? {
        new = entered;
        if new == name {
            break;
        }
        if prompt_name(&new) {
            return Ok(Some(new));
        }
        not_saved(ui, &format!("validation: {PROMPT_NAME_RULE}"))?;
    }
    Ok(None)
}
/// v9 ticket 10: Rename: the file and every pad, sequence and step sequence that uses it, in
/// one save, with the presets whose controls name it (ticket 121): those are listed first.
/// Whether it was renamed.
fn rename_prompt(ui: &mut impl Ui, path: &Path, dir: &Path, name: &str) -> Result<bool> {
    let Some(new) = new_prompt_name(ui, name)? else {
        return Ok(false);
    };
    if dir.join(&new).exists() {
        return Err(format!("validation: a prompt named {new} already exists").into());
    }
    let old = mappings::load_config(path).map_err(stage(Stage::FileIo))?;
    let names = |a: &crate::actions::Action| a.prompt_files().contains(&name);
    let presets = preset_uses(path, &<_>::default(), ui.program().as_ref(), &names);
    let title = format!(
        "Rename prompt {name} to {new}?\nPresets that use it are updated too; an unreadable one stays as it is.\n{}",
        presets.join("\n")
    );
    let options = strings(&["Cancel", "Rename"]);
    if !presets.is_empty()
        && question_listing(
            ui,
            &title,
            "See affected presets",
            &presets,
            presets.len(),
            &options,
        )? != Some(1)
    {
        return Ok(false);
    }
    // An error after the save (the old file couldn't be removed) still reloads what was saved.
    let renamed = vibeconsole_core::config::rename_prompt(path, name, &new);
    let now = mappings::load_config(path).map_err(stage(Stage::FileIo))?;
    ui.renamed_prompt(&old, &now);
    if old != now {
        ui.applied().map_err(stage(Stage::ControllerIo))?;
    }
    renamed.map(|()| true)
}
/// Every sequence walked one prompt a tap, in the config's order.
pub(super) fn walked(config: &mappings::Config) -> Vec<Vec<crate::actions::Action>> {
    use crate::actions::Action;
    let mapped = (config.mappings.iter())
        .chain(config.profiles.iter().flat_map(|p| &p.mappings))
        .filter_map(|m| match &m.action {
            Action::PromptSequence(steps) => Some(steps.clone()),
            Action::PressSequence(steps) => Some(Action::per_press(steps)),
            _ => None,
        });
    (config.sequences.iter().map(|(_, steps)| steps.clone()))
        .chain(mapped)
        .collect()
}

/// Sends the skill and the prompt that uses it, its words filled in as a pad would, to the
/// default agent, and shows the reply. Nothing is saved.
pub(super) fn run_skill(ui: &mut impl Ui, path: &Path, name: &str) -> Result<()> {
    let text = std::fs::read_to_string(crate::skills::file(path, name)?);
    let text = text.map_err(stage(Stage::FileIo))?;
    // Its own prompt: under its name, or after a rename the one that starts as VibeConsole
    // wrote it; never another prompt that only mentions it.
    let users = crate::skills::users(path, name)?;
    let mut prompts = users.iter().filter(|u| u.prompt.is_some());
    let plain = format!("Use the {name} skill");
    let prompt = (prompts.clone().find(|u| u.prompt.as_deref() == Some(name)))
        .or_else(|| prompts.find(|u| u.text.starts_with(&plain)))
        .map_or(format!("{plain}."), |u| u.text.clone());
    let sent = match (
        prompt.contains("${SELECTION}"),
        prompt.contains("${CLIPBOARD}"),
    ) {
        (false, false) => "the skill and its prompt",
        (true, false) => "the skill, its prompt and the highlighted text",
        (false, true) => "the skill, its prompt and the copied text",
        (true, true) => "the skill, its prompt, the highlighted and the copied text",
    };
    let sent = match prompt.contains(crate::actions::VARLOCK) {
        true => format!("{sent}, with text from varlock"),
        false => sent.to_owned(),
    };
    let config = mappings::load_config(path)?;
    let (prompt, project) = match crate::projects::word_in(&prompt) {
        Some(word) => {
            let values = crate::projects::values(path, &config, word)?;
            let project = format!(" · project {}", values[0].1);
            (crate::projects::fill(&prompt, &values), project)
        }
        None => (prompt, String::new()),
    };
    let (prompt, _) = {
        let (varlock, config) = (ui.varlock(), mappings::load_config(path)?);
        let ui = std::cell::RefCell::new(&mut *ui);
        crate::actions::fill_pasted(
            &prompt,
            |primary| ui.borrow_mut().read_pasted(primary),
            |item| {
                let (varlock, config, item) = (varlock.clone(), config.clone(), item.to_owned());
                passwords::wait_on(*ui.borrow_mut(), Stage::Varlock, false, move || {
                    varlock.prompt_text(&config, &item, &|| false)
                })
            },
        )?
    };
    let look = mappings::load_config(path)?.look;
    let agent = look.default_agent;
    let request = format!("The {name} skill, to use for this request:\n\n{text}\n---\n\n{prompt}");
    let piped = mappings::one_shot_piped(&look);
    if piped.is_none() && sent != "the skill and its prompt" {
        let title = format!(
            "{agent} gets this text on its command line, where other users of this PC could read it while it runs."
        );
        if question(ui, &title, &strings(&["Cancel", "Run it"]))? != Some(1) {
            return Ok(());
        }
    }
    ui.draw(&format!("Asking {agent}… this can take a minute."))?;
    let reply = match piped {
        Some(argv) => ui.ask_agent_piped(&argv, &request),
        None => ui.ask_agent(&mappings::one_shot(&look, &request)?),
    }
    .map_err(stage(Stage::Process))?;
    let lines = reply.trim().lines().map(str::to_owned).collect::<Vec<_>>();
    let rows = [wrapped_rows(ui, &lines), strings(&["Back"])].concat();
    let title = format!("{name}: {agent}'s reply · sent: {sent}{project} · nothing was saved");
    choose(ui, &title, &rows).map(drop)
}
/// v7.8 ticket 48: Draft with AI. A rough idea or a draft goes in the prompt box; Ctrl+S
/// sends it to the default agent (named in the title), Esc sends nothing. Its reply comes
/// back in the box to edit; Ctrl+S there gives the text, Esc gives None. A missing or failing
/// agent keeps the user's own draft in the box, to finish by hand. Nothing is saved here.
pub(super) fn draft_with_ai(
    ui: &mut impl Ui,
    path: &Path,
    dir: &Path,
    name: &str,
) -> Result<Option<(String, Option<String>)>> {
    if !ask_where(ui, path)? {
        return Ok(None);
    }
    let agent = mappings::load_config(path)?.look.agent_label();
    let scratch = dir.join(format!(".{name}.draft"));
    let result = (|| -> Result<Option<(String, Option<String>)>> {
        let io = stage(Stage::FileIo);
        std::fs::create_dir_all(dir).map_err(&io)?;
        std::fs::write(&scratch, "").map_err(&io)?;
        let title = format!("{name}: a rough idea or a draft · Ctrl+S sends it to {agent}");
        if !prompt_box(ui, &title, &scratch, None)? {
            return Ok(None); // nothing sent
        }
        let draft = std::fs::read_to_string(&scratch).map_err(&io)?;
        if draft.trim().is_empty() {
            return Err("validation: nothing to draft from; nothing sent".into());
        }
        ui.draw(&format!("Asking {agent}… this can take a minute."))?;
        let request = format!(
            "Draft with AI: turn this rough idea or draft into a clear prompt for a coding agent; VibeConsole sends it from a controller pad. Keep what the user asked for; add nothing they didn't.\n\n{draft}\n\nReply with only the prompt text: no code fences, nothing before or after it."
        );
        let reply = ask(ui, path, AskKind::Prompt, &request);
        let (start, title) = match reply.map(|r| avoided(&prompt_from_reply(&r))) {
            Ok((body, words)) if !body.trim().is_empty() => (
                body,
                format!(
                    "{name}: {agent}'s draft{} · edit it, Ctrl+S keeps it, Esc saves nothing",
                    match words.is_empty() {
                        true => String::new(),
                        false => format!(" · the project avoids: {}", words.join(", ")),
                    }
                ),
            ),
            failed => {
                let why = match failed {
                    Err(error) => error.to_string(),
                    Ok(_) => "the reply has no prompt".into(),
                };
                choose(
                    ui,
                    &format!("Draft with AI failed: {why}\nYour draft is kept: finish it by hand."),
                    &strings(&["Back"]),
                )?;
                (
                    draft,
                    format!("{name}: your draft · Ctrl+S keeps it, Esc saves nothing"),
                )
            }
        };
        std::fs::write(&scratch, start).map_err(&io)?;
        if !prompt_box(ui, &title, &scratch, None)? {
            return Ok(None);
        }
        let text = std::fs::read_to_string(&scratch).map_err(&io)?;
        if text.trim().is_empty() {
            return Err("validation: the prompt is empty; nothing saved".into());
        }
        Ok(Some((text, ui.asking())))
    })();
    let _ = std::fs::remove_file(&scratch);
    result
}

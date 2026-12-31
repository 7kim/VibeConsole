//! Saved presets are only read: a delete or rename that would leave one refused says so first.

use super::*;
use crate::actions::{Action, Step};

/// Whether `action` runs one of the saved step sequences `gone`.
pub(super) fn runs_step_sequence(action: &Action, gone: &[&str]) -> bool {
    matches!(action, Action::Sequence(steps) | Action::PressSequence(steps)
        if steps.iter().any(|s| matches!(s, Step::Run(n) if gone.contains(&n.as_str()))))
}

/// Rename `what` `old` to `new`? Asked only when a saved preset `uses` it, naming each; Cancel
/// first. Whether to go on. `config` is the one before the rename.
pub(super) fn rename_anyway(
    ui: &mut impl Ui,
    path: &Path,
    config: &mappings::Config,
    what: &str,
    old: &str,
    new: &str,
    uses: &dyn Fn(&Action) -> bool,
) -> Result<bool> {
    let presets = preset_uses(path, config, ui.program().as_ref(), uses);
    if presets.is_empty() {
        return Ok(true);
    }
    let title = format!(
        "Rename {what} {old} to {new}?\nPresets keep their saved assignments. Loading a preset \
         that refers to {old} will be refused after the rename.\n{}",
        presets.join("\n")
    );
    let options = strings(&["Cancel", "Rename"]);
    let see = "See affected presets";
    Ok(question_listing(ui, &title, see, &presets, presets.len(), &options)? == Some(1))
}

/// v7.9 tickets 08, 54, 56, 105, 216: Delete `what` `name`? with its `users` and the saved
/// presets that name it (only read, never changed) in the title; Cancel first. Ticket 235:
/// when the title is cut, "See every use (n)" lists the uses, then the presets lines; n stays
/// the number of uses. Ticket 242: with no uses, it is "See every preset (n)", n the presets
/// listed (unreadable ones included). Whether Delete was chosen.
pub(super) fn confirm_delete(
    ui: &mut impl Ui,
    path: &Path,
    config: &mappings::Config,
    names: &dyn Fn(&Action) -> bool,
    what: &str,
    name: &str,
    users: &[String],
) -> Result<bool> {
    let asked = (what, name, uses_warning(users));
    confirm_delete_saying(ui, path, config, names, asked, users)
}

/// [`confirm_delete`] for `(what, name, warning)`: its own words for what happens to `users`.
pub(super) fn confirm_delete_saying(
    ui: &mut impl Ui,
    path: &Path,
    config: &mappings::Config,
    names: &dyn Fn(&Action) -> bool,
    (what, name, warning): (&str, &str, String),
    users: &[String],
) -> Result<bool> {
    let mut title = format!("Delete {what} {name}?\n{warning}");
    let mut every = users.to_vec();
    let presets = preset_uses(path, config, ui.program().as_ref(), names);
    let (see, count) = match users.len() {
        0 if !presets.is_empty() => ("See every preset", presets.len()),
        uses => ("See every use", uses),
    };
    if !presets.is_empty() {
        // A missing prompt or password is reported when used; the load checks refuse the rest.
        let then = match what {
            "prompt" | "saved password" => {
                format!("their controls report a missing {what} once loaded")
            }
            _ => format!("loading one that uses this {what} will be refused"),
        };
        let line = format!("Presets aren't changed: {then}.");
        title.push_str(&format!("\n{line} {}.", presets.join("; ")));
        every.push(line);
        every.extend(presets);
    }
    let options = strings(&["Cancel", "Delete"]);
    Ok(question_listing(ui, &title, see, &every, count, &options)? == Some(1))
}

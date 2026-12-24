//! v9 ticket 11: Configure › Remove saved assignment › Remove several: a checklist, one question
//! with the count, one save.

use super::*;

pub(super) const ROW: &str = "Remove several…";

/// `list`: the saved assignments with their rows.
pub(super) fn remove_many(
    ui: &mut impl Ui,
    path: &Path,
    current: &mut Vec<Mapping>,
    profile: Option<&str>,
    list: Vec<(Mapping, String)>,
) -> Result<()> {
    let (mut cursor, mut marked) = (0, vec![false; list.len()]);
    loop {
        let count = marked.iter().filter(|m| **m).count();
        let rows = (list.iter().zip(&marked))
            .map(|((_, row), marked)| format!("[{}] {row}", if *marked { "x" } else { " " }))
            .collect::<Vec<_>>();
        let title = format!(
            "Remove several assignments · {count} of {} marked\nSpace: mark | A: mark all or none | Enter: remove the marked ones | Esc: back",
            list.len()
        );
        const KEYS: &[Key] = &[Key::Space, Key::Character(b'a'), Key::Character(b'A')];
        let Some((row, key)) = pick_inner(ui, &title, &rows, cursor, false, KEYS, None)? else {
            return Ok(());
        };
        cursor = row;
        match key {
            Some(Key::Space) => marked[row] = !marked[row],
            Some(_) => marked = vec![count < list.len(); list.len()],
            None if count == 0 => {}
            None => {
                let gone = (list.iter().zip(&marked))
                    .filter(|(_, marked)| **marked)
                    .map(|((mapping, _), _)| mapping)
                    .collect::<Vec<_>>();
                if !confirmed(ui, path, profile, &gone)? {
                    continue;
                }
                let changes = gone.iter().map(|m| (m.control, m.context, None)).collect();
                commit_all(path, current, changes, profile).map_err(stage(Stage::FileIo))?;
                return ui.applied().map_err(stage(Stage::ControllerIo));
            }
        }
    }
}
fn confirmed(
    ui: &mut impl Ui,
    path: &Path,
    profile: Option<&str>,
    gone: &[&Mapping],
) -> Result<bool> {
    let layers = ui.layer_buttons();
    let back = (gone.iter())
        .filter(|m| {
            builtin_default(profile, m.context, m.control, &layers).is_some()
                || guide_restore(path, profile, m.context, m.control).is_some()
        })
        .count();
    let assignments = |n| match n {
        1 => "1 assignment".to_owned(),
        n => format!("{n} assignments"),
    };
    let what = assignments(gone.len());
    let back = match (back, profile) {
        (0, _) => String::new(),
        (n, None) => format!("\n{n} of them: the built-in default comes back."),
        (n, Some(_)) => format!("\n{n} of them: what Default does there comes back."),
    };
    let everywhere = (gone.iter())
        .filter(|m| m.context == mappings::Context::Buttons)
        .count();
    let everywhere = match everywhere {
        0 => String::new(),
        n => format!("\n{n} of them: a button device's or your keyboard's, in every program."),
    };
    let question = question(
        ui,
        &format!(
            "Remove {what}?{everywhere}{back}\n2 Mappings › Undo last change brings them all back."
        ),
        &strings(&["Cancel", &format!("Remove {what}")]),
    )?;
    Ok(question == Some(1))
}

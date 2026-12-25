//! v9 ticket 21: T3 Code on the screens: its commands with the keys its own file gives them, the
//! free key written only when an assignment is saved, and its agents' rows.

use super::*;
use crate::actions::{Action, Step};

type Failure = Box<dyn std::error::Error>;

thread_local! {
    /// Free keys accepted in this choice, (command, key in T3's notation), not written yet.
    static ACCEPTED: std::cell::RefCell<Vec<(String, String)>> = const { std::cell::RefCell::new(Vec::new()) };
}
/// Another choice begins: a key accepted and never saved is forgotten.
pub(super) fn forget_accepted() {
    ACCEPTED.with(|keys| keys.borrow_mut().clear());
}

/// The T3 Code family (v7 ticket 17): each command shows the key T3's own file binds it
/// to now; the action reads the file again at every press.
pub(super) fn t3_commands() -> Vec<(String, String)> {
    let mut commands = vec![
        ("New chat".to_owned(), "chat.new".to_owned()),
        ("Previous thread".into(), "thread.previous".into()),
        ("Next thread".into(), "thread.next".into()),
    ];
    commands.extend((1..=9).map(|n| (format!("Thread {n}"), format!("thread.jump.{n}"))));
    commands.extend(
        [
            ("Dictation", "composer.dictation"),
            ("Model picker", "modelPicker.toggle"),
            ("Effort", "composer.effort"),
            ("Mode", "composer.mode"),
            ("Terminal", "terminal.toggle"),
            ("Command palette", "commandPalette.toggle"),
        ]
        .map(|(name, command)| (name.to_owned(), command.to_owned())),
    );
    commands
}

pub(super) fn t3_action(ui: &mut impl Ui, stars: Option<&Path>) -> Result<Option<Action>> {
    let commands = t3_commands();
    // As it will be once saved: a key accepted for an earlier step is taken.
    let file = ACCEPTED.with(|keys| {
        (keys.borrow().iter()).try_fold(ui.t3_key_file()?, |file, (command, key)| {
            crate::actions::add_t3_binding(&file, command, key)
        })
    })?;
    let items = commands
        .iter()
        .map(|(name, command)| {
            let keys = crate::actions::t3_keys(&file, command)
                .map(|k| k.join("+"))
                .unwrap_or_else(|_| "not bound".into());
            (format!("{name} ({keys})"), name.clone())
        })
        .collect::<Vec<_>>();
    let title = "T3 Code (keys from your T3 key file)";
    let Some(index) = family_rows(ui, stars, 9, title, items, None)? else {
        return Ok(None);
    };
    let (name, command) = &commands[index];
    if crate::actions::t3_keys(&file, command).is_err() {
        // v7 ticket 19: the free-key helper.
        let key = crate::actions::free_t3_key(&file)?;
        let shown = crate::actions::t3_keys(&format!(r#"[{{"key":"{key}","command":"c"}}]"#), "c")?
            .join("+");
        if question(
            ui,
            &format!(
                "T3 has no key for {name}. Add the free {shown} to T3's key file? It is written when you save this assignment, after a backup; your own keys stay."
            ),
            &strings(&["Cancel", &format!("Add {shown} for {name}")]),
        )? != Some(1)
        {
            return Ok(None);
        }
        ACCEPTED.with(|keys| keys.borrow_mut().push((command.clone(), key)));
    }
    Ok(Some(Action::T3(command.clone())))
}

/// T3's commands `action` presses, its steps' too.
fn commands_of<'a>(action: &'a Action, found: &mut Vec<&'a str>) {
    match action {
        Action::T3(command) => found.push(command),
        Action::Choice(actions) | Action::PromptSequence(actions) => {
            actions.iter().for_each(|action| commands_of(action, found));
        }
        Action::Sequence(steps) | Action::PressSequence(steps) => steps_commands(steps, found),
        _ => {}
    }
}
fn steps_commands<'a>(steps: &'a [Step], found: &mut Vec<&'a str>) {
    for step in steps {
        if let Step::Do(action) = step {
            commands_of(action, found);
        }
    }
}
/// T3's key file as it was and as written, to put back if the save after it fails.
pub(super) type Written = Option<(String, String)>;
/// Just before `actions` are saved: writes the free keys accepted for them to T3's key file. An
/// error wrote nothing there, and the caller saves nothing.
pub(super) fn write_keys<'a>(
    ui: &mut impl Ui,
    actions: impl IntoIterator<Item = &'a Action>,
) -> Result<Written> {
    let mut used = Vec::new();
    actions
        .into_iter()
        .for_each(|action| commands_of(action, &mut used));
    write_used(ui, &used)
}
pub(super) fn write_step_keys(ui: &mut impl Ui, steps: &[Step]) -> Result<Written> {
    let mut used = Vec::new();
    steps_commands(steps, &mut used);
    write_used(ui, &used)
}
fn write_used(ui: &mut impl Ui, used: &[&str]) -> Result<Written> {
    let mut keys = ACCEPTED.with(|keys| keys.borrow().clone());
    keys.retain(|(command, _)| used.contains(&command.as_str()));
    if keys.is_empty() {
        return Ok(None);
    }
    let failed = |e: Failure| Failure::from(format!("file I/O: T3 Code's key file: {e}"));
    let before = ui.t3_key_file().map_err(failed)?;
    let mut after = before.clone();
    for (command, key) in keys {
        // Bound in T3 meanwhile: that key counts.
        if crate::actions::t3_keys(&after, &command).is_ok() {
            continue;
        }
        if crate::actions::t3_key_taken(&after, &key).map_err(failed)? {
            return Err(failed(
                format!("{key} was taken meanwhile; choose the command again").into(),
            ));
        }
        after = crate::actions::add_t3_binding(&after, &command, &key).map_err(failed)?;
    }
    if after == before {
        return Ok(None);
    }
    ui.write_t3_key_file(&after).map_err(failed)?;
    Ok(Some((before, after)))
}
/// The save after [`write_keys`] failed with `error`: T3's key file is as it was again, unless
/// T3 changed it meanwhile.
pub(super) fn put_back(ui: &mut impl Ui, written: Written, error: Failure) -> Failure {
    let Some((before, after)) = written else {
        return error;
    };
    let back = match ui.t3_key_file() {
        Ok(now) if now == after => ui.restore_t3_key_file(&before),
        Ok(_) => Err("it changed meanwhile".into()),
        Err(e) => Err(e),
    };
    match back {
        Ok(()) => error,
        Err(e) => format!("{error}; T3 Code's key file keeps the added key: {e}").into(),
    }
}

/// After agent `old` was saved as `new` (name, host), or removed: its thread goes with its name,
/// and is forgotten once it is no T3 Code agent, so a later agent of that name starts its own.
pub(super) fn keep_thread(
    ui: &mut impl Ui,
    old: &mappings::Agent,
    new: Option<(&str, mappings::Host)>,
) -> Result<()> {
    let kept = match new {
        Some((name, host)) if host == mappings::Host::T3 && host == old.host => {
            match name == old.name {
                true => Ok(()),
                false => vibeconsole_core::t3::rename(&old.name, name),
            }
        }
        _ => vibeconsole_core::t3::forget(&old.name),
    };
    if let Err(error) = kept {
        let error = stage(Stage::FileIo)(error);
        choose(
            ui,
            &format!("Saved, but its T3 Code thread wasn't followed: {error}"),
            &strings(&["Back"]),
        )?;
    }
    Ok(())
}

/// 3 Agents › a T3 Code agent: its own rows.
pub(super) const ROWS: [&str; 2] = ["Read last reply", "New thread at the next prompt"];
pub(super) fn agent_row(ui: &mut impl Ui, agent: &str, row: usize) -> Result<()> {
    let said = if row == 0 {
        match vibeconsole_core::t3::read(agent) {
            Ok(Some(reply)) => {
                // Rows scroll; a title is cut at the pane.
                let lines = reply.lines().map(str::to_owned).collect::<Vec<_>>();
                let rows = wrapped_rows(ui, &lines);
                choose(ui, &format!("{agent}'s last reply · Esc: back"), &rows)?;
                return Ok(());
            }
            Ok(None) => format!("{agent} hasn't replied to the last prompt yet."),
            Err(error) => format!("Read last reply: {error}"),
        }
    } else {
        match vibeconsole_core::t3::forget(agent) {
            Ok(()) => {
                format!("{agent}'s next prompt starts a new thread. The old one stays in T3 Code.")
            }
            Err(error) => format!("Not changed: {}", stage(Stage::FileIo)(error)),
        }
    };
    choose(ui, &said, &strings(&["Back"]))?;
    Ok(())
}

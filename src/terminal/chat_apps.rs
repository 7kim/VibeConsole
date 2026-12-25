//! v9 ticket 23: the Codex and Claude apps on a button: which app, which prompt, which folder.

use super::*;
use crate::actions::{Action, ChatApp};
use vibeconsole_core::chat_apps::pasted_chat;

const PROJECT_FOLDER: &str = "${PROJECT_DIR}";
const ROWS: [&str; 3] = [
    "Codex app: a new chat with a prompt",
    "Claude app: a new Claude Code session with a prompt",
    "Codex app: go back to a chat",
];
const APPS: [ChatApp; 3] = [ChatApp::Codex, ChatApp::Claude, ChatApp::Codex];

pub(super) fn names() -> Vec<String> {
    strings(&ROWS)
}
pub(super) fn action(
    ui: &mut impl Ui,
    path: &Path,
    saved: Option<&Action>,
) -> Result<Option<Action>> {
    let at = match saved {
        Some(Action::NewChat { app, .. }) => APPS.iter().position(|a| a == app),
        Some(Action::CodexChat(_)) => Some(2),
        _ => None,
    };
    // One can still be saved for an app installed later; its press says the same.
    let mut title = "Codex and Claude apps (the prompt is filled in; you press send)".to_owned();
    let mut away = Vec::new();
    for app in ChatApp::ALL {
        let why = match ui.chat_app_installed(app) {
            Ok(true) => continue,
            Ok(false) => app.missing().to_owned(),
            Err(e) => e.to_string(),
        };
        title += &format!("\nUnavailable now: {why}.");
        away.push(app);
    }
    let rows = (ROWS.iter().zip(APPS))
        .map(|(row, app)| {
            let mark = if away.contains(&app) {
                " (unavailable)"
            } else {
                ""
            };
            (format!("{row}{mark}"), (*row).to_owned())
        })
        .collect();
    match family_rows(ui, Some(path), 23, &title, rows, at)? {
        Some(2) => chat(ui, saved),
        Some(row) => session(ui, path, APPS[row], saved),
        None => Ok(None),
    }
}
fn chat(ui: &mut impl Ui, saved: Option<&Action>) -> Result<Option<Action>> {
    let mut text = match saved {
        Some(Action::CodexChat(id)) => id.clone(),
        _ => String::new(),
    };
    let title =
        "Paste the chat's link (open the chat in the Codex app; Ctrl+Alt+L copies it) or its ID";
    while let Some(entered) = text_entry(ui, title, &text)? {
        match pasted_chat(&entered) {
            Ok(id) => return Ok(Some(Action::CodexChat(id))),
            Err(error) => not_saved(ui, &stage(Stage::Validation)(error))?,
        }
        text = entered;
    }
    Ok(None)
}
fn session(
    ui: &mut impl Ui,
    path: &Path,
    app: ChatApp,
    saved: Option<&Action>,
) -> Result<Option<Action>> {
    let (old_file, old_dir) = match saved {
        Some(Action::NewChat { file, dir, .. }) => (Some(file), Some(dir.as_str())),
        _ => (None, None),
    };
    let files = prompt_files(&crate::actions::prompts_dir_for(path)?)?;
    if files.is_empty() {
        return Err("validation: no saved prompts; write one in 4 Prompts first".into());
    }
    let at = old_file.and_then(|f| files.iter().position(|s| s == f));
    let title = format!("Which prompt does the {} get?", app.name());
    let Some(row) = choose_saved(ui, &title, files.clone(), at)? else {
        return Ok(None);
    };
    let config = mappings::load_config(path).map_err(stage(Stage::FileIo))?;
    let folders = strings(&["The current project's folder", "Another folder…"]);
    let at = old_dir.map(|dir| usize::from(dir != PROJECT_FOLDER));
    let mut dir = match choose_saved(ui, "Which folder does the session work in?", folders, at)? {
        Some(0) => {
            return Ok(Some(Action::NewChat {
                app,
                file: files[row].clone(),
                dir: PROJECT_FOLDER.into(),
            }));
        }
        Some(_) => match old_dir {
            Some(dir) if dir != PROJECT_FOLDER => dir.to_owned(),
            _ => (ui.lookup_env().1).map_or("/".into(), |home| home.display().to_string()),
        },
        None => return Ok(None),
    };
    while let Some(entered) = text_entry(ui, "The session's folder (absolute path)", &dir)? {
        dir = entered.trim().to_owned();
        // Which project is current, and so whether its folder is there, is known at the press.
        let checked = match crate::projects::word_in_command(&dir, &config) {
            Some(_) => mappings::action_directory(&dir, &config),
            None => existing_directory(&dir, &config).map(drop),
        };
        match checked {
            Ok(()) => {
                return Ok(Some(Action::NewChat {
                    app,
                    file: files[row].clone(),
                    dir,
                }));
            }
            Err(error) => not_saved(ui, &error)?,
        }
    }
    Ok(None)
}

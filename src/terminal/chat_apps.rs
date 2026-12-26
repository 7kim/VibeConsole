//! v9 ticket 23: the Codex and Claude apps on a button: which app, which prompt, which folder.

use super::*;
use crate::actions::{Action, ChatApp};
use vibeconsole_core::chat_apps::{CodexChat, codex_chats, pasted_chat};
use vibeconsole_core::session::agents::{age_text, folder_name, tilde};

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
/// Codex's own folder on this computer; tests have theirs in their home folder.
fn codex_home(_ui: &impl Ui) -> Option<PathBuf> {
    #[cfg(test)]
    return Some(_ui.lookup_env().1?.join(".codex"));
    #[cfg(not(test))]
    Some(crate::status::TOOLS[1].hooks_file().ok()?.parent()?.into())
}
/// v9 ticket 170: a chat saved on this computer, picked by its name; the last row pastes one.
fn chat(ui: &mut impl Ui, saved: Option<&Action>) -> Result<Option<Action>> {
    let saved = match saved {
        Some(Action::CodexChat(id)) => Some(id.as_str()),
        _ => None,
    };
    let Some(home) = codex_home(ui) else {
        return paste(ui, "No chats to list: no home folder.\n", saved);
    };
    let chats = codex_chats(&home, 30);
    if chats.is_empty() {
        let why = match std::fs::read_dir(home.join("sessions")) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => format!("can't be read: {e}"),
            _ if home.is_dir() => "has none".into(),
            _ => "isn't there".into(),
        };
        let why = format!(
            "No chats to list: Codex's folder {} {why}.\n",
            home.display()
        );
        return paste(ui, &why, saved);
    }
    let at = saved.map(|id| {
        let listed = (chats.iter()).position(|chat| chat.id.eq_ignore_ascii_case(id));
        listed.unwrap_or(chats.len())
    });
    let mut rows = Vec::new();
    for (row, chat) in chats.iter().enumerate() {
        // A row starts with its cursor; the saved one ends with its mark.
        let mark = if at == Some(row) { 13 } else { 0 };
        rows.push(chat_row(chat, ui.width().saturating_sub(7 + mark)));
    }
    rows.push("Paste a chat's link or ID".into());
    let title = "Which chat? These are the Codex chats saved on this computer, newest first; the Codex app may not have them all.";
    // Not remembered: a chat's name stays on this page.
    match pick(ui, title, &mark_saved(rows, at), at.unwrap_or(0), false)? {
        Some(row) if row < chats.len() => Ok(Some(Action::CodexChat(chats[row].id.clone()))),
        Some(_) => paste(ui, "", saved),
        None => Ok(None),
    }
}
/// `Its name · ~/its/folder · 3 h ago`, the name cut first so the rest stays readable.
fn chat_row(chat: &CodexChat, width: usize) -> String {
    let cut = |text: &str, width| crate::screen::fit(text, width).trim_end().to_owned();
    let folder = chat.folder.as_deref().map(tilde);
    let name = chat.name.clone().unwrap_or_else(|| {
        let began = chat.started.duration_since(std::time::UNIX_EPOCH);
        let time = local(began.map_or(0, |t| t.as_secs())).map_or(String::new(), |t| {
            let (y, m, d) = (t.year, t.month, t.day);
            format!(", {y}-{m:02}-{d:02} {:02}:{:02}", t.hour, t.minute)
        });
        format!(
            "{}{time}",
            folder_name(folder.as_deref().unwrap_or("No name"))
        )
    });
    let age = chat.started.elapsed().unwrap_or_default();
    let ago = match age.as_secs() / (24 * 3600) {
        0 | 1 => age_text(age),
        days => format!("{days} days ago"),
    };
    let folder = cut(folder.as_deref().unwrap_or("folder unknown"), width / 2);
    let rest = format!(" · {folder} · {ago}");
    let room = width.saturating_sub(crate::screen::width_of(&rest)).max(8);
    cut(&name, room) + &rest
}
fn paste(ui: &mut impl Ui, why: &str, saved: Option<&str>) -> Result<Option<Action>> {
    let mut text = saved.unwrap_or_default().to_owned();
    let title = format!(
        "{why}Paste the chat's link (open the chat in the Codex app; Ctrl+Alt+L copies it) or its ID"
    );
    while let Some(entered) = text_entry(ui, &title, &text)? {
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

//! v9 ticket 23: the Codex and Claude apps in /configure.

use super::*;
use crate::actions::{Action, ChatApp};
use Key::*;

const ID: &str = "0199a213-81c0-7800-8aa1-bbab2a035a53";

fn folder(name: &str) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("vibeconsole-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("prompts")).unwrap();
    std::fs::write(dir.join("prompts/plan"), "Saved plan.\n").unwrap();
    let path = dir.join("mappings.tsv");
    let mut config = mappings::Config::default();
    config.mappings.clear();
    mappings::save_config(&path, &config).unwrap();
    (dir, path)
}
/// `/configure` a pad, the apps' family (the last one), then `after`.
fn pad(path: &Path, after: &[Key]) -> (Vec<Mapping>, String) {
    let row = families(mappings::Input::Pad).iter().position(|f| *f == 23);
    let mut keys = vec![Enter];
    keys.extend(vec![Down; row.unwrap()]);
    keys.push(Enter);
    keys.extend(after);
    let mut ui = Script {
        keys: keys.into(),
        pads: [Control::from_note(10, 36).unwrap()].into(),
        chat_apps: vec![ChatApp::Codex],
        lookup: (String::new(), path.parent().map(Into::into), None),
        ..Default::default()
    };
    configure(&mut ui, path, &mut Vec::new()).unwrap();
    let screens = ui.screens.join("\n----\n");
    assert!(ui.keys.is_empty(), "{:?} left\n{screens}", ui.keys);
    (mappings::load(path).unwrap(), screens)
}
const SAVE: [Key; 6] = [Enter, Enter, Enter, Tab, Tab, Enter];

#[test]
fn a_button_gets_an_apps_new_session_and_a_missing_app_is_named() {
    let (dir, path) = folder("chat-app-new");
    let missing = dir.join("nowhere");
    // The Claude app, plan, another folder: one that isn't there is refused, then this one.
    let mut keys = vec![Down, Enter, Enter, Down, Enter];
    keys.extend(typed("/nowhere"));
    keys.extend([Enter, Enter]);
    keys.extend(vec![Backspace; "/nowhere".len()]);
    keys.extend(SAVE);
    let (saved, screens) = pad(&path, &keys);
    assert_eq!(
        saved[0].action,
        Action::NewChat {
            app: ChatApp::Claude,
            file: "plan".into(),
            dir: dir.to_str().unwrap().into(),
        }
    );
    let refused = format!("directory {} is missing", missing.display());
    for text in [
        "you press send",
        "Codex app: a new chat with a prompt\n",
        "Claude app: a new Claude Code session with a prompt (unavailable)",
        "Unavailable now: the Claude app isn't installed; Anthropic offers it for Ubuntu and Debian, not for Fedora.",
        &refused,
    ] {
        assert!(screens.contains(text), "{text}: {screens}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_folder_inside_the_current_projects_can_be_typed_and_edited() {
    let (dir, path) = folder("chat-app-project");
    let typed_dir = "${PROJECT_DIR}/api";
    let mut keys = vec![Enter, Enter, Down, Enter];
    keys.extend(vec![Backspace; dir.to_str().unwrap().len()]);
    keys.extend(typed(typed_dir));
    keys.extend(SAVE);
    let (saved, _) = pad(&path, &keys);
    let action = Action::NewChat {
        app: ChatApp::Codex,
        file: "plan".into(),
        dir: typed_dir.into(),
    };
    assert_eq!(saved[0].action, action);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_button_goes_back_to_a_codex_chat_by_its_pasted_link() {
    let (dir, path) = folder("chat-app-back");
    let link = format!("codex://threads/{ID}");
    let mut keys = vec![Down, Down, Enter];
    keys.extend(typed("new"));
    keys.extend([Enter, Enter, Backspace, Backspace, Backspace]);
    keys.extend(typed(&link));
    keys.extend(SAVE);
    let (saved, screens) = pad(&path, &keys);
    assert_eq!(saved[0].action, Action::CodexChat(ID.into()));
    assert!(
        screens.contains("Not saved: validation: a chat's link looks like"),
        "{screens}"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// A made-up Codex folder in `dir`: `(day, minute, ID's end, folder, source)` for each session.
fn codex_files(dir: &Path, index: &str, sessions: &[(u32, u32, u32, &str, &str)]) {
    let codex = dir.join(".codex");
    for (day, minute, end, folder, source) in sessions {
        let days = codex.join(format!("sessions/2026/01/{day:02}"));
        std::fs::create_dir_all(&days).unwrap();
        let id = chat_id(*end);
        std::fs::write(
            days.join(format!("rollout-2026-01-{day:02}T10-{minute:02}-00-{id}.jsonl")),
            format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{id}\",\"timestamp\":\"2026-01-{day:02}T10:{minute:02}:00Z\",\"cwd\":\"{folder}\",\"source\":\"{source}\"}}}}\nA-PROMPT\n"),
        )
        .unwrap();
    }
    std::fs::write(codex.join("session_index.jsonl"), index).unwrap();
}
fn chat_id(end: u32) -> String {
    format!("0199a213-81c0-7800-8aa1-{end:012}")
}
fn index_line(end: u32, name: &str) -> String {
    let id = chat_id(end);
    format!(
        "{{\"id\":\"{id}\",\"thread_name\":\"{name}\",\"updated_at\":\"2026-01-02T10:00:00Z\"}}\n"
    )
}

/// v9 ticket 170: newest first, by name and folder; the pick is saved by its ID alone.
#[test]
fn a_recent_codex_chat_is_picked_by_name_and_saved_by_its_id() {
    let (dir, path) = folder("chat-list");
    let long = "A long name ".repeat(12);
    let index = [
        index_line(1, "SECRET-NAME"),
        index_line(3, &long),
        index_line(4, "Bell\\u0007 \\u001b[2Jgone"),
    ]
    .concat();
    codex_files(
        &dir,
        &index,
        &[
            (2, 1, 1, "/work/api", "cli"),
            (2, 2, 2, "/work/shop", "vscode"),
            (3, 1, 3, "/work/web", "cli"),
            (3, 2, 5, "/work/run", "exec"),
        ],
    );
    // Compressed, as Codex keeps its older ones: named by the index, its folder unread.
    let packed = format!("rollout-2026-01-02T09-00-00-{}.jsonl.zst", chat_id(4));
    std::fs::write(dir.join(".codex/sessions/2026/01/02").join(packed), "x").unwrap();
    let mut keys = vec![Down, Down, Enter, Down, Down, Enter];
    keys.extend(&SAVE[1..]);
    let (saved, screens) = pad(&path, &keys);
    assert_eq!(saved[0].action, Action::CodexChat(chat_id(1)));
    let page = (screens.split("----")).find(|s| s.contains("Which chat?"));
    let page = page.expect(&screens);
    for text in ["saved on this computer", "may not have them all"] {
        assert!(page.replace('\n', " ").contains(text), "{text}: {page}");
    }
    let rows = page.lines().skip_while(|l| !l.starts_with("> "));
    let rows = rows.collect::<Vec<_>>();
    assert_eq!(rows.len(), 5, "{page}");
    let has = |row: usize, words: &[&str]| {
        assert!(words.iter().all(|w| rows[row].contains(w)), "{row}: {page}");
        assert!(crate::screen::width_of(rows[row]) <= 75, "{page}");
    };
    has(
        0,
        &["> A long name A long", "… · /work/web · ", " days ago"],
    );
    has(1, &["  shop, 2026-01-02 ", " · /work/shop · ", " days ago"]);
    has(2, &["  SECRET-NAME · /work/api · "]);
    has(3, &["  Bell [2Jgone · folder unknown · "]);
    has(4, &["  Paste a chat's link or ID"]);
    assert!(!screens.contains("A-PROMPT") && !screens.contains(['\u{7}', '\u{1b}']));

    // Only the page has the name: no saved file has it, nor what a press counts.
    let (session_dir, mut ui, _ran, [button, ..]) = configure_session("chat-list-usage");
    ui.usage_dir = Some(session_dir.join("usage"));
    ui.count_press(button, Some(&saved[0]));
    ui.flush_usage();
    let mut files = 0;
    let mut folders = vec![dir.clone(), session_dir.clone()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder)
            .unwrap()
            .map(|e| e.unwrap().path())
        {
            if entry.is_dir() {
                folders.extend((!entry.ends_with(".codex")).then_some(entry));
                continue;
            }
            files += 1;
            let text = String::from_utf8_lossy(&std::fs::read(&entry).unwrap()).into_owned();
            assert!(
                !text.contains("SECRET-NAME") && !text.contains("/work/api"),
                "{entry:?}"
            );
        }
    }
    let day = std::fs::read_dir(session_dir.join("usage")).unwrap().next();
    let counted = std::fs::read_to_string(day.unwrap().unwrap().path()).unwrap();
    assert!(files > 2 && counted.contains(&chat_id(1)), "{counted}");
    drop(ui);
    std::fs::remove_dir_all(session_dir).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn with_no_codex_chats_pasting_opens_and_says_why() {
    let (dir, path) = folder("chat-none");
    let mut keys = vec![Down, Down, Enter];
    keys.extend(typed(ID));
    keys.extend(SAVE);
    let (saved, screens) = pad(&path, &keys);
    assert_eq!(saved[0].action, Action::CodexChat(ID.into()));
    let why = format!(
        "No chats to list: Codex's folder {} ",
        dir.join(".codex").display()
    );
    assert!(
        screens.contains(&(why.clone() + "isn't there.\nPaste the chat's link")),
        "{screens}"
    );
    codex_files(&dir, "", &[(2, 1, 1, "/work/run", "exec")]);
    let (saved, screens) = pad(&path, &keys);
    assert_eq!(saved[0].action, Action::CodexChat(ID.into()));
    assert!(
        screens.contains(&(why + "has none.\nPaste the chat's link")),
        "{screens}"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_saved_chat_opens_on_its_row_or_on_pasting_with_its_id() {
    let (dir, path) = folder("chat-edit");
    let sessions = [
        (2, 1, 1, "/work/api", "cli"),
        (2, 2, 2, "/work/shop", "cli"),
    ];
    codex_files(&dir, &index_line(1, &"Long name ".repeat(12)), &sessions);
    // The menu on the saved button, as Change action opens it; Enter keeps what it opens on.
    let edit = |id: &str, keys: usize| {
        let saved = Action::CodexChat(id.into());
        let mut ui = Script {
            keys: vec![Enter; keys].into(),
            chat_apps: ChatApp::ALL.to_vec(),
            lookup: (String::new(), Some(dir.clone()), None),
            ..Default::default()
        };
        let kept = crate::terminal::chat_apps::action(&mut ui, &path, Some(&saved)).unwrap();
        assert_eq!(kept, Some(saved));
        assert!(ui.keys.is_empty());
        ui.screens
    };
    let screens = edit(&chat_id(1), 2);
    let row = screens[1].lines().find(|l| l.starts_with("> ")).unwrap();
    assert!(
        row.contains("… · /work/api · ") && row.ends_with("days ago  [x] (saved)"),
        "{row}"
    );
    let screens = edit(ID, 3);
    assert!(
        screens[1].contains("> Paste a chat's link or ID  [x] (saved)"),
        "{}",
        screens[1]
    );
    assert!(screens[2].contains(&format!("> {ID}\n")), "{}", screens[2]);
    std::fs::remove_dir_all(dir).unwrap();
}

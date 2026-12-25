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

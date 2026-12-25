//! v9 ticket 20: herdr agents in the menus, with herdr-core and with the older terminal version.

use super::*;
use crate::actions::{Action, Target};
use Key::*;

fn folder(name: &str) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("vibeconsole-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("prompts")).unwrap();
    std::fs::write(dir.join("prompts/plan"), "Saved plan.\n").unwrap();
    let mut config = mappings::Config::default();
    let mut agent = mappings::Agent::new("api", "claude", "api").unwrap();
    agent.host = mappings::Host::Herdr;
    config.agents = vec![agent];
    config.mappings.clear();
    let path = dir.join("mappings.tsv");
    mappings::save_config(&path, &config).unwrap();
    (dir, path)
}
/// `/configure` a pad, `family` rows down, then `after`.
fn pad(path: &Path, core: bool, family: usize, after: &[Key]) -> (Vec<Mapping>, String) {
    let mut keys = vec![Enter];
    keys.extend(vec![Down; family]);
    keys.push(Enter);
    keys.extend(after);
    let mut ui = Script {
        keys: keys.into(),
        pads: [Control::from_note(10, 36).unwrap()].into(),
        herdr: vec!["api".into(), "docs".into()],
        herdr_core: core,
        ..Default::default()
    };
    configure(&mut ui, path, &mut Vec::new()).unwrap();
    let screens = ui.screens.join("\n----\n");
    assert!(ui.keys.is_empty(), "{:?} left\n{screens}", ui.keys);
    (mappings::load(path).unwrap(), screens)
}

#[test]
fn with_herdr_core_an_agent_is_added_with_what_starts_it() {
    let (dir, path) = folder("herdr-add");
    let mut keys = vec![Down, Enter]; // Add agent
    keys.extend(typed("docs"));
    keys.extend([Enter, Down, Down, Enter]); // herdr
    keys.extend(typed("codex"));
    keys.extend([Enter, Enter, Enter]); // the default folder, octave
    keys.push(Escape);
    let mut ui = Script {
        keys: keys.into(),
        herdr_core: true,
        ..Default::default()
    };
    agents_menu(&mut ui, &path).unwrap();
    assert!(ui.keys.is_empty(), "{}", ui.screens.join("\n----\n"));
    let agents = mappings::load_config(&path).unwrap().agents;
    let docs = (agents[1].host, &*agents[1].launch, &*agents[1].window);
    assert_eq!(docs, (mappings::Host::Herdr, "codex", "docs"));
    std::fs::remove_dir_all(dir).unwrap();
}

/// (from v10.0 60) Refused while choosing, by name; with Enter on it saves.
#[test]
fn a_herdr_prompt_with_enter_off_is_refused_and_nothing_is_saved() {
    let (dir, path) = folder("herdr-enter");
    let before = std::fs::read(dir.join("mappings.json")).unwrap();
    // plan, no editor, api, Paste only, OK, then out without saving.
    let (saved, screens) = pad(
        &path,
        true,
        3,
        &[
            Enter, Enter, Enter, Enter, Enter, Escape, Escape, Escape, Tab, Tab, Enter,
        ],
    );
    assert!(
        screens.contains("Not saved: validation: api takes a prompt only as a whole turn"),
        "{screens}"
    );
    assert!(saved.is_empty());
    assert_eq!(std::fs::read(dir.join("mappings.json")).unwrap(), before);

    let (saved, _) = pad(
        &path,
        true,
        3,
        &[
            Enter, Enter, Enter, Down, Enter, Enter, Enter, Enter, Tab, Tab, Enter,
        ],
    );
    let prompt = Action::Prompt {
        file: "plan".into(),
        target: Target::Agent("api".into()),
        enter: true,
    };
    assert_eq!(saved[0].action, prompt);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_button_drives_herdrs_window_only_with_herdr_core() {
    let (dir, path) = folder("herdr-window");
    let review = [Enter, Enter, Enter, Tab, Tab, Enter];
    let (saved, screens) = pad(&path, true, 7, &[&[Down, Down][..], &review].concat());
    assert_eq!(saved[0].action, Action::HerdrWindow("agent.next".into()));
    for row in [
        "api",
        "docs",
        "Next agent",
        "Previous agent",
        "New tab",
        "Show or hide the sidebar",
    ] {
        assert!(screens.contains(row), "{row}: {screens}");
    }
    std::fs::remove_dir_all(dir).unwrap();
    let (dir, path) = folder("herdr-old");
    let (saved, screens) = pad(&path, false, 7, &[&[Down][..], &review].concat());
    assert_eq!(saved[0].action, Action::HerdrFocus("docs".into()));
    assert!(!screens.contains("Previous agent"), "{screens}");
    std::fs::remove_dir_all(dir).unwrap();
}

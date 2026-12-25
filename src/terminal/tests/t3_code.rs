//! v9 ticket 21: T3 Code's free key is written only by the save, and T3 Code agents' rows.

use super::*;
use Key::*;

/// As a user may have written it: spacing and order that a rewrite would change.
const KEYS: &str = "[ {\"key\":\"mod+alt+a\",  \"command\":\"x\"} ]\n";

fn start(name: &str) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("vibeconsole-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("mappings.tsv");
    mappings::save(&path, &[]).unwrap();
    (dir, path)
}
/// Configure Pad 1 as New chat and accept its free key, then `after`.
fn accept(path: &Path, fails: bool, after: &[Key]) -> Script {
    let mut keys = vec![Enter];
    keys.extend(vec![Down; 6]); // T3 Code
    keys.extend([Enter, Enter, Down, Enter]); // New chat (not bound), add the free key
    keys.extend(after);
    let mut ui = Script {
        keys: keys.into(),
        pads: [Control::from_note(10, 36).unwrap()].into(),
        t3: KEYS.into(),
        t3_fails: fails,
        ..Default::default()
    };
    configure(&mut ui, path, &mut Vec::new()).unwrap();
    assert!(ui.keys.is_empty(), "{}", ui.screens.join("\n----\n"));
    ui
}

#[test]
fn a_free_key_cancelled_at_review_leaves_t3s_file_byte_for_byte() {
    let (dir, path) = start("t3-cancel");
    // Fire when, then Review: Esc back through Fire when and the families, Finish.
    let ui = accept(
        &path,
        false,
        &[Enter, Escape, Escape, Escape, Tab, Tab, Enter],
    );
    let screens = ui.screens.join("\n----\n");
    assert!(screens.contains("Add the free Ctrl+Alt+B"), "{screens}");
    assert!(screens.contains("Review"), "{screens}");
    assert_eq!(ui.t3, KEYS);
    assert!(mappings::load(&path).unwrap().is_empty());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_failed_t3_write_saves_no_mapping_and_names_its_stage() {
    let (dir, path) = start("t3-write-fails");
    let ui = accept(&path, true, &[Enter, Enter, Enter, Escape, Tab, Tab, Enter]);
    let screens = ui.screens.join("\n----\n");
    assert!(
        screens.contains("Not saved: file I/O: T3 Code's key file: no space left on device"),
        "{screens}"
    );
    assert_eq!(ui.t3, KEYS);
    assert!(mappings::load(&path).unwrap().is_empty());
    std::fs::remove_dir_all(dir).unwrap();
}

/// The mapping's own save failing after T3's file was written puts T3's file back; a file T3
/// changed meanwhile is left alone, and the error says so.
#[test]
fn a_failed_save_puts_t3s_file_back() {
    let mut ui = Script {
        t3: "after".into(),
        ..Default::default()
    };
    let written = || Some((KEYS.to_owned(), "after".to_owned()));
    let error = t3::put_back(&mut ui, written(), "file I/O: full".into());
    assert_eq!(
        (error.to_string().as_str(), ui.t3.as_str()),
        ("file I/O: full", KEYS)
    );
    ui.t3 = "T3's own change".into();
    let error = t3::put_back(&mut ui, written(), "file I/O: full".into()).to_string();
    assert!(
        error.contains("keeps the added key: it changed meanwhile"),
        "{error}"
    );
    assert_eq!(ui.t3, "T3's own change");
}

/// A T3 Code agent: added with a model and folder, listed, and its own rows answered.
#[test]
fn a_t3_code_agent_is_added_and_has_its_own_rows() {
    let (dir, path) = start("t3-agent");
    let mut config = mappings::Config::default();
    config.agents.clear();
    mappings::save_config(&path, &config).unwrap();
    let typed = |text: &str| text.bytes().map(Character).collect::<Vec<_>>();
    let mut keys = vec![Enter];
    keys.extend(typed("t3-rows"));
    keys.extend([Enter, Down, Down, Down, Down, Enter]); // T3 Code
    keys.push(Enter); // its own default model
    keys.extend(typed(dir.to_str().unwrap()));
    keys.extend([Enter, Enter]); // folder, octave
    keys.extend([Enter, Down, Down, Enter, Enter]); // the agent: Read last reply, Back
    keys.extend([Enter, Down, Down, Down, Enter, Enter, Escape]); // New thread, Back
    let mut ui = Script {
        keys: keys.into(),
        ..Default::default()
    };
    agents_menu(&mut ui, &path).unwrap();
    let screens = ui.screens.join("\n----\n");
    assert!(ui.keys.is_empty(), "{screens}");
    for says in [
        "T3 Code in ",
        "Unavailable: ",
        "no T3 Code thread yet",
        "next prompt starts a new thread",
    ] {
        assert!(screens.contains(says), "{says}: {screens}");
    }
    let agents = mappings::load_config(&path).unwrap().agents;
    assert_eq!(
        (agents[0].host, agents[0].launch.as_str()),
        (mappings::Host::T3, "t3")
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// A renamed agent keeps its thread; a removed one, or one moved elsewhere, leaves none behind.
#[test]
fn an_agents_thread_follows_its_name() {
    use mappings::Host;
    use vibeconsole_core::t3::{prompt, saved_thread};
    let mut old = mappings::Agent::new("t3-was", "t3", "t3-was").unwrap();
    old.host = Host::T3;
    let mut ui = Script::default();
    let begin = |agent: &str| {
        let reply = r#"{"threadId":"mcp:1"}"#;
        prompt(agent, "/w", "t3", "x", &mut |_| Ok(reply.into())).unwrap();
    };
    begin("t3-was");
    t3::keep_thread(&mut ui, &old, Some(("t3-is", Host::T3))).unwrap();
    assert_eq!(
        (saved_thread("t3-was"), saved_thread("t3-is")),
        (None, Some("mcp:1".into()))
    );
    old.name = "t3-is".into();
    t3::keep_thread(&mut ui, &old, Some(("t3-is", Host::T3))).unwrap();
    assert!(saved_thread("t3-is").is_some());
    t3::keep_thread(&mut ui, &old, Some(("t3-is", Host::Tmux))).unwrap();
    assert!(saved_thread("t3-is").is_none());
    begin("t3-is");
    t3::keep_thread(&mut ui, &old, None).unwrap();
    assert!(saved_thread("t3-is").is_none() && ui.screens.is_empty());
}

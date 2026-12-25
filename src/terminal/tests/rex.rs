//! v9 ticket 22: agents in Rex are added, and their rows say what is missing. No program is
//! looked up in a test, so Rex is never there.

use super::*;
use Key::*;

fn typed(text: &str) -> Vec<Key> {
    text.bytes().map(Character).collect()
}
/// Adds agent `rx`, keeping the host the list starts on, then `after`.
fn add(name: &str, installed: bool, after: Vec<Key>) -> (Vec<mappings::Agent>, String) {
    let dir = std::env::temp_dir().join(format!("vibeconsole-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("mappings.tsv");
    let mut config = mappings::Config::default();
    config.agents.clear();
    mappings::save_config(&path, &config).unwrap();
    let mut keys = vec![Enter];
    keys.extend(typed("rx"));
    keys.extend([Enter, Enter]); // the host offered first
    keys.extend(typed("claude"));
    keys.push(Enter);
    keys.extend(after);
    let mut ui = Script {
        keys: keys.into(),
        rex: installed,
        ..Default::default()
    };
    agents_menu(&mut ui, &path).unwrap();
    let screens = ui.screens.join("\n----\n");
    assert!(ui.keys.is_empty(), "{screens}");
    let agents = mappings::load_config(&path).unwrap().agents;
    std::fs::remove_dir_all(dir).unwrap();
    (agents, screens)
}

#[test]
fn a_new_agent_lives_in_rex_when_it_is_installed_and_in_tmux_when_not() {
    let mut keys = typed("win"); // tmux asks its window's name
    keys.extend([Enter, Enter, Enter, Escape]);
    let (agents, _) = add("rex-none", false, keys);
    assert_eq!(
        (agents[0].host, agents[0].window.as_str()),
        (mappings::Host::Tmux, "win")
    );
    let (agents, _) = add("rex-default", true, vec![Enter, Enter, Escape]);
    assert_eq!(
        (agents[0].host, agents[0].window.as_str()),
        (mappings::Host::Rex, "rx")
    );
}

#[test]
fn a_rex_agents_row_says_what_is_missing_and_closing_asks_first() {
    let mut keys = vec![Enter, Enter]; // the default folder, octave
    keys.extend([Enter, Down, Down, Enter, Enter]); // Read its screen, Back
    keys.extend([Enter, Down, Down, Down, Enter, Enter]); // Close it, Cancel
    keys.extend([Enter, Down, Down, Down, Enter, Down, Enter, Enter]); // Close it, Back
    // Renamed: its session goes by the same window.
    keys.extend([
        Enter,
        Enter,
        Character(b'2'),
        Enter,
        Enter,
        Enter,
        Enter,
        Enter,
        Escape,
    ]);
    let (agents, screens) = add("rex-rows", true, keys);
    for says in [
        "rx | rex claude in the default folder | ",
        "Rex isn't installed; its docs",
        "Works on rex: start, send a prompt",
        "Read its screen: Rex isn't installed",
        "Close rx? What it is doing ends",
        "Not closed: Rex isn't installed",
    ] {
        assert!(screens.contains(says), "{says}: {screens}");
    }
    assert_eq!(screens.matches("Not closed").count(), 1, "{screens}");
    assert_eq!(
        (agents[0].name.as_str(), agents[0].window.as_str()),
        ("rx2", "rx")
    );
}

/// The session of a renamed agent keeps its old name; a new agent of that name still fits.
#[test]
fn a_new_agent_may_take_a_renamed_ones_name() {
    let rex = mappings::Host::Rex;
    let mut renamed = mappings::Agent::new("rx2", "claude", "rx").unwrap();
    renamed.host = rex;
    let agents = [renamed];
    assert_eq!(super::super::rex::window(&agents, None, rex, "rx"), "rx-2");
    assert_eq!(
        super::super::rex::window(&agents, Some(&agents[0]), rex, "rx3"),
        "rx"
    );
    assert_eq!(
        super::super::rex::window(&agents, None, rex, "other"),
        "other"
    );
}

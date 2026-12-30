//! v9 ticket 105: add, rename or remove an agent by asking, on the screens.

use super::*;
use crate::actions::{Action, Step, Target};
use Key::*;

fn prompt(to: &str) -> Action {
    Action::Prompt {
        file: "go".into(),
        target: Target::Agent(to.into()),
        enter: true,
    }
}
/// `api` with a pad that prompts it, and `web`.
fn setup(name: &str) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("vibeconsole-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("mappings.tsv");
    let pad = Control::from_note(10, 36).unwrap();
    let config = mappings::Config {
        agents: ["api", "web"]
            .map(|a| mappings::Agent::new(a, "claude", a).unwrap())
            .to_vec(),
        mappings: vec![Mapping::new_action(pad, mappings::Input::Pad, prompt("api")).unwrap()],
        ..Default::default()
    };
    mappings::save_config(&path, &config).unwrap();
    (dir, path)
}
fn saved(path: &Path) -> (Vec<String>, Vec<Action>) {
    let config = mappings::load_config(path).unwrap();
    (
        config.agents.into_iter().map(|a| a.name).collect(),
        config.mappings.into_iter().map(|m| m.action).collect(),
    )
}

/// Boxes 5 and 6 in 3 Agents.
#[test]
fn removing_a_used_agent_offers_to_clear_move_or_cancel() {
    let pick = |keys: &[Key]| {
        let (dir, path) = setup("agent-remove");
        let mut ui = Script {
            keys: [&[Down, Enter][..], keys].concat().into(),
            rows: Some(60),
            ..Default::default()
        };
        agent_choice(&mut ui, &path, 0).unwrap();
        let screens = ui.screens.join("\n----\n");
        assert!(ui.keys.is_empty(), "{screens}");
        assert!(
            screens.contains("Note ch10 #36 (Program 1 unverified)"),
            "{screens}"
        );
        let saved = saved(&path);
        std::fs::remove_dir_all(dir).unwrap();
        saved
    };
    let both = ["api".to_owned(), "web".to_owned()];
    assert_eq!(pick(&[Enter]), (both.to_vec(), vec![prompt("api")]));
    // Seen in the preview, then left.
    assert_eq!(pick(&[Down, Enter, Enter]).0, both);
    assert_eq!(
        pick(&[Down, Enter, Down, Enter]),
        (vec!["web".into()], vec![])
    );
    assert_eq!(
        pick(&[Down, Down, Enter, Enter, Down, Enter]),
        (vec!["web".into()], vec![prompt("web")])
    );
}
#[test]
fn editing_an_agents_name_takes_its_pads_along() {
    let (dir, path) = setup("agent-edit-name");
    let mut ui = Script {
        keys: [&[Enter, Character(b'2')][..], &[Enter; 6]].concat().into(),
        ..Default::default()
    };
    agent_choice(&mut ui, &path, 0).unwrap();
    let names = ["api2".to_owned(), "web".to_owned()].to_vec();
    assert_eq!(saved(&path), (names, vec![prompt("api2")]));
    std::fs::remove_dir_all(dir).unwrap();
}
/// One left by a removed agent of the new name goes; another agent's stays.
#[test]
fn renaming_a_herdr_agent_takes_its_star_along() {
    let (dir, path) = setup("agent-herdr-star");
    let mut config = mappings::load_config(&path).unwrap();
    config.agents[0].host = mappings::Host::Herdr;
    config.favourites = strings(&["action:herdr:api", "action:herdr:web", "action:herdr:api2"]);
    mappings::save_config(&path, &config).unwrap();
    let mut ui = Script {
        keys: [&[Enter, Character(b'2')][..], &[Enter; 6]].concat().into(),
        ..Default::default()
    };
    agent_choice(&mut ui, &path, 0).unwrap();
    let config = mappings::load_config(&path).unwrap();
    assert_eq!(
        config.agents[0].name,
        "api2",
        "{}",
        ui.screens.join("\n----\n")
    );
    assert_eq!(config.favourites, ["action:herdr:api2", "action:herdr:web"]);
    std::fs::remove_dir_all(dir).unwrap();
}
/// `api` in tmux with Go to in a pad, a pad's steps, a profile and a saved sequence, and starred.
fn go_to_setup(name: &str) -> (PathBuf, PathBuf) {
    let (dir, path) = setup(name);
    let mut config = mappings::load_config(&path).unwrap();
    let go = |to: &str| Action::TmuxJump(to.into());
    let on = |note, action| {
        let pad = Control::from_note(10, note).unwrap();
        Mapping::new_action(pad, mappings::Input::Pad, action).unwrap()
    };
    let steps = vec![Step::Do(go("api")), Step::Do(prompt("api"))];
    config.mappings.extend([
        on(37, go("api")),
        on(38, go("web")),
        on(39, Action::Sequence(steps.clone())),
    ]);
    config.profiles = vec![mappings::Profile {
        name: "Edit".into(),
        apps: vec!["a.desktop".into()],
        mappings: vec![on(37, go("api"))],
    }];
    config.step_sequences = vec![("start".into(), steps)];
    config.favourites = strings(&["action:tmux:api", "action:tmux:web"]);
    mappings::save_config(&path, &config).unwrap();
    (dir, path)
}
/// Name, tmux, launch, window, folder, octave: whatever goes to the window goes to the new one.
#[test]
fn editing_a_tmux_agents_window_takes_its_go_to_pads_and_star_along() {
    // With its name, and the window alone.
    for (named, name) in [(&[Character(b'2')][..], "api2"), (&[], "api")] {
        let (dir, path) = go_to_setup("agent-edit-window");
        let mut ui = Script {
            keys: [
                &[Enter],
                named,
                &[Enter, Enter, Enter, Character(b'2')],
                &[Enter; 3],
            ]
            .concat()
            .into(),
            ..Default::default()
        };
        agent_choice(&mut ui, &path, 0).unwrap();
        let screens = ui.screens.join("\n----\n");
        assert!(ui.keys.is_empty(), "{screens}");
        let config = mappings::load_config(&path).unwrap();
        assert_eq!(
            (&*config.agents[0].name, &*config.agents[0].window),
            (name, "api2"),
            "{screens}"
        );
        let go = |to: &str| Action::TmuxJump(to.into());
        let steps = vec![Step::Do(go("api2")), Step::Do(prompt(name))];
        assert_eq!(
            saved(&path).1,
            [
                prompt(name),
                go("api2"),
                go("web"),
                Action::Sequence(steps.clone())
            ]
        );
        assert_eq!(config.profiles[0].mappings[0].action, go("api2"));
        assert_eq!(config.step_sequences, [("start".into(), steps)]);
        assert_eq!(config.favourites, ["action:tmux:api2", "action:tmux:web"]);
        assert!(!screens.contains("no agent has"), "{screens}");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
/// Its Go to pads can't follow it out of tmux: they stay as they are, and are named.
#[test]
fn moving_a_tmux_agent_to_rex_names_the_go_to_pads_it_leaves() {
    let hosts = mappings::Host::ALL;
    let rex = hosts.iter().position(|h| vibeconsole_core::rex::is(*h));
    let keys = [
        vec![Enter, Enter],
        vec![Down; rex.unwrap()],
        vec![Enter; 5], // Rex, launch, folder, octave, Back
    ];
    let (dir, path) = go_to_setup("agent-tmux-to-rex");
    let mut ui = Script {
        keys: keys.concat().into(),
        rows: Some(60),
        ..Default::default()
    };
    agent_choice(&mut ui, &path, 0).unwrap();
    let warned = ui.screens.last().unwrap();
    assert!(ui.keys.is_empty(), "{warned}");
    for part in [
        "no agent has the tmux window api now",
        "#37",
        "#39",
        "profile Edit: ",
        "sequence start",
        "Favourites",
    ] {
        assert!(warned.contains(part), "{part}: {warned}");
    }
    assert!(!warned.contains("#38"), "{warned}");
    let config = mappings::load_config(&path).unwrap();
    assert!(vibeconsole_core::rex::is(config.agents[0].host));
    assert_eq!(saved(&path).1[1], Action::TmuxJump("api".into()));
    std::fs::remove_dir_all(dir).unwrap();
}
/// Box 4, and what the row refuses.
#[test]
fn one_sentence_in_0_ai_becomes_one_change_with_a_preview() {
    let orca = include_str!("../../../testdata/orca-bots.json");
    let mut orca: serde_json::Value = serde_json::from_str(orca).unwrap();
    // A bot on another computer isn't offered; an answer that names it anyway is refused.
    let away = serde_json::json!({"id": "b-9", "name": "Away", "agent": "claude", "paused": false});
    orca["list"]["result"]["bots"]
        .as_array_mut()
        .unwrap()
        .push(away);
    let ask = |reply: &str, bots: bool, then: &[Key]| {
        let (dir, path) = setup("agent-ask");
        let mut ui = Script {
            keys: [typed("add bug"), vec![Enter], then.to_vec()]
                .concat()
                .into(),
            claude: reply.into(),
            orca_bots: bots.then(|| orca["list"].to_string()),
            orca_ps: bots.then(|| orca["ps"].to_string()),
            run_error: Some("timeout: ".into()),
            rows: Some(60),
            ..Default::default()
        };
        let result = ask_for(&mut ui, &path, AskKind::AgentChange);
        let screens = ui.screens.join("\n----\n");
        assert!(ui.keys.is_empty(), "{screens}");
        let saved = saved(&path);
        std::fs::remove_dir_all(dir).unwrap();
        (result.map_err(|e| e.to_string()), screens, saved.0)
    };
    let add = "add-bot\tBug investigation";
    let (result, screens, agents) = ask(add, true, &[Down, Enter]);
    result.unwrap();
    assert!(screens.contains("Add agent Bug-investigation: Orca's bot Bug investigation"));
    assert!(
        screens.contains("vibeconsole-add-agent skill went with it"),
        "{screens}"
    );
    assert_eq!(agents, ["api", "web", "Bug-investigation"]);
    assert_eq!(ask(add, true, &[Enter]).2, ["api", "web"], "cancelled");
    let (_, screens, agents) = ask("add-bot\tAway", true, &[Enter]);
    assert!(
        screens.contains("Not saved: validation: Away can't be added"),
        "{screens}"
    );
    assert_eq!(agents, ["api", "web"]);
    let (_, screens, _) = ask(add, false, &[Enter]);
    assert!(screens.contains("Orca gave no usable answer"), "{screens}");
    // Without Orca the rest still works.
    let (_, _, agents) = ask("rename-agent\tapi\tcore", false, &[Down, Enter]);
    assert_eq!(agents, ["core", "web"]);
    let (_, _, agents) = ask("remove-agent\tapi", false, &[Down, Enter, Down, Enter]);
    assert_eq!(agents, ["web"]);
    let (_, screens, _) = ask("cannot\tNo such bot.", true, &[Enter]);
    assert!(
        screens.contains("VibeConsole can't do this: No such bot."),
        "{screens}"
    );
    let (result, _, agents) = ask("I added it for you!", true, &[]);
    assert!(result.unwrap_err().contains("nothing saved"));
    assert_eq!(agents, ["api", "web"]);
}
/// A pad may save while the preview waits; that save is never undone.
#[test]
fn a_save_made_while_the_preview_waits_is_kept() {
    let (dir, path) = setup("agent-meanwhile");
    let config = mappings::load_config(&path).unwrap();
    let mut other = config.clone();
    other.mappings.clear();
    let theirs = path.clone();
    let mut ui = Script {
        keys: [Down, Enter, Down, Enter, Down, Enter, Enter].into(),
        rows: Some(60),
        change: Some((
            5, // the key that confirms
            Box::new(move || mappings::save_config(&theirs, &other).unwrap()),
        )),
        ..Default::default()
    };
    agent_choice(&mut ui, &path, 0).unwrap();
    let screens = ui.screens.join("\n----\n");
    assert!(screens.contains("changed meanwhile"), "{screens}");
    assert_eq!(saved(&path), (vec!["api".into(), "web".into()], vec![]));
    std::fs::remove_dir_all(dir).unwrap();
}
/// A preset keeps its text, and says when it names an agent that is gone.
#[test]
fn a_loaded_preset_says_which_agent_is_missing() {
    let (dir, path) = setup("agent-preset");
    let mut config = mappings::load_config(&path).unwrap();
    std::fs::create_dir(dir.join("presets")).unwrap();
    let preset = dir.join("presets/old.preset");
    mappings::save_config(&preset, &config).unwrap();
    // One that only starts the agent, as a step.
    let mut starts = config.clone();
    starts.mappings[0].action = Action::Sequence(vec![crate::actions::Step::Agent("api".into())]);
    mappings::save_config(&dir.join("presets/starts.preset"), &starts).unwrap();
    let text = std::fs::read(&preset).unwrap();
    let plan = vibeconsole_core::agent_change::rename(&path, &config, "api", "core", None).unwrap();
    for part in ["preset old: ", "preset starts: "] {
        assert!(plan.says.contains(part), "{}", plan.says);
    }
    plan.save(|next| mappings::save_config(&path, next))
        .unwrap();
    assert_eq!(std::fs::read(&preset).unwrap(), text);
    let mut ui = Script {
        keys: [Enter, Enter, Enter, Escape].into(),
        rows: Some(60),
        ..Default::default()
    };
    presets_menu(&mut ui, &path).unwrap();
    let screens = ui.screens.join("\n----\n");
    assert!(
        screens.contains("Loaded old preset successfully\nThese name an agent"),
        "{screens}"
    );
    assert!(screens.contains("Pad 1: api"), "{screens}");
    config = mappings::load_config(&path).unwrap();
    assert_eq!(config.agents[0].name, "core");
    std::fs::remove_dir_all(dir).unwrap();
}
/// Box 2 in the session: only at rest, and only when nothing else changed.
#[test]
fn a_running_session_takes_in_an_added_agent_when_no_key_is_held() {
    let (dir, mut ui, _ran, [_, _, _, shift]) = configure_session("agent-running");
    let path = ui.path.clone();
    let files = ["mappings.json", "agents.json"].map(|f| dir.join(f));
    let read = || files.each_ref().map(|f| std::fs::read(f).unwrap());
    let write = |texts: &[Vec<u8>]| {
        (files.iter().zip(texts)).for_each(|(file, text)| std::fs::write(file, text).unwrap());
    };
    let before = read();
    let mut next = mappings::load_config(&path).unwrap();
    next.agents
        .push(mappings::Agent::new("new", "claude", "new").unwrap());
    vibeconsole_core::config::save_beside_a_session(&path, &next).unwrap();
    let after = read();
    // The session knows the files from before the command.
    write(&before);
    let mut current = mappings::load_config(&path).unwrap().mappings;
    ui.reload_config(&path, &mut current).unwrap();
    resume(&mut ui);
    assert!(!ui.agents_changed());
    ui.handle_events(vec![Event::Press(shift)]).unwrap();
    write(&after);
    assert!(!ui.agents_changed(), "a key is held");
    ui.handle_events(vec![Event::Release(shift, crate::ReleaseType::NoteOff)])
        .unwrap();
    assert!(ui.agents_changed());
    // Not in a screen; at the command list it is taken in, asks nothing and goes on running.
    let look = |ui: &mut Terminal, at_menu| {
        ui.at_menu = at_menu;
        ui.status_at = Instant::now() - STATUS_EVERY;
        ui.tick().unwrap();
    };
    look(&mut ui, false);
    assert!(ui.agents_changed());
    look(&mut ui, true);
    assert!(ui.notice.ends_with("new."), "{}", ui.notice);
    assert!(ui.modes.wanted_run() && !ui.modes.suspended());
    ui.handle_events(vec![Event::Press(shift)]).unwrap();
    assert_eq!(shifts(&ui), 2, "the next press fires");
    assert!(!ui.agents_changed());
    let config = mappings::load_config(&path).unwrap();
    assert_eq!(config.agents.last().unwrap().name, "new");
    mappings::save_config(&path, &config).unwrap(); // the session can save again
    std::fs::remove_dir_all(dir).unwrap();
}

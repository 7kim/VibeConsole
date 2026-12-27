//! v9 ticket 166: a button that goes straight to an agent in Rex.

use super::*;
use crate::actions::{Action, Dispatcher, Step};
use Key::*;

fn jump(name: &str) -> Action {
    Action::RexAttach(name.into())
}
/// Agents `tm` in tmux and, when `rex`, `rx` in Rex.
fn folder(name: &str, rex: bool) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("vibeconsole-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("mappings.tsv");
    let mut config = mappings::Config {
        agents: vec![mappings::Agent::new("tm", "claude", "tm").unwrap()],
        ..Default::default()
    };
    if rex {
        let mut agent = mappings::Agent::new("rx", "claude", "rx").unwrap();
        agent.host = mappings::Host::Rex;
        config.agents.push(agent);
    }
    config.mappings.clear();
    mappings::save_config(&path, &config).unwrap();
    (dir, path)
}
/// `/configure` on a pad, picking the rows that start with these words, then Save.
fn configured(path: &Path, keys: Vec<Key>) -> (Vec<Mapping>, String) {
    let mut ui = Script {
        keys: keys.into(),
        pads: [Control::from_note(10, 36).unwrap()].into(),
        ..Default::default()
    };
    configure(&mut ui, path, &mut Vec::new()).unwrap();
    let screens = ui.screens.join("\n----\n");
    assert!(ui.keys.is_empty(), "{:?} left\n{screens}", ui.keys);
    (mappings::load(path).unwrap(), screens)
}

#[test]
fn configure_offers_the_agents_in_rex_only() {
    let (dir, path) = folder("rexjump-pad", true);
    // Learn, the last family, the only agent, then to Save.
    let mut keys = vec![Enter];
    keys.extend([Down; 19]);
    keys.extend([Enter, Enter, Enter, Enter, Enter, Tab, Tab, Enter]);
    let (saved, screens) = configured(&path, keys);
    assert_eq!(saved.len(), 1, "{screens}");
    assert_eq!(saved[0].action, jump("rx"));
    let picker = screens
        .split("----")
        .find(|s| s.contains("Go to which Rex agent?"));
    let picker = picker.expect(&screens);
    assert!(picker.contains("rx") && !picker.contains("tm"), "{picker}");
    assert!(picker.contains("can't be told"), "{picker}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_sequence_step_offers_the_agents_in_rex_only() {
    for rex in [true, false] {
        let (dir, path) = folder(&format!("rexjump-step-{rex}"), rex);
        // Add step, the last kind; then its agent (or Back), and Done.
        let mut keys = vec![Enter, Up, Enter, Enter];
        keys.extend(match rex {
            true => vec![Down, Down, Enter],
            false => vec![Escape],
        });
        let mut ui = Script {
            keys: keys.into(),
            ..Default::default()
        };
        let steps = sequence_menu(&mut ui, &path, Vec::new()).unwrap();
        let screens = ui.screens.join("\n----\n");
        assert!(ui.keys.is_empty(), "{screens}");
        assert_eq!(steps, rex.then(|| vec![Step::Do(jump("rx"))]), "{screens}");
        assert_eq!(screens.contains("no agent lives in Rex"), !rex, "{screens}");
        std::fs::remove_dir_all(dir).unwrap();
    }
}

/// Its buttons, profiles, sequences and star follow in the same save; another agent's stay.
#[test]
fn a_renamed_agent_keeps_its_buttons() {
    let (dir, path) = folder("rexjump-rename", true);
    let mut config = mappings::load_config(&path).unwrap();
    let steps = vec![Step::Do(jump("rx")), Step::Do(jump("other"))];
    let on = |note, action| {
        let pad = Control::from_note(10, note).unwrap();
        Mapping::new_action(pad, mappings::Input::Pad, action).unwrap()
    };
    config.mappings = vec![
        on(36, jump("rx")),
        on(37, Action::Sequence(steps.clone())),
        on(38, Action::PressSequence(steps.clone())),
    ];
    config.profiles = vec![mappings::Profile {
        name: "Web".into(),
        apps: vec!["firefox.desktop".into()],
        mappings: vec![on(36, jump("rx"))],
    }];
    config.step_sequences = vec![("go".into(), steps)];
    config.favourites = strings(&["action:rex:rx", "action:rex:rx2"]);
    mappings::save_config(&path, &config).unwrap();
    let mut keys = vec![Down, Enter, Enter, Character(b'2'), Enter];
    keys.extend([Enter; 4]); // host, launch command, folder, octave
    keys.push(Escape);
    let mut ui = Script {
        keys: keys.into(),
        rex: true,
        ..Default::default()
    };
    agents_menu(&mut ui, &path).unwrap();
    assert!(ui.keys.is_empty(), "{}", ui.screens.join("\n----\n"));
    let config = mappings::load_config(&path).unwrap();
    assert_eq!(config.agents[1].name, "rx2");
    let steps = vec![Step::Do(jump("rx2")), Step::Do(jump("other"))];
    let actions = config.mappings.iter().map(|m| m.action.clone());
    assert_eq!(
        actions.collect::<Vec<_>>(),
        [
            jump("rx2"),
            Action::Sequence(steps.clone()),
            Action::PressSequence(steps.clone())
        ]
    );
    assert_eq!(config.profiles[0].mappings[0].action, jump("rx2"));
    assert_eq!(config.step_sequences[0].1, steps);
    assert_eq!(config.favourites, ["action:rex:rx2"]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// A press while the agent is still being opened opens nothing more; after a transition, which
/// stops the opening, or once it is open, a press counts again.
#[test]
fn quick_presses_open_one_terminal_and_a_press_clears_finished() {
    let (dir, path) = folder("rexjump-press", true);
    let x = Control::button(2);
    let on = Mapping::new_action(x, mappings::Input::Pad, jump("rexjump-rx")).unwrap();
    mappings::save(&path, &[on]).unwrap();
    let mut ui = Terminal::open_mode(&path, true).unwrap();
    let (started, starts) = std::sync::mpsc::channel();
    let (go, gate) = std::sync::mpsc::channel::<()>();
    let gate = std::sync::Mutex::new(gate);
    ui.actions = Dispatcher::with(move |action, _, _| {
        started.send(action.clone()).unwrap();
        let _ = gate.lock().unwrap().recv();
        Ok("Opened".into())
    });
    let finished = ("rexjump-rx".into(), "rx".into(), AgentState::Finished);
    ui.agents.states = vec![finished];
    ui.agents.places = vec![(mappings::Host::Rex, None)];
    let tap = |ui: &mut Terminal| {
        ui.act(x, true).unwrap();
        ui.act(x, false).unwrap();
    };
    // Nothing can open it, or it lives elsewhere now: it stays finished.
    let there = vibeconsole_core::FakeInstalled::set(&["rex"]);
    ui.clear_attended(&jump("rexjump-rx"));
    drop(there);
    let _there = vibeconsole_core::FakeInstalled::set(&["rex", "zrex"]);
    ui.agents.places[0].0 = mappings::Host::Tmux;
    ui.clear_attended(&jump("rexjump-rx"));
    assert_eq!(ui.agents.states[0].2, AgentState::Finished);
    ui.agents.places[0].0 = mappings::Host::Rex;
    // What ran, up to a marker that waits its turn behind it.
    let ran = |ui: &Terminal| {
        ui.actions.submit(Action::OutputMute, None).unwrap();
        let mut ran = Vec::new();
        loop {
            go.send(()).unwrap();
            match starts.recv().unwrap() {
                Action::OutputMute => return ran,
                action => ran.push(action),
            }
        }
    };
    for _ in 0..3 {
        tap(&mut ui);
    }
    assert_eq!(ui.agents.states[0].2, AgentState::Idle);
    assert_eq!(ran(&ui), [jump("rexjump-rx")]);
    // It is open: whether it still is can't be told, so a press opens another. A transition
    // stops an opening, and the next press is a new one.
    tap(&mut ui);
    assert_eq!(starts.recv().unwrap(), jump("rexjump-rx"));
    ui.release_all(ModeCause::ReleaseAll).unwrap();
    tap(&mut ui);
    tap(&mut ui);
    assert_eq!(ran(&ui), [jump("rexjump-rx")]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// v9 ticket 185: its terminal popped up once the prompt was sent, and took the focus: nobody
/// went to it, so it still says it finished.
#[test]
fn a_rex_agent_that_popped_up_stays_finished() {
    let (dir, path) = folder("rexjump-pop", true);
    let mut ui = Terminal::open_mode(&path, true).unwrap();
    ui.actions = Dispatcher::with(|_, _, _| Ok("Prompt hello sent to rexjump-pop in Rex".into()));
    ui.agents.states = vec![("rexjump-pop".into(), "rx".into(), AgentState::Finished)];
    ui.agents.places = vec![(mappings::Host::Rex, None)];
    let prompt = Action::Prompt {
        file: "hello".into(),
        target: crate::actions::Target::Agent("rexjump-pop".into()),
        enter: true,
    };
    ui.actions.submit(prompt, None).unwrap();
    let until = Instant::now() + Duration::from_secs(5);
    while !ui.notice.contains("sent to") && Instant::now() < until {
        ui.take_results();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(ui.notice.contains("sent to"), "{}", ui.notice);
    ui.release_all(ModeCause::ReleaseAll).unwrap();
    assert_eq!(ui.agents.states[0].2, AgentState::Finished);
    std::fs::remove_dir_all(dir).unwrap();
}

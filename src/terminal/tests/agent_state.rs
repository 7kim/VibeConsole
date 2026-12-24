//! v9 ticket 13: one state per agent, the same on every page and light, and what an old
//! report counts for.

use super::*;
use AgentState::{Finished, Idle, NeedsInput, NotRunning, SessionEnded, StatusUnknown, Thinking};
use mappings::Host as Lives;

/// Makes `agent`'s last report `minutes` old.
fn aged(file: &str, minutes: u64) {
    let file = crate::status::state_dir().unwrap().join(file);
    let at = std::time::SystemTime::now() - Duration::from_secs(minutes * 60);
    std::fs::File::options()
        .append(true)
        .open(file)
        .and_then(|f| f.set_modified(at))
        .unwrap();
}
/// A session whose Agents list holds one agent per (name, host), refreshed only by the test.
fn with_agents(name: &str, agents: &[(&str, Lives)]) -> (PathBuf, Terminal) {
    let (dir, mut ui, _ran, _) = configure_session(name);
    let mut config = mappings::load_config(&ui.path).unwrap();
    config.status_lights = true;
    config.agents = (agents.iter())
        .map(|(name, host)| {
            let mut agent = mappings::Agent::new(name, "claude", name).unwrap();
            agent.host = *host;
            agent
        })
        .collect();
    mappings::save_config(&ui.path, &config).unwrap();
    ui.status_at = Instant::now() + Duration::from_secs(3600);
    (dir, ui)
}
/// What Live, the Agents page and the lights each say of `agent`.
fn said(ui: &Terminal, agent: &str) -> [String; 3] {
    let live = (ui.agent_rows().into_iter())
        .find(|row| row.name == agent)
        .unwrap();
    let page = (ui.tab_panes(2, 160, 0).into_iter())
        .flat_map(|(_, entries)| entries)
        .flat_map(|(lines, _)| lines)
        .find(|line| line.contains(&format!("{agent} · ")))
        .unwrap();
    let light = (ui.lights.sources(&ui.agents.states).into_iter())
        .find(|(name, _)| name == agent)
        .unwrap();
    [
        live.state.label().into(),
        page.rsplit(" · ").next().unwrap().trim().into(),
        light.1.label().into(),
    ]
}

#[test]
fn live_the_agents_page_and_the_lights_say_the_same_of_an_orca_agent() {
    let (dir, mut ui) = with_agents("one-state", &[("one-state-orca", Lives::Orca)]);
    ui.refresh_agent_states();
    assert_eq!(said(&ui, "one-state-orca"), ["STATUS UNKNOWN"; 3]);
    let session = |state| crate::status::OrcaSession {
        kind: "claude".into(),
        workspace: "/work/app".into(),
        project: "app".into(),
        pane: "tab:leaf".into(),
        state,
        id: None,
        title: None,
        updated: None,
    };
    for (place, state) in [
        (OrcaPlace::NotRunning, NotRunning),
        (OrcaPlace::OtherFolder(vec![]), AgentState::OtherFolder),
        (OrcaPlace::Ended, SessionEnded),
        (OrcaPlace::Unknown, StatusUnknown),
        (OrcaPlace::Live(session(NeedsInput), None), NeedsInput),
        (OrcaPlace::Live(session(StatusUnknown), None), StatusUnknown),
    ] {
        ui.agents.orca_places.insert("one-state-orca".into(), place);
        ui.agents
            .settle(&[], &ui.lights, |name| ui.refresh.tmux_there(name));
        assert_eq!(said(&ui, "one-state-orca"), [state.label(); 3]);
        assert_eq!(
            ui.lights
                .holder(&ui.agents.states)
                .contains("agent one-state-orca"),
            state == NeedsInput
        );
    }
    // Its own hook says what Orca can't, on every page too.
    ui.agents
        .orca_places
        .insert("one-state-orca".into(), OrcaPlace::Unknown);
    ui.agents.settle(
        &[("one-state-orca".into(), Thinking, String::new())],
        &ui.lights,
        |name| ui.refresh.tmux_there(name),
    );
    assert_eq!(said(&ui, "one-state-orca"), ["WORKING"; 3]);
    // Its hook session went quiet: unknown with its age, unless Orca has its pane.
    let file = crate::status::state_dir()
        .unwrap()
        .join("session-quiet-one");
    std::fs::write(&file, "thinking\t0\tclaude\t/work/app\n").unwrap();
    aged("session-quiet-one", 45);
    let quiet = [("one-state-orca".into(), StatusUnknown, "quiet-one".into())];
    ui.agents
        .settle(&quiet, &ui.lights, |name| ui.refresh.tmux_there(name));
    let row = ui.agent_rows().remove(0);
    let age = row.wait.map(|age| age.as_secs() / 60);
    assert_eq!((row.state, age), (StatusUnknown, Some(45)));
    let place = OrcaPlace::Live(session(StatusUnknown), None);
    ui.agents.orca_places.insert("one-state-orca".into(), place);
    ui.agents
        .settle(&quiet, &ui.lights, |name| ui.refresh.tmux_there(name));
    assert_eq!(said(&ui, "one-state-orca"), ["WORKING"; 3]);
    std::fs::remove_file(file).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_report_older_than_the_limit_is_unknown_with_its_age() {
    let (dir, mut ui) = with_agents("old-report", &[("old-report-a", Lives::Herdr)]);
    let look = |ui: &mut Terminal, state, minutes| {
        crate::status::write("old-report-a", state).unwrap();
        aged("agent-old-report-a", minutes);
        ui.refresh_agent_states();
        let row = ui.agent_rows().remove(0);
        (row.state, row.wait.map(|age| age.as_secs() / 60))
    };
    // herdr doesn't list it, so nothing confirms it: 30 minutes, as shipped.
    assert_eq!(look(&mut ui, Thinking, 29).0, Thinking);
    assert_eq!(look(&mut ui, Thinking, 45), (StatusUnknown, Some(45)));
    let [live, page, light] = said(&ui, "old-report-a");
    assert_eq!([&live, &light], ["STATUS UNKNOWN"; 2]);
    assert_eq!(page, "STATUS UNKNOWN, last report 45 min ago");
    assert!(ui.lights.holder(&ui.agents.states).contains("resting"));
    // The user's own limit.
    let mut config = mappings::load_config(&ui.path).unwrap();
    config.stale_after_minutes = 60;
    mappings::save_config(&ui.path, &config).unwrap();
    assert_eq!(look(&mut ui, Thinking, 45).0, Thinking);
    assert_eq!(look(&mut ui, Finished, 61), (StatusUnknown, Some(61)));
    // A new report counts at once.
    assert_eq!(look(&mut ui, Idle, 0).0, Idle);
    std::fs::remove_dir_all(dir).unwrap();
}

/// A session VibeConsole didn't start whose program isn't known (no process to look for).
#[test]
fn an_outside_session_nobody_can_confirm_goes_unknown_too() {
    let (dir, mut ui) = with_agents("old-session", &[]);
    let mut config = mappings::load_config(&ui.path).unwrap();
    config.light_folders = vec![("/srv/old-session".into(), 1)];
    mappings::save_config(&ui.path, &config).unwrap();
    let file = crate::status::state_dir().unwrap().join("session-old-one");
    let look = |ui: &mut Terminal, pid: u32, minutes| {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(
            &file,
            format!("thinking\t{pid}\tclaude\t/srv/old-session\n"),
        )
        .unwrap();
        aged("session-old-one", minutes);
        ui.refresh_agent_states();
        let row = (ui.agent_rows().into_iter())
            .find(|row| row.folder.as_deref() == Some("/srv/old-session"))
            .unwrap();
        (row.state, row.wait.map(|age| age.as_secs() / 60))
    };
    assert_eq!(look(&mut ui, 0, 5).0, Thinking);
    assert_eq!(look(&mut ui, 0, 45), (StatusUnknown, Some(45)));
    // Its process still runs: a long turn stays WORKING.
    assert_eq!(look(&mut ui, std::process::id(), 45).0, Thinking);
    std::fs::remove_file(file).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_limit_is_set_beside_the_light_patterns() {
    let (dir, ui) = with_agents("limit-row", &[]);
    let path = ui.path.clone();
    let mut script = Script {
        keys: vec![
            Key::Up,
            Key::Up,
            Key::Enter,
            Key::Up,
            Key::Up,
            Key::Enter,
            Key::Escape,
        ]
        .into(),
        ..Default::default()
    };
    let _ = light_patterns_menu(&mut script, &path);
    let screens = script.screens.join("\n---\n");
    assert!(
        screens.contains("Agent status unknown after: 30 min without a report"),
        "{screens}"
    );
    assert!(
        screens.contains("Minutes without a report (1 to 1440)"),
        "{screens}"
    );
    assert_eq!(
        mappings::load_config(&path).unwrap().stale_after_minutes,
        32
    );
    std::fs::remove_dir_all(dir).unwrap();
}

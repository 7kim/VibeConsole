//! v9 ticket 13: one state per agent, the same on every page and light, and what an old
//! report counts for.

use super::*;
use AgentState::{Finished, Idle, NeedsInput, NotRunning, SessionEnded, StatusUnknown, Thinking};
use mappings::Host as Lives;

/// Makes `agent`'s last report `minutes` old.
pub(super) fn aged(file: &str, minutes: u64) {
    let file = crate::status::state_dir().unwrap().join(file);
    let at = std::time::SystemTime::now() - Duration::from_secs(minutes * 60);
    std::fs::File::options()
        .append(true)
        .open(file)
        .and_then(|f| f.set_modified(at))
        .unwrap();
}
/// A session whose Agents list holds one agent per (name, host), refreshed only by the test.
pub(super) fn with_agents(name: &str, agents: &[(&str, Lives)]) -> (PathBuf, Terminal) {
    let (dir, mut ui, _ran, _) = configure_session(name);
    let mut config = mappings::load_config(&ui.path).unwrap();
    config.status_lights = true;
    config.agents = (agents.iter())
        .map(|(name, host)| {
            let launch = match host {
                Lives::T3 => "t3", // its launch is a model
                Lives::AppServer => "codex",
                _ => "claude",
            };
            let mut agent = mappings::Agent::new(name, launch, name).unwrap();
            agent.host = *host;
            agent.session = (*host == Lives::OrcaBot).then(|| format!("id-{name}"));
            agent
        })
        .collect();
    config.agent_dir = Some(dir.to_str().unwrap().into());
    mappings::save_config(&ui.path, &config).unwrap();
    ui.status_at = Instant::now() + Duration::from_secs(3600);
    (dir, ui)
}
/// What Live, the Agents page and the lights each say of `agent`.
pub(super) fn said(ui: &Terminal, agent: &str) -> [String; 3] {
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

/// G2: going to an agent whose state file cannot be written names the file I/O stage.
#[test]
fn going_to_an_agent_whose_state_file_cannot_be_written_names_its_stage() {
    let (dir, mut ui) = with_agents("g2-idle-stage", &[("g2-idle", Lives::Tmux)]);
    crate::status::write("g2-idle", Finished).unwrap();
    ui.refresh_agent_states();
    ui.agents.states[0].2 = Finished;
    let file = crate::status::state_dir().unwrap().join("agent-g2-idle");
    let _ = std::fs::remove_file(&file);
    std::fs::create_dir(&file).unwrap();
    ui.clear_finished(&["g2-idle".into()]);
    assert!(
        ui.error.contains("file I/O"),
        "shown error names its stage: {}",
        ui.error
    );
    assert!(
        ui.error.starts_with("Agent status not cleared:"),
        "{}",
        ui.error
    );
    assert_eq!(
        ui.agents.states[0].2, Finished,
        "a failed write leaves the in-memory state finished"
    );
    let _ = std::fs::remove_dir(&file);
    std::fs::remove_dir_all(dir).unwrap();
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
        signal: None,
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
    config.adopt_lights(vec![("/srv/old-session".into(), 1)]);
    mappings::save_config(&ui.path, &config).unwrap();
    let file = crate::status::state_dir().unwrap().join("session-old-one");
    let look = |ui: &mut Terminal, pid: u32, minutes| {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        // Whole at once, as a hook does: another test's refresh deletes a half-written one.
        let said = format!("thinking\t{pid}\tclaude\t/srv/old-session\n");
        crate::actions::write_atomic(&file, &said).unwrap();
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

/// v9 ticket 19: the newest of Orca's word, the agent's status signal and its own hook counts, and
/// its row says who said it and why. A late old report never replaces a newer one.
#[test]
fn the_newest_report_wins_and_the_row_says_who_said_it() {
    use crate::status::{OrcaSession, Report, Source};
    let (dir, mut ui) = with_agents("newest", &[("newest-orca", Lives::Orca)]);
    ui.refresh_agent_states();
    let ago = |seconds| std::time::SystemTime::now() - Duration::from_secs(seconds);
    let ms = |at: std::time::SystemTime| {
        let since = at.duration_since(std::time::UNIX_EPOCH).unwrap();
        u64::try_from(since.as_millis()).unwrap()
    };
    let file = crate::status::state_dir().unwrap().join("session-newest-1");
    let mut look = |orca: (AgentState, u64), signal: Option<(AgentState, u64)>, hook: u64| {
        // Whole at once, as a hook does: another test's refresh deletes a half-written one.
        let said = "needs-input\t0\tclaude\t/work/app\tnewest:leaf\n";
        crate::actions::write_atomic(&file, said).unwrap();
        (std::fs::File::options().append(true).open(&file))
            .and_then(|f| f.set_modified(ago(hook)))
            .unwrap();
        let session = OrcaSession {
            kind: "claude".into(),
            workspace: "/work/app".into(),
            project: "app".into(),
            pane: "newest:leaf".into(),
            state: orca.0,
            id: None,
            title: None,
            updated: Some(ms(ago(orca.1))),
            signal: signal.map(|(state, at)| Report {
                state,
                reason: Some("asks permission: Apply?".into()),
                at: ago(at),
                timed: true,
                from: Source::Signal,
            }),
        };
        (ui.agents.orca_places).insert("newest-orca".into(), OrcaPlace::Live(session, None));
        ui.agents
            .settle(&[], &ui.lights, |name| ui.refresh.tmux_there(name));
        let live = live_text(&ui).join("\n");
        let row = ui.agent_rows().remove(0);
        let said = row.said.unwrap().text();
        assert!(live.contains(&said), "{said}: {live}");
        (row.state, said)
    };
    let from = |state, said: &str| (state, said.to_owned());
    let decision = AgentState::NeedsDecision;
    // Orca's newer word wins over the hook, and a late old hook changes nothing.
    assert_eq!(look((Thinking, 5), None, 60), from(Thinking, "from Orca"));
    assert_eq!(
        look((Thinking, 60), None, 5),
        from(NeedsInput, "from its hook")
    );
    // The signal, when it is the newest; an old one is ignored.
    let asks = "from its status signal: asks permission: Apply?";
    assert_eq!(
        look((Thinking, 60), Some((decision, 5)), 90),
        from(decision, asks)
    );
    let late = look((Thinking, 5), Some((decision, 60)), 90);
    assert_eq!(late, from(Thinking, "from Orca"));
    std::fs::remove_file(file).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

/// v9 ticket 158: a report's own time is kept with the state; a word without one has none.
#[test]
fn a_state_keeps_its_reports_own_time_and_an_untimed_word_has_none() {
    let (dir, mut ui) = with_agents(
        "report-times",
        &[("times-orca", Lives::Orca), ("times-tmux", Lives::Tmux)],
    );
    crate::status::write("times-tmux", Finished).unwrap();
    aged("agent-times-tmux", 3);
    ui.refresh_agent_states();
    let ago = |at: std::time::SystemTime| at.elapsed().unwrap().as_secs();
    assert_eq!(ago(ui.agents.report_times["times-tmux"]) / 60, 3);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    let minute_ago = u64::try_from(now.as_millis()).unwrap() - 60_000;
    // No time; a minute ago; ahead of the clock, which is no time either.
    for (updated, there) in [
        (None, false),
        (Some(minute_ago), true),
        (Some(minute_ago + 3_600_000), false),
    ] {
        let session = crate::status::OrcaSession {
            kind: "claude".into(),
            workspace: "/work/app".into(),
            project: "app".into(),
            pane: "times:leaf".into(),
            state: Finished,
            id: None,
            title: None,
            updated,
            signal: None,
        };
        (ui.agents.orca_places).insert("times-orca".into(), OrcaPlace::Live(session, None));
        ui.agents
            .settle(&[], &ui.lights, |name| ui.refresh.tmux_there(name));
        assert_eq!(ui.agents.states[0].2, Finished);
        let at = ui.agents.report_times.get("times-orca").copied();
        assert_eq!(at.map(ago), there.then_some(60), "{updated:?}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// v9 ticket 19: the needs-me button (Answer the waiting agent) goes round every host: an agent the
/// controller can't answer is opened where it runs, and the next press goes on.
#[test]
fn needs_me_walks_through_every_host() {
    let (dir, mut ui, dispatched, _) = configure_session("needs-me");
    ui.script = Some(Play {
        tmux_windows: "@1\tw1\n",
        tmux_panes: "%7\n",
        tmux_clients: "/dev/pts/3\n",
        ..Play::default()
    });
    ui.status_at = Instant::now() + Duration::from_secs(3600);
    let states = [
        ("on-herdr", "h", AgentState::NeedsDecision, Lives::Herdr),
        (
            "on-server",
            "s",
            AgentState::NeedsDecision,
            Lives::AppServer,
        ),
        ("on-tmux", "w1", NeedsInput, Lives::Tmux),
        ("busy", "b", Thinking, Lives::Herdr),
    ];
    ui.agents.states = (states.iter())
        .map(|(name, window, state, _)| (name.to_string(), window.to_string(), *state))
        .collect();
    ui.agents.places = states.iter().map(|(.., host)| (*host, None)).collect();
    let mut visited = Vec::new();
    for _ in 0..4 {
        ui.answer_next().unwrap();
        let name = states.iter().find(|(name, ..)| ui.notice.contains(name));
        visited.push((name.unwrap().0, ui.answer.is_some()));
    }
    assert_eq!(
        visited,
        [
            ("on-herdr", false),
            ("on-server", false),
            ("on-tmux", true),
            ("on-herdr", false), // answer mode left: the controller is back
        ]
    );
    assert!(
        ui.notice.contains("answering is unavailable on herdr"),
        "{}",
        ui.notice
    );
    // One that can't be reached (its window is gone) is passed by, not tried for ever.
    (ui.answer, ui.needs_me) = (None, None);
    ui.agents.states[0].1 = "gone".into();
    ui.agents.places[0].0 = Lives::Tmux;
    let mut seen = Vec::new();
    for _ in 0..3 {
        ui.answer_next().unwrap();
        seen.push(ui.notice.clone());
    }
    assert!(seen[0].contains("on-herdr isn't running"), "{seen:?}");
    assert!(seen[1].contains("on-server"), "{seen:?}");
    assert_eq!(ui.answer.as_ref().unwrap().agent, "on-tmux", "{seen:?}");
    // While that one is answered, too: the walk goes on past it.
    ui.answer_next().unwrap();
    assert!(
        ui.notice.contains("on-herdr isn't running"),
        "{}",
        ui.notice
    );
    ui.answer_next().unwrap();
    assert!(ui.notice.contains("on-server"), "{}", ui.notice);
    drop(dispatched);
    // Outside the Agents list: named, with why it can't be opened.
    ui.agents.states.clear();
    ui.agents.places.clear();
    ui.lights.sessions = vec![("/work/app".into(), NeedsInput, 0)];
    ui.answer_next().unwrap();
    assert!(ui.notice.contains("app"), "{}", ui.notice);
    assert!(ui.notice.contains("open it where it runs"), "{}", ui.notice);
    std::fs::remove_dir_all(dir).unwrap();
}

/// v9 ticket 19: an agent's menu says what its host can't do, with why, and the same table refuses.
#[test]
fn an_agents_menu_says_what_its_host_cannot_do_and_why() {
    use mappings::Ability;
    for host in Lives::ALL {
        let text = host.abilities();
        for ability in Ability::ALL {
            let why = host.cannot(ability);
            let shown = why.map(|why| format!("{} ({why})", ability.text()));
            assert!(shown.is_none_or(|s| text.contains(&s)), "{text}");
        }
    }
    // herdr-core starts agents; without it (ticket 20) the older version needs a person.
    let start = Lives::Herdr.cannot(Ability::Start);
    assert_eq!(start.is_none(), vibeconsole_core::herdr::core());
    assert!(start.is_none_or(|why| why.contains("herdr-core")));
    assert_eq!(Lives::Tmux.cannot(Ability::Start), None);
    assert!(
        Lives::Tmux
            .cannot(Ability::Status)
            .unwrap()
            .contains("hooks report instead")
    );
    let (dir, ui) = with_agents("abilities", &[("abilities-h", Lives::Herdr)]);
    let mut menu = Script {
        keys: [Key::Escape].into(),
        ..Script::default()
    };
    agent_choice(&mut menu, &ui.path, 0).unwrap();
    let shown = menu.screens.join("\n");
    let without = shown.contains("Unavailable: start (needs herdr-core");
    assert_eq!(without, !vibeconsole_core::herdr::core(), "{shown}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// Orca's reply for one live Claude terminal in `folder`: its state, how old its word is in
/// seconds (negative: ahead of the clock; None: no time) and its pane.
fn orca_in(folder: &str, state: &str, age: Option<i64>, pane: &str) -> String {
    let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_millis() as i64;
    let mut agent = serde_json::json!({"agentType": "claude", "paneKey": pane, "state": state,
        "hasLivePty": true});
    if let Some(age) = age {
        agent["updatedAt"] = (now - age * 1000).into();
    }
    serde_json::json!({"ok": true, "result": {"hostScope": {"hostIds": ["local"]},
        "worktrees": [{"hostId": "local", "path": folder, "repo": "app", "agents": [agent]}]}})
    .to_string()
}
/// One refresh with Orca answering `reply`; what 1 Live and the lights say of `folder`, and who
/// said it.
fn folder_says(ui: &mut Terminal, folder: &str, reply: &str) -> Option<(AgentState, String)> {
    let config = mappings::load_config(&ui.path).unwrap();
    let live = || crate::status::orca_live_sessions(reply);
    let hosted = ui.agents.hear(&config, live, &mut ui.lights);
    ui.agents.read(&config, &ui.lights);
    (ui.agents).settle(&hosted, &ui.lights, |name| ui.refresh.tmux_there(name));
    ui.agents.read_contexts();
    let lit = (ui.lights.sessions.iter())
        .find(|(f, ..)| f == folder)
        .map(|(_, state, _)| *state);
    let row = (ui.agent_rows().into_iter()).find(|row| row.folder.as_deref() == Some(folder));
    assert_eq!(row.as_ref().map(|row| row.state), lit);
    let row = row?;
    let said = row.said.map(|said| said.text()).unwrap_or_default();
    assert!(live_text(ui).join("\n").contains(&said), "{said}");
    Some((row.state, said))
}

/// v9 ticket 152: in a folder outside the Agents list the newest report counts, Orca's from its
/// own list of live agents.
#[test]
fn the_newest_report_wins_in_a_folder_outside_the_list() {
    let folder = "/srv/newest-folder";
    let (dir, mut ui) = with_agents("newest-folder", &[]);
    let mut config = mappings::load_config(&ui.path).unwrap();
    config.adopt_lights(vec![(folder.into(), 1)]);
    mappings::save_config(&ui.path, &config).unwrap();
    let file = crate::status::state_dir()
        .unwrap()
        .join("session-newest-folder");
    let hook = |minutes, pane: &str| {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let pid = std::process::id();
        let said = format!("needs-input\t{pid}\tclaude\t{folder}\t{pane}\n");
        crate::actions::write_atomic(&file, &said).unwrap();
        aged("session-newest-folder", minutes);
    };
    let says = |state, who: &str| Some((state, who.to_owned()));
    let mut look =
        |state, age, pane| folder_says(&mut ui, folder, &orca_in(folder, state, age, pane));
    // Only Orca knows it, with a time or not; one from ahead of the clock says nothing.
    let orca = says(Thinking, "from Orca");
    assert_eq!(look("working", Some(5), "nf:one"), orca);
    assert_eq!(look("working", None, "nf:one"), orca);
    assert_eq!(look("working", Some(-3600), "nf:one"), None);
    // The same session by its pane, and a hook that names no pane.
    for pane in ["nf:one", ""] {
        hook(5, pane);
        assert_eq!(look("working", Some(60), "nf:one"), orca, "{pane}");
        // Orca at rest, and newer: nothing to light.
        assert_eq!(look("idle", Some(60), "nf:one"), None, "{pane}");
        let own = says(NeedsInput, "from its hook");
        for untold in [Some(600), None, Some(-3600)] {
            assert_eq!(look("working", untold, "nf:one"), own, "{pane} {untold:?}");
        }
        // Past the limit (30 minutes) a report without a time counts.
        hook(45, pane);
        assert_eq!(look("working", None, "nf:one"), orca, "{pane}");
    }
    // Another terminal in the folder is another session: the one that waits still shows.
    hook(5, "nf:other");
    let own = says(NeedsInput, "from its hook");
    assert_eq!(look("working", Some(60), "nf:one"), own);
    assert_eq!(look("waiting", Some(60), "nf:one"), says(NeedsInput, ""));
    std::fs::remove_file(file).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

/// v9 ticket 152: a listed Orca agent's hook session is looked up once a refresh, for its state
/// and its numbers; a new session in its pane shows at the next one.
#[test]
fn a_new_session_in_an_orca_pane_shows_whole_at_the_next_refresh() {
    let (dir, mut ui) = with_agents("one-lookup", &[("one-lookup-orca", Lives::Orca)]);
    let config = mappings::load_config(&ui.path).unwrap();
    let folder = dir.to_str().unwrap();
    let live = crate::status::orca_live_sessions(&orca_in(folder, "done", Some(600), "ol:leaf"));
    let start = |id: &str, state: &str, model: &str| {
        let file = crate::status::state_dir()
            .unwrap()
            .join(format!("session-{id}"));
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let said = format!("{state}\t0\tclaude\t{folder}\tol:leaf\n");
        crate::actions::write_atomic(&file, &said).unwrap();
        claude_line(id, "/home/u/.claude", model, "1.00", "10", "42");
        file
    };
    let old = start("one-lookup-old", "thinking", "Opus 5.5");
    aged("session-one-lookup-old", 1);
    let settle = |ui: &mut Terminal| {
        let hosted = (ui.agents).hear(&config, || live.clone(), &mut ui.lights);
        ui.agents.read(&config, &ui.lights);
        (ui.agents).settle(&hosted, &ui.lights, |name| ui.refresh.tmux_there(name));
    };
    let shown = |ui: &Terminal| {
        let row = ui.agent_rows().remove(0);
        (row.state, row.context.unwrap().0.model.unwrap())
    };
    settle(&mut ui);
    // It starts between the state and the numbers: this refresh stays with the one it found.
    let new = start("one-lookup-new", "needs-input", "Sonnet 5.5");
    ui.agents.read_contexts();
    assert_eq!(shown(&ui), (Thinking, "Opus 5.5".into()));
    settle(&mut ui);
    ui.agents.read_contexts();
    assert_eq!(shown(&ui), (NeedsInput, "Sonnet 5.5".into()));
    for file in [old, new] {
        std::fs::remove_file(file).unwrap();
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// v9 ticket 163: a session that is a T3 Code agent's own shows as that agent's one row. Processes
/// are a made-up /proc: this test's is under T3 Code's server, the first one isn't.
#[test]
fn an_agent_working_in_t3_code_shows_one_row() {
    use vibeconsole_core::t3::{self, Seen};
    let agents = [("t3-row-a", Lives::T3), ("t3-row-b", Lives::T3)];
    let (dir, mut ui) = with_agents("t3-row", &agents);
    let folder = dir.to_str().unwrap().to_owned();
    let mut config = mappings::load_config(&ui.path).unwrap();
    config.adopt_lights(vec![(folder.clone(), 1)]);
    config.agent_dir = Some("/changed".into()); // since: the thread stays where it started
    let recorded: serde_json::Value =
        serde_json::from_str(include_str!("../../../testdata/t3-threads.json")).unwrap();
    let start = |agent: &str| {
        // Each agent has a thread of its own, as T3 Code gives them.
        let own = format!("mcp:{agent}-");
        let started = recorded["start"].to_string().replace("mcp:", &own);
        t3::prompt(agent, &folder, "t3", "x", &mut |_| Ok(started.clone())).unwrap();
    };
    // The recorded thread, as T3 Code tells it of Claude there, its last event `minutes` ago.
    let recorded_at = std::time::UNIX_EPOCH + Duration::from_secs(1_798_150_835);
    let thread = |minutes: u64, edit: &dyn Fn(&mut serde_json::Value)| {
        let mut shown = recorded["running"].clone();
        shown["thread"]["providerInstanceId"] = "claudeAgent".into();
        edit(&mut shown["thread"]);
        let mut thread = t3::thread(&shown.to_string()).unwrap();
        assert!(thread.report.at >= recorded_at && thread.report.timed);
        thread.report.at = std::time::SystemTime::now() - Duration::from_secs(minutes * 60);
        Some(Seen::Thread(Box::new(thread)))
    };
    let running = || thread(0, &|_| {});
    let done = |minutes| thread(minutes, &|t| t["status"] = "completed".into());
    ui.agents.processes = dir.join("proc");
    let us = std::process::id();
    let process = |pid: u32, name: &str, parent: u32, tty: u32| {
        let at = dir.join(format!("proc/{pid}"));
        std::fs::create_dir_all(&at).unwrap();
        let stat = format!("{pid} ({name}) S {parent} {pid} {pid} {tty} -1 0");
        std::fs::write(at.join("stat"), stat).unwrap();
    };
    process(us, "claude", 4_000_003, 0);
    process(4_000_003, "t3code", 4_000_002, 0);
    process(4_000_002, "t3", 4_000_001, 0);
    process(4_000_001, "systemd", 1, 0);
    process(1, "claude", 4_000_001, 0);
    let state = crate::status::state_dir().unwrap();
    std::fs::create_dir_all(&state).unwrap();
    let file = |id: &str| state.join(format!("session-t3-row-{id}"));
    let session_in = |cwd: &str, id: &str, said: &str, pid: u32, minutes: u64| {
        let text = format!("{said}\t{pid}\tclaude\t{cwd}\t\n");
        crate::actions::write_atomic(&file(id), &text).unwrap();
        aged(&format!("session-t3-row-{id}"), minutes);
    };
    let session = |id: &str, said: &str, pid: u32, minutes| {
        session_in(&folder, id, said, pid, minutes);
    };
    // The agent's state, then the folder's own row, the same on its light.
    claude_line(
        "t3-row-mine",
        "/home/u/.claude",
        "Opus 5.5",
        "1.00",
        "10",
        "42",
    );
    let fresh = std::cell::Cell::new(false);
    let mut look = |seen: Option<Seen>| {
        t3::answered("t3-row-a", seen);
        if fresh.take() {
            ui.agents.t3_sessions.clear();
        }
        let hosted = ui.agents.hear(&config, || None, &mut ui.lights);
        ui.agents.read(&config, &ui.lights);
        (ui.agents).settle(&hosted, &ui.lights, |name| ui.refresh.tmux_there(name));
        ui.agents.read_contexts();
        let rows = ui.agent_rows();
        let lit = (ui.lights.sessions.iter())
            .map(|(_, state, _)| *state)
            .next();
        let outside = rows.iter().find(|row| row.host.is_none()).map(|r| r.state);
        assert_eq!(outside, lit);
        let agent = rows.iter().find(|row| row.name == "t3-row-a").unwrap();
        assert!(outside.is_some() || agent.context.is_some(), "its numbers");
        (agent.state, outside)
    };
    let one = |state| (state, None);
    let two = |state, outside| (state, Some(outside));

    // No thread yet: the session isn't the agent's.
    session("mine", "needs-input", us, 0);
    assert_eq!(look(running()), two(NotRunning, NeedsInput));
    start("t3-row-a");
    // Another program's thread, or one in its own worktree, isn't this session.
    let other = thread(0, &|t| t["providerInstanceId"] = "codex".into());
    assert_eq!(look(other).1, Some(NeedsInput));
    let away = thread(0, &|t| t["worktreePath"] = "/elsewhere".into());
    assert_eq!(look(away).1, Some(NeedsInput));
    // Nor is one that spoke when the thread did nothing: another thread's, before or after it.
    assert_eq!(look(done(60)), two(Finished, NeedsInput));
    session("mine", "needs-input", us, 60);
    assert_eq!(look(running()), two(Thinking, NeedsInput));
    assert_eq!(look(done(5)), two(Finished, NeedsInput));

    session("mine", "needs-input", us, 0);
    assert_eq!(look(running()), one(Thinking), "T3 Code's word counts");
    // Being asked again (after a prompt) changes nothing; not running or not known does.
    assert_eq!(look(None).1, None);
    assert_eq!(look(Some(Seen::NotRunning)).1, Some(NeedsInput));
    assert_eq!(look(Some(Seen::Unknown)).1, Some(NeedsInput));
    let later = thread(0, &|t| t["status"] = "a later word".into());
    assert_eq!(look(later).1, Some(NeedsInput));
    // Once known it stays the agent's: an hour later, and in a folder below.
    assert_eq!(look(done(60)), one(Finished));
    // Another process, such as `vibeconsole needs-me`, knows it too (v9 ticket 107).
    fresh.set(true);
    assert_eq!(look(done(60)), one(Finished));
    let below = format!("{folder}/below");
    session_in(&below, "mine", "needs-input", us, 0);
    assert_eq!(look(done(60)), one(Finished));
    session("mine", "needs-input", us, 0);

    // A terminal in the same folder keeps its row; the agent's own stays hidden.
    session("terminal", "finished", 1, 0);
    assert_eq!(look(running()), two(Thinking, Finished));
    // One whose parents can't be read may be the agent's: both show.
    std::fs::remove_dir_all(dir.join("proc/1")).unwrap();
    assert_eq!(look(running()), two(Thinking, NeedsInput));
    // Two under T3 Code: which is the agent's can't be told.
    session("terminal", "finished", us, 0);
    assert_eq!(look(running()), two(Thinking, NeedsInput));
    std::fs::remove_file(file("terminal")).unwrap();
    assert_eq!(look(running()), one(Thinking));
    // Two T3 Code agents on the folder.
    start("t3-row-b");
    assert_eq!(look(running()), two(Thinking, NeedsInput));
    t3::forget("t3-row-b").unwrap();
    assert_eq!(look(running()), one(Thinking));
    // Its thread in a worktree, asked again, isn't on the folder where the other agent's runs.
    let tree = format!("{folder}/tree");
    session_in(&tree, "mine", "needs-input", us, 0);
    start("t3-row-b");
    assert_eq!(
        look(thread(0, &|t| t["worktreePath"] = tree.clone().into())).1,
        None
    );
    t3::answered("t3-row-b", None); // not answered yet, however fast this computer is
    assert_eq!(look(None).1, None);
    t3::forget("t3-row-b").unwrap();
    // A new thread of the agent's: the old one's session isn't its own.
    session("mine", "needs-input", us, 60);
    assert_eq!(look(running()), one(Thinking));
    t3::forget("t3-row-a").unwrap();
    let next = recorded["start"].to_string().replace("mcp:", "mcp:next-");
    t3::prompt("t3-row-a", &folder, "t3", "x", &mut |_| Ok(next.clone())).unwrap();
    assert_eq!(look(running()), two(Thinking, NeedsInput));
    session("mine", "needs-input", us, 0);
    // In a terminal T3 Code's own window opened.
    process(us, "claude", 4_000_003, 34817);
    assert_eq!(look(running()), two(Thinking, NeedsInput));

    std::fs::remove_file(file("mine")).unwrap();
    t3::forget("t3-row-a").unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

/// A stopped agent shows none of its last session's numbers, in the table and the gallery; they
/// come back once it runs. One whose state is unknown may be running, so it keeps them.
#[test]
fn a_stopped_agent_shows_no_numbers_until_it_runs_again() {
    let (dir, mut ui) = with_agents("stopped-numbers", &[("stopped-numbers", Lives::Tmux)]);
    let state = crate::status::state_dir().unwrap();
    std::fs::create_dir_all(&state).unwrap();
    let last = state.join("last-session-stopped-numbers");
    std::fs::write(&last, "stopped-numbers-1\tclaude\n").unwrap();
    claude_line(
        "stopped-numbers-1",
        "/home/u/.claude",
        "Opus 5.6",
        "0.35",
        "15",
        "42",
    );
    let shows = |ui: &mut Terminal, numbers: bool| {
        for cards in [false, true] {
            ui.pages.agent_cards = cards;
            let text = live_text(ui).join("\n");
            let what = format!("{:?} {text}", ui.agents.states);
            for number in ["15%", "Opus 5.6", "$0.35"] {
                assert_eq!(text.contains(number), numbers, "{number}: {what}");
            }
            assert_eq!(text.contains("Model — · cost —"), !numbers, "{what}");
            assert!(
                text.contains("5h 58% left"),
                "the account's limits stay: {what}"
            );
        }
    };
    let refresh = |ui: &mut Terminal| {
        ui.refresh_agent_states();
        ui.agents.read_contexts();
    };
    refresh(&mut ui);
    assert_eq!(ui.agents.states[0].2, NotRunning);
    shows(&mut ui, false);
    assert!(last.exists(), "single-use prompts' notes read it");
    crate::status::write("stopped-numbers", Thinking).unwrap();
    refresh(&mut ui);
    assert_eq!(ui.agents.states[0].2, Thinking);
    shows(&mut ui, true);
    for (state, numbers) in [(SessionEnded, false), (StatusUnknown, true)] {
        ui.agents.states[0].2 = state;
        shows(&mut ui, numbers);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// Codex's own memory job, left in a session file by an older build, is no row and no light;
/// a project of the user's called "memories" is both.
#[test]
fn codexs_memory_job_is_no_row_and_no_light() {
    let (dir, mut ui) = with_agents("codex-memories", &[]);
    let hooks = crate::status::TOOLS[1].hooks_file().unwrap();
    let job = hooks.with_file_name("memories");
    let own = "/work/codex-memories/memories";
    let mut config = mappings::load_config(&ui.path).unwrap();
    config.adopt_lights(vec![(job.to_str().unwrap().into(), 1), (own.into(), 2)]);
    mappings::save_config(&ui.path, &config).unwrap();
    hook_session("codex-memories-job", "codex", job.to_str().unwrap(), "");
    let mine = hook_session("codex-memories-own", "codex", own, "");
    ui.agents.hear(&config, || None, &mut ui.lights);
    ui.agents.read(&config, &ui.lights);
    let lit = (ui.lights.sessions.iter()).map(|(folder, ..)| folder.as_str());
    assert_eq!(lit.collect::<Vec<_>>(), [own]);
    let rows = ui.agent_rows().into_iter().map(|row| row.folder.unwrap());
    assert_eq!(rows.collect::<Vec<_>>(), [own]);
    std::fs::remove_file(mine).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

/// Agents the user started elsewhere have a pane of their own under Agents, in both views; its
/// rows are reached with the arrows, and Enter goes to one that can be shown and says of another
/// how to add it.
#[test]
fn other_agents_have_their_own_pane_and_can_be_gone_to() {
    use vibeconsole_core::session::agents::Elsewhere;
    let (dir, mut ui, ran, _) = configure_session("other-agents");
    ui.status_at = Instant::now() + Duration::from_secs(3600);
    ui.agents.states = vec![("mine".into(), "w1".into(), Idle)];
    let panes = |ui: &Terminal| {
        (ui.tab_panes(0, 140, usize::MAX).into_iter())
            .map(|(title, rows)| {
                let lines = rows.into_iter().flat_map(|(lines, _)| lines);
                (title, lines.collect::<Vec<_>>().join("\n"))
            })
            .collect::<Vec<_>>()
    };
    const OTHERS: &str = "Other agents · not started by VibeConsole";
    assert!(!panes(&ui).iter().any(|(title, _)| title == OTHERS));
    let (theirs, unknown) = ("/srv/site", "/srv/plain");
    ui.lights.sessions = vec![
        (theirs.into(), Thinking, 0),
        (unknown.into(), NeedsInput, 0),
    ];
    let go = crate::actions::Action::HerdrFocus("@t7".into());
    let known = Elsewhere {
        name: Some("claude · herdr".into()),
        go: Some(go.clone()),
    };
    ui.agents.folder_elsewhere = [(theirs.to_owned(), known)].into();
    for cards in [false, true] {
        ui.pages.agent_cards = cards;
        let shown = panes(&ui);
        let (title, agents) = &shown[1];
        assert!(title.starts_with("Agents · "), "{title}");
        assert!(
            agents.contains("mine") && !agents.contains("plain"),
            "{agents}"
        );
        assert!(!agents.contains("claude · herdr"), "{agents}");
        let (title, others) = &shown[2];
        assert_eq!(title, OTHERS);
        assert!(!others.contains("mine"), "{others}");
        // The most urgent first, then the herdr one by its program, its folder beside it.
        let at = |word: &str| {
            others
                .find(word)
                .unwrap_or_else(|| panic!("{word}: {others}"))
        };
        assert!(at("plain") < at("claude · herdr"), "{others}");
        assert!(at("INPUT") < at("WORKING"), "{others}");
    }
    ui.pages.agent_cards = false;
    // From the list's agent: the one nothing is known of, then herdr's.
    let press = |ui: &mut Terminal, keys: &[Key]| {
        ui.script = Some(Play {
            steps: keys.iter().copied().map(Step::Key).collect(),
            ..Play::default()
        });
        ui.at_menu = true;
        assert_eq!(command_menu(ui).unwrap(), None);
        ui.script.take().unwrap().screens.join("\n")
    };
    use Key::{Character, Down, Enter, Escape};
    ui.live_start = true;
    let shown = press(&mut ui, &[Down, Enter, Escape]);
    assert!(
        shown.contains("VibeConsole didn't start this one"),
        "{shown}"
    );
    assert!(shown.contains("3 Agents › Add agent"), "{shown}");
    assert!(ran.try_recv().is_err(), "nothing is offered or run");
    ui.live_start = true;
    let shown = press(&mut ui, &[Down, Down, Enter, Enter, Escape]);
    assert!(shown.contains("Go to it"), "{shown}");
    assert_eq!(ran.recv_timeout(Duration::from_secs(2)).unwrap(), go);
    // Focus lists the one that asks, and Enter works there too.
    ui.notice.clear();
    let shown = press(&mut ui, &[Character(b'z'), Enter, Escape, Escape]);
    assert!(
        shown.contains("Focus · the agents that need you"),
        "{shown}"
    );
    assert!(
        shown.contains("VibeConsole didn't start this one"),
        "{shown}"
    );
    // Its word can't be saved on a control: the terminal is gone tomorrow.
    assert!(crate::actions::Action::parse(&go.encode()).is_err());
    std::fs::remove_dir_all(dir).unwrap();
}

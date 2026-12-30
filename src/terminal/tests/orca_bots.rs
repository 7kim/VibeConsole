//! v9 ticket 103: Orca's bots as agents.

use super::agent_state::said;
use super::*;
use serde_json::Value;
use vibeconsole_core::session::agents::OrcaTold;

/// Orca's recorded replies: (`bot list`, `worktree ps`).
fn recorded() -> (Value, Value) {
    let text = include_str!("../../../testdata/orca-bots.json");
    let mut all: Value = serde_json::from_str(text).unwrap();
    (all["list"].take(), all["ps"].take())
}
fn no_agents(name: &str) -> (PathBuf, Terminal, PathBuf) {
    let (dir, ui, _ran, _) = configure_session(name);
    let path = dir.join("mappings.tsv");
    let mut config = mappings::load_config(&path).unwrap();
    config.agents.clear();
    config.agent_dir = None;
    config.status_lights = true;
    mappings::save_config(&path, &config).unwrap();
    (dir, ui, path)
}
/// Add agent (or edit agent `index`), as far as the list of Orca's bots.
fn to_the_bots(name: &str) -> Vec<Key> {
    let mut keys = typed(name);
    keys.push(Key::Enter);
    keys.extend(vec![Key::Down; 6]); // Orca bot
    keys.push(Key::Enter);
    keys
}
fn run(path: &Path, index: usize, keys: Vec<Key>, list: Option<&Value>) -> Script {
    run_with(path, index, keys, list, &recorded().1)
}
fn run_with(path: &Path, index: usize, keys: Vec<Key>, list: Option<&Value>, ps: &Value) -> Script {
    let mut script = Script {
        keys: keys.into(),
        orca_bots: list.map(Value::to_string),
        orca_ps: Some(ps.to_string()),
        run_error: Some("timeout: ".into()),
        ..Default::default()
    };
    agent_choice(&mut script, path, index).unwrap();
    assert!(script.keys.is_empty(), "{}", script.screens.join("\n---\n"));
    script
}

/// The user's error, 22 Dec 2026: a bot has no terminal, and the folder Orca keeps its bots in
/// is no workspace. Orca's refusal is the one it gave for `~/.orca/bots` on 28 Dec 2026.
#[test]
fn the_folder_of_the_bots_is_refused_as_a_workspace_and_a_bot_needs_no_folder() {
    use Key::*;
    let (dir, _ui, path) = no_agents("bot-workspace");
    let bots = dir.join("bots").to_str().unwrap().to_owned();
    std::fs::create_dir_all(&bots).unwrap();
    let before = config_folder(&path);
    let mut keys = typed("bug");
    keys.extend([Enter, Down, Enter]); // Orca
    keys.extend(typed("claude"));
    keys.push(Enter);
    keys.extend(typed(&bots));
    keys.extend([Enter, Enter, Enter]); // folder, octave, Back
    let mut script = Script {
        keys: keys.into(),
        orca_refuses: vec![bots.clone()],
        ..Default::default()
    };
    agent_choice(&mut script, &path, 0).unwrap();
    let screens = script.screens.join("\n---\n");
    let error = format!("Orca agent bug: {bots} isn't an Orca workspace");
    assert!(screens.contains(&error), "{screens}");
    assert_unchanged(&config_folder(&path), &before, "nothing saved");

    let mut keys = to_the_bots("bug");
    keys.extend([Down, Enter, Enter]); // Bug investigation, octave
    let script = run(&path, 0, keys, Some(&recorded().0));
    let screens = script.screens.join("\n---\n");
    assert!(!screens.contains("workspace folder ("), "{screens}");
    assert!(!script.ran.iter().any(|r| r.contains("worktree show")));
    assert_eq!(mappings::load_config(&path).unwrap().agents.len(), 1);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_bot_is_picked_by_name_and_saved_by_its_id() {
    use Key::*;
    let (dir, _ui, path) = no_agents("bot-picked");
    let list = recorded().0;
    let mut keys = to_the_bots("bug");
    keys.extend([Down, Enter, Enter]);
    let script = run(&path, 0, keys, Some(&list));
    let screens = script.screens.join("\n---\n");
    for row in [
        "Quiet one · claude · IDLE",
        "Bug investigation · claude · WORKING",
        "Site Architect · codex · FINISHED",
        "Night watch · claude · PAUSED",
    ] {
        assert!(screens.contains(row), "{row}: {screens}");
    }
    let saved = || mappings::load_config(&path).unwrap().agents;
    let bug = saved().remove(0);
    assert_eq!(bug.host, mappings::Host::OrcaBot);
    assert_eq!(
        (&*bug.launch, bug.session.as_deref(), &bug.project),
        ("claude", Some("b-working"), &None)
    );

    // The same bot again, no answer, and no bots: each says why and saves nothing.
    let before = config_folder(&path);
    let mut again = to_the_bots("bug-2");
    again.extend([Down, Enter, Enter]); // Back
    let mut stop = to_the_bots("bug-2");
    stop.push(Enter); // Back
    let mut none = list.clone();
    none["result"]["bots"] = serde_json::json!([]);
    for (keys, list, says) in [
        (again, Some(&list), "Bug investigation is already agent bug"),
        (stop.clone(), None, ORCA_NO_ANSWER),
        (stop, Some(&none), "Orca has no bots on this computer"),
    ] {
        let screens = run(&path, 1, keys, list).screens.join("\n---\n");
        assert!(screens.contains(says), "{says}: {screens}");
        assert_unchanged(&config_folder(&path), &before, says);
    }

    // Ticket 190: Orca gets its time, and the wait for it can be stopped.
    let mut script = Script {
        keys: to_the_bots("bug-2").into(),
        tools: [None].into(),
        ..Default::default()
    };
    agent_choice(&mut script, &path, 1).unwrap();
    assert_eq!(
        script.tool_calls,
        [[
            "timeout",
            "--kill-after=1",
            "10",
            "orca",
            "bot",
            "list",
            "--json"
        ]]
    );
    assert!(script.ran.is_empty() && script.keys.is_empty());
    assert_unchanged(&config_folder(&path), &before, "stopped");

    // A paired computer's bot isn't offered: it would look deleted whenever that one is off.
    let mut paired = list.clone();
    let away =
        serde_json::json!({"id": "b-away", "name": "Away", "agent": "claude", "paused": false});
    paired["result"]["bots"].as_array_mut().unwrap().push(away);
    let mut keys = to_the_bots("bug-2");
    keys.push(Escape);
    let screens = run(&path, 1, keys, Some(&paired)).screens.join("\n---\n");
    assert!(
        screens.contains("Not listed: 1 on another computer"),
        "{screens}"
    );
    assert!(!screens.contains("Away"), "{screens}");

    // Ticket 104: a prompt can be sent to it.
    let config = mappings::load_config(&path).unwrap();
    let bug_target = crate::actions::Target::Agent("bug".into());
    assert!(prompt_targets(&path, &config, None).contains(&bug_target));

    // Its jump is in the Orca family's list, by the agent's name; so it is for Ask to map agents.
    let mut script = Script {
        keys: vec![Down, Enter, Enter].into(),
        ..Default::default()
    };
    let pad = Control::from_note(10, 36).unwrap();
    let picked = orca_mapping(&mut script, &path, pad, mappings::Input::Pad, None).unwrap();
    let jump = crate::terminal::orca_bots::jump("bug");
    assert_eq!(picked.unwrap().action, jump);
    let screens = script.screens.join("\n---\n");
    assert!(screens.contains("bug (bot: its chat)"), "{screens}");
    let device = mappings::ProfileDevice {
        name: mappings::AKAI_NAME,
        context: mappings::Context::default(),
        controls: vec![(pad, "Pad 1".into())],
    };
    let asked = mappings::map_agents_request("", &[device], &config).unwrap();
    assert!(
        asked.contains(&format!("- jump to bug: {}", jump.encode())),
        "{asked}"
    );
    let mapping = |action| Mapping::new_action(pad, mappings::Input::Pad, action).unwrap();
    let check = |action| mappings::check_agent_mappings("", &[mapping(action)], &config);
    check(jump.clone()).unwrap();
    // A rename takes its jumps along, in sequences too.
    let mut renames = config.clone();
    let step = crate::actions::Step::Do(jump.clone());
    let sequence = crate::actions::Action::Sequence(vec![step]);
    renames.mappings = vec![mapping(jump.clone()), mapping(sequence)];
    renames.rename_jumps("bug", "bugs");
    let named = (renames.mappings.iter()).flat_map(|m| m.action.orca_jumps());
    assert_eq!(named.collect::<Vec<_>>(), ["bugs", "bugs"]);
    // Its program's name isn't its jump.
    check(crate::actions::Action::OrcaJump {
        agent: "claude".into(),
        folder: "/".into(),
        pane: None,
    })
    .unwrap_err();

    // Renamed in Orca: Edit still finds it, chosen.
    let mut renamed = list;
    renamed["result"]["bots"][1]["name"] = "Bug hunter".into();
    let keys = vec![Enter; 5]; // Edit, its name, its host, the bot, octave
    let mut ps = recorded().1;
    ps["result"]["worktrees"][2]["bot"] = "Bug hunter".into();
    let screens = run_with(&path, 0, keys, Some(&renamed), &ps)
        .screens
        .join("\n---\n");
    assert!(screens.contains("Bug hunter · claude"), "{screens}");
    assert_eq!(saved(), [bug]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn every_page_says_what_a_bot_does_and_a_terminal_agent_stays_its_own() {
    use crate::terminal::orca_bots::jump;
    let soon = Duration::from_secs(5);
    let (dir, mut ui, path) = no_agents("bot-rows");
    let (sent, ran) = std::sync::mpsc::channel();
    let refuses = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let refused = refuses.clone();
    ui.actions = crate::actions::Dispatcher::with(move |action, _, _| {
        sent.send(action.clone()).unwrap();
        match refused.load(Ordering::Relaxed) {
            true => Err("no window".into()),
            false => Ok("opened".into()),
        }
    });
    let mut config = mappings::load_config(&path).unwrap();
    let bot = |name: &str, id: &str| {
        let mut agent = mappings::Agent::new(name, "claude", name).unwrap();
        agent.host = mappings::Host::OrcaBot;
        agent.session = Some(id.into());
        agent
    };
    let mut own = mappings::Agent::new("bots-own", "claude", "bots-own").unwrap();
    own.host = mappings::Host::Orca;
    config.agents = vec![
        own,
        bot("bots-idle", "b-idle"),
        bot("bots-working", "b-working"),
        bot("bots-finished", "b-finished"),
        bot("bots-paused", "b-paused"),
        bot("bots-gone", "b-deleted"),
    ];
    mappings::save_config(&path, &config).unwrap();
    ui.status_at = Instant::now() + Duration::from_secs(3600);
    ui.refresh_agent_states();
    let (mut list, mut ps) = recorded();
    let now = || {
        let since = std::time::SystemTime::now().duration_since(std::time::SystemTime::UNIX_EPOCH);
        u64::try_from(since.unwrap().as_millis()).unwrap()
    };
    let updated = ps["result"]["worktrees"][3]["agents"][0]["updatedAt"].take();
    ps["result"]["worktrees"][3]["agents"][0]["updatedAt"] = now().into();
    // A tmux agent that had this name still reports: it isn't the bot.
    crate::status::write("bots-idle", AgentState::NeedsInput).unwrap();
    let hear = |ui: &mut Terminal, list: Option<&Value>, ps: &Value| {
        let live = crate::status::orca_live_sessions(&ps.to_string()).unwrap();
        ui.agents.orca_places = orca_places(&config, Some(&live), &[]);
        let known =
            list.and_then(|l| vibeconsole_core::bots::read(&l.to_string(), Some(&ps.to_string())));
        ui.agents.hear_bots(&config, || known);
        ui.agents
            .settle(&[], &ui.lights, |name| ui.refresh.tmux_there(name));
    };
    // What a bot did before VibeConsole asked is no news; what it does next is.
    hear(&mut ui, None, &ps);
    let before = ui.lights.sources(&ui.agents.states);
    hear(&mut ui, Some(&list), &ps);
    let news = |ui: &Terminal, before| {
        let old = crate::terminal::orca_bots::without_first(before, &ui.agents);
        let new = ui.lights.sources(&ui.agents.states);
        let differs = |name: &str| {
            let find = |all: &[(String, AgentState)]| all.iter().find(|a| a.0 == name).cloned();
            find(&old) != find(&new)
        };
        ["bots-finished", "bots-working"].map(differs)
    };
    assert_eq!(news(&ui, before), [false, false]);
    for (agent, says) in [
        ("bots-own", "WORKING"),
        ("bots-idle", "IDLE"),
        ("bots-working", "WORKING"),
        ("bots-finished", "FINISHED"),
        ("bots-paused", "PAUSED"),
        ("bots-gone", "GONE"),
    ] {
        assert_eq!(said(&ui, agent), [says; 3], "{agent}");
    }
    let named = |ui: &Terminal| {
        let rows = ui.agent_rows();
        let row = rows.iter().find(|r| r.name == "bots-working").unwrap();
        row.project.clone()
    };
    assert_eq!(named(&ui), "Bug investigation");
    let before = ui.lights.sources(&ui.agents.states);

    // Finished long ago (as recorded): at rest, its light out.
    ps["result"]["worktrees"][3]["agents"][0]["updatedAt"] = updated;

    // Renamed in Orca, and its chat asks: the new name, and only the bot's state moves.
    list["result"]["bots"][1]["name"] = "Bug hunter".into();
    ps["result"]["worktrees"][2]["bot"] = "Bug hunter".into();
    ps["result"]["worktrees"][2]["agents"][0]["state"] = "waiting".into();
    hear(&mut ui, Some(&list), &ps);
    assert_eq!(news(&ui, before), [true, true]);
    assert_eq!(said(&ui, "bots-finished"), ["IDLE"; 3]);
    assert_eq!(named(&ui), "Bug hunter");
    assert_eq!(said(&ui, "bots-working"), ["NEEDS INPUT"; 3]);
    assert_eq!(said(&ui, "bots-own"), ["WORKING"; 3]);

    // Orca's list of bots didn't come: they are unknown, the terminal agent isn't.
    hear(&mut ui, None, &ps);
    assert_eq!(said(&ui, "bots-working"), ["STATUS UNKNOWN"; 3]);
    assert_eq!(said(&ui, "bots-gone"), ["STATUS UNKNOWN"; 3]);
    assert_eq!(said(&ui, "bots-own"), ["WORKING"; 3]);

    // What it can't do yet is named.
    let rows = ui.agent_rows();
    let row = rows.iter().find(|r| r.name == "bots-working").unwrap();
    let host = row.host.unwrap();
    let why = host.cannot(mappings::Ability::Read).unwrap();
    assert!(why.contains("can't do this with a bot yet"), "{why}");
    assert_eq!(host.cannot(mappings::Ability::Dictate), None);

    // Dictating to one: refused while its chat asks, whatever a state file of its name says.
    hear(&mut ui, Some(&list), &ps);
    let asks = ui.voice_waiting("bots-working");
    assert_eq!(asks, Some("answer in its chat in Orca"));
    assert_eq!(ui.voice_waiting("bots-idle"), None);

    // Ticket 104: going to it opens its chat, and one that had finished is then at rest, until
    // its chat says something newer.
    ps["result"]["worktrees"][2]["agents"][0]["state"] = "done".into();
    ps["result"]["worktrees"][2]["agents"][0]["updatedAt"] = now().into();
    hear(&mut ui, Some(&list), &ps);
    assert_eq!(said(&ui, "bots-working"), ["FINISHED"; 3]);
    let rows = ui.agent_rows();
    let row = rows.iter().find(|r| r.name == "bots-working").unwrap();
    std::thread::sleep(Duration::from_millis(20));
    let answered = |ui: &mut Terminal, says: &str| {
        assert_eq!(ran.recv_timeout(soon).unwrap(), jump("bots-working"));
        let until = Instant::now() + soon;
        while !ui.notice.contains(says) && !ui.error.contains(says) {
            assert!(Instant::now() < until, "{} {}", ui.notice, ui.error);
            ui.take_results();
        }
    };
    // Not opened: not read either.
    ui.go_to_agent(row).unwrap();
    answered(&mut ui, "no window");
    hear(&mut ui, Some(&list), &ps);
    assert_eq!(said(&ui, "bots-working"), ["FINISHED"; 3]);
    refuses.store(false, Ordering::Relaxed);
    // From a pad's sequence as from Go to.
    let steps = vec![crate::actions::Step::Do(jump("bots-working"))];
    ui.went_to_bot(&crate::actions::Action::Sequence(steps), false);
    hear(&mut ui, Some(&list), &ps);
    assert_eq!(said(&ui, "bots-working"), ["FINISHED"; 3]);
    ui.go_to_agent(row).unwrap();
    answered(&mut ui, "opened");
    hear(&mut ui, Some(&list), &ps);
    assert_eq!(said(&ui, "bots-working"), ["IDLE"; 3]);
    std::thread::sleep(Duration::from_millis(20));
    ps["result"]["worktrees"][2]["agents"][0]["updatedAt"] = now().into();
    hear(&mut ui, Some(&list), &ps);
    assert_eq!(said(&ui, "bots-working"), ["FINISHED"; 3]);
    // Without a time from Orca it still stays read.
    ps["result"]["worktrees"][2]["agents"][0]["updatedAt"] = Value::Null;
    hear(&mut ui, Some(&list), &ps);
    std::thread::sleep(Duration::from_millis(20));
    ui.went_to_bot(&jump("bots-working"), true);
    for _ in 0..2 {
        std::thread::sleep(Duration::from_millis(20));
        hear(&mut ui, Some(&list), &ps);
        assert_eq!(said(&ui, "bots-working"), ["IDLE"; 3]);
    }

    // An effort line would be a message in the chat: not sent.
    ui.dialed(crate::motion::Dialed::Slash {
        control: Control::from_note(10, 36).unwrap(),
        agent: "bots-working".into(),
        line: "/effort high".into(),
        zone: 1,
        count: 3,
    });
    assert!(ui.notice.contains("is a bot"), "{}", ui.notice);
    assert!(ran.try_recv().is_err());
    std::fs::remove_dir_all(dir).unwrap();
}

/// A bot whose program runs our hooks has one row, not a second one for its folder.
#[test]
fn a_listed_bots_own_chat_is_no_row_of_its_folder() {
    let (dir, mut ui, path) = no_agents("bot-one-row");
    let mut config = mappings::load_config(&path).unwrap();
    let mut bug = mappings::Agent::new("one-row", "claude", "one-row").unwrap();
    bug.host = mappings::Host::OrcaBot;
    bug.session = Some("b-working".into());
    config.agents = vec![bug];
    // Its folder as recorded, and the one it has on this computer.
    let home = "/home/u/.orca/bots/bug-investigation";
    let here = std::env::home_dir().unwrap().join(".orca/bots/one-row");
    let here = here.to_str().unwrap();
    config.adopt_lights(vec![(home.into(), 1), (here.into(), 2)]);
    mappings::save_config(&path, &config).unwrap();
    let session = hook_session("bot-one-row-chat", "claude", home, "");
    let early = hook_session("bot-one-row-early", "claude", here, "");
    // Left by a tmux agent that had this name: not the bot's numbers.
    let numbers = crate::status::state_dir()
        .unwrap()
        .join("last-session-one-row");
    std::fs::write(&numbers, "bot-one-row-numbers").unwrap();
    claude_line(
        "bot-one-row-numbers",
        "bot-one-row",
        "Opus 4.6",
        "0.35",
        "15",
        "42",
    );
    let (list, ps) = recorded();
    let known = vibeconsole_core::bots::read(&list.to_string(), Some(&ps.to_string()));
    let mut rows = |known| {
        ui.agents.hear_bots(&config, || known);
        ui.agents.hear(&config, || None, &mut ui.lights);
        let lit = ui.lights.sessions.iter().map(|(folder, ..)| folder.clone());
        lit.collect::<Vec<_>>()
    };
    // Before Orca's first answer the bots' folder stands for them; then each one's own, which a
    // missed answer keeps.
    assert_eq!(rows(None), [home]);
    assert_eq!(rows(known), [here]);
    assert_eq!(rows(None), [here]);
    ui.agents.read(&config, &ui.lights);
    ui.agents.read_contexts();
    assert!(!ui.agents.contexts.contains_key("one-row"));
    for file in [session, early, numbers] {
        std::fs::remove_file(file).unwrap();
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// v9 ticket 107: `vibeconsole needs-me` says of every agent what 3 Agents shows, in every state.
#[test]
fn the_list_of_what_needs_you_agrees_with_the_agents_page_in_every_state() {
    use mappings::Host;
    let (dir, mut ui, path) = no_agents("needs-agree");
    let (list, mut ps) = recorded();
    let now = std::time::SystemTime::UNIX_EPOCH.elapsed().unwrap();
    let now = u64::try_from(now.as_millis()).unwrap();
    ps["result"]["worktrees"][3]["agents"][0]["updatedAt"] = now.into();
    ps["result"]["worktrees"][0]["agents"][0]["conversationName"] = "Login page".into();
    ps["result"]["worktrees"][0]["agents"][0]["orcaSessionId"] = "s-own".into();
    let mut odd = ps["result"]["worktrees"][0]["agents"][0].clone();
    odd["agentType"] = "codex".into();
    odd["paneKey"] = "tab:odd".into();
    odd["state"] = "dreaming".into();
    ps["result"]["worktrees"][0]["agents"]
        .as_array_mut()
        .unwrap()
        .push(odd);
    let agent = |name: &str, launch: &str, host, session: Option<&str>| {
        let mut agent = mappings::Agent::new(name, launch, name).unwrap();
        (agent.host, agent.session) = (host, session.map(Into::into));
        agent
    };
    let mut elsewhere = agent("agree-elsewhere", "claude", Host::Orca, None);
    elsewhere.project = Some("other".into());
    let mut config = mappings::load_config(&path).unwrap();
    config.projects = vec![vibeconsole_core::projects::Project::new(
        "other",
        dir.to_str().unwrap(),
    )];
    config.agents = vec![
        agent("agree-own", "claude", Host::Orca, None),
        agent("agree-odd", "codex", Host::Orca, None),
        agent("agree-ended", "claude", Host::Orca, Some("gone-session")),
        elsewhere,
        agent("agree-idle", "claude", Host::OrcaBot, Some("b-idle")),
        agent("agree-working", "claude", Host::OrcaBot, Some("b-working")),
        agent(
            "agree-finished",
            "claude",
            Host::OrcaBot,
            Some("b-finished"),
        ),
        agent("agree-paused", "claude", Host::OrcaBot, Some("b-paused")),
        agent("agree-gone", "claude", Host::OrcaBot, Some("b-deleted")),
        agent("agree-input", "claude", Host::Tmux, None),
        agent("agree-decision", "claude", Host::Tmux, None),
        agent("agree-off", "claude", Host::Tmux, None),
    ];
    mappings::save_config(&path, &config).unwrap();
    ui.status_at = Instant::now() + Duration::from_secs(3600);
    // The younger question first in the list of agents: the older one still comes first.
    crate::status::write("agree-input", AgentState::NeedsInput).unwrap();
    crate::status::write("agree-decision", AgentState::NeedsDecision).unwrap();
    super::agent_state::aged("agent-agree-decision", 5);

    // 3 Agents, with Orca's replies and a tmux that can't be asked.
    ui.refresh_agent_states();
    let live = crate::status::orca_live_sessions(&ps.to_string());
    let known = vibeconsole_core::bots::read(&list.to_string(), Some(&ps.to_string()));
    ui.agents.hear_bots(&config, || known);
    let hosted = ui.agents.hear(&config, || live, &mut ui.lights);
    ui.agents.read(&config, &ui.lights);
    ui.agents.settle(&hosted, &ui.lights, |_| None);

    let orca = |args: &[&str]| match args[0] {
        "bot" => Some(list.to_string()),
        _ => Some(ps.to_string()),
    };
    let look =
        |orca| vibeconsole_core::needs::Seen::look(config.clone(), orca, &mut |_| Err("no".into()));
    let seen = look(&orca);
    let text = seen.needs();
    let mut states = Vec::new();
    for row in ui.agent_rows() {
        let line = format!("- {} · ", row.name);
        let line = text.lines().find(|l| l.starts_with(&line));
        let line = line.unwrap_or_else(|| panic!("{}: {text}", row.name));
        let page = &said(&ui, &row.name)[1];
        assert!(line.contains(&format!(" · {page}")), "{page}: {line}");
        states.push(row.state);
    }
    for state in AgentState::ALL {
        assert!(states.contains(&state), "no agent is {state}: {text}");
    }
    let place = |part: &str| text.find(part).unwrap_or_else(|| panic!("{part}: {text}"));
    assert!(
        [
            "Waits on you:\n- agree-decision · tmux claude · ",
            "- agree-input",
            "Finished:\n- agree-finished",
            "Paused:\n- agree-paused",
            "Unknown:\n- agree-odd",
            "Working:\n",
            "At rest or not there:\n",
        ]
        .map(place)
        .is_sorted(),
        "{text}"
    );
    assert!(place("DECISION · 5 min ago") < place("NEEDS INPUT"));
    assert!(
        text.contains("WORKING") && text.contains("\"Login page\""),
        "{text}"
    );

    // v9 ticket 188: the page lists the same, from what the session was told.
    ui.at_menu = true;
    ui.read_view(None);
    ui.refresh.orca_told = OrcaTold {
        ps: std::sync::Arc::new(ps.clone()),
        live: vibeconsole_core::status::orca_live_sessions(&ps.to_string()),
        bots: vibeconsole_core::bots::read(&list.to_string(), Some(&ps.to_string())),
        missing: false,
    };
    let before = ui.agents.states.clone();
    // Each line as the command prints it, without its marks and its remark on quoted titles.
    let lines = |text: &str| {
        let lines = text.lines().filter(|l| !l.starts_with("The quoted titles"));
        let plain = |l: &str| l.trim_start_matches("- ").trim_end_matches(':').to_owned();
        lines.map(plain).collect::<Vec<_>>()
    };
    let page = |ui: &mut Terminal| {
        ui.what_needs_me();
        ui.follow_needs();
        let panes = ui.pages.rows(2, &ui.page_run(2));
        assert_eq!(panes.len(), 1);
        let rows = panes.into_iter().flat_map(|(_, rows)| rows);
        rows.flat_map(|row| row.lines).collect::<Vec<_>>()
    };
    assert_eq!(page(&mut ui), lines(&text));
    assert_eq!(ui.agents.states, before, "looking changes no state");
    assert!(before.iter().any(|(.., s)| *s == AgentState::Finished));

    // A title that would draw on the screen is cleaned; one without an answer is named.
    let mut told = ps.clone();
    told["result"]["worktrees"][0]["agents"][0]["conversationName"] =
        "Lo\u{1b}[31m\u{200B}gin\npage".into();
    ui.refresh.orca_told.ps = told.into();
    let shown = page(&mut ui).join("\n");
    assert!(shown.contains("\"Lo[31mgin page\""), "{shown}");
    ui.refresh.orca_told = OrcaTold::default();
    let shown = page(&mut ui).join("\n");
    assert!(shown.contains("No usable answer from Orca yet"), "{shown}");

    // Without Orca its agents are unknown, and it is said.
    let text = look(&|_| None).needs();
    assert!(
        text.contains("- agree-working · Orca bot claude · — · STATUS UNKNOWN"),
        "{text}"
    );
    assert!(text.contains("No usable answer from Orca yet"), "{text}");
    std::fs::remove_dir_all(dir).unwrap();
}

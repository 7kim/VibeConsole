//! v9 ticket 103: Orca's bots as agents.

use super::agent_state::said;
use super::*;
use serde_json::Value;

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

    // No prompt can be sent to a bot, so none is offered as a target.
    let config = mappings::load_config(&path).unwrap();
    let bug_target = crate::actions::Target::Agent("bug".into());
    assert!(!prompt_targets(&path, &config, None).contains(&bug_target));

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
    let (dir, mut ui, path) = no_agents("bot-rows");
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

    // What it can't do yet is named, and nothing is sent.
    let rows = ui.agent_rows();
    let row = rows.iter().find(|r| r.name == "bots-working").unwrap();
    let why = ui.go_to_agent(row).unwrap_err().to_string();
    assert!(why.contains("can't do this with a bot yet"), "{why}");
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

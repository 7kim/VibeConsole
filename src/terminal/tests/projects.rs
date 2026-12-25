//! v9 ticket 17: projects: where a draft runs, the actions for "the current project", Start my
//! project, and what makes a project current.

use super::*;
use crate::actions::{Action, HANDOFF_TEXT, ProjectDo, Target};
use crate::projects::{Project, current, set_current};
use AgentState::{Finished, NeedsDecision, NeedsInput, Thinking};

fn now(path: &Path) -> Option<String> {
    let config = mappings::load_config(path).unwrap();
    current(path, &config).map(|p| p.name.clone())
}
/// A session with projects `site` (agents one and two) and `api` (agent three).
fn session(
    name: &str,
    action: Action,
) -> (
    PathBuf,
    Terminal,
    std::sync::mpsc::Receiver<Action>,
    Control,
) {
    let (dir, mut ui, ran, pads) = configure_session(name);
    let mut config = mappings::load_config(&ui.path).unwrap();
    for project in ["site", "api"] {
        std::fs::create_dir_all(dir.join(project)).unwrap();
        let folder = dir.join(project).display().to_string();
        config.projects.push(Project::new(project, &folder));
    }
    config.agents = [("one", "site"), ("two", "site"), ("three", "api")]
        .map(|(name, project)| {
            let mut agent = mappings::Agent::new(name, "claude", name).unwrap();
            agent.project = Some(project.into());
            agent
        })
        .to_vec();
    config.program_projects[1][2] = Some("site".into());
    config.program_projects[0][4] = Some("site".into());
    config.mappings[0] = Mapping::new_action(pads[0], mappings::Input::Pad, action).unwrap();
    mappings::save_config(&ui.path, &config).unwrap();
    ui.run_mappings = ui.context_mappings(&config.mappings);
    ui.agents.states = [("one", Thinking), ("two", Finished), ("three", Finished)]
        .map(|(name, state)| (name.into(), name.into(), state))
        .to_vec();
    ui.agents.places = vec![(mappings::Host::Tmux, None); 3];
    ui.status_at = Instant::now() + Duration::from_secs(3600);
    (dir, ui, ran, pads[0])
}
fn sent(ran: &std::sync::mpsc::Receiver<Action>) -> Option<Action> {
    ran.recv_timeout(Duration::from_millis(500)).ok()
}

/// Approved addition 4: what an Ask did is what `testdata/ask/results.json` says, so
/// `scripts/check-ask-answers.py` scores real results. `ASK_UPDATE=1` records them again.
pub(super) fn recorded(case: &str, result: serde_json::Value) {
    static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _held = ONE_AT_A_TIME.lock().unwrap();
    let file = concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/ask/results.json");
    let mut all: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
    if std::env::var_os("ASK_UPDATE").is_some() {
        all[case] = result.clone();
        let text = serde_json::to_string_pretty(&all).unwrap() + "\n";
        std::fs::write(file, text).unwrap();
    }
    assert_eq!(all[case], result, "{case}: ASK_UPDATE=1 records it again");
}

#[test]
fn a_draft_runs_in_the_chosen_folder_and_remembers_its_project() {
    use Key::*;
    let dir = std::env::temp_dir().join(format!("vibeconsole-draft-in-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("mappings.tsv");
    let mut config = mappings::Config::default();
    for project in ["site", "api"] {
        std::fs::create_dir_all(dir.join(project)).unwrap();
        let folder = dir.join(project).display().to_string();
        config.projects.push(Project::new(project, &folder));
    }
    config.agents[1].project = Some("api".into());
    mappings::save_config(&path, &config).unwrap();
    let draft = |name: &str, place: &[Key]| {
        let mut keys = typed(name);
        keys.extend([Enter, Down, Enter]); // Draft with AI
        keys.extend(place.iter().cloned());
        keys.extend(typed("cart total"));
        keys.extend([CtrlS, CtrlS]);
        let mut ui = Script {
            keys: keys.into(),
            claude: "avoid: cart -> basket\nFix the basket total.".into(),
            ..Default::default()
        };
        let prompts = crate::actions::prompts_dir_for(&path).unwrap();
        let files = prompt_files(&prompts).unwrap_or_default();
        prompt_choice(&mut ui, &path, files.len()).unwrap();
        assert!(ui.keys.is_empty(), "{}", ui.screens.join("\n---\n"));
        let text = std::fs::read_to_string(prompts.join(name)).unwrap();
        (ui.agent_argv[0].clone(), ui.screens.join("\n---\n"), text)
    };
    let (argv, screens, text) = draft("total", &[Down, Down, Enter]);
    assert!(
        screens.contains("Where will this prompt be used?"),
        "{screens}"
    );
    let folder = dir.join("api").display().to_string();
    assert_eq!(argv[..4], ["env", "-C", &folder, "claude"]);
    for file in ["README.md", "CLAUDE.md or AGENTS.md", "GLOSSARY.md"] {
        assert!(argv.last().unwrap().contains(file), "{argv:?}");
    }
    // The word the project avoids is said, and isn't part of the prompt.
    assert!(
        screens.contains("the project avoids: cart -> basket"),
        "{screens}"
    );
    assert_eq!(text, "Fix the basket total.");
    let saved = mappings::load_config(&path).unwrap();
    assert_eq!(saved.prompt_projects["total"], "api");
    assert_eq!(now(&path).as_deref(), Some("api"));
    // Its project's agent comes first where the prompt can go, then the project itself.
    let targets = prompt_targets(&path, &saved, Some("api"));
    assert_eq!(targets[0], Target::Agent("codex".into()));
    assert_eq!(targets[2], Target::Project);
    let request = argv.iter().map(|part| part.replace(&folder, "{FOLDER}"));
    recorded(
        "draft-for-api",
        serde_json::json!({
            "argv": request.collect::<Vec<_>>(),
            "prompt_project": saved.prompt_projects["total"],
            "first_agent": targets[0].description(),
        }),
    );
    // The last choice is where the question opens; no project is remembered too.
    let (argv, _, _) = draft("again", &[Enter]);
    assert_eq!(argv[2], folder);
    let (argv, _, _) = draft("plain", &[Up, Up, Enter]);
    assert_eq!(argv[0], "claude");
    assert_eq!(now(&path), None);
    // A program switched while the idea is typed changes what is current, not the draft.
    set_current(&path, Some("api")).unwrap();
    let mut ui = Script {
        keys: [Enter].into(),
        ..Default::default()
    };
    assert!(ask_where(&mut ui, &path).unwrap());
    set_current(&path, Some("site")).unwrap();
    let config = mappings::load_config(&path).unwrap();
    let argv = in_project(ui.asking().as_deref(), &config, AskKind::Prompt, "x").unwrap();
    assert_eq!(argv[2], folder);
    // An agent that isn't known to read files is never sent into a project.
    let mut config = mappings::load_config(&path).unwrap();
    config.look.default_agent = mappings::AgentKind::CopilotCli;
    mappings::save_config(&path, &config).unwrap();
    set_current(&path, Some("api")).unwrap();
    let (argv, screens, _) = draft("copilot", &[Enter]);
    assert!(
        screens.contains("Projects are unavailable with"),
        "{screens}"
    );
    assert_eq!(argv[0], "copilot");
    let saved = mappings::load_config(&path).unwrap();
    assert!(!saved.prompt_projects.contains_key("copilot"));
    // Deleting a prompt forgets its project.
    let prompts = crate::actions::prompts_dir_for(&path).unwrap();
    let mut ui = Script {
        keys: [Down, Enter].into(),
        ..Default::default()
    };
    assert!(delete_prompt(&mut ui, &path, &prompts, "total").unwrap());
    let saved = mappings::load_config(&path).unwrap();
    assert!(!saved.prompt_projects.contains_key("total"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_prompt_to_the_project_goes_to_its_idle_agent_and_never_to_a_busy_one() {
    let prompt = Action::PromptOwn {
        file: "go".into(),
        target: Target::Project,
        enter: true,
        text: "Go on.".into(),
    };
    let (dir, mut ui, ran, pad) = session("to-project", prompt.clone());
    ui.act(pad, true).unwrap();
    assert_eq!(sent(&ran), None);
    assert!(
        ui.notice.contains("there is no current project"),
        "{}",
        ui.notice
    );
    set_current(&ui.path, Some("site")).unwrap();
    ui.act(pad, true).unwrap();
    assert_eq!(sent(&ran), Some(prompt.clone().on_project("two")));
    // A second quick press: "two" can't have said yet that it works, and isn't sent another.
    ui.agents.states[1].2 = Finished;
    ui.act(pad, true).unwrap();
    assert_eq!(sent(&ran), None);
    assert!(
        ui.notice.contains("two: just got a prompt"),
        "{}",
        ui.notice
    );
    // A choice knob and Find go the same way.
    ui.project_sent.clear();
    let zone = Control::from_note(10, 40).unwrap();
    ui.dialed(crate::motion::Dialed::Send(prompt.clone(), 0, 2, zone));
    assert_eq!(sent(&ran), Some(prompt.clone().on_project("two")));
    ui.dialed(crate::motion::Dialed::Send(prompt.clone(), 0, 2, zone));
    assert_eq!(sent(&ran), None);
    ui.project_sent.clear();
    // Every agent busy: nothing is sent, and which one gets it is asked at the command list.
    ui.agents.states[1].2 = Thinking;
    ui.act(pad, true).unwrap();
    assert_eq!(sent(&ran), None);
    assert!(
        ui.notice.contains("no agent of project site is idle"),
        "{}",
        ui.notice
    );
    ui.ask_project_agent().unwrap(); // not at the command list when pressed: nothing to ask
    (ui.at_menu, ui.terminal_run) = (true, true);
    ui.act(pad, true).unwrap();
    ui.script = Some(Play {
        steps: [Key::Down, Key::Enter].map(Step::Key).into(),
        ..Play::default()
    });
    ui.ask_project_agent().unwrap();
    let play = ui.script.take().unwrap();
    let screens = play.screens.join("\n---\n");
    assert!(screens.contains("one: "), "{}: {screens}", ui.notice);
    assert_eq!(sent(&ran), Some(prompt.on_project("one")));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_handoff_and_needs_me_stay_in_their_project() {
    let handoff = Action::Project(ProjectDo::Handoff("site".into()));
    let (dir, mut ui, ran, pad) = session("handoff", handoff);
    ui.act(pad, true).unwrap(); // names its project: needs no current one
    match sent(&ran) {
        Some(Action::PromptOwn { target, text, .. }) => {
            assert_eq!(target, Target::Agent("two".into()));
            assert_eq!(text, HANDOFF_TEXT);
        }
        other => panic!("{other:?}"),
    }
    let mut config = mappings::load_config(&ui.path).unwrap();
    config.mappings[0].action = Action::Project(ProjectDo::NeedsMe);
    mappings::save_config(&ui.path, &config).unwrap();
    ui.run_mappings = ui.context_mappings(&config.mappings);
    set_current(&ui.path, Some("site")).unwrap();
    ui.agents.states[2].2 = NeedsDecision;
    ui.act(pad, true).unwrap();
    assert_eq!(ui.notice, "No agent of project site is waiting");
    ui.agents.states[0].2 = NeedsInput;
    ui.script = Some(Play {
        tmux_windows: "@1\tone\n",
        tmux_panes: "%7\n",
        tmux_clients: "/dev/pts/3\n",
        ..Play::default()
    });
    ui.act(pad, true).unwrap();
    assert_eq!(ui.answer.as_ref().unwrap().agent, "one", "{}", ui.notice);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn starting_a_project_makes_it_current_and_a_program_does_too() {
    let start = Action::Project(ProjectDo::Start("site".into()));
    let (dir, mut ui, ran, pad) = session("start", start.clone());
    ui.act(pad, true).unwrap();
    assert_eq!(sent(&ran), Some(start));
    let until = Instant::now() + Duration::from_secs(2);
    while !ui.notice.contains("Akai") && Instant::now() < until {
        ui.take_results();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(ui.notice, "done; Xbox Prog 3; Akai: choose Prog 5");
    assert_eq!(
        (ui.xbox_program, now(&ui.path).as_deref()),
        (3, Some("site"))
    );
    // Each press counts for the project that is current.
    let m = ui.run_mappings[0].clone();
    ui.count_press(pad, Some(&m));
    assert_eq!(
        ui.usage_pending.of("project").collect::<Vec<_>>(),
        [("site", 1)]
    );
    // The status line of every page names it and the other controller's program.
    for tab in 0..10 {
        ui.tab = tab;
        let line = ui.screen("").header;
        assert!(line.contains(" | Project site"), "{line}");
    }
    stand_in(&mut ui);
    ui.last_xbox = false;
    let line = ui.screen("").header;
    assert!(line.contains(" | Xbox Prog 3 | Project site"), "{line}");
    ui.last_xbox = true;
    let line = ui.screen("").header;
    assert!(!line.contains("| Xbox Prog 3"), "{line}");
    // The last change wins; a program of no project changes nothing.
    set_current(&ui.path, Some("api")).unwrap();
    ui.set_xbox_program(1).unwrap();
    assert_eq!(now(&ui.path).as_deref(), Some("api"));
    ui.set_xbox_program(3).unwrap();
    assert_eq!(now(&ui.path).as_deref(), Some("site"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_project_is_kept_while_something_uses_it() {
    use Key::*;
    let start = Action::Project(ProjectDo::Start("site".into()));
    let (dir, ui, _ran, _) = session("kept", start);
    let path = ui.path.clone();
    let menu = |keys: Vec<Key>| {
        let mut ui = Script {
            keys: keys.into(),
            ..Default::default()
        };
        projects_menu(&mut ui, &path).unwrap();
        ui
    };
    // Delete is the ninth row: refused, naming what uses it.
    let mut keys = vec![Enter];
    keys.extend([Down; 8]);
    keys.extend([Enter, Enter, Escape, Escape]);
    let screens = menu(keys).screens.join("\n---\n");
    assert!(
        screens.contains("project site is used by agent one"),
        "{screens}"
    );
    // Rename: the pad and the agents follow.
    let mut keys = vec![Enter, Down, Enter];
    keys.extend(typed("-2"));
    keys.extend([Enter, Escape, Escape]);
    menu(keys);
    let config = mappings::load_config(&path).unwrap();
    assert_eq!(config.agents[0].project.as_deref(), Some("site-2"));
    assert_eq!(config.mappings[0].action.projects(), ["site-2"]);
    // A new folder is checked like an agent's, and its Orca agent's old session is forgotten.
    let mut config = mappings::load_config(&path).unwrap();
    config.agents[0].host = mappings::Host::Orca;
    config.agents[0].session = Some("s-1".into());
    config.projects[0].folder = dir.display().to_string();
    mappings::save_config(&path, &config).unwrap();
    let mut keys = vec![Enter, Down, Down, Enter];
    keys.extend(typed("/site"));
    keys.extend([Enter, Escape, Escape]);
    menu(keys);
    let config = mappings::load_config(&path).unwrap();
    assert!(config.projects[0].folder.ends_with("/site"));
    assert_eq!(config.agents[0].session, None);
    // Orca hears of the folder only after a yes.
    let mut keys = vec![Enter];
    keys.extend([Down; 7]);
    keys.push(Enter);
    let no = menu([&keys[..], &[Enter, Escape, Escape]].concat());
    assert!(no.ran.is_empty(), "{:?}", no.ran);
    let yes = menu([&keys[..], &[Down, Enter, Escape, Escape, Escape]].concat());
    let folder = dir.join("site").display().to_string();
    assert!(
        yes.ran[0].ends_with(&format!(
            "orca repo add --path {folder} --kind folder --json"
        )),
        "{:?}",
        yes.ran
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// v9 ticket 155: projects `site` (current) and `api`, a pad and a preset that start `site`, a
/// prompt of it, and a preset that can't be read.
fn rename_folder(name: &str) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("vibeconsole-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("presets")).unwrap();
    let path = dir.join("mappings.tsv");
    let mut config = mappings::Config {
        projects: vec![
            Project::new("site", "/work/site"),
            Project::new("api", "/work/api"),
        ],
        ..mappings::Config::default()
    };
    let start = Action::Project(ProjectDo::Start("site".into()));
    let pad = Control::from_note(10, 36).unwrap();
    config.mappings = vec![Mapping::new_action(pad, mappings::Input::Pad, start).unwrap()];
    (config.prompt_projects).insert("review".into(), "site".into());
    config.agents[0].project = Some("site".into());
    mappings::save_config(&path, &config).unwrap();
    mappings::save_config(&dir.join("presets/Live.preset"), &config).unwrap();
    std::fs::write(dir.join("presets/Broken.preset"), "{").unwrap();
    set_current(&path, Some("site")).unwrap();
    (dir, path)
}
/// 3 Agents › Projects › the first one › Rename, with `more` typed after its name.
fn rename_first(path: &Path, more: &str) -> String {
    use Key::*;
    let mut keys = vec![Enter, Down, Enter];
    keys.extend(typed(more));
    keys.extend([Enter, Enter, Escape, Escape]); // Back from the preset that can't be read
    let mut ui = Script {
        keys: keys.into(),
        ..Default::default()
    };
    projects_menu(&mut ui, path).unwrap();
    assert!(ui.keys.is_empty(), "keys left: {:?}", ui.keys);
    ui.screens.join("\n")
}
/// The screens of one Undo, with Back from the preset that can't be read.
fn undo(path: &Path) -> String {
    let mut ui = Script {
        keys: [Key::Enter].into(),
        ..Default::default()
    };
    undo_last(&mut ui, path).unwrap().unwrap();
    assert!(ui.keys.is_empty(), "keys left: {:?}", ui.keys);
    ui.screens.join("\n")
}
/// Undo is refused for `why`, and no file changes.
fn undo_refused(dir: &Path, path: &Path, why: &str) {
    let before = Folder::of(dir);
    let error = undo_last(&mut Script::default(), path).unwrap_err();
    assert!(error.to_string().contains(why), "{error}");
    assert_unchanged(&Folder::of(dir), &before, why);
}

#[test]
fn undo_takes_back_a_whole_project_rename_and_makes_it_again() {
    let (dir, path) = rename_folder("project-undo");
    let files = || Folder::of(&dir).without("history");
    let before = files();
    rename_first(&path, "2");
    let after = files();
    assert_eq!(now(&path).as_deref(), Some("site2"));
    let preset = || std::fs::read_to_string(dir.join("presets/Live.preset")).unwrap();
    assert!(preset().contains("project:site2"));
    let said = undo(&path);
    assert!(said.contains("stay as they are: Broken"), "{said}");
    assert_unchanged(&files(), &before, "Undo");
    undo(&path);
    assert_unchanged(&files(), &after, "Undo again");
    std::fs::remove_dir_all(dir).unwrap();
}

/// Back past two renames, the second one giving another project the first one's old name, and a
/// prompt's rename between them; then forward again.
#[test]
fn history_takes_back_every_project_rename_on_its_way() {
    use Key::*;
    let (dir, path) = rename_folder("project-history");
    std::fs::create_dir_all(dir.join("prompts")).unwrap();
    std::fs::write(dir.join("prompts/review"), "Review.").unwrap();
    let files = || Folder::of(&dir).without("history");
    let before = files();
    rename_first(&path, "2");
    vibeconsole_core::config::rename_prompt(&path, "review", "check").unwrap();
    let mut config = mappings::load_config(&path).unwrap();
    config.rename_project("api", "site");
    vibeconsole_core::config::save_project_rename(&path, &config, "api", "site").unwrap();
    let after = files();
    let mut ui = Script {
        keys: [Down, Down, Enter, Enter].into(),
        ..Default::default()
    };
    history_menu(&mut ui, &path).unwrap().unwrap();
    let list = ui.screens.join("\n");
    assert!(list.contains("project site renamed to site2"), "{list}");
    assert!(list.contains("prompt review renamed to check"), "{list}");
    assert_unchanged(&files(), &before, "before the first rename");
    undo(&path);
    assert_unchanged(&files(), &after, "one Undo goes forward again");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A jump past a project's making, its rename and another project of that name going goes forward
/// again; presets follow by what their controls use, and one that uses both names is left.
#[test]
fn a_history_jump_past_projects_that_came_and_went_goes_forward_again() {
    let (dir, path) = rename_folder("project-jump");
    std::fs::remove_file(dir.join("presets/Broken.preset")).unwrap();
    let change = |change: &dyn Fn(&mut mappings::Config)| {
        let mut config = mappings::load_config(&path).unwrap();
        change(&mut config);
        mappings::save_config(&path, &config).unwrap();
    };
    let rename = |from: &str, to: &str| {
        let mut config = mappings::load_config(&path).unwrap();
        config.rename_project(from, to);
        vibeconsole_core::config::save_project_rename(&path, &config, from, to).unwrap();
    };
    let files = || Folder::of(&dir).without("history");
    let starts = |name: &str| {
        let preset = dir.join("presets").join(name);
        let config = mappings::load_config(&preset).unwrap();
        let of = |m: &Mapping| m.action.projects()[0].to_owned();
        config.mappings.iter().map(of).collect::<Vec<_>>()
    };
    let before = files();
    change(&|c| c.projects.push(Project::new("new", "/work/new")));
    rename("new", "made");
    change(&|c| c.remove_project("api"));
    rename("site", "api"); // a name another project had
    change(&|c| c.projects.push(Project::new("site", "/work/later")));
    let config = mappings::load_config(&path).unwrap();
    mappings::save_config(&dir.join("presets/One.preset"), &config).unwrap();
    let mut both = config.clone();
    let start = Action::Project(ProjectDo::Start("site".into()));
    let pad = Control::from_note(10, 37).unwrap();
    both.mappings
        .push(Mapping::new_action(pad, mappings::Input::Pad, start).unwrap());
    mappings::save_config(&dir.join("presets/Two.preset"), &both).unwrap();
    let after = files();
    let mut ui = Script {
        keys: [
            Key::Down,
            Key::Down,
            Key::Down,
            Key::Down,
            Key::Enter,
            Key::Enter,
        ]
        .into(),
        ..Default::default()
    };
    history_menu(&mut ui, &path).unwrap().unwrap();
    let said = ui.screens.join("\n");
    assert!(
        said.contains("stay as they are: Two (it uses another site)"),
        "{said}"
    );
    assert_eq!(starts("One.preset"), ["site"]);
    assert_eq!(starts("Two.preset"), ["api", "site"]);
    assert_eq!(starts("Live.preset"), ["site"]);
    // Changed presets are compared by their controls: a rename drops the entry a project of the
    // new name left in them, which loading a preset doesn't read.
    let ours =
        |folder: Folder| (folder.without("presets/One.preset")).without("presets/Live.preset");
    let mut was = ours(before);
    was.0.extend(
        files()
            .0
            .into_iter()
            .filter(|(f, _)| f.ends_with("Two.preset")),
    );
    assert_unchanged(&ours(files()), &was, "before all of it");
    let said = undo(&path);
    assert!(said.contains("Two (it uses another api)"), "{said}");
    assert_unchanged(&ours(files()), &ours(after), "forward again");
    assert_eq!(starts("One.preset"), ["api"]);
    assert_eq!(starts("Live.preset"), ["api"]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// A write that fails, or an old name in use by now, changes nothing; a step from before the
/// ticket (no names in it) puts back the config alone, as it did.
#[test]
fn a_project_rename_undo_that_cant_be_done_changes_nothing() {
    let (dir, path) = rename_folder("project-undo-refused");
    let blocked = |file: &str, on: bool| {
        let staging = dir.join(format!("{file}.tmp"));
        match on {
            true => std::fs::create_dir_all(staging.join("in-the-way")).unwrap(),
            false => std::fs::remove_dir_all(staging).unwrap(),
        }
    };
    let parts = ["agents.json", "presets/Live.preset", "current-project"];
    for file in parts {
        blocked(file, true);
        let before = Folder::of(&dir);
        let said = rename_first(&path, "2");
        assert!(
            said.contains("Not saved: file I/O: cannot save "),
            "{file}: {said}"
        );
        assert_unchanged(&Folder::of(&dir), &before, file);
        blocked(file, false);
    }
    rename_first(&path, "2");
    for file in parts {
        blocked(file, true);
        undo_refused(&dir, &path, "saved config unchanged");
        blocked(file, false);
    }
    let (step, _) = mappings::history(&path).remove(0);
    let text = std::fs::read_to_string(&step).unwrap();
    let saved: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(saved["version"], 3, "an older VibeConsole refuses it");
    // The old name in use, without a step for it: another program wrote the file.
    let mut config = mappings::load_config(&path).unwrap();
    config.projects.push(Project::new("site", "/work/other"));
    mappings::save_config(&path, &config).unwrap();
    std::fs::remove_file(mappings::history(&path).remove(0).0).unwrap();
    undo_refused(&dir, &path, "a project is called site already");
    config.projects.pop();
    mappings::save_config(&path, &config).unwrap();
    std::fs::remove_file(mappings::history(&path).remove(0).0).unwrap();
    let mut bad = saved.clone();
    bad["renamed_projects"][0][0] = "../site".into();
    std::fs::write(&step, bad.to_string()).unwrap();
    undo_refused(&dir, &path, "isn't a project name");
    let mut old = saved.clone();
    old["version"] = 2.into();
    std::fs::write(&step, old.to_string()).unwrap();
    undo_refused(&dir, &path, "field `renamed_projects`: unknown field");
    old["version"] = 1.into();
    for field in ["renamed_projects", "projects"] {
        old.as_object_mut().unwrap().remove(field);
    }
    std::fs::write(&step, old.to_string()).unwrap();
    undo_last(&mut Script::default(), &path).unwrap().unwrap();
    let config = mappings::load_config(&path).unwrap();
    assert!(config.project("site").is_some() && config.project("site2").is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

/// Prompts › Done › plan › Restore, then `more`.
fn restore_plan(path: &Path, more: &[Key]) -> String {
    use Key::*;
    let keys = [&[Enter, Down, Down, Enter], more, &[Escape]].concat();
    let mut ui = Script {
        keys: keys.into(),
        ..Default::default()
    };
    prompt_choice(&mut ui, path, 2).unwrap(); // no saved prompt: New, sequences, Done
    assert!(ui.keys.is_empty(), "keys left: {:?}", ui.keys);
    ui.screens.join("\n")
}

#[test]
fn a_prompt_restored_from_done_is_in_its_project_again() {
    use Key::*;
    let (dir, path) = rename_folder("restore-project");
    let prompts = dir.join("prompts");
    let start = mappings::load_config(&path).unwrap();
    let in_done = |note: Option<&str>| {
        let _ = std::fs::remove_dir_all(&prompts);
        std::fs::create_dir_all(prompts.join("done/notes")).unwrap();
        for file in ["done/plan", "done/then"] {
            std::fs::write(prompts.join(file), "Plan it.").unwrap();
        }
        if let Some(note) = note {
            std::fs::write(prompts.join("done/notes/plan"), note).unwrap();
        }
        mappings::save_config(&path, &start).unwrap();
    };
    let restored = || {
        assert_eq!(
            std::fs::read_to_string(prompts.join("plan")).unwrap(),
            "Plan it."
        );
        assert!(!prompts.join("done/plan").exists());
        let config = mappings::load_config(&path).unwrap();
        config.prompt_projects.get("plan").cloned()
    };
    let sent = "Sent to: claude\nSent at: now\nSession: s1\n\nResult (yours to write):\n";
    let of = |project: &str| format!("Prompt: plan\nProject: {project}\n{sent}Project: site\n");
    in_done(Some(&of("api")));
    restore_plan(&path, &[]);
    assert_eq!(restored().as_deref(), Some("api"));
    // Renamed or deleted since: said, never guessed.
    in_done(Some(&of("old")));
    let said = restore_plan(&path, &[Enter]);
    assert!(
        said.contains("project old isn't in the Projects list"),
        "{said}"
    );
    assert_eq!(restored(), None);
    // Only the line VibeConsole wrote counts.
    let own = format!("Prompt: plan\n{sent}\nProject: site\n");
    for note in [Some(own.as_str()), Some("Done.\nProject: site\n"), None] {
        in_done(note);
        restore_plan(&path, &[]);
        assert_eq!(restored(), None, "{note:?}");
    }
    // Together or not at all.
    in_done(Some(&of("api")));
    let refused = |why: &str| {
        let before = config_folder(&path);
        let said = restore_plan(&path, &[Enter]);
        assert!(said.contains(why), "{said}");
        assert_unchanged(&config_folder(&path), &before, why);
    };
    block_config_saves(&path);
    refused("Not saved: file I/O: cannot save ");
    unblock_config_saves(&path);
    std::fs::remove_file(prompts.join("done/notes/plan")).unwrap();
    std::fs::create_dir(prompts.join("done/notes/plan")).unwrap();
    refused("the note of plan can't be read");
    std::fs::remove_dir_all(dir).unwrap();
}

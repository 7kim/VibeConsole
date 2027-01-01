//! Bug hunt of 30 Dec, F3: pads fire while a menu is open, so a single-use prompt may be sent
//! and used up before the menu saves. That save keeps the prompt used up.

use super::*;
use crate::actions::{Action, Target};
use Key::*;

fn pad(note: u8) -> Control {
    Control::from_note(10, note).unwrap()
}
/// Agent claude, and pad 37 sending it the single-use prompt `once`.
fn config() -> mappings::Config {
    let once = Action::Prompt {
        file: "once".into(),
        target: Target::Agent("claude".into()),
        enter: true,
    };
    mappings::Config {
        agents: vec![mappings::Agent::new("claude", "claude", "claude").unwrap()],
        mappings: vec![Mapping::new_action(pad(37), mappings::Input::Pad, once).unwrap()],
        single_use: vec!["once".into()],
        ..Default::default()
    }
}
fn folder(name: &str, config: &mappings::Config) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("vibeconsole-open-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("prompts")).unwrap();
    std::fs::create_dir_all(dir.join("run")).unwrap();
    std::fs::write(dir.join("prompts/once"), "Once.\n").unwrap();
    let path = dir.join("mappings.tsv");
    mappings::save_config(&path, config).unwrap();
    (dir, path)
}
fn sends_once(config: &mappings::Config) -> bool {
    let once = |m: &Mapping| matches!(&m.action, Action::Prompt { file, .. } if file == "once");
    config.mappings.iter().any(once)
}
/// Opens `menu`, types `before`, presses the pad (its send worker faked), types `after`. The
/// prompt is still used up at the end; what the menu saved is returned.
fn pressed_in(
    name: &str,
    config: &mappings::Config,
    before: &[Key],
    after: &[Key],
    menu: impl FnOnce(&mut Terminal, &Path) -> Result<()>,
) -> mappings::Config {
    let (dir, path) = folder(name, config);
    let mut ui = Terminal::open_mode(&path, true).unwrap();
    ui.lookup_home = Some(dir.clone());
    ui.actions = crate::actions::Dispatcher::with(|_, _, _| Ok("Prompt once sent".into()));
    ui.modes.verify_context(true);
    ui.modes.want_run();
    ui.modes.fire();
    ui.run_mappings = ui.context_mappings(&config.mappings);
    ui.output = Some(crate::keyboard::Output::recording(&[]).unwrap());
    ui.reload_keyboard().unwrap();
    let release = Event::Release(pad(37), crate::ReleaseType::NoteOff);
    let mut steps = before.iter().copied().map(Step::Key).collect::<Vec<_>>();
    steps.push(Step::Events(vec![Event::Press(pad(37)), release]));
    steps.push(Step::With(Box::new(|ui| {
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            ui.tick()?;
            let now = mappings::load_config(&ui.path)?;
            if now.single_use.is_empty() {
                assert!(!sends_once(&now), "the send cleared its pad");
                return Ok(());
            }
            assert!(
                Instant::now() < until,
                "not sent: {} {}",
                ui.notice,
                ui.error
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    })));
    steps.extend(after.iter().copied().map(Step::Key));
    ui.script = Some(Play {
        steps: steps.into(),
        size: Some((120, 40)),
        ..Play::default()
    });
    ui.menu_fires(Page::Settings, false, |ui| menu(ui, &path))
        .unwrap();
    let play = ui.script.as_ref().unwrap();
    assert!(play.steps.is_empty(), "{name}: {} left", play.steps.len());
    let saved = mappings::load_config(&path).unwrap();
    assert_eq!(saved.single_use, [""; 0], "{name}: the mark stays used up");
    assert!(!sends_once(&saved), "{name}: the pad stays cleared");
    assert!(!dir.join("prompts/once").exists(), "{name}: not restored");
    assert!(dir.join("prompts/done/once").exists(), "{name}: in Done");
    assert_eq!(saved.warnings(&dir.join("prompts")), [""; 0], "{name}");
    std::fs::remove_dir_all(dir).unwrap();
    saved
}

#[test]
fn a_prompt_sent_during_variables_stays_used_up() {
    for (choice, name) in [(2, "startup"), (3, "user")] {
        let list = |config: &mappings::Config| match choice {
            2 => config.env.clone(),
            _ => config.vars.clone(),
        };
        let menu = |ui: &mut Terminal, path: &Path| setting(ui, path, choice);
        let var = |name: &str, value: &str| (name.to_owned(), value.to_owned());
        // Add variable › A › 1.
        let after = [Enter, Character(b'1'), Enter, Escape];
        let saved = pressed_in(name, &config(), &[Enter, Character(b'A')], &after, menu);
        assert_eq!(list(&saved), [var("A", "1")]);

        let mut two = config();
        let vars = vec![var("A", "1"), var("B", "2")];
        match choice {
            2 => two.env = vars,
            _ => two.vars = vars,
        }
        // A › Edit › AX › 1: renamed in its place.
        let before = [Enter, Enter, Character(b'X')];
        let saved = pressed_in(name, &two, &before, &[Enter, Enter, Escape], menu);
        assert_eq!(list(&saved), [var("AX", "1"), var("B", "2")]);
        // A › Remove.
        let saved = pressed_in(name, &two, &[Enter, Down], &[Enter, Escape], menu);
        assert_eq!(list(&saved), [var("B", "2")]);
    }
}

#[test]
fn a_prompt_sent_during_an_agent_edit_stays_used_up() {
    let menu = |ui: &mut Terminal, path: &Path| agent_choice(ui, path, 0);
    // claude › Edit › claude2, the rest kept.
    let before = [Enter, Character(b'2')];
    let saved = pressed_in("agent", &config(), &before, &[Enter; 6], menu);
    assert_eq!(saved.agents.len(), 1);
    assert_eq!(saved.agents[0].name, "claude2");
}

#[test]
fn a_prompt_sent_during_the_default_folder_stays_used_up() {
    let menu = |ui: &mut Terminal, path: &Path| setting(ui, path, 0);
    let saved = pressed_in("folder", &config(), &typed("/"), &[Enter], menu);
    assert_eq!(saved.agent_dir.as_deref(), Some("/"));
}

#[test]
fn a_prompt_sent_during_the_hard_press_level_stays_used_up() {
    let menu = |ui: &mut Terminal, path: &Path| setting(ui, path, 15);
    let level = config().hard_level();
    // The meter › Type a level › one up.
    let saved = pressed_in("hard", &config(), &[Enter, Enter], &[Up, Enter], menu);
    assert_eq!(saved.hard_level(), level + 1);
}

#[test]
fn a_prompt_sent_during_a_sound_combo_rename_or_delete_stays_used_up() {
    use vibeconsole_core::sound::{Combo, Named};
    let named = |name: &str| Named {
        name: name.into(),
        label: name.into(),
    };
    let mut config = config();
    config.sound_combos = vec![Combo {
        name: "tv".into(),
        speaker: named("alsa_output.x"),
        mic: named("alsa_input.x"),
        mode: None,
    }];
    let to_tv = Action::SoundCombo("tv".into());
    let tv = Mapping::new_action(pad(38), mappings::Input::Pad, to_tv).unwrap();
    config.mappings.push(tv);
    let menu = |ui: &mut Terminal, path: &Path| setting(ui, path, 12);
    let before = [Enter, Down, Down, Enter, Character(b'2')];
    let saved = pressed_in("rename", &config, &before, &[Enter, Escape], menu);
    assert_eq!(saved.sound_combos[0].name, "tv2");
    assert_eq!(saved.mappings[0].action, Action::SoundCombo("tv2".into()));

    let before = [Enter, Down, Down, Down, Enter, Down];
    let saved = pressed_in("delete", &config, &before, &[Enter, Escape], menu);
    assert!(saved.sound_combos.is_empty());
    assert!((saved.mappings.iter()).all(|m| m.action != Action::SoundCombo("tv".into())));
}

#[test]
fn a_prompt_sent_during_an_xbox_program_rename_stays_used_up() {
    let before = [Enter, Character(b'A')];
    let saved = pressed_in("xbox", &config(), &before, &[Enter], |ui, path| {
        rename_xbox_program(ui, path)
    });
    assert_eq!(saved.xbox_names[0], "A");
}

#[test]
fn a_prompt_sent_during_xbox_tuning_stays_used_up() {
    let mut config = config();
    config.tuning.hard_point = Some(80);
    let guide = crate::gamepad::guide().unwrap();
    let mut mapped = Mapping::new(guide, "Down", "tap").unwrap();
    mapped.context = mappings::Context::xbox(1, 1);
    config.mappings.push(mapped);
    let tuned = |choice: usize, before: &[Key], after: &[Key]| {
        let name = format!("tuning-{choice}-{}", before.len());
        pressed_in(&name, &config, before, after, |ui, path| {
            tuning_choice(ui, path, choice)
        })
    };
    // The numbers, each one up (the hold time and its like start inside their ranges).
    for choice in [0, 1, 4, 14, 16, 18, 19, 20] {
        let saved = tuned(choice, &[Up], &[Enter]);
        assert_ne!(saved.tuning, config.tuning, "row {choice} saved");
    }
    let saved = tuned(13, &[Down], &[Enter]); // Rumble strength
    assert_ne!(saved.tuning.rumble_strength, config.tuning.rumble_strength);
    let saved = tuned(3, &[Enter, Down, Enter], &[Enter]); // Mouse: program 1, left stick
    assert_eq!(saved.xbox_mouse[0], mappings::MouseStick::Left);
    let saved = tuned(12, &[Enter, Down], &[Enter]); // Layer 2's button
    assert_eq!(saved.tuning.layers.len(), config.tuning.layers.len());
    assert_ne!(saved.tuning.layers, config.tuning.layers);
    let saved = tuned(12, &[Down, Down, Enter], &[Enter]); // Remove layer 2
    assert!(saved.tuning.layers.is_empty());
    let saved = tuned(17, &[Up], &[Enter]); // Restore Xbox button defaults
    assert_eq!(saved.mappings, []);
}

/// The last question may be which Orca workspace, or which Orca session.
#[test]
fn a_prompt_sent_during_an_orca_question_stays_used_up() {
    let mut config = config();
    config.agents[0].host = mappings::Host::Orca;
    let (dir, path) = folder("orca", &config);
    let old = dir.join("old").display().to_string();
    let new = dir.join("new").display().to_string();
    let refused = dir.join("prompts").display().to_string();
    std::fs::create_dir_all(&old).unwrap();
    std::fs::create_dir_all(&new).unwrap();
    config.agent_dir = Some(old.clone());
    // The send, just before the last of `keys` is read; what is saved and shown at the end.
    let sent = |keys: &[Key], menu: &dyn Fn(&mut Script) -> Result<()>| {
        mappings::save_config(&path, &config).unwrap();
        let other = path.clone();
        let mut ui = Script {
            change: Some((
                keys.len() - 1,
                Box::new(move || {
                    let mut now = mappings::load_config(&other).unwrap();
                    now.single_use.clear();
                    now.mappings.clear();
                    mappings::save_config(&other, &now).unwrap();
                }),
            )),
            keys: keys.to_vec().into(),
            orca_refuses: vec![refused.clone()],
            orca_list: Some(format!(
                r#"{{"result":{{"worktrees":[{{"path":"{new}"}}]}}}}"#
            )),
            orca_ps: Some(orca_claudes(
                &old,
                &[("id-1", "One", "idle"), ("id-2", "Two", "idle")],
            )),
            ..Default::default()
        };
        menu(&mut ui).unwrap();
        assert!(
            ui.keys.is_empty() && ui.change.is_none(),
            "{:?}",
            ui.screens
        );
        let saved = mappings::load_config(&path).unwrap();
        assert!(saved.single_use.is_empty() && saved.mappings.is_empty());
        (saved, ui.screens.join("\n"))
    };
    // claude › Choose session › the first live one.
    let (saved, _) = sent(&[Down, Down, Enter, Down, Enter], &|ui| {
        agent_choice(ui, &path, 0)
    });
    assert_eq!(saved.agents[0].session.as_deref(), Some("id-1"));
    // A default folder Orca refuses, another picked: nothing older is saved over the send.
    let mut keys = vec![Backspace; old.len()];
    keys.extend(typed(&refused));
    keys.extend([Enter, Enter]);
    let (saved, screens) = sent(&keys, &|ui| {
        ui.keys.push_back(Enter); // Not saved › Back
        setting(ui, &path, 0)
    });
    assert_eq!(saved.agent_dir, Some(old));
    assert!(screens.contains("changed meanwhile"), "{screens}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// v9 ticket 204: the send, simulated just before `keys` number `at` is read, then the rest of the
/// menu. The prompt is still used up at the end; what was saved and `menu`'s result are returned.
fn sent_in<T>(
    config: &mappings::Config,
    path: &Path,
    keys: Vec<Key>,
    at: usize,
    set_up: impl FnOnce(&mut Script),
    menu: impl FnOnce(&mut Script, &Path) -> T,
) -> (mappings::Config, T) {
    mappings::save_config(path, config).unwrap();
    let other = path.to_owned();
    let mut ui = Script {
        change: Some((
            at,
            Box::new(move || {
                let mut now = mappings::load_config(&other).unwrap();
                now.single_use.clear();
                now.mappings.clear();
                mappings::save_config(&other, &now).unwrap();
            }),
        )),
        keys: keys.into(),
        ..Default::default()
    };
    set_up(&mut ui);
    let result = menu(&mut ui, path);
    let screens = ui.screens.join("\n---\n");
    assert!(ui.keys.is_empty() && ui.change.is_none(), "{screens}");
    assert!(!screens.contains("Not saved"), "{screens}");
    let saved = mappings::load_config(path).unwrap();
    assert_eq!(saved.single_use, [""; 0], "the mark came back: {screens}");
    assert!(!sends_once(&saved), "the pad came back: {screens}");
    (saved, result)
}

#[test]
fn a_prompt_sent_during_status_light_patterns_stays_used_up() {
    let config = config();
    let (dir, path) = folder("lights", &config);
    let sent = |keys: &[Key], at, menu: fn(&mut Script, &Path) -> Result<()>| {
        let (saved, result) = sent_in(&config, &path, keys.to_vec(), at, |_| (), menu);
        result.unwrap();
        saved
    };
    let patterns = |ui: &mut Script, path: &Path| setting(ui, path, 5);
    // The first state › its tempo › its octave.
    let saved = sent(
        &[Down, Enter, Down, Enter, Down, Enter, Escape],
        5,
        patterns,
    );
    assert_ne!(saved.light_patterns, config.light_patterns);
    assert_eq!(saved.device_lights, config.device_lights);
    // MPK lights, turned over while the list itself was open.
    let saved = sent(&[&[Down; 7][..], &[Enter, Escape]].concat(), 7, patterns);
    assert_ne!(saved.device_lights.on, config.device_lights.on);
    // Each device follows › the first › claude.
    let saved = sent(&[Enter, Down, Enter, Escape], 2, |ui, path| {
        follows_menu(ui, path)
    });
    assert_eq!(saved.device_lights.follows[0].as_deref(), Some("claude"));
    let saved = sent(&[Up, Enter], 1, stale_after_entry);
    assert_eq!(saved.stale_after_minutes, config.stale_after_minutes + 1);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_prompt_sent_during_a_projects_menu_stays_used_up() {
    use vibeconsole_core::projects::{Device, Project};
    let mut config = config();
    let (dir, path) = folder("projects", &config);
    let at = |name: &str| dir.join(name).display().to_string();
    for name in ["api/x", "site", "new"] {
        std::fs::create_dir_all(dir.join(name)).unwrap();
    }
    let mut api = Project::new("api", &at("api"));
    (api.light, api.colour) = (Some(2), Some([1, 2, 3]));
    config.projects = vec![api, Project::new("site", &at("site"))];
    // The first project › its row › `then`, the send just before the last of those.
    let edit = |row: usize, then: &[Key], out: &[Key]| {
        let keys = [&[Enter][..], &vec![Down; row], &[Enter], then, out].concat();
        let send = 1 + row + then.len();
        let menu = |ui: &mut Script, path: &Path| projects_menu(ui, path);
        let (saved, result) = sent_in(&config, &path, keys, send, |_| (), menu);
        result.unwrap();
        saved
    };
    let out = [Escape, Escape];
    let saved = edit(1, &[typed("-2"), vec![Enter]].concat(), &out);
    assert_eq!(saved.projects[0].name, "api-2");
    let saved = edit(2, &[typed("/x"), vec![Enter]].concat(), &out);
    assert_eq!(saved.projects[0].folder, at("api/x"));
    let saved = edit(3, &[Enter], &out);
    assert_eq!(saved.projects[0].light, None);
    let saved = edit(4, &[Enter], &out);
    assert_eq!(saved.projects[0].colour, None);
    let saved = edit(5, &[Down, Enter], &out);
    assert_eq!(saved.program_of(Device::Akai, "api"), Some(1));
    let saved = edit(8, &[Down, Enter], &[Escape]);
    assert_eq!(saved.projects.len(), 1);
    assert_eq!(saved.projects[0].name, "site");

    // Add project, then the question before an Ask: a known project, and another folder.
    let add = [typed(&at("new")), vec![Enter]].concat();
    let keys = [&[Down, Down, Enter][..], &add, &[Escape]].concat();
    let send = keys.len() - 2;
    let menu = |ui: &mut Script, path: &Path| projects_menu(ui, path);
    let (saved, result) = sent_in(&config, &path, keys, send, |_| (), menu);
    result.unwrap();
    assert_eq!(saved.projects.len(), 3);
    assert_eq!(saved.projects[2].folder, at("new"));
    for (keys, projects) in [
        (vec![Down, Enter], 2),
        ([&[Down, Down, Down, Enter][..], &add].concat(), 3),
    ] {
        let send = keys.len() - 1;
        crate::projects::set_current(&path, None).unwrap();
        let menu = |ui: &mut Script, path: &Path| ask_where(ui, path);
        let (saved, on) = sent_in(&config, &path, keys, send, |_| (), menu);
        assert!(on.unwrap());
        assert_eq!(saved.projects.len(), projects);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_prompt_sent_during_ask_to_set_up_agents_stays_used_up() {
    use std::os::unix::fs::PermissionsExt;
    let config = config();
    let (dir, path) = folder("set-up", &config);
    let (bin, home) = (dir.join("bin"), dir.join("home"));
    std::fs::create_dir_all(home.join("proj/.git")).unwrap();
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("claude"), "").unwrap();
    let runs = std::fs::Permissions::from_mode(0o755);
    std::fs::set_permissions(bin.join("claude"), runs).unwrap();
    let proj = home.join("proj").display().to_string();
    let set_up = |ui: &mut Script| {
        ui.claude = format!("agent\tapi\tclaude\t{proj}\t2\nagent-dir\t{proj}\n");
        ui.lookup = (bin.display().to_string(), Some(home.clone()), None);
    };
    let ask = |ui: &mut Script, path: &Path| ask_for(ui, path, AskKind::SetupAgents);
    // Nothing about them › Save.
    let (saved, result) = sent_in(&config, &path, vec![Enter, Down, Enter], 2, set_up, ask);
    result.unwrap();
    assert_eq!(saved.agent_dir.as_deref(), Some(&*proj));
    assert_eq!(saved.agents.len(), 2);

    // An agent api added while the preview was open: the preview is no longer true.
    mappings::save_config(&path, &config).unwrap();
    let other = path.clone();
    let mut ui = Script {
        change: Some((
            2,
            Box::new(move || {
                let mut now = mappings::load_config(&other).unwrap();
                let api = mappings::Agent::new("api", "claude", "api").unwrap();
                now.agents.push(api);
                mappings::save_config(&other, &now).unwrap();
            }),
        )),
        keys: [Enter, Down, Enter].into(),
        ..Default::default()
    };
    set_up(&mut ui);
    let error = ask(&mut ui, &path).unwrap_err().to_string();
    assert!(error.contains("changed meanwhile"), "{error}");
    let saved = mappings::load_config(&path).unwrap();
    assert_eq!((saved.agents.len(), saved.agent_dir), (2, None));
    std::fs::remove_dir_all(dir).unwrap();
}

/// v9 ticket 204: another save, `change`, lands just before `keys` number `at` is read. What was
/// saved in the end, `menu`'s result and what was shown.
fn changed_in<T>(
    config: &mappings::Config,
    path: &Path,
    (keys, at): (&[Key], usize),
    change: fn(&mut mappings::Config),
    menu: impl FnOnce(&mut Script, &Path) -> T,
) -> (mappings::Config, T, String) {
    mappings::save_config(path, config).unwrap();
    let other = path.to_owned();
    let mut ui = Script {
        change: Some((
            at,
            Box::new(move || {
                let mut now = mappings::load_config(&other).unwrap();
                change(&mut now);
                mappings::save_config(&other, &now).unwrap();
            }),
        )),
        keys: keys.to_vec().into(),
        ..Default::default()
    };
    let result = menu(&mut ui, path);
    let screens = ui.screens.join("\n---\n");
    assert!(ui.keys.is_empty() && ui.change.is_none(), "{screens}");
    let saved = mappings::load_config(path).unwrap();
    (saved, result, screens)
}

#[test]
fn a_menu_changes_only_its_own_part_of_what_was_saved_meanwhile() {
    use vibeconsole_core::projects::{Device, Project};
    let mut config = config();
    let (dir, path) = folder("own-part", &config);
    for name in ["api", "site"] {
        let folder = dir.join(name);
        std::fs::create_dir_all(&folder).unwrap();
        let folder = folder.display().to_string();
        config.projects.push(Project::new(name, &folder));
    }
    config.projects[0].colour = Some([1, 2, 3]);
    config.device_lights.follows[0] = Some("claude".into());
    let projects = |ui: &mut Script, path: &Path| projects_menu(ui, path);
    let row = |row: usize| [&[Enter][..], &vec![Down; row], &[Enter]].concat();

    // A project's colour, while its light and a program are given elsewhere.
    let keys = [&row(4)[..], &[Enter, Escape, Escape]].concat();
    let elsewhere = |now: &mut mappings::Config| {
        now.projects[0].light = Some(3);
        now.program_projects[Device::Akai as usize][2] = Some("site".into());
    };
    let (saved, result, _) = changed_in(&config, &path, (&keys, 6), elsewhere, projects);
    result.unwrap();
    let api = &saved.projects[0];
    assert_eq!((api.colour, api.light), (None, Some(3)));
    assert_eq!(saved.program_of(Device::Akai, "site"), Some(3));
    // Its program, while another project takes that one.
    let keys = [
        &row(5)[..],
        &[Down, Down, Down, Enter, Enter, Escape, Escape],
    ]
    .concat();
    let (saved, result, screens) = changed_in(&config, &path, (&keys, 10), elsewhere, projects);
    result.unwrap();
    assert!(screens.contains("belongs to project site"), "{screens}");
    assert_eq!(saved.program_of(Device::Akai, "site"), Some(3));
    assert_eq!(saved.program_of(Device::Akai, "api"), None);
    // Delete, while an agent is put in it.
    let keys = [&row(8)[..], &[Down, Enter, Enter, Escape, Escape]].concat();
    let uses = |now: &mut mappings::Config| now.agents[0].project = Some("api".into());
    let (saved, result, screens) = changed_in(&config, &path, (&keys, 11), uses, projects);
    result.unwrap();
    assert!(screens.contains("api is used by agent claude"), "{screens}");
    assert_eq!(saved.projects.len(), 2);

    // A tempo, and what a device follows, while the agent it follows is renamed.
    let renamed = |now: &mut mappings::Config| {
        now.rename_agent("claude", "core");
        now.agents[0].name = "core".into();
    };
    let keys = [Down, Enter, Down, Enter, Down, Enter, Escape];
    let patterns = |ui: &mut Script, path: &Path| setting(ui, path, 5);
    let (saved, result, _) = changed_in(&config, &path, (&keys, 5), renamed, patterns);
    result.unwrap();
    assert_ne!(saved.light_patterns, config.light_patterns);
    assert_eq!(saved.device_lights.follows[0].as_deref(), Some("core"));
    let follows = |ui: &mut Script, path: &Path| follows_menu(ui, path);
    let keys = [Down, Enter, Down, Enter];
    let (saved, result, _) = changed_in(&config, &path, (&keys, 3), renamed, follows);
    let error = result.unwrap_err().to_string();
    assert!(error.contains("agent claude is gone"), "{error}");
    assert_eq!(saved.device_lights.follows[1], None);

    // The project an Ask is for, renamed.
    let renamed = |now: &mut mappings::Config| now.rename_project("api", "shop");
    let ask = |ui: &mut Script, path: &Path| ask_where(ui, path);
    let (_, result, _) = changed_in(&config, &path, (&[Down, Enter], 1), renamed, ask);
    let error = result.unwrap_err().to_string();
    assert!(error.contains("project api is gone"), "{error}");
    let now = mappings::load_config(&path).unwrap();
    assert!(crate::projects::current(&path, &now).is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

/// v9 ticket 205: menus that save the config they loaded before asking. The save itself keeps the
/// prompt used up.
#[test]
fn any_menu_that_saves_what_it_loaded_keeps_a_sent_prompt_used_up() {
    type Menu = fn(&mut Terminal, &Path) -> Result<()>;
    type Saved = fn(&mappings::Config) -> String;
    type Case = (&'static str, &'static [Key], &'static [Key], Menu, Saved);
    let mut config = config();
    config.tmux_app = Some("a.desktop".into());
    config.tmux_popup = true;
    config.prompt_categories = vec![("Daily".into(), vec!["once".into()])];
    let menus: [Case; 5] = [
        ("dictation", &[Down], &[Enter], dictation_menu, |c| {
            c.dictation.name().into()
        }),
        ("tmux-app", &[Down], &[Enter], tmux_app_menu, |c| {
            format!("{:?}", c.tmux_app)
        }),
        ("tmux-popup", &[Down], &[Enter], tmux_popup_menu, |c| {
            c.tmux_popup.to_string()
        }),
        (
            "installer",
            &[Down],
            &[Enter, Escape],
            installer_menu,
            |c| format!("{:?}", c.look.agent_installer),
        ),
        (
            "sources",
            &[Enter],
            &[Enter, Escape],
            light_sources_menu,
            |c| c.light_other_on.to_string(),
        ),
    ];
    for (name, before, after, menu, part) in menus {
        let saved = pressed_in(name, &config, before, after, menu);
        assert_ne!(part(&saved), part(&config), "{name}: its own change");
        let none: &[String] = &[];
        assert_eq!(saved.prompt_categories[0].1, none, "{name}");
    }

    // The MIDI device, whose list a script gives.
    config.midi_devices = vec!["Other pads".into()];
    let (dir, path) = folder("midi", &config);
    let used = |now: &mut mappings::Config| now.forget_prompts(&["once"]).unwrap();
    let mut ui = Script {
        keys: [Down, Enter].into(),
        change: Some({
            let path = path.clone();
            (
                1,
                Box::new(move || {
                    let mut now = mappings::load_config(&path).unwrap();
                    let old = now.clone();
                    used(&mut now);
                    mappings::save_config(&path, &now).unwrap();
                    vibeconsole_core::config::used_up(&path, &old, &["once"]);
                }),
            )
        }),
        ..Default::default()
    };
    midi_device_menu(&mut ui, &path).unwrap();
    let saved = mappings::load_config(&path).unwrap();
    assert_eq!(saved.midi_active.as_deref(), Some("Other pads"));
    assert!(saved.single_use.is_empty() && !sends_once(&saved));
    std::fs::remove_dir_all(dir).unwrap();
}

/// v9 ticket 205: only a config loaded before the send loses the prompt.
#[test]
fn undo_and_a_new_prompt_with_a_used_ones_name_still_save_it() {
    let (dir, path) = folder("again", &config());
    let before = mappings::load_config(&path).unwrap();
    let mut sent = before.clone();
    sent.forget_prompts(&["once"]).unwrap();
    mappings::save_config(&path, &sent).unwrap();
    vibeconsole_core::config::used_up(&path, &before, &["once"]);
    let saved = || mappings::load_config(&path).unwrap();

    undo_last(&mut Script::default(), &path).unwrap();
    assert!(
        sends_once(&saved()) && saved().single_use == ["once"],
        "Undo"
    );
    mappings::save_config(&path, &before).unwrap();
    assert!(
        !sends_once(&saved()) && saved().single_use.is_empty(),
        "old"
    );

    let mut new = saved();
    (new.mappings, new.single_use) = (config().mappings, config().single_use);
    mappings::save_config(&path, &new).unwrap();
    assert!(
        sends_once(&saved()) && saved().single_use == ["once"],
        "new"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// Review of v9 ticket 205: a change that itself uses the sent prompt is refused, never saved
/// without it and called done.
#[test]
fn a_change_that_uses_a_prompt_sent_meanwhile_is_refused() {
    let menu = |ui: &mut Terminal, path: &Path| {
        let mut config = mappings::load_config(path)?;
        let mut second = config.mappings[0].clone();
        second.control = pad(38);
        config.mappings.push(second);
        choose(ui, "Install?", &strings(&["Install"]))?;
        let error = mappings::save_config(path, &config).unwrap_err();
        assert_eq!(
            error.to_string(),
            "validation: prompt once was used up meanwhile; nothing saved, try again"
        );
        Ok(())
    };
    let saved = pressed_in("refused", &config(), &[], &[Enter], menu);
    assert!(saved.mappings.is_empty());
}

/// A setup whose pad 37 prompt was just sent for real: used up and in Done. `before` saves
/// come first.
fn used_once(name: &str, before: impl FnOnce(&Path)) -> (PathBuf, PathBuf) {
    let (dir, path) = folder(name, &config());
    before(&path);
    let mut ui = Terminal::open_mode(&path, true).unwrap();
    ui.lookup_home = Some(dir.clone());
    ui.use_up(&[("once", &Target::Agent("claude".into()))])
        .unwrap();
    (dir, path)
}
fn still_used(dir: &Path, path: &Path) {
    let saved = mappings::load_config(path).unwrap();
    assert!(saved.single_use.is_empty() && !sends_once(&saved));
    assert!(!dir.join("prompts/once").exists() && dir.join("prompts/done/once").exists());
    assert_eq!(saved.warnings(&dir.join("prompts")), [""; 0]);
}
fn history(path: &Path, keys: &[Key]) -> String {
    let mut ui = Script {
        keys: keys.iter().copied().collect(),
        ..Default::default()
    };
    history_menu(&mut ui, path).unwrap().unwrap()
}
fn add_pad(path: &Path) {
    let mut config = mappings::load_config(path).unwrap();
    let other = Mapping::new(pad(38), "F1", "hold").unwrap();
    config.mappings.push(other);
    mappings::save_config(path, &config).unwrap();
}

/// Bug hunt of 1 Jan: putting back the send's own save leaves the prompt used up, and says so.
#[test]
fn undo_and_history_after_a_send_leave_the_prompt_in_done() {
    let (dir, path) = used_once("back", |_| {});
    let undone = undo_last(&mut Script::default(), &path).unwrap().unwrap();
    assert!(
        undone.starts_with("Nothing changed") && undone.contains("Done: once"),
        "{undone}"
    );
    still_used(&dir, &path);
    let put = history(&path, &[Enter]);
    assert!(put.starts_with("Nothing changed"), "{put}");
    still_used(&dir, &path);
    std::fs::remove_dir_all(dir).unwrap();
}

/// An older save is still put back, without the sent prompt; Undo redoes it. An ordinary Undo
/// says nothing of Done.
#[test]
fn history_past_a_send_puts_back_the_rest() {
    let (dir, path) = used_once("past", add_pad);
    let count = || mappings::load_config(&path).unwrap().mappings.len();
    let put = history(&path, &[Down, Enter]);
    assert!(
        put.starts_with("Put back") && put.contains("Done: once"),
        "{put}"
    );
    assert_eq!(count(), 0);
    still_used(&dir, &path);
    let redone = undo_last(&mut Script::default(), &path).unwrap().unwrap();
    assert!(
        redone.starts_with("Undone") && !redone.contains("Done:"),
        "{redone}"
    );
    assert_eq!(count(), 1);
    still_used(&dir, &path);
    std::fs::remove_dir_all(dir).unwrap();
}

/// The prompt was renamed before it was sent: History past the rename has no file to rename.
#[test]
fn history_past_a_rename_and_a_send_leaves_the_prompt_in_done() {
    let (dir, path) = used_once("renamed", |path| {
        let dir = path.parent().unwrap().join("prompts");
        let mut old = mappings::load_config(path).unwrap();
        old.rename_prompt("once", "old");
        std::fs::rename(dir.join("once"), dir.join("old")).unwrap();
        mappings::save_config(path, &old).unwrap();
        let mut new = old.clone();
        new.rename_prompt("old", "once");
        let mut renames = vibeconsole_core::config::Renames::default();
        renames.prompts.push(("old".into(), "once".into()));
        vibeconsole_core::config::save_renaming(path, &new, &renames).unwrap();
    });
    let put = history(&path, &[Down, Enter]);
    assert!(put.contains("Done: old"), "{put}");
    still_used(&dir, &path);
    assert!(!dir.join("prompts/old").exists());
    std::fs::remove_dir_all(dir).unwrap();
}

/// The prompt was marked single-use in a later save than its pad: History past the mark clears
/// the pad and the category too, as the older setup's uses count, not its marks.
#[test]
fn history_past_the_mark_and_a_send_leaves_the_prompt_in_done() {
    let (dir, path) = used_once("marked", |path| {
        let mut unmarked = mappings::load_config(path).unwrap();
        unmarked.single_use.clear();
        unmarked.prompt_categories = vec![("Work".into(), vec!["once".into()])];
        mappings::save_config(path, &unmarked).unwrap();
        mappings::save_config(path, &config()).unwrap();
    });
    let put = history(&path, &[Down, Enter]);
    assert!(
        put.starts_with("Put back") && put.contains("Done: once"),
        "{put}"
    );
    still_used(&dir, &path);
    let categories = mappings::load_config(&path).unwrap().prompt_categories;
    assert!(categories.iter().all(|(_, prompts)| prompts.is_empty()));
    std::fs::remove_dir_all(dir).unwrap();
}

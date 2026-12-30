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

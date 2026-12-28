//! v9 ticket 99: a new skill put on a pad in the same save.

use super::super::skill_pad::pick_skill_pad;
use super::*;
use crate::actions::{Action, Target};
use Key::*;

const REPLY: &str = "skill\texplain-this\ndescription\tUse when asked to explain a text.\nreads\tselection\nbody\nExplain it.\nend body\n";

/// A home and a config with one agent, `cl`, and these assignments.
fn setup(name: &str, saved: Vec<Mapping>) -> (PathBuf, PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("vibeconsole-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (home, path) = (dir.join("home"), dir.join("config/mappings.tsv"));
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let config = mappings::Config {
        mappings: saved,
        agents: vec![mappings::Agent::new("cl", "claude", "cl").unwrap()],
        ..Default::default()
    };
    mappings::save_config(&path, &config).unwrap();
    (dir, home, path)
}
fn pad() -> Control {
    Control::from_note(10, 36).unwrap()
}
fn sends() -> Action {
    Action::Prompt {
        file: "explain-this".into(),
        target: Target::Agent("cl".into()),
        enter: true,
    }
}
/// Create a skill up to its preview, then `keys`; what ended it, the screens and the times the
/// session took the saved assignments.
fn create(home: &Path, path: &Path, pads: &[Control], keys: &[Key]) -> (Result<()>, String, usize) {
    create_from(REPLY, home, path, pads, keys)
}
fn create_from(
    reply: &str,
    home: &Path,
    path: &Path,
    pads: &[Control],
    keys: &[Key],
) -> (Result<()>, String, usize) {
    let mut all = [typed("explain it"), vec![Enter]].concat();
    all.extend(keys);
    let mut ui = Script {
        keys: all.into(),
        replies: ["", reply].map(String::from).into(),
        pads: pads.to_vec().into(),
        lookup: (String::new(), Some(home.into()), None),
        rows: Some(60),
        ..Default::default()
    };
    let result = ask_for(&mut ui, path, AskKind::CreateSkill);
    let screens = ui.screens.join("\n----\n");
    assert!(ui.keys.is_empty(), "{:?} left\n{screens}", ui.keys);
    (result, screens, ui.applied)
}
/// In the preview: the pad row, then the first agent with Paste and Enter.
const PICK: [Key; 3] = [Down, Down, Enter];
const AGENT: [Key; 3] = [Enter, Down, Enter];
const SAVE: [Key; 2] = [Down, Enter];

#[test]
fn a_skill_its_prompt_and_its_pad_are_saved_together() {
    let (dir, home, path) = setup("skill-pad", vec![]);
    let before = config_folder(&path);
    // Picked, seen in the preview, then left: nothing saved.
    let picked = [&PICK[..], &AGENT].concat();
    let (result, screens, applied) =
        create(&home, &path, &[pad()], &[&picked[..], &[Enter]].concat());
    result.unwrap();
    assert!(
        screens.contains("Prompt explain-this → cl + Enter"),
        "{screens}"
    );
    assert_eq!(applied, 0);
    assert_unchanged(&config_folder(&path), &before, "Cancel in the preview");
    assert!(!home.join(".claude").exists());
    // Taken off again: the skill alone.
    let off = [&picked[..], &[Down, Down, Down, Enter], &[Escape]].concat();
    create(&home, &path, &[pad()], &off).0.unwrap();
    assert_unchanged(&config_folder(&path), &before, "Esc");
    // Saved.
    let (result, _, applied) = create(
        &home,
        &path,
        &[pad()],
        &[&picked[..], &SAVE, &[Enter]].concat(),
    );
    result.unwrap();
    assert_eq!(applied, 1);
    let saved = mappings::load(&path).unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!((saved[0].control, &saved[0].action), (pad(), &sends()));
    let prompts = crate::actions::prompts_dir_for(&path).unwrap();
    let prompt = std::fs::read_to_string(prompts.join("explain-this")).unwrap();
    assert!(prompt.contains("${SELECTION}"));
    assert!(home.join(".claude/skills/explain-this/SKILL.md").is_file());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn an_occupied_pad_is_shown_and_replaced_only_on_a_yes() {
    let old = Mapping::new(pad(), "Ctrl+K", "tap").unwrap();
    let (dir, home, path) = setup("skill-pad-occupied", vec![old.clone()]);
    // No: back in the preview without a pad; Save there saves the skill alone.
    let no = [&PICK[..], &[Enter], &[Escape]].concat();
    let (result, screens, _) = create(&home, &path, &[pad()], &no);
    result.unwrap();
    assert!(
        screens.contains("does Ctrl+K now.\nReplace it?"),
        "{screens}"
    );
    assert_eq!(mappings::load(&path).unwrap()[0].action, old.action);
    let yes = [&PICK[..], &[Down, Enter], &AGENT, &SAVE, &[Enter]].concat();
    let (result, screens, _) = create(&home, &path, &[pad()], &yes);
    result.unwrap();
    assert!(screens.contains("It replaces Ctrl+K."), "{screens}");
    let saved = mappings::load(&path).unwrap();
    assert_eq!((saved.len(), &saved[0].action), (1, &sends()));

    // An Xbox button's built-in action counts too.
    let xbox = [&PICK[..], &[Enter], &[Enter], &[Escape]].concat(); // layer 1, Cancel
    let (result, screens, _) = create_from(
        &REPLY.replace("explain-this", "explain-that"),
        &home,
        &path,
        &[Control::button(0)],
        &xbox,
    );
    result.unwrap();
    assert!(screens.contains("(default) now.\nReplace it?"), "{screens}");

    // Changed after the yes: that wasn't agreed to.
    let mut ui = Script {
        keys: [&[Down, Enter][..], &AGENT].concat().into(),
        pads: [pad()].into(),
        ..Default::default()
    };
    let picked = pick_skill_pad(&mut ui, &path, "other").unwrap().unwrap();
    mappings::save(&path, &[old]).unwrap();
    let error = picked.save(&path).unwrap_err().to_string();
    assert!(error.contains("was changed meanwhile"), "{error}");
    assert_eq!(mappings::load(&path).unwrap()[0].keys, ["Ctrl", "K"]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_control_that_cant_send_a_prompt_keeps_the_skill_in_the_preview() {
    let (dir, home, path) = setup("skill-pad-knob", vec![]);
    let mut all = [typed("explain it"), vec![Enter]].concat();
    let (context, payload) = recorded_program();
    let knob = Control {
        channel: payload[0x10] + 1,
        id: payload[0x55],
        message: crate::Message::Cc,
        direction: 0,
    };
    all.extend([&PICK[..], &[Enter], &[Enter], &SAVE, &[Enter]].concat());
    let mut ui = Script {
        keys: all.into(),
        replies: ["", REPLY].map(String::from).into(),
        pads: [knob].into(),
        motions: [(knob, mappings::Input::Knob { step: 4 }, "Knob 1".into())].into(),
        context,
        program: Some((context, payload)),
        lookup: (String::new(), Some(home.clone()), None),
        rows: Some(60),
        ..Default::default()
    };
    ask_for(&mut ui, &path, AskKind::CreateSkill).unwrap();
    let screens = ui.screens.join("\n----\n");
    assert!(screens.contains("can't send a prompt"), "{screens}");
    assert!(ui.keys.is_empty());
    assert!(mappings::load(&path).unwrap().is_empty());
    assert!(
        home.join(".claude/skills/explain-this").exists(),
        "{screens}"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// The skill's folder, its prompt, the second link and the config: a failure at each leaves the
/// three as they were.
#[test]
fn a_failure_at_each_stage_saves_none_of_the_three() {
    let old = Mapping::new(pad(), "Ctrl+K", "tap").unwrap();
    type Block = fn(&Path, &Path);
    let stages: [(&str, &str, Block); 4] = [
        ("skill", "file I/O: ", |_, config| {
            std::fs::write(config.join("skills"), "in the way").unwrap()
        }),
        ("prompt", "file I/O: ", |_, config| {
            std::fs::write(config.join("prompts"), "in the way").unwrap()
        }),
        ("link", "file I/O: ", |home, _| {
            std::fs::write(home.join(".agents"), "in the way").unwrap()
        }),
        ("mapping", "file I/O: ", |_, config| {
            block_config_saves(&config.join("mappings.tsv"))
        }),
    ];
    for (name, says, block) in stages {
        let (dir, home, path) = setup(&format!("skill-pad-{name}"), vec![old.clone()]);
        block(&home, path.parent().unwrap());
        let before = saved_text(&path);
        // Told, then back in the preview, the skill and its pad still there.
        let keys = [&PICK[..], &[Down, Enter], &AGENT, &SAVE, &[Enter, Escape]].concat();
        let (result, screens, applied) = create(&home, &path, &[pad()], &keys);
        result.unwrap();
        let last = screens.rsplit("\n----\n").next().unwrap();
        assert!(
            last.contains("It replaces Ctrl+K.") && last.contains("Save both"),
            "{last}"
        );
        let error = (screens.split("Not saved: ").nth(1).unwrap().lines().next()).unwrap();
        assert!(
            error.starts_with(says) && error.ends_with("; nothing saved"),
            "{name}: {error}"
        );
        assert_eq!((saved_text(&path), applied), (before, 0), "{name}");
        let config = path.parent().unwrap();
        for left in [
            config.join("skills/explain-this"),
            config.join("prompts/explain-this"),
            home.join(".claude/skills/explain-this"),
            home.join(".agents/skills/explain-this"),
        ] {
            assert!(
                std::fs::symlink_metadata(&left).is_err(),
                "{name}: {}",
                left.display()
            );
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}

/// A one-second hold stays; a piano key isn't turned into a pad; what the config would refuse
/// is said before the save.
#[test]
fn what_the_control_was_is_respected() {
    let mut held = Mapping::new(pad(), "Ctrl+K", "tap").unwrap();
    held.risky = true;
    let (dir, home, path) = setup("skill-pad-held", vec![held.clone()]);
    let yes = [&PICK[..], &[Down, Enter], &AGENT, &SAVE, &[Enter]].concat();
    let (result, screens, _) = create(&home, &path, &[pad()], &yes);
    result.unwrap();
    assert!(screens.contains("after a one-second hold"), "{screens}");
    assert!(mappings::load(&path).unwrap()[0].risky);
    std::fs::remove_dir_all(dir).unwrap();

    (held.input, held.risky) = (mappings::Input::Piano, false);
    let (dir, home, path) = setup("skill-pad-piano", vec![held]);
    let before = config_folder(&path);
    let refused = [&PICK[..], &[Enter, Escape]].concat();
    let (result, screens, _) = create(&home, &path, &[pad()], &refused);
    result.unwrap();
    assert!(screens.contains("another kind of control"), "{screens}");
    assert_unchanged(&config_folder(&path), &before, "a piano key");
    std::fs::remove_dir_all(dir).unwrap();

    // No trigger travel is left for a hard pull.
    let (dir, home, path) = setup("skill-pad-hard", vec![]);
    let mut config = mappings::load_config(&path).unwrap();
    (config.tuning.trigger, config.tuning.hard_point) = (100, None);
    mappings::save_config(&path, &config).unwrap();
    let trigger = Control::button(7);
    assert!(crate::gamepad::trigger_side(trigger).is_some());
    let hard = [&PICK[..], &[Enter, Down, Enter], &AGENT, &[Enter, Escape]].concat();
    let (result, screens, _) = create(&home, &path, &[trigger], &hard);
    result.unwrap();
    assert!(screens.contains("trigger fire point"), "{screens}");
    std::fs::remove_dir_all(dir).unwrap();
}

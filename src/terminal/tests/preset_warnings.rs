//! Bug hunt of 31 Dec, B1–B3: renaming a saved step sequence or sound combo, or deleting a
//! saved step sequence, names the saved presets that would then be refused; Cancel changes nothing.

use super::*;
use crate::actions::{Action, Step};
use Key::*;

/// A config with sound combo desk and step sequence build (outer only runs it), saved whole
/// as preset Stream: pad 36 switches to desk, pad 37 runs build, pad 38 runs outer,
/// pad 39 runs call, whose only step switches to desk (it follows a rename of desk).
fn folder(name: &str) -> (PathBuf, PathBuf) {
    use vibeconsole_core::sound::{Combo, Named};
    let dir =
        std::env::temp_dir().join(format!("vibeconsole-presets-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("presets")).unwrap();
    let named = |name: &str| Named {
        name: name.into(),
        label: name.into(),
    };
    let pad = |note, action| {
        let control = Control::from_note(10, note).unwrap();
        Mapping::new_action(control, mappings::Input::Pad, action).unwrap()
    };
    let run = |n: &str| Action::Sequence(vec![Step::Run(n.into())]);
    let config = mappings::Config {
        mappings: vec![
            pad(36, Action::SoundCombo("desk".into())),
            pad(37, run("build")),
            pad(38, run("outer")),
            pad(39, run("call")),
        ],
        step_sequences: vec![
            ("build".into(), vec![Step::Wait(100)]),
            ("outer".into(), vec![Step::Run("build".into())]),
            (
                "call".into(),
                vec![Step::Do(Action::SoundCombo("desk".into()))],
            ),
        ],
        sound_combos: vec![Combo {
            name: "desk".into(),
            speaker: named("alsa_output.x"),
            mic: named("alsa_input.x"),
            mode: None,
        }],
        ..Default::default()
    };
    let path = dir.join("mappings.tsv");
    mappings::save_config(&path, &config).unwrap();
    mappings::save_config(&dir.join("presets/Stream.preset"), &config).unwrap();
    (dir, path)
}

/// Runs `menu` on `keys`; the question `title` names preset Stream's `pads`, and nothing changed.
fn declined(
    name: &str,
    keys: Vec<Key>,
    title: &str,
    pads: &[u8],
    menu: impl FnOnce(&mut Script, &Path) -> Result<()>,
) {
    let (dir, path) = folder(name);
    let before = mappings::load_config(&path).unwrap();
    let mut ui = Script {
        keys: keys.into(),
        ..Default::default()
    };
    menu(&mut ui, &path).unwrap();
    assert!(ui.keys.is_empty(), "keys left: {:?}", ui.keys);
    let asked = (ui.screens.iter())
        .find(|s| s.contains(title))
        .unwrap_or_else(|| panic!("{title} not asked: {:?}", ui.screens));
    assert!(asked.contains("preset Stream: "), "{asked}");
    let presets = asked.split("preset Stream: ").nth(1).unwrap();
    for note in [36, 37, 38, 39] {
        let named = presets.contains(&format!("Note ch10 #{note}"));
        assert_eq!(named, pads.contains(&note), "pad {note}: {asked}");
    }
    assert_eq!(mappings::load_config(&path).unwrap(), before);
    assert_eq!(ui.applied, 0);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn renaming_a_step_sequence_names_the_presets_that_run_it() {
    // build › Rename › build2 › Cancel.
    let keys = vec![Enter, Down, Enter, Character(b'2'), Enter, Enter, Escape];
    let title = "Rename saved step sequence build to build2?";
    declined("step-rename", keys, title, &[37], |ui, path| {
        saved_step_sequences(ui, path, &mut Vec::new())
    });
}

#[test]
fn renaming_a_sound_combo_names_the_presets_that_use_it() {
    // desk › Rename › desk2 › Cancel.
    let keys = vec![
        Enter,
        Down,
        Down,
        Enter,
        Character(b'2'),
        Enter,
        Enter,
        Escape,
    ];
    let title = "Rename sound combo desk to desk2?";
    declined("combo-rename", keys, title, &[36], sound_menu);
}

#[test]
fn deleting_a_step_sequence_names_the_presets_that_run_it() {
    // build › Delete › Cancel. outer goes with it, so pad 38 is affected too.
    let keys = vec![Enter, Down, Down, Enter, Enter, Escape];
    let title = "Delete saved step sequence build?";
    declined("step-delete", keys, title, &[37, 38], |ui, path| {
        saved_step_sequences(ui, path, &mut Vec::new())
    });
}

#[test]
fn a_deleted_step_sequence_gets_its_preset_refused_as_the_question_says() {
    let (dir, path) = folder("step-deleted");
    // build › Delete › Delete.
    let mut ui = Script {
        keys: vec![Enter, Down, Down, Enter, Down, Enter, Escape].into(),
        ..Default::default()
    };
    saved_step_sequences(&mut ui, &path, &mut Vec::new()).unwrap();
    let says = "loading one that uses this saved step sequence will be refused.";
    assert!(
        ui.screens.iter().any(|s| s.contains(says)),
        "{:?}",
        ui.screens
    );
    let deleted = mappings::load_config(&path).unwrap();
    assert!(!deleted.step_sequences.iter().any(|(n, _)| n == "build"));
    // Stream › Load it › Back.
    let mut ui = Script {
        keys: vec![Enter, Enter, Enter, Escape].into(),
        ..Default::default()
    };
    presets_menu(&mut ui, &path).unwrap();
    let refused = "runs saved step sequence build, which doesn't exist";
    assert!(
        ui.screens.iter().any(|s| s.contains(refused)),
        "{:?}",
        ui.screens
    );
    assert_eq!(mappings::load_config(&path).unwrap(), deleted);
    std::fs::remove_dir_all(dir).unwrap();
}

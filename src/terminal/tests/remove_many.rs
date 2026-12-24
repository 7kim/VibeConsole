use super::*;

/// v9 ticket 11: Space marks, A marks all, and one question with the count removes them in one
/// save and one history step; Esc or Cancel removes nothing. A changed default goes back to it.
#[test]
fn several_assignments_go_with_one_question_and_one_save() {
    use Key::*;
    let dir = std::env::temp_dir().join(format!("vibeconsole-remove-many-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("mappings.tsv");
    let pad = |id, keys| Mapping::new(Control::from_note(10, id).unwrap(), keys, "tap").unwrap();
    let mut b = Mapping::new(Control::button(1), "F9", "tap").unwrap();
    b.context = mappings::Context::xbox(1, 1);
    let all = vec![pad(36, "F1"), pad(37, "F2"), pad(38, "F3"), b];
    mappings::save(&path, &all).unwrap();
    let saves = || vibeconsole_core::config::saves(&path);
    let list = |keys: Vec<Key>, xbox_connected| {
        let mut current = mappings::load(&path).unwrap();
        // Remove saved assignment, the MIDI keyboard's or the Xbox controller's, Remove several.
        let device = if xbox_connected {
            vec![Down, Enter]
        } else {
            vec![Enter]
        };
        let mut ui = Script {
            keys: [vec![Tab, Down, Enter], device, vec![Enter], keys]
                .concat()
                .into(),
            ..Default::default()
        };
        configure(&mut ui, &path, &mut current).unwrap();
        assert!(ui.keys.is_empty(), "{:?}", ui.keys);
        assert_eq!(current, mappings::load(&path).unwrap());
        ui
    };
    let before = (saves(), mappings::history(&path).len());
    // Nothing marked: Enter asks nothing. Esc, or Cancel, removes nothing.
    let ui = list(vec![Enter, Escape, Escape], false);
    let shown = |ui: &Script, text: &str| ui.screens.iter().any(|s| s.contains(text));
    assert!(shown(&ui, "> Remove several…"), "{:?}", ui.screens);
    assert!(
        shown(&ui, "0 of 3 marked") && shown(&ui, "> [ ] "),
        "{:?}",
        ui.screens
    );
    assert!(!shown(&ui, "Remove 0"));
    let ui = list(
        vec![
            Character(b'a'),
            Enter,
            Enter,
            Character(b'a'),
            Escape,
            Escape,
        ],
        false,
    );
    assert!(shown(&ui, "3 of 3 marked") && shown(&ui, "Remove 3 assignments?"));
    assert!(
        ui.screens
            .iter()
            .rev()
            .nth(1)
            .unwrap()
            .contains("0 of 3 marked"),
        "A again: none"
    );
    assert_eq!(mappings::load(&path).unwrap(), all);
    assert_eq!((saves(), mappings::history(&path).len()), before);

    // Two of three, in one save.
    let ui = list(
        vec![Space, Down, Down, Space, Enter, Down, Enter, Escape],
        false,
    );
    assert!(shown(&ui, "Remove 2 assignments?"));
    let left = mappings::load(&path).unwrap();
    assert_eq!(left, [all[1].clone(), all[3].clone()]);
    assert_eq!(
        (saves(), mappings::history(&path).len()),
        (before.0 + 1, before.1 + 1)
    );
    // Undo brings both back.
    undo_last(&mut Script::default(), &path).unwrap();
    assert_eq!(mappings::load(&path).unwrap(), all);
    // "All" also marks the keyboard's own key, which works in every program: it says so.
    let mut more = all.clone();
    let numpad = Control::key(vibeconsole_core::button_devices::KEYBOARD, 71);
    more.push(Mapping::new(numpad, "F7", "tap").unwrap());
    mappings::save(&path, &more).unwrap();
    let ui = list(vec![Character(b'a'), Enter, Escape, Escape, Escape], false);
    let every =
        "Remove 4 assignments?\n1 of them: a button device's or your keyboard's, in every program.";
    assert!(shown(&ui, every), "{:?}", ui.screens);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The question says which built-in defaults come back; only saved assignments are listed.
#[test]
fn removing_several_xbox_buttons_says_the_defaults_come_back() {
    use Key::*;
    let dir = std::env::temp_dir().join(format!("vibeconsole-remove-xbox-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("mappings.tsv");
    let default = crate::gamepad::default_layout()[0].control;
    let own = Mapping::new(default, "F9", "tap").unwrap();
    let mut layer = Mapping::new(Control::button(1), "F8", "tap").unwrap();
    layer.context = mappings::Context::xbox(1, 2);
    let mut current = vec![own, layer];
    mappings::save(&path, &current).unwrap();
    let mut ui = Script {
        keys: [
            Tab,
            Down,
            Enter,
            Enter,
            Character(b'A'),
            Enter,
            Down,
            Enter,
            Escape,
        ]
        .into(),
        ..Default::default()
    };
    configure(&mut ui, &path, &mut current).unwrap();
    let screens = ui.screens.join("\n----\n");
    assert!(screens.contains("2 of 2 marked"), "{screens}");
    assert!(
        screens.contains("Remove 2 assignments?\n1 of them: the built-in default comes back."),
        "{screens}"
    );
    assert!(mappings::load(&path).unwrap().is_empty());
    std::fs::remove_dir_all(&dir).unwrap();
}

//! v9 ticket 06: the check that speech becomes text, and a shortcut per dictation app.

use super::*;
use crate::terminal::dictation::check_with;
use mappings::Dictation::{Flow, Handy, OpenWhispr, Vocalinux};

const ASKED: [&str; 3] = ["blue", "river", "candle"];

fn as_keys(text: &str) -> Vec<Key> {
    text.chars()
        .map(|c| match c {
            ' ' => Key::Space,
            '\n' => Key::Enter,
            c if c.is_ascii() => Key::Character(c as u8),
            c => Key::Unicode(c),
        })
        .collect()
}
/// `seconds` with nothing typed: the script's clock goes on one second per key.
fn wait(seconds: usize) -> Vec<Key> {
    vec![Key::Other; seconds]
}
/// Starts the check, plays `during`, then Back. The screens and the folder must keep nothing of
/// `secret`, unless the one question shows it.
fn checked(name: &str, during: Vec<Key>, secret: &str, asked: bool) -> String {
    let dir = std::env::temp_dir().join(format!("vc-check-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("mappings.tsv");
    mappings::save(&path, &[]).unwrap();
    let before = config_folder(&path);
    let mut keys: VecDeque<Key> = [Key::Enter].into();
    keys.extend(during);
    keys.push_back(Key::Enter); // Back
    let mut ui = Script {
        keys,
        ..Default::default()
    };
    check_with(&mut ui, &path, || ASKED).unwrap();
    assert!(ui.keys.is_empty(), "{name}: {:?}", ui.keys);
    assert_unchanged(&config_folder(&path), &before, name);
    assert!(ui.journal.is_empty() && ui.ran.is_empty(), "{name}");
    let shown = ui.screens.iter().filter(|s| s.contains(secret)).count();
    assert_eq!(shown > 0, asked, "{name}: only the question shows it");
    // Typing from before is dropped first, and none of the text is left for a menu.
    let dropped = |s: &String| s == "(typing dropped)";
    let first = ui.screens.iter().position(dropped).unwrap();
    assert!(!ui.screens[..first].iter().any(|s| s.contains("blue")));
    assert_eq!(ui.screens.iter().filter(|s| dropped(s)).count(), 2);
    std::fs::remove_dir_all(dir).unwrap();
    ui.screens.last().unwrap().clone()
}

#[test]
fn the_check_passes_only_on_the_words_asked_for() {
    for (name, said) in [
        ("exact", "blue river candle"),
        ("written", "Blue, River! Candle.\n"),
        ("one-misheard", "Blue river handle"),
    ] {
        // The screen that asks for the words shows them itself.
        let own = if name == "exact" { "never shown" } else { said };
        let end = checked(name, [as_keys(said), wait(2)].concat(), own, false);
        assert!(end.contains("Passed: the words"), "{name}: {end}");
    }
    // They arrive late, and piece by piece.
    let pieces = [
        wait(40),
        as_keys("blue "),
        wait(1),
        as_keys("river"),
        wait(2),
    ]
    .concat();
    assert!(checked("pieces", pieces, "never shown", false).contains("Passed: "));
}

/// Silence: the app types nothing, only spaces, or what it always makes of silence.
#[test]
fn the_check_never_passes_in_silence() {
    for (name, during) in [
        ("nothing", wait(47)),
        ("blank", [as_keys(" \n "), wait(44)].concat()),
        (
            "taken-back",
            [as_keys("a"), vec![Key::Backspace], wait(3)].concat(),
        ),
    ] {
        let end = checked(name, during, "never shown", false);
        assert!(end.contains("Not passed: no text arrived"), "{name}: {end}");
    }
    // Other text, as an older dictation: asked about, and No is the first row.
    let old = "Thank you for watching";
    let end = checked(
        "old",
        [as_keys(old), wait(2), vec![Key::Enter]].concat(),
        old,
        true,
    );
    assert!(
        end.contains("Not passed: text arrived, but not what you said"),
        "{end}"
    );
    // One of the words alone proves nothing.
    let one = "the river again";
    let end = checked(
        "one",
        [as_keys(one), wait(2), vec![Key::Escape]].concat(),
        one,
        true,
    );
    assert!(end.contains("Not passed"), "{end}");
}

#[test]
fn the_users_word_is_told_apart_from_what_was_found() {
    let said = "blauwe rivier kaars é";
    let yes = [as_keys(said), wait(2), vec![Key::Down, Key::Enter]].concat();
    let end = checked("confirmed", yes, said, true);
    assert!(
        end.contains("You confirmed it") && !end.contains("Passed"),
        "{end}"
    );
}

#[test]
fn the_check_ends_when_another_window_comes_in_front() {
    let away = [as_keys("blue"), vec![Key::Focus(false)], wait(4)].concat();
    let end = checked("away", away, "blue\n", false);
    assert!(
        end.contains("Not checked: another window came in front"),
        "{end}"
    );
    // The dictation app's own window for a moment ends nothing.
    let moment = [
        vec![Key::Focus(false), Key::Other, Key::Focus(true)],
        as_keys("blue river candle"),
        wait(2),
    ];
    assert!(checked("moment", moment.concat(), "candle.", false).contains("Passed: "));
}

#[test]
fn the_check_needs_a_yes_and_can_be_stopped() {
    let (dir, _ui, _ran, _) = configure_session("check-stop");
    let path = dir.join("mappings.tsv");
    for app in mappings::Dictation::ALL {
        let mut config = mappings::load_config(&path).unwrap();
        config.dictation = app;
        mappings::save_config(&path, &config).unwrap();
        // Not started: nothing is asked for.
        let mut ui = Script {
            keys: [Key::Escape].into(),
            ..Default::default()
        };
        setting(&mut ui, &path, 27).unwrap();
        let [screen] = &ui.screens[..] else {
            panic!("{:?}", ui.screens)
        };
        assert!(screen.contains(&format!("{} turns speech into text", app.name())));
        assert!(screen.contains("VibeConsole keeps none of it"), "{screen}");
        // Stopped with half of it said: no result, nothing shown of it.
        ui.keys = [Key::Enter].into();
        ui.keys.extend(as_keys("secretword"));
        ui.keys.push_back(Key::Escape);
        // The rest of it comes late, with an Enter: no menu gets it.
        ui.keys.push_back(Key::Other);
        ui.keys.extend(as_keys("word\n"));
        ui.keys.extend(wait(2));
        setting(&mut ui, &path, 27).unwrap();
        assert!(ui.keys.is_empty());
        assert_eq!(ui.screens.last().unwrap(), "(typing dropped)");
        assert!(!ui.screens.iter().any(|s| s.contains("secretword")));
    }
    // Alt+D held as push-to-talk stops nothing.
    let mut ui = Script {
        keys: [Key::Enter, Key::Escape].into(),
        alt: true,
        ..Default::default()
    };
    ui.keys.extend(as_keys("blue river candle"));
    ui.keys.extend(wait(2));
    ui.keys.push_back(Key::Enter);
    check_with(&mut ui, &path, || ASKED).unwrap();
    assert!(ui.screens.last().unwrap().contains("Passed: "));
    // Modifiers alone can't come from a control into VibeConsole's own window: it says so.
    let mut config = mappings::load_config(&path).unwrap();
    config.dictation = Flow;
    config.flow_shortcut = vec!["Ctrl".into(), "Shift".into()];
    mappings::save_config(&path, &config).unwrap();
    let mut ui = Script {
        keys: [Key::Escape].into(),
        ..Default::default()
    };
    setting(&mut ui, &path, 27).unwrap();
    assert!(ui.screens[0].contains("Hold Ctrl+Shift on your keyboard"));
    assert!(!ui.screens[0].contains("moves through menus"));
    // Nor can a press of a button that moves through menus here.
    let b = crate::gamepad::BUTTONS.iter().position(|(_, n)| *n == "B");
    let b = Control::button(b.unwrap() as u8);
    let talk = crate::actions::Action::HoldToTalk;
    let talk = Mapping::new_action(b, mappings::Input::Pad, talk).unwrap();
    config.mappings.retain(|m| m.control != b);
    config.mappings.push(talk);
    mappings::save_config(&path, &config).unwrap();
    ui.keys = [Key::Escape].into();
    setting(&mut ui, &path, 27).unwrap();
    let screen = ui.screens.last().unwrap();
    assert!(screen.contains("moves through menus while VibeConsole is in front"));
    std::fs::remove_dir_all(dir).unwrap();
}

/// 8 System › Push-to-talk shortcut is the selected app's; switching brings back its own.
#[test]
fn the_shortcut_menu_records_for_the_selected_app() {
    let (dir, _ui, _ran, _) = configure_session("app-shortcut-menu");
    let path = dir.join("mappings.tsv");
    let mut config = mappings::load_config(&path).unwrap();
    config.dictation = Handy;
    config.flow_shortcut = vec!["CapsLock".into()];
    mappings::save_config(&path, &config).unwrap();
    let mut ui = Script {
        // Record or select → Record shortcut → Use. Handy takes a key Flow wouldn't.
        keys: [Key::Enter, Key::Down, Key::Enter, Key::Enter].into(),
        recordings: [Ok(vec![crate::actions::Step::Keys(vec!["F9".into()])])].into(),
        ..Default::default()
    };
    setting(&mut ui, &path, 16).unwrap();
    assert!(ui.screens[0].contains("shortcut: none recorded\nThis is Handy's own"));
    let mut config = mappings::load_config(&path).unwrap();
    for (app, keys) in [(Handy, "F9"), (Flow, "CapsLock"), (OpenWhispr, "")] {
        config.dictation = app;
        assert_eq!(config.talk_shortcut().join("+"), keys);
    }
    ui.keys = [Key::Down, Key::Enter].into(); // Clear
    setting(&mut ui, &path, 16).unwrap();
    assert!(ui.screens.last().unwrap().contains("shortcut: F9"));
    let config = mappings::load_config(&path).unwrap();
    assert!(config.talk_shortcut().is_empty());
    assert_eq!(config.flow_shortcut, ["CapsLock"]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// Hold to talk holds the selected app's own shortcut, and then doesn't ask that app too. None
/// recorded, it asks the app itself, as before (`hold_to_talk_with_handy…`).
#[test]
fn hold_to_talk_holds_each_apps_own_shortcut() {
    use vibeconsole_core::key::Key as K;
    let (dir, mut ui, _ran, pads) = configure_session("app-shortcut-held");
    let path = dir.join("mappings.tsv");
    let pad = pads[0];
    let mut config = mappings::load_config(&path).unwrap();
    let talk = crate::actions::Action::HoldToTalk;
    config.mappings = vec![Mapping::new_action(pad, mappings::Input::Pad, talk).unwrap()];
    for (app, key) in [
        (Flow, "F7"),
        (Handy, "F8"),
        (OpenWhispr, "F9"),
        (Vocalinux, "F10"),
    ] {
        config.dictation = app;
        config.set_talk_shortcut(vec!["Ctrl".into(), key.into()]);
    }
    let press = Event::Press(pad);
    let release = Event::Release(pad, crate::ReleaseType::NoteOff);
    ui.dictation.fake_running(|| Ok(true));
    let mut first = true;
    for (app, key, asks) in [
        (Flow, K::KEY_F7, 0),
        (Handy, K::KEY_F8, 0),
        (OpenWhispr, K::KEY_F9, 1), // whether it runs
        (Vocalinux, K::KEY_F10, 1),
    ] {
        config.dictation = app;
        mappings::save_config(&path, &config).unwrap();
        ui.handy_running = || Ok(true);
        ui.script = Some(Play {
            openwhispr_owner: Some("(':1.9',)"),
            vocalinux_owner: Some("(':1.7',)"),
            ..Play::default()
        });
        if first {
            ui.run_mappings = config.mappings.clone();
            ui.reload_keyboard().unwrap();
            first = false;
        } else {
            // Another process switched the app: the old one's shortcut is never held.
            let held = ui.output.as_ref().unwrap().recorded.len();
            ui.handle_events(vec![press.clone(), release.clone()])
                .unwrap();
            assert_eq!(ui.output.as_ref().unwrap().recorded.len(), held);
            assert!(ui.notice.contains("Dictation app changed"), "{}", ui.notice);
        }
        let from = ui.output.as_ref().unwrap().recorded.len();
        ui.handle_events(vec![press.clone()]).unwrap();
        assert!(ui.notice.contains(&format!("Listening… {}", app.name())));
        ui.handle_events(vec![release.clone()]).unwrap();
        let ctrl = K::KEY_LEFTCTRL;
        let keys = &ui.output.as_ref().unwrap().recorded[from..];
        assert_eq!(keys.len(), 4, "{keys:?}");
        assert_eq!(keys[..2], [(ctrl, true), (key, true)], "{}", app.name());
        assert!(keys[2..].contains(&(ctrl, false)) && keys[2..].contains(&(key, false)));
        let ran = &ui.script.as_ref().unwrap().ran;
        assert_eq!(ran.len(), asks, "{}: {ran:?}", app.name());
        assert!(ran.iter().all(|call| call.contains("GetNameOwner")));
    }
    // Not running: refused, and its shortcut goes to no window.
    for (app, says) in [
        (Handy, "Handy isn't running"),
        (OpenWhispr, "OpenWhispr isn't running"),
        (Vocalinux, "turn on External Activation"),
    ] {
        config.dictation = app;
        mappings::save_config(&path, &config).unwrap();
        ui.reload_keyboard().unwrap();
        ui.handy_running = || Ok(false);
        ui.script = Some(Play::default());
        let from = ui.output.as_ref().unwrap().recorded.len();
        ui.handle_events(vec![press.clone(), release.clone()])
            .unwrap();
        assert!(ui.notice.contains(says), "{}", ui.notice);
        assert_eq!(ui.output.as_ref().unwrap().recorded.len(), from);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

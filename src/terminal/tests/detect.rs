//! v9 ticket 18: Learn takes the joystick by its CCs in the program; Detect shows a press as
//! Configure saves it, what it does, and what competes with it.

use super::*;
use crate::ReleaseType::{ButtonUp, NoteOff};

/// Stored Program 1 of the recorded MPK Mini MK3: its joystick sends CC80 (X) and CC81 (Y).
fn stick_program() -> (mappings::Context, crate::feedback::Payload) {
    let capture = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/testdata/mpk-mini3-programs.hex"
    ));
    let line = (capture.lines().filter(|l| !l.starts_with('#')).nth(1)).unwrap();
    let bytes = (line.split_whitespace())
        .map(|b| u8::from_str_radix(b, 16).unwrap())
        .collect::<Vec<_>>();
    (mappings::Context::akai(0), bytes.try_into().unwrap())
}
fn cc(id: u8) -> Control {
    Control {
        message: crate::Message::Cc,
        channel: 1,
        id,
        direction: 0,
    }
}
fn session(name: &str) -> (PathBuf, Terminal, [Control; 4]) {
    let (dir, mut ui, _ran, pads) = configure_session(name);
    let (context, payload) = stick_program();
    ui.context = context;
    ui.program_snapshot = Some(payload);
    ui.modes.context_verified = true;
    (dir, ui, pads)
}

/// The joystick on any CC is the joystick on every Learn page, and named so.
#[test]
fn learn_takes_the_joystick_by_the_programs_ccs() {
    let (context, payload) = stick_program();
    let knob = payload[0x55];
    for (id, want) in [
        (80, (false, true)),
        (81, (false, true)),
        (knob, (true, false)),
        (64, (false, false)),
    ] {
        assert_eq!(mappings::knob_or_joystick(&payload, cc(id)), want, "CC{id}");
    }
    let name = |id, direction| {
        let control = Control {
            direction,
            ..cc(id)
        };
        mappings::control_name(control, None, context, Some(&(context, payload)))
    };
    assert!(name(80, 1).starts_with("Joystick X"), "{}", name(80, 1));
    assert!(name(81, -1).starts_with("Joystick Y"), "{}", name(81, -1));

    let (dir, mut ui, _) = session("learn-stick");
    // On Learn a knob, the joystick moves the page to the joystick.
    let sweep = |id| vec![[0xb0, id, 64], [0xb0, id, 90]];
    ui.script = Some(Play {
        steps: [
            Step::Key(Key::Enter),
            Step::Midi(sweep(81)),
            Step::Key(Key::Down),
        ]
        .into(),
        ..Play::default()
    });
    assert_eq!(ui.learn_knob().unwrap(), Some(Learned::Press(cc(81))));
    // And a knob on Learn joystick moves it to the knob.
    ui.script = Some(Play {
        steps: [Step::Midi(sweep(knob)), Step::Key(Key::Down)].into(),
        ..Play::default()
    });
    assert_eq!(ui.learn_joystick().unwrap(), Some(Learned::Press(cc(knob))));
    drop(ui);
    std::fs::remove_dir_all(dir).unwrap();
}

/// "Learn a pad", then the joystick: calibrated on its own page and saved as the joystick.
#[test]
fn a_joystick_moved_on_learn_a_pad_is_saved() {
    use Key::*;
    let (dir, _ui, _) = session("save-stick");
    let path = dir.join("mappings.tsv");
    mappings::save(&path, &[]).unwrap();
    let (context, payload) = stick_program();
    let input = mappings::Input::Joystick {
        center: 64,
        min: 0,
        max: 127,
        deadzone: 20,
        hysteresis: 5,
    };
    let up = Control {
        direction: 1,
        ..cc(81)
    };
    let mut keys = vec![Enter, Enter, Enter, Enter, Space, Enter];
    keys.extend(std::iter::repeat_n(Down, 7));
    keys.extend([Enter, Enter, Enter, Enter, Tab, Tab, Enter]);
    let mut ui = Script {
        keys: keys.into(),
        pads: [cc(81)].into(),
        motions: [(up, input, "Joystick Up".to_string())].into(),
        context,
        program: Some((context, payload)),
        ..Default::default()
    };
    let mut current = Vec::new();
    configure(&mut ui, &path, &mut current).unwrap();
    let saved = mappings::load(&path).unwrap();
    assert_eq!((saved[0].control, saved[0].input), (up, input));
    std::fs::remove_dir_all(dir).unwrap();
}

/// Detect names a press as Configure saves it: how hard, its layer, its gesture; then what it does
/// and what waits or wins against it.
#[test]
fn detect_shows_the_press_and_what_competes() {
    let (dir, mut ui, pads) = session("detect-press");
    stand_in(&mut ui);
    ui.context = mappings::Context::akai(0);
    ui.modes.context_verified = true;
    let clock = stop_clock(&mut ui);
    let (a, b, lb) = (Control::button(0), Control::button(1), Control::button(4));
    let mut config = mappings::load_config(&ui.path).unwrap();
    let on = |control, keys: &str, layer| {
        let mut mapping = Mapping::new(control, keys, "tap").unwrap();
        mapping.context = mappings::Context::xbox(1, layer);
        mapping
    };
    let hold = |c| crate::gamepad::with_press(c, crate::gamepad::Press::Hold);
    config.mappings.extend([
        on(a, "F1", 1),
        on(hold(a), "F2", 1),
        on(a, "F3", 2),
        on(crate::gamepad::button_combo(a, b).unwrap(), "F4", 1),
    ]);
    mappings::save_config(&ui.path, &config).unwrap();
    ui.suspend(ModeCause::Opened(Page::Detect)).unwrap();
    ui.speed = Some(ui.speed_devices());
    assert!(ui.press_lines().is_empty());
    let lines = |ui: &Terminal| ui.press_lines().join("\n");

    // A tap on layer 1: F1, and the hold and the combo that compete.
    ui.handle_events(vec![Event::Press(a)]).unwrap();
    clock.advance(Duration::from_millis(50));
    ui.handle_events(vec![Event::Release(a, ButtonUp)]).unwrap();
    let said = lines(&ui);
    assert!(
        said.contains("layer 1 · tap") && said.contains("Fires: F1"),
        "{said}"
    );
    assert!(
        said.contains("its hold") && said.contains("does F2"),
        "{said}"
    );
    assert!(said.contains("does F4"), "{said}");
    clock.advance(Duration::from_secs(2));

    // Held past the hold time.
    ui.handle_events(vec![Event::Press(a)]).unwrap();
    clock.advance(Duration::from_secs(2));
    let said = lines(&ui);
    assert!(
        said.contains("layer 1 · hold") && said.contains("Fires: F2"),
        "{said}"
    );
    ui.handle_events(vec![Event::Release(a, ButtonUp)]).unwrap();
    clock.advance(Duration::from_secs(2));

    // LB held: layer 2.
    ui.handle_events(vec![Event::Press(lb)]).unwrap();
    clock.advance(Duration::from_secs(1));
    ui.handle_events(vec![Event::Press(a)]).unwrap();
    clock.advance(Duration::from_millis(50));
    ui.handle_events(vec![Event::Release(a, ButtonUp)]).unwrap();
    let said = lines(&ui);
    assert!(
        said.contains("layer 2 (LB held)") && said.contains("Fires: F3"),
        "{said}"
    );
    ui.handle_events(vec![Event::Release(lb, ButtonUp)])
        .unwrap();
    clock.advance(Duration::from_secs(2));

    // Two together are the combo; twice in a row is the double-tap.
    ui.handle_events(vec![Event::Press(a)]).unwrap();
    ui.handle_events(vec![Event::Press(b)]).unwrap();
    let said = lines(&ui);
    assert!(said.contains("Fires: F4"), "{said}");
    ui.handle_events(vec![Event::Release(a, ButtonUp)]).unwrap();
    ui.handle_events(vec![Event::Release(b, ButtonUp)]).unwrap();
    clock.advance(Duration::from_secs(2));
    for _ in 0..2 {
        ui.handle_events(vec![Event::Press(b)]).unwrap();
        clock.advance(Duration::from_millis(40));
        ui.handle_events(vec![Event::Release(b, ButtonUp)]).unwrap();
        clock.advance(Duration::from_millis(40));
    }
    let said = lines(&ui);
    assert!(said.contains("double-tap"), "{said}");

    // A pad, by how hard it was hit; a profile that wins over Default.
    let mut own = Mapping::new(pads[1], "F9", "tap").unwrap();
    own.context = mappings::Context::akai(0);
    let profile = mappings::Profile {
        name: "Editor".into(),
        apps: vec!["org.gnome.TextEditor".into()],
        mappings: vec![own.clone()],
    };
    let mut config = mappings::load_config(&ui.path).unwrap();
    for mapping in &mut config.mappings[..4] {
        mapping.context = mappings::Context::akai(0);
    }
    config.profiles.push(profile);
    mappings::save_config(&ui.path, &config).unwrap();
    ui.profile = Some("Editor".into());
    ui.run_mappings = vec![own];
    ui.hard_level = 100;
    let packet = [0x90 | (pads[1].channel - 1), pads[1].id, 120];
    let event = ui.detector.observe(packet).unwrap();
    ui.handle_events(vec![event]).unwrap();
    ui.handle_events(vec![Event::Release(pads[1], NoteOff)])
        .unwrap();
    let said = lines(&ui);
    assert!(said.contains("hard (hit 120, hard from 100)"), "{said}");
    assert!(
        said.contains("Fires: F9") && said.contains("profile Editor"),
        "{said}"
    );
    assert!(
        said.contains("Default does Down; profile Editor wins"),
        "{said}"
    );

    // Off Detect nothing is kept.
    ui.speed = None;
    ui.detected_press = Default::default();
    ui.handle_events(vec![Event::Press(a)]).unwrap();
    assert!(ui.press_lines().is_empty());
    drop(ui);
    std::fs::remove_dir_all(dir).unwrap();
}

/// The joystick and knobs show their direction and step; a CC both send is a warning.
#[test]
fn detect_shows_a_movements_direction_and_step() {
    let (dir, mut ui, _) = session("detect-moved");
    let (context, payload) = stick_program();
    let knob = payload[0x55];
    let mut volume = Mapping::new_action(
        Control {
            direction: 1,
            ..cc(knob)
        },
        mappings::Input::Knob { step: 4 },
        crate::actions::Action::Volume { up: true, step: 5 },
    )
    .unwrap();
    volume.context = context;
    ui.run_mappings = vec![volume];
    ui.suspend(ModeCause::Opened(Page::Detect)).unwrap();
    ui.speed = Some(ui.speed_devices());
    for value in [10, 14] {
        ui.midi_in([0xb0, knob, value]).unwrap();
    }
    let said = ui.press_lines().join("\n");
    assert!(said.contains("10 → 14 (+4) · fires every 4"), "{said}");
    assert!(said.contains("volume up 5%"), "{said}");
    ui.midi_in([0xb0, knob, 12]).unwrap();
    let said = ui.press_lines().join("\n");
    assert!(
        said.contains("(-2)") && said.contains("Fires: nothing"),
        "{said}"
    );
    ui.midi_in([0xb0, 81, 100]).unwrap();
    let said = ui.press_lines().join("\n");
    assert!(said.contains("Moved: Joystick Y"), "{said}");
    let view = ui.detection_view((120, 40), true);
    assert!(view.contains("Joystick Y · CC 81: 100"), "{view}");
    assert!(
        !view.contains("Joystick X: –"),
        "it never bends here\n{view}"
    );
    // Program 2 sends CC1 from knob 1 and the joystick.
    let (context, payload) = recorded_program();
    (ui.context, ui.program_snapshot) = (context, Some(payload));
    let mut both = Mapping::new(
        Control {
            direction: 1,
            ..cc(1)
        },
        "F5",
        "hold",
    )
    .unwrap();
    both.context = context;
    both.input = one_of_each_kind()[3].1.as_ref().unwrap().1;
    ui.run_mappings = vec![both];
    ui.midi_in([0xb0, 1, 120]).unwrap();
    let said = ui.press_lines().join("\n");
    assert!(
        said.contains("a knob and the joystick both send this"),
        "{said}"
    );
    drop(ui);
    std::fs::remove_dir_all(dir).unwrap();
}

/// What Detect says fires is what a run fires: a one-second hold, two buttons with nothing on them
/// together, a hard hit held on, a button device's key, a pedal, the joystick's middle.
#[test]
fn detect_fires_what_a_run_would() {
    let (dir, mut ui, pads) = session("detect-as-run");
    stand_in(&mut ui);
    let clock = stop_clock(&mut ui);
    let (a, b) = (Control::button(0), Control::button(1));
    let key = Control {
        message: crate::Message::Key(79),
        channel: 1,
        id: 0,
        direction: 0,
    };
    let on = |control, keys: &str, context| {
        let mut mapping = Mapping::new(control, keys, "tap").unwrap();
        mapping.context = context;
        mapping
    };
    let xbox = mappings::Context::xbox(1, 1);
    let mut risky = on(a, "F1", xbox);
    risky.risky = true;
    let hold = crate::gamepad::with_press(b, crate::gamepad::Press::Hold);
    let mut config = mappings::load_config(&ui.path).unwrap();
    config.button_devices = vec![vibeconsole_core::button_devices::Identity {
        name: "Numpad".into(),
        bus: 3,
        vendor: 1,
        product: 2,
        serial: None,
    }];
    config.mappings.extend([
        risky,
        on(b, "F2", xbox),
        on(hold, "F3", xbox),
        on(key, "F4", mappings::Context::Buttons),
    ]);
    mappings::save_config(&ui.path, &config).unwrap();
    let akai = mappings::Context::akai(0);
    let mut up = on(
        Control {
            direction: 1,
            ..cc(81)
        },
        "F7",
        akai,
    );
    up.input = mappings::Input::Joystick {
        center: 64,
        min: 0,
        max: 127,
        deadzone: 20,
        hysteresis: 5,
    };
    ui.run_mappings = vec![
        on(pads[1], "F5", akai),
        on(vibeconsole_core::hard_press(pads[1]), "F6", akai),
        up,
    ];
    ui.hard_level = 100;
    ui.suspend(ModeCause::Opened(Page::Detect)).unwrap();
    ui.speed = Some(ui.speed_devices());
    let press = |ui: &mut Terminal, control| ui.handle_events(vec![Event::Press(control)]).unwrap();
    let release = |ui: &mut Terminal, control| {
        ui.handle_events(vec![Event::Release(control, ButtonUp)])
            .unwrap();
    };
    let says = |ui: &Terminal, want: &str| {
        let said = ui.press_lines().join("\n");
        assert!(said.contains(want), "{want}: {said}");
    };
    press(&mut ui, a);
    says(&ui, "Fires: only after a one-second hold: F1");
    clock.advance(Duration::from_millis(1100));
    says(&ui, "Fires: F1");
    release(&mut ui, a);
    clock.advance(Duration::from_secs(2));
    press(&mut ui, a);
    press(&mut ui, b);
    says(&ui, "nothing is on the two together");
    says(&ui, "F2");
    release(&mut ui, a);
    release(&mut ui, b);
    clock.advance(Duration::from_secs(2));
    // A hold that fired, then a quick press: a new press, no double-tap.
    press(&mut ui, b);
    clock.advance(Duration::from_secs(1));
    release(&mut ui, b);
    clock.advance(Duration::from_millis(40));
    press(&mut ui, b);
    says(&ui, "layer 1 · tap");
    release(&mut ui, b);
    press(&mut ui, key);
    says(&ui, "Fires: F4");
    release(&mut ui, key);
    let note = |velocity| [0x90 | (pads[1].channel - 1), pads[1].id, velocity];
    ui.midi_in(note(120)).unwrap();
    clock.advance(Duration::from_secs(2));
    says(&ui, "Fires: F6");
    ui.midi_in(note(0)).unwrap();
    for (value, want) in [
        (100, "Fires: F7"),
        (70, "inside its neutral zone"),
        (64, "inside its neutral zone"),
        (10, "only its other direction is mapped"),
    ] {
        ui.midi_in([0xb0, 81, value]).unwrap();
        says(&ui, want);
    }
    drop(ui);
    std::fs::remove_dir_all(dir).unwrap();
}

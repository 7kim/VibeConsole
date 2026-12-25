//! Hunt B1–B7: transitions drop queued input, observe releases, and name a failed value write.

use super::*;
use crate::feedback::ProgramObservation::Detected;
use vibeconsole_core::key::Key as K;

const SHIFT_ON: [u8; 3] = [0x99, 39, 60];
const SHIFT_OFF: [u8; 3] = [0x89, 39, 0];
const DOWN_ON: [u8; 3] = [0x99, 37, 60];
const DOWN_OFF: [u8; 3] = [0x89, 37, 0];
const PROGRAM_CHANGE: [u8; 3] = [0xc0, 0, 0];

fn keys(ui: &Terminal) -> Vec<(K, bool)> {
    ui.output.as_ref().unwrap().recorded.clone()
}

fn downs(ui: &Terminal, key: K) -> usize {
    keys(ui)
        .iter()
        .filter(|&&(k, down)| k == key && down)
        .count()
}

fn program(slot: u8) -> crate::feedback::ProgramObservation {
    Detected {
        context: Some(slot),
        payload: [slot; 245],
        names: (1..=8).map(|n| format!("Program {n}")).collect(),
    }
}

fn map_xbox(ui: &mut Terminal, button: Control, key: &str, behavior: &str) {
    let path = ui.path.clone();
    let mut config = mappings::load_config(&path).unwrap();
    let mut mapped = Mapping::new(button, key, behavior).unwrap();
    mapped.context = mappings::Context::xbox(1, 1);
    config.mappings.push(mapped);
    mappings::save_config(&path, &config).unwrap();
    stand_in(ui);
}

/// B1: Release all while running must observe a queued note-off, so the next press fires.
#[test]
fn release_all_observes_a_queued_note_off_so_the_next_press_fires() {
    let (dir, mut ui, _ran, _) = configure_session("b1-release-note-off");
    ui.modes.context_verified = true;
    let (input, midi) = midi::Input::fake();
    ui.input = Some(input);
    midi.send(SHIFT_ON);
    ui.tick().unwrap();
    assert_eq!(downs(&ui, K::KEY_LEFTSHIFT), 1, "held");
    midi.send(SHIFT_OFF);
    ui.release_all(ModeCause::ReleaseAll).unwrap();
    ui.tick().unwrap();
    midi.send(SHIFT_ON);
    ui.tick().unwrap();
    assert_eq!(
        downs(&ui, K::KEY_LEFTSHIFT),
        2,
        "the next press fires after the queued note-off: {:?}",
        keys(&ui)
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// B2: Pause must drop an unread Xbox press even if Resume happens before a paused tick.
#[test]
fn pause_drops_an_unread_xbox_press_before_resume() {
    let (dir, mut ui, _ran, _) = configure_session("b2-pause-xbox");
    let a = Control::button(0);
    map_xbox(&mut ui, a, "F5", "tap");
    ui.modes.context_verified = true;
    ui.at_menu = true;
    let clock = stop_clock(&mut ui);
    clock.advance(Duration::from_millis(1));
    ui.gamepad.as_mut().unwrap().stand_in_button(a, true);
    ui.pause(PauseCause::PauseCommand).unwrap();
    resume(&mut ui);
    ui.tick().unwrap();
    assert_eq!(
        downs(&ui, K::KEY_F5),
        0,
        "the press queued before pause never fires: {:?}",
        keys(&ui)
    );
    clock.advance(Duration::from_millis(1));
    xbox(&mut ui, a, false);
    xbox(&mut ui, a, true);
    assert_eq!(downs(&ui, K::KEY_F5), 1, "the next press fires");
    std::fs::remove_dir_all(dir).unwrap();
}

/// B3: View+Menu resume must not fire a press made while paused.
#[test]
fn combo_resume_does_not_fire_a_press_made_while_paused() {
    let (dir, mut ui, _ran, _) = configure_session("b3-combo-resume");
    let a = Control::button(0);
    map_xbox(&mut ui, a, "F5", "tap");
    ui.modes.context_verified = true;
    ui.at_menu = true;
    let clock = stop_clock(&mut ui);
    ui.pause(PauseCause::PauseCommand).unwrap();
    clock.advance(Duration::from_millis(1));
    ui.gamepad.as_mut().unwrap().stand_in_button(a, true);
    ui.combo_resume = true;
    ui.tick().unwrap();
    assert!(!ui.modes.suspended, "resumed: {}", ui.error);
    assert_eq!(
        downs(&ui, K::KEY_F5),
        0,
        "a press made while paused never fires: {:?}",
        keys(&ui)
    );
    clock.advance(Duration::from_millis(1));
    xbox(&mut ui, a, false);
    xbox(&mut ui, a, true);
    assert_eq!(downs(&ui, K::KEY_F5), 1, "the next press fires");
    std::fs::remove_dir_all(dir).unwrap();
}

/// B4: An unread LB tap across Release all must not fire LB's mapping.
#[test]
fn release_all_drops_an_unread_layer_button_tap() {
    let (dir, mut ui, _ran, _) = configure_session("b4-lb-tap");
    let lb = Control::button(4);
    map_xbox(&mut ui, lb, "F5", "tap");
    ui.modes.context_verified = true;
    let clock = stop_clock(&mut ui);
    clock.advance(Duration::from_millis(1));
    let pad = ui.gamepad.as_mut().unwrap();
    pad.stand_in_button(lb, true);
    pad.stand_in_button(lb, false);
    ui.release_all(ModeCause::ReleaseAll).unwrap();
    ui.tick().unwrap();
    assert_eq!(
        downs(&ui, K::KEY_F5),
        0,
        "the unread LB tap never fires: {:?}",
        keys(&ui)
    );
    clock.advance(Duration::from_millis(1));
    xbox(&mut ui, lb, true);
    xbox(&mut ui, lb, false);
    assert_eq!(downs(&ui, K::KEY_F5), 1, "the next tap fires");
    std::fs::remove_dir_all(dir).unwrap();
}

/// B5: Configure detection must observe a note-off queued after a kept Program Change.
#[test]
fn configure_detection_observes_a_note_off_after_program_change() {
    let (dir, mut ui, _ran, _) = configure_session("b5-detect-note-off");
    ui.modes.context_verified = true;
    ui.modes.enter(&RunMode::Configuring, true);
    let (input, midi) = midi::Input::fake();
    ui.input = Some(input);
    // Down, not Shift: Configure holds a lone Shift back from the keyboard (ticket 112).
    midi.send(DOWN_ON);
    ui.tick().unwrap();
    midi.send(DOWN_OFF);
    ui.tick().unwrap();
    assert_eq!(downs(&ui, K::KEY_DOWN), 1, "tapped in Configure");
    midi.send(DOWN_ON);
    ui.tick().unwrap();
    midi.send(PROGRAM_CHANGE);
    midi.send(DOWN_OFF);
    ui.observe_program(program(0)).unwrap();
    ui.resume_configure().unwrap();
    ui.tick().unwrap();
    midi.send(DOWN_ON);
    ui.tick().unwrap();
    assert_eq!(
        downs(&ui, K::KEY_DOWN),
        3,
        "the next press fires after detection dropped the note-off: {:?}",
        keys(&ui)
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// B6: A layer change must drop a pad press queued before it.
#[test]
fn a_layer_change_drops_a_queued_pad_press() {
    let (dir, mut ui, _ran, _) = configure_session("b6-layer-queued");
    ui.modes.context_verified = true;
    stand_in(&mut ui);
    let (input, midi) = midi::Input::fake();
    ui.input = Some(input);
    midi.send(DOWN_ON);
    ui.set_layer(2).unwrap();
    ui.tick().unwrap();
    assert_eq!(ui.layer, 2);
    assert_eq!(
        downs(&ui, K::KEY_DOWN),
        0,
        "the press queued before the layer change never fires: {:?}",
        keys(&ui)
    );
    midi.send(DOWN_OFF);
    midi.send(DOWN_ON);
    ui.tick().unwrap();
    assert_eq!(downs(&ui, K::KEY_DOWN), 1, "the next press fires");
    std::fs::remove_dir_all(dir).unwrap();
}

/// B7: A failed value-knob write names its stage.
#[test]
fn a_failed_value_knob_write_names_its_stage() {
    let (dir, mut ui, _ran, _) = configure_session("b7-value-stage");
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let path = home.join("value");
    std::fs::create_dir(&path).unwrap();
    ui.lookup_home = Some(home);
    ui.dialed(crate::motion::Dialed::Write(
        path.to_string_lossy().into_owned(),
        "0.42\n".into(),
    ));
    assert!(
        ui.error.contains("file I/O"),
        "shown error names its stage: {}",
        ui.error
    );
    assert!(
        ui.error.contains("Value not written"),
        "still names the value write: {}",
        ui.error
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// v9 ticket 128: LB and a button read in one go: the button fires on LB's layer.
#[test]
fn a_quick_layer_chord_read_in_one_go_still_fires() {
    let (dir, mut ui, _ran, _) = configure_session("layer-chord");
    let (lb, a) = (Control::button(4), Control::button(0));
    let path = ui.path.clone();
    let mut config = mappings::load_config(&path).unwrap();
    let mut mapped = Mapping::new(a, "F5", "tap").unwrap();
    mapped.context = mappings::Context::xbox(1, 2);
    config.mappings.push(mapped);
    mappings::save_config(&path, &config).unwrap();
    stand_in(&mut ui);
    ui.modes.context_verified = true;
    let clock = stop_clock(&mut ui);
    clock.advance(Duration::from_millis(1));
    ui.gamepad.as_mut().unwrap().stand_in_button(lb, true);
    clock.advance(Duration::from_millis(15));
    ui.gamepad.as_mut().unwrap().stand_in_button(a, true);
    ui.tick().unwrap();
    ui.tick().unwrap();
    assert_eq!(ui.layer, 2);
    assert_eq!(downs(&ui, K::KEY_F5), 1, "{:?}", keys(&ui));
    std::fs::remove_dir_all(dir).unwrap();
}

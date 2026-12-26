//! Hunt B1–B7, C1–C4, E1, F1 and G1: transitions drop queued input, observe releases, keep a
//! Program Change for the next tick, and name a failed or refused value write.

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
    ui.modes.verify_context(true);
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
    ui.modes.verify_context(true);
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
    ui.modes.verify_context(true);
    ui.at_menu = true;
    let clock = stop_clock(&mut ui);
    ui.pause(PauseCause::PauseCommand).unwrap();
    clock.advance(Duration::from_millis(1));
    ui.gamepad.as_mut().unwrap().stand_in_button(a, true);
    ui.combo_resume = true;
    ui.tick().unwrap();
    assert!(!ui.modes.suspended(), "resumed: {}", ui.error);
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
    ui.modes.verify_context(true);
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

/// F1: `/prog-select` must observe a note-off queued while the stored program is loaded,
/// so the next press fires. The hardware select is stubbed: no controller write.
#[test]
fn prog_select_observes_a_note_off_so_the_next_press_fires() {
    let (dir, mut ui, _ran, _) = configure_session("f1-prog-select-note-off");
    ui.modes.verify_context(true);
    let (input, midi) = midi::Input::fake();
    ui.input = Some(input);
    midi.send(SHIFT_ON);
    ui.tick().unwrap();
    assert_eq!(downs(&ui, K::KEY_LEFTSHIFT), 1, "held");
    let (_, snapshot) = recorded_program();
    ui.script = Some(Play {
        steps: [Key::Enter].map(Step::Key).into(),
        select_snapshot: Some(snapshot),
        select_midi: Some(midi.clone()),
        select_during: vec![SHIFT_OFF],
        ..Play::default()
    });
    let current = mappings::load_config(&ui.path).unwrap().mappings;
    ui.select_program(&current).unwrap();
    assert!(
        ui.output.as_ref().unwrap().keyboard.running(),
        "output running after select: {}",
        ui.error
    );
    midi.send(SHIFT_ON);
    ui.tick().unwrap();
    assert_eq!(
        downs(&ui, K::KEY_LEFTSHIFT),
        2,
        "the next press fires after the note-off during select: {:?}",
        keys(&ui)
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// G1: a Program Change queued while `/prog-select` loads a stored program is kept for the
/// next tick, so the session does not stay verified. The hardware select is stubbed: no
/// controller write.
#[test]
fn prog_select_keeps_a_program_change_queued_during_select() {
    let (dir, mut ui, _ran, _) = configure_session("g1-prog-select-pc");
    ui.modes.verify_context(true);
    ui.follow_programs = true;
    let (input, midi) = midi::Input::fake();
    ui.input = Some(input);
    midi.send(SHIFT_ON);
    ui.tick().unwrap();
    assert_eq!(downs(&ui, K::KEY_LEFTSHIFT), 1, "held");
    let (_, snapshot) = recorded_program();
    ui.script = Some(Play {
        steps: [Key::Enter].map(Step::Key).into(),
        select_snapshot: Some(snapshot),
        select_midi: Some(midi.clone()),
        select_during: vec![PROGRAM_CHANGE, SHIFT_OFF],
        ..Play::default()
    });
    let current = mappings::load_config(&ui.path).unwrap().mappings;
    ui.select_program(&current).unwrap();
    ui.tick().unwrap();
    assert!(
        !ui.modes.context_verified(),
        "the Program Change during select unverifies: {}",
        ui.error
    );
    assert_eq!(
        downs(&ui, K::KEY_DOWN),
        0,
        "a pad does not fire after the Program Change: {:?}",
        keys(&ui)
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// G1 and F1 together: a Program Change then a note-off during `/prog-select`. The Program
/// Change is kept, and the note-off is still observed so the next press fires.
#[test]
fn prog_select_keeps_a_program_change_and_observes_the_note_off_after_it() {
    let (dir, mut ui, _ran, _) = configure_session("g1-prog-select-pc-off");
    ui.modes.verify_context(true);
    let (input, midi) = midi::Input::fake();
    ui.input = Some(input);
    midi.send(SHIFT_ON);
    ui.tick().unwrap();
    assert_eq!(downs(&ui, K::KEY_LEFTSHIFT), 1, "held");
    let (_, snapshot) = recorded_program();
    ui.script = Some(Play {
        steps: [Key::Enter].map(Step::Key).into(),
        select_snapshot: Some(snapshot),
        select_midi: Some(midi.clone()),
        select_during: vec![PROGRAM_CHANGE, SHIFT_OFF],
        ..Play::default()
    });
    let current = mappings::load_config(&ui.path).unwrap().mappings;
    ui.select_program(&current).unwrap();
    ui.tick().unwrap();
    assert!(
        !ui.modes.context_verified(),
        "the Program Change during select unverifies: {}",
        ui.error
    );
    ui.modes.verify_context(true);
    ui.output.as_mut().unwrap().keyboard.resume();
    midi.send(SHIFT_ON);
    ui.tick().unwrap();
    assert_eq!(
        downs(&ui, K::KEY_LEFTSHIFT),
        2,
        "the next Shift press fires after the note-off during select: {:?}",
        keys(&ui)
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// G1: `program_connection` (Learn relative, Rename, `/prog-select`) must not drop a Program
/// Change that the transition drain kept.
#[test]
fn program_connection_keeps_a_drained_program_change() {
    let (dir, mut ui, _ran, _) = configure_session("g1-program-connection-pc");
    ui.modes.verify_context(true);
    let (input, midi) = midi::Input::fake();
    ui.input = Some(input);
    midi.send(PROGRAM_CHANGE);
    ui.program_connection(ModeCause::Opened(Page::Learn))
        .unwrap();
    assert!(
        ui.modes.context_verified(),
        "the connection itself leaves the program verified"
    );
    ui.tick().unwrap();
    assert!(
        !ui.modes.context_verified(),
        "the kept Program Change unverifies on the next tick: {}",
        ui.error
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// A MIDI read error during `/prog-select` still fails the select, as before G1 kept a
/// Program Change. The session must not go on to verify.
#[test]
fn prog_select_fails_when_midi_read_fails_during_select() {
    let (dir, mut ui, _ran, _) = configure_session("g1-prog-select-read-error");
    ui.modes.verify_context(true);
    let (input, midi) = midi::Input::fake();
    ui.input = Some(input);
    drop(midi);
    let (_, snapshot) = recorded_program();
    ui.script = Some(Play {
        steps: [Key::Enter].map(Step::Key).into(),
        select_snapshot: Some(snapshot),
        ..Play::default()
    });
    let current = mappings::load_config(&ui.path).unwrap().mappings;
    let error = ui.select_program(&current).unwrap_err().to_string();
    assert!(
        error.contains("MIDI input"),
        "the select names the failed read: {error}"
    );
    assert!(
        !ui.modes.context_verified(),
        "a failed read does not leave the program verified: {}",
        ui.error
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// `program_connection` restores a kept Program Change, and drops a kept read error so a
/// successful reopen is not treated as a lost device on the next tick.
#[test]
fn program_connection_drops_a_kept_read_error() {
    let (dir, mut ui, _ran, _) = configure_session("g1-program-connection-error");
    ui.modes.verify_context(true);
    let (input, _midi) = midi::Input::fake();
    ui.input = Some(input);
    ui.kept_midi = Some(Err("MIDI input: gone".into()));
    ui.program_connection(ModeCause::Opened(Page::Learn))
        .unwrap();
    assert!(
        ui.kept_midi.is_none(),
        "a kept read error is not restored across reconnect"
    );
    ui.tick().unwrap();
    assert!(
        ui.modes.context_verified(),
        "the reopen stays verified: {}",
        ui.error
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// B5: Configure detection must observe a note-off queued after a kept Program Change.
#[test]
fn configure_detection_observes_a_note_off_after_program_change() {
    let (dir, mut ui, _ran, _) = configure_session("b5-detect-note-off");
    ui.modes.verify_context(true);
    ui.modes.fake_enter(&RunMode::Configuring);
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
    ui.modes.verify_context(true);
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

const TALK_ON: [u8; 3] = [0x99, 36, 60];
const TALK_OFF: [u8; 3] = [0x89, 36, 0];

/// C1: Typing a saved password must drop an unread Xbox press, so it never fires after.
#[test]
fn typing_a_password_drops_an_unread_xbox_press() {
    let (dir, mut ui, _clock) = password_session("c1-password-xbox");
    press_login(&mut ui);
    xbox_taps(&mut ui, &[0, 1, 2, 3, 0, 1]);
    until_notice(&mut ui, "Saved password login: typed");
    let enters = |ui: &Terminal| downs(ui, K::KEY_ENTER);
    let typed = enters(&ui);
    let (lb, rb, a) = (Control::button(4), Control::button(5), Control::button(0));
    // One tick starts the password; later ticks wait for the store, with A unread on the
    // tick that types.
    ui.gamepad.as_mut().unwrap().stand_in_button(lb, true);
    ui.tick().unwrap();
    ui.gamepad.as_mut().unwrap().stand_in_button(rb, true);
    ui.tick().unwrap();
    assert!(ui.passwords.asking(), "the password press starts typing");
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        assert!(
            Instant::now() < deadline,
            "the password never typed: asking={} notice={}",
            ui.passwords.asking(),
            ui.notice
        );
        // Wait without ticking so the store can finish, then queue A on the typing tick.
        std::thread::sleep(Duration::from_millis(20));
        let f6 = downs(&ui, K::KEY_F6);
        ui.gamepad.as_mut().unwrap().stand_in_button(a, true);
        ui.tick().unwrap();
        if enters(&ui) > typed {
            assert_eq!(
                downs(&ui, K::KEY_F6),
                f6,
                "the unread Xbox press never fires after the password: {:?}",
                keys(&ui)
            );
            break;
        }
        ui.gamepad.as_mut().unwrap().stand_in_button(a, false);
        ui.tick().unwrap();
    }
    ui.gamepad.as_mut().unwrap().stand_in_button(a, false);
    ui.gamepad.as_mut().unwrap().stand_in_button(rb, false);
    ui.gamepad.as_mut().unwrap().stand_in_button(lb, false);
    ui.tick().unwrap();
    let f6 = downs(&ui, K::KEY_F6);
    xbox(&mut ui, a, true);
    assert_eq!(downs(&ui, K::KEY_F6), f6 + 1, "the next press fires");
    std::fs::remove_dir_all(dir).unwrap();
}

/// C2: A stale Hold to talk must drain MIDI queued behind that press.
#[test]
fn a_stale_hold_to_talk_drops_a_queued_pad_press() {
    let (dir, mut ui, _ran, pads) = configure_session("c2-talk-stale");
    ui.modes.verify_context(true);
    let path = ui.path.clone();
    let mut config = mappings::load_config(&path).unwrap();
    config.mappings.retain(|m| m.control != pads[0]);
    config.mappings.push(
        Mapping::new_action(
            pads[0],
            mappings::Input::Pad,
            crate::actions::Action::HoldToTalk,
        )
        .unwrap(),
    );
    config.flow_shortcut = vec!["Ctrl".into(), "Shift".into()];
    mappings::save_config(&path, &config).unwrap();
    ui.dictation.fake_running(|| Ok(true));
    ui.run_mappings = ui.context_mappings(&config.mappings);
    ui.reload_keyboard().unwrap();
    config.flow_shortcut.clear();
    mappings::save_config(&path, &config).unwrap();
    let (input, midi) = midi::Input::fake();
    ui.input = Some(input);
    midi.send(TALK_ON);
    midi.send(DOWN_ON);
    ui.tick().unwrap();
    assert!(ui.notice.contains("Dictation app changed"), "{}", ui.notice);
    assert_eq!(
        downs(&ui, K::KEY_DOWN),
        0,
        "the press queued behind stale Hold to talk never fires: {:?}",
        keys(&ui)
    );
    midi.send(TALK_OFF);
    midi.send(DOWN_OFF);
    midi.send(DOWN_ON);
    ui.tick().unwrap();
    assert_eq!(downs(&ui, K::KEY_DOWN), 1, "the next press fires");
    std::fs::remove_dir_all(dir).unwrap();
}

/// C3: Using up a single-use prompt must drop a pad press queued before the reload.
#[test]
fn using_up_a_single_use_prompt_drops_a_queued_pad_press() {
    use crate::actions::Target;
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let next = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "vibeconsole-c3-use-up-{}-{next}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("prompts")).unwrap();
    std::fs::create_dir_all(dir.join("run")).unwrap();
    std::fs::write(dir.join("prompts/once"), "Once.\n").unwrap();
    let path = dir.join("mappings.tsv");
    let down = Control::from_note(10, 37).unwrap();
    let config = mappings::Config {
        agents: vec![mappings::Agent::new("claude", "claude", "claude").unwrap()],
        mappings: vec![Mapping::new(down, "Down", "tap").unwrap()],
        single_use: vec!["once".into()],
        ..mappings::Config::default()
    };
    mappings::save_config(&path, &config).unwrap();
    let mut ui = Terminal::open_mode(&path, true).unwrap();
    ui.lookup_home = Some(dir.clone());
    ui.modes.verify_context(true);
    ui.modes.want_run();
    ui.modes.fire();
    ui.run_mappings = ui.context_mappings(&config.mappings);
    ui.output = Some(crate::keyboard::Output::recording(&[]).unwrap());
    ui.reload_keyboard().unwrap();
    let (input, midi) = midi::Input::fake();
    ui.input = Some(input);
    midi.send(DOWN_ON);
    ui.use_up(&[("once", &Target::Agent("claude".into()))])
        .unwrap();
    ui.tick().unwrap();
    assert_eq!(
        downs(&ui, K::KEY_DOWN),
        0,
        "the press queued before the single-use reload never fires: {:?}",
        keys(&ui)
    );
    midi.send(DOWN_OFF);
    midi.send(DOWN_ON);
    ui.tick().unwrap();
    assert_eq!(downs(&ui, K::KEY_DOWN), 1, "the next press fires");
    std::fs::remove_dir_all(dir).unwrap();
}

/// C4: A refused value-knob path names its stage.
#[test]
fn a_refused_value_knob_path_names_its_stage() {
    let (dir, mut ui, _ran, _) = configure_session("c4-value-refuse");
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    ui.lookup_home = Some(home);
    ui.dialed(crate::motion::Dialed::Write(
        "/etc/passwd".into(),
        "0.42\n".into(),
    ));
    assert!(
        ui.error.contains("validation"),
        "shown error names its stage: {}",
        ui.error
    );
    assert!(
        ui.error.contains("Value not written"),
        "still names the value write: {}",
        ui.error
    );
    assert!(
        ui.error.contains("outside your home folder"),
        "still names the refuse: {}",
        ui.error
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// E1: A keyboard reload is a mapping-set transition, so a pad press queued before it
/// never fires. A press queued after Release all (as Answer mode's window switch can)
/// is dropped too.
#[test]
fn a_reload_drops_a_queued_pad_press() {
    let (dir, mut ui, _ran, _) = configure_session("e1-reload-queued");
    ui.modes.verify_context(true);
    let (input, midi) = midi::Input::fake();
    ui.input = Some(input);
    midi.send(DOWN_ON);
    ui.reload_keyboard().unwrap();
    ui.tick().unwrap();
    assert_eq!(
        downs(&ui, K::KEY_DOWN),
        0,
        "the press queued before the reload never fires: {:?}",
        keys(&ui)
    );
    midi.send(DOWN_OFF);
    midi.send(DOWN_ON);
    ui.tick().unwrap();
    assert_eq!(downs(&ui, K::KEY_DOWN), 1, "the next press fires");
    ui.release_all(ModeCause::ReleaseAll).unwrap();
    midi.send(DOWN_OFF);
    midi.send(DOWN_ON);
    ui.reload_keyboard().unwrap();
    ui.tick().unwrap();
    assert_eq!(
        downs(&ui, K::KEY_DOWN),
        1,
        "a press queued after Release all and before the reload never fires: {:?}",
        keys(&ui)
    );
    midi.send(DOWN_OFF);
    midi.send(DOWN_ON);
    ui.tick().unwrap();
    assert_eq!(downs(&ui, K::KEY_DOWN), 2, "the next press fires");
    std::fs::remove_dir_all(dir).unwrap();
}

/// E1: An unread Xbox press queued before a reload never fires.
#[test]
fn a_reload_drops_an_unread_xbox_press() {
    let (dir, mut ui, _ran, _) = configure_session("e1-reload-xbox");
    let a = Control::button(0);
    map_xbox(&mut ui, a, "F5", "tap");
    ui.modes.verify_context(true);
    let clock = stop_clock(&mut ui);
    clock.advance(Duration::from_millis(1));
    ui.gamepad.as_mut().unwrap().stand_in_button(a, true);
    ui.reload_keyboard().unwrap();
    ui.tick().unwrap();
    assert_eq!(
        downs(&ui, K::KEY_F5),
        0,
        "the unread Xbox press never fires: {:?}",
        keys(&ui)
    );
    clock.advance(Duration::from_millis(1));
    xbox(&mut ui, a, false);
    xbox(&mut ui, a, true);
    assert_eq!(downs(&ui, K::KEY_F5), 1, "the next press fires");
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
    ui.modes.verify_context(true);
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

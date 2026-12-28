//! v9 ticket 12: one way to change mode, Practice, and a crash's cleanup.

use super::*;
use crate::feedback::ProgramObservation::{Changed, Detected};
use vibeconsole_core::key::Key as K;

const HELD: [(K, bool); 1] = [(K::KEY_LEFTSHIFT, true)];
const LET_GO: [(K, bool); 2] = [(K::KEY_LEFTSHIFT, true), (K::KEY_LEFTSHIFT, false)];
const SHIFT_PAD: [u8; 3] = [0x99, 39, 60];
const DOWN_PAD: [u8; 3] = [0x99, 37, 60];

fn keys(ui: &Terminal) -> Vec<(K, bool)> {
    ui.output.as_ref().unwrap().recorded.clone()
}
fn scripted(ui: &mut Terminal, steps: impl IntoIterator<Item = Step>) {
    ui.script = Some(Play {
        steps: steps.into_iter().collect(),
        size: Some((120, 40)),
        ..Play::default()
    });
}
/// The session's own questions to the desktop (is its window extension there), never an action.
fn probes_only(ran: &[String]) -> bool {
    (ran.iter()).all(|r| {
        r.starts_with("gdbus call") && (r.contains("NameHasOwner") || r.ends_with(".Version"))
    })
}
fn program(slot: u8) -> crate::feedback::ProgramObservation {
    Detected {
        context: Some(slot),
        payload: [slot; 245],
        names: (1..=8).map(|n| format!("Program {n}")).collect(),
    }
}

#[test]
fn every_mode_is_entered_through_one_gate_and_journaled() {
    use {ModeCause::Opened, RunMode::*};
    let cause = Some(PauseCause::Combo);
    for (to, why, shown) in [
        (Paused { cause }, ModeCause::Paused, "paused (View + Menu)"),
        (
            Configuring,
            Opened(Page::Configure),
            "configuring (/configure opened)",
        ),
        (Detecting, Opened(Page::Learn), "detecting (Learn opened)"),
        (
            Practicing,
            Opened(Page::Practice),
            "practicing (/practice opened)",
        ),
        (Quitting, ModeCause::Quit, "quitting (quit)"),
    ] {
        let (dir, mut ui, _ran, _) = configure_session("one-gate");
        ui.modes.verify_context(true);
        let (input, midi) = midi::Input::fake();
        ui.input = Some(input);
        scripted(&mut ui, []);
        midi.send(SHIFT_PAD);
        ui.tick().unwrap();
        assert_eq!(keys(&ui), HELD, "{shown}");
        midi.send(DOWN_PAD);
        midi.send([0x89, 37, 0]);
        ui.transition(to.clone(), why).unwrap();
        assert_eq!(ui.mode(), to);
        assert_eq!(keys(&ui), LET_GO, "{shown}: released at once");
        assert!(
            matches!(ui.next_midi(), Ok(None)),
            "{shown}: drained at once"
        );
        let line = format!("Mode: running → {shown} | keys released: 1 | MIDI messages dropped: 2");
        assert_eq!(ui.script.as_ref().unwrap().modes.last(), Some(&line));
        std::fs::remove_dir_all(dir).unwrap();
    }
}

/// What the session wrote to the journal since the last look, without the counts.
fn journaled(ui: &mut Terminal) -> Vec<String> {
    let lines = std::mem::take(&mut ui.script.as_mut().unwrap().modes);
    (lines.iter())
        .map(|line| {
            let change = line.strip_prefix("Mode: ").unwrap();
            change.split(" | ").next().unwrap().to_owned()
        })
        .collect()
}

/// v9 ticket 125: a program change is journaled with no key held and the mode unchanged; an
/// Xbox layer or an app profile isn't, also with a key held.
#[test]
fn a_program_change_is_journaled_but_a_layer_or_profile_is_not() {
    let (dir, mut ui, _ran, _) = configure_session("cause-programs");
    let path = dir.join("mappings.tsv");
    let mut config = mappings::load_config(&path).unwrap();
    config.profiles.push(mappings::Profile {
        name: "Secret window".into(),
        apps: vec!["app".into()],
        mappings: Vec::new(),
    });
    mappings::save_config(&path, &config).unwrap();
    ui.modes.verify_context(true);
    ui.follow_programs = true;
    ui.at_menu = true;
    let (input, midi) = midi::Input::fake();
    ui.input = Some(input);
    scripted(&mut ui, []);
    ui.tick().unwrap();
    journaled(&mut ui);
    for profile in [Some("Secret window".to_owned()), None] {
        midi.send(SHIFT_PAD);
        ui.tick().unwrap();
        assert_eq!(ui.output.as_ref().unwrap().keyboard.held(), 1);
        ui.set_profile(profile).unwrap();
        ui.tick().unwrap();
        midi.send([0x89, 39, 0]);
        ui.tick().unwrap();
    }
    // Nor is a press that comes between a profile's release and its reload.
    ui.unjournaled(|ui| {
        ui.release(true)?;
        midi.send(SHIFT_PAD);
        ui.take_saved_mappings()
    })
    .unwrap();
    ui.tick().unwrap();
    midi.send([0x89, 39, 0]);
    ui.tick().unwrap();
    midi.send(SHIFT_PAD);
    ui.tick().unwrap();
    ui.set_layer(2).unwrap();
    ui.tick().unwrap();
    assert_eq!(journaled(&mut ui), [""; 0]);
    ui.set_xbox_program(3).unwrap();
    ui.tick().unwrap();
    assert_eq!(
        journaled(&mut ui),
        ["running → running (Xbox program 3 chosen)"]
    );
    ui.modes.fake_enter(&RunMode::Configuring);
    ui.tick().unwrap();
    journaled(&mut ui);
    // Seen by the Akai's watch, without a "changed" first.
    ui.observe_program(program(2)).unwrap();
    ui.journal_mode();
    ui.journal_mode();
    assert_eq!(
        journaled(&mut ui),
        ["configuring → configuring (Program 3 detected)"],
        "once"
    );
    // Two program changes in one turn: a line each.
    ui.observe_program(Changed).unwrap();
    ui.observe_program(program(4)).unwrap();
    ui.journal_mode();
    assert_eq!(
        journaled(&mut ui),
        [
            "configuring → configuring (the Akai's program changed)",
            "configuring → configuring (Program 5 detected)"
        ]
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// v9 ticket 125: a start, Resume, the device lost and back, `/detect` and the main menu's
/// screens each say why.
#[test]
fn every_change_of_a_session_says_why() {
    let (dir, mut ui, _ran, _) = configure_session("cause-session");
    let path = dir.join("mappings.tsv");
    let mut current = mappings::load_config(&path).unwrap().mappings;
    ui.modes.verify_context(true);
    ui.follow_programs = true;
    ui.at_menu = true;
    ui.modes.fake_wanted(false);
    ui.modes.fake_suspended(true);
    let (first, _midi) = midi::Input::fake();
    let (second, _midi_again) = midi::Input::fake();
    ui.input = Some(first);
    scripted(&mut ui, []);
    ui.wants_run(ModeCause::Started);
    ui.tick().unwrap();
    assert_eq!(
        journaled(&mut ui),
        ["starting → running (VibeConsole started)"]
    );
    for (command, page, mode) in [
        (0, "/configure", "configuring"),
        (7, "/detect", "detecting"),
        (PRACTICE, "/practice", "practicing"),
        (17, "Agents", "configuring"),
    ] {
        scripted(&mut ui, (0..3).map(|_| Step::Key(Key::Escape)));
        dispatch_menu(&mut ui, &path, &mut current, command).unwrap();
        ui.at_menu = true;
        ui.tick().unwrap();
        assert_eq!(
            journaled(&mut ui),
            [
                format!("running → {mode} ({page} opened)"),
                format!("{mode} → running ({page} closed)")
            ]
        );
    }
    scripted(&mut ui, []);
    ui.pause(PauseCause::PauseCommand).unwrap();
    ui.tick().unwrap();
    dispatch_menu(&mut ui, &path, &mut current, 1).unwrap();
    ui.tick().unwrap();
    assert_eq!(
        journaled(&mut ui),
        [
            "running → paused (pause command)",
            "paused (pause command) → running (Resume)"
        ]
    );
    ui.at_menu = false; // nothing opens the real port again
    ui.input_lost("MIDI input: gone".into());
    ui.journal_mode();
    ui.input = Some(second);
    ui.tick().unwrap();
    assert_eq!(
        journaled(&mut ui),
        [
            "running → reconnecting (the MIDI device was lost)",
            "reconnecting → starting (the MIDI device is back)"
        ]
    );
    ui.at_menu = true;
    ui.observe_program(program(0)).unwrap();
    ui.journal_mode();
    assert_eq!(
        journaled(&mut ui),
        ["starting → running (Program 1 detected)"]
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// Review of ticket 125: a cause is neither hidden by what follows from it nor made up.
#[test]
fn a_cause_is_never_hidden_or_wrong() {
    let (dir, mut ui, _ran, _) = configure_session("cause-review");
    // Xbox alone, no verified program: Resume and View + Menu keep their names.
    ui.follow_programs = false;
    ui.at_menu = true;
    stand_in(&mut ui);
    scripted(&mut ui, []);
    ui.pause(PauseCause::PauseCommand).unwrap();
    journaled(&mut ui);
    for why in [ModeCause::ComboResumed, ModeCause::Unlocked] {
        ui.resume_from_tick(why, PauseCause::ComboResumeFailed)
            .unwrap()
            .ok()
            .unwrap();
        ui.gamepad_only(true).unwrap();
        ui.journal_mode();
        let resumed = format!("paused (pause command) → running ({why})");
        assert_eq!(journaled(&mut ui), [resumed]);
        ui.pause(PauseCause::PauseCommand).unwrap();
        journaled(&mut ui);
    }
    // Practice left while paused isn't a new pause; a program found while paused has its line.
    scripted(&mut ui, [Step::Key(Key::Escape)]);
    ui.practise(None).unwrap();
    assert_eq!(
        journaled(&mut ui),
        [
            "paused (pause command) → practicing (/practice opened)",
            "practicing → paused (pause command) (/practice closed)"
        ]
    );
    ui.observe_program(program(1)).unwrap();
    ui.journal_mode();
    assert_eq!(
        journaled(&mut ui),
        ["paused (pause command) → paused (pause command) (Program 2 detected)"]
    );
    // The device lost inside Configure, and a program that can't be read.
    let in_configure = |ui: &mut Terminal| {
        ui.modes.want_run();
        ui.modes.verify_context(true);
        ui.modes.fake_enter(&RunMode::Configuring);
        ui.modes.fire();
        ui.journal_mode();
        journaled(ui);
    };
    in_configure(&mut ui);
    ui.input_lost("MIDI input: gone".into());
    ui.journal_mode();
    assert_eq!(
        journaled(&mut ui),
        ["configuring → configuring (the MIDI device was lost)"]
    );
    in_configure(&mut ui);
    ui.modes.fake_enter(&RunMode::Running);
    ui.modes.midi_lost = false;
    ui.journal_mode();
    journaled(&mut ui);
    ui.abandon_program(ModeCause::ProgramWatchFailed).unwrap();
    ui.program_lost().unwrap();
    ui.journal_mode();
    assert_eq!(
        journaled(&mut ui),
        ["running → starting (the Akai's program can't be read)"]
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// A pad let go, or a Program Change sent, while the gate drains is still known afterwards.
#[test]
fn a_drained_release_and_program_change_are_not_lost() {
    let (dir, mut ui, _ran, _) = configure_session("drained-release");
    ui.modes.verify_context(true);
    let (input, midi) = midi::Input::fake();
    ui.input = Some(input);
    midi.send(SHIFT_PAD);
    ui.tick().unwrap();
    midi.send([0x89, 39, 0]);
    ui.pause(PauseCause::PauseCommand).unwrap();
    resume(&mut ui);
    midi.send(SHIFT_PAD);
    ui.tick().unwrap();
    assert_eq!(keys(&ui)[2..], HELD, "the next press fires");
    midi.send([0xC0, 2, 0]);
    ui.pause(PauseCause::PauseCommand).unwrap();
    assert!(ui.modes.context_verified());
    ui.tick().unwrap();
    assert!(!ui.modes.context_verified(), "the program is unknown now");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_program_changed_on_the_akai_in_configure_keeps_configure_open() {
    let (dir, mut ui, _ran, pads) = configure_session("configure-program");
    let path = dir.join("mappings.tsv");
    let mut config = mappings::load_config(&path).unwrap();
    let mut third = Mapping::new(pads[1], "F9", "tap").unwrap();
    third.context = mappings::Context::akai(2);
    config.mappings.push(third);
    mappings::save_config(&path, &config).unwrap();
    let mut current = config.mappings;
    ui.modes.verify_context(true);
    ui.follow_programs = true;
    let mut controller = crate::feedback::Controller::fake_for_reset(Default::default());
    controller.program = Some(program(2));
    ui.controller = Some(controller);
    scripted(
        &mut ui,
        [
            Step::Key(Key::Other),
            Step::Key(Key::Other),
            tap(pads[1]),
            Step::Key(Key::Escape),
        ],
    );
    ui.configure(&path, &mut current).unwrap();
    let play = ui.script.take().unwrap();
    assert!(
        play.steps.is_empty(),
        "Configure stayed open for every step"
    );
    assert_eq!(ui.context, mappings::Context::akai(2));
    assert!(ui.modes.wanted_run() && ui.modes.context_verified());
    assert_eq!(
        keys(&ui),
        [(K::KEY_F9, true), (K::KEY_F9, false)],
        "Program 3 fires there"
    );
    // Seen as a change first: Learn waits for the new program instead of using the old one.
    ui.modes.fake_enter(&RunMode::Configuring);
    ui.observe_program(Changed).unwrap();
    assert!(ui.modes.program_pending() && !ui.modes.context_verified());
    ui.observe_program(program(4)).unwrap();
    assert!(!ui.modes.program_pending() && ui.modes.context_verified() && ui.modes.suspended());
    // A screen that holds the Akai's own port still stops.
    ui.modes.fake_enter(&RunMode::Running);
    let stopped = ui.menu_fires(Page::Settings, true, |ui| ui.observe_program(Changed));
    assert!(
        stopped
            .unwrap_err()
            .to_string()
            .contains("changed during operation")
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// A press during the detection in Configure's Learn is dropped, never saved for the old one.
#[test]
fn learn_waits_while_the_akais_program_is_detected_again() {
    let (dir, mut ui, _ran, pads) = configure_session("learn-program");
    ui.modes.verify_context(true);
    ui.follow_programs = true;
    ui.modes.fake_enter(&RunMode::Configuring);
    ui.observe_program(Changed).unwrap();
    scripted(
        &mut ui,
        [tap(pads[1]), Step::Key(Key::Other), Step::Key(Key::Escape)],
    );
    assert_eq!(ui.learn().unwrap(), None);
    let play = ui.script.take().unwrap();
    assert!(
        play.screens
            .iter()
            .any(|s| s.contains("program changed; detecting it"))
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// The fake Akai's program: octave 0, tempo 120.
const ORIGINAL: [u8; 245] = {
    let mut p = [0; 245];
    (p[0x13], p[0x1C]) = (4, 120);
    p
};
type Ram = Arc<std::sync::Mutex<[u8; 245]>>;
/// A verified fake Akai in a running session: its RAM (with the session's octave on it, if
/// `change`), its unplug switch and its MIDI.
fn with_akai(ui: &mut Terminal, change: bool) -> (Ram, Arc<AtomicBool>, midi::FakeMidi) {
    ui.modes.verify_context(true);
    let (input, midi) = midi::Input::fake();
    ui.input = Some(input);
    let ram = Arc::new(std::sync::Mutex::new(ORIGINAL));
    let lost = Arc::new(AtomicBool::new(false));
    let mut akai = crate::feedback::Controller::fake_losable(ram.clone(), lost.clone());
    let deadline = Instant::now() + Duration::from_secs(5);
    while akai.baseline.is_none() {
        akai.poll().unwrap();
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    if change {
        let octave = crate::feedback::Settings {
            octave: Some(2),
            ..Default::default()
        };
        akai.set(octave).unwrap();
        while *ram.lock().unwrap() == ORIGINAL {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
    }
    ui.controller = Some(akai);
    scripted(ui, []);
    (ram, lost, midi)
}

/// The Akai shows its own octave again, the held key is up and the journal says where.
#[test]
fn a_crash_releases_held_keys_and_restores_the_akais_lights() {
    // That `ask_crash` crashes the lights' worker is shown in core and by check-crash.py.
    for (bug, worker, lights) in [
        ("a bug", false, false),
        ("a worker's bug", true, false),
        ("the lights' bug", true, true),
    ] {
        let (dir, mut ui, _ran, _) = configure_session("crash");
        let (ram, _, midi) = with_akai(&mut ui, true);
        midi.send(SHIFT_PAD);
        let error = crash::guarded(&mut ui, |ui| {
            ui.tick()?;
            assert_eq!(keys(ui), HELD);
            if lights {
                ui.controller.as_mut().unwrap().ask_crash();
            }
            if worker {
                crash::note(&ui.crash, bug.into()); // as the panic hook does
                ui.tick()?;
                unreachable!("the tick meets it");
            }
            panic!("a bug");
        })
        .unwrap_err()
        .to_string();
        let says = "held keys released, the Akai's lights restored and read back";
        assert!(
            error.starts_with(&format!("crash: {bug}; {says};")),
            "{error}"
        );
        assert_eq!(keys(&ui), LET_GO, "{bug}");
        assert_eq!(ui.mode(), RunMode::Quitting);
        let lines = ui.script.take().unwrap().modes;
        let line = lines.last().unwrap();
        assert!(
            line.starts_with(&format!("Crash: {bug} | mode: running | last event: ")),
            "{lines:?}"
        );
        drop(ui); // as the session does next
        assert_eq!(*ram.lock().unwrap(), ORIGINAL, "{bug}: the Akai as it was");
        std::fs::remove_dir_all(dir).unwrap();
    }
}

/// v9 ticket 131: the crash line says the Akai's lights are restored only when they read back so.
#[test]
fn a_crash_says_what_is_known_of_the_akais_lights() {
    const NONE: &str = "none of the Akai's lights were held";
    const CRASHED: &str = "the Akai's lights aren't confirmed: their worker crashed";
    for (change, end, says) in [
        (true, "their worker crashed and is closed", CRASHED),
        (true, "answers", "the Akai's lights restored and read back"),
        (
            true,
            "unplugged",
            "the Akai's lights aren't confirmed: controller I/O: Hardware restoration \
             unavailable/unconfirmed: controller I/O: device unplugged",
        ),
        (false, "answers", NONE),
        (false, "no Akai", NONE),
    ] {
        let (dir, mut ui, _ran, _) = configure_session("crash-lights");
        let (ram, lost, midi) = with_akai(&mut ui, change);
        if end == "no Akai" {
            ui.controller = None;
        }
        midi.send(SHIFT_PAD);
        let closed = says == CRASHED;
        let bug = match closed {
            true => "a bug (thread akai-lights)",
            false => "a bug",
        };
        let error = crash::guarded(&mut ui, |ui| {
            ui.tick()?;
            lost.store(end == "unplugged" || closed, Ordering::Relaxed);
            if closed {
                ui.controller = None;
            }
            panic!("{bug}");
        })
        .unwrap_err()
        .to_string();
        let says = format!("held keys released, {says}");
        assert!(
            error.starts_with(&format!("crash: {bug}; {says};")),
            "{error}"
        );
        assert_eq!(keys(&ui), LET_GO, "{says}");
        let lines = ui.script.take().unwrap().modes;
        assert!(lines.last().unwrap().ends_with(&says), "{lines:?}");
        drop(ui);
        let restored = *ram.lock().unwrap() == ORIGINAL;
        assert_eq!(restored, end != "unplugged" && !closed, "{says}");
        std::fs::remove_dir_all(dir).unwrap();
    }
}

/// v9 ticket 123: an emulated run's `crash` file, which makes it crash on purpose, does nothing
/// in any other run.
#[test]
fn only_an_emulated_run_can_be_asked_to_crash() {
    let (dir, mut ui, _ran, _) = configure_session("crash-asked");
    for word in ["session", "worker", "lights"] {
        std::fs::write(dir.join("crash"), word).unwrap();
        assert_eq!(crash::take_asked(None), None);
        ui.tick().unwrap(); // tests run without `--emulated`
        assert_eq!(crash::take_asked(Some(&dir)).as_deref(), Some(word));
        assert_eq!(crash::take_asked(Some(&dir)), None, "once");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn practice_lists_presses_and_sends_nothing() {
    let (dir, mut ui, ran, pads) = configure_session("practice");
    let path = dir.join("mappings.tsv");
    let held = Control::from_note(10, 40).unwrap();
    let mut config = mappings::load_config(&path).unwrap();
    let mut risky = Mapping::new(held, "F6", "tap").unwrap();
    risky.risky = true;
    config.mappings.push(risky);
    mappings::save_config(&path, &config).unwrap();
    let mut current = config.mappings;
    ui.modes.verify_context(true);
    ui.run_mappings = ui.context_mappings(&current);
    stop_clock(&mut ui);
    let counts = format!("{:?}", ui.usage_pending);
    let press = |pad| Step::Events(vec![Event::Press(pad)]);
    let release = |pad| Step::Events(vec![Event::Release(pad, crate::ReleaseType::NoteOff)]);
    scripted(
        &mut ui,
        [
            tap(pads[0]),
            tap(pads[1]),
            press(pads[3]),
            release(pads[3]),
            tap(held),
            press(held),
            passes(1050),
            Step::Key(Key::Other),
            press(held), // still held as Practice closes
            Step::Key(Key::Escape),
        ],
    );
    ui.journal_mode(); // the running session's last tick
    assert!(!dispatch_menu(&mut ui, &path, &mut current, PRACTICE).unwrap());
    let play = ui.script.take().unwrap();
    let last = play.screens.last().unwrap();
    for line in [
        "Program 1 · Down",
        "Program 1 · Shift",
        "F6 · hold 1 s",
        "Pad 5: let go before 1 s: would do nothing",
        "F6 · held 1 s: would run now",
    ] {
        assert!(last.contains(line), "{line}\n{last}");
    }
    assert!(
        probes_only(&play.ran) && ran.try_recv().is_err(),
        "nothing started: {:?}",
        play.ran
    );
    ui.clock.advance(Duration::from_millis(1050));
    ui.tick().unwrap();
    assert_eq!(keys(&ui), [], "no key, also from the hold Practice left");
    assert_eq!(format!("{:?}", ui.usage_pending), counts, "nothing counted");
    assert!(
        ui.modes.wanted_run() && !ui.modes.practicing(),
        "running again"
    );
    assert!(
        play.modes
            .iter()
            .any(|m| m.starts_with("Mode: running → practicing")),
        "{:?}",
        play.modes
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// View + Menu pauses and resumes Practice there; a run paused before stays paused after.
#[test]
fn practice_pauses_and_leaves_the_run_as_it_was() {
    let (dir, mut ui, _ran, pads) = configure_session("practice-pause");
    let path = dir.join("mappings.tsv");
    let mut current = mappings::load_config(&path).unwrap().mappings;
    ui.modes.verify_context(true);
    stand_in(&mut ui);
    stop_clock(&mut ui);
    let (view, menu) = (Control::button(8), Control::button(9));
    let both = || {
        Step::XboxEdges(
            vec![(view, true), (menu, true), (view, false), (menu, false)],
            Duration::ZERO,
        )
    };
    let steps = || {
        [
            both(),
            tap(pads[1]),
            both(),
            // Resume is applied on the next Practice read, before this tap.
            Step::Key(Key::Other),
            tap(pads[2]),
            Step::Key(Key::Escape),
        ]
    };
    for paused in [false, true] {
        if paused {
            ui.pause(PauseCause::PauseCommand).unwrap();
        }
        let before = keys(&ui).len();
        scripted(&mut ui, steps());
        assert!(!dispatch_menu(&mut ui, &path, &mut current, PRACTICE).unwrap());
        let play = ui.script.take().unwrap();
        let shown = play.screens.join("\n");
        assert!(
            shown.contains("PAUSED (View + Menu): presses show nothing"),
            "{shown}"
        );
        let last = play.screens.last().unwrap();
        assert!(
            last.contains("Program 1 · Enter") && !last.contains("Program 1 · Down"),
            "{last}"
        );
        assert_eq!(keys(&ui).len(), before);
        assert_eq!(
            ui.modes.wanted_run(),
            !paused,
            "{:?}",
            ui.modes.pause_cause()
        );
        if paused {
            assert_eq!(ui.modes.pause_cause(), Some(&PauseCause::PauseCommand));
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// Review: a pause the user chose outlasts a lock met in Practice; the unlock starts nothing.
#[test]
fn a_lock_in_practice_never_undoes_the_users_pause() {
    let (dir, mut ui, _ran, _) = configure_session("practice-lock");
    ui.modes.verify_context(true);
    ui.pause(PauseCause::PauseCommand).unwrap();
    let locks = |on| {
        Step::With(Box::new(move |ui: &mut Terminal| {
            ui.screen_lock_seen(Some(on))
        }))
    };
    scripted(&mut ui, [locks(true), locks(false), Step::Key(Key::Escape)]);
    ui.practise(None).unwrap();
    ui.at_menu = true;
    ui.tick().unwrap();
    ui.tick().unwrap();
    assert!(!ui.modes.wanted_run() && ui.modes.suspended());
    assert_eq!(ui.modes.pause_cause(), Some(&PauseCause::PauseCommand));
    std::fs::remove_dir_all(dir).unwrap();
}

/// Review: a pad held into Practice and let go there fires on its next press, and one let go
/// before never does.
#[test]
fn a_pad_let_go_in_practice_fires_on_its_next_press() {
    let (dir, mut ui, _ran, pads) = configure_session("practice-held");
    let path = dir.join("mappings.tsv");
    let mut current = mappings::load_config(&path).unwrap().mappings;
    ui.modes.verify_context(true);
    let (input, midi) = midi::Input::fake();
    ui.input = Some(input);
    midi.send(DOWN_PAD);
    ui.tick().unwrap();
    let before = keys(&ui).len();
    let let_go = Event::Release(pads[1], crate::ReleaseType::NoteOff);
    ui.detector.down.clear();
    scripted(
        &mut ui,
        [Step::Events(vec![let_go]), Step::Key(Key::Escape)],
    );
    assert!(!dispatch_menu(&mut ui, &path, &mut current, PRACTICE).unwrap());
    assert_eq!(keys(&ui).len(), before, "nothing fired in Practice");
    midi.send(DOWN_PAD);
    ui.tick().unwrap();
    assert_eq!(
        keys(&ui)[before..],
        [(K::KEY_DOWN, true), (K::KEY_DOWN, false)]
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// Review: a program with a piano mapping, picked while Configure is open, doesn't pause.
#[test]
fn a_piano_program_picked_in_configure_does_not_pause_there() {
    let (dir, mut ui, _ran, _) = configure_session("configure-piano");
    let path = dir.join("mappings.tsv");
    let mut config = mappings::load_config(&path).unwrap();
    let mut piano = Mapping::new(Control::note(1, 60).unwrap(), "F9", "hold").unwrap();
    piano.input = mappings::Input::Piano;
    piano.context = mappings::Context::akai(2);
    config.mappings.push(piano);
    mappings::save_config(&path, &config).unwrap();
    ui.modes.verify_context(true);
    ui.modes.fake_enter(&RunMode::Configuring);
    ui.observe_program(program(2)).unwrap();
    assert!(ui.modes.wanted_run() && ui.modes.pause_cause().is_none());
    assert_eq!(ui.mode(), RunMode::Configuring);
    assert!(
        ui.modes.suspended(),
        "silent: only Run confirms piano mappings"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// Review: a worker's crash met inside Configure is journaled as met there.
#[test]
fn a_workers_crash_in_configure_names_configure() {
    let (dir, mut ui, _ran, _) = configure_session("crash-configure");
    let path = dir.join("mappings.tsv");
    let mut current = mappings::load_config(&path).unwrap().mappings;
    ui.modes.verify_context(true);
    let crash = Step::With(Box::new(|ui: &mut Terminal| {
        crash::note(&ui.crash, "a worker's bug".into());
        ui.tick()
    }));
    scripted(&mut ui, [crash]);
    crash::guarded(&mut ui, |ui| ui.configure(&path, &mut current)).unwrap_err();
    let lines = ui.script.take().unwrap().modes;
    assert!(
        lines.last().unwrap().contains("| mode: configuring |"),
        "{lines:?}"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// Approved addition 3: an AI's setup is tried from its own review before it is saved: ask,
/// accept the replacement, try the pad, come back, then discard or save.
#[test]
fn an_ai_setup_is_tried_in_practice_before_it_is_saved() {
    let (dir, mut ui, ran, pads) = configure_session("practice-ai");
    let path = dir.join("mappings.tsv");
    let held = Control::from_note(10, 40).unwrap();
    let mut config = mappings::load_config(&path).unwrap();
    config.mappings[1] = Mapping::new(pads[1], "Ctrl+C", "tap").unwrap();
    let mut risky = Mapping::new(held, "F6", "tap").unwrap();
    risky.risky = true;
    config.mappings.push(risky);
    config.profiles.push(mappings::Profile {
        name: "Browser".into(),
        apps: vec!["firefox.desktop".into()],
        mappings: vec![Mapping::new(pads[1], "Ctrl+F", "tap").unwrap()],
    });
    mappings::save_config(&path, &config).unwrap();
    let saved = config_folder(&path);
    let reply = vibeconsole_core::exchange::export_profile(&mappings::Profile {
        name: "AI".into(),
        apps: vec![],
        mappings: vec![Mapping::new(pads[1], "Ctrl+S", "tap").unwrap()],
    })
    .unwrap();
    ui.modes.verify_context(true);
    let counts = format!("{:?}", ui.usage_pending);
    let ask = |ui: &mut Terminal, profile: Option<&str>, last: &[Key]| {
        ui.profile = profile.map(Into::into);
        let before = keys(ui).len();
        let key = Step::Key;
        let mut steps = vec![
            key(Key::Enter), // no wish
            key(Key::Space),
            key(Key::Down),
            key(Key::Space),
            key(Key::Enter), // both devices
            key(Key::Down),
            key(Key::Enter), // replace it
            key(Key::Down),
            key(Key::Down),
            key(Key::Enter), // Try in Practice
            tap(pads[1]),
            Step::Events(vec![Event::Press(held)]), // its second never ends here
            key(Key::Escape),
        ];
        steps.extend(last.iter().map(|k| key(*k)));
        scripted(ui, steps);
        ui.script.as_mut().unwrap().agent = Some(format!("```\n{reply}```\n"));
        ui.menu_fires(Page::Settings, false, |ui| {
            ask_for(ui, &path, AskKind::Mappings)
        })
        .unwrap();
        let play = ui.script.take().unwrap();
        assert!(play.steps.is_empty());
        let (asked, others): (Vec<_>, Vec<_>) =
            (play.ran.into_iter()).partition(|r| r.starts_with("timeout 180 "));
        assert_eq!(asked.len(), 1);
        assert!(
            probes_only(&others) && ran.try_recv().is_err(),
            "{others:?}"
        );
        assert_eq!(keys(ui).len(), before, "no key");
        play.screens
    };
    let shown = |screens: &[String], line: &str| {
        assert!(
            screens.iter().any(|s| s.contains(line)),
            "{line}\n{}",
            screens.join("\n")
        );
    };
    let screens = ask(&mut ui, None, &[Key::Escape]);
    shown(&screens, "Program 1 · Ctrl+S");
    shown(&screens, "the suggested setup, not saved");
    let review = |s: &String| s.contains("Try in Practice") && s.contains("Ctrl+C → Ctrl+S");
    assert!(
        screens.last().is_some_and(review),
        "back at the same review"
    );
    assert_unchanged(&config_folder(&path), &saved, "discarded");
    assert_eq!(ui.fired(pads[1]).unwrap().unwrap().action_label(), "Ctrl+C");
    let screens = ask(&mut ui, Some("Browser"), &[Key::Escape]);
    shown(&screens, "profile Browser · Ctrl+F");
    assert_unchanged(&config_folder(&path), &saved, "discarded");
    ask(&mut ui, None, &[Key::Down, Key::Enter]);
    ui.run_mappings = ui.context_mappings(&mappings::load_config(&path).unwrap().mappings);
    assert_eq!(
        ui.fired(pads[1]).unwrap().unwrap().action_label(),
        "Ctrl+S",
        "saved"
    );
    assert_eq!(format!("{:?}", ui.usage_pending), counts, "nothing counted");
    std::fs::remove_dir_all(dir).unwrap();
}

/// v9 ticket 133: → and ← choose the profile tried, for a pad and an Xbox button; leaving, by
/// Esc or after a pause, gives the saved setup's own profile and lock back.
#[test]
fn practice_tries_the_profile_chosen_there_and_gives_it_back() {
    let (view, menu) = (Control::button(8), Control::button(9));
    let button = Control::button(3);
    let saved_lock = mappings::Lock::Profile("Mail".into());
    for (lock, pause) in [
        (None, false),
        (None, true),
        (Some(saved_lock), false),
        (Some(mappings::Lock::Default), false),
    ] {
        let (dir, mut ui, ran, pads) = configure_session("practice-profile");
        let path = dir.join("mappings.tsv");
        let profile = |name: &str, pad: &str, xbox: &str| {
            let mut on_xbox = Mapping::new(button, xbox, "tap").unwrap();
            on_xbox.context = mappings::Context::xbox(0, 1);
            mappings::Profile {
                name: name.into(),
                apps: vec![format!("{name}.desktop")],
                mappings: vec![Mapping::new(pads[1], pad, "tap").unwrap(), on_xbox],
            }
        };
        let mut config = mappings::load_config(&path).unwrap();
        config.profiles = vec![
            profile("Browser", "Ctrl+F", "Ctrl+G"),
            profile("Mail", "Ctrl+R", "Ctrl+N"),
        ];
        config.lock.clone_from(&lock);
        mappings::save_config(&path, &config).unwrap();
        let saved = config_folder(&path);
        let own = config.choice(None);
        ui.modes.verify_context(true);
        stand_in(&mut ui);
        stop_clock(&mut ui);
        ui.set_profile(own.clone()).unwrap();
        let (input, midi) = midi::Input::fake();
        ui.input = Some(input);
        let mut current = config.mappings.clone();
        let before = keys(&ui).len();
        let both = || {
            Step::XboxEdges(
                vec![(view, true), (menu, true), (view, false), (menu, false)],
                Duration::ZERO,
            )
        };
        let mut steps = vec![
            Step::Key(Key::Right), // Default
            tap(pads[1]),
            Step::Key(Key::Right), // Browser
            tap(pads[1]),
            // Pressed after the change, not queued before it.
            Step::With(Box::new(|ui: &mut Terminal| {
                ui.clock.advance(Duration::from_millis(1));
                Ok(())
            })),
            Step::XboxTap(button),
            Step::Key(Key::Other),
            Step::Key(Key::Right), // Mail
            Step::Key(Key::Right), // the one in use
            Step::Key(Key::Left),  // Mail
            Step::Key(Key::Left),  // Browser
        ];
        if pause {
            // Pause, try to change profile, then View + Menu again so Esc leaves a run.
            steps.extend([
                both(),
                Step::Key(Key::Right),
                both(),
                Step::Key(Key::Other), // the next read resumes Practice
            ]);
        }
        steps.push(Step::Key(Key::Escape));
        scripted(&mut ui, steps);
        assert!(!dispatch_menu(&mut ui, &path, &mut current, PRACTICE).unwrap());
        let play = ui.script.take().unwrap();
        assert!(play.steps.is_empty());
        let last = play.screens.last().unwrap();
        for line in [
            "Program 1 · Down",
            "profile Browser · Ctrl+F",
            "profile Browser · Ctrl+G",
        ] {
            assert!(last.contains(line), "{line}\n{last}");
        }
        let at = own.as_deref().unwrap_or("Default");
        assert!(play.screens[0].contains(&format!("Profile: {at}, the one in use")));
        for line in ["Profile: Mail, only here", "Mail profile · tried"] {
            assert!(
                play.screens.iter().any(|s| s.contains(line)),
                "{line}\n{last}"
            );
        }
        assert_eq!(
            last.contains("Profile: Browser, only here"),
            !pause,
            "{last}"
        );
        assert!(probes_only(&play.ran) && ran.try_recv().is_err());
        assert_eq!(keys(&ui).len(), before, "no key");
        assert_unchanged(&config_folder(&path), &saved, "practised");
        assert_eq!(ui.profile, own);
        assert_eq!(ui.config().unwrap().lock, lock);
        assert!(!ui.notice.contains("Browser"), "{}", ui.notice);
        if pause {
            assert!(ui.modes.wanted_run(), "Esc goes on with the run, as before");
        }
        // The next press fires the saved mapping.
        midi.send(DOWN_PAD);
        ui.tick().unwrap();
        let fired = &keys(&ui)[before..];
        let own_key = if at == "Mail" { K::KEY_R } else { K::KEY_DOWN };
        assert!(
            fired.contains(&(own_key, true)) && !fired.contains(&(K::KEY_F, true)),
            "{at}: {fired:?}"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}

/// v9 ticket 133: a hold's second begun under one profile never counts for the next.
#[test]
fn a_hold_begun_before_the_practice_profile_changes_never_runs() {
    let (dir, mut ui, _ran, pads) = configure_session("practice-profile-hold");
    let path = dir.join("mappings.tsv");
    let risky = |key: &str| {
        let mut mapping = Mapping::new(pads[1], key, "tap").unwrap();
        mapping.risky = true;
        mapping
    };
    let mut config = mappings::load_config(&path).unwrap();
    config.mappings[1] = risky("F6");
    config.profiles = vec![mappings::Profile {
        name: "Browser".into(),
        apps: vec![],
        mappings: vec![risky("F7")],
    }];
    mappings::save_config(&path, &config).unwrap();
    ui.modes.verify_context(true);
    stop_clock(&mut ui);
    let press = || Step::Events(vec![Event::Press(pads[1])]);
    let second = || passes(1050);
    for (left, ran) in [(false, true), (true, false)] {
        let mut steps = vec![press()];
        steps.extend(left.then_some(Step::Key(Key::Left))); // Browser
        steps.extend([second(), Step::Key(Key::Other), Step::Key(Key::Escape)]);
        scripted(&mut ui, steps);
        ui.practise(None).unwrap();
        let play = ui.script.take().unwrap();
        let last = play.screens.last().unwrap();
        assert!(last.contains("F6 · hold 1 s"), "{last}");
        assert_eq!(last.contains("would run now"), ran, "{last}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// Review: an app focused during Practice decides the profile, also after the first one is back
/// in front, and also under a choice; without one, a profile cycled to before stays.
#[test]
fn an_app_focused_during_practice_decides_the_profile_after_it() {
    let (dir, mut ui, _ran, pads) = configure_session("practice-profile-focus");
    let path = dir.join("mappings.tsv");
    let mut config = mappings::load_config(&path).unwrap();
    config.profiles = ["Browser", "Mail"]
        .map(|name| mappings::Profile {
            name: name.into(),
            apps: vec![name.into()],
            mappings: vec![Mapping::new(pads[1], "Ctrl+F", "tap").unwrap()],
        })
        .into();
    mappings::save_config(&path, &config).unwrap();
    ui.modes.verify_context(true);
    let focus = |app: Option<&'static str>| {
        Step::With(Box::new(move |ui: &mut Terminal| {
            let config = ui.config()?;
            ui.follow_focus(&config, Ok(app.map(Into::into)))
        }))
    };
    for choose in [false, true] {
        for (apps, own) in [
            (&[][..], Some("Browser")),
            (&[Some("Mail"), None], None),
            (&[Some("Mail")], Some("Mail")),
        ] {
            ui.last_focus = None;
            ui.set_profile(Some("Browser".into())).unwrap(); // cycled to
            let mut steps = Vec::new();
            steps.extend(choose.then_some(Step::Key(Key::Right))); // Default
            steps.extend(apps.iter().map(|app| focus(*app)));
            steps.push(Step::Key(Key::Other));
            steps.push(Step::Key(Key::Escape));
            scripted(&mut ui, steps);
            ui.practise(None).unwrap();
            let play = ui.script.take().unwrap();
            let last = play.screens.last().unwrap();
            assert_eq!(last.contains("Default, only here"), choose, "{last}");
            assert_eq!(ui.profile.as_deref(), own, "{choose} {apps:?}");
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// v9 ticket 133: a suggested setup's own profile is tried unsaved, and its name never stays.
#[test]
fn practice_tries_a_suggested_profile_that_isnt_saved() {
    let (dir, mut ui, _ran, pads) = configure_session("practice-suggested");
    let path = dir.join("mappings.tsv");
    let mut candidate = mappings::load_config(&path).unwrap();
    let saved = config_folder(&path);
    ui.modes.verify_context(true);
    // Without profiles the page has no line for them, and the arrows do nothing.
    scripted(&mut ui, [Step::Key(Key::Right), Step::Key(Key::Escape)]);
    ui.practise(None).unwrap();
    let screens = ui.script.take().unwrap().screens;
    assert!(
        screens.iter().all(|s| !s.contains("Profile:")),
        "{screens:?}"
    );
    candidate.profiles = vec![mappings::Profile {
        name: "New".into(),
        apps: vec![],
        mappings: vec![Mapping::new(pads[1], "Ctrl+S", "tap").unwrap()],
    }];
    scripted(
        &mut ui,
        [Step::Key(Key::Left), tap(pads[1]), Step::Key(Key::Escape)],
    );
    ui.practise(Some(&candidate)).unwrap();
    let play = ui.script.take().unwrap();
    let last = play.screens.last().unwrap();
    for line in [
        "the suggested setup, not saved",
        "Profile: New, only here",
        "profile New · Ctrl+S",
    ] {
        assert!(last.contains(line), "{line}\n{last}");
    }
    assert_eq!(ui.profile, None);
    assert_eq!(ui.fired(pads[1]).unwrap().unwrap().action_label(), "Down");
    assert_unchanged(&config_folder(&path), &saved, "practised");
    std::fs::remove_dir_all(dir).unwrap();
}

/// Review: a knob turned just before Practice never sends its choice after it.
#[test]
fn a_knob_turned_before_practice_sends_nothing_after_it() {
    for practise in [false, true] {
        let (dir, mut ui, ran, _) = configure_session("practice-knob");
        let prompt = |file: &str| crate::actions::Action::Prompt {
            file: file.into(),
            target: crate::actions::Target::Focused { shift: false },
            enter: false,
        };
        let knob = Control {
            message: crate::Message::Cc,
            channel: 1,
            id: 70,
            direction: 1,
        };
        let mapping = Mapping::new_action(
            knob,
            mappings::Input::Knob { step: 4 },
            crate::actions::Action::Choice(vec![prompt("one"), prompt("two")]),
        )
        .unwrap();
        ui.modes.verify_context(true);
        ui.motion = crate::motion::Motion::new(&[mapping]).unwrap();
        let (input, midi) = midi::Input::fake();
        ui.input = Some(input);
        midi.send([0xB0, 70, 10]);
        midi.send([0xB0, 70, 100]);
        ui.tick().unwrap();
        if practise {
            scripted(&mut ui, [Step::Key(Key::Escape)]);
            ui.practise(None).unwrap();
        }
        std::thread::sleep(Duration::from_millis(400));
        ui.tick().unwrap();
        let sent = ran.recv_timeout(Duration::from_millis(500));
        assert_eq!(
            sent.is_ok(),
            !practise,
            "{sent:?} {} {}",
            ui.notice,
            ui.error
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}

/// v9 ticket 181: before a job brings an app forward, the session lets go of held keys and drops
/// queued input; the focus change the job then makes switches the profile without cancelling
/// the job. A focus change nobody claimed still cancels, as before.
#[test]
fn a_focus_change_a_job_claimed_lets_go_of_keys_but_cancels_nothing() {
    let (dir, mut ui, _ran, _) = configure_session("front-claim");
    let path = dir.join("mappings.tsv");
    let mut config = mappings::load_config(&path).unwrap();
    let brought = "vibeconsole-front-claim-test.desktop";
    for (name, app) in [
        ("Brought", brought),
        ("Other", "vibeconsole-front-other.desktop"),
    ] {
        config.profiles.push(mappings::Profile {
            name: name.into(),
            apps: vec![app.into()],
            mappings: Vec::new(),
        });
    }
    mappings::save_config(&path, &config).unwrap();
    ui.modes.verify_context(true);
    ui.at_menu = true;
    let (input, midi) = midi::Input::fake();
    ui.input = Some(input);
    scripted(&mut ui, []);
    ui.tick().unwrap();
    // A key is held when the job asks: it is let go of.
    midi.send(SHIFT_PAD);
    ui.tick().unwrap();
    assert_eq!(ui.output.as_ref().unwrap().keyboard.held(), 1);
    ui.release_for_front().unwrap();
    assert_eq!(ui.output.as_ref().unwrap().keyboard.held(), 0);
    // Its release, after, sends nothing again; the press completed once.
    midi.send([0x89, 39, 0]);
    ui.tick().unwrap();
    assert_eq!(ui.output.as_ref().unwrap().keyboard.held(), 0);

    let config = mappings::load_config(&path).unwrap();
    ui.codex_go_to.insert("job".into()); // cleared only when actions are cancelled
    vibeconsole_core::front::claim(brought);
    // v9 ticket 182: nor does this terminal losing the focus to it.
    ui.release_for_own_focus().unwrap();
    assert!(ui.codex_go_to.contains("job"));
    ui.follow_focus(&config, Ok(Some(brought.into()))).unwrap();
    vibeconsole_core::front::unclaim();
    assert_eq!(ui.profile.as_deref(), Some("Brought"));
    assert!(
        ui.codex_go_to.contains("job"),
        "the claimed focus change cancelled the job"
    );
    ui.follow_focus(&config, Ok(Some("vibeconsole-front-other.desktop".into())))
        .unwrap();
    assert_eq!(ui.profile.as_deref(), Some("Other"));
    assert!(
        ui.codex_go_to.is_empty(),
        "the user's focus change cancels as before"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

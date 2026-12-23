//! v9 ticket 128: the half-second refresh asks off the press loop.

use super::*;
use std::sync::mpsc::{Receiver, Sender, channel};
use vibeconsole_core::key::Key as K;

const SHIFT_PAD: [u8; 3] = [0x99, 39, 60];
/// Mapped by the Firefox profile only (F3).
const NEW_PAD: [u8; 3] = [0x99, 40, 60];
const FIREFOX: &str = "('firefox.desktop',)\n";

/// The desktop the test plays: each question comes out of `asked`, and its thread waits for
/// the reply sent back, or for ever.
type Question = (String, Sender<Result<String, String>>);
type Result<A, E> = std::result::Result<A, E>;

/// A running session with a Firefox profile (F2 where Default holds Shift), its clock stopped.
#[allow(clippy::type_complexity)]
fn session(
    name: &str,
) -> (
    PathBuf,
    Terminal,
    midi::FakeMidi,
    crate::gamepad::Clock,
    Receiver<Question>,
) {
    let (dir, mut ui, _ran, pads) = configure_session(name);
    let mut config = mappings::load_config(&ui.path).unwrap();
    config.profiles.push(mappings::Profile {
        name: "Firefox".into(),
        apps: vec!["firefox.desktop".into()],
        mappings: vec![
            Mapping::new(pads[3], "F2", "hold").unwrap(),
            Mapping::new(Control::from_note(10, 40).unwrap(), "F3", "hold").unwrap(),
        ],
    });
    mappings::save_config(&ui.path, &config).unwrap();
    ui.context_verified = true;
    let (input, midi) = midi::Input::fake();
    ui.input = Some(input);
    let clock = stop_clock(&mut ui);
    let (sent, asked) = channel();
    ui.refresh.desktop = Some(Arc::new(move |argv: &[String]| {
        if argv[0] == "gsettings" {
            return Ok("[('xkb', 'de')]\n".into());
        }
        let (reply, answer) = channel();
        let method = argv.last().unwrap().rsplit('.').next().unwrap().to_owned();
        sent.send((method, reply)).unwrap();
        answer.recv().map_err(|_| "gone".to_owned())?
    }));
    ui.follow_apps = true;
    (dir, ui, midi, clock, asked)
}
/// The next refresh is due: both questions are asked if they can be.
fn due(ui: &mut Terminal) {
    let ago = Instant::now().checked_sub(STATUS_EVERY).unwrap();
    (ui.status_at, ui.own_focus_at) = (ago, ago);
    ui.tick().unwrap();
}
/// The questions that came: (focused app, focused title).
fn both(asked: &Receiver<Question>) -> [Sender<Result<String, String>>; 2] {
    let mut got = [(); 2].map(|()| asked.recv_timeout(Duration::from_secs(5)).unwrap());
    got.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!([&got[0].0, &got[1].0], ["Focused", "FocusedTitle"]);
    got.map(|(_, reply)| reply)
}
/// Ticks until `seen`: an answer crosses from its thread.
fn until(ui: &mut Terminal, seen: impl Fn(&Terminal) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !seen(ui) {
        (ui.status_at, ui.own_focus_at) = (Instant::now(), Instant::now()); // no new question
        assert!(Instant::now() < deadline, "not seen: {}", ui.notice);
        std::thread::sleep(Duration::from_millis(2));
        ui.tick().unwrap();
    }
}
fn keys(ui: &Terminal) -> Vec<(K, bool)> {
    ui.output.as_ref().unwrap().recorded.clone()
}
/// Waits until the thread a reply went to has ended and its answer was read.
fn settled(ui: &mut Terminal) {
    until(ui, |ui| ui.refresh.idle());
}

#[test]
fn a_press_fires_while_the_desktop_never_answers_and_focus_cant_be_told() {
    let (dir, mut ui, midi, clock, asked) = session("silent-desktop");
    due(&mut ui);
    let [app, title] = both(&asked);
    app.send(Ok(FIREFOX.into())).unwrap();
    title.send(Ok(format!("('{}',)", ui.own_title))).unwrap();
    until(&mut ui, |ui| {
        ui.last_focus.is_some() && ui.own_focus.is_some()
    });
    assert_eq!(ui.own_focus, Some(true));
    assert_eq!(ui.profile.as_deref(), Some("Firefox"));

    due(&mut ui);
    let silent = both(&asked);
    midi.send(SHIFT_PAD);
    ui.tick().unwrap(); // waiting for the desktop here would never end
    assert_eq!(keys(&ui), [(K::KEY_F2, true)]);
    assert_eq!(ui.last_focus.as_deref(), Some("firefox.desktop"), "not yet");

    clock.advance(Duration::from_secs(2));
    ui.tick().unwrap();
    assert_eq!((ui.own_focus, ui.last_focus.as_deref()), (None, None));
    assert_eq!(ui.profile, None, "Default applies");
    assert!(ui.focus_unavailable);
    assert_eq!(keys(&ui), [(K::KEY_F2, true), (K::KEY_F2, false)]);
    for _ in 0..5 {
        clock.advance(Duration::from_secs(1));
        due(&mut ui);
    }
    assert!(
        asked.try_recv().is_err(),
        "one question of each kind at a time"
    );
    drop(silent);
    settled(&mut ui);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_late_or_outdated_answer_changes_nothing() {
    let (dir, mut ui, _midi, clock, asked) = session("late-answer");
    // Late: "can't tell" was said since.
    due(&mut ui);
    let [app, title] = both(&asked);
    clock.advance(Duration::from_secs(2));
    ui.tick().unwrap();
    app.send(Ok(FIREFOX.into())).unwrap();
    title.send(Ok(format!("('{}',)", ui.own_title))).unwrap();
    settled(&mut ui);
    assert_eq!((ui.own_focus, ui.last_focus.as_deref()), (None, None));
    assert_eq!(ui.profile, None);
    // Outdated: following apps was turned off after the question.
    due(&mut ui);
    let [app, title] = both(&asked);
    ui.follow_apps = false;
    ui.tick().unwrap();
    ui.follow_apps = true;
    app.send(Ok(FIREFOX.into())).unwrap();
    title.send(Err("no window".into())).unwrap();
    settled(&mut ui);
    assert_eq!(
        (ui.last_focus.as_deref(), ui.profile.as_deref()),
        (None, None)
    );
    // The next question is answered as always; a lock pins its profile.
    let mut config = mappings::load_config(&ui.path).unwrap();
    config.lock = Some(mappings::Lock::Default);
    mappings::save_config(&ui.path, &config).unwrap();
    due(&mut ui);
    let [app, title] = both(&asked);
    app.send(Ok(FIREFOX.into())).unwrap();
    title.send(Ok("('Mail',)".into())).unwrap();
    settled(&mut ui);
    assert_eq!(ui.last_focus.as_deref(), Some("firefox.desktop"));
    assert_eq!((ui.own_focus, ui.profile.as_deref()), (Some(false), None));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_focus_change_releases_the_held_key_and_drops_the_queued_press() {
    let (dir, mut ui, midi, _clock, asked) = session("focus-change");
    midi.send(SHIFT_PAD);
    due(&mut ui);
    let [app, _title] = both(&asked);
    assert_eq!(keys(&ui), [(K::KEY_LEFTSHIFT, true)]);
    app.send(Ok(FIREFOX.into())).unwrap();
    // A press comes with every tick, so also with the one that hears the answer.
    let deadline = Instant::now() + Duration::from_secs(5);
    while ui.profile.is_none() {
        assert!(Instant::now() < deadline);
        midi.send([0x89, 40, 0]);
        midi.send(NEW_PAD);
        ui.tick().unwrap();
    }
    assert_eq!(ui.profile.as_deref(), Some("Firefox"));
    let let_go = [(K::KEY_LEFTSHIFT, true), (K::KEY_LEFTSHIFT, false)];
    assert_eq!(keys(&ui), let_go, "let go; the queued press is dropped");
    for message in [[0x89, 40, 0], [0x89, 39, 0], SHIFT_PAD] {
        midi.send(message);
    }
    ui.tick().unwrap();
    assert_eq!(
        keys(&ui)[2..],
        [(K::KEY_F2, true)],
        "the next press: Firefox's"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// An Xbox press that waits unread while the answer lies ready is dropped as a pad's is.
#[test]
fn a_focus_change_drops_a_queued_xbox_press() {
    let (dir, mut ui, _midi, _, asked) = session("focus-xbox");
    let x = Control::button(2);
    let mut config = mappings::load_config(&ui.path).unwrap();
    let mut mapped = Mapping::new(x, "F3", "hold").unwrap();
    mapped.context = mappings::Context::xbox(1, 1);
    config.profiles[0].mappings.push(mapped);
    mappings::save_config(&ui.path, &config).unwrap();
    stand_in(&mut ui);
    let clock = stop_clock(&mut ui);
    clock.advance(Duration::from_millis(1));
    due(&mut ui);
    let [app, _title] = both(&asked);
    app.send(Ok(FIREFOX.into())).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while ui.profile.is_none() {
        assert!(Instant::now() < deadline);
        let pad = ui.gamepad.as_mut().unwrap();
        pad.stand_in_button(x, false);
        pad.stand_in_button(x, true);
        ui.tick().unwrap();
    }
    let fired = |ui: &Terminal| keys(ui).contains(&(K::KEY_F3, true));
    assert!(!fired(&ui), "the queued press is dropped: {:?}", keys(&ui));
    clock.advance(Duration::from_millis(1));
    let pad = ui.gamepad.as_mut().unwrap();
    pad.stand_in_button(x, false);
    pad.stand_in_button(x, true);
    ui.tick().unwrap();
    assert!(fired(&ui), "the next press fires: {:?}", keys(&ui));
    std::fs::remove_dir_all(dir).unwrap();
}

/// Dictation starts while the desktop is silent: its answer is dropped, and focus still
/// becomes "can't tell" instead of staying what it was.
#[test]
fn a_forgotten_question_still_ends_as_cant_tell() {
    let (dir, mut ui, _midi, clock, asked) = session("focus-forgotten");
    due(&mut ui);
    let [app, title] = both(&asked);
    app.send(Ok(FIREFOX.into())).unwrap();
    title.send(Ok("('Mail',)".into())).unwrap();
    settled(&mut ui);
    assert_eq!(ui.profile.as_deref(), Some("Firefox"));
    due(&mut ui);
    let _silent = both(&asked);
    ui.refresh.app.forget();
    clock.advance(Duration::from_secs(2));
    ui.tick().unwrap();
    assert_eq!(
        (ui.last_focus.as_deref(), ui.profile.as_deref()),
        (None, None)
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// Answer mode sends without its hold only while the agent's app is known to be in front: a
/// loop that stood still knows it no longer.
#[test]
fn an_old_answer_no_longer_proves_what_is_in_front() {
    let (dir, mut ui, _midi, clock, asked) = session("focus-old");
    due(&mut ui);
    let [app, _title] = both(&asked);
    app.send(Ok(FIREFOX.into())).unwrap();
    until(&mut ui, |ui| ui.last_focus.is_some());
    ui.answer = Some(Answering {
        agent: "claude".into(),
        in_front: false,
        target: AnswerTarget::Tmux {
            pane: "%1".into(),
            attached: true,
            app: Some("firefox.desktop".into()),
        },
    });
    assert!(ui.answer_in_front());
    // Dictating asks nothing; that must not end it, nor what it sends right after.
    let (window, _peer) = crate::listening::Listener::fixture(&dir, "Listener", "Editor");
    ui.voice = Some(VoiceCapture {
        window,
        control: Control::button(2),
        agent: "codex".into(),
        selection: None,
        review: false,
        phase: VoicePhase::Recording,
    });
    clock.advance(Duration::from_secs(30));
    ui.hear_refresh().unwrap();
    assert!(ui.answer_in_front());
    ui.voice = None;
    ui.hear_refresh().unwrap();
    assert!(ui.answer_in_front());
    // The loop stood still.
    clock.advance(Duration::from_millis(1001));
    assert!(!ui.answer_in_front());
    std::fs::remove_dir_all(dir).unwrap();
}

/// v9 ticket 129: the layout is asked while this terminal may be in front, again after a
/// while, and a desktop that names two is taken as unknown.
#[test]
fn the_layout_is_followed_while_the_terminal_may_be_in_front() {
    let (dir, mut ui, _midi, clock, _asked) = session("layout");
    let (sent, layouts) = channel();
    let says = Arc::new(std::sync::Mutex::new("[('xkb', 'de')]"));
    let said = says.clone();
    ui.refresh.desktop = Some(Arc::new(move |argv: &[String]| match &*argv[0] {
        "gsettings" => {
            sent.send(()).unwrap();
            Ok(said.lock().unwrap().to_string())
        }
        _ => Err("not asked here".into()),
    }));
    let keys = |ui: &Terminal| {
        let layout = ui.refresh.layout.as_ref()?;
        layout.typed(&["Shift".into(), "Period".into()])
    };
    ui.tick().unwrap();
    until(&mut ui, |ui| ui.refresh.layout.is_some());
    assert_eq!(keys(&ui).as_deref(), Some(":"), "German Shift+.");
    for _ in 0..3 {
        ui.tick().unwrap();
        settled(&mut ui);
    }
    assert_eq!(layouts.try_iter().count(), 1, "not at every tick");
    *says.lock().unwrap() = "[('xkb', 'us'), ('xkb', 'de')]";
    ui.own_focus = Some(false);
    clock.advance(Duration::from_secs(60));
    ui.own_focus_at = Instant::now();
    ui.hear_refresh().unwrap();
    settled(&mut ui);
    assert_eq!(layouts.try_iter().count(), 0, "another window is in front");
    // The terminal's own report counts first, as for the menus' buttons.
    ui.terminal_focus = Some(true);
    until(&mut ui, |ui| ui.refresh.layout.is_none());
    assert_eq!(layouts.try_iter().count(), 1);
    std::fs::remove_dir_all(dir).unwrap();
}

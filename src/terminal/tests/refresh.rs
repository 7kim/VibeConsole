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
    ui.modes.verify_context(true);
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

/// Dictation forgets the question a silent desktop holds: its answer is dropped, and focus still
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
    for _ in 0..30 {
        clock.advance(Duration::from_secs(1));
        ui.hear_refresh().unwrap();
    }
    assert!(ui.answer_in_front());
    ui.voice = None;
    ui.hear_refresh().unwrap();
    assert!(ui.answer_in_front());
    // The loop stood still.
    clock.advance(Duration::from_millis(1001));
    assert!(!ui.answer_in_front());
    // Dictating then doesn't make it known again.
    let (window, _peer) = crate::listening::Listener::fixture(&dir, "Listener2", "Editor");
    ui.voice = Some(VoiceCapture {
        window,
        control: Control::button(2),
        agent: "codex".into(),
        selection: None,
        review: false,
        phase: VoicePhase::Recording,
    });
    ui.hear_refresh().unwrap();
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

/// v9 ticket 135: an answered tmux agent whose app is in front, so A and X are taps; its
/// questions come out of the receiver, and the script records what is sent.
fn answering(
    name: &str,
) -> (
    PathBuf,
    Terminal,
    midi::FakeMidi,
    crate::gamepad::Clock,
    Receiver<Question>,
) {
    let (dir, mut ui, midi, _, asked) = session(name);
    ui.follow_apps = false;
    stand_in(&mut ui);
    let clock = stop_clock(&mut ui);
    ui.script = Some(Play {
        tmux_windows: "@1\tw1\n",
        tmux_panes: "%7\n",
        tmux_clients: "/dev/pts/3\n",
        ..Play::default()
    });
    let mut config = mappings::load_config(&ui.path).unwrap();
    config.tmux_app = Some("firefox.desktop".into());
    mappings::save_config(&ui.path, &config).unwrap();
    ui.last_focus = config.tmux_app;
    ui.agents.places = vec![(mappings::Host::Tmux, None)];
    ui.agents.states = vec![("claude".into(), "w1".into(), AgentState::NeedsInput)];
    ui.status_at = Instant::now() + Duration::from_secs(3600); // keep the fake agent
    ui.answer_next().unwrap();
    assert!(ui.answer_in_front(), "{}", ui.notice);
    (dir, ui, midi, clock, asked)
}
/// The half-second refresh, and the tmux question it asks.
fn ask_tmux(ui: &mut Terminal, asked: &Receiver<Question>) -> Sender<Result<String, String>> {
    ui.ask_refresh();
    let (argv, reply) = asked.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(argv, "#{client_name}");
    reply
}
/// What a tap on `button` sends the agent.
fn tapped(ui: &mut Terminal, clock: &crate::gamepad::Clock, button: u8) -> Option<String> {
    let before = ui.script.as_ref().unwrap().ran.len();
    clock.advance(Duration::from_millis(1));
    for down in [true, false] {
        xbox(ui, Control::button(button), down);
    }
    ui.script.as_ref().unwrap().ran.get(before).cloned()
}
/// As [`settled`], keeping the fake agent (`until` would make its states due again).
fn tmux_settled(ui: &mut Terminal) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ui.refresh.idle() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
        ui.tick().unwrap();
    }
}
const A: u8 = 0;
const X: u8 = 2;
const DOWN: u8 = 14;

#[test]
fn an_answer_is_sent_at_once_while_tmux_never_answers_and_then_needs_the_hold() {
    let (dir, mut ui, _midi, clock, asked) = answering("silent-tmux");
    let silent = ask_tmux(&mut ui, &asked);
    let sends = |key: &str| Some(format!("tmux send-keys -t %7 {key}"));
    assert_eq!(tapped(&mut ui, &clock, DOWN), sends("Down")); // waiting here would never end
    assert_eq!(tapped(&mut ui, &clock, A), sends("Enter"));
    clock.advance(Duration::from_secs(2));
    ui.tick().unwrap();
    for button in [A, X] {
        assert_eq!(tapped(&mut ui, &clock, button), None);
        assert!(ui.notice.contains("hold 1 s to accept"), "{}", ui.notice);
    }
    assert_eq!(tapped(&mut ui, &clock, DOWN), sends("Down"));
    for _ in 0..5 {
        clock.advance(Duration::from_secs(1));
        ui.ask_refresh();
        ui.tick().unwrap();
    }
    assert!(asked.try_recv().is_err(), "one tmux question at a time");
    // The next target may be shown, but the question for the last one still hangs: what was
    // seen as it was chosen isn't kept for ever.
    ui.end_answer("").unwrap();
    ui.answer_next().unwrap();
    assert_eq!(tapped(&mut ui, &clock, A), sends("Enter"));
    clock.advance(Duration::from_secs(2));
    ui.tick().unwrap();
    assert_eq!(tapped(&mut ui, &clock, A), None);
    // It answers at last: dropped, and the next question counts again.
    silent.send(Ok("/dev/pts/3\n".into())).unwrap();
    tmux_settled(&mut ui);
    assert!(!ui.answer_in_front());
    ask_tmux(&mut ui, &asked)
        .send(Ok("/dev/pts/3\n".into()))
        .unwrap();
    tmux_settled(&mut ui);
    assert_eq!(tapped(&mut ui, &clock, A), sends("Enter"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_tmux_answer_for_an_earlier_target_changes_nothing() {
    let (dir, mut ui, _midi, _clock, asked) = answering("earlier-target");
    let gone = ask_tmux(&mut ui, &asked);
    ui.end_answer("").unwrap();
    ui.answer_next().unwrap();
    gone.send(Ok(String::new())).unwrap();
    tmux_settled(&mut ui);
    assert!(ui.answer_in_front(), "the new target is as it was chosen");
    // Ended: nothing starts it again, and nothing more is asked.
    let late = ask_tmux(&mut ui, &asked);
    ui.end_answer("").unwrap();
    late.send(Ok("/dev/pts/3\n".into())).unwrap();
    tmux_settled(&mut ui);
    assert!(ui.answer.is_none());
    ui.ask_refresh();
    assert!(asked.try_recv().is_err() && ui.refresh.idle());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_detached_session_lets_go_and_drops_the_queued_press() {
    for answer in [Ok(String::new()), Err("no server running".to_owned())] {
        let (dir, mut ui, midi, clock, asked) = answering("detached");
        midi.send(SHIFT_PAD);
        ui.tick().unwrap();
        assert_eq!(keys(&ui), [(K::KEY_LEFTSHIFT, true)]);
        ask_tmux(&mut ui, &asked).send(answer).unwrap();
        // A press comes with every tick, so also with the one that hears the answer.
        let presses = |ui: &Terminal| {
            let down = (K::KEY_DOWN, true);
            keys(ui).into_iter().filter(|key| *key == down).count()
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            assert!(Instant::now() < deadline);
            let before = presses(&ui);
            midi.send([0x89, 37, 0]);
            midi.send([0x99, 37, 60]);
            ui.tick().unwrap();
            if keys(&ui).contains(&(K::KEY_LEFTSHIFT, false)) {
                assert_eq!(presses(&ui), before, "the queued press is dropped");
                break;
            }
            assert_eq!(presses(&ui), before + 1, "it fires until then");
        }
        assert_eq!(tapped(&mut ui, &clock, A), None);
        assert!(ui.notice.contains("hold 1 s to accept"), "{}", ui.notice);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

/// A question under way as dictation starts, or an answer that grew old before it, neither
/// ends the dictation nor cancels what it sends right after.
#[test]
fn a_silent_tmux_never_ends_a_dictation() {
    let (dir, mut ui, _midi, clock, asked) = answering("tmux-dictation");
    let _silent = ask_tmux(&mut ui, &asked);
    // The desktop is slow: what is in front was known too long ago.
    ui.follow_apps = true;
    ui.ask_refresh();
    let (_, app) = asked.recv_timeout(Duration::from_secs(5)).unwrap();
    app.send(Ok(FIREFOX.into())).unwrap();
    until(&mut ui, |ui| ui.refresh.app.known());
    ui.status_at = Instant::now() + Duration::from_secs(3600); // keep the fake agent
    clock.advance(Duration::from_millis(1001));
    ui.tick().unwrap();
    assert!(!ui.answer.as_ref().unwrap().in_front);
    let (window, _peer) = crate::listening::Listener::fixture(&dir, "Listener", "Editor");
    ui.voice = Some(VoiceCapture {
        window,
        control: Control::button(X),
        agent: "codex".into(),
        selection: None,
        review: false,
        phase: VoicePhase::Recording,
    });
    for _ in 0..3 {
        clock.advance(Duration::from_secs(1));
        ui.hear_refresh().unwrap();
        ui.follow_answer().unwrap();
        assert!(ui.voice.is_some() && !ui.answer.as_ref().unwrap().in_front);
    }
    // Shown and in front again as it ends; its text is being sent.
    ui.voice = None;
    ui.last_focus = Some("firefox.desktop".into());
    ui.answer.as_mut().unwrap().in_front = true;
    let (started, begun) = channel();
    let (go, wait) = channel();
    let (tell, ended) = channel();
    let wait = std::sync::Mutex::new(wait);
    ui.actions = crate::actions::Dispatcher::with(move |action, _, cancelled| {
        started.send(()).unwrap();
        wait.lock().unwrap().recv().unwrap();
        tell.send((action.encode(), cancelled())).unwrap();
        Ok("sent".into())
    });
    let soon = Duration::from_secs(5);
    let sent = crate::actions::Action::DictatedPrompt {
        agent: "codex".into(),
        text: "Hello".into(),
    };
    // A pad's action runs, the text waits behind it.
    let mute = crate::actions::Action::OutputMute;
    ui.actions.submit(mute.clone(), None).unwrap();
    ui.actions.submit_own(sent.clone()).unwrap();
    begun.recv_timeout(soon).unwrap();
    ui.hear_refresh().unwrap();
    ui.follow_answer().unwrap();
    assert!(
        !ui.answer.as_ref().unwrap().in_front,
        "still silent: can't tell"
    );
    go.send(()).unwrap();
    assert_eq!(ended.recv_timeout(soon).unwrap(), (mute.encode(), true));
    begun.recv_timeout(soon).unwrap();
    go.send(()).unwrap();
    assert_eq!(ended.recv_timeout(soon).unwrap(), (sent.encode(), false));
    // A pause cancels the text too.
    ui.actions.submit_own(sent.clone()).unwrap();
    begun.recv_timeout(soon).unwrap();
    ui.pause(PauseCause::PauseCommand).unwrap();
    go.send(()).unwrap();
    assert_eq!(ended.recv_timeout(soon).unwrap(), (sent.encode(), true));
    std::fs::remove_dir_all(dir).unwrap();
}

/// v9 ticket 136: a session whose tmux agents are named `<name>-<word>`, each in the window of
/// its own name, with that state reported. tmux answers from `windows` (those that exist) and
/// `clients` (the terminals on session `vibe`) once `hold` is off; every call is in `calls`.
struct Tmux {
    hold: Arc<std::sync::atomic::AtomicBool>,
    windows: Arc<std::sync::Mutex<Vec<String>>>,
    clients: Arc<std::sync::Mutex<String>>,
    calls: Receiver<String>,
}
fn tmux_agents(
    name: &str,
    agents: &[(&str, AgentState)],
) -> (
    PathBuf,
    Terminal,
    midi::FakeMidi,
    crate::gamepad::Clock,
    Tmux,
) {
    use std::sync::atomic::{AtomicBool, Ordering};
    let (dir, mut ui, midi, clock, _) = session(name);
    ui.follow_apps = false;
    let mut config = mappings::load_config(&ui.path).unwrap();
    config.agents.clear();
    for (word, state) in agents {
        let agent = format!("{name}-{word}");
        config
            .agents
            .push(mappings::Agent::new(&agent, "claude", &agent).unwrap());
        crate::status::write(&agent, *state).unwrap();
    }
    mappings::save_config(&ui.path, &config).unwrap();
    let hold = Arc::new(AtomicBool::new(true));
    let windows = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let (sent, calls) = channel();
    let (held, there) = (hold.clone(), windows.clone());
    let clients = Arc::new(std::sync::Mutex::new(String::new()));
    let terminals = clients.clone();
    ui.refresh.desktop = Some(Arc::new(move |argv: &[String]| {
        if argv[0] != "tmux" {
            return Err("not asked here".into());
        }
        let _ = sent.send(argv[1].clone());
        while held.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(1));
        }
        let there = there.lock().unwrap();
        Ok(match &*argv[1] {
            "list-windows" => (there.iter().enumerate())
                .map(|(i, w)| format!("@{i}\t{w}\n"))
                .collect(),
            "list-panes" => "0\n".into(),
            "list-clients" => terminals.lock().unwrap().clone(),
            other => panic!("{other}"),
        })
    }));
    ui.status_at = Instant::now() + Duration::from_secs(3600); // each test refreshes itself
    let tmux = Tmux {
        hold,
        windows,
        clients,
        calls,
    };
    (dir, ui, midi, clock, tmux)
}
impl Tmux {
    /// One terminal is on session `vibe`, opened and last used so many seconds ago.
    fn terminal(&self, window: &str, opened: u64, used: u64, flags: &str) {
        let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_secs();
        *self.clients.lock().unwrap() =
            format!("{} {} {flags} {window}\n", now - used, now - opened);
    }
    /// Refreshes, waits until tmux was asked, and holds its answer.
    fn ask(&self, ui: &mut Terminal) {
        self.hold.store(true, std::sync::atomic::Ordering::Release);
        while self.calls.try_recv().is_ok() {}
        ui.refresh_agent_states();
        self.calls.recv_timeout(Duration::from_secs(5)).unwrap();
    }
    /// Lets tmux answer; the next refresh hears it and asks again, which waits.
    fn answer(&self, ui: &mut Terminal) {
        self.hold.store(false, std::sync::atomic::Ordering::Release);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !ui.refresh.agents_answered() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        self.hold.store(true, std::sync::atomic::Ordering::Release);
        ui.refresh_agent_states();
    }
}
impl Drop for Tmux {
    fn drop(&mut self) {
        self.hold.store(false, std::sync::atomic::Ordering::Release);
    }
}
/// The states on screen; their files say the same.
fn states(ui: &Terminal) -> Vec<AgentState> {
    (ui.agents.states.iter())
        .map(|(name, _, state)| {
            assert_eq!(crate::status::read(name), *state, "{name}");
            *state
        })
        .collect()
}
use AgentState::{Finished, Idle, NeedsInput, Thinking};

#[test]
fn a_press_fires_while_tmux_never_says_which_agents_are_gone() {
    let agents = [("a", Thinking), ("b", Finished)];
    let (dir, mut ui, midi, clock, tmux) = tmux_agents("hung-agents", &agents);
    tmux.ask(&mut ui); // waiting for tmux here would never end
    midi.send(SHIFT_PAD);
    ui.tick().unwrap();
    assert_eq!(keys(&ui), [(K::KEY_LEFTSHIFT, true)]);
    for _ in 0..5 {
        clock.advance(Duration::from_secs(1));
        ui.refresh_agent_states();
        assert_eq!(states(&ui), [Thinking, Finished]);
    }
    assert!(tmux.calls.try_recv().is_err(), "one question at a time");
    // It answers at last, that both windows are gone: too late to count.
    tmux.answer(&mut ui);
    assert_eq!(states(&ui), [Thinking, Finished]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// Its report is this old.
fn reported_ago(agent: &str, seconds: u64) {
    let file = (crate::status::state_dir().unwrap()).join(format!("agent-{agent}"));
    let at = std::time::SystemTime::now() - Duration::from_secs(seconds);
    (std::fs::File::options().append(true).open(file).unwrap())
        .set_modified(at)
        .unwrap();
}

#[test]
fn a_gone_window_and_a_look_at_a_finished_agent_clear_them() {
    let agents = [
        ("a", Thinking),
        ("b", NeedsInput),
        ("c", Finished),
        ("d", Finished),
    ];
    let (dir, mut ui, _midi, _clock, tmux) = tmux_agents("clear-agents", &agents);
    let there = ["c", "d", "b"].map(|w| format!("clear-agents-{w}"));
    tmux.windows.lock().unwrap().extend(there);
    for agent in ["clear-agents-c", "clear-agents-d"] {
        reported_ago(agent, 20);
    }
    tmux.terminal("clear-agents-c", 60, 10, USED);
    tmux.ask(&mut ui);
    assert_eq!(states(&ui), [Thinking, NeedsInput, Finished, Finished]);
    tmux.answer(&mut ui);
    assert_eq!(states(&ui), [Idle, NeedsInput, Idle, Finished]);
    std::fs::remove_dir_all(dir).unwrap();
}
/// tmux says "focused" of a terminal that never told it, too.
const USED: &str = "attached,focused,UTF-8";

/// v9 ticket 184: a terminal that is only open is nobody looking. The finish was 20 s ago.
#[test]
fn a_finished_agent_says_so_until_its_terminal_is_used() {
    let agents = [("a", Finished), ("b", Finished)];
    let (dir, mut ui, _midi, _clock, tmux) = tmux_agents("until-seen", &agents);
    let names = ["a", "b"].map(|w| format!("until-seen-{w}"));
    let [a, b] = &names;
    tmux.windows.lock().unwrap().extend(names.clone());
    let light = |ui: &Terminal| ui.lights.sources(&ui.agents.states)[0].1;
    let asked = |ui: &mut Terminal, ago: u64| {
        crate::status::write(a, Finished).unwrap();
        reported_ago(a, ago);
        tmux.answer(ui); // asked about the report before
        tmux.answer(ui);
        assert_eq!(light(ui), ui.agents.states[0].2, "the lights say the same");
        ui.agents.states[0].2
    };
    reported_ago(b, 20);
    tmux.ask(&mut ui);
    for (window, opened, used, flags, why) in [
        (a, 22, 22, USED, "popped up before it finished, never used"),
        (a, 60, 30, USED, "used before it finished only"),
        (a, 10, 10, USED, "opened since, never used"),
        (a, 10, 8, USED, "its own focus as it opened"),
        (a, 60, 10, "attached,UTF-8", "you left it for another app"),
    ] {
        tmux.terminal(window, opened, used, flags);
        assert_eq!(asked(&mut ui, 20), Finished, "{why}");
    }
    // Used in the second it finished: it can't be told which was first.
    tmux.terminal(a, 60, 20, USED);
    assert_eq!(asked(&mut ui, 20), Finished);
    // Another window of the session: that agent is the one you look at.
    tmux.terminal(b, 60, 10, USED);
    assert_eq!(asked(&mut ui, 20), Finished);
    assert_eq!(ui.agents.states[1].2, Idle);
    for said in ["", "what is this\n", "1 2\n"] {
        *tmux.clients.lock().unwrap() = said.into();
        assert_eq!(asked(&mut ui, 20), Finished, "{said:?}");
    }
    // At least 5 seconds, also while you use it.
    tmux.terminal(a, 60, 1, USED);
    assert_eq!(asked(&mut ui, 3), Finished);
    assert_eq!(asked(&mut ui, 6), Idle);
    assert_eq!(crate::status::read(a), Idle);
    std::fs::remove_dir_all(dir).unwrap();
}

/// v9 ticket 184: what you do with it still counts at once.
#[test]
fn going_to_a_finished_tmux_agent_or_prompting_it_clears_it_at_once() {
    use crate::actions::{Action, Dispatcher, Step, Target};
    let (dir, mut ui, _midi, _clock, tmux) = tmux_agents("seen-now", &[("a", Finished)]);
    let name = "seen-now-a".to_owned();
    tmux.windows.lock().unwrap().push(name.clone());
    tmux.ask(&mut ui);
    tmux.answer(&mut ui);
    assert_eq!(states(&ui), [Finished]);
    let prompt = Action::Prompt {
        file: "hello".into(),
        target: Target::Agent(name.clone()),
        enter: true,
    };
    let jump = Action::TmuxJump(name.clone());
    let step = Action::Sequence(vec![Step::Do(jump.clone())]);
    for pressed in [prompt, jump, step] {
        ui.clear_attended(&pressed);
        assert_eq!(states(&ui), [Idle], "{pressed:?}");
        crate::status::write(&name, Finished).unwrap();
        ui.refresh_agent_states();
    }
    ui.clear_attended(&Action::TmuxJump("another".into()));
    assert_eq!(states(&ui), [Finished]);
    let mut config = mappings::load_config(&ui.path).unwrap();
    config.tmux_popup = true;
    mappings::save_config(&ui.path, &config).unwrap();
    ui.actions = Dispatcher::with(|_, _, _| Ok("shown".into()));
    ui.script = Some(Play {
        tmux_windows: "@1\tseen-now-a\n",
        ..Default::default()
    });
    let row = ui.agent_rows().remove(0);
    ui.go_to_agent(&row).unwrap();
    assert_eq!(states(&ui), [Idle]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// Each agent but the last changed after tmux was asked, and tmux says every window is gone.
#[test]
fn an_outdated_tmux_answer_clears_no_changed_agent() {
    let agents = [
        ("a", Thinking),
        ("b", Thinking),
        ("c", Finished),
        ("d", Thinking),
        ("e", Thinking), // stays as it is, so it is cleared
    ];
    let (dir, mut ui, _midi, _clock, tmux) = tmux_agents("late-agents", &agents);
    tmux.ask(&mut ui);
    crate::status::write("late-agents-a", Thinking).unwrap(); // reported again
    crate::status::write("late-agents-b", NeedsInput).unwrap(); // started again: a new state
    let mut config = mappings::load_config(&ui.path).unwrap();
    config.agents[2].window = "elsewhere".into();
    config.agents[3].host = mappings::Host::Orca;
    mappings::save_config(&ui.path, &config).unwrap();
    tmux.answer(&mut ui);
    assert_eq!(states(&ui)[..3], [Thinking, NeedsInput, Finished]);
    assert_eq!(crate::status::read("late-agents-d"), Thinking);
    assert_eq!(ui.agents.states[4].2, Idle);
    std::fs::remove_dir_all(dir).unwrap();
}

/// One step per press: a press goes to the agent of its own step only.
#[test]
fn a_step_per_press_clears_the_agent_it_goes_to_and_no_other() {
    use crate::actions::{Action, Dispatcher, Step};
    let agents = [("a", Finished), ("b", Finished)];
    let (dir, mut ui, _midi, _clock, tmux) = tmux_agents("press-seen", &agents);
    let names = ["a", "b"].map(|w| format!("press-seen-{w}"));
    tmux.windows.lock().unwrap().extend(names.clone());
    let steps = names.map(|name| Step::Do(Action::TmuxJump(name)));
    let x = Control::button(2);
    let on = Action::PressSequence(steps.into());
    let on = Mapping::new_action(x, mappings::Input::Pad, on).unwrap();
    mappings::save(&ui.path, std::slice::from_ref(&on)).unwrap();
    ui.run_mappings = vec![on];
    ui.actions = Dispatcher::with(|_, _, _| Ok("shown".into()));
    ui.refresh_agent_states();
    ui.act(x, true).unwrap();
    assert_eq!(states(&ui), [Idle, Finished]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// v9 ticket 184: you look at one of them; both say it at once, whether or not tmux answers.
#[test]
fn a_finish_is_said_before_tmux_answers() {
    let agents = [("a", Thinking), ("b", Thinking)];
    let (dir, mut ui, _midi, _clock, tmux) = tmux_agents("seen-agents", &agents);
    let names = ["a", "b"].map(|w| format!("seen-agents-{w}"));
    tmux.windows.lock().unwrap().extend(names.clone());
    tmux.terminal(&names[0], 60, 0, USED);
    tmux.ask(&mut ui);
    tmux.answer(&mut ui);
    for name in &names {
        crate::status::write(name, Finished).unwrap();
    }
    ui.refresh_agent_states();
    assert_eq!(states(&ui), [Finished, Finished]);
    tmux.answer(&mut ui); // asked before they finished
    tmux.answer(&mut ui);
    assert_eq!(states(&ui), [Finished, Finished]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// An agent that asked and is then finished stops asking at once, and going to it before tmux
/// has answered clears it.
#[test]
fn a_finished_agent_stops_asking_before_tmux_answers() {
    let agents = [("a", NeedsInput), ("b", Thinking)];
    let (dir, mut ui, _midi, _clock, tmux) = tmux_agents("asked-agents", &agents);
    let names = ["a", "b"].map(|w| format!("asked-agents-{w}"));
    tmux.windows.lock().unwrap().extend(names.clone());
    tmux.ask(&mut ui);
    tmux.answer(&mut ui);
    assert_eq!(ui.agents.states[0].2, NeedsInput);
    crate::status::write(&names[0], Finished).unwrap();
    ui.refresh_agent_states();
    assert_eq!(ui.agents.states[0].2, Finished);
    ui.clear_finished(&names[..1]);
    assert_eq!(ui.agents.states[0].2, Idle);
    assert_eq!(crate::status::read(&names[0]), Idle);
    std::fs::remove_dir_all(dir).unwrap();
}

/// v9 ticket 13: an old report counts while tmux says the agent's window is there, and is
/// unknown once tmux says it is gone, or can't say.
#[test]
fn an_old_report_counts_only_while_tmux_confirms_the_agent() {
    let agents = [("a", NeedsInput), ("b", Idle)];
    let (dir, mut ui, _midi, clock, tmux) = tmux_agents("old-agents", &agents);
    let names = ["a", "b"].map(|w| format!("old-agents-{w}"));
    tmux.windows.lock().unwrap().extend(names.clone());
    for name in &names {
        reported_ago(name, 3600);
    }
    let shown = |ui: &Terminal| [0, 1].map(|agent: usize| ui.agents.states[agent].2);
    tmux.ask(&mut ui);
    assert_eq!(shown(&ui), [NeedsInput, Idle], "tmux wasn't heard yet");
    tmux.answer(&mut ui);
    assert_eq!(shown(&ui), [NeedsInput, Idle], "both windows are there");
    // The idle one's window goes: nothing clears it, nothing confirms it.
    tmux.windows.lock().unwrap().truncate(1);
    clock.advance(Duration::from_secs(10)); // idle ones are asked about less often
    tmux.answer(&mut ui);
    tmux.answer(&mut ui);
    assert_eq!(shown(&ui), [NeedsInput, AgentState::StatusUnknown]);
    // tmux stops answering: one slow answer changes nothing, ten seconds of silence do.
    clock.advance(Duration::from_secs(2));
    ui.refresh_agent_states();
    assert_eq!(shown(&ui)[0], NeedsInput);
    clock.advance(Duration::from_secs(10));
    ui.refresh_agent_states();
    assert_eq!(shown(&ui), [AgentState::StatusUnknown; 2]);
    std::fs::remove_dir_all(dir).unwrap();
}

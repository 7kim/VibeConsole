//! v9 ticket 164: the controller answers an agent in Rex or herdr-core. Both hosts give the
//! answers recorded from the real ones; no program is started.

use super::*;
use crate::actions::Action;
use mappings::Host as Lives;
use std::sync::Mutex;
use vibeconsole_core::answer::Commands;
use vibeconsole_core::key::Key as K;

const HOSTS: [Lives; 2] = [Lives::Rex, Lives::Herdr];
const BLOCK: &str = "block:01a2add8-88ca-7e58-8959-403f84a1372a";
const AGENT_PID: u32 = 369809;
const UNREADABLE_PID: u32 = 7;

/// What the agent's terminal holds now.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Holds {
    Agent,
    Shell,
    /// Closed.
    Nothing,
    /// Rex: a program that can't be read; herdr: lost, being brought back.
    Unsure,
    /// The call hangs until it is stopped.
    Hangs,
}
/// Rex or herdr-core with an agent `tee` that waits.
#[derive(Clone)]
struct Fake {
    calls: Arc<Mutex<Vec<Vec<String>>>>,
    holds: Arc<Mutex<Holds>>,
}
impl Fake {
    fn new(host: Lives) -> (Self, Commands) {
        let fake = Self {
            calls: Default::default(),
            holds: Arc::new(Mutex::new(Holds::Agent)),
        };
        let recorded = match host {
            Lives::Rex => include_str!("../../../testdata/rex-agent.json"),
            _ => include_str!("../../../testdata/herdr-agent.json"),
        };
        let said: serde_json::Value = serde_json::from_str(recorded).unwrap();
        let it = fake.clone();
        let call = move |args: &[String], stop: &dyn Fn() -> bool| {
            it.calls.lock().unwrap().push(args.to_vec());
            let holds = *it.holds.lock().unwrap();
            if holds == Holds::Hangs {
                while !stop() {
                    std::thread::sleep(Duration::from_millis(1));
                }
                return Err("dispatch cancelled".into());
            }
            let part = match (args[0].as_str(), args.last().unwrap().as_str()) {
                ("ls", _) => "ls",
                ("block", "process") => match holds {
                    Holds::Shell => "process_restored",
                    Holds::Nothing => return Err(said["block_gone"].as_str().unwrap().into()),
                    Holds::Unsure => {
                        let hidden = serde_json::json!({"child": {"pid": UNREADABLE_PID}});
                        return Ok(hidden.to_string());
                    }
                    _ => "process",
                },
                ("block", "program_status") => "status",
                ("block", _) => "blocks",
                ("get", _) => match holds {
                    Holds::Shell => "get_restored",
                    Holds::Nothing => "get_ended",
                    Holds::Unsure => "get_lost",
                    _ => "get_blocked",
                },
                ("send-key", _) => return Ok(String::new()),
                ("keys", _) => "key_said",
                _ => panic!("{args:?}"),
            };
            Ok(said[part].to_string())
        };
        let ours = |pid, window: &str| {
            (pid != UNREADABLE_PID).then_some(pid == AGENT_PID && window == "tee")
        };
        let call = Arc::new(call);
        (fake, Commands { call, ours })
    }
    fn now(&self, holds: Holds) {
        *self.holds.lock().unwrap() = holds;
    }
    fn asked(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
    /// Its calls that aren't questions.
    fn did(&self) -> Vec<Vec<String>> {
        let calls = self.calls.lock().unwrap();
        let asks = |c: &&Vec<String>| !["ls", "block", "get"].contains(&c[0].as_str());
        calls.iter().filter(asks).cloned().collect()
    }
}
/// The exact command that presses `key`.
fn command(host: Lives, key: &str) -> Vec<String> {
    strings(&match host {
        Lives::Rex => ["send-key", "--autostart=false", "-b", BLOCK, key].to_vec(),
        _ => ["keys", "--json", "t9", key].to_vec(),
    })
}

struct Run {
    dir: PathBuf,
    ui: Terminal,
    ran: std::sync::mpsc::Receiver<Action>,
    clock: crate::gamepad::Clock,
    fake: Fake,
    midi: midi::FakeMidi,
    _installed: vibeconsole_core::FakeInstalled,
}
/// A session with a stand-in Xbox (Y answers the waiting agent, D-pad right is Shift+Space in
/// the answer layer) and pads: 37 types Down, 39 holds Shift.
fn session(name: &str, host: Lives) -> Run {
    let installed = vibeconsole_core::FakeInstalled::set(&["rex", "zrex", "herdr-core"]);
    let (dir, mut ui, ran, _) = configure_session(&format!("command-{name}"));
    let mut config = mappings::load_config(&ui.path).unwrap();
    let mut answer =
        Mapping::new_action(Control::button(Y), mappings::Input::Pad, Action::Answer).unwrap();
    answer.context = mappings::Context::xbox(1, 1);
    let mut refused = Mapping::new(Control::button(RIGHT), "Shift+Space", "tap").unwrap();
    refused.context = mappings::Context::Answer;
    config.mappings.extend([answer, refused]);
    mappings::save_config(&ui.path, &config).unwrap();
    ui.modes.verify_context(true);
    stand_in(&mut ui);
    let clock = stop_clock(&mut ui);
    let (input, midi) = midi::Input::fake();
    ui.input = Some(input);
    ui.status_at = Instant::now() + Duration::from_secs(3600); // keep the fake agents
    ui.agents.states = vec![("tee".into(), "tee".into(), AgentState::NeedsDecision)];
    ui.agents.places = vec![(host, None)];
    let (fake, commands) = Fake::new(host);
    ui.refresh.commands = Some(commands);
    Run {
        dir,
        ui,
        ran,
        clock,
        fake,
        midi,
        _installed: installed,
    }
}
const A: u8 = 0;
const B: u8 = 1;
const X: u8 = 2;
const Y: u8 = 3;
const UP: u8 = 13;
const DOWN: u8 = 14;
const RIGHT: u8 = 16;

impl Run {
    fn button(&mut self, button: u8, down: bool) {
        xbox(&mut self.ui, Control::button(button), down);
    }
    fn tap(&mut self, button: u8) {
        self.button(button, true);
        self.button(button, false);
    }
    /// Time goes by.
    fn passes(&mut self, by: Duration) {
        self.clock.advance(by);
        self.ui.tick().unwrap();
    }
    fn hold(&mut self, button: u8) {
        self.button(button, true);
        self.passes(crate::keyboard::ARM);
        self.button(button, false);
    }
    /// Ticks until `ok`: the host is asked on a thread of its own.
    fn until(&mut self, what: &str, ok: impl Fn(&Self) -> bool) {
        let end = Instant::now() + Duration::from_secs(30);
        while !ok(self) {
            let (did, notice) = (self.fake.did(), &self.ui.notice);
            assert!(Instant::now() < end, "{what}: {did:?} {notice}");
            std::thread::sleep(Duration::from_millis(1));
            self.ui.tick().unwrap();
        }
    }
    fn answering(&mut self) {
        self.tap(Y);
        self.answers("tee");
    }
    /// The button's own doing, before the host has answered.
    fn answer_next(&mut self, agent: &str) {
        self.ui.answer_next().unwrap();
        self.answers(agent);
    }
    fn answers(&self, agent: &str) {
        let notice = &self.ui.notice;
        assert!(
            notice.starts_with(&format!("Answering {agent} ")),
            "{notice}"
        );
    }
    /// No thread asks the host any more: nothing can be sent later.
    fn quiet(&mut self) {
        self.until("the thread to end", |r| {
            Arc::strong_count(&r.ui.refresh.commands.as_ref().unwrap().call) == 1
        });
    }
    fn typed(&self) -> Vec<(K, bool)> {
        self.ui.output.as_ref().unwrap().recorded.clone()
    }
    fn end(self) {
        std::fs::remove_dir_all(self.dir).unwrap();
    }
}

#[test]
fn each_answer_key_is_one_exact_command_to_the_agents_own_terminal() {
    for host in HOSTS {
        let mut run = session("keys", host);
        run.answering();
        assert!(
            run.ui.notice.contains("A held 1 s accepts")
                && run.ui.notice.contains("X held 1 s allows"),
            "{}",
            run.ui.notice
        );
        let shown = match host {
            Lives::Rex => Action::RexAttach("tee".into()),
            _ => Action::HerdrFocus("tee".into()),
        };
        run.until("the agent to be shown", |r| !r.ui.actions.busy());
        assert_eq!(run.ran.try_recv().unwrap(), shown);
        // Pressed one after another: they leave in that order.
        let moves = [14, 15, 13, 14];
        for button in moves {
            run.tap(button);
        }
        run.tap(B);
        run.hold(A);
        run.hold(X);
        run.until("seven keys", |r| r.fake.did().len() >= 7);
        let layer = crate::gamepad::answer_defaults();
        let named = moves.map(|b| {
            let pad = Control::button(b);
            let keys = (layer.iter().find(|m| m.control == pad)).map(|m| m.keys.clone());
            keys.unwrap()[0].to_lowercase()
        });
        let mut keys = named.iter().map(String::as_str).collect::<Vec<_>>();
        keys.extend(["escape", "enter", "shift+tab"]);
        assert_eq!(
            run.fake.did(),
            keys.iter().map(|k| command(host, k)).collect::<Vec<_>>()
        );
        // Each was checked just before: the call before a key asks that same terminal.
        let calls = run.fake.calls.lock().unwrap().clone();
        for (i, call) in calls.iter().enumerate() {
            if ["send-key", "keys"].contains(&call[0].as_str()) {
                let at = [BLOCK, "t9"][usize::from(host != Lives::Rex)];
                assert!(["block", "get"].contains(&calls[i - 1][0].as_str()));
                assert!(calls[i - 1].iter().any(|a| a == at), "{:?}", calls[i - 1]);
            }
        }
        // One the host would change is refused by name.
        run.hold(RIGHT);
        let refused = format!("Shift+Space is unavailable on {}", host.text());
        assert!(run.ui.notice.contains(&refused), "{}", run.ui.notice);
        assert_eq!(run.fake.did().len(), 7);
        assert!(run.typed().is_empty(), "nothing reaches the keyboard");
        run.end();
    }
}

#[test]
fn a_terminal_that_no_longer_holds_the_agent_gets_nothing_and_ends_it() {
    let ended = "it ended, or another program is in its terminal now";
    for host in HOSTS {
        let unsure = match host {
            Lives::Rex => "can't be read",
            _ => "was lost",
        };
        for (holds, why) in [
            (Holds::Shell, ended),
            (Holds::Nothing, ended),
            (Holds::Unsure, unsure),
        ] {
            let mut run = session("gone", host);
            run.answering();
            run.tap(DOWN);
            run.until("a key", |r| r.fake.did().len() == 1);
            run.fake.now(holds);
            run.tap(DOWN);
            run.tap(B);
            run.until("Answer mode to end", |r| r.ui.answer.is_none());
            let notice = run.ui.notice.clone();
            assert!(
                notice.starts_with("Answer mode ended: tee: ") && notice.contains(why),
                "{holds:?}: {notice}"
            );
            run.quiet();
            assert_eq!(run.fake.did().len(), 1, "{holds:?}: {:?}", run.fake.did());
            run.end();
        }
        // It was gone already as Answer mode began: a key pressed meanwhile isn't sent.
        let mut run = session("gone-first", host);
        run.fake.now(Holds::Shell);
        run.answer_next("tee");
        run.tap(DOWN);
        run.until("Answer mode to end", |r| r.ui.answer.is_none());
        assert!(run.ui.notice.contains("isn't running"), "{}", run.ui.notice);
        run.quiet();
        assert!(run.fake.did().is_empty());
        run.end();
    }
}

#[test]
fn accepting_takes_a_one_second_hold_that_release_pause_or_leaving_cancels() {
    for host in HOSTS {
        let mut run = session("hold", host);
        // Nothing proves the agent is in front, whatever is focused.
        run.ui.last_focus = Some("org.gnome.Ptyxis.desktop".into());
        run.answering();
        for button in [A, X] {
            run.tap(button);
            assert!(
                run.ui.notice.contains("hold 1 s to accept"),
                "{}",
                run.ui.notice
            );
            run.button(button, true);
            run.passes(crate::keyboard::ARM / 2);
            run.button(button, false);
            run.passes(crate::keyboard::ARM);
        }
        // Left while A is held: B held one second, then a pause.
        run.button(A, true);
        run.clock.advance(crate::keyboard::ARM / 2);
        run.ui.end_answer("left").unwrap();
        run.passes(crate::keyboard::ARM);
        run.button(A, false);
        run.answering();
        run.button(A, true);
        run.clock.advance(crate::keyboard::ARM / 2);
        run.ui.pause(PauseCause::PauseCommand).unwrap();
        assert!(run.ui.answer.is_none());
        run.passes(crate::keyboard::ARM);
        run.quiet();
        assert!(run.fake.did().is_empty(), "{:?}", run.fake.did());
        run.end();
    }
}

#[test]
fn a_call_that_hangs_holds_no_press_and_its_key_is_never_sent_late() {
    for host in HOSTS {
        let mut run = session("hangs", host);
        run.answering();
        run.tap(DOWN);
        run.until("a key", |r| r.fake.did().len() == 1);
        // Each press comes back while the host hangs (the clock stands still).
        let hang = |run: &mut Run| {
            let asked = run.fake.asked();
            run.fake.now(Holds::Hangs);
            run.tap(DOWN);
            run.tap(B);
            run.until("the host to be asked", |r| r.fake.asked() > asked);
            assert!(run.ui.answer.is_some());
        };
        // A transition that stays in Answer mode drops both; the next press goes out.
        hang(&mut run);
        run.ui.release_all(ModeCause::ReleaseAll).unwrap();
        run.fake.now(Holds::Agent);
        run.tap(UP);
        run.until("the next key", |r| r.fake.did().len() == 2);
        assert_eq!(run.fake.did()[1], command(host, "up"));
        // Leaving drops them too.
        hang(&mut run);
        run.ui.end_answer("left").unwrap();
        run.quiet();
        assert_eq!(run.fake.did().len(), 2, "{:?}", run.fake.did());
        // Nobody leaves: after 2 seconds it gives up, and says so.
        run.fake.now(Holds::Agent);
        run.answering();
        run.tap(DOWN);
        run.until("a key", |r| r.fake.did().len() == 3);
        hang(&mut run);
        run.clock.advance(Duration::from_secs(2));
        run.until("Answer mode to end", |r| r.ui.answer.is_none());
        assert!(
            run.ui.notice.contains("didn't answer within 2 s"),
            "{}",
            run.ui.notice
        );
        run.quiet();
        assert_eq!(run.fake.did().len(), 3, "{:?}", run.fake.did());
        run.end();
    }
}

#[test]
fn y_goes_between_a_tmux_agent_and_one_reached_by_a_command() {
    for host in HOSTS {
        let mut run = session("next", host);
        let tmux = ("mux".into(), "w1".into(), AgentState::NeedsDecision);
        run.ui.agents.states.push(tmux);
        run.ui.agents.places.push((Lives::Tmux, None));
        let ago = |s| Instant::now().checked_sub(Duration::from_secs(s)).unwrap();
        for (name, wait) in [("tee", 60), ("mux", 10)] {
            let since = (AgentState::NeedsDecision, ago(wait));
            run.ui.agents.since.insert(name.into(), since);
        }
        run.ui.script = Some(Play {
            tmux_windows: "@1\tw1\n",
            tmux_panes: "%7\n",
            tmux_clients: "/dev/pts/3\n",
            ..Play::default()
        });
        run.answering();
        run.tap(DOWN);
        run.until("a key", |r| r.fake.did().len() == 1);
        for to in ["mux", "tee"] {
            // Shift held on a pad; a pad press and an Xbox press nobody read yet.
            run.midi.send([0x99, 39, 60]);
            run.ui.tick().unwrap();
            assert_eq!(run.typed().last(), Some(&(K::KEY_LEFTSHIFT, true)));
            run.midi.send([0x99, 37, 60]);
            run.ui
                .gamepad
                .as_mut()
                .unwrap()
                .stand_in_button(Control::button(DOWN), true);
            run.ui.answer_next().unwrap();
            assert_eq!(run.typed().last(), Some(&(K::KEY_LEFTSHIFT, false)));
            let said = format!("Answering {to}");
            assert!(run.ui.notice.starts_with(&said), "{}", run.ui.notice);
            run.ui.tick().unwrap();
            run.ui
                .gamepad
                .as_mut()
                .unwrap()
                .stand_in_button(Control::button(DOWN), false);
            run.midi.send([0x89, 37, 0]);
            run.midi.send([0x89, 39, 0]);
            run.ui.tick().unwrap();
        }
        assert!(
            (run.typed().iter()).all(|(key, _)| *key == K::KEY_LEFTSHIFT),
            "a queued press fired: {:?}",
            run.typed()
        );
        let ran = run.ui.script.as_ref().unwrap().ran.clone();
        assert!(!ran.iter().any(|l| l.contains("send-keys")), "{ran:?}");
        // The next press goes to the one answered now; then it has its answer: on to the other.
        run.tap(B);
        run.until("the next key", |r| r.fake.did().len() >= 2);
        assert_eq!(
            run.fake.did(),
            [command(host, "down"), command(host, "escape")]
        );
        run.ui.agents.states[0].2 = AgentState::Thinking;
        run.ui.tick().unwrap();
        assert!(
            run.ui.notice.starts_with("Answering mux"),
            "{}",
            run.ui.notice
        );
        run.quiet();
        run.end();
    }
}

/// One whose terminal can't be found doesn't keep the button from the next one.
#[test]
fn the_press_after_an_agent_that_was_gone_goes_on_to_the_next() {
    let mut run = session("gone-next", Lives::Rex);
    let other = ("bee".into(), "bee".into(), AgentState::NeedsInput);
    run.ui.agents.states.push(other);
    run.ui.agents.places.push((Lives::Rex, None));
    run.fake.now(Holds::Shell);
    run.answer_next("tee");
    run.until("Answer mode to end", |r| r.ui.answer.is_none());
    run.answer_next("bee");
    run.end();
}

#[test]
fn an_agent_that_cant_be_shown_is_still_answered_and_the_reason_is_said() {
    let mut run = session("unseen", Lives::Rex);
    run.ui.actions = crate::actions::Dispatcher::with(|_, _, _| {
        Err("zrex isn't installed; Go to needs it".into())
    });
    // An error of before: the screen shows one instead of the notice.
    run.ui.error = "the agent is waiting; use Answer mode".into();
    run.answer_next("tee");
    run.until("the reason", |r| r.ui.notice.contains("isn't shown"));
    let said = "tee isn't shown: zrex isn't installed; Go to needs it · Answering tee ";
    assert!(run.ui.notice.starts_with(said), "{}", run.ui.notice);
    assert_eq!(run.ui.error, "", "nothing hides what Answer mode says");
    run.tap(DOWN);
    run.until("a key", |r| r.fake.did().len() == 1);
    run.end();
}

#[test]
fn without_herdr_core_the_agent_is_opened_and_gets_no_key() {
    let mut run = session("old-herdr", Lives::Herdr);
    let _old = vibeconsole_core::FakeInstalled::set(&["herdr"]);
    let mut config = mappings::load_config(&run.ui.path).unwrap();
    let mut agent = mappings::Agent::new("tee", "claude", "tee").unwrap();
    agent.host = Lives::Herdr;
    config.agents = vec![agent];
    mappings::save_config(&run.ui.path, &config).unwrap();
    run.ui.answer_next().unwrap();
    assert!(
        run.ui.notice.contains("answering is unavailable on herdr"),
        "{}",
        run.ui.notice
    );
    assert!(run.ui.answer.is_none());
    run.tap(DOWN);
    run.until("it to be opened", |r| !r.ui.actions.busy());
    assert_eq!(
        run.ran.try_recv().unwrap(),
        Action::HerdrFocus("tee".into())
    );
    assert_eq!(run.fake.asked(), 0);
    run.end();
}

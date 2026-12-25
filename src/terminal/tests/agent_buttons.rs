//! v9 ticket 24: what Enter on an agent offers on 1 Live, the one-second hold, the "close when
//! finished" mark, and the tmux pop-up switch.

use super::agent_state::with_agents;
use super::*;
use crate::actions::{Action, Target};
use AgentState::{Finished, Idle, NeedsDecision, NeedsInput, Thinking};
use Key::*;
use mappings::Host as Lives;

const SOON: Duration = Duration::from_secs(5);
type Ran = std::sync::mpsc::Receiver<Action>;
/// A session whose worker records its jobs and answers each with `says`.
fn agents(
    name: &str,
    list: &[(&str, Lives)],
    says: std::result::Result<&'static str, &'static str>,
) -> (PathBuf, Terminal, Ran) {
    let (dir, mut ui) = with_agents(name, list);
    let (sent, ran) = std::sync::mpsc::channel();
    ui.actions = crate::actions::Dispatcher::with(move |action, _, _| {
        sent.send(action.clone()).unwrap();
        Ok(says?.into())
    });
    ui.refresh_agent_states();
    (dir, ui, ran)
}
/// Enter on the first agent row of 1 Live, then `steps`, then Esc; the screens.
fn on_live(ui: &mut Terminal, steps: Vec<Step>) -> String {
    ui.tab = 0;
    ui.live_start = true;
    ui.at_menu = true;
    ui.script = Some(Play {
        steps: ([Step::Key(Enter)].into_iter())
            .chain(steps)
            .chain([Step::Key(Escape)])
            .collect(),
        ..Default::default()
    });
    assert_eq!(command_menu(ui).unwrap(), None);
    let play = ui.script.take().unwrap();
    assert!(play.steps.is_empty(), "{} steps left", play.steps.len());
    play.screens.join("\n----\n")
}
fn keys(keys: &[Key]) -> Vec<Step> {
    keys.iter().copied().map(Step::Key).collect()
}
/// A held Enter as a terminal gives it: a press again and again, 30 ms apart.
fn held(ms: u64) -> Vec<Step> {
    (0..=ms / 30)
        .flat_map(|_| [Step::Key(Enter), Step::Advance(Duration::from_millis(30))])
        .collect()
}
fn no_job(ran: &Ran) {
    assert!(ran.recv_timeout(Duration::from_millis(100)).is_err());
}
fn answered(ui: &mut Terminal) {
    let until = Instant::now() + SOON;
    while ui.notice.is_empty() && ui.error.is_empty() && Instant::now() < until {
        ui.take_results();
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_saved_prompt_goes_to_the_agent_and_enter_on_it() {
    let (dir, mut ui, ran) = agents("buttons-send", &[("bt-send", Lives::Rex)], Ok("sent"));
    let prompts = crate::actions::prompts_dir_for(&ui.path).unwrap();
    std::fs::create_dir_all(&prompts).unwrap();
    std::fs::write(prompts.join("zz-review"), "Review it\n").unwrap();
    let at = prompt_files(&prompts)
        .unwrap()
        .iter()
        .position(|f| f == "zz-review")
        .unwrap();
    let mut steps = keys(&[Down, Enter]);
    steps.extend(keys(&vec![Down; at]));
    steps.extend(keys(&[Enter]));
    let screens = on_live(&mut ui, steps);
    for row in [
        "Go to it",
        "Send a prompt",
        "Close when finished",
        "Close now",
    ] {
        assert!(screens.contains(row), "{row}: {screens}");
    }
    assert_eq!(
        ran.recv_timeout(SOON).unwrap(),
        Action::Prompt {
            file: "zz-review".into(),
            target: Target::Agent("bt-send".into()),
            enter: true
        }
    );
    // Words and Enter sent to a question would answer it.
    crate::status::write("bt-send", NeedsDecision).unwrap();
    ui.agents.states[0].2 = NeedsDecision;
    let screens = on_live(&mut ui, keys(&[Down, Enter]));
    assert!(
        screens.contains("Send a prompt (unavailable: "),
        "{screens}"
    );
    no_job(&ran);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn close_now_needs_enter_held_for_one_second() {
    let (dir, mut ui, ran) = agents("buttons-now", &[("bt-now", Lives::Tmux)], Ok("Closed"));
    let to_close = || keys(&[Up, Enter]); // the last row
    let steps = |more: Vec<Step>| to_close().into_iter().chain(more).collect::<Vec<_>>();
    // Too short, tapped again and again, or another key: nothing.
    let mut short = held(600);
    short.push(Step::Advance(Duration::from_millis(400)));
    short.extend(held(600));
    short.extend(keys(&[Escape]));
    on_live(&mut ui, steps(short));
    no_job(&ran);
    let taps = (0..12)
        .flat_map(|_| [Step::Key(Enter), Step::Advance(Duration::from_millis(200))])
        .chain(keys(&[Escape]))
        .collect();
    on_live(&mut ui, steps(taps));
    no_job(&ran);
    // A pause in the middle cancels it, held on or not.
    let mut paused = held(600);
    paused.push(Step::With(Box::new(|ui| {
        ui.pause(PauseCause::PauseCommand)
    })));
    on_live(&mut ui, steps(paused));
    no_job(&ran);
    let screens = on_live(&mut ui, steps(held(1020)));
    assert!(screens.contains("Close bt-now?"), "{screens}");
    let close = Action::CloseAgent {
        agent: "bt-now".into(),
        finished: false,
    };
    assert_eq!(ran.recv_timeout(SOON).unwrap(), close);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_controllers_button_closes_after_one_second_too() {
    let (dir, mut ui, ran) = agents("buttons-pad", &[("bt-pad", Lives::Tmux)], Ok("Closed"));
    ui.terminal_focus = Some(true);
    let a = Control::button(0);
    let (down, up) = (
        || Step::With(Box::new(move |ui| drop_bool(ui.menu_pad(&Event::Press(a))))),
        || {
            Step::With(Box::new(move |ui| {
                drop_bool(ui.menu_pad(&Event::UnmatchedRelease(a)))
            }))
        },
    );
    let wait = |ms| Step::Advance(Duration::from_millis(ms));
    let mut steps = keys(&[Up]);
    steps.extend([down(), wait(700), up(), wait(700)]);
    steps.extend(keys(&[Escape]));
    on_live(&mut ui, steps);
    no_job(&ran);
    let mut steps = keys(&[Up]);
    steps.extend([down(), wait(1000), up()]);
    on_live(&mut ui, steps);
    assert!(ran.recv_timeout(SOON).is_ok());
    std::fs::remove_dir_all(dir).unwrap();
}
fn drop_bool(taken: bool) -> Result<()> {
    assert!(taken);
    Ok(())
}

/// The mark is on the row, stays through other pages, can be undone, and an agent that asks
/// something is never closed.
#[test]
fn close_when_finished_waits_for_done() {
    let (dir, mut ui, ran) = agents("buttons-mark", &[("bt-mark", Lives::Tmux)], Ok("Closed"));
    let look = |ui: &mut Terminal, state| {
        crate::status::write("bt-mark", state).unwrap();
        ui.refresh_agent_states();
    };
    let row = |ui: &mut Terminal| {
        [false, true].map(|cards| {
            ui.pages.agent_cards = cards;
            let shown = (ui.tab_panes(0, 140, usize::MAX).into_iter())
                .flat_map(|(_, entries)| entries)
                .flat_map(|(lines, _)| lines)
                .collect::<Vec<_>>()
                .join("\n");
            shown.contains("closes when finished")
        })
    };
    let mark = || keys(&[Down, Down, Enter]);
    look(&mut ui, Idle);
    let screens = on_live(&mut ui, mark());
    assert!(
        screens.contains("Close when finished (unavailable: "),
        "{screens}"
    );
    look(&mut ui, Thinking);
    on_live(&mut ui, mark());
    assert_eq!(row(&mut ui), [true; 2]);
    let screens = on_live(&mut ui, mark());
    assert!(screens.contains("Keep it open"), "{screens}");
    assert_eq!(row(&mut ui), [false; 2], "undone");
    on_live(&mut ui, mark());
    ui.tab = 4;
    for state in [NeedsInput, NeedsDecision, Thinking] {
        look(&mut ui, state);
        no_job(&ran);
    }
    assert_eq!(row(&mut ui), [true; 2], "kept through a page change");
    ui.notice.clear();
    look(&mut ui, Finished);
    look(&mut ui, Finished); // sent once
    let close = Action::CloseAgent {
        agent: "bt-mark".into(),
        finished: true,
    };
    assert_eq!(ran.recv_timeout(SOON).unwrap(), close);
    answered(&mut ui);
    assert_eq!(ui.notice, "Closed");
    assert_eq!(row(&mut ui), [false; 2]);
    no_job(&ran);

    // It stopped without finishing (interrupted, failed): left open, and said.
    look(&mut ui, Thinking);
    on_live(&mut ui, mark());
    look(&mut ui, Idle);
    assert!(ui.notice.contains("left open"), "{}", ui.notice);
    look(&mut ui, Finished);
    no_job(&ran);
    std::fs::remove_dir_all(dir).unwrap();
}

/// The worker asks the host again; what it finds at work keeps its mark.
#[test]
fn an_agent_that_works_on_after_all_keeps_its_mark() {
    let not = "close bt-again: left open: it isn't finished (WORKING)";
    assert!(not.contains(vibeconsole_core::closing::NOT_FINISHED));
    let (dir, mut ui, ran) = agents("buttons-again", &[("bt-again", Lives::Tmux)], Err(not));
    crate::status::write("bt-again", Thinking).unwrap();
    ui.refresh_agent_states();
    on_live(&mut ui, keys(&[Down, Down, Enter]));
    crate::status::write("bt-again", Finished).unwrap();
    ui.refresh_agent_states();
    ran.recv_timeout(SOON).unwrap();
    let until = Instant::now() + SOON;
    while ui.agents.closing["bt-again"] == Closing::Sent && Instant::now() < until {
        ui.take_results();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(matches!(ui.agents.closing["bt-again"], Closing::Again(_)));
    ui.refresh_agent_states();
    no_job(&ran); // not at once again
    std::fs::remove_dir_all(dir).unwrap();
}

/// Its window went (a crash, closed by hand) while its last report says it works: the mark goes
/// too, or its next run would be closed.
#[test]
fn a_tmux_agent_whose_window_is_gone_loses_its_mark() {
    let (dir, mut ui, ran) = agents("buttons-gone", &[("bt-gone", Lives::Tmux)], Ok("Closed"));
    crate::status::write("bt-gone", Thinking).unwrap();
    ui.refresh_agent_states();
    on_live(&mut ui, keys(&[Down, Down, Enter]));
    assert!(ui.agents.closing.contains_key("bt-gone"));
    ui.refresh.there.insert("bt-gone".into(), false);
    ui.close_finished();
    assert!(ui.agents.closing.is_empty());
    assert!(ui.notice.contains("has ended"), "{}", ui.notice);
    no_job(&ran);
    std::fs::remove_dir_all(dir).unwrap();
}

/// What changed while a menu was open counts, not what its row said.
#[test]
fn an_open_menu_asks_again_before_it_acts() {
    let (dir, mut ui, ran) = agents("buttons-late", &[("bt-late", Lives::Tmux)], Ok("sent"));
    let prompts = crate::actions::prompts_dir_for(&ui.path).unwrap();
    std::fs::create_dir_all(&prompts).unwrap();
    std::fs::write(prompts.join("aa"), "Review it\n").unwrap();
    crate::status::write("bt-late", Thinking).unwrap();
    ui.refresh_agent_states();
    let mut steps = keys(&[Down, Enter]);
    steps.push(Step::With(Box::new(|_| {
        crate::status::write("bt-late", NeedsDecision)
    })));
    steps.extend(keys(&[Enter]));
    on_live(&mut ui, steps);
    no_job(&ran);
    assert!(ui.notice.contains("asking you"), "{}", ui.notice);

    ui.agents.closing.insert("bt-late".into(), Closing::Waiting);
    let mut steps = keys(&[Down, Down]);
    steps.push(Step::With(Box::new(|ui| {
        ui.agents.closing.clear(); // closed meanwhile
        Ok(())
    })));
    steps.extend(keys(&[Enter]));
    on_live(&mut ui, steps);
    assert!(!ui.notice.contains("stays open"), "{}", ui.notice);
    std::fs::remove_dir_all(dir).unwrap();
}

/// A host without hooks says finished, no file does: going to it keeps that until it's closed.
#[test]
fn going_to_a_marked_agent_keeps_its_finish() {
    let (dir, mut ui, _ran) = agents("buttons-goto", &[("bt-goto", Lives::Rex)], Ok("done"));
    ui.agents.states[0].2 = Finished;
    ui.agents.closing.insert("bt-goto".into(), Closing::Waiting);
    ui.clear_finished(&["bt-goto".into()]);
    assert_eq!(ui.agents.states[0].2, Finished);
    ui.agents.closing.clear();
    ui.clear_finished(&["bt-goto".into()]);
    assert_eq!(ui.agents.states[0].2, Idle);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_close_that_a_transition_dropped_is_said() {
    let (dir, mut ui, _ran) = agents("buttons-drop", &[("bt-drop", Lives::Tmux)], Ok("Closed"));
    ui.actions = crate::actions::Dispatcher::with(|_, _, cancelled| {
        while !cancelled() {
            std::thread::sleep(Duration::from_millis(5));
        }
        Err("cancelled".into())
    });
    let mut steps = keys(&[Up, Enter]);
    steps.extend(held(1020));
    on_live(&mut ui, steps);
    ui.pause(PauseCause::PauseCommand).unwrap();
    assert!(ui.error.contains("bt-drop"), "{}", ui.error);
    ui.error.clear();
    ui.pause(PauseCause::PauseCommand).unwrap();
    assert!(!ui.error.contains("bt-drop"), "said once");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_t3_agent_says_why_it_cannot_be_closed() {
    let (dir, mut ui, ran) = agents("buttons-t3", &[("bt-t3", Lives::T3)], Ok("Closed"));
    let screens = on_live(&mut ui, keys(&[Up, Enter]));
    let why = "Close now (unavailable: archive its thread in T3 Code)";
    assert!(screens.contains(why), "{screens}");
    no_job(&ran);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_pop_up_switch_is_saved_and_says_what_it_does() {
    let (dir, ui, _ran) = agents("buttons-pop", &[], Ok("done"));
    let popup = || mappings::load_config(&ui.path).unwrap().tmux_popup;
    assert!(!popup(), "off as shipped");
    let press = |keys: &[Key]| {
        let mut script = Script {
            keys: keys.to_vec().into(),
            ..Default::default()
        };
        tmux_popup_menu(&mut script, &ui.path).unwrap();
    };
    press(&[Enter]);
    assert!(popup());
    press(&[Escape]);
    assert!(popup());
    press(&[Down, Enter]);
    assert!(!popup());
    std::fs::remove_dir_all(dir).unwrap();
}

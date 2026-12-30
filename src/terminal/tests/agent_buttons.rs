//! v9 ticket 24: what Enter on an agent offers on 1 Live and 3 Agents, the one-second hold, the "close when
//! finished" mark, and the tmux pop-up switch.

use super::super::agent_buttons::AgentDo;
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
    let screens = on_live(&mut ui, pick_row(3));
    let why = "Close now (unavailable: archive its thread in T3 Code)";
    assert!(screens.contains(why), "{screens}");
    no_job(&ran);
    std::fs::remove_dir_all(dir).unwrap();
}

/// v9 ticket 183: a T3 Code agent's menu offers Settle its thread, unavailable with why while
/// it works or waits; picked when it can't, it says why and starts no job. Close now keeps its
/// own reason, and an agent elsewhere has no such row.
#[test]
fn a_t3_agent_settles_its_thread_only_once_its_turn_is_over() {
    let (dir, mut ui, ran) = agents("buttons-settle", &[("bt-settle", Lives::T3)], Ok("Closed"));
    for (state, why) in [
        (Thinking, "it is working; settle it once its turn is over"),
        (NeedsInput, "it is waiting for your answer in T3 Code"),
    ] {
        ui.agents.states[0].2 = state;
        let screens = on_live(&mut ui, pick_row(4));
        assert!(
            // The row is cut at the pane's width.
            screens.contains(&format!("Settle its thread (unavailable: {}", &why[..20])),
            "{screens}"
        );
        assert!(
            screens.contains("Close now (unavailable: archive its thread in T3 Code)"),
            "{screens}"
        );
        assert_eq!(
            ui.notice,
            format!("bt-settle: Settle its thread is unavailable: {why}")
        );
        no_job(&ran);
    }
    std::fs::remove_dir_all(dir).unwrap();
    let (dir, mut ui, _ran) = agents("buttons-no-settle", &[("bt-tmux", Lives::Tmux)], Ok("ok"));
    let screens = on_live(&mut ui, keys(&[Escape]));
    assert!(!screens.contains("Settle its thread"), "{screens}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// Recorded T3 Code thread JSON, as `core`'s tests use it.
fn t3_recorded(part: &str) -> String {
    let all: serde_json::Value =
        serde_json::from_str(include_str!("../../../testdata/t3-threads.json")).unwrap();
    all[part].to_string()
}
/// A T3 Code agent whose worker runs `t3::settle_with` through `run`, as the real worker does.
fn settling(
    name: &str,
    agent: &str,
    run: impl FnMut(&[String]) -> std::result::Result<String, String> + Send + 'static,
) -> (PathBuf, Terminal, Ran) {
    let (dir, mut ui) = with_agents(name, &[(agent, Lives::T3)]);
    let (sent, ran) = std::sync::mpsc::channel();
    let run = std::sync::Mutex::new(run);
    ui.actions = crate::actions::Dispatcher::with(move |action, _, _| {
        sent.send(action.clone()).unwrap();
        match action {
            Action::SettleAgent { agent } => {
                vibeconsole_core::t3::settle_with(agent, &mut |args| {
                    (run.lock().unwrap_or_else(|e| e.into_inner()))(args).map_err(Into::into)
                })
            }
            _ => Ok("Closed".into()),
        }
    });
    ui.refresh_agent_states();
    (dir, ui, ran)
}
/// The worker's settle result, once it is no longer "Settling …".
fn settle_answered(ui: &mut Terminal) {
    let until = Instant::now() + SOON;
    while Instant::now() < until {
        ui.take_results();
        if !ui.notice.starts_with("Settling ") || !ui.error.is_empty() {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A finished T3 Code thread with a saved id is settled on the worker: one `t3 thread settle`
/// for that id, the notice says so, and a missing thread or a failed `t3` is the worker's error.
#[test]
fn a_finished_t3_thread_is_settled_from_its_menu() {
    let agent = "bt-settle-done";
    vibeconsole_core::t3::forget(agent).unwrap();
    let (dir, mut ui, ran) = settling("buttons-settle-done", agent, {
        let mut done = false;
        let settled = {
            let mut value: serde_json::Value = serde_json::from_str(&t3_recorded("done")).unwrap();
            value["thread"]["settled"] = true.into();
            value.to_string()
        };
        move |args| match args[1].as_str() {
            "settle" => {
                done = true;
                Ok(String::new())
            }
            _ if done => Ok(settled.clone()),
            _ => Ok(t3_recorded("done")),
        }
    });
    let folder = dir.to_str().unwrap();
    vibeconsole_core::t3::prompt(agent, folder, "t3", "first", &mut |_| {
        Ok(t3_recorded("start"))
    })
    .unwrap();
    vibeconsole_core::t3::answered(agent, Some(vibeconsole_core::t3::Seen::Unknown));
    let id = vibeconsole_core::t3::saved_thread(agent).unwrap();
    ui.agents.states[0].2 = Finished;
    on_live(&mut ui, pick_row(4));
    assert_eq!(
        ran.recv_timeout(SOON).unwrap(),
        Action::SettleAgent {
            agent: agent.into()
        }
    );
    settle_answered(&mut ui);
    assert_eq!(
        ui.notice,
        format!("Settled {agent}'s thread; its next prompt brings it back.")
    );
    assert!(ui.error.is_empty(), "{}", ui.error);
    assert_eq!(
        vibeconsole_core::t3::saved_thread(agent).as_deref(),
        Some(id.as_str())
    );
    let screens = on_live(&mut ui, keys(&[Escape]));
    assert!(screens.contains("IDLE"), "{screens}");
    vibeconsole_core::t3::forget(agent).unwrap();
    std::fs::remove_dir_all(dir).unwrap();

    // Its turn is over, but it has no thread yet: unavailable, and no job.
    let agent = "bt-settle-none";
    vibeconsole_core::t3::forget(agent).unwrap();
    let (dir, mut ui, ran) = settling("buttons-settle-none", agent, |_| {
        panic!("nothing is asked of t3")
    });
    ui.agents.states[0].2 = Idle;
    on_live(&mut ui, pick_row(4));
    assert_eq!(
        ui.notice,
        "bt-settle-none: Settle its thread is unavailable: no T3 Code thread yet; its first prompt starts one"
    );
    no_job(&ran);
    std::fs::remove_dir_all(dir).unwrap();

    // `t3` fails on the first show: the worker's error, and the thread is left unsettled.
    let agent = "bt-settle-fail";
    vibeconsole_core::t3::forget(agent).unwrap();
    let (dir, mut ui, ran) = settling(
        "buttons-settle-fail",
        agent,
        |_| Err("t3: timed out".into()),
    );
    let folder = dir.to_str().unwrap();
    vibeconsole_core::t3::prompt(agent, folder, "t3", "first", &mut |_| {
        Ok(t3_recorded("start"))
    })
    .unwrap();
    vibeconsole_core::t3::answered(agent, Some(vibeconsole_core::t3::Seen::Unknown));
    ui.agents.states[0].2 = Finished;
    on_live(&mut ui, pick_row(4));
    ran.recv_timeout(SOON).unwrap();
    settle_answered(&mut ui);
    assert!(ui.error.contains("t3: timed out"), "{}", ui.error);
    vibeconsole_core::t3::forget(agent).unwrap();
    std::fs::remove_dir_all(dir).unwrap();

    // Settle ran, then the re-read failed: asked, not failed.
    let agent = "bt-settle-reread";
    vibeconsole_core::t3::forget(agent).unwrap();
    let (dir, mut ui, ran) = settling("buttons-settle-reread", agent, {
        let mut shows = 0;
        move |args| match args[1].as_str() {
            "settle" => Ok(String::new()),
            _ => {
                shows += 1;
                match shows {
                    1 => Ok(t3_recorded("done")),
                    _ => Err("t3: timed out".into()),
                }
            }
        }
    });
    let folder = dir.to_str().unwrap();
    vibeconsole_core::t3::prompt(agent, folder, "t3", "first", &mut |_| {
        Ok(t3_recorded("start"))
    })
    .unwrap();
    vibeconsole_core::t3::answered(agent, Some(vibeconsole_core::t3::Seen::Unknown));
    ui.agents.states[0].2 = Finished;
    on_live(&mut ui, pick_row(4));
    ran.recv_timeout(SOON).unwrap();
    settle_answered(&mut ui);
    assert!(
        ui.notice.contains("didn't say its new state"),
        "{}",
        ui.notice
    );
    assert!(ui.error.is_empty(), "{}", ui.error);
    vibeconsole_core::t3::forget(agent).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

/// Going to T3 Code to watch doesn't cancel a settle, as it doesn't a prompt to an agent. A pause
/// does, and says it may still have run.
#[test]
fn a_settle_outlives_a_focus_change_and_a_pause_says_it_was_cut_short() {
    for pause in [false, true] {
        let agent = "bt-settle-focus";
        let (dir, mut ui) = with_agents("buttons-settle-focus", &[(agent, Lives::T3)]);
        let folder = dir.to_str().unwrap();
        vibeconsole_core::t3::forget(agent).unwrap();
        vibeconsole_core::t3::prompt(agent, folder, "t3", "first", &mut |_| {
            Ok(t3_recorded("start"))
        })
        .unwrap();
        vibeconsole_core::t3::answered(agent, Some(vibeconsole_core::t3::Seen::Unknown));
        let (began, begins) = std::sync::mpsc::channel();
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let wait = std::sync::Mutex::new(wait);
        ui.actions = crate::actions::Dispatcher::with(move |_, _, _| {
            began.send(()).unwrap();
            wait.lock().unwrap().recv_timeout(SOON)?;
            Ok("Settled it.".into())
        });
        ui.refresh_agent_states();
        ui.agents.states[0].2 = Finished;
        on_live(&mut ui, pick_row(4));
        begins.recv_timeout(SOON).unwrap();
        match pause {
            true => ui.pause(PauseCause::PauseCommand).unwrap(),
            false => ui.actions.cancel_for_focus(),
        }
        if pause {
            assert!(
                (ui.error).contains(
                    "Settling bt-settle-focus's thread was interrupted; it may still have run."
                ),
                "{}",
                ui.error
            );
        }
        go.send(()).unwrap();
        if !pause {
            settle_answered(&mut ui);
            assert_eq!(ui.notice, "Settled it.");
        }
        vibeconsole_core::t3::forget(agent).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }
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

/// v9 ticket 173: Enter on the first agent row of 3 Agents, then `steps`; what it opens, if
/// anything, runs as the session runs it. The screens.
fn on_agents(ui: &mut Terminal, steps: Vec<Step>) -> String {
    on_agent(ui, 0, None, steps)
}
/// The same on agent `index`, in a window of `size`.
fn on_agent(
    ui: &mut Terminal,
    index: usize,
    size: Option<(usize, usize)>,
    steps: Vec<Step>,
) -> String {
    ui.tab = 2;
    ui.read_view(None);
    let agent = Open::Command(AGENT + index);
    ui.menu = (ui.tab_panes(2, 80, usize::MAX).into_iter())
        .flat_map(|(_, entries)| entries)
        .position(|(_, open)| open == Some(agent))
        .unwrap();
    ui.at_menu = true;
    ui.script = Some(Play {
        steps: ([Step::Key(Enter)].into_iter())
            .chain(steps)
            .chain([Step::Key(Escape)])
            .collect(),
        size,
        ..Default::default()
    });
    let path = ui.path.clone();
    let mut current = mappings::load(&path).unwrap();
    while let Some(command) = command_menu(ui).unwrap() {
        assert!(!dispatch_menu(ui, &path, &mut current, command).unwrap());
        ui.read_view(None);
        ui.at_menu = true;
    }
    let play = ui.script.take().unwrap();
    assert!(play.steps.is_empty(), "{} steps left", play.steps.len());
    play.screens.join("\n----\n")
}
/// Down to row `at` of the menu, and Enter on it.
fn pick_row(at: usize) -> Vec<Step> {
    keys(&vec![Down; at])
        .into_iter()
        .chain(keys(&[Enter]))
        .collect()
}

/// On every host both menus offer the same, with the same reasons, and send the same.
#[test]
fn both_pages_offer_and_send_the_same_on_every_host() {
    const FOUR: [&str; 4] = [
        "Go to it",
        "Send a prompt",
        "Close when finished",
        "Close now",
    ];
    for (i, host) in Lives::ALL.into_iter().enumerate() {
        let name = format!("bt-same{i}");
        let (dir, mut ui, ran) = agents(&format!("buttons-same{i}"), &[(&name, host)], Ok("ok"));
        let prompts = crate::actions::prompts_dir_for(&ui.path).unwrap();
        std::fs::create_dir_all(&prompts).unwrap();
        std::fs::write(prompts.join("aa"), "Review it\n").unwrap();
        for state in [
            Idle,
            Thinking,
            NeedsDecision,
            Finished,
            AgentState::StatusUnknown,
        ] {
            ui.agents.states[0].2 = state;
            let four = |screens: String| {
                FOUR.map(|row| {
                    let line = screens.lines().find(|line| line.contains(row));
                    let line = line.unwrap_or_else(|| panic!("{row}: {screens}"));
                    line[line.find(row).unwrap()..]
                        .trim_end_matches([' ', '│'])
                        .to_owned()
                })
            };
            let live = four(on_live(&mut ui, keys(&[Escape])));
            let page = four(on_agents(&mut ui, keys(&[Escape])));
            assert_eq!(live, page, "{host:?} {state:?}");
        }
        let closes = host.cannot(mappings::Ability::Close).is_none();
        crate::status::write(&name, Thinking).unwrap();
        for page in [on_live, on_agents] {
            ui.refresh_agent_states();
            if let Some(why) = host.cannot(mappings::Ability::Send) {
                page(&mut ui, pick_row(1));
                assert!(ui.notice.ends_with(why), "{host:?}: {}", ui.notice);
                no_job(&ran);
                continue;
            }
            page(
                &mut ui,
                pick_row(1).into_iter().chain(keys(&[Enter])).collect(),
            );
            let sent = ran.recv_timeout(SOON).unwrap();
            assert!(
                matches!(&sent, Action::Prompt { target: Target::Agent(to), enter: true, .. } if *to == name),
                "{host:?}: {sent:?}"
            );
            page(&mut ui, pick_row(2));
            // Rex and the app server aren't there in a test: once asked, "not running" counts.
            if host != Lives::Rex && host != Lives::AppServer {
                assert_eq!(ui.agents.closing.contains_key(&name), closes, "{host:?}");
            }
            ui.agents.closing.clear();
            let hold = if closes { held(1020) } else { Vec::new() };
            page(&mut ui, pick_row(3).into_iter().chain(hold).collect());
            match closes {
                true => assert_eq!(
                    ran.recv_timeout(SOON).unwrap(),
                    Action::CloseAgent {
                        agent: name.clone(),
                        finished: false
                    },
                    "{host:?}"
                ),
                false => no_job(&ran),
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
/// Go to it goes the same way from both.
#[test]
fn going_to_an_agent_is_the_same_from_both_pages() {
    for (i, host) in Lives::ALL.into_iter().enumerate() {
        let name = format!("bt-goes{i}");
        let (dir, mut ui, ran) = agents(&format!("buttons-goes{i}"), &[(&name, host)], Ok("ok"));
        ui.agents.states[0].2 = Thinking;
        let [live, page] = [on_live, on_agents].map(|page| {
            ui.notice.clear();
            page(&mut ui, pick_row(0));
            // Sent, its answer may be in already; not sent, the notice says why.
            let said = std::mem::take(&mut ui.notice);
            match said == "ok" || said.starts_with("Opening ") || said.starts_with("Starting ") {
                true => Ok(ran.recv_timeout(SOON).unwrap()),
                false => Err(said),
            }
        });
        assert_eq!(live, page, "{host:?}");
        assert_ne!(live, Err(String::new()), "{host:?}");
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn close_now_in_3_agents_needs_the_hold_and_a_transition_cancels_it() {
    let (dir, mut ui, ran) = agents("buttons-page", &[("bt-page", Lives::Rex)], Ok("Closed"));
    let steps = |more: Vec<Step>| pick_row(3).into_iter().chain(more).collect::<Vec<_>>();
    let mut short = held(600);
    short.push(Step::Advance(Duration::from_millis(400)));
    short.extend(held(600));
    short.extend(keys(&[Escape]));
    on_agents(&mut ui, steps(short));
    no_job(&ran);
    let cancels: [fn(&mut Terminal) -> Result<()>; 3] = [
        |ui| ui.pause(PauseCause::PauseCommand),
        |ui| ui.release_all(ModeCause::ReleaseAll),
        |ui| ui.program_lost(),
    ];
    for cancel in cancels {
        let mut cancelled = held(600);
        cancelled.push(Step::With(Box::new(cancel)));
        on_agents(&mut ui, steps(cancelled));
        assert!(ui.agents.closing_now.is_empty());
        no_job(&ran);
    }
    let screens = on_agents(&mut ui, steps(held(1020)));
    assert!(screens.contains("Hold Enter"), "{screens}");
    let close = Action::CloseAgent {
        agent: "bt-page".into(),
        finished: false,
    };
    assert_eq!(ran.recv_timeout(SOON).unwrap(), close);
    let until = Instant::now() + SOON;
    while !ui.agents.closing_now.is_empty() && Instant::now() < until {
        ui.take_results();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!((ui.notice.as_str(), ui.error.as_str()), ("Closed", ""));
    std::fs::remove_dir_all(dir).unwrap();
}

/// One mark: set on either page, shown on both, undone on either.
#[test]
fn a_mark_is_the_same_on_both_pages() {
    let (dir, mut ui, _ran) = agents("buttons-both", &[("bt-both", Lives::Tmux)], Ok("Closed"));
    crate::status::write("bt-both", Thinking).unwrap();
    ui.refresh_agent_states();
    let shown = |ui: &Terminal| {
        [0, 2].map(|tab| {
            (ui.tab_panes(tab, 140, usize::MAX).into_iter())
                .flat_map(|(_, entries)| entries)
                .flat_map(|(lines, _)| lines)
                .any(|line| line.contains("closes when finished"))
        })
    };
    ui.read_view(None);
    for (set, undo) in [
        (
            on_live as fn(&mut Terminal, Vec<Step>) -> String,
            on_agents as fn(&mut Terminal, Vec<Step>) -> String,
        ),
        (on_agents, on_live),
    ] {
        assert_eq!(shown(&ui), [false; 2]);
        set(&mut ui, pick_row(2));
        assert_eq!(shown(&ui), [true; 2]);
        let screens = undo(&mut ui, pick_row(2));
        assert!(screens.contains("Keep it open"), "{screens}");
    }
    assert_eq!(shown(&ui), [false; 2]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// 3 Agents' own rows come after the four (and T3 Code's Settle its thread, v9 ticket 183), and
/// each does what it says.
#[test]
fn the_pages_own_rows_do_what_they_say() {
    let own = |name: &str, host, at: usize, then: &[Key]| {
        let (dir, mut ui, _ran) = agents(name, &[(name, host)], Ok("ok"));
        let first = if host == Lives::T3 { 5 } else { 4 };
        let steps = pick_row(first + at).into_iter().chain(keys(then)).collect();
        let screens = on_agents(&mut ui, steps);
        let config = mappings::load_config(&ui.path).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
        (screens, config.agents)
    };
    let (screens, agents) = own("bt-edit", Lives::Tmux, 0, &[Escape]);
    assert!(screens.contains("Agent name"), "{screens}");
    assert_eq!(agents.len(), 1);
    let (screens, agents) = own("bt-stay", Lives::Tmux, 1, &[Enter]); // Cancel
    assert!(screens.contains("Remove this agent?"), "{screens}");
    assert_eq!(agents.len(), 1);
    let (_, agents) = own("bt-remove", Lives::Tmux, 1, &[Down, Enter]);
    assert!(agents.is_empty());
    let (screens, _) = own("bt-session", Lives::Orca, 2, &[Escape]);
    assert!(screens.contains("Not saved: process: "), "{screens}"); // Orca wasn't there to ask
    assert!(screens.contains("Choose session"), "{screens}");
    let (screens, _) = own("bt-screen", Lives::Rex, 2, &[Enter]);
    assert!(
        screens.contains("Read its screen: Rex isn't installed"),
        "{screens}"
    );
    assert!(!screens.contains("Close it"), "{screens}");
    let (screens, _) = own("bt-reply", Lives::T3, 2, &[Enter]);
    assert!(screens.contains("no T3 Code thread yet"), "{screens}");
    let (screens, _) = own("bt-new", Lives::T3, 3, &[Enter]);
    assert!(
        screens.contains("next prompt starts a new thread"),
        "{screens}"
    );
    let (screens, agents) = own("bt-back", Lives::Tmux, 2, &[]);
    assert!(screens.contains("Back"), "{screens}");
    assert_eq!(agents.len(), 1);
}

/// Added or moved to another host just now: what its host can do, and no word of its state.
#[test]
fn an_agent_whose_state_is_not_known_yet_offers_what_its_host_can_do() {
    let (dir, mut ui, ran) = agents("buttons-fresh", &[("bt-fresh", Lives::T3)], Ok("Closed"));
    ui.agents.states[0].2 = Finished; // the old host's word
    let mut config = mappings::load_config(&ui.path).unwrap();
    config.agents[0].host = Lives::Tmux;
    config.agents[0].launch = "claude".into();
    mappings::save_config(&ui.path, &config).unwrap();
    let screens = on_agents(&mut ui, keys(&[Escape]));
    assert!(screens.contains("bt-fresh · STATUS UNKNOWN"), "{screens}");
    assert!(!screens.contains("(unavailable: "), "{screens}");
    on_agents(&mut ui, pick_row(3).into_iter().chain(held(1020)).collect());
    assert!(matches!(
        ran.recv_timeout(SOON).unwrap(),
        Action::CloseAgent { .. }
    ));
    std::fs::remove_dir_all(dir).unwrap();
}

/// What changed while the menu was open counts: a finish it had not said yet, an agent gone from
/// the list, a pick whose command never ran.
#[test]
fn a_menu_in_3_agents_acts_on_what_is_there_now() {
    let (dir, mut ui, ran) = agents("buttons-now3", &[("bt-now3", Lives::Tmux)], Ok("Closed"));
    ui.agents.states.clear(); // not known yet
    let finished = Step::With(Box::new(|_| crate::status::write("bt-now3", Finished)));
    let mut steps = keys(&[Down, Down]);
    steps.push(finished);
    steps.extend(keys(&[Enter]));
    let screens = on_agents(&mut ui, steps);
    assert!(screens.contains("STATUS UNKNOWN"), "{screens}");
    assert!(ui.notice.contains("it has finished"), "{}", ui.notice);
    assert!(ui.agents.closing.is_empty());
    no_job(&ran);

    ui.agent_picked = Some(("bt-now3".into(), AgentDo::Remove)); // its command failed
    let screens = on_agents(&mut ui, keys(&[Escape]));
    assert!(ui.agent_picked.is_none() && !screens.contains("Remove this agent?"));

    let path = ui.path.clone();
    let mut steps = keys(&[Down; 5]); // Remove
    steps.push(Step::With(Box::new(move |_| {
        let mut config = mappings::load_config(&path)?;
        config.agents.clear();
        mappings::save_config(&path, &config)
    })));
    steps.extend(keys(&[Enter, Enter])); // Back
    let screens = on_agents(&mut ui, steps);
    assert!(
        screens.contains("bt-now3 was renamed or removed"),
        "{screens}"
    );
    assert!(!screens.contains("Agent name"), "{screens}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// Saves the settings with agent `name` changed.
fn config_with(path: &Path, name: &str, change: impl FnOnce(&mut mappings::Agent)) {
    let mut config = mappings::load_config(path).unwrap();
    change(config.agents.iter_mut().find(|a| a.name == name).unwrap());
    mappings::save_config(path, &config).unwrap();
}

/// v9 ticket 192: an agent's menu says what is wrong with it, in `doctor --all`'s own words.
#[test]
fn the_menu_tells_the_cause_and_fix_that_doctor_tells() {
    use serde_json::json;
    use vibeconsole_core::session::agents::OrcaTold;
    let there = vibeconsole_core::FakeInstalled::set(&["tmux", "orca", "codex", "rex"]);
    let (dir, mut ui, ran) = agents("wrong", &[], Ok("ok"));
    let mut orca: serde_json::Value =
        serde_json::from_str(include_str!("../../../testdata/orca-bots.json")).unwrap();
    let pane = |kind: &str, id: &str, state: &str| {
        json!({"agentType": kind, "orcaSessionId": id, "paneKey": format!("t:{id}"),
               "state": state, "hasLivePty": true})
    };
    orca["ps"]["result"]["worktrees"][0]["agents"] = json!([
        pane("claude", "one", "working"),
        pane("omp", "two", "working"),
        pane("opencode", "three", "working"),
        pane("opencode", "four", "working"),
        pane("pi", "five", "dreaming"),
        pane("codex", "six", "dreaming"),
    ]);
    let (list, ps) = (orca["list"].to_string(), orca["ps"].to_string());

    // What is there, then the cause it has; None: nothing to fix.
    type Case = (&'static str, &'static str, Lives, Option<&'static str>);
    const CASES: [Case; 18] = [
        ("wr-fine", "claude", Lives::Orca, None),
        ("wr-off", "gemini", Lives::Orca, Some("not running")),
        (
            "wr-away",
            "omp",
            Lives::Orca,
            Some("runs only in another folder"),
        ),
        (
            "wr-many",
            "opencode",
            Lives::Orca,
            Some("several sessions match"),
        ),
        (
            "wr-ended",
            "claude",
            Lives::Orca,
            Some("its chosen session ended"),
        ),
        (
            "wr-lost",
            "claude",
            Lives::Orca,
            Some("its folder can't be used"),
        ),
        ("wr-mute", "pi", Lives::Orca, Some("no report yet")),
        ("wr-quiet", "claude", Lives::OrcaBot, None),
        (
            "wr-night",
            "claude",
            Lives::OrcaBot,
            Some("the bot is paused"),
        ),
        (
            "wr-gone",
            "claude",
            Lives::OrcaBot,
            Some("the bot is deleted"),
        ),
        ("wr-done", "claude", Lives::Tmux, None),
        ("wr-shut", "claude", Lives::Tmux, Some("not running")),
        (
            "wr-old",
            "claude",
            Lives::Tmux,
            Some("its last report is old"),
        ),
        ("wr-own", "my-agent", Lives::Tmux, Some("cause unknown")),
        ("wr-turns", "codex", Lives::AppServer, Some("not running")),
        ("wr-t3", "t3", Lives::T3, Some("its app isn't installed")),
        (
            "wr-rex",
            "claude",
            Lives::Rex,
            Some("its app gave no answer"),
        ),
        ("wr-hooks", "codex", Lives::Orca, Some("hooks missing")),
    ];
    let mut config = mappings::load_config(&ui.path).unwrap();
    let site = vibeconsole_core::projects::Project::new("site", dir.to_str().unwrap());
    config.projects = vec![site];
    config.agent_dir = None;
    config.agents = (CASES.iter())
        .map(|(name, launch, host, _)| {
            let mut agent = mappings::Agent::new(name, launch, name).unwrap();
            agent.host = *host;
            agent.project = match *name {
                "wr-away" | "wr-turns" | "wr-t3" => Some("site".into()),
                "wr-lost" => Some("lost".into()),
                _ => None,
            };
            agent.session = match *name {
                "wr-fine" => Some("one".into()),
                "wr-ended" => Some("closed".into()),
                "wr-quiet" => Some("b-idle".into()),
                "wr-night" => Some("b-paused".into()),
                "wr-gone" => Some("b-deleted".into()),
                _ => None,
            };
            agent
        })
        .collect();
    mappings::save_config(&ui.path, &config).unwrap();
    crate::status::write("wr-done", Finished).unwrap();
    crate::status::write("wr-old", Thinking).unwrap();
    super::agent_state::aged("agent-wr-old", 300);

    // `wr-old`'s window doesn't tell whether its program still runs, and `wr-shut` has none.
    fn tmux(args: &[String]) -> std::result::Result<String, String> {
        match args {
            [_, what, ..] if what == "list-panes" && args.iter().any(|a| a == "@3") => {
                Err("no answer".into())
            }
            [_, what, ..] if what == "list-panes" => Ok("0".into()),
            [tmux, ..] if tmux == "tmux" => Ok("@1\twr-done\n@2\twr-own\n@3\twr-old\n".into()),
            _ => Err("not asked here".into()),
        }
    }
    let doctor = |config: &mappings::Config, silent: bool| {
        let orca = |args: &[&str]| {
            let reply = if args[0] == "bot" { &list } else { &ps };
            (!silent).then(|| reply.clone())
        };
        let mut tmux = |args: &[&str]| Ok((true, tmux(&strings(&[&["tmux"][..], args].concat()))?));
        vibeconsole_core::why::lines_by(config.clone(), &orca, &mut tmux)
    };
    // The session's states, as a refresh reads them.
    let read = |ui: &mut Terminal, told: &OrcaTold| {
        ui.agents.hear_bots(&config, || told.bots.clone());
        let hosted = (ui.agents).hear(&config, || told.live.clone(), &mut ui.lights);
        ui.agents.read(&config, &ui.lights);
        let confirmed = |name: &str| (name == "wr-old").then_some(false);
        ui.agents.settle(&hosted, &ui.lights, confirmed);
        vibeconsole_core::why::time_silence(&mut ui.agents, &config, told);
    };
    // Wide enough for a title's line.
    let menu =
        |ui: &mut Terminal, index: usize| on_agent(ui, index, Some((300, 60)), keys(&[Escape]));
    ui.refresh.desktop = Some(Arc::new(tmux));
    ui.refresh_agent_states();
    let told = OrcaTold {
        ps: Default::default(),
        live: crate::status::orca_live_sessions(&ps),
        bots: vibeconsole_core::bots::read(&list, Some(&ps)),
        missing: false,
    };
    assert!(told.live.is_some() && told.bots.is_some());
    ui.refresh.orca_told = told.clone();

    // Orca has just answered, and the states are still those from before.
    read(&mut ui, &OrcaTold::default());
    for at in [1, 8] {
        let shown = menu(&mut ui, at);
        assert!(shown.contains("not known yet: waiting for orca"), "{shown}");
    }

    read(&mut ui, &told);
    let states = ui.agents.states.clone();
    let state = crate::status::state_dir().unwrap();
    let files = || {
        let mut found = vec![state.join("agent-wr-done"), state.join("agent-wr-old")];
        let mut folders = vec![dir.clone()];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    &mut folders
                } else {
                    &mut found
                }
                .push(path);
            }
        }
        let read = |path: PathBuf| (std::fs::read(&path).unwrap(), path);
        found.into_iter().map(read).collect::<BTreeMap<_, _>>()
    };
    let before = files();
    let lines = doctor(&config, false);
    for (at, (name, .., cause)) in CASES.iter().enumerate() {
        let line = lines
            .iter()
            .find(|l| l.starts_with(&format!("Agent {name} ")));
        let line = line.unwrap();
        let shown = menu(&mut ui, at);
        let Some(cause) = cause else {
            assert!(!line.contains(" · fix: "), "{line}");
            assert!(
                !shown.contains("fix: ") && !shown.contains("not known"),
                "{shown}"
            );
            continue;
        };
        let (head, fix) = line.rsplit_once(" · fix: ").unwrap();
        let said = format!("{} · fix: {fix}", head.rsplit_once(" · ").unwrap().1);
        assert!(said.starts_with(cause), "{line}");
        assert!(shown.contains(&said), "{said}\n{shown}");
        for row in ["Edit", "Remove", "Choose session"] {
            if fix.contains(&format!("with {row}")) {
                assert!(shown.replace(&said, "").contains(row), "{row}: {shown}");
            }
        }
    }
    // v9 ticket 201: their rows say it too, where that needs neither tmux nor the hooks' files and
    // the state doesn't say it already.
    const IN_ROWS: [(&str, &str); 5] = [
        ("wr-many", "several sessions match"),
        ("wr-ended", "its chosen session ended"),
        ("wr-lost", "its folder can't be used"),
        ("wr-t3", "its app isn't installed"),
        ("wr-rex", "its app gave no answer"),
    ];
    ui.tab = 2;
    let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = asked.clone();
    ui.refresh.desktop = Some(Arc::new(move |args| {
        counted.fetch_add(1, Ordering::Relaxed);
        tmux(args)
    }));
    let rows = |ui: &mut Terminal| {
        ui.read_view(None);
        (ui.tab_panes(2, 300, usize::MAX).into_iter())
            .flat_map(|(_, entries)| entries)
            .map(|(lines, _)| lines.concat().trim_start().to_owned())
            .collect::<Vec<_>>()
    };
    let row = |rows: &[String], name: &str| {
        let row = rows.iter().find(|r| r.starts_with(&format!("{name} · ")));
        row.unwrap().clone()
    };
    let shown = rows(&mut ui);
    for (name, _, _, cause) in CASES {
        let line = row(&shown, name);
        let (_, _, state) = states.iter().find(|(n, ..)| n == name).unwrap();
        let state = ui.agents.state_text(name, *state);
        match IN_ROWS.iter().find(|(n, _)| *n == name) {
            Some((_, said)) => {
                assert_eq!(cause, Some(*said));
                assert!(line.ends_with(&format!(" · {state} · ⚠ {said}")), "{line}");
            }
            None => assert!(line.ends_with(&format!(" · {state}")), "{line}"),
        }
    }
    assert_eq!(asked.load(Ordering::Relaxed), 0, "nothing is asked");
    ui.refresh.desktop = Some(Arc::new(tmux));
    // The name, the state and "closes when finished" come before what a narrow window cuts.
    let closing = ui.agents.closing.clone();
    (ui.agents.closing).insert(
        "wr-ended".into(),
        vibeconsole_core::session::agents::Closing::Waiting,
    );
    let line = row(&rows(&mut ui), "wr-ended");
    let end = format!(" · SESSION ENDED · {CLOSES} · ⚠ its chosen session ended");
    assert!(line.ends_with(&end), "{line}");
    ui.agents.closing = closing;
    ui.at_menu = true;
    let narrow = plain_rows(&ui.screen("").render(80, 40, false)).join("\n");
    ui.at_menu = false;
    for (name, state) in [("wr-many", "STATUS UNKNOWN"), ("wr-ended", "SESSION ENDED")] {
        let line = narrow.lines().find(|l| l.contains(name));
        assert!(line.unwrap().contains(state), "{narrow}");
    }
    assert_eq!(ui.agents.states, states, "looking changes no state");
    assert_eq!(files(), before, "and writes nothing");
    no_job(&ran);

    // Settings changed since the states were read: what was wrong before isn't said any more.
    config_with(&ui.path, "wr-ended", |agent| {
        agent.session = Some("one".into())
    });
    let shown = menu(&mut ui, 4);
    assert!(shown.contains("not known yet"), "{shown}");
    let line = row(&rows(&mut ui), "wr-ended");
    assert!(!line.contains('⚠'), "{line}");
    config_with(&ui.path, "wr-ended", |agent| {
        agent.session = Some("closed".into())
    });

    // Orca silent: first it isn't known yet, then it is what doctor says.
    ui.refresh.orca_told = OrcaTold::default();
    read(&mut ui, &OrcaTold::default());
    let lines = doctor(&config, true);
    for at in [1, 8] {
        let shown = menu(&mut ui, at);
        assert!(shown.contains("not known yet: waiting for orca"), "{shown}");
        let line = row(&rows(&mut ui), CASES[at].0);
        assert!(!line.contains('⚠'), "{line}");
        let long_ago = Instant::now() - Duration::from_secs(9);
        (ui.agents.silent).insert(CASES[at].0.into(), long_ago);
        let shown = menu(&mut ui, at);
        let line = lines
            .iter()
            .find(|l| l.starts_with(&format!("Agent {} ", CASES[at].0)));
        let said = "its app gave no answer: Orca · fix: open that app, then run";
        assert!(
            line.unwrap().contains(said) && shown.contains(said),
            "{shown}"
        );
        let line = row(&rows(&mut ui), CASES[at].0);
        assert!(line.ends_with(" · ⚠ its app gave no answer"), "{line}");
        ui.refresh.orca_told.missing = true;
        let line = row(&rows(&mut ui), CASES[at].0);
        assert!(line.ends_with(" · ⚠ its app isn't installed"), "{line}");
        ui.refresh.orca_told.missing = false;
    }

    // It answers again: the states read before say nothing of it yet.
    ui.refresh.orca_told = told;
    for at in [6, 9] {
        let shown = menu(&mut ui, at);
        assert!(shown.contains("not known yet: waiting for orca"), "{shown}");
    }

    // 1 Live's menu says it too, without 3 Agents' own rows: the words name that page.
    config.agents.retain(|agent| agent.name == "wr-t3");
    mappings::save_config(&ui.path, &config).unwrap();
    ui.refresh_agent_states();
    let shown = on_live(&mut ui, keys(&[Escape]));
    let said = "its app isn't installed: t3 · fix: install it";
    assert!(shown.contains(said) && !shown.contains("Edit"), "{shown}");
    drop(there);
    std::fs::remove_dir_all(dir).unwrap();
}

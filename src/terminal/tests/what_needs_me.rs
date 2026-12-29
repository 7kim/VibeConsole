//! v9 ticket 188: "What needs me?" on a pad: the page in 3 Agents.

use super::agent_state::with_agents;
use super::*;
use crate::actions::Action;
use Key::*;
use mappings::Host as Lives;

const WAITS: &str = "wn-asks";
const DONE: &str = "wn-done";
/// A terminal session with one agent that asks and one that finished, and a pad for the page.
fn session(name: &str) -> (PathBuf, Terminal, Control) {
    session_of(name, [DONE, WAITS])
}
/// With agents of its own: a test that changes a state would change it for those beside it.
fn session_of(name: &str, [done, waits]: [&str; 2]) -> (PathBuf, Terminal, Control) {
    let (dir, mut ui) = with_agents(name, &[(done, Lives::Tmux), (waits, Lives::Tmux)]);
    let pad = Control::from_note(10, 36).unwrap();
    let path = dir.join("mappings.tsv");
    let mut config = mappings::load_config(&path).unwrap();
    config.mappings.retain(|m| m.control != pad);
    (config.mappings)
        .push(Mapping::new_action(pad, mappings::Input::Pad, Action::WhatNeedsMe).unwrap());
    mappings::save_config(&path, &config).unwrap();
    ui.run_mappings = ui.context_mappings(&config.mappings);
    let mut output = crate::keyboard::Output::recording(&ui.run_mappings).unwrap();
    output.keyboard.resume();
    ui.output = Some(output);
    ui.modes.verify_context(true);
    ui.modes.want_run();
    ui.modes.fire();
    ui.terminal_run = true;
    ui.at_menu = true;
    crate::status::write(done, AgentState::Finished).unwrap();
    crate::status::write(waits, AgentState::NeedsDecision).unwrap();
    ui.refresh_agent_states();
    (dir, ui, pad)
}
pub(super) fn play(ui: &mut Terminal, steps: Vec<Step>) -> Vec<String> {
    ui.script = Some(Play {
        steps: steps.into(),
        size: Some((120, 40)),
        ..Play::default()
    });
    assert_eq!(command_menu(ui).unwrap(), None);
    let play = ui.script.take().unwrap();
    assert!(play.steps.is_empty(), "{} steps left", play.steps.len());
    play.screens
}
fn press(pad: Control) -> Step {
    Step::Events(vec![
        Event::Press(pad),
        Event::Release(pad, crate::ReleaseType::ButtonUp),
    ])
}

#[test]
fn a_press_opens_the_page_from_another_tab_and_looking_changes_nothing() {
    let (dir, mut ui, pad) = session("wn-press");
    ui.tab = 1;
    let state = |ui: &Terminal, name: &str| {
        let mut states = ui.agents.states.iter();
        states.find(|(n, ..)| n == name).unwrap().2
    };
    let screens = play(
        &mut ui,
        vec![
            press(pad),
            // Enter on the first row: the one that waits, with 3 Agents' own rows too.
            Step::Key(Enter),
            Step::Key(Escape),
            Step::Key(Escape), // 3 Agents
            Step::Key(Escape), // quit
        ],
    );
    let page = screens
        .iter()
        .find(|s| s.contains("Waits on you"))
        .unwrap_or_else(|| panic!("{}", screens.join("\n---\n")));
    let place = |part: &str| page.find(part).unwrap_or_else(|| panic!("{part}: {page}"));
    assert!(
        place(&format!("{WAITS} · ")) < place(&format!("{DONE} · ")),
        "{page}"
    );
    let all = screens.join("\n---\n");
    assert!(all.contains("Go to it") && all.contains("Remove"), "{all}");
    assert!(screens.last().unwrap().contains("Add agent"), "{all}");
    assert_eq!((ui.tab, ui.pages.needs.is_some()), (2, false));
    ui.refresh_agent_states();
    assert_eq!(state(&ui, DONE), AgentState::Finished);
    assert_eq!(state(&ui, WAITS), AgentState::NeedsDecision);
    std::fs::remove_dir_all(dir).unwrap();
}

/// The page's rows may change while it is open: a key read as it opens acts on neither screen.
#[test]
fn a_key_read_with_the_press_is_dropped() {
    let (dir, mut ui, _) = session("wn-key");
    let button = Control::button(crate::gamepad::SHARE);
    let mut mapping =
        Mapping::new_action(button, mappings::Input::Pad, Action::WhatNeedsMe).unwrap();
    mapping.context = mappings::Context::xbox(1, 1);
    let mut config = mappings::load_config(&ui.path).unwrap();
    config.mappings.push(mapping);
    mappings::save_config(&ui.path, &config).unwrap();
    stand_in(&mut ui);
    ui.tab = 0;
    ui.menu = 0;
    let screens = play(
        &mut ui,
        vec![
            // Both are read in one turn: the button by the tick, then the key.
            Step::XboxTap(button),
            Step::Key(Enter),
            Step::Key(Escape), // the page
            Step::Key(Escape),
        ],
    );
    assert!(ui.modes.wanted_run(), "{}", screens.join("\n---\n"));
    assert!(!screens.join("\n").contains("Go to it"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn over_a_form_or_learn_a_press_changes_nothing_and_says_why() {
    let (dir, mut ui, pad) = session("wn-form");
    let mapping = ui.run_mappings.iter().find(|m| m.control == pad).cloned();
    ui.at_menu = false;
    ui.tab = 1;
    let mapped = mapping.clone();
    ui.script = Some(Play {
        steps: VecDeque::from([
            Step::Key(Character(b'a')),
            Step::With(Box::new(move |ui| ui.act_as(pad, true, mapped.as_ref()))),
            Step::Key(Character(b'b')),
            Step::Key(Enter),
        ]),
        ..Play::default()
    });
    let typed = text_entry(&mut ui, "Name", "").unwrap();
    assert_eq!(typed.as_deref(), Some("ab"));
    assert!(
        ui.notice.starts_with("What needs me? not opened"),
        "{}",
        ui.notice
    );
    assert!(!ui.needs_wanted && ui.pages.needs.is_none() && ui.tab == 1);
    // Learn takes the press itself: it is the control being learned.
    ui.script = Some(Play {
        steps: VecDeque::from([
            press(pad),
            Step::Key(Down), // Use observed control
            Step::Key(Enter),
        ]),
        ..Play::default()
    });
    assert_eq!(ui.learn().unwrap(), Some(pad));
    assert!(!ui.needs_wanted && ui.pages.needs.is_none() && ui.tab == 1);
    // One that still reaches the session there says why.
    ui.notice.clear();
    ui.act_as(pad, true, mapping.as_ref()).unwrap();
    assert!(ui.notice.starts_with("What needs me? not opened"));
    std::fs::remove_dir_all(dir).unwrap();
}

/// The login service has no screen: its worker opens VibeConsole on the page.
#[test]
fn under_the_login_service_the_worker_gets_it() {
    let (dir, mut ui, ran, [pad, ..]) = configure_session("wn-service");
    let mapping = Mapping::new_action(pad, mappings::Input::Pad, Action::WhatNeedsMe).unwrap();
    ui.at_menu = true;
    ui.act_as(pad, true, Some(&mapping)).unwrap();
    let got = ran.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(got, Action::WhatNeedsMe);
    assert!(!ui.needs_wanted && ui.pages.needs.is_none());
    ui.terminal_run = true;
    ui.act_as(pad, true, Some(&mapping)).unwrap();
    assert!(ui.needs_wanted);
    assert!(ran.recv_timeout(Duration::from_millis(50)).is_err());
    std::fs::remove_dir_all(dir).unwrap();
}

/// Orca's folder check may wait three seconds for it: the page doesn't show it, so doesn't ask.
#[test]
fn opening_the_page_asks_no_host() {
    let (dir, mut ui) = with_agents("wn-host", &[("wn-orca", Lives::Orca)]);
    let mut config = mappings::load_config(&ui.path).unwrap();
    config.projects = vec![vibeconsole_core::projects::Project::new(
        "here",
        dir.to_str().unwrap(),
    )];
    config.agents[0].project = Some("here".into());
    mappings::save_config(&ui.path, &config).unwrap();
    ui.at_menu = true;
    ui.read_view(None);
    ui.refresh_agent_states(); // as each turn of the session does
    ui.script = Some(Play::default());
    ui.what_needs_me();
    ui.follow_needs();
    ui.read_view(None);
    assert!(ui.pages.orca_check.is_none());
    let ran = &ui.script.as_ref().unwrap().ran;
    assert!(ran.is_empty(), "{ran:?}");
    let page = ui.screen("").render(120, 40, false);
    assert!(page.contains("No usable answer from Orca yet"), "{page}");
    ui.leave_needs();
    assert!(ui.pages.orca_check.is_some());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn find_and_the_row_in_3_agents_open_it_too() {
    let (dir, mut ui, _) = session("wn-find");
    let mut steps = vec![Step::Key(Character(b'/'))];
    let word = |word: &str| {
        word.bytes()
            .map(|c| Step::Key(Character(c)))
            .collect::<Vec<_>>()
    };
    steps.extend(word(">what"));
    steps.extend([
        Step::Key(Enter),
        Step::Key(Escape),
        Step::Key(Character(b'/')),
    ]);
    steps.extend(word("needs"));
    steps.extend([Enter, Enter, Escape, Escape].map(Step::Key));
    let screens = play(&mut ui, steps);
    let opened = |s: &&String| s.contains("Waits on you");
    let shown = screens.iter().map(|s| opened(&s)).collect::<Vec<_>>();
    let times = shown.windows(2).filter(|w| !w[0] && w[1]).count();
    assert_eq!(times, 2, "{}", screens.join("\n---\n"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_cursor_stays_on_its_agent_when_the_order_changes() {
    let [done, waits] = ["wn-moves-up", "wn-answered"];
    let (dir, mut ui, _) = session_of("wn-cursor", [done, waits]);
    ui.what_needs_me();
    let screens = play(
        &mut ui,
        vec![
            Step::Key(Down),
            // The first one is answered: the finished one moves up.
            Step::With(Box::new(move |ui| {
                crate::status::write(waits, AgentState::Thinking).unwrap();
                ui.refresh_agent_states();
                ui.what_needs_me();
                Ok(())
            })),
            Step::Key(Enter),
            Step::Key(Escape),
            Step::Key(Escape), // 3 Agents
            Step::Key(Escape), // quit
        ],
    );
    let screens = screens.iter().map(|s| plain_rows(s)).collect::<Vec<_>>();
    let row = |screen: usize| {
        let mut rows = screens[screen].iter();
        rows.position(|line| line.contains("> ") && line.contains(&format!("{done} · ")))
            .unwrap_or_else(|| panic!("{}", screens[screen].join("\n")))
    };
    assert!(row(2) < row(1), "it moved up, and the cursor with it");
    let menu = screens[3].join("\n");
    assert!(
        menu.contains("Go to it") && menu.contains(&format!("{done} · ")),
        "{menu}"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

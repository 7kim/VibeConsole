//! v9 ticket 194: the cursor stays on its agent when 1 Live, Focus or "What needs me?" changes order.

use super::agent_state::with_agents;
use super::*;
use AgentState::{Idle, NeedsInput, Thinking};
use Key::*;
use mappings::Host as Lives;

/// A session on 1 Live (a table) with agents in these states.
fn live(name: &str, agents: &[(&str, AgentState)]) -> (PathBuf, Terminal) {
    let list = agents.iter().map(|(n, _)| (*n, Lives::Tmux));
    let (dir, mut ui) = with_agents(name, &list.collect::<Vec<_>>());
    for (agent, state) in agents {
        crate::status::write(agent, *state).unwrap();
    }
    ui.read_view(None);
    ui.pages.agent_cards = false;
    ui.refresh_agent_states();
    (ui.tab, ui.at_menu, ui.live_start) = (0, true, true);
    (dir, ui)
}
/// The state changes; the session reads it at its next tick.
fn becomes(agent: &'static str, state: AgentState) -> Step {
    Step::With(Box::new(move |ui| {
        crate::status::write(agent, state).unwrap();
        ui.status_at = Instant::now().checked_sub(STATUS_EVERY).unwrap();
        Ok(())
    }))
}
fn play(ui: &mut Terminal, steps: Vec<Step>) -> Vec<Vec<String>> {
    let screens = super::what_needs_me::play(ui, steps);
    screens.iter().map(|s| plain_rows(s)).collect()
}
/// The agent of the row with the cursor.
fn on(screen: &[String]) -> &str {
    let row = screen.iter().find_map(|line| line.split("> ").nth(1));
    let mut words = row.into_iter().flat_map(str::split_whitespace);
    words.find(|word| *word != "●").unwrap_or("")
}
fn place_of(screen: &[String], text: &str) -> Option<usize> {
    screen.iter().position(|line| line.contains(text))
}
fn place(screen: &[String], agent: &str) -> usize {
    place_of(screen, agent).unwrap_or_else(|| panic!("{agent}: {}", screen.join("\n")))
}
/// What Enter opened: the menu of `agent`.
fn offers(screen: &[String], agent: &str) {
    let text = screen.join("\n");
    assert!(text.contains("Go to it"), "{text}");
    assert!(text.contains(&format!("{agent} · ")), "{text}");
}

#[test]
fn on_live_the_cursor_and_enter_stay_on_the_agent_that_moved() {
    let (dir, mut ui) = live(
        "cur-live",
        &[("cl-top", Thinking), ("cl-mine", Idle), ("cl-last", Idle)],
    );
    let screens = play(
        &mut ui,
        vec![
            Step::Key(Down),
            becomes("cl-mine", NeedsInput),
            Step::Key(Enter),
            // Moved again while its menu was open.
            becomes("cl-top", NeedsInput),
            becomes("cl-mine", Idle),
            Step::Key(Escape),
            Step::Key(Escape),
        ],
    );
    assert_eq!(on(&screens[0]), "cl-top");
    assert_eq!(on(&screens[1]), "cl-mine");
    assert!(place(&screens[1], "cl-top") < place(&screens[1], "cl-mine"));
    assert_eq!(on(&screens[2]), "cl-mine");
    assert!(place(&screens[2], "cl-mine") < place(&screens[2], "cl-top"));
    offers(&screens[3], "cl-mine");
    let last = screens.last().unwrap();
    assert_eq!(on(last), "cl-mine", "{}", last.join("\n"));
    assert!(place(last, "cl-top") < place(last, "cl-mine"));
    std::fs::remove_dir_all(dir).unwrap();
}

/// Also from another tab, where Enter on Focus's agents did nothing.
#[test]
fn in_focus_the_cursor_and_enter_stay_on_the_agent_that_moved() {
    for (name, tab, [first, mine]) in [
        ("cur-focus", 0, ["cf-first", "cf-mine"]),
        ("cur-focus-tab", 1, ["cg-first", "cg-mine"]),
    ] {
        let (dir, mut ui) = live(name, &[(first, NeedsInput), (mine, NeedsInput)]);
        ui.tab = tab;
        let screens = play(
            &mut ui,
            vec![
                Step::Key(Character(b'z')),
                Step::Key(Down),
                becomes(first, Thinking),
                Step::Key(Enter),
                Step::Key(Escape),
                Step::Key(Escape),
                Step::Key(Escape),
            ],
        );
        let now = &screens[2];
        assert_eq!(on(now), mine, "{}", now.join("\n"));
        assert_eq!(on(&screens[3]), mine);
        offers(&screens[4], mine);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn before_any_key_enter_goes_to_the_most_urgent_agent_after_a_change() {
    let (dir, mut ui) = live("cur-start", &[("cs-was", Thinking), ("cs-now", Idle)]);
    let screens = play(
        &mut ui,
        vec![
            becomes("cs-now", NeedsInput),
            Step::Key(Enter),
            Step::Key(Escape),
            Step::Key(Escape),
        ],
    );
    assert_eq!([on(&screens[0]), on(&screens[1])], ["cs-was", "cs-now"]);
    offers(&screens[2], "cs-now");
    std::fs::remove_dir_all(dir).unwrap();
}

/// The agent under the cursor is removed: the row number stays, and Enter opens what is drawn.
#[test]
fn a_removed_agent_leaves_the_cursor_on_a_row_that_opens_something() {
    let (dir, mut ui) = live(
        "cur-gone",
        &[("cr-one", Thinking), ("cr-gone", Idle), ("cr-next", Idle)],
    );
    let remove = |names: &'static [&str]| {
        Step::With(Box::new(move |ui: &mut Terminal| {
            let mut config = mappings::load_config(&ui.path).unwrap();
            config.agents.retain(|a| !names.contains(&a.name.as_str()));
            mappings::save_config(&ui.path, &config).unwrap();
            ui.status_at = Instant::now().checked_sub(STATUS_EVERY).unwrap();
            Ok(())
        }))
    };
    let screens = play(
        &mut ui,
        vec![
            Step::Key(Down),
            remove(&["cr-gone"]),
            Step::Key(Enter),
            Step::Key(Escape),
            remove(&["cr-one", "cr-next"]),
            Step::Key(Up),
            Step::Key(Escape),
        ],
    );
    assert_eq!([on(&screens[1]), on(&screens[2])], ["cr-gone", "cr-next"]);
    offers(&screens[3], "cr-next");
    assert_ne!(on(screens.last().unwrap()), "");
    std::fs::remove_dir_all(dir).unwrap();
}

/// Two rows VibeConsole can't tell apart: Down still gets past them.
#[test]
fn down_passes_two_sessions_that_look_the_same() {
    let (dir, mut ui) = live("cur-twins", &[("ct-top", Thinking), ("ct-end", Idle)]);
    ui.status_at = Instant::now() + Duration::from_secs(3600); // keep the twins
    ui.agents.states.insert(1, ui.agents.states[0].clone());
    ui.agents.places.insert(1, ui.agents.places[0].clone());
    let keys = [Down, Down, Escape].map(Step::Key);
    let screens = play(&mut ui, keys.into());
    let on = screens.iter().map(|s| on(s)).collect::<Vec<_>>();
    assert_eq!(on, ["ct-top", "ct-top", "ct-end"]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// v9 ticket 202: another tab, "What needs me?" and Focus are left again: 1 Live's cursor is on the
/// agent it was on, wherever that is by now.
#[test]
fn back_on_live_the_cursor_is_on_the_agent_you_left_it_on() {
    let key = |key: u8| Step::Key(Character(key));
    let needs = || {
        Step::With(Box::new(|ui: &mut Terminal| {
            ui.what_needs_me(); // as a pad press does
            Ok(())
        }))
    };
    let ways: [(&str, Step, Vec<Step>); 5] = [
        ("tab", key(b'2'), vec![key(b'1')]),
        ("needs", needs(), vec![key(b'1')]),
        ("needs-esc", needs(), vec![Step::Key(Escape), key(b'1')]),
        ("focus", key(b'z'), vec![key(b'z')]),
        ("focus-esc", key(b'z'), vec![Step::Key(Escape)]),
    ];
    for (way, leave, back) in ways {
        let (dir, mut ui) = live(
            &format!("cur-back-{way}"),
            &[("cb-top", Thinking), ("cb-mine", Idle), ("cb-last", Idle)],
        );
        let mut steps = vec![Step::Key(Down), leave, becomes("cb-mine", NeedsInput)];
        steps.extend(back);
        steps.extend([Enter, Escape, Escape].map(Step::Key));
        let screens = play(&mut ui, steps);
        let last = screens.last().unwrap();
        assert_eq!(on(last), "cb-mine", "{way}: {}", last.join("\n"));
        assert!(place(last, "cb-mine") < place(last, "cb-top"), "{way}");
        assert_eq!((ui.tab, ui.pages.focus), (0, false), "{way}");
        let menu = screens.iter().find(|s| s.join("\n").contains("Go to it"));
        offers(menu.unwrap_or_else(|| panic!("{way}")), "cb-mine");
        std::fs::remove_dir_all(dir).unwrap();
    }
}

/// Removed meanwhile: the row number counts. A row that is no agent, and other tabs' rows, stay.
#[test]
fn back_on_a_tab_whose_agent_is_gone_or_was_none_the_row_number_counts() {
    let remove = Step::With(Box::new(|ui: &mut Terminal| {
        let mut config = mappings::load_config(&ui.path).unwrap();
        config.agents.retain(|a| a.name != "cw-gone");
        mappings::save_config(&ui.path, &config).unwrap();
        ui.status_at = Instant::now().checked_sub(STATUS_EVERY).unwrap();
        Ok(())
    }));
    let (dir, mut ui) = live(
        "cur-back-gone",
        &[("cw-top", Thinking), ("cw-gone", Idle), ("cw-next", Idle)],
    );
    let key = |key: u8| Step::Key(Character(key));
    let screens = play(
        &mut ui,
        vec![
            Step::Key(Down),
            key(b'2'),
            Step::Key(Down),
            remove,
            key(b'1'),
            Step::Key(Down), // past the last agent
            key(b'2'),
            becomes("cw-next", NeedsInput),
            key(b'1'),
            Step::Key(Escape),
        ],
    );
    let on = screens.iter().map(|s| on(s)).collect::<Vec<_>>();
    assert_eq!(on[1], "cw-gone");
    assert_eq!(on[3], "/list");
    let live = on.iter().rposition(|row| *row == "cw-next").unwrap();
    assert!(live > 3, "{on:?}");
    let (none, other) = (on[live + 1], on[live + 2]);
    assert!(!none.starts_with("cw-") && !none.is_empty(), "{on:?}");
    assert_eq!(other, "/list", "{on:?}");
    assert_eq!(*on.last().unwrap(), none, "{on:?}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// Find picks a row itself: the agent 1 Live was left on doesn't pull the cursor back.
#[test]
fn find_puts_the_cursor_on_the_row_it_picked_on_live() {
    let (dir, mut ui) = live("cur-find", &[("cd-mine", Thinking), ("cd-other", Idle)]);
    let mut steps = vec![Step::Key(Down), Step::Key(Up), Step::Key(Character(b'2'))];
    steps.extend("/live cd-other".bytes().map(|b| match b {
        b' ' => Step::Key(Space),
        b => Step::Key(Character(b)),
    }));
    steps.extend([Enter, Escape].map(Step::Key));
    let screens = play(&mut ui, steps);
    assert_eq!(on(&screens[2]), "cd-mine");
    let last = screens.last().unwrap();
    assert_eq!((ui.tab, on(last)), (0, "cd-other"), "{}", last.join("\n"));
    std::fs::remove_dir_all(dir).unwrap();
}

/// So does "What moved": /pause is 1 Live's first row, not the agent it was left on.
#[test]
fn what_moved_opens_the_row_it_names_on_live() {
    let (dir, mut ui) = live("cur-moved", &[("ce-mine", Thinking), ("ce-other", Idle)]);
    let to_its_row = Step::With(Box::new(|ui: &mut Terminal| {
        ui.menu = (ui.tab_panes(7, 80, usize::MAX).into_iter())
            .flat_map(|(_, rows)| rows)
            .position(|(_, open)| open == Some(Open::WhatMoved))
            .unwrap();
        Ok(())
    }));
    let mut steps = vec![Step::Key(Down), Step::Key(Character(b'8')), to_its_row];
    steps.extend([Enter, Enter, Escape].map(Step::Key));
    let screens = play(&mut ui, steps);
    assert_eq!(on(&screens[1]), "ce-other");
    let last = screens.last().unwrap().join("\n");
    assert!(ui.tab == 0 && last.contains("> ❚❚ Pause"), "{last}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// v9 ticket 203: what a find screen has chosen, without its page.
fn chosen(screen: &[String]) -> &str {
    let row = screen
        .iter()
        .find_map(|line| line.split("> Live › ").nth(1));
    row.unwrap_or("").trim_start_matches("● ")
}
fn finds(query: &str) -> Vec<Step> {
    let keys = format!("/{query}").into_bytes().into_iter();
    keys.map(|b| Step::Key(if b == b' ' { Space } else { Character(b) }))
        .collect()
}

/// The order changes while Find is open, then again in the turn after Enter; each time from 1 Live
/// itself, from another tab, and before any key reached 1 Live.
#[test]
fn find_goes_to_the_agent_you_picked_when_the_order_changes() {
    for (name, tab, started) in [
        ("cur-find-live", 0, true),
        ("cur-find-tab", 1, true),
        ("cur-find-start", 1, false),
    ] {
        let (dir, mut ui) = live(
            name,
            &[("fa-top", Thinking), ("fa-mine", Idle), ("fa-last", Idle)],
        );
        (ui.tab, ui.live_start) = (tab, !started);
        let mut steps = finds("live fa-");
        steps.extend([
            Step::Key(Down),
            becomes("fa-mine", NeedsInput),
            Step::Key(Key::Focus(true)), // a turn of its own
            Step::Key(Enter),
            becomes("fa-last", NeedsInput),
            becomes("fa-mine", Idle),
            Step::Key(Enter),
            Step::Key(Escape),
            Step::Key(Escape),
        ]);
        let screens = play(&mut ui, steps);
        let picks = (screens.iter())
            .filter(|s| s.join("\n").contains("matches in"))
            .map(|s| chosen(s).split(' ').next().unwrap())
            .collect::<Vec<_>>();
        let down = picks.iter().position(|p| *p == "fa-mine").unwrap();
        assert!(picks[down..].iter().all(|p| *p == "fa-mine"), "{picks:?}");
        assert!(picks.len() > down + 1, "{picks:?}");
        let last = screens.last().unwrap();
        assert_eq!((ui.tab, on(last)), (0, "fa-mine"), "{}", last.join("\n"));
        assert!(place(last, "fa-top") < place(last, "fa-mine"));
        let menu = screens.iter().find(|s| s.join("\n").contains("Go to it"));
        offers(menu.expect(name), "fa-mine");
        std::fs::remove_dir_all(dir).unwrap();
    }
}

/// Up and Down go on from the match that is drawn, typing starts at the first one, and an agent
/// that is gone leaves the highlight at its place.
#[test]
fn in_find_keys_go_on_from_the_match_that_is_drawn() {
    let (dir, mut ui) = live(
        "cur-find-keys",
        &[("fb-one", Thinking), ("fb-two", Idle), ("fb-three", Idle)],
    );
    let remove = Step::With(Box::new(|ui: &mut Terminal| {
        let mut config = mappings::load_config(&ui.path).unwrap();
        config.agents.retain(|a| a.name != "fb-one");
        mappings::save_config(&ui.path, &config).unwrap();
        ui.status_at = Instant::now().checked_sub(STATUS_EVERY).unwrap();
        Ok(())
    }));
    let mut steps = finds("live fb");
    steps.extend([
        Step::Key(Down),
        Step::Key(Down),
        becomes("fb-three", NeedsInput), // it is first now
        Step::Key(Key::Focus(true)),
        Step::Key(Down),
        Step::Key(Character(b'-')),
        Step::Key(Down),
        Step::Key(Character(b'o')), // fb-one alone
        Step::Key(Backspace),
        Step::Key(Down),
        remove,
        Step::Key(Key::Focus(true)),
        Step::Key(Enter),
        Step::Key(Escape),
    ]);
    let screens = play(&mut ui, steps);
    let mut picks = (screens.iter())
        .filter(|s| s.join("\n").contains("matches in"))
        .map(|s| chosen(s).split(' ').next().unwrap())
        .collect::<Vec<_>>();
    picks.dedup(); // some turns only read a change
    let from = picks.iter().position(|p| *p == "fb-two").unwrap();
    assert_eq!(
        picks[from..],
        [
            "fb-two", "fb-three", "fb-one", "fb-three", "fb-one", "fb-three", "fb-one", "fb-two"
        ]
    );
    assert_eq!(on(screens.last().unwrap()), "fb-two");
    std::fs::remove_dir_all(dir).unwrap();
}

/// The order changes after Enter, before the list is read again.
#[test]
fn a_change_read_in_the_turn_after_enter_leaves_the_cursor_on_the_pick() {
    let agents = [("fc-top", Thinking), ("fc-mine", Idle), ("fc-last", Idle)];
    let (dir, mut ui) = live("cur-find-after", &agents);
    let mut steps = finds("live fc-mine").split_off(1);
    steps.push(Step::Key(Enter));
    ui.script = Some(Play {
        steps: steps.into(),
        ..Play::default()
    });
    ui.find().unwrap();
    crate::status::write("fc-last", NeedsInput).unwrap();
    ui.status_at = Instant::now().checked_sub(STATUS_EVERY).unwrap();
    let screens = play(&mut ui, [Enter, Escape, Escape].map(Step::Key).into());
    assert!(place(&screens[0], "fc-last") < place(&screens[0], "fc-mine"));
    assert_eq!(on(&screens[0]), "fc-mine");
    offers(&screens[1], "fc-mine");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A space is typing too: it starts at the first match, whatever moved in that turn.
#[test]
fn in_find_a_space_starts_at_the_first_match() {
    let agents = [("fd-one", Thinking), ("fd-two", Idle)];
    let (dir, mut ui) = live("cur-find-space", &agents);
    let mut steps = finds("live fd-");
    steps.extend([Down, Space, Escape, Escape].map(Step::Key));
    let screens = play(&mut ui, steps);
    let picks = screens.iter().map(|s| chosen(s).split(' ').next().unwrap());
    let picks = picks.filter(|p| p.starts_with("fd-")).collect::<Vec<_>>();
    assert_eq!(picks[picks.len() - 2..], ["fd-two", "fd-one"]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// In Focus an old name's line goes to the first row, an agent; the highlight stays on the line.
#[test]
fn in_find_the_highlight_stays_on_an_old_name() {
    let agents = [("fe-one", NeedsInput), ("fe-two", NeedsInput)];
    let (dir, mut ui) = live("cur-find-old", &agents);
    let mut steps = vec![Step::Key(Character(b'z'))];
    steps.extend(finds("live"));
    steps.extend([
        Step::Key(Down),
        Step::Key(Down),
        becomes("fe-one", AgentState::NeedsDecision), // fe-two is first now
        Step::Key(Key::Focus(true)),
        Step::Key(Key::Focus(true)),
        Step::Key(Escape),
        Step::Key(Escape),
        Step::Key(Escape),
    ]);
    let screens = play(&mut ui, steps);
    let mut finds = screens
        .iter()
        .filter(|s| place_of(s, "matches in").is_some());
    let last = finds.next_back().unwrap();
    assert!(place(last, "› ● fe-two") < place(last, "› ● fe-one"));
    assert!(place_of(last, "> /pause → 1 Live").is_some(), "{last:?}");
    std::fs::remove_dir_all(dir).unwrap();
}

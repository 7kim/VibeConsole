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
fn place(screen: &[String], agent: &str) -> usize {
    let mut rows = screen.iter();
    rows.position(|line| line.contains(agent))
        .unwrap_or_else(|| panic!("{agent}: {}", screen.join("\n")))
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

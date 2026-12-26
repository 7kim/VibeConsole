//! v9 ticket 16: what each page lists, opens and refuses, asked as the app will: with no
//! terminal, no controller and no login.

use std::time::Instant;
use vibeconsole_core::Control;
use vibeconsole_core::mappings::{Agent, Config, Mapping, Profile};
use vibeconsole_core::session::agents::Agents;
use vibeconsole_core::session::lights::Lights;
use vibeconsole_core::session::pages::*;
use vibeconsole_core::session::run_mode::{ModeCause, Modes, RunMode};
use vibeconsole_core::status::AgentState;
use vibeconsole_core::usage::Day;

fn session() -> (Pages, Agents, Lights) {
    let config = Config {
        agents: vec![Agent::new("claude", "claude", "claude").unwrap()],
        profiles: vec![Profile {
            name: "Browser".into(),
            apps: vec!["firefox.desktop".into()],
            mappings: Vec::new(),
        }],
        single_use: ["once.md".into()].into(),
        ..Config::default()
    };
    let agents = Agents {
        states: vec![("claude".into(), "claude".into(), AgentState::NeedsInput)],
        ..Agents::default()
    };
    let mut lights = Lights::new(|| Box::new(|_: &[&str]| Err("no logirgb here".into())));
    lights.sessions = vec![("/work/app".into(), AgentState::Thinking, 0)];
    let mut day = Day::default();
    day.add("press", "Pad 1", 3);
    let pages = Pages {
        prompt_names: vec!["once.md".into(), "plan.md".into()],
        tuning_rows: tuning_rows(&config, (None, None), false),
        insights: insights(&[(20_000, day)], 20_000, 30, 2, &None).0,
        view: Some(config),
        ..Pages::default()
    };
    (pages, agents, lights)
}

/// What a row says, every cell and line of it but the last hour: a chart, where a space is a
/// time nothing was seen.
fn said(row: &Row) -> Vec<String> {
    let cells =
        (row.cells.iter()).flat_map(|(_, cells)| cells.iter().take(7).map(|c| c.text.clone()));
    let card = row.card.iter().flat_map(|card| {
        let card = card.clone();
        [card.name, card.state, card.place]
            .into_iter()
            .chain([card.context, card.numbers])
            .chain(card.said)
    });
    (row.lines.iter().cloned())
        .chain(cells)
        .chain(card)
        .collect()
}
/// Every page's rows as (page, the start of what it says, what Enter does).
fn list(
    pages: &Pages,
    agents: &Agents,
    lights: &Lights,
) -> Vec<(&'static str, String, Option<Open>)> {
    let run = Run {
        running: false,
        start_flow: false,
        skills: 3,
        agents,
        lights,
        now: Instant::now(),
        live: Live::default(),
    };
    (TABS.iter().enumerate())
        .flat_map(|(tab, (page, _))| {
            let rows = pages.rows(tab, &run);
            (rows.into_iter().flat_map(|(_, rows)| rows))
                .map(|row| (*page, said(&row)[0].clone(), row.open))
        })
        .collect()
}

#[test]
fn every_page_lists_its_rows_without_a_terminal() {
    let (pages, agents, lights) = session();
    let rows = list(&pages, &agents, &lights);
    let opens = |page: &str, start: &str| {
        (rows.iter())
            .find(|(p, line, _)| *p == page && line.starts_with(start))
            .unwrap_or_else(|| panic!("{page} has no row {start:?}: {rows:#?}"))
            .2
    };
    assert_eq!(opens("1 Live", "▶ Resume"), Some(Open::Command(1)));
    // The agent that asks is first and can be gone to; a session found outside can't.
    assert_eq!(opens("1 Live", "claude"), Some(Open::Agent(0)));
    assert_eq!(opens("1 Live", "app"), None);
    assert_eq!(opens("2 Mappings", "/configure"), Some(Open::Command(0)));
    assert_eq!(
        opens("3 Agents", "claude · tmux"),
        Some(Open::Command(AGENT))
    );
    assert_eq!(
        opens("4 Prompts", "plan.md"),
        Some(Open::Command(PROMPT + 1))
    );
    assert_eq!(
        opens("5 Devices", "/practice"),
        Some(Open::Command(PRACTICE))
    );
    let browser = opens("6 Apps & profiles", "Browser · firefox.desktop");
    assert_eq!(browser, Some(Open::Command(PROFILE)));
    assert_eq!(
        opens("7 Xbox", "Stick dead zone"),
        Some(Open::Command(TUNING))
    );
    assert_eq!(opens("8 System", "No problems"), None);
    assert_eq!(opens("8 System", "What moved"), Some(Open::WhatMoved));
    assert_eq!(opens("9 Insights", "Pad 1 · 3"), None);
    assert_eq!(
        opens("0 AI", "Ask Claude Code about my setup"),
        Some(Open::Command(ASK_ABOUT))
    );
}

/// v9 ticket 150: a shell adds the indents, heading lines and columns; none is in the text.
#[test]
fn no_row_carries_a_terminals_drawing() {
    let (mut pages, agents, lights) = session();
    let config = pages.view.clone().unwrap();
    let mut pad = Mapping::new(Control::note(10, 36).unwrap(), "a", "tap").unwrap();
    pad.label = "Bank A Pad 1".into();
    let map = ControllerMap {
        akai: &[pad],
        pads: None,
        xbox: &[],
        bank_b: false,
        shown_layer: 1,
        held_layer: None,
        last_xbox: false,
        mark: &|_| Some('●'),
    }
    .rows(&config);
    let run = Run {
        running: false,
        start_flow: false,
        skills: 3,
        agents: &agents,
        lights: &lights,
        now: Instant::now(),
        live: Live {
            pads: vec![
                ("Pad 1 · Copy · done".into(), true),
                ("Pad 2 · Paste · done".into(), false),
            ],
            toggles: vec![("Pad 3".into(), "Shift".into(), true)],
            map,
            ..Live::default()
        },
    };
    let mut kinds = Vec::new();
    for (focus, cards) in [(false, false), (false, true), (true, false)] {
        (pages.focus, pages.agent_cards) = (focus, cards);
        for (tab, (page, _)) in TABS.iter().enumerate() {
            for row in (pages.rows(tab, &run).into_iter()).flat_map(|(_, rows)| rows) {
                for text in said(&row) {
                    assert!(!text.starts_with(' '), "{page}: {text:?}");
                    assert!(
                        !text.contains("──") && !text.contains("━━"),
                        "{page}: {text:?}"
                    );
                }
                kinds.push((row.kind, said(&row)[0].clone(), row.cells));
            }
        }
    }
    // A field tells what each row is.
    let kind = |start: &str| {
        let found = kinds.iter().find(|(_, text, _)| text.starts_with(start));
        found.unwrap_or_else(|| panic!("no {start:?}")).0
    };
    assert_eq!(kind("Assign"), Kind::Heading);
    assert_eq!(kind("/configure"), Kind::Plain);
    assert_eq!(kind("Start over"), Kind::Danger);
    assert_eq!(kind("app"), Kind::Unavailable, "a session found outside");
    assert_eq!(kind("Pad 1 · Copy"), Kind::Pressed);
    // The map's cells: the mapped pad has its mark beside its text, not in it.
    let pads = kinds
        .iter()
        .find(|(_, text, _)| text.starts_with("Pad 1 A"));
    let (table, cells) = pads.unwrap().2.as_ref().unwrap();
    assert_eq!((*table, cells.len()), (Table::Akai, 4));
    assert_eq!((cells[0].mark, cells[1].mark), (Some('●'), Some('·')));
}

#[test]
fn a_page_says_what_it_refuses_and_what_a_key_may_change() {
    let (pages, ..) = session();
    let prompt = |n| pages.movable_prompt(Some(Open::Command(n)));
    assert_eq!(prompt(PROMPT + 1).unwrap(), "plan.md");
    assert_eq!(prompt(PROMPT + 2), None, "New prompt");
    assert_eq!(prompt(AGENT), None);
    assert_eq!(pages.profile_at(PROFILE).unwrap().name, "Browser");
    assert!(pages.profile_at(PROFILE + 1).is_none(), "New profile");
    assert_eq!(ask_kind(ASK_FAMILY), Some(AskKind::Family));
    assert_eq!(ask_kind(AGENT), None);

    let mut modes = Modes::started();
    assert_eq!(resume_refused(&modes, false), None);
    modes.verify_context(false);
    assert!(
        resume_refused(&modes, false)
            .unwrap()
            .contains("/prog-select")
    );
    assert_eq!(resume_refused(&modes, true), None, "a numpad still fires");
}

/// A screen opens only once everything was let go, and the journal says what was.
#[test]
fn a_screen_opens_only_after_a_clean_release() {
    let mut modes = Modes::started();
    modes.want_run();
    modes.released = 2;
    let (released, _) = modes.let_go(&mut None);
    modes.enter(&RunMode::Detecting, released, false);
    assert_eq!(modes.mode(false), RunMode::Running);
    let (released, _) = modes.let_go(&mut None);
    modes.enter(&RunMode::Detecting, released, true);
    assert_eq!(modes.mode(false), RunMode::Detecting);
    let line = modes.change(modes.mode(false), Some(ModeCause::Started));
    assert_eq!(
        line.unwrap(),
        "starting → detecting (VibeConsole started) | keys released: 2 | MIDI messages dropped: 0"
    );
    assert_eq!(modes.change(RunMode::Detecting, None), None, "said once");
}

#[test]
fn the_status_line_names_the_controller_the_profile_and_the_run() {
    let akai = Used::Akai {
        program: "Akai MPK mini · Program 1".into(),
        verified: true,
        hard: String::new(),
    };
    assert_eq!(
        status_line(&akai, "Default", "RUNNING | 0 await release"),
        "Akai MPK mini · Program 1 (hardware/RAM verified) | Default | RUNNING | 0 await release"
    );
    let xbox = Used::Xbox(xbox_header("Apps", 1, " · layer 2 (LB) · USB"));
    assert_eq!(
        status_line(&xbox, "Browser profile · focused", "RUNNING"),
        "Xbox · Apps · layer 2 (LB) · USB · RUNNING | Browser profile · focused"
    );
}

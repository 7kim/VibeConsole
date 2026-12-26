//! v9 ticket 18: what each control fired is counted by a word for it, never by a text; Insights
//! shows it for every range.

use super::*;
use crate::actions::{Action, Target};
use crate::usage::{Day, RANGES, file, flush, load, today};
use vibeconsole_core::session::pages::Insight;

fn shown(ui: &Terminal) -> String {
    (ui.pages.insights.iter())
        .flat_map(|(title, rows)| {
            let rows = rows.iter().flat_map(|row| row.lines.clone());
            std::iter::once(title.clone()).chain(rows)
        })
        .collect::<Vec<_>>()
        .join("\n")
}
fn counted(ui: &mut Terminal) -> Day {
    ui.flush_usage();
    let (days, notices) = load(ui.usage_dir.as_ref().unwrap(), today(), 1);
    assert!(notices.is_empty(), "{notices:?}");
    days[0].1.clone()
}

/// Every action's word: the shortcut itself, a prompt's or app's name; never a command, a link, a
/// folder, a password or a text.
#[test]
fn a_word_names_the_action_and_never_a_text_of_yours() {
    let pad = Control::from_note(10, 36).unwrap();
    let word = |action: Action| {
        crate::usage::word(&Mapping::new_action(pad, mappings::Input::Pad, action).unwrap())
    };
    assert_eq!(
        crate::usage::word(&Mapping::new(pad, "Ctrl+Shift+T", "tap").unwrap()),
        "Ctrl+Shift+T"
    );
    assert_eq!(word(Action::Volume { up: true, step: 5 }), "Volume up 5%");
    assert_eq!(
        word(Action::Prompt {
            file: "review".into(),
            target: Target::Focused { shift: false },
            enter: true
        }),
        "review"
    );
    assert_eq!(
        word(Action::Application(
            "/usr/share/applications/org.gnome.Calculator.desktop".into()
        )),
        "org.gnome.Calculator"
    );
    let secret = "s3cret-words";
    for action in [
        Action::Command {
            window: "build".into(),
            dir: "/home".into(),
            line: format!("curl {secret}"),
        },
        Action::PromptOwn {
            file: "review".into(),
            target: Target::Focused { shift: false },
            enter: true,
            text: secret.into(),
        },
        Action::Browser {
            browser: crate::actions::Browser::Chrome,
            what: crate::actions::BrowserDo::OpenUrl(format!("https://example.com/{secret}")),
        },
        Action::Playwright(crate::actions::Playwright::Codegen(format!(
            "https://example.com/{secret}"
        ))),
    ] {
        let said = word(action);
        assert!(!said.contains(secret) && !said.is_empty(), "{said}");
    }
}

/// A press counts its control, its action's word and both together; a prompt sequence counts only
/// the step it sent; a knob's turn counts once.
#[test]
fn a_press_counts_what_its_control_fired() {
    let (dir, mut ui, ran, [mute, down, sequence, _]) = configure_session("usage-fired");
    ui.usage_dir = Some(dir.join("usage"));
    let step = |file: &str| Action::Prompt {
        file: file.into(),
        target: Target::Focused { shift: false },
        enter: true,
    };
    let steps = vec![step("plan"), step("build")];
    let mapping = Mapping::new_action(
        sequence,
        mappings::Input::Pad,
        Action::PromptSequence(steps.clone()),
    )
    .unwrap();
    ui.count_press(sequence, Some(&mapping));
    ui.positions.sent(sequence, &steps);
    ui.count_press(sequence, Some(&mapping));
    ui.positions.sent(sequence, &steps);
    ui.count_press(sequence, Some(&mapping)); // finished: it sends nothing
    for pad in [mute, down, down] {
        ui.handle_events(vec![
            Event::Press(pad),
            Event::Release(pad, crate::ReleaseType::NoteOff),
        ])
        .unwrap();
    }
    let _ = ran.recv_timeout(Duration::from_secs(2));
    let clock = stop_clock(&mut ui);
    let knob = Control {
        message: crate::Message::Cc,
        channel: 1,
        id: 70,
        direction: 1,
    };
    let turn = Mapping::new_action(
        knob,
        mappings::Input::Knob { step: 4 },
        Action::Volume { up: true, step: 5 },
    )
    .unwrap();
    for wait in [100, 100, 1500] {
        ui.count_turn(knob, Some(&turn));
        clock.advance(Duration::from_millis(wait));
    }
    ui.count_turn(knob, Some(&turn));
    let day = counted(&mut ui);
    let names = [mute, down, sequence, knob].map(|c| ui.name(c));
    assert_eq!(day.most("prompt"), [("build", 1), ("plan", 1)]);
    assert_eq!(day.fired_by(&names[1]), [("Down", 2)]);
    assert_eq!(day.fired_by(&names[3]), [("Volume up 5%", 2)], "two turns");
    assert_eq!(day.fired_by(&names[2]), [("build", 1), ("plan", 1)]);
    assert_eq!(day.total("press"), 8);
    let families = day.families();
    let shortcuts = families.iter().find(|(name, ..)| *name == "shortcut");
    assert_eq!(shortcuts.unwrap().2, [("Down".to_string(), 2)]);
    for (_, n, rows) in &families {
        assert_eq!(*n, rows.iter().map(|(_, n)| n).sum::<u64>(), "{families:?}");
    }
    drop(ui);
    std::fs::remove_dir_all(dir).unwrap();
}

/// A risky press counts what it did once its second is up, never when it is let go before; a choice
/// knob counts the prompt it sent; a saved sequence is named with its step.
#[test]
fn only_what_fired_is_counted() {
    let (dir, mut ui, _ran, [risky, _, _, saved]) = configure_session("usage-risky");
    ui.usage_dir = Some(dir.join("usage"));
    let mut down = Mapping::new(risky, "Down", "tap").unwrap();
    down.risky = true;
    let prompt = Action::Prompt {
        file: "plan".into(),
        target: Target::Focused { shift: false },
        enter: true,
    };
    let mut config = mappings::load_config(&ui.path).unwrap();
    config.sequences.push(("ship".into(), vec![prompt.clone()]));
    mappings::save_config(&ui.path, &config).unwrap();
    let sequence = Action::SavedSequence("ship".into());
    let sequence = Mapping::new_action(saved, mappings::Input::Pad, sequence).unwrap();
    let knob = Control {
        message: crate::Message::Cc,
        channel: 1,
        id: 70,
        direction: 1,
    };
    let steps = Action::Choice(vec![prompt.clone(), prompt.clone()]);
    let choice = Mapping::new_action(knob, mappings::Input::Knob { step: 4 }, steps).unwrap();
    ui.run_mappings = vec![down, sequence.clone(), choice];
    let output = ui.output.as_mut().unwrap();
    output.pause().unwrap();
    output.keyboard.replace(&ui.run_mappings).unwrap();
    output.keyboard.resume();
    let clock = stop_clock(&mut ui);
    let let_go = Event::Release(risky, crate::ReleaseType::NoteOff);
    ui.handle_events(vec![Event::Press(risky), let_go.clone()])
        .unwrap();
    ui.tick().unwrap();
    assert_eq!(ui.usage_pending.of("fired").count(), 0, "let go early");
    ui.handle_events(vec![Event::Press(risky)]).unwrap();
    clock.advance(Duration::from_millis(1050));
    ui.tick().unwrap();
    ui.handle_events(vec![let_go]).unwrap();
    ui.dialed(crate::motion::Dialed::Send(prompt, 0, 2, knob));
    ui.count_press(saved, Some(&sequence));
    let day = counted(&mut ui);
    let names = [risky, knob, saved].map(|c| ui.name(c));
    assert_eq!(day.fired_by(&names[0]), [("Down", 1)]);
    assert_eq!(day.fired_by(&names[1]), [("plan", 1)]);
    assert_eq!(day.fired_by(&names[2]), [("ship: plan", 1)]);
    assert_eq!(day.total("press"), 4);
    drop(ui);
    std::fs::remove_dir_all(dir).unwrap();
}

/// Each range counts its own days, all time from the first day file; Enter on a family lists
/// everything in it with its count, days from before the names were kept as their own row.
#[test]
fn insights_lists_every_shortcut_and_prompt_for_every_range() {
    let (dir, mut ui, _ran, _) = configure_session("insights-ranges");
    let usage = dir.join("usage");
    ui.usage_dir = Some(usage.clone());
    for (back, n) in [
        (0, 1),
        (5, 10),
        (20, 100),
        (50, 1000),
        (80, 10_000),
        (400, 100_000),
    ] {
        let mut day = Day::default();
        day.add("press", "Bank A Pad 5", n);
        day.add("family", "shortcut", n);
        day.add("fired", "shortcut: Ctrl+C", n);
        day.add("control", "Bank A Pad 5 → Ctrl+C", n);
        day.add("family", "prompt", n);
        if back != 400 {
            day.add("fired", "prompt: review", n);
        }
        flush(&usage, today() - back, &day).unwrap();
    }
    assert!(file(&usage, today() - 400).exists());
    let start = ui.pages.insights_range;
    let wanted = [1, 11, 111, 1111, 11_111, 111_111];
    for _ in RANGES {
        ui.read_insights();
        let at = ui.pages.insights_range;
        let (name, n) = (RANGES[at].0, wanted[at]);
        let text = shown(&ui);
        assert!(text.contains(&format!("Range: {name}")), "{text}");
        assert!(
            text.contains(&format!("Bank A Pad 5 · {n} · Ctrl+C ×{n}")),
            "{text}"
        );
        let of = |family: &str| {
            let (_, rows) = ui.pages.fired.iter().find(|(f, _)| f == family).unwrap();
            rows.clone()
        };
        assert_eq!(of("shortcut"), [format!("Ctrl+C · {n}")]);
        if name == "all time" {
            assert_eq!(
                of("prompt"),
                ["review · 11111", "counted before their names were · 100000"]
            );
        } else {
            assert_eq!(of("prompt"), [format!("review · {n}")]);
        }
        // v9 ticket 150: the terminal lays the families' cells out in columns.
        let drawn = (ui.tab_panes(8, 100, usize::MAX).into_iter())
            .flat_map(|(_, rows)| rows.into_iter().flat_map(|(lines, _)| lines))
            .collect::<Vec<_>>();
        let family = format!("  shortcut        █████      50% · {n}");
        assert!(drawn.contains(&family), "no {family:?} in {drawn:#?}");
        ui.open_insights(Insight::Range).unwrap();
    }
    assert_eq!(ui.pages.insights_range, start, "back at the first range");
    let family = (ui.pages.fired.iter().position(|(f, _)| f == "prompt")).unwrap();
    ui.script = Some(Play {
        steps: [Step::Key(Key::Escape)].into(),
        ..Play::default()
    });
    ui.open_insights(Insight::Family(family)).unwrap();
    let screen = ui.script.take().unwrap().screens.join("\n");
    assert!(
        screen.contains("What fired · prompt · last 30 days"),
        "{screen}"
    );
    assert!(screen.contains("review · 111"), "{screen}");
    drop(ui);
    std::fs::remove_dir_all(dir).unwrap();
}

/// v9 ticket 159: one project's counts, or those with no project, in every pane; what was counted
/// before the project was kept is only in All projects, and the page says so. The choice is the
/// view's: it changes no project and is in no file.
#[test]
fn insights_shows_one_projects_counts() {
    let (dir, mut ui, _ran, [mute, down, ..]) = configure_session("insights-project");
    let usage = dir.join("usage");
    ui.usage_dir = Some(usage.clone());
    // A day file as VibeConsole wrote it before: rows of three columns.
    let old = "control\tBank A Pad 9 → Ctrl+Z\t40\nfamily\tshortcut\t40\nfired\tshortcut: Ctrl+Z\t40\npress\tBank A Pad 9\t40\nproject\tapi\t30\n";
    std::fs::create_dir_all(&usage).unwrap();
    std::fs::write(file(&usage, today() - 3), old).unwrap();
    let press = |ui: &mut Terminal, project: Option<&str>, control, keys, times| {
        ui.project = project.map(Into::into);
        for _ in 0..times {
            let mapping = Mapping::new(control, keys, "tap").unwrap();
            ui.count_press(control, Some(&mapping));
        }
    };
    press(&mut ui, Some("api"), mute, "Ctrl+A", 3);
    press(&mut ui, Some("site"), down, "Ctrl+B", 2);
    press(&mut ui, None, down, "Ctrl+B", 1);
    ui.flush_usage();
    let text = std::fs::read_to_string(file(&usage, today())).unwrap();
    assert!(text.contains("fired\tshortcut: Ctrl+A\t3\tapi\n"), "{text}");
    assert_eq!(
        Day::parse(&text).unwrap().text(),
        text,
        "read back as written"
    );
    assert_eq!(
        Day::parse(old).unwrap().text(),
        old,
        "an old file stays as it was"
    );

    ui.read_insights();
    let rows = |ui: &Terminal| {
        let rows = ui.pages.insights_projects.iter();
        rows.map(|(_, row)| row.clone()).collect::<Vec<_>>()
    };
    let offered = [
        "All projects · presses 46",
        "api · presses 33",
        "site · presses 2",
        "No project · presses 1",
    ];
    assert_eq!(rows(&ui), offered);
    let all = shown(&ui);
    assert!(all.contains("Presses 46 · today 6"), "{all}");
    assert!(all.contains("Project: All projects"), "{all}");
    assert!(!all.contains("only in All projects"), "{all}");

    let config = std::fs::read(&ui.path).ok();
    for (row, presses, has, hasnt) in [
        (1, 3, "Ctrl+A ×3", ["Ctrl+B", "Ctrl+Z"]),
        (2, 2, "Ctrl+B ×2", ["Ctrl+A", "Ctrl+Z"]),
        (3, 1, "Ctrl+B ×1", ["Ctrl+A", "Ctrl+Z"]),
    ] {
        ui.script = Some(Play {
            steps: [Key::Down, Key::Enter].map(Step::Key).into(),
            ..Play::default()
        });
        ui.open_insights(Insight::Project).unwrap(); // one down from the row chosen last
        ui.script = None;
        assert_eq!(ui.pages.insights_project, ui.pages.insights_projects[row].0);
        let text = shown(&ui);
        assert!(
            text.contains(&format!("Presses {presses} · today {presses}")),
            "{text}"
        );
        assert!(text.contains(has), "{text}");
        assert!(hasnt.iter().all(|word| !text.contains(word)), "{text}");
        assert!(
            text.contains("Presses only in All projects: 40 ·"),
            "{text}"
        );
        assert!(text.contains("always every project"), "{text}");
        assert_eq!(rows(&ui), offered, "the choice stays the same");
        assert!(ui.pages.fired.iter().all(|(_, rows)| rows.len() == 1));
    }
    assert_eq!(ui.project, None, "the current project stays");
    assert_eq!(std::fs::read(&ui.path).ok(), config);
    drop(ui);
    std::fs::remove_dir_all(dir).unwrap();
}

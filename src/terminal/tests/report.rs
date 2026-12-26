//! v9 ticket 18: "What do you know about me?": its tables are the counts, it is saved where the
//! person chose, and nothing is sent before they say so.

use super::*;
use crate::actions::{Action, Target};
use crate::usage::{Day, flush, today};
use Key::*;

const REPLY: &str =
    "Sure!\n## What stands out\n\n- You press Pad 5 a lot.\n\n## Recommendations\n\n1. Rest it.";

/// A folder with a space, counts of three days and two agents.
fn setup(name: &str) -> (PathBuf, PathBuf, Script) {
    let (dir, _ui, _ran, _) = configure_session(name);
    let path = dir.join("mappings.tsv");
    let home = dir.join("my home");
    std::fs::create_dir_all(home.join("Documents")).unwrap();
    let mut config = mappings::load_config(&path).unwrap();
    config.agents = [("one", "codex"), ("two", "claude --resume")]
        .map(|(name, launch)| mappings::Agent::new(name, launch, name).unwrap())
        .to_vec();
    mappings::save_config(&path, &config).unwrap();
    let usage = dir.join("state").join("usage");
    for (back, n) in [(0, 7), (3, 20), (200, 1000)] {
        let mut day = Day::default();
        day.add("press", "Bank A Pad 5", n);
        day.add("press", "Xbox A", 1);
        day.add("keys", "-", 2 * n);
        day.add("family", "shortcut", n);
        day.add("fired", "shortcut: Ctrl+|", n);
        day.add("control", "Bank A Pad 5 → Ctrl+|", n);
        day.add("family", "prompt", 1);
        day.add("fired", "prompt: re_view", 1);
        day.add("control", "Xbox A → re_view", 1);
        day.add("prompt", "re_view", 1);
        day.add("project", "a \"b\" #1; <c>", n + 1);
        day.add("project-prompt", "a \"b\" #1; <c>", 1);
        flush(&usage, today() - back, &day).unwrap();
    }
    let ui = Script {
        usage: Some(usage),
        lookup: (String::new(), Some(home.clone()), None),
        ..Default::default()
    };
    (dir, home, ui)
}
fn run(ui: &mut Script, dir: &Path, keys: &[Key]) {
    ui.keys = keys.iter().copied().collect();
    ask_for(ui, &dir.join("mappings.tsv"), AskKind::Report).unwrap();
    assert!(ui.keys.is_empty(), "{}", ui.screens.join("\n----\n"));
}
fn reports(folder: &Path) -> Vec<PathBuf> {
    let mut files = (std::fs::read_dir(folder).unwrap().flatten())
        .map(|f| f.path())
        .filter(|f| f.extension().is_some_and(|e| e == "md"))
        .collect::<Vec<_>>();
    files.sort();
    files
}
/// The numbers of the table under `heading`: its first two columns.
fn rows(text: &str, heading: &str) -> Vec<(String, u64)> {
    let (_, after) = text.split_once(&format!("\n{heading}\n")).unwrap();
    (after.lines())
        .skip_while(|l| !l.starts_with("| ---"))
        .skip(1)
        .take_while(|l| l.starts_with('|'))
        .map(|l| {
            let mut cells = l.trim_matches('|').split(" | ").map(str::trim);
            let name = cells.next().unwrap().to_owned();
            (
                name,
                cells
                    .next()
                    .unwrap()
                    .trim_end_matches(" |")
                    .parse()
                    .unwrap(),
            )
        })
        .collect()
}

/// Range, tables only, folder: a report whose tables and charts hold the range's counts.
#[test]
fn the_reports_tables_and_charts_match_the_counts() {
    let (dir, home, mut ui) = setup("report-tables");
    // Last 30 days, VibeConsole alone, Documents; then Read it, back, Back.
    run(&mut ui, &dir, &[Enter, Enter, Enter, Enter, Escape, Escape]);
    assert!(
        ui.asked.is_empty() && ui.submitted.is_empty(),
        "nothing sent"
    );
    let files = reports(&home.join("Documents"));
    let text = std::fs::read_to_string(&files[0]).unwrap();
    let pairs = |of: &[(&str, u64)]| {
        of.iter()
            .map(|(k, n)| (k.to_string(), *n))
            .collect::<Vec<_>>()
    };
    let is = |heading: &str, want: &[(&str, u64)]| {
        assert_eq!(rows(&text, heading), pairs(want), "{heading}\n{text}");
    };
    is(
        "## Summary",
        &[
            ("Presses", 29),
            ("Keys typed for you", 54),
            ("Prompts sent to agents", 2),
            ("Agents answered", 0),
        ],
    );
    is("## Actions by family", &[("shortcut", 27), ("prompt", 2)]);
    is("### shortcut", &[("Ctrl+\\|", 27)]);
    is("### prompt", &[("re\\_view", 2)]);
    is(
        "## Most-used controls",
        &[("Bank A Pad 5", 27), ("Xbox A", 2)],
    );
    is("## Prompts", &[("re\\_view", 2)]);
    is("## Projects", &[("a \"b\" #1; &lt;c>", 29)]);
    let days = rows(&text, "## Activity");
    assert_eq!(days.len(), 30);
    assert_eq!(days.iter().map(|(_, n)| n).sum::<u64>(), 29);
    // The charts hold the same numbers.
    let bar = text.lines().find_map(|l| l.trim().strip_prefix("bar ["));
    let bar = bar.unwrap().trim_end_matches(']').split(", ");
    let bar = bar.map(|n| n.parse::<u64>().unwrap()).collect::<Vec<_>>();
    assert_eq!(bar, days.iter().map(|(_, n)| *n).collect::<Vec<_>>());
    assert!(
        text.contains("  \"shortcut\" : 27\n  \"prompt\" : 2\n"),
        "{text}"
    );
    assert!(
        text.contains("  \"a 'b' #35;1#59; #60;c#62;\" : 29\n"),
        "{text}"
    );
    assert!(
        ui.screens.iter().any(|s| s.contains("## Summary")),
        "read here"
    );

    // All time is per month and has the old day too; the same day's report gets its own file.
    let all = [Enter, Down, Down, Down, Enter, Enter, Enter, Escape]; // New report, all time
    run(&mut ui, &dir, &all);
    let files = reports(&home.join("Documents"));
    assert_eq!(files.len(), 2, "{files:?}");
    let longer = std::fs::read_to_string(
        files
            .iter()
            .find(|f| f.to_str().unwrap().ends_with("-2.md"))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(rows(&longer, "## Summary")[0].1, 1030);
    assert!(longer.contains("Presses per month"), "{longer}");

    // The last one opens again without asking anything.
    run(&mut ui, &dir, &[Down, Enter, Escape]);
    assert_eq!(reports(&home.join("Documents")).len(), 2);
    std::fs::remove_dir_all(dir).unwrap();
}

/// The agent gets the tables only after a yes, and adds its two parts; when it fails, or answers
/// something else, the tables stay and the stage is named.
#[test]
fn an_agent_adds_words_and_a_failure_keeps_the_tables() {
    let (dir, home, mut ui) = setup("report-agent");
    let ask = [Enter, Down, Enter, Enter, Escape]; // 30 days, also ask, Documents, leave
    ui.replies = [REPLY.to_string(), "No idea.".into()].into();
    run(&mut ui, &dir, &ask);
    let consent = (ui.screens.iter())
        .find(|s| s.contains("Who writes the report?"))
        .unwrap();
    for part in [
        "prompts",
        "projects",
        "what is on each control",
        "Never prompt text",
        "send nothing",
    ] {
        assert!(consent.contains(part), "{part}: {consent}");
    }
    let files = reports(&home.join("Documents"));
    let text = std::fs::read_to_string(&files[0]).unwrap();
    assert!(
        text.contains("## Summary") && text.ends_with("1. Rest it.\n"),
        "{text}"
    );
    assert!(!text.contains("Sure!"), "{text}");
    let sent = &ui.asked[0];
    assert!(
        sent.contains("vibeconsole-ask-report") && sent.contains("| Presses | 29 |"),
        "{sent}"
    );
    assert!(
        sent.contains("Bank A Pad 2: Down"),
        "what is on each control: {sent}"
    );
    assert!(!text.contains("What is on each control"), "{text}");
    assert!(!sent.contains(home.to_str().unwrap()), "no folder is sent");

    let again = [&[Enter][..], &ask].concat(); // New report first
    run(&mut ui, &dir, &again);
    let said = ui.screens.last().unwrap();
    assert!(
        said.contains("Only the tables are saved: validation:"),
        "{said}"
    );
    ui.ask_error = Some("timeout".into());
    run(&mut ui, &dir, &again);
    let said = ui.screens.last().unwrap();
    assert!(
        said.contains("Only the tables are saved: process: timeout"),
        "{said}"
    );
    let files = reports(&home.join("Documents"));
    assert_eq!(files.len(), 3);
    for file in files {
        assert!(
            std::fs::read_to_string(file)
                .unwrap()
                .contains("| Presses | 29 |")
        );
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// A range with nothing in it says so, asks no agent and lists every assignment as unused.
#[test]
fn an_empty_range_says_nothing_was_counted() {
    let (dir, home, mut ui) = setup("report-empty");
    std::fs::remove_dir_all(ui.usage.as_ref().unwrap()).unwrap();
    std::fs::create_dir_all(ui.usage.as_ref().unwrap()).unwrap();
    run(&mut ui, &dir, &[Enter, Enter, Escape]); // 30 days, Documents
    let text = std::fs::read_to_string(&reports(&home.join("Documents"))[0]).unwrap();
    assert!(
        text.contains("Nothing was counted") && !text.contains("mermaid"),
        "{text}"
    );
    let config = mappings::load_config(&dir.join("mappings.tsv")).unwrap();
    let own = config.profiles.iter().map(|p| p.mappings.len());
    let assigned = config.mappings.len() + own.sum::<usize>();
    let unused = part(&text, "## Assigned but not used");
    let listed = unused.lines().filter(|l| l.starts_with('|')).count();
    assert!(assigned > 0);
    assert_eq!(listed, assigned + 2, "{unused}"); // and the table's two heading lines
    let unread = "Some of this time's counts can't be read";
    assert!(!text.contains(unread), "{text}");
    // A day that can't be read may have used them: the report says so, not only the screen.
    std::fs::create_dir(crate::usage::file(ui.usage.as_ref().unwrap(), today())).unwrap();
    std::fs::remove_file(&reports(&home.join("Documents"))[0]).unwrap();
    run(&mut ui, &dir, &[Enter, Enter, Escape]);
    let text = std::fs::read_to_string(&reports(&home.join("Documents"))[0]).unwrap();
    assert!(text.contains(unread), "{text}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// Approve, an extra prompt, an agent, Send: only Send sends, and it sends the report's path.
/// Plannotator's approval opens the same picker; every other outcome sends nothing.
#[test]
fn only_send_sends_the_report_whatever_the_review_said() {
    let (dir, home, mut ui) = setup("report-send");
    run(&mut ui, &dir, &[Enter, Enter, Enter, Escape]);
    let file = reports(&home.join("Documents")).remove(0);
    let name = file.to_str().unwrap().to_owned();
    let open = [Down, Enter]; // the last report
    let approve = [Down, Enter];
    // Back at the picker, the extra prompt and the question: nothing is sent.
    for back in [&[Escape][..], &[Enter, Escape], &[Enter, Enter, Enter]] {
        run(
            &mut ui,
            &dir,
            &[&open[..], &approve, back, &[Escape]].concat(),
        );
        assert!(ui.submitted.is_empty());
    }
    let typed = "go".bytes().map(Character).collect::<Vec<_>>();
    let send = [&[Down, Enter][..], &typed, &[Enter, Down, Enter]].concat(); // agent two, Send
    run(
        &mut ui,
        &dir,
        &[&open[..], &approve, &send, &[Escape]].concat(),
    );
    let [
        Action::PromptOwn {
            target,
            enter,
            text,
            ..
        },
    ] = &ui.submitted[..]
    else {
        panic!("{:?}", ui.submitted);
    };
    assert_eq!((target, *enter), (&Target::Agent("two".into()), true));
    assert!(
        text.contains(&name) && text.ends_with("Change nothing yet.\ngo"),
        "{text}"
    );
    ui.submitted[0].validate().unwrap();
    ui.submitted.clear();

    let review = [Down, Down, Enter];
    for (ended, says) in [
        (
            Some((1, r#"{"decision":"annotated","feedback":"too long"}"#, "")),
            "too long",
        ),
        (
            Some((1, r#"{"decision":"dismissed","closedBy":"tab"}"#, "")),
            "closed without approval",
        ),
        (
            Some((
                1,
                r#"{"decision":"dismissed","feedback":"wrong range"}"#,
                "",
            )),
            "wrong range",
        ),
        (Some((2, "", "File not found")), "File not found"),
        (Some((0, "not json", "")), "can't be read"),
        (Some((1, r#"{"decision":"approved"}"#, "")), "don't agree"),
        (Some((0, r#"{"decision":"dismissed"}"#, "")), "don't agree"),
        (None, "stopped"),
    ] {
        ui.tools = [ended].into();
        run(&mut ui, &dir, &[&open[..], &review, &[Escape]].concat());
        let said = ui.screens.last().unwrap();
        assert!(said.contains(says), "{says}: {said}");
        assert!(ui.submitted.is_empty(), "{ended:?}");
    }
    // Missing: named, and the report stays open.
    run(&mut ui, &dir, &[&open[..], &review, &[Escape]].concat());
    assert!(
        ui.screens
            .last()
            .unwrap()
            .contains("Plannotator review: No such file")
    );
    let approved = Some((0, r#"{"decision":"approved"}"#, ""));
    for (then, sends) in [(&[Escape][..], 0), (&[Enter, Enter, Down, Enter], 1)] {
        ui.tools = [approved].into();
        run(
            &mut ui,
            &dir,
            &[&open[..], &review, then, &[Escape]].concat(),
        );
        assert_eq!(ui.submitted.len(), sends);
    }
    let call = [
        "plannotator",
        "annotate",
        &name,
        "--gate",
        "--json",
        "--require-approval",
    ];
    assert!(name.contains("my home") && ui.tool_calls.iter().all(|c| *c == call));
    ui.submitted.clear();

    // A web page is asked only of a Claude Code agent, and only on Send.
    let web = [Down, Down, Down, Down, Enter];
    run(
        &mut ui,
        &dir,
        &[&open[..], &web, &[Enter, Down, Enter, Escape]].concat(),
    );
    let [Action::PromptOwn { target, text, .. }] = &ui.submitted[..] else {
        panic!("{:?}", ui.submitted);
    };
    assert_eq!(target, &Target::Agent("two".into()));
    assert!(text.contains("only I can open"), "{text}");

    // The charts beside the report; a failure keeps it and names the stage.
    let svg = [Down, Down, Down, Enter];
    for (ended, says) in [
        ((0, "", ""), "Charts saved:"),
        (
            (1, "", "\nno browser"),
            "Chart drawing: no browser; the report is still here",
        ),
    ] {
        ui.tools = [Some(ended)].into();
        run(&mut ui, &dir, &[&open[..], &svg, &[Escape]].concat());
        assert!(ui.screens.last().unwrap().contains(says), "{says}");
    }
    let out = name.replace(".md", ".svg");
    assert_eq!(
        ui.tool_calls.last().unwrap(),
        &["mmdc", "-i", &name, "-o", &out]
    );
    assert!(file.is_file());
    std::fs::remove_dir_all(dir).unwrap();
}

fn day_of(pairs: &[(&'static str, &str, u64)]) -> Day {
    let mut day = Day::default();
    for (kind, key, n) in pairs {
        day.add(kind, key, *n);
    }
    day
}
/// The part under `heading`, up to the next one of its level or above.
fn part<'a>(text: &'a str, heading: &str) -> &'a str {
    let (_, after) = text
        .split_once(&format!("\n{heading}\n"))
        .unwrap_or_else(|| panic!("no {heading}: {text}"));
    after.split("\n#").next().unwrap()
}

/// v9 ticket 159: what is assigned and never fired in the range is listed with its place, control
/// and action; what fired once isn't; the same control and action in two programs is said to be
/// one count; and no command, link, folder or text is in it.
#[test]
fn the_report_lists_what_was_not_used() {
    use crate::mappings::{Context, Input, Profile};
    let pad = |n: u8| Control::from_note(10, 35 + n).unwrap();
    let on = |context, n, keys: &str| Mapping {
        context,
        label: format!("Bank A Pad {n}"),
        ..Mapping::new(pad(n), keys, "tap").unwrap()
    };
    let action = |n, action| Mapping {
        label: format!("Bank A Pad {n}"),
        ..Mapping::new_action(pad(n), Input::Pad, action).unwrap()
    };
    let (one, two) = (Context::akai(0), Context::akai(1));
    // A hold is counted by its MIDI identity, with the program in the reason.
    let hold = |context| {
        let control = crate::gamepad::with_press(pad(7), crate::gamepad::Press::Hold);
        Mapping {
            context,
            label: "Bank A Pad 7 hold".into(),
            ..Mapping::new(control, "Ctrl+H", "tap").unwrap()
        }
    };
    let knob = |id, side| Mapping {
        label: "Ctrl+Up".into(), // saved with no knob's name
        ..Mapping::new_action(
            Control {
                message: crate::Message::Cc,
                channel: 1,
                id,
                direction: side,
            },
            Input::Knob { step: 4 },
            Action::Volume {
                up: side > 0,
                step: 5,
            },
        )
        .unwrap()
    };
    let step = |file: &str| Action::Prompt {
        file: file.into(),
        target: Target::Focused { shift: false },
        enter: true,
    };
    let now = today() as u64 * 86400 * 1000 + 43_200_000;
    let config = mappings::Config {
        mappings: vec![
            on(one, 1, "Ctrl+A"),
            Mapping {
                saved_at_ms: Some(now),
                ..on(one, 2, "Ctrl+B")
            },
            on(one, 3, "Ctrl+C"),
            on(two, 3, "Ctrl+C"),
            on(two, 1, "Ctrl+D"),
            Mapping {
                context: one,
                ..action(
                    4,
                    Action::Command {
                        window: "build".into(),
                        dir: "/home/me/secret-folder".into(),
                        line: "curl https://secret.example".into(),
                    },
                )
            },
            action(5, Action::PromptSequence(vec![step("plan"), step("build")])),
            action(6, Action::SavedSequence("ship".into())),
            hold(one),
            hold(two),
            knob(70, 1),
            knob(71, -1),
            // Imported, so without a pad's name: its count is of some pad, or it has none.
            Mapping {
                label: "Note ch10 #43".into(),
                ..on(one, 8, "Ctrl+J")
            },
            Mapping {
                label: "Note ch10 #44".into(),
                ..on(one, 9, "Ctrl+K")
            },
        ],
        sequences: vec![("ship".into(), vec![step("go")])],
        profiles: vec![Profile {
            name: "Browser".into(),
            apps: vec!["firefox.desktop".into()],
            mappings: vec![on(one, 1, "Ctrl+T")],
        }],
        ..Default::default()
    };
    let days = [
        (today() - 1, Day::default()),
        (
            today(),
            day_of(&[
                ("press", "Bank A Pad 1", 1),
                ("family", "shortcut", 7),
                ("control", "Bank A Pad 1 → Ctrl+A", 1),
                ("control", "Bank A Pad 3 → Ctrl+C", 2),
                ("control", "Bank A Pad 5 → build", 1),
                (
                    "control",
                    "Note ch10 #42 hold (not on a pad in Program 1) → Ctrl+H",
                    1,
                ),
                ("control", "Bank A Pad 6 → ship: go", 1),
                ("control", "Knob 1 increase → Volume up 5%", 2),
                ("control", "Bank A Pad 8 → Ctrl+J", 4),
                ("control", "Bank A Pad 8 hold → Ctrl+K", 1),
            ]),
        ),
    ];
    let tables = |days: &[(i64, Day)]| {
        vibeconsole_core::report::tables(days, "last 7 days", None, &config, None)
    };
    let text = tables(&days);
    let part = part(&text, "## Assigned but not used");
    let (never, unsure) = part.split_once("These fired, but").unwrap();
    let rows = never
        .lines()
        .filter(|l| l.starts_with("| "))
        .skip(2)
        .collect::<Vec<_>>();
    assert_eq!(rows.len(), 7, "{part}");
    for row in [
        "| Program 1 | Bank A Pad 2 | Ctrl+B | may be new: saved ",
        "| Program 2 | Bank A Pad 1 | Ctrl+D |  |",
        "| Program 2 | Bank A Pad 7 hold | Ctrl+H |  |",
        "| Program 1 | Bank A Pad 4 | a terminal command |  |",
        "| profile Browser, Program 1 | Bank A Pad 1 | Ctrl+T |  |",
        "| Program 1 | Note ch10 #44 | Ctrl+K |  |",
        " | CC ch1 #71 decrease | Volume down 5% |  |",
    ] {
        assert!(never.contains(row), "{row}: {part}");
    }
    assert!(never.contains("may still be new"), "{part}");
    assert!(
        unsure.contains("| Bank A Pad 3 | 2 | Ctrl+C | Program 1 or Program 2 |"),
        "{part}"
    );
    assert!(
        unsure.contains("| Knob 1 increase | 2 | Volume up 5% |"),
        "{part}"
    );
    assert!(
        unsure.contains("| Bank A Pad 8 | 4 | Ctrl+J | Program 1 (Note ch10 #43) |"),
        "{part}"
    );
    assert!(!text.contains("secret"), "{text}");
    assert!(!text.contains("can't be seen here"), "{text}");
    // Counted before the names were: said, since use from then has none.
    let old = [(
        today(),
        day_of(&[("press", "Bank A Pad 1", 5), ("family", "shortcut", 5)]),
    )];
    assert!(tables(&old).contains("use from then can't be seen here"));
}

/// v9 ticket 159: a range beside the one just before it, both counts and the change; new, gone and
/// the same; and no percentage when the time before can't be compared.
#[test]
fn the_report_compares_a_range_with_the_one_before() {
    let (dir, home, mut ui) = setup("report-before");
    let usage = ui.usage.clone().unwrap();
    std::fs::remove_dir_all(&usage).unwrap();
    let day = |pads: &[(&str, &str, u64)]| {
        let mut day = Day::default();
        for (pad, word, n) in pads {
            day.add("press", pad, *n);
            day.add("family", "shortcut", *n);
            day.add("fired", &format!("shortcut: {word}"), *n);
            day.add("control", &format!("{pad} → {word}"), *n);
        }
        day
    };
    let now = [
        ("Pad 1", "Ctrl+W", 412),
        ("Pad 2", "Ctrl+N", 5),
        ("Pad 4", "Ctrl+S", 3),
    ];
    let was = [
        ("Pad 1", "Ctrl+W", 294),
        ("Pad 3", "Ctrl+O", 6),
        ("Pad 4", "Ctrl+S", 3),
    ];
    flush(&usage, today() - 6, &day(&now)).unwrap();
    flush(&usage, today() - 7, &day(&was)).unwrap();
    // The last 7 days (one up from 30), alone, Documents.
    let mut write = |keys: &[Key]| {
        let folder = home.join("Documents");
        let before = reports(&folder);
        run(&mut ui, &dir, keys);
        let file = reports(&folder)
            .into_iter()
            .find(|f| !before.contains(f))
            .unwrap();
        std::fs::read_to_string(file).unwrap()
    };
    let why = "can't be compared with the same length before it";
    let text = write(&[Up, Enter, Enter, Enter, Escape]);
    assert!(
        text.contains(&format!("{why}: VibeConsole began counting on")),
        "{text}"
    );
    assert!(!text.contains("| Before |"), "{text}");

    let old = |back: i64, day: Day| {
        std::fs::write(crate::usage::file(&usage, today() - back), day.text()).unwrap()
    };
    old(20, day(&[("Pad 1", "Ctrl+W", 1)]));
    let text = write(&[Enter, Up, Enter, Enter, Enter, Escape]);
    for row in [
        "| Presses | 420 | 303 | up 38% |",
        "| shortcut | 420 | 100% | 303 | up 38% |",
        "| Ctrl+W | 412 | 294 | up 40% |",
        "| Ctrl+N | 5 | 0 | new |",
        "| Ctrl+O | 0 | 6 | down 100% |",
        "| Ctrl+S | 3 | 3 | same |",
        "| Pad 1 | 412 | Ctrl+W ×412 | 294 | up 40% |",
        "| Pad 3 | 0 |  | 6 | down 100% |",
        "| Agents answered | 0 | 0 | same |",
    ] {
        assert!(text.contains(row), "{row}: {text}");
    }
    assert!(!text.contains(why), "{text}");

    // Nothing in the time before; its names not kept; a day that can't be read.
    for (written, says) in [
        (String::new(), "nothing was counted then"),
        (
            "press\tPad 1\t9\nfamily\tshortcut\t9\n".into(),
            "before VibeConsole kept the names",
        ),
        ("not a day".into(), "can't be read"),
    ] {
        std::fs::write(crate::usage::file(&usage, today() - 7), written).unwrap();
        let text = write(&[Enter, Up, Enter, Enter, Enter, Escape]);
        assert!(text.contains(why) && text.contains(says), "{says}: {text}");
        assert!(text.contains("| Presses | 420 |\n"), "{text}");
        assert!(
            !text.contains("| Before |") && !text.contains(" up "),
            "{text}"
        );
    }
    // All time has nothing before it.
    let text = write(&[Enter, Down, Down, Down, Enter, Enter, Enter, Escape]);
    assert!(
        !text.contains(why) && !text.contains("| Before |"),
        "{text}"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

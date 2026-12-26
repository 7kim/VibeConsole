use super::*;
use crate::runtime::problems;
use vibeconsole_core::session::families::FAMILIES;

/// Everything installed and answering on `desktop`, but for `problems`.
pub(super) fn session<'a>(
    desktop: &'a str,
    problems: &'a [Problem],
    agent: mappings::AgentKind,
) -> Here<'a> {
    Here {
        desktop,
        problems,
        hosts: &|_| true,
        has: &|_| true,
        bus_names: Ok("(['org.freedesktop.Notifications', 'org.freedesktop.secrets'],)".into()),
        opens: &|_| Ok(true),
        dictation: State::Works("Wispr Flow (running)".into()),
        lock: "available (heard at once)".into(),
        inputs: Ok(1),
        keyboards: Ok(1),
        t3_keys: true,
        playwright: true,
        agent: Ok(agent),
        codex_reported: Ok(true),
        devices: vec![("Xbox controller".into(), Err("none is connected".into()))],
        hooks: crate::status::TOOLS.map(|_| "installed (/h/x)".into()),
    }
}
/// A feature by the start of its name.
fn find<'a>(found: &'a [Feature], name: &str) -> &'a State {
    if let Some(exact) = found.iter().find(|f| f.name == name) {
        return &exact.state;
    }
    let mut named = found.iter().filter(|f| f.name.starts_with(name));
    let one = named.next().unwrap_or_else(|| panic!("no row {name}"));
    assert!(named.next().is_none(), "two rows {name}");
    &one.state
}

/// Every feature has a row: each action family a control is offered, system action, agent host,
/// tool with hooks, light and module of the system layer. A new one without a row fails here
/// (a new family needs its line in the rules to compile).
#[test]
fn every_feature_has_a_row() {
    let found = features(&session("GNOME", &[], mappings::AgentKind::ClaudeCode));
    let has = |name: &str| (found.iter()).any(|f| f.name == name || f.group == name);
    for (at, family) in FAMILIES.iter().enumerate() {
        // Merged into Terminal command, never offered.
        assert!(has(family) != (at == 4), "{family}");
    }
    for host in mappings::Host::ALL {
        assert!(has(host.text()), "{}", host.text());
        assert!(!host.backend().programs.is_empty(), "{}", host.text());
    }
    for tool in crate::status::TOOLS {
        assert!(has(tool.name), "{}", tool.name);
    }
    // Each variant of `enum System`, read from its source.
    let source = include_str!("../../../core/src/actions.rs");
    let variants = source.split("pub enum System {").nth(1).unwrap();
    let variants = variants.split("\n}\n").next().unwrap().lines();
    let shown = vibeconsole_core::session::features::system_actions();
    let shown = (shown.iter()).map(|(name, action)| (name, format!("{action:?}")));
    let shown = shown.collect::<Vec<_>>();
    let mut seen = 0;
    for line in variants.filter(|l| l.starts_with("    ") && !l.starts_with("     ")) {
        let name = line.trim().split(['(', ',', ' ']).next().unwrap();
        if name.starts_with(|c: char| c.is_ascii_uppercase()) {
            let row = (shown.iter()).find(|(_, a)| a.split(['(', ' ']).next() == Some(name));
            let (row, _) = row.unwrap_or_else(|| panic!("System::{name} has no row"));
            assert!(has(row), "{row}");
            seen += 1;
        }
    }
    assert!(seen >= 15, "read {seen} variants");
    // Each module of the system layer: a feature's, a device's, or one no feature is about.
    let modules = include_str!("../../../core/src/system/linux.rs");
    let plumbing = [
        "clock", "files", "owner", "process", "terminal", "usb", "wake",
    ];
    let devices = ["lights", "xbox"];
    for module in modules
        .lines()
        .filter_map(|l| l.strip_prefix("pub mod ")?.strip_suffix(';'))
    {
        assert!(
            plumbing.contains(&module)
                || devices.contains(&module)
                || vibeconsole_core::session::features::has_module(module),
            "system layer module {module} has no row"
        );
    }
}

/// The same computer with GNOME and with KDE Plasma: what is GNOME's own is unavailable on KDE
/// and says so, never a step that can't help; what every desktop shares works on both.
#[test]
fn gnome_and_kde_sessions_say_what_works_on_each() {
    let off = problems(None, |_| true, false, None);
    let gnome_on = features(&session("GNOME", &[], mappings::AgentKind::ClaudeCode));
    let gnome_off = features(&session(
        "ubuntu:GNOME",
        &off,
        mappings::AgentKind::ClaudeCode,
    ));
    let mut plasma = session("KDE", &off, mappings::AgentKind::ClaudeCode);
    plasma.lock = "asked every 0.5 s (only logind says)".into();
    let kde = features(&plasma);
    for name in [
        "Typing keys",
        "Copy and paste",
        "Notifications",
        "Start at login",
        "Keyboard shortcut",
        "Launch application",
        "Music & Sound",
        "Terminal command",
        "Mouse Actions",
        "Wi-Fi",
        "Bluetooth",
        "Suspend",
        "Empty trash",
        "System update",
        "tmux agent",
        "rex",
        "Codex app",
    ] {
        for (desktop, found) in [("GNOME", &gnome_on), ("KDE", &kde)] {
            let state = find(found, name);
            assert!(
                matches!(state, State::Works(_)),
                "{desktop}: {name}: {state:?}"
            );
        }
    }
    // The window extension's features: a step on GNOME, never on KDE.
    for name in [
        "App profiles follow",
        "Minimize, restore",
        "Your own keyboard's keys",
        "T3 Code (keys",
        "Saved password",
    ] {
        assert!(matches!(find(&gnome_on, name), State::Works(_)), "{name}");
        assert_eq!(
            find(&gnome_off, name),
            &State::Step(off[0].clone()),
            "{name}"
        );
        let State::Unavailable(why) = find(&kde, name) else {
            panic!("KDE: {name}: {:?}", find(&kde, name))
        };
        assert_eq!(
            why,
            "it needs the window extension, which is GNOME Shell's, and this desktop is KDE"
        );
    }
    // Only a part of these needs it.
    for (name, part) in [
        ("Orca (needs me", "needs me"),
        ("Browser (", "its tab keys"),
    ] {
        assert_eq!(find(&gnome_on, name), &State::Works(String::new()));
        assert_eq!(find(&gnome_off, name), &State::Step(off[0].clone()));
        let State::Works(note) = find(&kde, name) else {
            panic!("KDE: {name}: {:?}", find(&kde, name))
        };
        assert!(note.starts_with("all but") && note.contains(part), "{note}");
        assert!(note.contains("this desktop is KDE"), "{note}");
    }
    // GNOME's own settings and dialogs.
    for name in [
        "Desktop starter pack",
        "Do Not Disturb",
        "Night light",
        "Dark style",
        "Shut down",
        "Restart",
        "Log out",
        "Open a Settings panel",
    ] {
        assert!(matches!(find(&gnome_on, name), State::Works(_)), "{name}");
        assert_eq!(
            find(&kde, name),
            &State::Unavailable("it is GNOME's own, and this desktop is KDE".into()),
            "{name}"
        );
    }
    // The lock works on both; KDE's says what isn't proven.
    let lock = |found, name| match find(found, name) {
        State::Works(note) => note.clone(),
        other => panic!("{name}: {other:?}"),
    };
    assert_eq!(lock(&gnome_on, "Lock screen"), "");
    assert!(lock(&kde, "Lock screen").contains("logind"));
    assert!(lock(&kde, "Pause while").starts_with("asked every 0.5 s"));
}

/// What is missing is named, a missing prerequisite or keyboard access offers the repair 8 System
/// › Problems has, and an unknown desktop is said, not guessed.
#[test]
fn a_bare_session_names_what_is_missing_and_offers_only_real_repairs() {
    let closed = vibeconsole_core::uinput::check(Path::new("/nonexistent"));
    let found = problems(closed, |p| p != "tmux", false, Some("/opt/vibeconsole"));
    let mut bare = session("", &found, mappings::AgentKind::ClaudeCode);
    bare.has = &|name| !["tmux", "codex", "pw-dump"].contains(&name);
    bare.hosts = &|_| false;
    bare.bus_names = Err("no session bus".into());
    bare.opens = &|_| Ok(false);
    bare.lock = "unavailable: the desktop doesn't say".into();
    bare.t3_keys = false;
    bare.keyboards = Err("no readable physical keyboard found".into());
    bare.hooks[0] = "missing (no /h/x); Agents can install them".into();
    let rows = features(&bare);
    let step = |name: &str| match find(&rows, name) {
        State::Step(problem) => problem.clone(),
        other => panic!("{name}: {other:?}"),
    };
    let not = |name: &str| match find(&rows, name) {
        State::Unavailable(why) => why.clone(),
        other => panic!("{name}: {other:?}"),
    };
    assert_eq!(step("Keyboard shortcut"), found[0], "Problems' own repair");
    assert!(matches!(step("Keyboard shortcut").fix, Fix::Run { .. }));
    assert_eq!(step("Terminal command").message, "tmux missing");
    assert_eq!(step("tmux agent").message, "tmux missing");
    assert_eq!(step("Agent knob").message, "tmux missing");
    assert_eq!(step("Claude Code").stage, "status hooks");
    assert_eq!(not("Codex"), "codex isn't installed");
    assert_eq!(not("rex"), "rex isn't installed");
    assert_eq!(not("Sound combos"), "pw-dump isn't installed");
    assert_eq!(
        not("Notifications"),
        "the session bus can't be asked: no session bus"
    );
    assert_eq!(not("T3 Code (keys"), "T3 Code has no key file here");
    assert_eq!(not("Claude app"), "no app opens claude links");
    assert_eq!(not("Pause while"), "the desktop doesn't say");
    assert_eq!(not("Learning a key"), "no readable physical keyboard found");
    assert!(not("App profiles").contains("doesn't say which desktop"));
    assert_eq!(not("Xbox controller"), "none is connected");
}

/// Review: a row says what a press would do, not only that a program is there.
#[test]
fn a_feature_that_only_looks_ready_says_what_it_lacks() {
    let old = [Problem {
        stage: "window extension",
        message: "Window extension: the running copy is older".into(),
        fix: Fix::Show("Log out and log in once to load it.".into()),
    }];
    let mut here = session("GNOME", &old, mappings::AgentKind::OhMyPi);
    here.hosts = &|name| ["orca", "herdr-core"].contains(&name);
    here.has = &|name| name != "tmux";
    here.dictation = State::Unavailable("whether it's running is unknown".into());
    here.keyboards = Err("no letter keyboard".into());
    here.codex_reported = Ok(false);
    let rows = features(&here);
    let note = |name: &str| match find(&rows, name) {
        State::Works(note) => note.clone(),
        other => panic!("{name}: {other:?}"),
    };
    let step = |name: &str| match find(&rows, name) {
        State::Step(problem) => problem.message.clone(),
        other => panic!("{name}: {other:?}"),
    };
    assert!(note("App profiles").contains("older"), "it answers");
    assert!(note("herdr (focus").contains("all but next agent, new tab and sidebar"));
    assert_eq!(note("Agent knob"), "", "Orca's agents need no tmux");
    assert_eq!(note("Agents and projects"), "");
    assert_eq!(note("Button devices"), "", "they need no letter keyboard");
    assert!(matches!(
        find(&rows, "Learning a key"),
        State::Unavailable(_)
    ));
    for name in ["Dictation app", "Voice"] {
        assert!(matches!(find(&rows, name), State::Unavailable(_)), "{name}");
    }
    assert!(step("Codex").contains("hasn't reported since"));
    assert!(step("0 AI's Ask rows").contains("no checked one-shot command"));
}

/// A page 1000 columns wide, so no row is wrapped.
struct Wide;
impl Screen for Wide {
    fn width(&self) -> usize {
        1000
    }
    fn draw(&mut self, _: &str) -> Result<()> {
        Ok(())
    }
    fn key(&mut self) -> Result<Option<Key>> {
        Ok(None)
    }
}

/// v9 ticket 175: `vibeconsole what-works` prints the page's rows in the page's order, each step
/// with what to do, and the counts of its own lines; whatever a program answered, no escape code.
#[test]
fn the_command_prints_the_pages_rows_with_their_steps() {
    let closed = vibeconsole_core::uinput::check(Path::new("/nonexistent"));
    let found = problems(closed, |p| p != "tmux", false, Some("/opt/vibeconsole"));
    for desktop in ["GNOME", "KDE", ""] {
        let mut here = session(desktop, &found, mappings::AgentKind::OhMyPi);
        here.codex_reported = Ok(false);
        here.dictation = State::Step(Problem {
            stage: "Dictation app",
            message: "stopped".into(),
            fix: Fix::Flow,
        });
        here.lock = "\u{1b}[31mavailable\nhere".into();
        let found = features(&here);
        let text = plain_text("vibeconsole 1", &found);
        assert!(
            text.chars().all(|c| c == '\n' || !c.is_control()),
            "{text:?}"
        );
        let (head, list) = text.split_once("\n\n").unwrap();
        let printed = list.lines().filter(|l| !l.is_empty()).collect::<Vec<_>>();
        let (rows, _) = feature_rows(&Wide, &found);
        assert_eq!(printed.len(), rows.len());
        for (line, row) in printed.iter().zip(&rows) {
            let step = line.strip_prefix(row.as_str());
            let step = step.unwrap_or_else(|| panic!("{line}\nisn't the page's\n{row}"));
            assert_eq!(line.starts_with('!'), !step.is_empty(), "{line}");
            assert!(step.is_empty() || step.len() > " → ".len() && step.starts_with(" → "));
        }
        let count = |mark: char| printed.iter().filter(|l| l.starts_with(mark)).count();
        let (works, steps, not) = (count('✓'), count('!'), count('✗'));
        let counted = format!("✓ {works} work · ! {steps} need a step · ✗ {not} unavailable");
        assert_eq!(head, format!("vibeconsole 1\n{counted}"));
        assert!(steps > 0 && not > 0);
    }
    let gnome = session("GNOME", &found, mappings::AgentKind::ClaudeCode);
    let text = plain_text("", &features(&gnome));
    for step in [
        "or run: pkexec /opt/vibeconsole uinput-access install\n",
        "or run: gnome-extensions enable vibeconsole@vibeconsole.local\n",
        " → Install it: sudo dnf install tmux\n",
    ] {
        assert!(text.contains(step), "{step}\n{text}");
    }
}

/// v9 ticket 175: what can't be read is unknown, never a guess.
#[test]
fn a_fact_that_cant_be_read_is_unknown() {
    let off = problems(None, |_| true, false, None);
    let why = || "no folder".to_owned();
    let mut here = session("GNOME", &off, mappings::AgentKind::ClaudeCode);
    here.bus_names = Err(why());
    here.agent = default_agent(&Err(why()));
    here.codex_reported = codex_reported(None, Err("no folder".into()));
    let found = features(&here);
    for name in ["App profiles", "Codex", "0 AI's Ask rows"] {
        let State::Unavailable(said) = find(&found, name) else {
            panic!("{name}: {:?}", find(&found, name))
        };
        assert!(
            said.contains("unknown") && said.contains("no folder"),
            "{said}"
        );
    }
}

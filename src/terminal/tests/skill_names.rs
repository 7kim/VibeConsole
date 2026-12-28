//! v9 ticket 134: a VibeConsole skill names only screens the terminal has. The names come from
//! what the tabs draw and from the old names Find knows.
//!
//! Not covered: a row inside a menu (what follows a command or a tab's row, such as "Export to
//! a file"), a name without its tab, number or slash ("the Command list") unless Find knows it
//! as an old one, and whether what a skill says about a screen is true.
//!
//! v9 ticket 87: the READMEs too, but only their menu paths: "7 Xbox › Xbox driver" (the tab and
//! its first row) and the old paths in `MOVED` ("Settings › Xbox tuning"). The app's own messages
//! are checked the same way, in every source file but the tests.

use super::*;

/// Words that look like a tab, a tab's row or a command and are none, each with its reason.
const NOT_SCREENS: [(&str, &str); 7] = [
    (
        "3 MIDI ports",
        "doctor's: `multiple MPK mini 3 MIDI ports found`",
    ),
    ("6 Apps & profiles › a profile", "stands for the user's own"),
    ("3 Agents › the agent", "stands for the user's own"),
    ("/name", "stands for one of the user's own skills"),
    ("/clear", "an agent's own command"),
    ("/skills", "an agent's own command"),
    ("/tmp", "a folder"),
];
fn no_screen(text: &str) -> bool {
    NOT_SCREENS.iter().any(|(words, _)| begins(text, words))
}

struct Screens {
    /// Each tab with its number, and the rows and headings it draws.
    tabs: Vec<(&'static str, Vec<String>)>,
    commands: Vec<String>,
    /// Old names that no tab draws any more ("Settings", "App profiles").
    gone: Vec<&'static str>,
}
impl Screens {
    fn of(ui: &mut Terminal) -> Self {
        ui.tab = 6;
        ui.read_view(None); // 7 Xbox's rows are read only while it's open
        let mut tabs = TABS.map(|(tab, _)| (tab, Vec::new())).to_vec();
        for running in [true, false] {
            ui.modes.fake_wanted(running); // ❚❚ Pause, ▶ Resume
            for (tab, (_, rows)) in tabs.iter_mut().enumerate() {
                let panes = ui.tab_panes(tab, 80, usize::MAX);
                let several = panes.len() > 1; // a lone pane is the tab itself
                for (title, entries) in panes {
                    if several {
                        rows.push(row_name(&title)); // "Problems (from doctor) · 0"
                    }
                    let drawn = entries.iter().filter_map(|(lines, _)| lines.first());
                    rows.extend(drawn.map(|row| row_name(row)));
                }
                rows.retain(|row| !row.is_empty());
            }
        }
        // Drawn with the agent's name: "Ask Claude Code for a profile…".
        let asks = ASK_SKILL_ROWS.iter().map(|(ask, _)| (*ask).to_owned());
        tabs[9].1.extend(asks);
        let drawn = |name: &str| {
            (tabs.iter()).any(|(tab, rows)| {
                unnumbered(tab) == name || rows.iter().any(|row| begins(row, name))
            })
        };
        let old = MOVED.iter().flat_map(|(old, ..)| old.split(" › "));
        let (old_commands, old): (Vec<_>, Vec<_>) = old.partition(|name| name.starts_with('/'));
        let gone = old.into_iter().filter(|name| !drawn(name)).collect();
        let rows = tabs.iter().flat_map(|(_, rows)| rows);
        let commands = rows.filter(|row| row.starts_with('/')).cloned();
        Self {
            commands: commands
                .chain(old_commands.into_iter().map(Into::into))
                .collect(),
            gone,
            tabs,
        }
    }
    /// `file:line` and the words of each name in `text` that no screen has.
    fn wrong(&self, file: &str, text: &str) -> Vec<String> {
        let mut wrong = Vec::new();
        for (number, line) in (1..).zip(text.lines()) {
            let line = line.replace(['`', '*'], "");
            let names = self.wrong_words(&line);
            let names = names.into_iter().chain(self.wrong_paths(&line));
            wrong.extend(names.map(|words| format!("{file}:{number}: no such screen: {words}")));
        }
        wrong
    }
    /// A numbered tab, a slash command or an old name, wherever a word starts.
    fn wrong_words(&self, line: &str) -> Vec<String> {
        let mut wrong = Vec::new();
        for (at, first) in line.char_indices() {
            let before = line[..at].chars().next_back();
            let rest = &line[at..];
            if before.is_some_and(|c| !c.is_whitespace() && !"(\"“'".contains(c)) || no_screen(rest)
            {
                continue;
            }
            let mut next = rest.chars().skip(1);
            let numbered = first.is_ascii_digit()
                && next.next() == Some(' ')
                && next.next().is_some_and(char::is_uppercase);
            if numbered && !self.tabs.iter().any(|(tab, _)| begins(rest, tab)) {
                wrong.push(first_words(rest));
            }
            if let Some(command) = command(rest)
                && !self.commands.iter().any(|c| c == command)
            {
                wrong.push(command.to_owned());
            }
            let gone = self.gone.iter().find(|name| begins(rest, name));
            wrong.extend(gone.map(|name| (*name).to_owned()));
        }
        wrong
    }
    /// Paths, `5 Devices › /detect`: the tab, then its row; what follows is inside a menu.
    fn wrong_paths(&self, line: &str) -> Vec<String> {
        let mut wrong = Vec::new();
        let steps = line.split('›').map(str::trim).collect::<Vec<_>>();
        let mut inside = false; // the step before opened a menu
        let mut rows: &[String] = &[]; // of the tab one step before
        for step in steps.windows(2) {
            let (left, right) = (step[0], step[1]);
            let menu = inside && !left.contains(['.', ',', ';', ':', '(']);
            let own_row = menu && rows.iter().any(|row| row == left); // 3 Agents › Agents › …
            rows = &[];
            inside = true;
            if own_row {
                continue;
            }
            let tab = (self.tabs.iter()).find(|(tab, _)| ends(left, unnumbered(tab)));
            if let Some((tab, its_rows)) = tab {
                let path = format!("{tab} › {right}");
                if !no_screen(&path) && !its_rows.iter().any(|row| begins(right, row)) {
                    wrong.push(first_words(&path));
                }
                rows = its_rows;
            } else if !menu && !self.commands.iter().any(|command| ends(left, command)) {
                wrong.push(format!("{left} ›"));
            }
        }
        wrong
    }
    /// `file:line` and each menu path in `text` (a README, the app's messages) that the terminal doesn't draw, and
    /// where it moved if Find knows it. Plain words ("Settings on other tabs") are no path.
    fn wrong_menu_paths(&self, file: &str, text: &str) -> Vec<String> {
        let mut wrong = Vec::new();
        for (number, line) in (1..)
            .zip(text.lines())
            .filter(|(_, line)| line.contains('›'))
        {
            let line = line.replace(['`', '*'], "");
            for (at, _) in line.char_indices() {
                let (before, rest) = line.split_at(at);
                if before.ends_with(char::is_alphanumeric) {
                    continue;
                }
                let old = MOVED.iter().find(|(old, ..)| {
                    let path = rest.trim_start_matches(|c: char| c.is_ascii_digit() || c == ' ');
                    old.contains(" › ") && begins(path, old)
                });
                let bad = match numbered_path(rest) {
                    Some((tab, row)) => {
                        !no_screen(rest)
                            && !(self.tabs.iter()).any(|(name, rows)| {
                                *name == tab && rows.iter().any(|drawn| begins(row, drawn))
                            })
                    }
                    // After a number or a step it's part of a longer path, read from its start.
                    None => {
                        let start = before.trim_end();
                        let inside = start.ends_with(|c: char| c == '›' || c.is_ascii_digit());
                        old.is_some() && !rest.starts_with(' ') && !inside
                    }
                };
                if bad {
                    let (path, now) = match old {
                        Some((old, tab, _)) => {
                            ((*old).to_owned(), format!(" (now on {})", TABS[*tab].0))
                        }
                        None => (first_words(rest), String::new()),
                    };
                    wrong.push(format!("{file}:{number}: no such menu path: {path}{now}"));
                }
            }
        }
        wrong
    }
}
/// `7 Xbox › Xbox driver, …` as its tab and what follows the first `›`.
fn numbered_path(text: &str) -> Option<(&str, &str)> {
    let (tab, row) = text.split_once(" › ")?;
    let (number, name) = tab.split_once(' ')?;
    let is_tab = number.len() == 1
        && number.starts_with(|c: char| c.is_ascii_digit())
        && name.starts_with(char::is_uppercase)
        && !name.contains(['.', ',', ';', ':', '(', ')', '|', '›']);
    is_tab.then_some((tab, row))
}
/// A drawn row's name: without its marks, its value and what it does.
fn row_name(row: &str) -> String {
    let row = row.trim_start_matches(|c: char| !c.is_alphanumeric() && c != '/');
    let end = [" · ", "…", " (", ": "].iter().filter_map(|c| row.find(c));
    row[..end.min().unwrap_or(row.len())].trim().to_owned()
}
fn unnumbered(tab: &str) -> &str {
    tab.split_once(' ').map_or(tab, |(_, name)| name)
}
/// `text` starts with the whole words `name`, after a mark (▶) if any.
fn begins(text: &str, name: &str) -> bool {
    let text = text.trim_start_matches(['▶', '❚', ' ']);
    (text.strip_prefix(name)).is_some_and(|rest| !rest.starts_with(char::is_alphanumeric))
}
fn ends(text: &str, name: &str) -> bool {
    (text.strip_suffix(name)).is_some_and(|rest| !rest.ends_with(char::is_alphanumeric))
}
/// Enough of `text` to find it.
fn first_words(text: &str) -> String {
    text.split(' ').take(5).collect::<Vec<_>>().join(" ")
}
/// The slash command `text` starts with; a path (`/dev/uinput`) is none.
fn command(text: &str) -> Option<&str> {
    let name = text.strip_prefix('/')?;
    let end = name.find(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'));
    let end = end.unwrap_or(name.len());
    (end > 0 && !name[end..].starts_with('/')).then(|| &text[..=end])
}

#[test]
fn skills_name_only_screens_the_terminal_has() {
    let (dir, mut ui, _ran, _) = configure_session("skill-names");
    let screens = Screens::of(&mut ui);
    std::fs::remove_dir_all(dir).unwrap();
    for (text, words) in [
        ("Open 4 Gizmos.", "4 Gizmos."),
        ("Open 5 Devices › Gizmo.", "5 Devices › Gizmo."),
        ("**5 Devices › `/gizmo`**", "/gizmo"),
        ("Type `/gizmo`, then Enter.", "/gizmo"),
        ("App profiles › a profile", "App profiles ›"),
        ("5 Devices › a profile", "5 Devices › a profile"),
        ("Command list › /detect", "Command list ›"),
        ("It's in Settings, Agents.", "Settings"),
        ("the App profiles page", "App profiles"),
        ("7 Xbox › Xbox tuning", "7 Xbox › Xbox tuning"), // never drawn; its rows are
    ] {
        let found = screens.wrong("a.md", &format!("fine\n{text}"));
        let expected = format!("a.md:2: no such screen: {words}");
        assert!(found.contains(&expected), "{text}: {found:?}");
    }
    for text in [
        "5 Devices › /detect, then **2 Mappings › Presets**; `/pause` and /quit.",
        "6 Apps & profiles › a profile › Export to a file; 3 Agents › Agents › Prompts",
        "In /configure › Your families › Browser keys; 0 AI › Create a skill; Agents › Add agent",
        "7 Xbox › Xbox driver, 7 Xbox › Xbox button light rule; 8 System › About",
        "1 Live › Resume, 1 Live › ▶ Resume, 1 Live › Pause; 0 AI › Ask for a profile",
        "/dev/uinput, app:/usr/share/x, start/stop, https://github.com/x/y, `/name`, /clear, /tmp",
        "Copy 2 profiles, 10 Bank A lines and v7.9 Notes.",
    ] {
        assert_eq!(screens.wrong("a.md", text), [""; 0], "{text}");
    }
    let found = (crate::runtime::SKILLS.iter())
        .flat_map(|(file, text)| screens.wrong(&format!(".claude/skills/{file}"), text))
        .collect::<Vec<_>>();
    assert!(found.is_empty(), "\n{}", found.join("\n"));
}

#[test]
fn readmes_name_only_menu_paths_the_terminal_has() {
    let (dir, mut ui, _ran, _) = configure_session("readme-paths");
    let screens = Screens::of(&mut ui);
    std::fs::remove_dir_all(dir).unwrap();
    for (text, words) in [
        (
            "Open **Settings › Xbox tuning**.",
            "Settings › Xbox tuning (now on 7 Xbox)",
        ),
        (
            "(8 Settings › MIDI device)",
            "Settings › MIDI device (now on 5 Devices)",
        ),
        ("3 Agents › Prompts", "Agents › Prompts (now on 4 Prompts)"),
        ("7 Xbox › **No such row**", "7 Xbox › No such"),
        ("4 Gizmos › Presets", "4 Gizmos › Presets"),
        ("5 Devices › Xbox driver", "5 Devices › Xbox driver"),
    ] {
        let found = screens.wrong_menu_paths("a.md", &format!("fine\n{text}"));
        assert_eq!(found, [format!("a.md:2: no such menu path: {words}")]);
    }
    for text in [
        "**Settings on other tabs** (each on the tab named):",
        "7 Xbox › **Xbox driver**, 3 Agents › Agents › Prompts; Devices › `/prog-select (Xbox)`",
        "3 Agents › the agent › **Choose session**; listed in 8 System › Problems and `doctor`",
        "1 Live › Pause, 1 Live › Resume; version 7 Xbox pads, then File › Open",
    ] {
        assert_eq!(screens.wrong_menu_paths("a.md", text), [""; 0], "{text}");
    }
    let found = ["README.md", "README-DEVELOPER.md"].map(|file| {
        let text = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(file));
        screens.wrong_menu_paths(file, &text.unwrap())
    });
    let found = found.concat();
    assert!(found.is_empty(), "\n{}", found.join("\n"));
}

/// Rust source with its lines kept but only what can hold a message: no comment lines, no `MOVED`
/// (the old names are right there), a string wrapped with `\` on its first line.
fn messages(source: &str) -> String {
    let (mut text, mut wrapped, mut moved) = (String::new(), 0, false);
    for line in source.lines() {
        let code = line.trim_start();
        moved = (moved || code.starts_with("pub const MOVED:")) && line != "];";
        if let Some(start) = code.strip_suffix('\\') {
            text += start;
            wrapped += 1;
            continue;
        }
        if !moved && (wrapped > 0 || !code.starts_with("//")) {
            text += code;
        }
        text += &"\n".repeat(wrapped + 1);
        wrapped = 0;
    }
    text.replace("\\n", " ") // a message's own line break
}
/// Every `.rs` file below `dir`, without the tests.
fn sources(dir: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.file_stem().is_some_and(|name| name == "tests") {
            continue;
        }
        if path.is_dir() {
            sources(&path, found);
        } else if path.extension().is_some_and(|kind| kind == "rs") {
            found.push(path);
        }
    }
}

#[test]
fn messages_name_only_menu_paths_the_terminal_has() {
    let (dir, mut ui, _ran, _) = configure_session("message-paths");
    let screens = Screens::of(&mut ui);
    std::fs::remove_dir_all(dir).unwrap();
    let source = r#"
    // Settings › Presets
pub const MOVED: &[&str] = &[
    "Settings › Presets",
];
    let a = "off\n7 Xbox › Gizmo";
    let b = "record it in 8 System \
             › Gizmo";
    let c = "Settings › Presets, 8 System › \
             Hold to talk";
"#;
    assert_eq!(
        screens.wrong_menu_paths("a.rs", &messages(source)),
        [
            "a.rs:6: no such menu path: 7 Xbox › Gizmo\";",
            "a.rs:7: no such menu path: 8 System › Gizmo\";",
            "a.rs:9: no such menu path: Settings › Presets (now on 2 Mappings)",
        ]
    );
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    for dir in ["src", "core/src", "xbox/src"] {
        sources(&root.join(dir), &mut files);
    }
    assert!(files.contains(&root.join("core/src/session/pages.rs")));
    let found = (files.iter())
        .flat_map(|file| {
            let text = messages(&std::fs::read_to_string(file).unwrap());
            let name = file.strip_prefix(root).unwrap().display().to_string();
            screens.wrong_menu_paths(&name, &text)
        })
        .collect::<Vec<_>>();
    assert!(found.is_empty(), "\n{}", found.join("\n"));
}

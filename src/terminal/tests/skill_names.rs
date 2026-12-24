//! v9 ticket 134: a VibeConsole skill names only screens the terminal has. The names come from
//! what the tabs draw and from the old names Find knows.
//!
//! Not covered: a row inside a menu (what follows a command or a tab's row, such as "Export to
//! a file"), a name without its tab, number or slash ("the Command list") unless Find knows it
//! as an old one, and whether what a skill says about a screen is true.

use super::*;

/// Words that look like a tab, a tab's row or a command and are none, each with its reason.
const NOT_SCREENS: [(&str, &str); 6] = [
    (
        "3 MIDI ports",
        "doctor's: `multiple MPK mini 3 MIDI ports found`",
    ),
    ("6 Apps & profiles › a profile", "stands for the user's own"),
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
            ui.modes.wanted_run = running; // ❚❚ Pause, ▶ Resume
            for (tab, (_, rows)) in tabs.iter_mut().enumerate() {
                for (_, entries) in ui.tab_panes(tab, 80, usize::MAX) {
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

//! What works here (v9 ticket 28): every feature with whether it works on this system, needs a
//! step, or is unavailable, and why. The features are the lists VibeConsole already has (the
//! action families, the system's actions, the agent hosts, the tools with hooks); a step is the
//! repair 8 System › Problems offers.
use super::families::FAMILIES;
use super::pages::{Fix, Problem};
use crate::Result;
use crate::actions::{ChatApp, System, UPDATES};
use crate::mappings::{Ability, AgentKind, Host};
use crate::status::TOOLS;
use crate::system::{desktop, service::SERVICES};

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    /// With what to know about it, or nothing.
    Works(String),
    Step(Problem),
    Unavailable(String),
}
#[derive(Clone, Debug, PartialEq)]
pub struct Feature {
    pub group: &'static str,
    pub name: String,
    pub state: State,
}
impl Feature {
    /// Its one line, on the page and in `vibeconsole what-works` (v9 ticket 175).
    pub fn line(&self) -> String {
        let (mark, why) = match &self.state {
            State::Works(note) => ("✓", note.as_str()),
            State::Step(problem) => {
                let why = &problem.message;
                let why = why.strip_prefix(&self.name).unwrap_or(why);
                ("!", why.trim_start())
            }
            State::Unavailable(why) => ("✗", why.as_str()),
        };
        let line = match why.is_empty() {
            true => format!("{mark} {}", self.name),
            false => format!("{mark} {}: {why}", self.name),
        };
        line.replace(char::is_control, " ") // whatever a program answered
    }
}
/// How many work, need a step (with `offer` after it) and are unavailable.
pub fn counts(found: &[Feature], offer: &str) -> String {
    let count = |wanted: fn(&State) -> bool| found.iter().filter(|f| wanted(&f.state)).count();
    format!(
        "✓ {} work · ! {} need a step{offer} · ✗ {} unavailable",
        count(|s| matches!(s, State::Works(_))),
        count(|s| matches!(s, State::Step(_))),
        count(|s| matches!(s, State::Unavailable(_))),
    )
}
/// v9 ticket 175: the list as plain text, to paste: the page's lines under their groups, a step
/// with what to do.
pub fn plain_text(version: &str, found: &[Feature]) -> String {
    let mut lines = vec![version.to_owned(), counts(found, "")];
    let mut group = "";
    for feature in found {
        if feature.group != group {
            group = feature.group;
            lines.extend([String::new(), format!("── {group}")]);
        }
        let step = match &feature.state {
            State::Step(problem) => match &problem.fix {
                Fix::Show(what) => format!(" → {what}"),
                Fix::Run { args, .. } => format!(
                    " → 8 System › What works here offers it, or run: {}",
                    args.join(" ")
                ),
                Fix::Flow => " → 8 System › Start or repair Wispr Flow".into(),
            },
            _ => String::new(),
        };
        lines.push((feature.line() + &step).replace(char::is_control, " "));
    }
    lines.join("\n") + "\n"
}
type Answer<T> = std::result::Result<T, String>;
/// What was found on this system; reading it changes nothing.
pub struct Here<'a> {
    /// `XDG_CURRENT_DESKTOP`.
    pub desktop: &'a str,
    /// What 8 System › Problems lists.
    pub problems: &'a [Problem],
    /// Whether an agent host's program is installed, on PATH or in the user's own folders.
    pub hosts: &'a dyn Fn(&str) -> bool,
    /// Whether a program is on PATH, where the actions look for it.
    pub has: &'a dyn Fn(&str) -> bool,
    /// [`desktop::bus_names`].
    pub bus_names: Answer<String>,
    /// Whether an app opens the chat app's links.
    pub opens: &'a dyn Fn(ChatApp) -> Result<bool>,
    /// How the Dictation app is.
    pub dictation: State,
    /// Doctor's screen lock line, without its label.
    pub lock: String,
    /// How many devices with keys can be read.
    pub inputs: Answer<usize>,
    /// How many letter keyboards can be read, all of them.
    pub keyboards: Answer<usize>,
    /// T3 Code has written its key file.
    pub t3_keys: bool,
    /// Playwright is in its folder.
    pub playwright: bool,
    /// The default agent.
    pub agent: Answer<AgentKind>,
    /// Codex reported since its hooks were written: it runs them only once they are trusted.
    pub codex_reported: Answer<bool>,
    /// Each controller and light by name, with what its check found.
    pub devices: Vec<(String, Answer<String>)>,
    /// [`crate::status::Tool::hooks_status`] of each tool, without its label.
    pub hooks: [String; TOOLS.len()],
}
/// What a feature can't do without.
#[derive(Clone, Copy)]
enum Need {
    Keys,
    Program(&'static str),
    Extension,
    /// It changes or asks GNOME itself.
    Gnome,
    Bus(&'static str, &'static str),
    /// An agent host, by its word.
    OnHost(&'static str),
    Browser,
    Playwright,
    T3Keys,
    Dictation,
    Inputs,
    Keyboards,
    /// Any agent host.
    AnyHost,
    HerdrApp,
    Zrex,
    Lock,
}
use Need::*;

/// The desktop's own part, and the modules of the system layer it stands for.
const SYSTEM: [(&str, &[&str], &[Need]); 15] = [
    (
        "Typing keys and mouse buttons",
        &["typing", "uinput"],
        &[Keys],
    ),
    (
        "App profiles follow the app in front",
        &["desktop"],
        &[Extension],
    ),
    ("Minimize, restore and close windows", &[], &[Extension]),
    (
        "Copy and paste",
        &[],
        &[
            Program(desktop::WRITE_CLIPBOARD),
            Program(desktop::READ_CLIPBOARD),
        ],
    ),
    (
        "Notifications",
        &[],
        &[
            Program(desktop::BUS),
            Bus(desktop::NOTIFICATIONS, "no notification service answers"),
        ],
    ),
    ("Speaking agent states", &[], &[Program(desktop::SPEAK)]),
    (
        "Sound combos and the Xbox headset",
        &["sound"],
        &[Program(desktop::MIXER), Program(desktop::SOUND_GRAPH)],
    ),
    ("Start at login", &["service"], &[Program(SERVICES)]),
    ("Pause while the screen is locked", &["lock"], &[Lock]),
    (
        "Learning a key by pressing it",
        &["recording"],
        &[Keyboards],
    ),
    ("Button devices", &["button_devices"], &[Inputs, Keys]),
    (
        "Your own keyboard's keys as controls",
        &[],
        &[Extension, Keys],
    ),
    (
        "Desktop starter pack (GNOME's own shortcuts)",
        &[],
        &[Gnome, Program(desktop::SETTINGS), Keys],
    ),
    ("Dictation app", &["flow"], &[Dictation]),
    (
        "Playwright scripts",
        &[],
        &[Program("npx"), Playwright, Program("tmux")],
    ),
];
/// What each of [`FAMILIES`] needs; a new family doesn't compile without its line.
const FAMILY_NEEDS: [&[Need]; FAMILIES.len()] = [
    &[Keys],
    &[Program(desktop::LAUNCHER)],
    &[Program(desktop::MIXER), Keys],
    &[Program(desktop::WRITE_CLIPBOARD), Keys],
    &[Program("tmux")],
    &[Keys],
    &[Program(desktop::WRITE_CLIPBOARD), Keys],
    &[], // a file of the user's
    &[OnHost("orca")],
    &[T3Keys, Extension, Keys],
    &[OnHost("herdr")],
    &[Program(desktop::WRITE_CLIPBOARD), Keys],
    &[Program("tmux")],
    &[], // as the starred action
    &[], // as the actions in it
    &[Program("tmux")],
    &[Keys],
    &[], // a group of its own: each System action
    &[Browser],
    &[AnyHost],
    &[Dictation, Keys],
    &[AnyHost],
    &[
        Bus(
            desktop::PASSWORD_STORE,
            "no password store answers (GNOME Keyring or KDE Wallet)",
        ),
        Extension,
        Keys,
    ],
    &[], // one row per app
    &[OnHost("rex"), Zrex],
];
/// Families of which one part needs more than the rest.
const PARTS: [(usize, &str, &[Need]); 3] = [
    (8, "\"needs me\" and its shortcuts", &[Extension, Keys]),
    (10, "next agent, new tab and sidebar", &[HerdrApp]),
    (18, "its tab keys", &[Extension, Keys]),
];
/// Never offered (merged into Terminal command), and two that are groups of their own.
const NO_ROW: [usize; 3] = [4, 17, 23];
/// Whether a row stands for this module of the system layer.
pub fn has_module(module: &str) -> bool {
    SYSTEM
        .iter()
        .any(|(_, modules, _)| modules.contains(&module))
}

/// Whether `XDG_CURRENT_DESKTOP` names GNOME.
pub fn gnome(desktop: &str) -> bool {
    desktop.split(':').any(|d| d == "GNOME")
}
impl Here<'_> {
    fn gnome(&self) -> bool {
        gnome(self.desktop)
    }
    fn problem(&self, stage: &str) -> impl Iterator<Item = &Problem> {
        self.problems.iter().filter(move |p| p.stage == stage)
    }
    /// The window extension's problem: it is off, or runs but is an older copy.
    fn extension(&self, off: bool) -> Option<&Problem> {
        self.problem("window extension")
            .find(|p| matches!(p.fix, Fix::Run { .. }) == off)
    }
    fn only_gnome(&self, what: &str) -> String {
        match self.desktop {
            "" => format!("{what}, and this session doesn't say which desktop it runs on"),
            other => format!("{what}, and this desktop is {}", other.replace(':', ", ")),
        }
    }
    fn program(&self, program: &str) -> Option<State> {
        let missing = format!("{program} missing");
        if let Some(problem) = self.problem("prerequisite").find(|p| p.message == missing) {
            return Some(State::Step(problem.clone()));
        }
        (!(self.has)(program)).then(|| State::Unavailable(format!("{program} isn't installed")))
    }
    fn host(&self, host: Host) -> Option<State> {
        let programs = host.backend().programs;
        if programs.iter().any(|program| (self.hosts)(program)) {
            return None;
        }
        let repair = self
            .program(programs[0])
            .filter(|lack| matches!(lack, State::Step(_)));
        repair.or_else(|| {
            Some(State::Unavailable(format!(
                "{} isn't installed",
                programs[0]
            )))
        })
    }
    /// Why `need` isn't met; None when it is.
    fn lacks(&self, need: Need) -> Option<State> {
        let not = |why: String| Some(State::Unavailable(why));
        match need {
            Keys => self.problem("uinput").next().cloned().map(State::Step),
            Program(program) => self.program(program),
            Extension if !self.desktop.is_empty() && !self.gnome() => {
                not(self.only_gnome("it needs the window extension, which is GNOME Shell's"))
            }
            Extension => {
                let problem = self.extension(true)?;
                match (self.gnome(), &self.bus_names) {
                    // Off or on: nobody could be asked.
                    (true, Err(e)) => not(format!(
                        "whether the window extension is on is unknown: the session bus can't be asked: {e}"
                    )),
                    (true, Ok(_)) => Some(State::Step(problem.clone())),
                    (false, _) => not(self.only_gnome("it needs GNOME Shell's window extension")),
                }
            }
            Gnome if self.gnome() => None,
            Gnome => not(self.only_gnome("it is GNOME's own")),
            Bus(name, why) => match &self.bus_names {
                Ok(names) if names.contains(&format!("'{name}'")) => None,
                Ok(_) => not(why.into()),
                Err(e) => not(format!("the session bus can't be asked: {e}")),
            },
            OnHost(word) => {
                (Host::ALL.into_iter().find(|h| h.text() == word)).and_then(|host| self.host(host))
            }
            Browser if desktop::BROWSERS.iter().any(|b| (self.has)(b)) => None,
            Browser => not("neither Firefox nor Google Chrome is installed".into()),
            T3Keys if self.t3_keys => None,
            T3Keys => not("T3 Code has no key file here".into()),
            Playwright if self.playwright => None,
            Playwright => not(
                "install Playwright (npm init playwright) in VibeConsole's playwright folder"
                    .into(),
            ),
            Dictation => match &self.dictation {
                State::Works(_) => None,
                stopped => Some(stopped.clone()),
            },
            Inputs => self.inputs.clone().err().and_then(not),
            Keyboards => self.keyboards.clone().err().and_then(not),
            AnyHost if Host::ALL.into_iter().any(|h| self.host(h).is_none()) => None,
            AnyHost => self.program("tmux"),
            HerdrApp if (self.hosts)("herdr-app") => None,
            HerdrApp => not("herdr's desktop app isn't installed".into()),
            Zrex if (self.hosts)("zrex") => None,
            Zrex => not("zrex isn't installed".into()),
            Lock => (self.lock.strip_prefix("unavailable: ")).and_then(|why| not(why.into())),
        }
    }
    /// The first need that makes it unavailable, else the first step, else it works.
    fn state(&self, needs: &[Need], note: &str) -> State {
        let mut step = None;
        for lack in needs.iter().filter_map(|need| self.lacks(*need)) {
            match lack {
                State::Unavailable(_) => return lack,
                _ => step = step.or(Some(lack)),
            }
        }
        step.unwrap_or_else(|| {
            // An older copy of the extension answers; which of its calls it lacks isn't known.
            let old = self
                .extension(false)
                .filter(|_| needs.iter().any(|n| matches!(n, Extension)));
            State::Works(old.map_or(note, |old| &old.message).into())
        })
    }
}
/// Each [`System`] action with its name here; on and off are one feature.
pub fn system_actions() -> Vec<(String, System)> {
    let named = [
        ("Empty trash", System::EmptyTrash),
        ("Open a Settings panel", System::Settings("sound".into())),
        (
            "Connect or disconnect a Bluetooth device",
            System::BluetoothDevice {
                address: String::new(),
                connect: true,
            },
        ),
        (
            "Turn off the Xbox controller (Bluetooth)",
            System::ControllerOff,
        ),
    ];
    let fixed = System::FIXED.into_iter().filter_map(|action| {
        let label = action.label();
        let name = label.split(" (").next().unwrap_or(&label);
        let name = name.strip_suffix(" on").unwrap_or(name).to_owned();
        (!name.ends_with(" off")).then_some((name, action))
    });
    fixed
        .chain(named.map(|(name, action)| (name.into(), action)))
        .collect()
}
/// Every feature, in the page's order.
pub fn features(here: &Here) -> Vec<Feature> {
    let mut rows = Vec::new();
    let mut row = |group, name: &str, state| {
        rows.push(Feature {
            group,
            name: name.into(),
            state,
        })
    };
    for (name, _, needs) in SYSTEM {
        let note = match needs {
            [Lock] => here.lock.as_str(),
            [Dictation] => match &here.dictation {
                State::Works(note) => note,
                _ => "",
            },
            _ => "",
        };
        row("This desktop", name, here.state(needs, note));
    }
    for (name, found) in &here.devices {
        let state = match found {
            Ok(note) => State::Works(note.clone()),
            Err(why) => State::Unavailable(why.clone()),
        };
        row("Controllers and lights", name, state);
    }
    for (at, family) in FAMILIES.iter().enumerate() {
        if NO_ROW.contains(&at) {
            continue;
        }
        let note = match at {
            13 | 14 => "as the action it holds",
            _ => "",
        };
        let mut state = here.state(FAMILY_NEEDS[at], note);
        let part = PARTS.iter().find(|(family, ..)| *family == at);
        if let (State::Works(_), Some((_, part, needs))) = (&state, part) {
            state = match here.state(needs, "") {
                State::Unavailable(why) => State::Works(format!("all but {part}: {why}")),
                state => state,
            };
        }
        row("What a control can do", family, state);
    }
    for app in ChatApp::ALL {
        let state = match (here.opens)(app) {
            _ if here.program(desktop::LAUNCHER).is_some() => {
                here.state(&[Program(desktop::LAUNCHER)], "")
            }
            Ok(true) => State::Works(String::new()),
            Ok(false) => State::Unavailable(format!("no app opens {} links", app.word())),
            Err(e) => State::Unavailable(e.to_string()),
        };
        row(FAMILIES[23], app.name(), state);
    }
    for (name, action) in system_actions() {
        let (needs, note): (Vec<Need>, _) = match action.command() {
            None => (vec![Keys], "the desktop decides what its Print key does"),
            Some((program, _)) if desktop::GNOME_PROGRAMS.contains(&program) => {
                (vec![Gnome, Program(program)], "")
            }
            Some((program, _)) if action == System::Lock && !here.gnome() => (
                vec![Program(program)],
                "asked through logind; this desktop may not confirm it",
            ),
            Some((program, _)) => (vec![Program(program)], ""),
        };
        row(FAMILIES[17], &name, here.state(&needs, note));
    }
    for (command, label) in UPDATES {
        let program = command
            .trim_start_matches("sudo ")
            .split(' ')
            .next()
            .unwrap_or_default();
        row(
            FAMILIES[17],
            label.split(':').next().unwrap_or(label),
            here.state(&[Program(program), Program("tmux")], ""),
        );
    }
    for host in Host::ALL {
        let state = here.host(host).unwrap_or_else(|| {
            let cannot = (Ability::ALL.into_iter())
                .filter_map(|a| Some(format!("{} ({})", a.text(), host.cannot(a)?)))
                .collect::<Vec<_>>();
            State::Works(match cannot.is_empty() {
                true => String::new(),
                false => format!("all but: {}", cannot.join(", ")),
            })
        });
        row("Where agents live", host.text(), state);
    }
    for (tool, said) in TOOLS.iter().zip(&here.hooks) {
        let state = match said {
            _ if !(here.has)(tool.program) => {
                State::Unavailable(format!("{} isn't installed", tool.program))
            }
            said if said.starts_with("installed") => match &here.codex_reported {
                Err(e) if tool.program == "codex" => State::Unavailable(format!(
                    "installed, but whether Codex reported since is unknown: {e}"
                )),
                Ok(false) if tool.program == "codex" => State::Step(Problem {
                    stage: "status hooks",
                    message: "Codex status hooks: installed, but Codex hasn't reported since"
                        .into(),
                    fix: Fix::Show(
                        "Trust VibeConsole's hooks in Codex, then send it a prompt.".into(),
                    ),
                }),
                _ => State::Works(String::new()),
            },
            said if said.starts_with("unreadable") => State::Unavailable(said.clone()),
            said => State::Step(Problem {
                stage: "status hooks",
                message: format!("{} status hooks: {said}", tool.name),
                fix: Fix::Show(format!(
                    "Open 3 Agents, press Enter on {}, then Install.",
                    tool.name
                )),
            }),
        };
        row("Agent states from hooks", tool.name, state);
    }
    let asks = match here
        .agent
        .as_ref()
        .map(|agent| (agent, agent.one_shot_args()))
    {
        Err(e) => State::Unavailable(format!("which agent is the default is unknown: {e}")),
        Ok((agent, Some(_))) => here.state(&[Program(agent.binary()), Program("timeout")], ""),
        Ok((agent, None)) => State::Step(Problem {
            stage: "default agent",
            message: format!("{agent} has no checked one-shot command"),
            fix: Fix::Show("Pick another default agent in 3 Agents.".into()),
        }),
    };
    row("AI", "0 AI's Ask rows", asks);
    row(
        "AI",
        "Passwords and words from varlock",
        here.state(&[Program("varlock")], ""),
    );
    rows
}

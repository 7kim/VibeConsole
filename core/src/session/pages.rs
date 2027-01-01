//! What each page lists, what opens there and what is refused, for any shell: the terminal draws
//! these rows and reads keys; the app will list the same ones.

use super::agents::{
    AgentRow, Agents, account_lines, context_text, numbers_text, tokens_text, wait_text,
};
use super::families::favourite_rows;
use super::lights::Lights;
use super::run_mode::Modes;
use crate::mappings::{self, Mapping};
use crate::needs::{NO_AGENT, NOBODY_WAITS, Needs};
use crate::status::{AgentState, Spoken};
use crate::usage::OfProject;
use crate::{Control, Result, Stage, staged as stage};
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc::Receiver;
use std::time::Instant;

/// What the pages list, read after each command and with the status refresh, never while
/// drawing (v7.7 ticket 152).
pub struct Pages {
    /// The saved config.
    pub view: Option<mappings::Config>,
    pub prompt_names: Vec<String>,
    pub done_names: Vec<String>,
    /// v9 ticket 98: the skills made here (name, description), and how many are deleted.
    pub my_skills: Vec<(String, String)>,
    pub deleted_skills: usize,
    /// Delete's dry run copies config. Reuse its counts until the view changes.
    pub prompt_sequence_use_counts: OnceCell<Vec<Option<usize>>>,
    /// [`tuning_rows`].
    pub tuning_rows: Vec<String>,
    /// v7.7 ticket 157: doctor's problems with a fix, read on 8 System and every 30 s.
    pub problems: Vec<Problem>,
    /// When the problems were last read, and Insights.
    pub problems_at: Option<Instant>,
    pub insights_at: Option<Instant>,
    /// The push-to-talk shortcut looked up for clashes, when, and the scan in flight.
    pub clash_keys: Vec<String>,
    pub clash_at: Option<Instant>,
    pub clash_probe: Option<super::gather::ClashProbe>,
    /// v7.7 ticket 158: every VibeConsole skill is in `~/.claude/skills` (read on 3 Agents).
    pub skills_installed: bool,
    /// Install status of each agent on 3 Agents.
    pub agents_found: Vec<Option<String>>,
    /// v7.8 ticket 47: per agent, the method and command Install agents would use, or why
    /// none can; and the installer tools found on PATH (looked up, never run).
    pub install_plans: Vec<std::result::Result<(mappings::Installer, &'static str), String>>,
    pub installer_tools: Vec<&'static str>,
    /// v7.8 ticket 50: 3 Agents' Claude Code and Codex rows: CLI, hooks, last report.
    pub reporting: [String; crate::status::TOOLS.len()],
    /// v7.9 ticket 126: the Orca folder check for this visit to 3 Agents.
    pub orca_check: Option<OrcaFolderCheck>,
    /// v9 ticket 200: the question to Orca under way, one at a time, and whether its answer is
    /// still wanted (the same visit, the same folders).
    pub orca_asked: Option<(Receiver<super::gather::OrcaFolders>, bool)>,
    /// v9 ticket 201: what is wrong with each agent, by its name (`why::in_rows`), while 3 Agents
    /// is open.
    pub causes: BTreeMap<String, &'static str>,
    /// v7.7 ticket 179: Start at login as the login service said when 8 System was drawn;
    /// None when it couldn't be read.
    pub login_on: Option<bool>,
    /// v7.7 ticket 163: what Undo would undo (`14:02 · Bank A Pad 5 → Orca IDE`), read on
    /// 2 Mappings.
    pub undo_row: String,
    /// [`insights`]; empty until read.
    pub insights: Vec<Pane>,
    /// v9 ticket 18: Insights' range (a place in `usage::RANGES`), and each family's name with
    /// a row for everything that fired in it.
    pub insights_range: usize,
    pub fired: Vec<(String, Vec<String>)>,
    /// v9 ticket 159: the project Insights shows (this view only, never saved), and each one it
    /// offers with its row.
    pub insights_project: OfProject,
    pub insights_projects: Vec<(OfProject, String)>,
    /// v7.7 ticket 151: the Live Agents pane shows cards (config `agents-view gallery`).
    pub agent_cards: bool,
    /// v7.7 ticket 160: the controller map shows Bank B / Layer 2 (the view only).
    pub map_bank_b: bool,
    /// v7.9 ticket 11: the layer the map shows (1–8).
    pub map_layer: u8,
    /// v7.7 ticket 161: `z` Focus: only the agents that need you.
    pub focus: bool,
    /// v9 ticket 188: 3 Agents shows "What needs me?", this list, read at this time.
    pub needs: Option<(Needs, Instant)>,
}
/// The run as it is now, for the pages that show it.
pub struct Run<'a> {
    pub running: bool,
    pub start_flow: bool,
    /// How many VibeConsole skills Install /skills copies.
    pub skills: usize,
    pub agents: &'a Agents,
    pub lights: &'a Lights,
    pub now: Instant,
    pub live: Live,
}
impl Run<'_> {
    fn agent_rows(&self) -> Vec<AgentRow> {
        self.agents.rows_at(self.now, self.lights)
    }
}
/// What only 1 Live shows.
#[derive(Default)]
pub struct Live {
    /// The status pads' lines, each with whether it was pressed in the last second.
    pub pads: Vec<(String, bool)>,
    /// Each toggle: its control, what it does, whether it is on.
    pub toggles: Vec<(String, String, bool)>,
    /// [`ControllerMap::rows`].
    pub map: Vec<Row>,
    /// The layer in use, in words.
    pub layer: String,
    /// Whether this run can't tell its own window is in front.
    pub focus_unknown: bool,
}

impl Default for Pages {
    fn default() -> Self {
        Self {
            view: None,
            prompt_names: Vec::new(),
            done_names: Vec::new(),
            my_skills: Vec::new(),
            deleted_skills: 0,
            prompt_sequence_use_counts: OnceCell::new(),
            tuning_rows: Vec::new(),
            problems: Vec::new(),
            problems_at: None,
            insights_at: None,
            clash_keys: Vec::new(),
            clash_at: None,
            clash_probe: None,
            skills_installed: false,
            agents_found: Vec::new(),
            install_plans: Vec::new(),
            installer_tools: Vec::new(),
            reporting: Default::default(),
            orca_check: None,
            orca_asked: None,
            causes: BTreeMap::new(),
            login_on: None,
            undo_row: String::new(),
            insights: Vec::new(),
            insights_range: 2, // 30 days
            fired: Vec::new(),
            insights_project: None,
            insights_projects: Vec::new(),
            agent_cards: false,
            map_bank_b: false,
            map_layer: 1,
            focus: false,
            needs: None,
        }
    }
}
/// v7.7 ticket 157: a problem `doctor` reports, with its fix.
#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    /// What it is about (`uinput`, `prerequisite`, `window extension`).
    pub stage: &'static str,
    pub message: String,
    pub fix: Fix,
}
#[derive(Clone, Debug, PartialEq)]
pub enum Fix {
    /// A fixed program with fixed arguments (never a shell line), run after `ask` is
    /// answered yes.
    Run { args: Vec<String>, ask: String },
    /// What to run yourself.
    Show(String),
    /// v7.7 ticket 242: VibeConsole's own Start or repair Wispr Flow (a transition: held keys
    /// released, output paused while it runs), after asking.
    Flow,
}
/// What Enter does on a tab row (v7.7 tickets 150, 151).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Open {
    /// A session command id, or `SETTING + n`.
    Command(usize),
    /// Go to the agent at this place in `agent_rows`.
    Agent(usize),
    /// Switch the Agents pane between Table and Gallery.
    AgentsView,
    /// Pick theme `n` of `mappings::THEMES` (v7.7 ticket 154).
    Theme(usize),
    /// Fix doctor problem `n` (v7.7 ticket 157).
    Problem(usize),
    /// Install the VibeConsole skills (v7.7 ticket 158).
    InstallSkills,
    /// The controller map's Bank A | B and Layer 1 | 2 switches (v7.7 ticket 160).
    MapBank,
    MapLayer,
    /// Show "What moved in 7.7" again (v7.7 ticket 155).
    WhatMoved,
    Insights(Insight),
}
/// What a row of 9 Insights opens.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Insight {
    /// v9 ticket 18: the next range.
    Range,
    /// v9 ticket 159: the choice of project.
    Project,
    /// Everything that fired in family `n`.
    Family(usize),
}
/// What a row is, so a shell never reads it from the text.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// Something the page lists.
    Plain,
    /// The name of the rows under it.
    Heading,
    /// The heading of what throws something away.
    Danger,
    /// A remark among the rows: an empty list, a notice, something already done.
    Note,
    /// More about the row above it.
    Detail,
    /// Can't be used as the rows like it can.
    Unavailable,
    /// The control pressed in the last second.
    Pressed,
    /// Room between two groups; says nothing.
    Gap,
}
/// Which columns a row's cells are in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Table {
    /// Name, project, folder, what the folder is when not its own, state, context, tokens,
    /// last hour (a chart: a space is a time nothing was seen).
    Agents,
    /// Name, project, state, then why it waits and what will close it, when known.
    Focus,
    /// Name, its share in percent, how often.
    Families,
    /// The theme; the marked one is in use.
    Themes,
    /// The controller map: four pads or eight knobs.
    Akai,
    /// The controller map: a group's name, then its buttons.
    Xbox,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    pub mark: Option<char>,
    pub text: String,
}
impl<T: Into<String>> From<T> for Cell {
    fn from(text: T) -> Self {
        Self {
            mark: None,
            text: text.into(),
        }
    }
}
/// What an agent's card says.
#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    pub name: String,
    /// Its state and how long it has waited.
    pub state: String,
    pub hour: String,
    /// Its project and folder.
    pub place: String,
    pub context: String,
    /// The model, cost and the numbers' age.
    pub numbers: String,
    /// Who said its state, and why.
    pub said: Option<String>,
    pub closes: bool,
}
/// One row of a page: what it says, and what Enter does; None: nothing to open there. It says
/// it in `lines`, in `cells` or on a `card`, never drawn: the shell adds indents, marks, heading
/// lines and widths.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub kind: Kind,
    /// None at all: the row keeps its place and shows nothing.
    pub lines: Vec<String>,
    pub cells: Option<(Table, Vec<Cell>)>,
    pub card: Option<Card>,
    pub open: Option<Open>,
    /// Each line is cut when there is no room for it, never wrapped.
    pub cut: bool,
}
impl Row {
    fn new(kind: Kind, line: impl Into<String>, open: Option<Open>) -> Self {
        Self {
            kind,
            lines: vec![line.into()],
            cells: None,
            card: None,
            open,
            cut: false,
        }
    }
    fn columns(kind: Kind, table: Table, cells: Vec<Cell>, open: Option<Open>) -> Self {
        Self {
            lines: Vec::new(),
            cells: Some((table, cells)),
            ..Self::new(kind, "", open)
        }
    }
}
/// A page's section: its title and rows.
pub type Pane = (String, Vec<Row>);

/// A tab row that opens a Settings row (v7.7 ticket 150): `SETTING + n` runs the shell's setting
/// `n`, so the session's dispatch stays one match on a number.
pub const SETTING: usize = 100;
/// v9 ticket 12: what a press would do, with nothing sent.
pub const PRACTICE: usize = 26;
pub const ADD_BUTTON_DEVICE: usize = SETTING + 19;
pub const REMOVE_BUTTON_DEVICE: usize = SETTING + 20;
pub const PASSWORDS: usize = SETTING + 21; // v9 ticket 01
pub const DICTATION_HEALTH: usize = SETTING + 22; // v9 ticket 05
pub const PROMPT_CATEGORIES: usize = SETTING + 23; // v9 ticket 26
pub const PROJECTS: usize = SETTING + 24; // v9 ticket 17
pub const TMUX_POPUP: usize = SETTING + 25; // v9 ticket 24
pub const WHAT_WORKS: usize = SETTING + 26; // v9 ticket 28
pub const NEEDS_ME: usize = SETTING + 28; // v9 ticket 188: a view of 3 Agents, no command
pub const DICTATION_CHECK: usize = SETTING + 27; // v9 ticket 06
pub const CLOSES: &str = "closes when finished";
/// The pop-up switch for tmux and Rex agents, in words.
pub fn popup_text(config: &mappings::Config) -> &'static str {
    match config.tmux_popup {
        true => "on",
        false => "off (they stay in the background)",
    }
}
/// v7.7 ticket 152: tab rows that open one row of an old list, `BASE + n` each; see
/// the shell's tab row. A list shows at most `ROWS - 3` items as rows.
pub const ROWS: usize = 1000;
pub const AGENT: usize = ROWS;
pub const PROMPT: usize = 2 * ROWS;
pub const SEQUENCE: usize = 3 * ROWS;
pub const PROFILE: usize = 4 * ROWS;
pub const TUNING: usize = 5 * ROWS;
/// v7.7 ticket 148: the AI tab's "about my setup" row.
pub const ASK_ABOUT: usize = 6 * ROWS;
/// v7.7 ticket 146: AI Recommendations and the sharing switch.
pub const ASK_RECOMMENDATIONS: usize = 7 * ROWS;
pub const SHARE_SWITCH: usize = 8 * ROWS;
/// v7.7 ticket 168: the AI tab's mappings and agents rows.
pub const ASK_MAPPINGS: usize = 9 * ROWS;
pub const ASK_SETUP_AGENTS: usize = 10 * ROWS;
pub const ASK_MAP_AGENTS: usize = 11 * ROWS;
/// v7.7 ticket 169: prompt, sequence, preset, setup and family.
pub const ASK_PROMPT: usize = 12 * ROWS;
pub const ASK_SEQUENCE: usize = 13 * ROWS;
pub const ASK_PRESET: usize = 14 * ROWS;
pub const ASK_SETUP: usize = 15 * ROWS;
pub const ASK_FAMILY: usize = 16 * ROWS;
/// v7.7 ticket 170: how to improve VibeConsole.
pub const ASK_IMPROVE: usize = 17 * ROWS;
/// v7.7 ticket 175: 3 Agents › Default agent.
pub const DEFAULT_AGENT_SWITCH: usize = 18 * ROWS;
/// v7.7 ticket 176: 3 Agents › Install agents, one row per `mappings::AgentKind`.
pub const INSTALL_AGENT: usize = 19 * ROWS;
/// v9 ticket 97: 0 AI › Create a skill.
pub const CREATE_SKILL: usize = 20 * ROWS;
/// v9 ticket 105: 0 AI › Add, rename or remove an agent.
pub const AGENT_CHANGE: usize = 24 * ROWS;
/// v9 ticket 18: 9 Insights › What do you know about me?
pub const ASK_REPORT: usize = 23 * ROWS;
/// v9 ticket 98: 0 AI › Your skills, one row each, and the deleted ones.
pub const MY_SKILL: usize = 21 * ROWS;
pub const DELETED_SKILLS: usize = 22 * ROWS;
/// Done has no list limit. Reserve the upper half of command IDs for its rows.
pub const DONE_PROMPT: usize = usize::MAX / 2 + 1;
/// A tab's rows: a heading has no target; a row has (command id, what it does).
pub type TabRows = &'static [(&'static str, Option<(usize, &'static str)>)];
/// The ten tabs in the user's order (v7.7 spec, The frame). Every old command and every old
/// Settings row has a row here; their screens are unchanged until ticket 152 fills the tabs.
/// Settings' "Start Wispr Flow" row is the same switch as command 16.
pub const TABS: [(&str, TabRows); 10] = [
    // v7.7 ticket 151: Live's buttons; its other panes are built from the session.
    (
        "1 Live",
        &[
            (
                "▶ Resume",
                Some((
                    1,
                    "Enable the verified program's mappings; retain applicable safety confirmations.",
                )),
            ),
            (
                "Release all",
                Some((5, "Clear holds/toggles while retaining running mode.")),
            ),
            (
                "Quit",
                Some((
                    11,
                    "Release keys, attempt owned-feedback restoration, and restore the terminal.",
                )),
            ),
            (
                "Quit until next login",
                Some((
                    21,
                    "Quit; the login service stays stopped until you log in again.",
                )),
            ),
        ],
    ),
    (
        "2 Mappings",
        &[
            ("Assign", None),
            (
                "/configure",
                Some((
                    0,
                    "Learn controls; edit, save, or explicitly remove assignments.",
                )),
            ),
            (
                "/list",
                Some((2, "Inspect saved mappings and toggle states.")),
            ),
            ("Keep", None),
            (
                "Favourites",
                Some((SETTING + 10, "View or unstar favourite actions.")),
            ),
            (
                "Presets",
                Some((SETTING + 11, "Save the whole setup by name, load it later.")),
            ),
            ("Start over (asks first, keeps a backup)", None),
            (
                "Reset settings",
                Some((
                    15,
                    "Back up and clear every program's mappings and idle feedback.",
                )),
            ),
        ],
    ),
    (
        "3 Agents",
        &[
            (
                "What needs me?",
                Some((
                    NEEDS_ME,
                    "Who waits on you, the oldest first, then what finished, is paused, unknown or works.",
                )),
            ),
            ("Agents · tmux attach -t vibe", None),
            (
                "Agents",
                Some((
                    17,
                    "Add, edit, or remove tmux agents; status lights; saved prompts.",
                )),
            ),
            ("Lights", None),
            (
                "Status light sources",
                Some((SETTING + 4, "Agents outside VibeConsole's tmux.")),
            ),
            (
                "Status light patterns",
                Some((SETTING + 5, "What each agent state shows.")),
            ),
            ("Reporting", None),
            (
                "Default agent directory",
                Some((
                    SETTING,
                    "Where new agents start (absolute path or ${NAME}).",
                )),
            ),
            (
                "tmux and Rex agents pop up",
                Some((
                    TMUX_POPUP,
                    "Whether a tmux or Rex agent you start opens a terminal.",
                )),
            ),
            // v7.9 ticket 36
            (
                "My tmux agents are shown in",
                Some((
                    SETTING + 17,
                    "The app showing tmux session vibe: answering, A is a tap while it's focused.",
                )),
            ),
        ],
    ),
    (
        "4 Prompts",
        &[(
            "Saved prompts and sequences: 3 Agents › Agents › Prompts",
            None,
        )],
    ),
    (
        "5 Devices",
        &[
            ("Akai MPK mini 3", None),
            (
                "/prog-select",
                Some((10, "Select and verify an actual hardware program.")),
            ),
            (
                "/program-name",
                Some((14, "Review, rename, and verify a stored program name.")),
            ),
            (
                "/feedback-idle",
                Some((9, "Configure the selected program's idle musical settings.")),
            ),
            (
                "/feedback-check",
                Some((
                    8,
                    "Run the bounded original-program feedback/restoration trial.",
                )),
            ),
            ("Inspect", None),
            (
                "/detect",
                Some((
                    7,
                    "Show paged Note activity, identities, and events without mapped effects.",
                )),
            ),
            (
                "/get",
                Some((
                    6,
                    "Inspect an observed Note control in the selected context.",
                )),
            ),
            (
                "/practice",
                Some((
                    PRACTICE,
                    "List what each press would do; no key is sent and nothing starts.",
                )),
            ),
            ("Choose", None),
            (
                "MIDI device",
                Some((
                    SETTING + 7,
                    "The MIDI device to use (takes effect next launch).",
                )),
            ),
            // v7.9 ticket 32
            (
                "Hard-press level",
                Some((
                    SETTING + 15,
                    "How hard a hit must be for a pad's hard press (a live meter suggests one).",
                )),
            ),
            (
                "Add a button device",
                Some((
                    ADD_BUTTON_DEVICE,
                    "Choose a physical numpad, pedal, macro pad or presenter by pressing one of its keys.",
                )),
            ),
            (
                "Remove a button device",
                Some((
                    REMOVE_BUTTON_DEVICE,
                    "Give an added button device back to the desktop.",
                )),
            ),
        ],
    ),
    // v7.8 ticket 74: its rows are the profiles themselves (`Pages::rows`).
    ("6 Apps & profiles", &[]),
    (
        "7 Xbox",
        &[(
            "Xbox tuning",
            Some((
                SETTING + 8,
                "Sticks, triggers, mouse, rumble, button light, headset and driver.",
            )),
        )],
    ),
    (
        "8 System",
        &[
            (
                "What works here",
                Some((
                    WHAT_WORKS,
                    "Every feature on this system: works, needs a step (Enter offers it) or unavailable, and why.",
                )),
            ),
            ("Login service", None),
            (
                "Start at login",
                Some((SETTING + 6, "The login service and what Quit does.")),
            ),
            ("Wispr Flow", None),
            (
                "Start Wispr Flow with VibeConsole",
                Some((
                    16,
                    "Toggle automatic Flow startup for interactive sessions and the login service. Used only while Wispr Flow is the Dictation app.",
                )),
            ),
            (
                "Start or repair Wispr Flow",
                Some((
                    12,
                    "Only while Wispr Flow is the Dictation app. Starts Flow if it is not running, or quits and reopens it once if it is, then checks it opened VibeConsole's keyboard. Output pauses meanwhile and resumes on success.",
                )),
            ),
            ("Hold to talk", None),
            (
                "Dictation app",
                Some((
                    SETTING + 18,
                    "Choose Wispr Flow, Handy, OpenWhispr or Vocalinux for Hold to talk.",
                )),
            ),
            (
                "Push-to-talk shortcut",
                Some((
                    SETTING + 16,
                    "The Dictation app's push-to-talk shortcut; each app keeps its own. Hold to talk holds it while its control is held.",
                )),
            ),
            (
                "Dictation health",
                Some((
                    DICTATION_HEALTH,
                    "Whether dictation is ready, what is wrong and what to do, and how the last Flow repair ended. Opening it changes nothing.",
                )),
            ),
            (
                "Check that speech becomes text",
                Some((
                    DICTATION_CHECK,
                    "Say three words into an empty box here. It passes only when they arrive as text. Nothing you say is kept by VibeConsole.",
                )),
            ),
            ("Sound", None),
            (
                "Sound combos",
                Some((
                    SETTING + 12,
                    "A speaker, a microphone and a card's mode, saved by name.",
                )),
            ),
            ("Passwords", None),
            (
                "Saved passwords",
                Some((
                    PASSWORDS,
                    "Typed by a control into allowed windows, after your PIN; the config holds only names.",
                )),
            ),
            ("Variables", None),
            (
                "Startup variables",
                Some((SETTING + 2, "Exported into tmux sessions and commands.")),
            ),
            (
                "User variables",
                Some((SETTING + 3, "${NAME} in commands and directories.")),
            ),
        ],
    ),
    ("9 Insights", &[("Nothing here yet", None)]),
    (
        "0 AI",
        &[("Ask Claude for a profile: 6 Apps & profiles", None)],
    ),
];
/// v7.7 ticket 155: where every old command and Settings row went: (old name, tab, the id
/// its row there opens, or `None` for the tab's first row). Find indexes these names, and
/// "What moved in 7.7" lists them.
pub const MOVED: &[(&str, usize, Option<usize>)] = &[
    ("/pause", 0, Some(1)),
    ("/release-all", 0, Some(5)),
    ("/quit", 0, Some(11)),
    ("Status <pad>: <state> lines", 0, None),
    ("Settings › Presets", 1, Some(SETTING + 11)),
    ("Agents (the list)", 2, None),
    ("Settings › Default agent directory", 2, Some(SETTING)),
    ("Settings › Status light sources", 2, Some(SETTING + 4)),
    ("Settings › Status light patterns", 2, Some(SETTING + 5)),
    ("Agents › Prompts", 3, None),
    ("Settings › MIDI device", 4, Some(SETTING + 7)),
    ("Settings › App profiles", 5, None),
    ("Settings › Xbox tuning", 6, None),
    ("Settings › Login service", 7, Some(SETTING + 6)),
    (
        "Start the service when this session closes",
        7,
        Some(SETTING + 6),
    ),
    ("Settings › Start Wispr Flow with VibeConsole", 7, Some(16)),
    ("Settings › Startup variables", 7, Some(SETTING + 2)),
    ("Settings › User variables", 7, Some(SETTING + 3)),
];
/// Tabs that start a group: `1 Live │ 2–4 │ 5–7 │ 8–0`.
pub const TAB_GROUPS: [usize; 3] = [1, 4, 7];

/// The active tab's rows; Run reads Pause while running.
pub fn tab_rows(tab: usize, running: bool) -> Vec<(&'static str, Option<(usize, &'static str)>)> {
    TABS[tab]
        .1
        .iter()
        .map(|&(name, target)| match target {
            Some((1, _)) if running => (
                "❚❚ Pause",
                Some((1, "Release synthetic keys and pause output.")),
            ),
            _ => (name, target),
        })
        .collect()
}

/// v9 ticket 188: "What needs me?", in the words of `vibeconsole needs-me`.
fn needs_rows(needs: &Needs) -> Vec<Pane> {
    let note = |text: &str| Row::new(Kind::Note, text, None);
    let mut rows = Vec::new();
    if needs.nobody_waits() {
        rows.push(note(NOBODY_WAITS));
    }
    let mut number = 0;
    for (title, agents) in &needs.groups {
        rows.push(Row::new(Kind::Heading, *title, None));
        for (_, line) in agents {
            rows.push(Row::new(
                Kind::Plain,
                line.as_str(),
                Some(Open::Agent(number)),
            ));
            number += 1;
        }
    }
    if needs.groups.is_empty() {
        rows.push(note(NO_AGENT));
    }
    rows.extend(needs.unsaid.iter().map(|line| note(line)));
    vec![(
        "What needs me? · Enter: what to do with it · Esc: 3 Agents".into(),
        rows,
    )]
}

/// The next row after `from` that opens something, `step` 1 down or `len - 1` up, wrapping.
pub fn next_row(opens: &[bool], from: usize, step: usize) -> Option<usize> {
    (1..=opens.len())
        .map(|k| (from + step * k) % opens.len())
        .find(|&index| opens[index])
}

/// v7.7 ticket 167: what the AI tab can ask the default agent for. One path: gather the
/// input, build the request, ask, check the reply in full like an import, review it in plain
/// words with what was sent, Save or Cancel. Kinds arrive with their tickets (168–170).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AskKind {
    Profile,
    Mappings,
    SetupAgents,
    MapAgents,
    /// v9 ticket 105: add, rename or remove an agent.
    AgentChange,
    Prompt,
    Sequence,
    Preset,
    Setup,
    Family,
    Improve,
    About,
    Recommendations,
    CreateSkill,
    /// v9 ticket 18: What do you know about me?
    Report,
}
pub const ASK_SKILL_ROWS: [(&str, AskKind); 15] = [
    ("Ask for a profile", AskKind::Profile),
    ("Ask for mappings", AskKind::Mappings),
    ("Ask to set up agents", AskKind::SetupAgents),
    ("Ask to map agents", AskKind::MapAgents),
    ("Add, rename or remove an agent", AskKind::AgentChange),
    ("Ask for a prompt", AskKind::Prompt),
    ("Ask for a prompt sequence", AskKind::Sequence),
    ("Ask for a preset", AskKind::Preset),
    ("Ask for a whole setup", AskKind::Setup),
    ("Ask for an action family", AskKind::Family),
    ("Create a skill", AskKind::CreateSkill),
    ("Ask about my setup", AskKind::About),
    ("Ask how to improve VibeConsole", AskKind::Improve),
    ("AI Recommendations", AskKind::Recommendations),
    ("What do you know about me?", AskKind::Report),
];
/// v7.7 ticket 183: each kind's own skill (ticket 184).
pub fn skill_name(kind: AskKind) -> &'static str {
    match kind {
        AskKind::Profile => "vibeconsole-ask-profile",
        AskKind::Mappings => "vibeconsole-ask-mappings",
        AskKind::SetupAgents => "vibeconsole-ask-setup-agents",
        AskKind::MapAgents => "vibeconsole-ask-map-agents",
        AskKind::AgentChange => "vibeconsole-add-agent",
        AskKind::Prompt => "vibeconsole-ask-prompt",
        AskKind::Sequence => "vibeconsole-ask-sequence",
        AskKind::Preset => "vibeconsole-ask-preset",
        AskKind::Setup => "vibeconsole-ask-setup",
        AskKind::Family => "vibeconsole-ask-family",
        AskKind::Improve => "vibeconsole-ask-improve",
        AskKind::About => "vibeconsole-ask-about",
        AskKind::Recommendations => "vibeconsole-ask-recommendations",
        AskKind::CreateSkill => "vibeconsole-create-skill",
        AskKind::Report => "vibeconsole-ask-report",
    }
}
/// v7.8 ticket 23: a layer button's name (a `gamepad::BUTTONS` index).
pub fn layer_label(layer: u8) -> &'static str {
    crate::gamepad::BUTTONS
        .get(usize::from(layer))
        .map_or("LB", |(_, name)| *name)
}
/// The installer choice as the screen names it.
pub fn installer_label(choice: mappings::Installer) -> String {
    match choice {
        mappings::Installer::Auto => "Auto (curl, then bunx, then npm)".into(),
        mappings::Installer::Bunx => "bunx (Bun's global install)".into(),
        other => other.word().into(),
    }
}
/// Xbox controller-map pins, ordered by physical control group.
pub const XBOX_PIN_GROUPS: [(&str, &[(u8, &str)]); 6] = [
    ("Sticks", &[(11, "L3"), (12, "R3")]),
    ("Face", &[(0, "A"), (1, "B"), (2, "X"), (3, "Y")]),
    ("Triggers", &[(6, "LT"), (7, "RT")]),
    ("Bumpers", &[(4, "LB"), (5, "RB")]),
    (
        "System",
        &[
            (10, "Xbox"),
            (crate::gamepad::SHARE, "Share"),
            (8, "View"),
            (9, "Menu"),
        ],
    ),
    ("D-pad", &[(13, "↑"), (14, "↓"), (15, "←"), (16, "→")]),
];
/// Build Delete's exact list of affected controls and steps along with its proposed config.
pub fn preview_prompt_sequence_delete(
    config: &mappings::Config,
    program: Option<&(crate::mappings::Context, crate::feedback::Payload)>,
    name: &str,
) -> Result<(mappings::Config, Vec<String>)> {
    use crate::actions::{Action, Step};
    let names = |action: &Action| matches!(action, Action::SavedSequence(n) if n == name);
    let mut users = mappings::uses_of(config, program, &names);
    let mut next = config.clone();
    mappings::clear_uses(&mut next, &names).map_err(stage(Stage::Validation))?;
    let sends = |step: &Step| matches!(step, Step::NextPrompt(n) if n == name);
    users.extend(
        mappings::drop_steps(&mut next, &sends, |m| m.uses_name(program))
            .map_err(stage(Stage::Validation))?,
    );
    next.sequences.retain(|(n, _)| n != name);
    Ok((next, users))
}

pub const SHORTCUT_CLASH: &str = "Shortcut clash";
/// v7.8 ticket 06: the Xbox header's start: the program's name (`Program N` when unnamed,
/// never both) and the link from [`link_text`].
pub fn xbox_header(name: &str, program: u8, link: &str) -> String {
    let number = format!("Program {program}");
    let label = if name.is_empty() { &number } else { name };
    format!("Xbox · {label}{link}")
}

pub fn hit_kind(velocity: u8, level: u8) -> &'static str {
    if velocity >= level { "hard" } else { "soft" }
}

pub fn named_program(title: &str) -> &str {
    title.split_once(" — ").map_or(title, |(_, name)| name)
}
/// " · USB dongle · xone · battery 62%", " · Bluetooth", or "" when nothing is known.
/// v7.9 tickets 126, 194, 195: one check per visit, repeated when the distinct resolved folders
/// from the Orca agents change.
pub struct OrcaFolderCheck {
    pub folders: BTreeSet<String>,
    pub refused: BTreeSet<String>,
    pub unchecked: Option<String>,
    /// v9 ticket 200: Orca hasn't answered yet.
    pub asking: bool,
}

impl OrcaFolderCheck {
    pub fn mark(&self, host: mappings::Host, folder: Option<&str>) -> &'static str {
        if host.backend().workspaces && folder.is_some_and(|folder| self.refused.contains(folder)) {
            " · ⚠ folder isn't an Orca workspace"
        } else {
            ""
        }
    }

    pub fn notice(&self) -> Option<String> {
        self.unchecked
            .as_ref()
            .map(|why| format!("Orca folders weren't checked: {why}"))
    }
}

/// v7.9 ticket 10: Xbox tuning's mouse row: each Xbox program's own mouse stick.
pub fn mouse_row(config: &mappings::Config) -> String {
    let [first, rest @ ..] = &config.xbox_mouse;
    if rest.iter().all(|m| m == first) {
        return format!("Mouse: {} (every Xbox program)", mouse_text(*first));
    }
    let each = (1..=mappings::XBOX_PROGRAMS)
        .zip(config.xbox_mouse)
        .map(|(p, m)| format!("{} {}", mappings::xbox_program_name(config, p), m.text()))
        .collect::<Vec<_>>();
    format!("Mouse stick per Xbox program: {}", each.join(" · "))
}
pub fn mouse_text(mouse: mappings::MouseStick) -> &'static str {
    match mouse {
        mappings::MouseStick::Off => "Off",
        mappings::MouseStick::Left => "left stick moves the pointer",
        mappings::MouseStick::Right => "right stick moves the pointer",
    }
}
/// A stick's mode for Settings -> Xbox tuning (v7 ticket 75).
pub fn stick_text(mode: &mappings::StickMode) -> String {
    match mode {
        mappings::StickMode::Linear => "Linear (up, down, left, right)".into(),
        mappings::StickMode::Angle(ranges) => format!(
            "Angle: {}",
            ranges
                .iter()
                .map(|(a, b)| format!("{a}°–{b}°"))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}
/// v7.9 ticket 11: the layer buttons as "LB (layer 2), RB (layer 3)"; ticket 112: "none".
pub fn layer_names(layers: &[u8]) -> String {
    if layers.is_empty() {
        return "none".into();
    }
    (2..)
        .zip(layers)
        .map(|(n, b)| format!("{} (layer {n})", layer_label(*b)))
        .collect::<Vec<_>>()
        .join(", ")
}
pub fn is_xbox_button(m: &Mapping) -> bool {
    m.context.xbox_program().is_some() && crate::gamepad::is_guide_press(m.control)
}
pub fn xbox_button_assignments(config: &mappings::Config) -> usize {
    (config.mappings.iter())
        .chain(config.profiles.iter().flat_map(|p| &p.mappings))
        .filter(|m| is_xbox_button(m))
        .count()
}
/// Xbox tuning's rows with their values (v7.7 ticket 152: also the rows of 7 Xbox); the
/// driver and the light rule are read from the system, never a saved copy.
pub fn tuning_rows(
    config: &mappings::Config,
    link: (Option<crate::gamepad::Link>, Option<String>),
    mixed: &[String],
    light_rule: bool,
) -> Vec<String> {
    let tuning = &config.tuning;
    vec![
        format!("Stick dead zone: {}%", tuning.dead_zone),
        format!("Triggers fire at: {}% of travel", tuning.trigger),
        format!(
            "Rumble when an agent finishes or needs you: {}",
            if tuning.rumble { "On" } else { "Off" }
        ),
        mouse_row(config),
        format!("Mouse speed: {}", tuning.mouse_speed),
        format!("Left stick: {}", stick_text(&tuning.sticks[0])),
        format!("Right stick: {}", stick_text(&tuning.sticks[1])),
        format!(
            "Use the controller headset as speaker and mic: {}",
            if tuning.headset { "On" } else { "Off" }
        ),
        // v7 ticket 129: what the system uses, not a saved copy.
        match link {
            // v9 ticket 210: controllers on different drivers, each named.
            _ if !mixed.is_empty() => format!("Xbox driver: {}", mixed.join(", ")),
            (Some(crate::gamepad::Link::Bluetooth), driver) => format!(
                "Xbox driver: {} (Bluetooth)",
                driver.as_deref().unwrap_or("unknown")
            ),
            (Some(crate::gamepad::Link::UsbDongle), driver) => format!(
                "Xbox driver: {} (USB dongle; the dongle needs xone)",
                driver.as_deref().unwrap_or("unknown")
            ),
            (Some(link), Some(driver)) if driver == crate::gamepad::OWN_DRIVER => {
                format!("Xbox driver: {driver} ({link})")
            }
            (link, Some(driver)) => format!(
                "Xbox driver: {driver} ({}; xpad is the default)",
                link.unwrap_or(crate::gamepad::Link::Usb)
            ),
            (_, None) => "Xbox driver: no controller connected".into(),
        },
        "Test speaker (plays a test sound in the controller headset; xone only)".into(),
        "Test mic (records 5 s, then plays it back; xone only)".into(),
        format!(
            "Xbox button light rule: {}",
            if light_rule {
                "installed (Remove…)"
            } else {
                "not installed (Install…)"
            }
        ),
        // v7.8 ticket 23
        format!(
            "Layer buttons (hold for a layer): {}",
            layer_names(&tuning.layers)
        ),
        // v7.8 ticket 24
        format!("Rumble strength: {}", tuning.rumble_strength.word()),
        format!(
            "Rumble length: {} ms (long patterns {} ms)",
            tuning.rumble_ms,
            u32::from(tuning.rumble_ms) * 3
        ),
        "Test rumble (one rumble with these settings)".into(),
        format!(
            "Hard point: {}",
            tuning.hard_point.map_or_else(
                || "unavailable at a 100% fire point".into(),
                |value| format!("{value}%")
            )
        ),
        // v7.9 ticket 19
        match xbox_button_assignments(config) {
            0 => {
                "Restore Xbox button defaults: built in (D-pad cycles profiles, hold locks)".into()
            }
            n => format!("Restore Xbox button defaults: {n} assignment(s) replace them"),
        },
        // v7.9 ticket 27
        format!(
            "Hold time: {} ms (a button or pad's hold fires after it)",
            tuning.hold_ms
        ),
        format!(
            "Double-tap time: {} ms (a second press within it is the double-tap)",
            tuning.double_ms
        ),
        format!(
            "Combo time: {} ms (how close together two buttons must be pressed)",
            tuning.combo_ms
        ),
        // v9 ticket 68
        format!(
            "Rumbles use the trigger motors (needs VibeConsole's own Xbox driver): {}",
            if tuning.rumble_triggers { "On" } else { "Off" }
        ),
    ]
}
/// v7.7 ticket 164: 9 Insights' panes, from `days`' counts up to `today`; and [`Pages::fired`].
/// `range`: how many days the counts are of (v9 ticket 18), `named` at that place in `RANGES`.
/// `of`: the project whose counts they are (v9 ticket 159); last, every one there is to choose.
pub fn insights(
    days: &[(i64, crate::usage::Day)],
    today: i64,
    range: i64,
    named: usize,
    of: &OfProject,
) -> Insights {
    use crate::usage::{band, civil, streaks, weekday};
    // Nothing is known by project from before v9 ticket 159, so no week of one starts there.
    let counted = |day: &crate::usage::Day| match of {
        None => !day.0.is_empty(),
        Some(_) => !day.1.is_empty(),
    };
    let first = days.iter().position(|(_, day)| counted(day));
    let mut whole = crate::usage::Day::default();
    for (_, day) in days.iter().filter(|(day, _)| *day > today - range) {
        whole.merge(day);
    }
    let all = whole.only(of);
    let days = (days.iter().map(|(at, day)| (*at, day.only(of)))).collect::<Vec<_>>();
    let presses = (days.iter().map(|(_, d)| d.total("press"))).collect::<Vec<_>>();
    let range_name = crate::usage::RANGES[named].0;
    let of_words = project_words(of);
    let named = format!("{range_name}{of_words}");
    let name = |day: i64| {
        const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
        const MONTHS: [&str; 12] = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ];
        let (_, m, d) = civil(day);
        format!(
            "{} {d} {}",
            DAYS[weekday(day) as usize],
            MONTHS[m as usize - 1]
        )
    };
    let top = |day: &crate::usage::Day, kind: &str| {
        day.of(kind)
            .max_by_key(|(_, n)| *n)
            .map(|(k, n)| (k.to_owned(), n))
    };
    let mut panes = Vec::<(String, Vec<String>)>::new();
    // Weekly recap: last Monday–Sunday, once a whole week has been counted.
    let monday = today - weekday(today) - 7;
    if first.is_some_and(|at| days[at].0 <= monday) {
        let mut week = crate::usage::Day::default();
        let mut daily = Vec::new();
        for (day, counts) in days
            .iter()
            .filter(|(d, _)| (monday..monday + 7).contains(d))
        {
            let _ = day;
            week.merge(counts);
            daily.push(counts.total("press"));
        }
        let pad = top(&week, "press").map_or("none".into(), |(k, _)| k);
        panes.push((
            format!("Weekly recap{of_words}"),
            vec![format!(
                "Last week · {} – {} · {} presses · top control {pad} · {} prompts · longest streak {} days · {} agents answered",
                name(monday),
                name(monday + 6),
                week.total("press"),
                week.total("prompt"),
                streaks(&daily).1,
                week.total("answered")
            )],
        ));
    }
    // Tiles.
    let today_presses = presses.last().copied().unwrap_or(0);
    let total = all.total("press");
    let xbox = all
        .of("press")
        .filter(|(k, _)| k.starts_with("Xbox"))
        .map(|(_, n)| n)
        .sum::<u64>();
    let percent = |n: u64| (n * 100).checked_div(total).unwrap_or(0);
    let mut waits = all
        .of("answered")
        .flat_map(|(k, n)| std::iter::repeat_n(k.parse::<u64>().unwrap_or(0), n as usize))
        .collect::<Vec<_>>();
    waits.sort();
    let median = waits
        .get(waits.len() / 2)
        .map_or("—".into(), |s| format!("{s} s"));
    let prompt = top(&all, "prompt").map_or("none yet".into(), |(k, n)| format!("{k} ×{n}"));
    panes.push((
        format!(
            "What you use · {named} · counts only, kept on this computer; never the text you send"
        ),
        vec![
            format!(
                "Presses {total} · today {today_presses} · Akai {}% · Xbox {}%",
                percent(total - xbox),
                percent(xbox)
            ),
            format!("Keys typed for you {}", all.total("keys")),
            format!(
                "Prompts sent to agents {} · top {prompt}",
                all.total("prompt")
            ),
            format!(
                "Agents answered {} · median wait {median}",
                all.total("answered")
            ),
        ],
    ));
    // v9 ticket 17: presses by the project that was current.
    let projects = whole.most("project");
    if !projects.is_empty() {
        let rows = projects.iter().map(|(name, n)| {
            let sent = whole.of("project-prompt").find(|(p, _)| p == name);
            format!("{name} · {n} · prompts {}", sent.map_or(0, |(_, n)| n))
        });
        let title = match of {
            None => "Presses by project".into(),
            Some(_) => format!("Presses by project · {range_name} · always every project"),
        };
        panes.push((title, rows.collect()));
    }
    // Activity: 40 weeks × 7 days.
    const SHADES: [char; 5] = ['·', '░', '▒', '▓', '█'];
    let start = today - weekday(today) - 39 * 7;
    let mut grid = Vec::new();
    for (row, label) in ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"]
        .iter()
        .enumerate()
    {
        let cells = (0..40)
            .map(|week| {
                let day = start + week * 7 + row as i64;
                match days.iter().position(|(d, _)| *d == day) {
                    Some(at) if day <= today => SHADES[band(presses[at])],
                    _ => ' ',
                }
            })
            .collect::<String>();
        grid.push(format!("{label} {cells}"));
    }
    let (current, longest) = streaks(&presses);
    grid.push(format!("Today · {} · {today_presses} presses", name(today)));
    grid.push("· 0  ░ 1–49  ▒ 50–149  ▓ 150–299  █ 300+ a day".into());
    grid.push(format!("Current streak {current} days · longest {longest}"));
    let title = format!("Activity · presses per day, last 40 weeks{of_words}");
    panes.push((title, grid));
    // v9 ticket 18: what each control fired.
    let controls = (all.most("press").iter().take(8))
        .map(|(control, n)| {
            let fired = all.fired_by(control);
            let what = (fired.iter().take(3))
                .map(|(word, n)| format!("{word} ×{n}"))
                .collect::<Vec<_>>();
            let more = if fired.len() > 3 { ", …" } else { "" };
            match what.is_empty() {
                true => format!("{control} · {n}"),
                false => format!("{control} · {n} · {}{more}", what.join(", ")),
            }
        })
        .collect::<Vec<_>>();
    panes.push((
        format!("Most-used controls · {named}"),
        match controls.is_empty() {
            true => vec!["No presses yet".into()],
            false => controls,
        },
    ));
    let mut panes = (panes.into_iter())
        .map(|(title, rows)| {
            let rows = rows.into_iter().map(|row| Row::new(Kind::Plain, row, None));
            (title, rows.collect())
        })
        .collect::<Vec<Pane>>();
    // First, so a short terminal shows what can be opened.
    let one = |line: String, open| Row::new(Kind::Plain, line, Some(open));
    let report = "What do you know about me? · a report of your use, in a folder you choose";
    let choices = project_choices(&whole, of);
    let mut first = vec![
        one(
            format!("Range: {range_name} · Enter: the next one"),
            Open::Insights(Insight::Range),
        ),
        one(
            format!("Project: {} · Enter: choose", project_name(of)),
            Open::Insights(Insight::Project),
        ),
        one(report.into(), Open::Command(ASK_REPORT)),
    ];
    let split = whole
        .1
        .keys()
        .map(|p| whole.only(&Some(p.clone())).total("press"));
    let older = whole.total("press") - split.sum::<u64>();
    if of.is_some() && older > 0 {
        let line = format!(
            "Presses only in All projects: {older} · counted before VibeConsole kept counts by project"
        );
        first.push(Row::new(Kind::Note, line, None));
    }
    let mut families = Vec::new();
    let mut fired = Vec::new();
    let total = all.total("family").max(1);
    for (at, (family, n, rows)) in all.families().into_iter().enumerate() {
        let share = n * 100 / total;
        families.push(Row::columns(
            Kind::Plain,
            Table::Families,
            vec![
                family.into(),
                share.to_string().into(),
                n.to_string().into(),
            ],
            Some(Open::Insights(Insight::Family(at))),
        ));
        let rows = rows.iter().map(|(word, n)| format!("{word} · {n}"));
        fired.push((family.to_owned(), rows.collect()));
    }
    let title = "Actions by family · Enter: each one with its count";
    if families.is_empty() {
        families.push(Row::new(Kind::Plain, "Nothing fired yet", None));
    }
    panes.splice(0..0, [("Insights".into(), first), (title.into(), families)]);
    (panes, fired, choices)
}
/// [`insights`]: its panes, [`Pages::fired`] and [`Pages::insights_projects`].
pub type Insights = (
    Vec<Pane>,
    Vec<(String, Vec<String>)>,
    Vec<(OfProject, String)>,
);
fn project_name(of: &OfProject) -> &str {
    match of {
        None => "All projects",
        Some(None) => "No project",
        Some(Some(name)) => name,
    }
}
/// A title's part for the project it shows; nothing for all of them.
pub fn project_words(of: &OfProject) -> String {
    match of {
        None => String::new(),
        of => format!(" · {}", project_name(of)),
    }
}
/// v9 ticket 159: All projects, each with counts in `whole` (and `now`, the chosen one), the most
/// pressed first, and No project.
fn project_choices(whole: &crate::usage::Day, now: &OfProject) -> Vec<(OfProject, String)> {
    // The total by name goes back to v9 ticket 17, before the rest was kept by project.
    let mut named = whole.most("project");
    let others = whole.1.keys().chain(now).flatten().map(String::as_str);
    for name in others {
        if !named.iter().any(|(n, _)| *n == name) {
            named.push((name, 0));
        }
    }
    let none = whole.only(&Some(None)).total("press");
    let row = |of: OfProject, n: u64| {
        let row = format!("{} · presses {n}", project_name(&of));
        (of, row)
    };
    let mut rows = vec![row(None, whole.total("press"))];
    rows.extend(
        named
            .iter()
            .map(|(name, n)| row(Some(Some((*name).into())), *n)),
    );
    rows.push(row(Some(None), none));
    rows
}
/// 3 Agents' Reporting rows: each tool's CLI (as `found` on PATH), its hooks (`hooks_file`) and
/// its last report in `dir`.
pub fn reporting_rows(
    dir: Option<std::path::PathBuf>,
    found: &[Option<String>],
    hooks_file: impl Fn(crate::status::Tool) -> Result<std::path::PathBuf>,
) -> [String; crate::status::TOOLS.len()] {
    let now = std::time::SystemTime::now();
    crate::status::TOOLS.map(|tool| {
        let cli = mappings::AgentKind::ALL
            .iter()
            .position(|agent| agent.binary() == tool.program)
            .and_then(|i| found.get(i));
        let cli = match cli {
            Some(Some(_)) => "CLI found",
            _ => "CLI not found",
        };
        let hooks = match hooks_file(tool) {
            Ok(path) => tool.hooks_summary(&path),
            Err(_) => "hooks unreadable".into(),
        };
        let report = match dir
            .as_ref()
            .and_then(|d| crate::status::last_report(d, tool.program))
        {
            Some((at, state)) => format!(
                "last report{} ago: {}",
                wait_text(Some(now.duration_since(at).unwrap_or_default()), false),
                state.label()
            ),
            None => "no report received yet".into(),
        };
        format!(
            "{} · {cli} · {hooks} · {report} · Enter: install, repair or remove hooks",
            tool.name
        )
    })
}
/// The ask a row of 0 AI opens (its command id's block of [`ROWS`]).
pub fn ask_kind(block: usize) -> Option<AskKind> {
    Some(match block {
        ASK_ABOUT => AskKind::About,
        ASK_RECOMMENDATIONS => AskKind::Recommendations,
        ASK_MAPPINGS => AskKind::Mappings,
        ASK_SETUP_AGENTS => AskKind::SetupAgents,
        ASK_MAP_AGENTS => AskKind::MapAgents,
        AGENT_CHANGE => AskKind::AgentChange,
        ASK_PROMPT => AskKind::Prompt,
        ASK_SEQUENCE => AskKind::Sequence,
        ASK_PRESET => AskKind::Preset,
        ASK_SETUP => AskKind::Setup,
        ASK_FAMILY => AskKind::Family,
        ASK_IMPROVE => AskKind::Improve,
        ASK_REPORT => AskKind::Report,
        CREATE_SKILL => AskKind::CreateSkill,
        _ => return None,
    })
}
/// Why Resume is refused: no program of the Akai's is verified, and nothing else can fire
/// (`others`: an added button device or a picked key).
pub fn resume_refused(modes: &Modes, others: bool) -> Option<&'static str> {
    (!modes.context_verified() && !others).then_some(
        "Select /prog-select before running.\nChoose the matching hardware program, then select Run. No mapped actions are enabled yet.",
    )
}
/// The controller used last, for the status line.
pub enum Used {
    /// Its name and link from [`xbox_header`].
    Xbox(String),
    /// `hard`: the hard-press level, and the last hit's strength once there is one.
    Akai {
        program: String,
        verified: bool,
        hard: String,
    },
}
/// The one status line every page shows: the controller used last with its program and layer,
/// the app profile, then the run (`state`: its mode, what is saved and the keys held).
pub fn status_line(used: &Used, profile: &str, state: &str) -> String {
    match used {
        Used::Xbox(program) => format!("{program} · {state} | {profile}"),
        Used::Akai {
            program,
            verified,
            hard,
        } => {
            let verified = match verified {
                true => "hardware/RAM verified",
                false => "select hardware to verify",
            };
            format!("{program} ({verified}){hard} | {profile} | {state}")
        }
    }
}
impl Pages {
    /// The saved prompt `target` opens, which M may move to the next category.
    pub fn movable_prompt(&self, target: Option<Open>) -> Option<&String> {
        let Some(Open::Command(id @ PROMPT..SEQUENCE)) = target else {
            return None;
        };
        (self.prompt_names.iter().take(ROWS - 3)).nth(id - PROMPT)
    }
    /// The saved profile `command` opens, which F may star.
    pub fn profile_at(&self, command: usize) -> Option<&mappings::Profile> {
        let index = command.checked_sub(PROFILE)?;
        self.view.as_ref()?.profiles.get(index)
    }
    /// v7.7 ticket 155: Find's matches for `query`: every row that opens something on every
    /// tab, as `Tab › row`, and every old name, as `old → tab`; a match has every word of the
    /// query (case ignored). Each is (label, tab, entry index in that tab). `name`: a row as the
    /// shell shows it, on one line.
    pub fn find(
        &self,
        query: &str,
        run: &Run,
        name: impl Fn(&Row) -> String,
    ) -> Vec<(String, usize, usize)> {
        let words = query.to_lowercase();
        let words = words.split_whitespace().collect::<Vec<_>>();
        let mut found = Vec::new();
        for (tab, (label, _)) in TABS.iter().enumerate() {
            let page = label.split_once(' ').map_or(*label, |p| p.1);
            let entries = (self.rows(tab, run).into_iter())
                .flat_map(|(_, entries)| entries)
                .collect::<Vec<_>>();
            for (index, row) in entries.iter().enumerate() {
                if row.open.is_none() {
                    continue;
                }
                found.push((format!("{page} › {}", name(row)), tab, index));
            }
            for (old, _, id) in MOVED.iter().filter(|(_, t, _)| *t == tab) {
                let index = entries
                    .iter()
                    .position(|row| id.is_some() && row.open == id.map(Open::Command))
                    .or_else(|| entries.iter().position(|row| row.open.is_some()))
                    .unwrap_or(0);
                found.push((format!("{old} → {label}"), tab, index));
            }
        }
        found.retain(|(label, _, _)| {
            let label = label.to_lowercase();
            words.iter().all(|word| label.contains(word))
        });
        found
    }
    /// Page `tab`'s panes.
    pub fn rows(&self, tab: usize, run: &Run) -> Vec<Pane> {
        if self.focus {
            return self.focus_rows(run);
        }
        if tab == 0 {
            return self.live_rows(run);
        }
        if tab == 2
            && let Some((needs, _)) = &self.needs
        {
            return needs_rows(needs);
        }
        let default = mappings::Config::default();
        let config = self.view.as_ref().unwrap_or(&default);
        let one = |line: String, open: Option<usize>| {
            Row::new(Kind::Plain, line, open.map(Open::Command))
        };
        let head = |text: &str| Row::new(Kind::Heading, text, None);
        let note = |text: &str| Row::new(Kind::Note, text, None);
        let plain = |text: &str| Row::new(Kind::Plain, text, None);
        let on = |b: bool| if b { "On" } else { "Off" };
        let cap = |n: usize| n.min(ROWS - 3);
        if tab == 8 && !self.insights.is_empty() {
            return self.insights.clone();
        }
        match tab {
            1 => vec![(
                "Mappings · Learn controls and keep what you assigned.".into(),
                vec![
                    head("Assign"),
                    one("/configure".into(), Some(0)),
                    one("/list".into(), Some(2)),
                    head("Keep"),
                    one(
                        format!("Favourites ({})", favourite_rows(config).len()),
                        Some(SETTING + 10),
                    ),
                    one("Presets".into(), Some(SETTING + 11)),
                    head("History · your last 10 saves"),
                    one(format!("Undo last change · {}", self.undo_row), Some(23)),
                    one(
                        "History… · put back one of the last 10 saves".into(),
                        Some(24),
                    ),
                    // v7.9 ticket 205: the way out of "changed outside this session".
                    one(
                        "Reload from disk · take in a change made outside this session".into(),
                        Some(25),
                    ),
                    Row::new(Kind::Gap, "", None),
                    Row::new(
                        Kind::Danger,
                        "Start over (asks first, keeps a backup)",
                        None,
                    ),
                    one("⚠ Reset settings".into(), Some(15)),
                ],
            )],
            2 => {
                let n = cap(config.agents.len());
                // In the heading, so no row moves when the answer comes.
                let mut rows = vec![head(match &self.orca_check {
                    Some(check) if check.asking => "Agents · checking Orca folders…",
                    _ => "Agents · tmux attach -t vibe",
                })];
                for (index, agent) in config.agents.iter().take(n).enumerate() {
                    let host = agent.runs();
                    let state = (run.agents.states.iter())
                        .find(|(name, _, _)| *name == agent.name)
                        .map_or(AgentState::StatusUnknown, |(_, _, state)| *state);
                    let directory = config.agent_directory(agent).ok().flatten();
                    let mark = self
                        .orca_check
                        .as_ref()
                        .map_or("", |check| check.mark(agent.host, directory.as_deref()));
                    // The warnings come last, so a narrow window cuts them first.
                    let cause = self.causes.get(&agent.name);
                    let cause = cause.map_or(String::new(), |cause| format!(" · ⚠ {cause}"));
                    let folder = match run.agents.bots.get(&agent.name) {
                        Some((bot, _)) => bot.clone().unwrap_or_else(|| "—".into()),
                        None => AgentRow {
                            folder: directory,
                            state,
                            host: None,
                            ..AgentRow::unknown(agent)
                        }
                        .place(),
                    };
                    let closes = match run.agents.closing.contains_key(&agent.name) {
                        true => format!(" · {CLOSES}"),
                        false => String::new(),
                    };
                    rows.push(one(
                        format!(
                            "{} · {host} · {folder} · {}{closes}{mark}{cause}",
                            agent.name,
                            run.agents.state_text(&agent.name, state)
                        ),
                        Some(AGENT + index),
                    ));
                }
                // v9 ticket 200: always there, without a line until it says something: the rows
                // under it keep their numbers, so the cursor stays on its own.
                let notice = self.orca_check.as_ref().and_then(OrcaFolderCheck::notice);
                rows.push(Row {
                    lines: notice.into_iter().collect(),
                    ..note("")
                });
                rows.push(one(
                    if n == 0 {
                        "No agents yet · Enter: Add agent".into()
                    } else {
                        "Add agent".into()
                    },
                    Some(AGENT + n),
                ));
                rows.push(one(
                    format!(
                        "Projects ({}) · a folder, its agents, prompts, programs and colour",
                        config.projects.len()
                    ),
                    Some(PROJECTS),
                ));
                rows.push(one(
                    "What needs me? · who waits on you, then the rest".into(),
                    Some(NEEDS_ME),
                ));
                rows.extend([
                    head("Lights"),
                    one(
                        format!("Status lights · {}", on(config.status_lights)),
                        Some(AGENT + n + crate::status::TOOLS.len() + 1),
                    ),
                    one(
                        format!(
                            "Status light sources · {} folders · every other session {}",
                            config.light_folders().len(),
                            on(config.light_other_on)
                        ),
                        Some(SETTING + 4),
                    ),
                    one(
                        format!(
                            "Status light patterns · slow {} · fast {} BPM",
                            config.light_patterns.slow, config.light_patterns.fast
                        ),
                        Some(SETTING + 5),
                    ),
                    head("Reporting"),
                ]);
                // v7.8 ticket 74: one row per agent tool, opening its hook setup.
                for (i, row) in self.reporting.iter().enumerate() {
                    rows.push(one(row.clone(), Some(AGENT + n + 1 + i)));
                }
                rows.extend([
                    Row::new(
                        Kind::Plain,
                        format!(
                            "Install /skills · {} VibeConsole skills → ~/.claude/skills and ~/.agents/skills · {}",
                            run.skills,
                            if self.skills_installed {
                                "installed"
                            } else {
                                "not installed"
                            }
                        ),
                        Some(Open::InstallSkills),
                    ),
                    one(
                        format!(
                            "Default agent directory · {}",
                            config
                                .agent_dir
                                .as_deref()
                                .unwrap_or("not set (tmux default)")
                        ),
                        Some(SETTING),
                    ),
                    one(
                        format!("tmux and Rex agents pop up · {}", popup_text(config)),
                        Some(TMUX_POPUP),
                    ),
                    // v7.9 ticket 36
                    one(
                        format!(
                            "My tmux agents are shown in · {}",
                            config
                                .tmux_app
                                .as_deref()
                                .unwrap_or("not set (answering, A needs a 1 s hold)")
                        ),
                        Some(SETTING + 17),
                    ),
                    one(
                        format!(
                            "Default AI agent · {} · answers 0 AI's asks · Enter: next installed agent",
                            config.look.agent_label()
                        ),
                        Some(DEFAULT_AGENT_SWITCH),
                    ),
                    head("Install agents · found on PATH or not"),
                    // v7.8 ticket 47: the method Install agents uses, and the tools here.
                    one(
                        format!(
                            "Agent installer · {} · found: {} · Enter: choose or provision",
                            installer_label(config.look.agent_installer),
                            if self.installer_tools.is_empty() {
                                "none".into()
                            } else {
                                self.installer_tools.join(", ")
                            }
                        ),
                        Some(SETTING + 13),
                    ),
                    // v7.9 ticket 44
                    one(
                        format!(
                            "Spoken feedback · {} · Enter: choose what is said",
                            if config.look.spoken.is_empty() {
                                "off".to_owned()
                            } else {
                                format!("{} of {} on", config.look.spoken.len(), Spoken::ALL.len())
                            }
                        ),
                        Some(SETTING + 14),
                    ),
                ]);
                // v7.7 ticket 176: each agent found on PATH, or how it would be installed
                // (v7.8 ticket 47: the method and command, or why it can't be).
                for (i, name) in mappings::AgentKind::ALL.iter().enumerate() {
                    rows.push(if let Some(Some(status)) = self.agents_found.get(i) {
                        note(&format!("✓ {name} · {status}"))
                    } else {
                        let plan = self.install_plans.get(i);
                        let kind = match plan {
                            Some(Err(_)) => Kind::Unavailable,
                            _ => Kind::Plain,
                        };
                        let plan = match plan {
                            Some(Ok((method, command))) => format!("{} · {command}", method.word()),
                            Some(Err(why)) => format!("can't install: {why}"),
                            None => "not checked yet".into(),
                        };
                        let open = Open::Command(INSTALL_AGENT + i);
                        Row::new(kind, format!("+ {name} · {plan}"), Some(open))
                    });
                }
                rows.push(plain("Others… · added as plugins later (v7.9 note)"));
                vec![(
                    "Agents · who runs where, what the lights show, how agents report".into(),
                    rows,
                )]
            }
            3 => {
                let users = |test: &dyn Fn(&crate::actions::Action) -> bool| {
                    let names = (config.mappings.iter())
                        .chain(config.profiles.iter().flat_map(|p| p.mappings.iter()))
                        .filter(|m| test(&m.action))
                        .map(|m| m.name(None))
                        .collect::<Vec<_>>();
                    match names.as_slice() {
                        [] => "not used".to_owned(),
                        [one] => one.clone(),
                        [first, rest @ ..] => format!("{first} and {} more", rest.len()),
                    }
                };
                // v9 ticket 26: Saved prompts (no category), one pane per category in its
                // order, then Single use.
                let n = cap(self.prompt_names.len());
                let mut prompt_panes = std::iter::once("Saved prompts")
                    .chain(config.prompt_categories.iter().map(|(c, _)| c.as_str()))
                    .map(str::to_owned)
                    // v9 ticket 17: then a pane per project, for prompts in no category.
                    .chain((config.projects.iter()).map(|p| format!("Project {}", p.name)))
                    .chain(["Single use".into()])
                    .map(|title| (title, Vec::new()))
                    .collect::<Vec<Pane>>();
                let single = prompt_panes.len() - 1;
                for (index, name) in self.prompt_names.iter().take(n).enumerate() {
                    let used = users(&|a| a.prompt_files().contains(&name.as_str()));
                    let pane = match config.single_use.contains(name) {
                        true => single,
                        false => (config.prompt_categories.iter())
                            .position(|(_, prompts)| prompts.contains(name))
                            .or_else(|| {
                                let project = config.prompt_projects.get(name)?;
                                let at = config.projects.iter().position(|p| p.name == *project)?;
                                Some(config.prompt_categories.len() + at)
                            })
                            .map_or(0, |i| i + 1),
                    };
                    // Its own pane says its project; the others' rows do.
                    let project = (config.prompt_projects.get(name))
                        .filter(|_| pane <= config.prompt_categories.len() || pane == single)
                        .map_or(String::new(), |project| format!(" · project {project}"));
                    prompt_panes[pane].1.push(one(
                        format!("{name} · {used}{project}"),
                        Some(PROMPT + index),
                    ));
                }
                let mut at = 0..;
                prompt_panes.retain(|(_, rows)| {
                    // An empty project's pane says nothing.
                    at.next().is_none_or(|i| {
                        !rows.is_empty() || i <= config.prompt_categories.len() || i == single
                    })
                });
                let single = prompt_panes.len() - 1;
                for (i, (title, rows)) in prompt_panes.iter_mut().enumerate() {
                    *title = format!("{title} ({})", rows.len());
                    if !rows.is_empty() {
                        continue;
                    }
                    rows.push(match i {
                        0 if n == 0 => {
                            one("No prompts yet · Enter: New prompt".into(), Some(PROMPT))
                        }
                        0 => note("Every prompt is in a category or a project"),
                        i if i == single => note("None · a prompt's menu › Single use"),
                        _ => note("Empty · a prompt's menu › Category puts one here"),
                    });
                }
                let m = cap(config.sequences.len());
                let counts = self.prompt_sequence_use_counts.get_or_init(|| {
                    config
                        .sequences
                        .iter()
                        .take(m)
                        .map(|(name, _)| {
                            preview_prompt_sequence_delete(config, None, name)
                                .ok()
                                .map(|(_, uses)| uses.len())
                        })
                        .collect()
                });
                let mut sequences = config
                    .sequences
                    .iter()
                    .zip(counts)
                    .enumerate()
                    .map(|(index, ((name, steps), count))| {
                        let used = match count {
                            Some(0) => "not used".to_owned(),
                            Some(n) => format!("used by {n}"),
                            None => "use count unavailable".to_owned(),
                        };
                        let line = format!("{name} · {} steps · {used}", steps.len());
                        one(line, Some(SEQUENCE + index))
                    })
                    .collect::<Vec<_>>();
                if m == 0 {
                    sequences.push(one(
                        "No sequences yet · Enter: New sequence".into(),
                        Some(SEQUENCE),
                    ));
                }
                let count = self.done_names.len();
                let mut done = self
                    .done_names
                    .iter()
                    .enumerate()
                    .map(|(i, name)| one(name.clone(), Some(DONE_PROMPT + i)))
                    .collect::<Vec<_>>();
                if done.is_empty() {
                    done.push(note("No completed single-use prompts yet"));
                }
                prompt_panes.extend([
                    (format!("Saved prompt sequences ({m})"), sequences),
                    (format!("Done ({count})"), done),
                    (
                        "Commands".into(),
                        vec![
                            one(
                                "New prompt · write it here (Ctrl+E: your editor)".into(),
                                Some(PROMPT + n),
                            ),
                            one(
                                "New sequence · pick prompts in order".into(),
                                Some(SEQUENCE + m),
                            ),
                            one(
                                "Categories · make, rename, reorder or delete panes".into(),
                                Some(PROMPT_CATEGORIES),
                            ),
                        ],
                    ),
                ]);
                prompt_panes
            }
            4 => vec![(
                "Devices · each connected device and its own checks".into(),
                vec![
                    one("Hard-press level".into(), Some(SETTING + 15)),
                    head("Akai MPK mini 3"),
                    one("/prog-select".into(), Some(10)),
                    one("/program-name".into(), Some(14)),
                    one("/feedback-idle".into(), Some(9)),
                    one("/feedback-check".into(), Some(8)),
                    head("Xbox Wireless Controller"),
                    one("/prog-select (Xbox)".into(), Some(19)),
                    one("/program-name (Xbox)".into(), Some(20)),
                    head("Inspect"),
                    one("/detect".into(), Some(7)),
                    one("/get".into(), Some(6)),
                    one("/practice".into(), Some(PRACTICE)),
                    head("Choose"),
                    one(
                        format!(
                            "MIDI device · {} (takes effect next launch)",
                            config.midi_active.as_deref().unwrap_or("Akai MPK mini 3")
                        ),
                        Some(SETTING + 7),
                    ),
                    one("Add a button device".into(), Some(ADD_BUTTON_DEVICE)),
                    one("Remove a button device".into(), Some(REMOVE_BUTTON_DEVICE)),
                ],
            )],
            5 => {
                let n = cap(config.profiles.len());
                // v7.8 ticket 66: starred profiles (F) first, with ★, as in every starred list.
                let starred = |p: &mappings::Profile| {
                    config
                        .favourites
                        .contains(&mappings::profile_favourite_key(&p.name))
                };
                let mut order = (0..config.profiles.len()).collect::<Vec<_>>();
                order.sort_by_key(|&i| !starred(&config.profiles[i]));
                let mut set = (order.into_iter().take(n))
                    .map(|index| {
                        let p = &config.profiles[index];
                        let apps = if p.apps.is_empty() {
                            "no apps".to_owned()
                        } else {
                            p.apps.join(", ")
                        };
                        let star = if starred(p) { "★ " } else { "" };
                        let line =
                            format!("{star}{} · {apps} · {} overrides", p.name, p.mappings.len());
                        one(line, Some(PROFILE + index))
                    })
                    .collect::<Vec<_>>();
                if n == 0 {
                    set.push(one(
                        "No profiles yet · Enter: New profile".into(),
                        Some(PROFILE),
                    ));
                }
                set.push(head("Every other app"));
                set.push(one(
                    "Default · the base mappings (/configure)".into(),
                    Some(0),
                ));
                vec![
                    (format!("Profiles set ({n})"), set),
                    (
                        "Add a profile".into(),
                        vec![
                            one(
                                "New profile · pick the app, then its pads".into(),
                                Some(PROFILE + n),
                            ),
                            one("Import a profile file".into(), Some(PROFILE + n + 1)),
                            one("Ask Claude for a profile…".into(), Some(PROFILE + n + 2)),
                        ],
                    ),
                ]
            }
            6 => {
                let row = |index: usize| {
                    let text = self.tuning_rows.get(index).cloned().unwrap_or_default();
                    one(text, Some(TUNING + index))
                };
                vec![(
                    "Xbox · sticks, feedback, headset and driver".into(),
                    vec![
                        head("Sticks and triggers"),
                        row(0),
                        row(1),
                        row(3),
                        row(4),
                        row(5),
                        row(6),
                        row(16), // Hard point (v7.8 ticket 29)
                        row(12), // Layer 2 button (v7.8 ticket 23)
                        row(17), // Restore Xbox button defaults (v7.9 ticket 19)
                        row(18), // Hold and double-tap times (v7.9 ticket 27)
                        row(19),
                        row(20), // Two-button combo time
                        head("Feedback"),
                        row(2),
                        row(13), // Rumble strength, length, Test rumble (v7.8 ticket 24)
                        row(14),
                        row(21), // Trigger motors (v9 ticket 68)
                        row(15),
                        row(11),
                        head("Headset and driver"),
                        row(7),
                        row(8),
                        row(9),
                        row(10),
                    ],
                )]
            }
            7 => vec![
                (
                    format!("Problems (from doctor) · {}", self.problems.len()),
                    if self.problems.is_empty() {
                        vec![plain("No problems: doctor found nothing to fix")]
                    } else {
                        (self.problems.iter().enumerate())
                            .map(|(index, problem)| {
                                let fix = match problem.fix {
                                    Fix::Run { .. } => "Enter: fix (asks first)",
                                    Fix::Show(_) if problem.stage == SHORTCUT_CLASH => {
                                        "Enter: see fix"
                                    }
                                    Fix::Show(_) => "Enter: what to run",
                                    Fix::Flow => "Enter: start or repair Wispr Flow (asks first)",
                                };
                                let line = format!("! {} · {fix}", problem.message);
                                Row::new(Kind::Plain, line, Some(Open::Problem(index)))
                            })
                            .collect()
                    },
                ),
                (
                    "System · VibeConsole itself: login, Wispr Flow, Hold to talk, variables"
                        .into(),
                    vec![
                        one(
                            "What works here · every feature on this system, and why not".into(),
                            Some(WHAT_WORKS),
                        ),
                        head("Login service"),
                        one(
                            format!(
                                "Start at login · {}",
                                match self.login_on {
                                    Some(true) => "On",
                                    Some(false) => "Off",
                                    None => "unknown",
                                }
                            ),
                            Some(SETTING + 6),
                        ),
                        head("Wispr Flow"),
                        one(
                            format!(
                                "Start Wispr Flow with VibeConsole · {} ({})",
                                on(run.start_flow),
                                match config.dictation.repairable() {
                                    true => "next launch".into(),
                                    false => format!("not used with {}", config.dictation.name()),
                                }
                            ),
                            Some(16),
                        ),
                        match config.dictation.repairable() {
                            true => one(
                                "Start or repair Wispr Flow · output pauses meanwhile".into(),
                                Some(12),
                            ),
                            false => Row::new(
                                Kind::Unavailable,
                                format!(
                                    "Start or repair Wispr Flow · unavailable: {} is the Dictation app",
                                    config.dictation.name()
                                ),
                                Some(Open::Command(12)),
                            ),
                        },
                        // v7.9 ticket 266: its own section, so Handy isn't picked under Flow.
                        head("Hold to talk"),
                        one(
                            format!(
                                "Dictation app · {} (what Hold to talk drives)",
                                config.dictation.name()
                            ),
                            Some(SETTING + 18),
                        ),
                        one(
                            format!(
                                "Push-to-talk shortcut · {} ({}'s; {})",
                                match config.talk_shortcut().is_empty() {
                                    true => "none recorded".into(),
                                    false => config.talk_shortcut().join("+"),
                                },
                                config.dictation.name(),
                                match config.talk_shortcut().is_empty()
                                    && !config.dictation.repairable()
                                {
                                    true => "Hold to talk asks it itself",
                                    false => "Hold to talk holds it",
                                }
                            ),
                            Some(SETTING + 16),
                        ),
                        one(
                            "Dictation health · ready or not, what's wrong, the last repair".into(),
                            Some(DICTATION_HEALTH),
                        ),
                        one(
                            "Check that speech becomes text · say three words, nothing is kept"
                                .into(),
                            Some(DICTATION_CHECK),
                        ),
                        // v7.8 ticket 25 (developer test 25: it was missing from this pane).
                        head("Sound"),
                        one(
                            format!(
                                "Sound combos ({}) · speaker, mic and card mode",
                                config.sound_combos.len()
                            ),
                            Some(SETTING + 12),
                        ),
                        head("Passwords"),
                        one(
                            format!(
                                "Saved passwords ({}) · typed after your PIN",
                                config.passwords.len()
                            ),
                            Some(PASSWORDS),
                        ),
                        head("Variables"),
                        one(
                            format!(
                                "Startup variables ({}) · exported into tmux",
                                config.env.len()
                            ),
                            Some(SETTING + 2),
                        ),
                        one(
                            format!(
                                "User variables ({}) · ${{NAME}} in commands",
                                config.vars.len()
                            ),
                            Some(SETTING + 3),
                        ),
                    ],
                ),
                {
                    // v7.7 ticket 154: the 14 themes, each with a strip of its colours.
                    let picked = mappings::THEMES
                        .iter()
                        .position(|t| *t == config.look.theme)
                        .unwrap_or(0);
                    let mut rows = (mappings::THEMES.iter().enumerate())
                        .map(|(index, name)| {
                            let cell = Cell {
                                mark: (index == picked).then_some('●'),
                                text: (*name).into(),
                            };
                            let open = Some(Open::Theme(index));
                            Row::columns(Kind::Plain, Table::Themes, vec![cell], open)
                        })
                        .collect::<Vec<_>>();
                    let about = crate::screen::THEME_NOTES[picked];
                    let name = mappings::THEMES[picked];
                    rows.push(match about.is_empty() {
                        true => plain(name),
                        false => plain(&format!("{name}: {about}")),
                    });
                    rows.push(head("About"));
                    rows.push(Row::new(
                        Kind::Plain,
                        "What moved in 7.7 · where every old command went",
                        Some(Open::WhatMoved),
                    ));
                    ("Theme · 14 themes · Enter picks one".into(), rows)
                },
            ],
            9 => {
                // v7.7 ticket 167: the AI tab. The Ask list sends to the default agent; each
                // reply is checked like an import and saved only on Save.
                let agent = config.look.default_agent;
                let profile = PROFILE + cap(config.profiles.len()) + 2;
                let ask = vec![
                    one(
                        format!(
                            "Ask {agent} for a profile… · an app's pads · same as Apps & profiles"
                        ),
                        Some(profile),
                    ),
                    one(
                        format!("Ask {agent} for mappings… · fills your empty Default buttons"),
                        Some(ASK_MAPPINGS),
                    ),
                    one(
                        format!(
                            "Ask {agent} to set up agents… · finds agent CLIs and project folders"
                        ),
                        Some(ASK_SETUP_AGENTS),
                    ),
                    one(
                        format!(
                            "Ask {agent} to map agents… · jump buttons, octave lights, needs-me"
                        ),
                        Some(ASK_MAP_AGENTS),
                    ),
                    one(
                        "Add, rename or remove an agent… · say it, such as \"add the Bug investigation bot\""
                            .into(),
                        Some(AGENT_CHANGE),
                    ),
                    one(
                        format!("Ask {agent} for a prompt… · asks what you need, then writes it"),
                        Some(ASK_PROMPT),
                    ),
                    one(
                        format!(
                            "Ask {agent} for a prompt sequence… · from your skills and prompts"
                        ),
                        Some(ASK_SEQUENCE),
                    ),
                    one(
                        format!("Ask {agent} for a preset… · a named whole setup, saved for later"),
                        Some(ASK_PRESET),
                    ),
                    one(
                        format!(
                            "Ask {agent} for a whole setup… · \"I stream\", \"I code with Claude\""
                        ),
                        Some(ASK_SETUP),
                    ),
                    one(
                        format!(
                            "Ask {agent} for an action family… · a named group of your actions"
                        ),
                        Some(ASK_FAMILY),
                    ),
                    one(
                        "Create a skill… · describe it; Claude Code, Codex and Oh My Pi use it"
                            .into(),
                        Some(CREATE_SKILL),
                    ),
                    one(
                        format!(
                            "Ask {agent} about my setup… · \"Why didn't Pad 6 fire?\" · read-only"
                        ),
                        Some(ASK_ABOUT),
                    ),
                    one(
                        format!(
                            "Ask {agent} how to improve VibeConsole… · Claude Code on its source"
                        ),
                        Some(ASK_IMPROVE),
                    ),
                    one(
                        "What do you know about me?… · a report of your use, in a folder you choose"
                            .into(),
                        Some(ASK_REPORT),
                    ),
                ];
                let mut skills = (self.my_skills.iter().take(ROWS).enumerate())
                    .map(|(i, (name, what))| one(format!("{name} · {what}"), Some(MY_SKILL + i)))
                    .collect::<Vec<_>>();
                if skills.is_empty() {
                    skills.push(plain("none yet"));
                }
                if self.deleted_skills > 0 {
                    skills.push(one(
                        format!("Deleted skills ({})…", self.deleted_skills),
                        Some(DELETED_SKILLS),
                    ));
                }
                let mut settings = vec![
                    one(
                        format!(
                            "Share usage counts with {agent} · {} · asked once; counts only, never text",
                            on(config.look.share_usage)
                        ),
                        Some(SHARE_SWITCH),
                    ),
                    one(
                        format!(
                            "Terminal commands from {agent} · never · add them yourself in /configure"
                        ),
                        None,
                    ),
                    one(
                        format!(
                            "VibeConsole skills · {} · each Ask sends its own skill to {agent}{}",
                            if self.skills_installed {
                                "installed"
                            } else {
                                "not installed"
                            },
                            if agent == mappings::AgentKind::ClaudeCode {
                                "; installed, Claude Code also uses it by name"
                            } else {
                                " (only Claude Code reads installed skills)"
                            }
                        ),
                        None,
                    ),
                ];
                // v7.7 ticket 185: each Ask and its own skill, from the table the asks use.
                settings.extend(ASK_SKILL_ROWS.iter().map(|(ask, kind)| {
                    let line = format!("{ask} · {}", skill_name(*kind));
                    Row::new(Kind::Detail, line, None)
                }));
                vec![
                    (
                        format!(
                            "Ask {agent} · its own login, 3 min max; change the agent in 3 Agents · nothing is saved until you press Save"
                        ),
                        ask,
                    ),
                    ("Your skills · made with Create a skill".into(), skills),
                    (
                        "AI Recommendations · from your usage counts and mappings".into(),
                        vec![one(
                            format!(
                                "Get recommendations · from your usage counts, 30 days{}",
                                if config.look.share_usage {
                                    ""
                                } else {
                                    " · asks first"
                                }
                            ),
                            Some(ASK_RECOMMENDATIONS),
                        )],
                    ),
                    ("AI settings".into(), settings),
                ]
            }
            _ => vec![(
                TABS[tab].0.split_once(' ').map_or("", |p| p.1).to_owned(),
                TABS[tab].1.iter().map(|(name, _)| head(name)).collect(),
            )],
        }
    }
    /// The agent rows behind `Open::Agent` of "What needs me?"; None: it isn't shown.
    pub fn needs_agents(&self, tab: usize) -> Option<Vec<AgentRow>> {
        let (needs, _) = self.needs.as_ref().filter(|_| tab == 2 && !self.focus)?;
        let rows = needs.groups.iter().flat_map(|(_, rows)| rows);
        Some(rows.map(|(row, _)| row.clone()).collect())
    }
    /// v7.7 ticket 161: `z` Focus: only the agents that need input or a decision, longest
    /// wait first, then how many are doing what; Enter goes to one.
    fn focus_rows(&self, run: &Run) -> Vec<Pane> {
        let rows = run.agent_rows();
        let mut entries = Vec::new();
        for (number, row) in rows.iter().enumerate() {
            if !row.state.asks() {
                continue;
            }
            let open = Some(Open::Agent(number));
            let mut cells = vec![
                Cell::from(row.name.as_str()),
                row.project.as_str().into(),
                format!("{}{}", row.state.label(), wait_text(row.wait, false)).into(),
            ];
            if let Some(reason) = row.said.as_ref().and_then(|said| said.reason.as_ref()) {
                cells.push(reason.as_str().into());
            }
            if row.closes {
                cells.push(CLOSES.into());
            }
            entries.push(Row::columns(Kind::Plain, Table::Focus, cells, open));
        }
        if entries.is_empty() {
            entries.push(Row::new(Kind::Plain, "Nobody needs you right now.", None));
        }
        let count = |state: AgentState| rows.iter().filter(|r| r.state == state).count();
        let rest = format!(
            "{} more working · {} idle · {} finished",
            count(AgentState::Thinking),
            count(AgentState::Idle),
            count(AgentState::Finished)
        );
        entries.push(Row::new(Kind::Gap, "", None));
        entries.push(Row::new(Kind::Plain, rest, None));
        vec![(
            "Focus · the agents that need you, longest wait first · z or Esc leaves".into(),
            entries,
        )]
    }
    /// Agents as cards or as a table.
    fn agent_pane(&self, rows: &[(usize, AgentRow)]) -> Vec<Row> {
        let mut agents = Vec::new();
        if self.agent_cards {
            for (number, row) in rows {
                let open = Some(Open::Agent(*number));
                let numbers = row.context.as_ref().map(|(numbers, _)| numbers);
                let card = Card {
                    name: row.name.clone(),
                    state: format!("{}{}", row.state.label(), wait_text(row.wait, false)),
                    hour: row.hour.clone(),
                    place: format!("{} · {}{}", row.project, row.place(), row.place_suffix()),
                    // v9 ticket 90: no window size: the percentage may be of a smaller one.
                    context: format!(
                        "Context {} · {}",
                        (numbers.and_then(|n| n.used))
                            .map_or("—".into(), |u| format!("{u}% used")),
                        match numbers.and_then(|n| n.tokens) {
                            None => "tokens —".into(),
                            tokens => format!("{} tokens", tokens_text(tokens)),
                        }
                    ),
                    // v9 ticket 03: the model, cost and the numbers' age.
                    numbers: model_text(row),
                    // v9 ticket 19: who said its state, and why.
                    said: row.said.as_ref().map(|said| said.text()),
                    closes: row.closes,
                };
                agents.push(Row {
                    lines: Vec::new(),
                    card: Some(card),
                    ..Row::new(Kind::Plain, "", open)
                });
            }
        } else {
            let names = [
                "AGENT",
                "PROJECT",
                "FOLDER",
                "",
                "STATUS",
                "CONTEXT",
                "TOKENS",
                "LAST HOUR",
            ];
            let names = names.map(Cell::from).into();
            agents.push(Row::columns(Kind::Heading, Table::Agents, names, None));
            for (number, row) in rows {
                let open = Some(Open::Agent(*number));
                let (used, tokens) =
                    (row.context.as_ref()).map_or((None, None), |(n, _)| (n.used, n.tokens));
                // v9 ticket 03: every state shows how long it has lasted.
                let wait = wait_text(row.wait.or(row.in_state), true);
                let cells = [
                    row.name.clone(),
                    row.project.clone(),
                    row.place(),
                    row.place_suffix().trim().into(),
                    format!("{}{wait}", row.state.label()),
                    context_text(used),
                    tokens_text(tokens),
                    row.hour.clone(),
                ];
                let cells = cells.map(Cell::from).into();
                agents.push(Row::columns(Kind::Plain, Table::Agents, cells, open));
                // v9 ticket 03: its model, cost and the numbers' age, under it (review: an
                // entry of its own, so the row's selection mark stays on the row, and always
                // there, so a refresh never moves the selection).
                let mut numbers = model_text(row);
                // v9 ticket 19: and who said its state, and why.
                if let Some(said) = &row.said {
                    numbers += &format!(" · {}", said.text());
                }
                if row.closes {
                    numbers = format!("{CLOSES} · {numbers}"); // first: a narrow row keeps it
                }
                agents.push(Row {
                    cut: true,
                    ..Row::new(Kind::Detail, numbers, None)
                });
            }
        }
        agents
    }
    /// v7.7 ticket 151: Live's panes: its buttons, Agents, the controller map, Pads and buttons,
    /// Toggles.
    fn live_rows(&self, run: &Run) -> Vec<Pane> {
        let one = |line: String, open: Option<Open>| Row::new(Kind::Plain, line, open);
        let buttons = tab_rows(0, run.running)
            .into_iter()
            .filter_map(|(name, target)| Some(one(name.into(), Some(Open::Command(target?.0)))))
            .collect::<Vec<_>>();
        let view = if self.agent_cards {
            "View: Table  [Gallery]"
        } else {
            "View: [Table]  Gallery"
        };
        let mut agents = vec![one(view.into(), Some(Open::AgentsView))];
        // Each with its place in `agent_rows`, which `Open::Agent` names.
        let rows = run.agent_rows().into_iter().enumerate();
        let (added, others) = rows.partition::<Vec<_>, _>(|(_, row)| row.host.is_some());
        if added.is_empty() {
            agents.push(one(
                "No agents yet · Enter: Add agent".into(),
                Some(Open::Command(AGENT)),
            ));
            agents.push(one(
                "Agents in other terminals appear once Status light sources lists their folder."
                    .into(),
                None,
            ));
        } else {
            agents.extend(self.agent_pane(&added));
        }
        // v7.9 tickets 151, 153: app-server agents' last turns, a failure naming its stage.
        for note in &run.agents.turn_notes {
            agents.push(one(note.clone(), None));
        }
        // v9 ticket 03: each account's limits, once, in one entry (review: always one, so
        // the panes after it keep their places).
        let limits = account_lines(&run.agents.contexts, std::time::SystemTime::now());
        agents.push(match limits.is_empty() {
            true => one("Limits —".into(), None),
            false => Row {
                lines: limits,
                cut: true,
                ..one(String::new(), None)
            },
        });
        let mut panes = vec![
            ("Live".to_owned(), buttons),
            (
                // v7.7 ticket 231: what holds the lights, in the title (one line, cut when
                // narrow; it adds no row, so the selection is unchanged).
                format!(
                    "Agents · most urgent first · Enter: go to, prompt or close · {}",
                    run.lights.holder(&run.agents.states)
                ),
                agents,
            ),
        ];
        if !others.is_empty() {
            panes.push((
                "Other agents · not started by VibeConsole".into(),
                self.agent_pane(&others),
            ));
        }
        // v7.7 ticket 160: the controller map.
        if let Some(config) = &self.view {
            let bank = if self.map_bank_b {
                "View: Bank A  [Bank B]"
            } else {
                "View: [Bank A]  Bank B"
            };
            let layer = std::iter::once("Layer 1".to_string())
                .chain(
                    (2..)
                        .zip(&config.tuning.layers)
                        .map(|(n, b)| format!("Layer {n} ({})", layer_label(*b))),
                )
                .enumerate()
                .map(|(i, name)| {
                    if i + 1 == usize::from(self.map_layer) {
                        format!("[{name}]")
                    } else {
                        name
                    }
                })
                .collect::<Vec<_>>();
            let in_use = &run.live.layer;
            let layer = format!("View: {} · in use: {in_use}", layer.join("  "));
            let mut map = vec![
                one(bank.into(), Some(Open::MapBank)),
                one(layer, Some(Open::MapLayer)),
            ];
            map.extend(run.live.map.iter().cloned());
            // v7.7 ticket 208: Live says when this run can't tell its own terminal is focused
            // (a title is cut to fit, never wrapped; doctor says why).
            let focus = if run.live.focus_unknown {
                " · own terminal focus: unavailable"
            } else {
                ""
            };
            panes.push((
                format!(
                    "Controller map · ◆ pressed or held ▶ running ● on · nothing mapped{focus}"
                ),
                map,
            ));
        }
        let pads = &run.live.pads;
        if !pads.is_empty() {
            panes.push((
                "Pads and buttons · the one you just pressed lights up".into(),
                (pads.iter())
                    .map(|(line, pressed)| match pressed {
                        true => Row::new(Kind::Pressed, line.as_str(), None),
                        false => one(line.clone(), None),
                    })
                    .collect(),
            ));
        }
        let toggles = &run.live.toggles;
        if !toggles.is_empty() {
            let on = toggles.iter().filter(|(_, _, on)| *on).count();
            let lines = toggles
                .iter()
                .enumerate()
                .map(|(number, (control, action, on))| {
                    let line = crate::screen::toggle_line(number + 1, control, action, *on);
                    one(line, None)
                })
                .collect();
            panes.push((format!("Toggles · {on} of {} on", toggles.len()), lines));
        }
        panes
    }
}
/// The model, cost and the numbers' age, or that none is known.
fn model_text(row: &AgentRow) -> String {
    match &row.context {
        Some((numbers, age)) => numbers_text(numbers, *age),
        None => "Model — · cost —".into(),
    }
}
/// The controller map (v7.7 ticket 160): what each pad, knob and button does, and what is
/// pressed, running or on (`mark`).
pub struct ControllerMap<'a> {
    pub akai: &'a [Mapping],
    /// The verified program's 16 pads; None: the saved labels say where each is.
    pub pads: Option<Vec<Option<Control>>>,
    /// The Xbox layout of `shown_layer`.
    pub xbox: &'a [Mapping],
    pub bank_b: bool,
    pub shown_layer: u8,
    pub held_layer: Option<Control>,
    pub last_xbox: bool,
    pub mark: &'a dyn Fn(&Mapping) -> Option<char>,
}
impl ControllerMap<'_> {
    /// v7.7 ticket 160: one map cell: a mark (◆ pressed in the last second or
    /// the layer button held now (v7.9 ticket 60),
    /// ▶ running, ● toggle on, · nothing mapped), the control's short name and its action's
    /// short label (shortcuts as ⌃⇧⌥⌘). v7.9 ticket 114: a layer button (from the saved
    /// `layers`) shows the layer it holds instead: its press only switches layers.
    fn cell(
        &self,
        name: &str,
        control: Option<Control>,
        mapped: &[Mapping],
        layers: &[u8],
    ) -> Cell {
        let layer = control.and_then(|c| crate::gamepad::layer_of(c, layers));
        let mapping = control
            .filter(|_| layer.is_none())
            .and_then(|c| mapped.iter().find(|m| m.control == c));
        let mark = match (control, mapping) {
            // v7.9 ticket 60: the layer button held now (its press only switches layers).
            (Some(c), _) if self.held_layer == Some(c) => Some('◆'),
            _ if layer.is_some() => None,
            (_, None) => Some('·'),
            (_, Some(m)) => (self.mark)(m),
        };
        let label = match layer {
            Some(n) => format!("layer {n}"),
            None => mapping.map_or(String::new(), |m| {
                m.action_label()
                    .replace("Ctrl+", "⌃")
                    .replace("Shift+", "⇧")
                    .replace("Alt+", "⌥")
                    .replace("Super+", "⌘")
            }),
        };
        Cell {
            mark,
            text: format!("{name} {label}"),
        }
    }
    /// v7.7 ticket 160: the controller map's rows: the Akai's shown bank (Pads 5–8 over 1–4,
    /// then the knobs) and the Xbox's grouped pins. Labels come from the shown bank and layer.
    pub fn rows(&self, config: &mappings::Config) -> Vec<Row> {
        let row = |kind, table, cells| Row::columns(kind, table, cells, None);
        let bank = if self.bank_b { 'B' } else { 'A' };
        let pad = |n: usize| -> Option<Control> {
            let k = n - 1 + if self.bank_b { 8 } else { 0 };
            match &self.pads {
                Some(pads) => pads[k],
                None => (self.akai.iter())
                    .find(|m| m.label == format!("Bank {bank} Pad {n}"))
                    .map(|m| m.control),
            }
        };
        let title = format!("Akai MPK mini 3 · Bank {bank}");
        let mut rows = vec![row(Kind::Heading, Table::Akai, vec![title.into()])];
        for line in [[5, 6, 7, 8], [1, 2, 3, 4]] {
            let cells = line.map(|n| self.cell(&format!("Pad {n}"), pad(n), self.akai, &[]));
            rows.push(row(Kind::Plain, Table::Akai, cells.into()));
        }
        let knob = |n: usize| {
            (self.akai.iter())
                .find(|m| m.label.starts_with(&format!("Knob {n}")))
                .map(|m| m.control)
        };
        let knobs = (1..=8).map(|n| self.cell(&format!("K{n}"), knob(n), self.akai, &[]));
        rows.push(row(Kind::Plain, Table::Akai, knobs.collect()));
        let layers = &config.tuning.layers;
        let layer = match layers.get(usize::from(self.shown_layer).wrapping_sub(2)) {
            Some(button) => format!("Layer {} ({})", self.shown_layer, layer_label(*button)),
            None => "Layer 1".into(),
        };
        let title = format!("Xbox · {layer}");
        rows.push(row(Kind::Heading, Table::Xbox, vec![title.into()]));
        for (group, buttons) in XBOX_PIN_GROUPS {
            let pins = (buttons.iter()).map(|&(button, name)| {
                self.cell(name, Some(Control::button(button)), self.xbox, layers)
            });
            let cells = std::iter::once(Cell::from(group)).chain(pins).collect();
            rows.push(row(Kind::Plain, Table::Xbox, cells));
        }
        rows
    }
}

use crate::Result;
use crate::projects::same;
use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

pub use crate::chat_apps::ChatApp;
pub use crate::system::desktop::*;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Target {
    Agent(String),
    /// Paste with Ctrl+V, or Ctrl+Shift+V (terminals) when `shift`.
    Focused {
        shift: bool,
    },
    /// v9 ticket 17: the current project's first agent with nothing to do. The session puts that
    /// agent's name here before anything is sent.
    Project,
}
impl Target {
    // `@` is never part of an agent's simple name, so focused targets cannot collide.
    fn encode(&self) -> &str {
        match self {
            Self::Agent(name) => name,
            Self::Focused { shift: false } => "@ctrl-v",
            Self::Focused { shift: true } => "@ctrl-shift-v",
            Self::Project => "@project",
        }
    }
    fn parse(value: &str) -> Self {
        match value {
            "@ctrl-v" => Self::Focused { shift: false },
            "@ctrl-shift-v" => Self::Focused { shift: true },
            "@project" => Self::Project,
            name => Self::Agent(name.into()),
        }
    }
    pub fn description(&self) -> String {
        match self {
            Self::Agent(name) => name.clone(),
            Self::Focused { shift: false } => "focused window (Ctrl+V)".into(),
            Self::Focused { shift: true } => "focused window (Ctrl+Shift+V)".into(),
            Self::Project => "the current project (its first idle agent)".into(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Step {
    /// Start the agent's tmux window if it is missing.
    Agent(String),
    Wait(u16),
    /// Press then release a shortcut on the session's keyboard.
    Keys(Vec<String>),
    /// Prompt, Command, Launch application, or a system action.
    Do(Action),
    /// v7.9 ticket 13 (mappings.json v8): a saved step sequence, by name, run in place.
    Run(String),
    /// v7.9 ticket 13: a saved prompt sequence, by name: its next prompt is sent and its
    /// place moves on, as a tap on it does.
    NextPrompt(String),
}
impl Step {
    /// v9 ticket 181: keys or a paste for whatever window is in front. T3 Code's, Orca's and a
    /// browser's own keys check the window themselves.
    fn types_in_front(&self) -> bool {
        matches!(
            self,
            Self::Keys(_)
                | Self::Do(
                    Action::Prompt {
                        target: Target::Focused { .. },
                        ..
                    } | Action::PromptOwn {
                        target: Target::Focused { .. },
                        ..
                    }
                )
        )
    }
    fn encode(&self) -> String {
        match self {
            Self::Agent(name) => format!("agent:{name}"),
            Self::Wait(ms) => format!("wait:{ms}"),
            Self::Keys(keys) => format!("keys:{}", keys.join("+")),
            Self::Do(action) => action.encode(),
            Self::Run(name) => format!("run:{name}"),
            Self::NextPrompt(name) => format!("next-prompt:{name}"),
        }
    }
    fn parse(value: &str) -> Result<Self> {
        let step = if let Some(name) = value.strip_prefix("agent:") {
            Self::Agent(name.into())
        } else if let Some(ms) = value.strip_prefix("wait:") {
            Self::Wait(ms.parse()?)
        } else if let Some(keys) = value.strip_prefix("keys:") {
            Self::Keys(crate::mappings::parse_shortcut(keys)?)
        } else if let Some(name) = value.strip_prefix("run:") {
            Self::Run(name.into())
        } else if let Some(name) = value.strip_prefix("next-prompt:") {
            Self::NextPrompt(name.into())
        } else {
            Self::Do(Action::parse(value)?)
        };
        step.validate()?;
        Ok(step)
    }
    fn validate(&self) -> Result<()> {
        match self {
            Self::Agent(name) if !crate::mappings::simple_name(name) => {
                Err("step agent must be a simple name".into())
            }
            Self::Run(name) | Self::NextPrompt(name) if !crate::mappings::simple_name(name) => {
                Err("a saved sequence's name is letters, digits, - and _".into())
            }
            Self::Wait(ms) if !(100..=60000).contains(ms) => {
                Err("wait must be 100–60000 ms".into())
            }
            Self::Keys(keys) if crate::mappings::parse_shortcut(&keys.join("+"))? != *keys => {
                Err("invalid step shortcut".into())
            }
            // v7.8 ticket 16: every action can be a step but knobs and nested sequences (a
            // shortcut is a Keys step).
            Self::Do(
                Action::Shortcut
                | Action::Sequence(_)
                | Action::PressSequence(_)
                | Action::PromptSequence(_)
                | Action::SavedSequence(_)
                | Action::Choice(_)
                | Action::Value { .. }
                | Action::AgentKnob { .. },
            ) => Err(
                "a step cannot be a knob action or another sequence (a shortcut is a Keys step)"
                    .into(),
            ),
            Self::Do(Action::TellAgent { .. }) => Err("Tell an agent must be held directly".into()),
            Self::Do(Action::Password { .. }) => {
                Err("a saved password needs its own control, not a step".into())
            }
            Self::Do(Action::Project(_)) => {
                Err("a project action needs its own control, not a step".into())
            }
            Self::Do(Action::WhatNeedsMe) => {
                Err("What needs me? needs its own control, not a step".into())
            }
            Self::Do(action) => action.validate(),
            _ => Ok(()),
        }
    }
    pub fn description(&self) -> String {
        match self {
            Self::Agent(name) => format!("Ensure agent {name} is running"),
            Self::Run(name) => format!("Run saved sequence {name}"),
            Self::NextPrompt(name) => format!("Next prompt of {name}"),
            Self::Wait(ms) => format!("Wait {ms} ms"),
            Self::Keys(keys) => format!("Press {}", keys.join("+")),
            Self::Do(action) => action.description(),
        }
    }
}

// Unit separator between steps: every step encoding rejects control characters.
const STEP_SEPARATOR: char = '\x1f';
/// The most text a sequence step can carry of its own (v7 ticket 81).
const MAX_STEP_TEXT: usize = 64 * 1024;
pub const MAX_SEQUENCE_STEPS: usize = 32;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Action {
    Shortcut,
    Sequence(Vec<Step>),
    /// v7 ticket 116 (config v25): a prompt sequence saved by name in the library; the
    /// steps are read from there at each press, so an edit reaches every pad using it.
    SavedSequence(String),
    /// v7 ticket 111 (config v23): does nothing; saved over a built-in Xbox default so the
    /// button stays silent instead of the default coming back.
    Nothing,
    /// v7 ticket 98 (config v22): Orca's own keys (a shortcut, or "needs me": Ctrl+J, a wait,
    /// Ctrl+1), sent only while Orca IDE is the focused app; elsewhere nothing is sent.
    OrcaKeys(Vec<Step>),
    /// Knob zones, one prompt each, sent once the knob settles in a new zone.
    Choice(Vec<Action>),
    /// v7.9 ticket 107 (mappings v11): knob zones that type `/<slash> <choice>` and Enter
    /// into `agent` once the knob settles: `effort` over [`EFFORTS`], or `model` over the
    /// names the user listed. The session sends it only while the agent waits for input.
    AgentKnob {
        agent: String,
        slash: String,
        choices: Vec<String>,
    },
    /// Knob position written to `path` as min..max with `decimals`, stored scaled by 10^decimals.
    Value {
        path: String,
        min: i64,
        max: i64,
        decimals: u8,
    },
    Prompt {
        file: String,
        target: Target,
        enter: bool,
    },
    /// `line` runs with `sh -c` in `dir`, in a new tmux window `window` of session `vibe`.
    Command {
        window: String,
        dir: String,
        line: String,
    },
    Application(String),
    /// Launcher pad: launch, or restore/raise its windows, or on a press while focused
    /// minimize (or `close`) them through the VibeConsole Shell extension.
    AppToggle {
        path: String,
        close: bool,
    },
    Volume {
        up: bool,
        step: u8,
    },
    OutputMute,
    MicrophoneMute,
    /// v7.8 ticket 10: a media key, tapped through the virtual keyboard; the desktop hands it
    /// to whatever player is playing (nothing happens when none is).
    Media(Media),
    /// v7.8 ticket 25: switch to the sound combo saved by this name (Settings → Sound); read
    /// at each press, so an edit reaches every control using it.
    SoundCombo(String),
    /// v7.8 ticket 12: a Fedora System action: one fixed command (or the Print key).
    System(System),
    /// v7.8 ticket 14: a browser's tab keys (sent only while it is focused), or a URL opened
    /// in it.
    Browser {
        browser: Browser,
        what: BrowserDo,
    },
    /// v7.8 ticket 17: a step sequence run one step per press (press 1 runs step 1, …; once
    /// finished, a one-second hold starts it over), like prompt sequences.
    PressSequence(Vec<Step>),
    /// v7.8 ticket 15: Playwright codegen for a URL, or a saved script by name, in a visible
    /// terminal (a tmux window of `vibe`), from `~/.config/vibeconsole/playwright`.
    Playwright(Playwright),
    /// Start Wispr Flow when it is not running; repair (quit and reopen) it once when it is.
    Flow,
    /// v7.9 ticket 33: hold Flow's recorded push-to-talk shortcut while the control is held.
    /// The session holds it on the keyboard; the worker never runs it.
    HoldToTalk,
    /// The held control drives OpenWhispr's Voice Assistant through the session bus.
    OpenWhisprAssistant,
    TellAgent {
        agent: String,
        selection: bool,
        review: bool,
    },
    /// Transient worker job. Its text cannot be saved or included in reports.
    DictatedPrompt {
        agent: String,
        text: String,
    },
    /// v9 ticket 24: a worker job like the one above: ends the agent; `finished`: only if it is.
    CloseAgent {
        agent: String,
        finished: bool,
    },
    /// v9 ticket 183: a worker job: settles a T3 Code agent's saved thread once its turn is over.
    SettleAgent {
        agent: String,
    },
    /// v7.9 ticket 36: answer the tmux agent that needs the user most: the session selects its
    /// window and sets the answer layer, whose keys go to that window; pressed while
    /// answering, it goes to the next waiting agent. The worker never runs it.
    Answer,
    /// v7 ticket 15: bring Orca's tab for `agent` working in `folder` to the front. The
    /// terminal handle is looked up at press time, so a restarted agent is still found.
    OrcaJump {
        agent: String,
        folder: String,
        /// Live resolves a specific pane. Saved mappings resolve by `@` agent name, or
        /// kind and workspace (`jump_target`).
        pane: Option<String>,
    },
    /// v7 ticket 21: a launcher pad whose tap minimizes/restores like `AppToggle`, and whose
    /// one-second hold quits the app (only when a window is open and not minimized).
    AppToggleQuit(String),
    /// The hold of `AppToggleQuit`, sent by the session after one second.
    AppQuit(String),
    /// v7 ticket 20: one pad walks through prompts: tap 1 sends step 1, tap 2 step 2, …,
    /// until the last (ticket 88). Each step is a `Prompt` or a `PromptOwn`. Unlike
    /// `Sequence`, one tap sends one step.
    PromptSequence(Vec<Action>),
    /// v7 ticket 81: a sequence step edited for this sequence only. It sends `text` instead
    /// of the saved prompt `file`, which stays unchanged.
    PromptOwn {
        file: String,
        target: Target,
        enter: bool,
        text: String,
    },
    /// v7 ticket 18: bring herdr's agent `name` to the front (`herdr agent focus`).
    HerdrFocus(String),
    /// v9 ticket 20: one of [`crate::herdr::WINDOW`]'s words, sent to herdr's open window.
    HerdrWindow(String),
    /// v9 ticket 23: a new session in the Codex or Claude app, by its link, with the saved prompt
    /// `file` filled in and working in `dir`. The user sends it.
    NewChat {
        app: ChatApp,
        file: String,
        dir: String,
    },
    /// v9 ticket 23: the Codex app at the chat with this ID.
    CodexChat(String),
    /// v9 ticket 21: Go to a T3 Code agent's own thread; run by Live, never saved.
    T3Thread(String),
    /// v9 ticket 22: Go to an agent in Rex, in a terminal; v9 ticket 166: a button's too.
    RexAttach(String),
    /// v7.7 ticket 182: bring tmux agent window `0` of session `vibe` to the front, and show
    /// the session when no terminal is attached.
    TmuxJump(String),
    /// v7 ticket 17: a T3 Code command (`chat.new`), pressed with whatever key the user's
    /// own T3 key file binds it to, read at press time, only while T3 Code is focused (v9 ticket 137).
    T3(String),
    /// v7.9 ticket 25 (mappings v6): from the login service, open the terminal session in a
    /// visible terminal; from a terminal session, say it's already open (the session decides).
    OpenVibeConsole,
    /// v9 ticket 188 (mappings v30): the page "What needs me?" of 3 Agents. The session shows
    /// it; from the login service, VibeConsole opens on it.
    WhatNeedsMe,
    /// v9 ticket 01 (mappings v23): type the password saved by this name, then Enter when
    /// `enter`. The session asks for the PIN and types it; the worker never sees it.
    Password {
        name: String,
        enter: bool,
    },
    /// v9 ticket 17 (mappings v26).
    Project(ProjectDo),
}
/// v9 ticket 17: what a control does with a project. The session does the parts that need its
/// agents' states, the programs or an answer; the worker opens Orca and the agents.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProjectDo {
    /// Its Orca workspace, its agents, its Xbox program; then it is the current project.
    Start(String),
    /// The current project's next agent waiting for the user.
    NeedsMe,
    /// Its agent is asked to write a dated handoff note into the project folder.
    Handoff(String),
}
impl ProjectDo {
    pub fn project(&self) -> Option<&str> {
        match self {
            Self::Start(name) | Self::Handoff(name) => Some(name),
            Self::NeedsMe => None,
        }
    }
    pub fn label(&self) -> String {
        match self {
            Self::Start(name) => format!("Start project {name}"),
            Self::NeedsMe => "Answer the current project's waiting agent".into(),
            Self::Handoff(name) => format!("Ask for a handoff note in project {name}"),
        }
    }
}
/// v9 ticket 17: the inline prompt's name, as notices say it, and its text.
pub const HANDOFF: &str = "handoff-note";
/// v9 ticket 18: the name an approved report is sent under.
pub const REPORT: &str = "approved-report";
pub const HANDOFF_TEXT: &str = "Write a handoff note for whoever continues this project, as a new Markdown file in the project folder named handoff-YYYY-MM-DD.md with today's date (add -2, -3 if it exists; never overwrite one). Say what was done today, what is unfinished, the next step, and any command or file needed to continue. Never include a password, key or token. Then reply with only the file's name.";
/// v7.8 ticket 10: the media keys a Music & Sound action taps.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Media {
    PlayPause,
    Next,
    Previous,
    Stop,
}
impl Media {
    pub const ALL: [Media; 4] = [Self::PlayPause, Self::Next, Self::Previous, Self::Stop];
    /// The config word after `media:`.
    pub fn word(self) -> &'static str {
        match self {
            Self::PlayPause => "play-pause",
            Self::Next => "next",
            Self::Previous => "previous",
            Self::Stop => "stop",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::PlayPause => "Play/pause",
            Self::Next => "Next track",
            Self::Previous => "Previous track",
            Self::Stop => "Stop",
        }
    }
    pub fn key(self) -> crate::key::Key {
        match self {
            Self::PlayPause => crate::key::Key::KEY_PLAYPAUSE,
            Self::Next => crate::key::Key::KEY_NEXTSONG,
            Self::Previous => crate::key::Key::KEY_PREVIOUSSONG,
            Self::Stop => crate::key::Key::KEY_STOPCD,
        }
    }
}
/// v7.8 ticket 14: the browsers the Browser family drives.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Browser {
    Firefox,
    Chrome,
}
/// v7.8 ticket 14: what a Browser action does.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BrowserDo {
    NewTab,
    ReopenTab,
    NextTab,
    PreviousTab,
    /// Firefox only: Chrome's shortcut page documents none.
    SearchTabs,
    OpenUrl(String),
}
impl Browser {
    pub const ALL: [Browser; 2] = [Self::Firefox, Self::Chrome];
    pub fn word(self) -> &'static str {
        match self {
            Self::Firefox => "firefox",
            Self::Chrome => "chrome",
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Firefox => "Firefox",
            Self::Chrome => "Google Chrome",
        }
    }
    /// Its desktop IDs (rpm and Flatpak), as the window extension names the focused app.
    pub fn ids(self) -> &'static [&'static str] {
        match self {
            Self::Firefox => &["firefox.desktop", "org.mozilla.firefox.desktop"],
            Self::Chrome => &["google-chrome.desktop", "com.google.Chrome.desktop"],
        }
    }
    /// The shortcut for `what` (from Chrome's and Firefox's own shortcut definitions, 25 Nov
    /// 2026); None: it has none (Chrome's tab search), or it isn't a key (a URL).
    pub fn keys(self, what: &BrowserDo) -> Option<&'static [&'static str]> {
        Some(match what {
            BrowserDo::NewTab => &["Ctrl", "T"],
            BrowserDo::ReopenTab => &["Ctrl", "Shift", "T"],
            BrowserDo::NextTab => &["Ctrl", "PageDown"],
            BrowserDo::PreviousTab => &["Ctrl", "PageUp"],
            BrowserDo::SearchTabs if self == Self::Firefox => &["Ctrl", "Shift", "A"],
            BrowserDo::SearchTabs | BrowserDo::OpenUrl(_) => return None,
        })
    }
    /// The program (and its first arguments) that opens a URL in it: the rpm when installed,
    /// else its Flatpak; None when neither is there.
    pub fn launcher(self, installed: &dyn Fn(&str) -> bool) -> Option<(&'static str, Vec<String>)> {
        let (binary, flatpak) = match self {
            Self::Firefox => ("firefox", "org.mozilla.firefox"),
            Self::Chrome => ("google-chrome", "com.google.Chrome"),
        };
        browser(binary, flatpak, installed)
    }
}
impl BrowserDo {
    pub fn word(&self) -> String {
        match self {
            Self::NewTab => "new-tab".into(),
            Self::ReopenTab => "reopen-tab".into(),
            Self::NextTab => "next-tab".into(),
            Self::PreviousTab => "previous-tab".into(),
            Self::SearchTabs => "search-tabs".into(),
            Self::OpenUrl(url) => format!("open-url:{url}"),
        }
    }
    pub fn label(&self) -> String {
        match self {
            Self::NewTab => "New tab".into(),
            Self::ReopenTab => "Reopen the last closed tab".into(),
            Self::NextTab => "Next tab".into(),
            Self::PreviousTab => "Previous tab".into(),
            Self::SearchTabs => "Search tabs".into(),
            Self::OpenUrl(url) => format!("Open {url}"),
        }
    }
}
/// v7.8 ticket 15: what a Playwright action runs.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Playwright {
    Codegen(String),
    /// A script `<name>.spec.ts` in the Playwright folder.
    Script(String),
}
impl Playwright {
    pub fn word(&self) -> String {
        match self {
            Self::Codegen(url) => format!("codegen:{url}"),
            Self::Script(name) => format!("script:{name}"),
        }
    }
    pub fn parse(word: &str) -> Result<Self> {
        if let Some(url) = word.strip_prefix("codegen:") {
            return match web_url(url) {
                true => Ok(Self::Codegen(url.into())),
                false => Err("a Playwright URL must be http(s), one line".into()),
            };
        }
        match word.strip_prefix("script:") {
            Some(name) if crate::mappings::simple_name(name) => Ok(Self::Script(name.into())),
            Some(name) => {
                Err(format!("Playwright script name {name:?}: letters, digits, - and _").into())
            }
            None => Err("unknown Playwright action".into()),
        }
    }
    pub fn label(&self) -> String {
        match self {
            Self::Codegen(url) => format!("Playwright codegen for {url}"),
            Self::Script(name) => format!("Playwright script {name}"),
        }
    }
    /// The argv run in the Playwright folder (each one argument).
    pub fn argv(&self) -> Vec<String> {
        match self {
            Self::Codegen(url) => strings(&["npx", "playwright", "codegen", url]),
            Self::Script(name) => {
                strings(&["npx", "playwright", "test", &format!("{name}.spec.ts")])
            }
        }
    }
}
/// v7.8 ticket 15: Playwright's folder: `<config folder>/playwright`.
pub fn playwright_dir() -> Result<PathBuf> {
    Ok(prompts_dir()?
        .parent()
        .ok_or("configuration directory missing")?
        .join("playwright"))
}
/// v7.8 ticket 15: the saved scripts' names in `folder` (`<name>.spec.ts`), sorted.
pub fn playwright_scripts(folder: &Path) -> Vec<String> {
    let mut names = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            e.file_name()
                .to_str()?
                .strip_suffix(".spec.ts")
                .map(str::to_owned)
        })
        .filter(|n| crate::mappings::simple_name(n))
        .collect::<Vec<_>>();
    names.sort();
    names
}
/// v7.8 ticket 15: run `action` in `folder` through `show` (window, folder, argv). It needs
/// npx and Playwright installed in the folder (so npx never fetches it); a script must exist.
pub fn playwright(
    action: &Playwright,
    folder: &Path,
    installed: impl Fn(&str) -> bool,
    show: impl FnOnce(&str, &str, &[&str]) -> Result<String>,
) -> Result<String> {
    if !installed("npx") || !folder.join("node_modules/.bin/playwright").is_file() {
        return Err(format!(
            "{}: unavailable: install Playwright (npm init playwright) in {}",
            action.label(),
            folder.display()
        )
        .into());
    }
    if let Playwright::Script(name) = action
        && !folder.join(format!("{name}.spec.ts")).is_file()
    {
        return Err(format!(
            "{}: no {name}.spec.ts in {}",
            action.label(),
            folder.display()
        )
        .into());
    }
    let argv = action.argv();
    let argv = argv.iter().map(String::as_str).collect::<Vec<_>>();
    show("playwright", &folder.to_string_lossy(), &argv)?;
    Ok(format!("{}: started in the vibe terminal", action.label()))
}

/// v7.8 ticket 14: an http(s) URL on one line, at most 2048 characters.
pub fn web_url(url: &str) -> bool {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"));
    rest.is_some_and(|host| !host.is_empty() && !host.starts_with('/'))
        && url.len() <= 2048
        && !url.chars().any(|c| c.is_whitespace() || c.is_control())
}
/// v7.8 ticket 14: a browser's keys, tapped only while that browser is the focused app;
/// another app focused sends nothing; an unknown focus sends nothing and says so.
pub fn browser_keys(
    browser: Browser,
    what: &BrowserDo,
    focused: Result<Option<String>>,
    tap: &dyn Fn(Vec<crate::key::Key>) -> Result<()>,
) -> Result<String> {
    let keys = browser.keys(what).ok_or_else(|| {
        format!(
            "{}: {} has no shortcut for it",
            what.label(),
            browser.name()
        )
    })?;
    let focused = focused
        .map_err(|_| format!("{}: focused app unavailable; nothing sent", browser.name()))?;
    if !focused.is_some_and(|id| browser.ids().contains(&id.as_str())) {
        return Ok(format!("{} isn't focused; nothing sent", browser.name()));
    }
    tap(keys
        .iter()
        .map(|k| crate::keyboard::key_code(k))
        .collect::<Result<_>>()?)?;
    Ok(format!("{}: {}", browser.name(), what.label()))
}

/// v7.8 ticket 12: GNOME Settings panels `gnome-control-center <panel>` opens; the names its
/// installed panels have on Fedora 44 (`/usr/share/applications/gnome-*-panel.desktop`).
pub const SETTINGS_PANELS: [&str; 27] = [
    "about",
    "applications",
    "background",
    "bluetooth",
    "color",
    "datetime",
    "display",
    "keyboard",
    "mouse",
    "multitasking",
    "network",
    "notifications",
    "online-accounts",
    "power",
    "printers",
    "privacy",
    "region",
    "search",
    "sharing",
    "sound",
    "system",
    "universal-access",
    "users",
    "wacom",
    "wellbeing",
    "wifi",
    "wwan",
];
/// v7.8 ticket 12: the Fedora System actions. Each runs one fixed program with fixed single
/// arguments (the panel is one of `SETTINGS_PANELS`), never through a shell.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum System {
    Lock,
    Suspend,
    /// v7.9 ticket 241: GNOME's own power-off, restart and log-out confirmations.
    ShutDown,
    Restart,
    LogOut,
    Screenshot,
    DoNotDisturb(bool),
    NightLight(bool),
    DarkStyle(bool),
    WiFi(bool),
    Bluetooth(bool),
    EmptyTrash,
    Settings(String),
    /// v7.8 ticket 13: connect (true) or disconnect a paired device by its address.
    BluetoothDevice {
        address: String,
        connect: bool,
    },
    /// v7.8 ticket 13: the Xbox controller's Bluetooth disconnect (it then turns itself off);
    /// over USB unavailable. Held 1 second.
    ControllerOff,
}
/// v7.8 ticket 13: a Bluetooth address as `XX:XX:XX:XX:XX:XX` (hex, upper case kept as given).
pub fn bluetooth_address(text: &str) -> bool {
    let parts = text.split(':').collect::<Vec<_>>();
    parts.len() == 6
        && parts
            .iter()
            .all(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_hexdigit()))
}
impl System {
    /// Every action but the panel (its rows follow these in Configure).
    pub const FIXED: [System; 16] = [
        Self::Lock,
        Self::Suspend,
        Self::ShutDown,
        Self::Restart,
        Self::LogOut,
        Self::Screenshot,
        Self::DoNotDisturb(true),
        Self::DoNotDisturb(false),
        Self::NightLight(true),
        Self::NightLight(false),
        Self::DarkStyle(true),
        Self::DarkStyle(false),
        Self::WiFi(true),
        Self::WiFi(false),
        Self::Bluetooth(true),
        Self::Bluetooth(false),
    ];
    pub(crate) fn on(on: bool) -> &'static str {
        if on { "on" } else { "off" }
    }
    /// The config word after `system:`.
    pub fn word(&self) -> String {
        match self {
            Self::Lock => "lock".into(),
            Self::Suspend => "suspend".into(),
            Self::ShutDown => "shut-down".into(),
            Self::Restart => "restart".into(),
            Self::LogOut => "log-out".into(),
            Self::Screenshot => "screenshot".into(),
            Self::DoNotDisturb(on) => format!("do-not-disturb-{}", Self::on(*on)),
            Self::NightLight(on) => format!("night-light-{}", Self::on(*on)),
            Self::DarkStyle(on) => format!("dark-style-{}", Self::on(*on)),
            Self::WiFi(on) => format!("wifi-{}", Self::on(*on)),
            Self::Bluetooth(on) => format!("bluetooth-{}", Self::on(*on)),
            Self::EmptyTrash => "empty-trash".into(),
            Self::Settings(panel) => format!("settings-{panel}"),
            Self::BluetoothDevice { address, connect } => {
                format!(
                    "bluetooth-{}-{address}",
                    if *connect { "connect" } else { "disconnect" }
                )
            }
            Self::ControllerOff => "controller-off".into(),
        }
    }
    pub fn parse(word: &str) -> Result<Self> {
        for (prefix, connect) in [
            ("bluetooth-connect-", true),
            ("bluetooth-disconnect-", false),
        ] {
            if let Some(address) = word.strip_prefix(prefix) {
                if !bluetooth_address(address) {
                    return Err(format!(
                        "{address:?} isn't a Bluetooth address (XX:XX:XX:XX:XX:XX)"
                    )
                    .into());
                }
                let address = address.into();
                return Ok(Self::BluetoothDevice { address, connect });
            }
        }
        if word == "controller-off" {
            return Ok(Self::ControllerOff);
        }
        if let Some(panel) = word.strip_prefix("settings-") {
            return match SETTINGS_PANELS.contains(&panel) {
                true => Ok(Self::Settings(panel.into())),
                false => Err(format!("unknown GNOME Settings panel {panel:?}").into()),
            };
        }
        Self::FIXED
            .into_iter()
            .chain([Self::EmptyTrash])
            .find(|s| s.word() == word)
            .ok_or_else(|| format!("unknown Fedora System action {word:?}").into())
    }
    pub fn label(&self) -> String {
        let on = |on: bool| if on { "on" } else { "off" };
        match self {
            Self::Lock => "Lock screen".into(),
            Self::Suspend => "Suspend (hold 1 second)".into(),
            Self::ShutDown => "Shut down (hold 1 second, then confirm)".into(),
            Self::Restart => "Restart (hold 1 second, then confirm)".into(),
            Self::LogOut => "Log out (hold 1 second, then confirm)".into(),
            Self::Screenshot => "Screenshot (the Print key)".into(),
            Self::DoNotDisturb(o) => format!("Do Not Disturb {}", on(*o)),
            Self::NightLight(o) => format!("Night light {}", on(*o)),
            Self::DarkStyle(o) => format!("Dark style {}", on(*o)),
            Self::WiFi(o) => format!("Wi-Fi {}", on(*o)),
            Self::Bluetooth(o) => format!("Bluetooth {}", on(*o)),
            Self::EmptyTrash => "Empty trash (hold 1 second)".into(),
            Self::Settings(panel) => format!("Open Settings: {panel}"),
            Self::BluetoothDevice { address, connect } => {
                format!(
                    "Bluetooth {} {address}",
                    if *connect { "connect" } else { "disconnect" }
                )
            }
            Self::ControllerOff => "Turn off Xbox controller (Bluetooth, hold 1 second)".into(),
        }
    }
    /// Risky: fires only after a one-second hold (suspend).
    pub fn risky(&self) -> bool {
        // v7.9 ticket 79: Empty trash too (the user's choice).
        matches!(
            self,
            Self::Suspend
                | Self::ShutDown
                | Self::Restart
                | Self::LogOut
                | Self::ControllerOff
                | Self::EmptyTrash
        )
    }
    /// The program and its single arguments; None for the screenshot (a key, not a program).
    pub fn command(&self) -> Option<(&'static str, Vec<String>)> {
        crate::system::desktop::system_command(self)
    }
}
/// v7.8 ticket 12: a Fedora System action through `run` (program, arguments) or, for the
/// screenshot, one tap of the Print key. A program not on PATH is unavailable, named.
pub fn system(
    action: &System,
    installed: impl Fn(&str) -> bool,
    mut run: impl FnMut(&str, &[String]) -> Result<String>,
    tap: &dyn Fn(Vec<crate::key::Key>) -> Result<()>,
) -> Result<String> {
    system_at(
        action,
        Path::new(crate::system::SYS),
        installed,
        &mut run,
        tap,
    )
}
/// [`system`] with sysfs at `sys` (tests pass a fixture for the controller's address).
pub fn system_at(
    action: &System,
    sys: &Path,
    installed: impl Fn(&str) -> bool,
    run: &mut dyn FnMut(&str, &[String]) -> Result<String>,
    tap: &dyn Fn(Vec<crate::key::Key>) -> Result<()>,
) -> Result<String> {
    let Some((program, mut args)) = action.command() else {
        tap(vec![crate::key::Key::KEY_SYSRQ])?;
        return Ok("Screenshot: Print key sent".into());
    };
    if *action == System::ControllerOff {
        args.push(controller_address(sys)?);
    }
    if !installed(program) {
        return Err(format!("{}: unavailable: {program} isn't installed", action.label()).into());
    }
    let done = match action {
        System::Lock => crate::system::lock::lock_screen(run),
        _ => run(program, &args).map(|_| "done".into()),
    }
    .map_err(|e| format!("{}: process: {e}", action.label()))?;
    Ok(format!("{}: {done}", action.label()))
}
/// Whether `program` is on this process's PATH.
pub fn on_path(program: &str) -> bool {
    crate::mappings::executable_on_path(&crate::mappings::path_var(), program)
}
impl Action {
    /// v9 ticket 181: it puts an app in front (a go to, or a launcher), so the keys after it in
    /// a sequence are for that app.
    fn moves_front(&self) -> bool {
        matches!(
            self,
            Self::OrcaJump { .. }
                | Self::T3Thread(_)
                | Self::HerdrFocus(_)
                | Self::HerdrWindow(_)
                | Self::TmuxJump(_)
                | Self::RexAttach(_)
                | Self::NewChat { .. }
                | Self::CodexChat(_)
                | Self::Application(_)
                | Self::AppToggle { .. }
                | Self::AppToggleQuit(_)
                | Self::OpenVibeConsole
                | Self::WhatNeedsMe
                | Self::Playwright(_)
                | Self::System(
                    System::Settings(_)
                        | System::Screenshot
                        | System::ShutDown
                        | System::Restart
                        | System::LogOut
                )
                | Self::Browser {
                    what: BrowserDo::OpenUrl(_),
                    ..
                }
        )
    }
    /// v7.8 ticket 17: a one-per-press sequence as the prompt-sequence machinery runs it: each
    /// step its own one-step sequence (so any step kind runs as it does at once).
    pub fn per_press(steps: &[Step]) -> Vec<Action> {
        steps
            .iter()
            .map(|step| Self::Sequence(vec![step.clone()]))
            .collect()
    }
    /// v7.8 tickets 12, 16: fires only after a one-second hold: suspend, turning the
    /// controller off, and a sequence holding one of them.
    pub fn must_hold(&self) -> bool {
        match self {
            // v7.9 ticket 79, the user's choice (30 Nov 2026): every command and an app that
            // closes on its second press are held as controls.
            Self::Command { .. } | Self::AppToggle { close: true, .. } => true,
            Self::Sequence(steps) | Self::PressSequence(steps) => steps
                .iter()
                .any(|step| matches!(step, Step::Do(action) if action.holds_sequence())),
            action => action.holds_sequence(),
        }
    }
    /// A step that makes its sequence held too: Suspend, Shut down, Restart, Log out,
    /// Controller off, Empty trash and the
    /// two ready-made updates (v7.9 ticket 82). Other commands as steps stay opt-in (ticket 79).
    pub fn holds_sequence(&self) -> bool {
        match self {
            Self::System(system) => system.risky(),
            Self::Command { line, .. } => UPDATES.iter().any(|(l, _)| l == line),
            _ => false,
        }
    }
    pub fn flow(&self) -> bool {
        *self == Self::Flow
    }
    /// How a mapping with this action behaves: Hold to talk (v7.9 ticket 33) is held while
    /// its control is; every other action fires on the press (Trigger).
    pub fn behavior(&self) -> crate::mappings::Behavior {
        match self {
            Self::HoldToTalk | Self::OpenWhisprAssistant | Self::TellAgent { .. } => {
                crate::mappings::Behavior::Hold
            }
            _ => crate::mappings::Behavior::Trigger,
        }
    }
    /// Agents this action sends to or starts (for clearing their finished state).
    pub fn agents(&self) -> Vec<&str> {
        match self {
            Self::TellAgent { agent, .. } | Self::DictatedPrompt { agent, .. } => vec![agent],
            Self::Prompt {
                target: Target::Agent(name),
                ..
            }
            | Self::PromptOwn {
                target: Target::Agent(name),
                ..
            } => vec![name],
            Self::Sequence(steps) | Self::PressSequence(steps) => steps
                .iter()
                .flat_map(|step| match step {
                    Step::Agent(name) => vec![name.as_str()],
                    Step::Do(action) => action.agents(),
                    _ => Vec::new(),
                })
                .collect(),
            Self::PromptSequence(steps) => steps.iter().flat_map(Action::agents).collect(),
            Self::Choice(choices) => choices.iter().flat_map(Self::agents).collect(),
            Self::AgentKnob { agent, .. } => vec![agent],
            _ => Vec::new(),
        }
    }
    /// Actions with state the live pane can observe (tickets 09–10): a tmux window or agent,
    /// a queued sequence, an app's windows, or Flow's process. Shortcuts, focused-window
    /// pastes, audio steps and knob dials have none.
    pub fn observable(&self) -> bool {
        matches!(
            self,
            Self::Command { .. }
                | Self::Prompt {
                    target: Target::Agent(_),
                    ..
                }
                | Self::Sequence(_)
                | Self::Application(_)
                | Self::AppToggle { .. }
                | Self::Flow
        )
    }
    /// Saved prompt files this action sends, including choice zones and sequence steps.
    pub fn prompt_files(&self) -> Vec<&str> {
        match self {
            Self::Prompt { file, .. }
            | Self::PromptOwn { file, .. }
            | Self::NewChat { file, .. } => vec![file],
            Self::Choice(choices) | Self::PromptSequence(choices) => {
                choices.iter().flat_map(Self::prompt_files).collect()
            }
            Self::Sequence(steps) | Self::PressSequence(steps) => steps
                .iter()
                .flat_map(|step| match step {
                    Step::Do(action) => action.prompt_files(),
                    _ => Vec::new(),
                })
                .collect(),
            _ => Vec::new(),
        }
    }
    /// The names [`Self::prompt_files`] lists, to rename them (v9 ticket 10).
    pub(crate) fn prompt_files_mut(&mut self) -> Vec<&mut String> {
        match self {
            Self::Prompt { file, .. }
            | Self::PromptOwn { file, .. }
            | Self::NewChat { file, .. } => vec![file],
            Self::Choice(choices) | Self::PromptSequence(choices) => {
                (choices.iter_mut().flat_map(Self::prompt_files_mut)).collect()
            }
            Self::Sequence(steps) | Self::PressSequence(steps) => (steps.iter_mut())
                .flat_map(|step| match step {
                    Step::Do(action) => action.prompt_files_mut(),
                    _ => Vec::new(),
                })
                .collect(),
            _ => Vec::new(),
        }
    }
    /// v9 ticket 17: whether it goes to a project's agent, which the session picks when it is pressed.
    pub fn to_project(&self) -> bool {
        match self {
            Self::Project(ProjectDo::Handoff(_)) => true,
            Self::Prompt { target, .. } | Self::PromptOwn { target, .. } => {
                *target == Target::Project
            }
            Self::Sequence(steps) => {
                (steps.iter()).any(|step| matches!(step, Step::Do(action) if action.to_project()))
            }
            _ => false,
        }
    }
    /// The same, going to `agent`.
    pub fn on_project(mut self, agent: &str) -> Self {
        let to = || Target::Agent(agent.into());
        match &mut self {
            Self::Project(ProjectDo::Handoff(_)) => {
                return Self::PromptOwn {
                    file: HANDOFF.into(),
                    target: to(),
                    enter: true,
                    text: HANDOFF_TEXT.into(),
                };
            }
            Self::Prompt { target, .. } | Self::PromptOwn { target, .. }
                if *target == Target::Project =>
            {
                *target = to();
            }
            Self::Sequence(steps) => {
                for step in steps {
                    if let Step::Do(action) = step {
                        *action = action.clone().on_project(agent);
                    }
                }
            }
            _ => {}
        }
        self
    }
    /// Whether a press of this one sent `sent`, whichever agent of the project it went to.
    pub fn sent_as(&self, sent: &Self) -> bool {
        self == sent
            || self.to_project()
                && (sent.agents().iter()).any(|a| self.clone().on_project(a) == *sent)
    }
    /// The projects it starts or asks for a handoff note, by name.
    pub fn projects(&self) -> Vec<&str> {
        match self {
            Self::Project(action) => action.project().into_iter().collect(),
            Self::Choice(choices) => choices.iter().flat_map(Self::projects).collect(),
            Self::Sequence(steps) | Self::PressSequence(steps) => (steps.iter())
                .filter_map(|step| match step {
                    Step::Do(action) => Some(action.projects()),
                    _ => None,
                })
                .flatten()
                .collect(),
            _ => Vec::new(),
        }
    }
    pub(crate) fn projects_mut(&mut self) -> Vec<&mut String> {
        match self {
            Self::Project(ProjectDo::Start(name) | ProjectDo::Handoff(name)) => vec![name],
            Self::Choice(choices) => choices.iter_mut().flat_map(Self::projects_mut).collect(),
            Self::Sequence(steps) | Self::PressSequence(steps) => (steps.iter_mut())
                .filter_map(|step| match step {
                    Step::Do(action) => Some(action.projects_mut()),
                    _ => None,
                })
                .flatten()
                .collect(),
            _ => Vec::new(),
        }
    }
    /// The tmux windows it goes to.
    pub fn tmux_jumps(&self) -> Vec<&str> {
        match self {
            Self::TmuxJump(window) => vec![window],
            Self::Sequence(steps) | Self::PressSequence(steps) => (steps.iter())
                .filter_map(|step| match step {
                    Step::Do(Self::TmuxJump(window)) => Some(window.as_str()),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        }
    }
    /// The agents in Rex it opens (v9 ticket 166).
    pub fn rex_jumps(&self) -> Vec<String> {
        (self.clone().rex_jumps_mut().into_iter())
            .map(std::mem::take)
            .collect()
    }
    /// The same, to rename them.
    pub(crate) fn rex_jumps_mut(&mut self) -> Vec<&mut String> {
        match self {
            Self::RexAttach(name) => vec![name],
            Self::Sequence(steps) | Self::PressSequence(steps) => (steps.iter_mut())
                .filter_map(|step| match step {
                    Step::Do(Self::RexAttach(name)) => Some(name),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        }
    }
    /// The agents its Orca jumps name (`@name`): v9 ticket 104.
    pub fn orca_jumps(&self) -> Vec<String> {
        (self.clone().orca_jumps_mut().into_iter())
            .filter_map(|agent| Some(agent.strip_prefix('@')?.to_owned()))
            .collect()
    }
    pub(crate) fn orca_jumps_mut(&mut self) -> Vec<&mut String> {
        match self {
            Self::OrcaJump { agent, .. } if agent.starts_with('@') => vec![agent],
            Self::Sequence(steps) | Self::PressSequence(steps) => (steps.iter_mut())
                .filter_map(|step| match step {
                    Step::Do(jump @ Self::OrcaJump { .. }) => Some(jump.orca_jumps_mut()),
                    _ => None,
                })
                .flatten()
                .collect(),
            _ => Vec::new(),
        }
    }
    /// The one agent this action itself sends to, dictates to or sets (v9 ticket 105); those in
    /// its steps and zones are their own.
    pub(crate) fn own_agent_mut(&mut self) -> Option<&mut String> {
        match self {
            Self::TellAgent { agent, .. }
            | Self::DictatedPrompt { agent, .. }
            | Self::AgentKnob { agent, .. }
            | Self::Prompt {
                target: Target::Agent(agent),
                ..
            }
            | Self::PromptOwn {
                target: Target::Agent(agent),
                ..
            } => Some(agent),
            _ => None,
        }
    }
    /// `change` on this action, then on each one in its zones and steps.
    pub(crate) fn each_mut(&mut self, change: &mut dyn FnMut(&mut Self)) {
        change(self);
        match self {
            Self::Choice(inner) | Self::PromptSequence(inner) => {
                inner.iter_mut().for_each(|action| action.each_mut(change));
            }
            Self::Sequence(steps) | Self::PressSequence(steps) => {
                for step in steps {
                    if let Step::Do(action) = step {
                        action.each_mut(change);
                    }
                }
            }
            _ => {}
        }
    }
    /// v9 ticket 98: the texts sequence steps keep of their own ([`Self::PromptOwn`]).
    pub fn own_prompt_texts(&self) -> Vec<&str> {
        match self {
            Self::PromptOwn { text, .. } => vec![text],
            Self::Choice(choices) | Self::PromptSequence(choices) => {
                choices.iter().flat_map(Self::own_prompt_texts).collect()
            }
            Self::Sequence(steps) | Self::PressSequence(steps) => steps
                .iter()
                .flat_map(|step| match step {
                    Step::Do(action) => action.own_prompt_texts(),
                    _ => Vec::new(),
                })
                .collect(),
            _ => Vec::new(),
        }
    }
    /// (command line, directory) of each tmux command this action runs, sequence steps included.
    /// An app's new session has a directory and no line.
    pub fn commands(&self) -> Vec<(&str, &str)> {
        match self {
            Self::Command { line, dir, .. } => vec![(line, dir)],
            Self::NewChat { dir, .. } => vec![("", dir)],
            Self::Sequence(steps) | Self::PressSequence(steps) => steps
                .iter()
                .flat_map(|step| match step {
                    Step::Do(action) => action.commands(),
                    _ => Vec::new(),
                })
                .collect(),
            _ => Vec::new(),
        }
    }
    /// Knob actions driven by absolute position rather than pulses.
    pub fn dial(&self) -> bool {
        matches!(
            self,
            Self::Choice(_) | Self::Value { .. } | Self::AgentKnob { .. }
        )
    }
    pub fn audio(&self) -> bool {
        matches!(
            self,
            Self::Volume { .. } | Self::OutputMute | Self::MicrophoneMute
        )
    }
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::Sequence(steps) | Self::PressSequence(steps)
                if steps.is_empty() || steps.len() > MAX_SEQUENCE_STEPS =>
            {
                Err("a sequence needs 1–32 steps".into())
            }
            Self::Sequence(steps) | Self::PressSequence(steps) => {
                steps.iter().try_for_each(Step::validate)
            }
            Self::OrcaKeys(steps)
                if steps.is_empty()
                    || steps.len() > 32
                    || steps.iter().any(|s| !matches!(s, Step::Keys(_) | Step::Wait(_))) =>
            {
                Err("Orca keys need 1–32 key and wait steps".into())
            }
            Self::OrcaKeys(steps) => steps.iter().try_for_each(Step::validate),
            Self::Choice(choices)
                if !(2..=16).contains(&choices.len())
                    || choices.iter().any(|c| !matches!(c, Self::Prompt { .. })) =>
            {
                Err("a choice knob needs 2–16 prompts".into())
            }
            Self::Choice(choices) => choices.iter().try_for_each(Self::validate),
            Self::AgentKnob { agent, .. } if !crate::mappings::simple_name(agent) => {
                Err("an agent knob's agent must be a simple name".into())
            }
            Self::AgentKnob { slash, choices, .. } if slash == "effort" => {
                if choices.iter().map(String::as_str).ne(EFFORTS) {
                    return Err(format!("an Effort knob's zones are {}", EFFORTS.join(", ")).into());
                }
                Ok(())
            }
            Self::AgentKnob { slash, choices, .. } if slash == "model" => {
                if !(2..=16).contains(&choices.len()) {
                    return Err("a Model knob needs 2–16 model names".into());
                }
                match choices.iter().find(|c| !model_name(c)) {
                    Some(bad) => Err(format!(
                        "model name {bad:?}: use 1–64 letters, digits, -, ., [ and ]"
                    )
                    .into()),
                    None => Ok(()),
                }
            }
            Self::AgentKnob { .. } => Err("an agent knob sends /effort or /model".into()),
            Self::Value {
                path,
                min,
                max,
                decimals,
            } if !Path::new(path).is_absolute()
                || path.ends_with('/')
                || path.len() > 4096
                || path.chars().any(char::is_control)
                || *decimals > 6
                || min >= max
                || min.abs() > 1_000_000_000_000
                || max.abs() > 1_000_000_000_000 =>
            {
                Err("value knob needs an absolute file path, min < max, and 0–6 decimals".into())
            }
            Self::TellAgent { agent, .. } if !crate::mappings::simple_name(agent) => {
                Err("Tell an agent needs a simple agent name".into())
            }
            Self::DictatedPrompt { .. } => Err("dictated text cannot be saved".into()),
            Self::CloseAgent { .. } => Err("closing an agent cannot be saved".into()),
            Self::SettleAgent { .. } => Err("settling a thread cannot be saved".into()),
            Self::PromptOwn { text, .. }
                if text.trim().is_empty() || text.len() > MAX_STEP_TEXT =>
            {
                Err("a sequence's own prompt text must be 1 byte to 64 KiB, not blank".into())
            }
            Self::Prompt { file, target, .. } | Self::PromptOwn { file, target, .. }
                if !crate::mappings::simple_name(file)
                    || matches!(target, Target::Agent(a) if !crate::mappings::simple_name(a)) =>
            {
                Err("prompt file and agent must be simple names".into())
            }
            // A directory may start with a `${NAME}` user variable; saving checks it expands
            // to an absolute path.
            Self::Command { window, dir, line }
                if !crate::mappings::simple_name(window)
                    || !(Path::new(dir).is_absolute() || dir.starts_with("${"))
                    || dir.contains(':')
                    || dir.len() > 4096
                    || dir.chars().any(char::is_control)
                    || line.trim().is_empty()
                    || line.len() > 4096
                    || line.chars().any(char::is_control) =>
            {
                Err("command must be one nonempty line without control characters, run in an absolute directory without ':'".into())
            }
            Self::NewChat { file, dir, .. } => {
                if !crate::mappings::simple_name(file) {
                    return Err("prompt file must be a simple name".into());
                }
                crate::mappings::directory_syntax(dir)?;
                match Path::new(dir).is_absolute() || dir.starts_with("${") {
                    true => Ok(()),
                    false => Err("the session's folder must be an absolute path".into()),
                }
            }
            Self::CodexChat(id) if !crate::chat_apps::valid_chat(id) => {
                Err("a Codex chat is its ID, as in codex://threads/<ID>".into())
            }
            Self::PromptSequence(steps)
                if steps.is_empty()
                    || steps.len() > 999
                    || steps
                        .iter()
                        .any(|s| !matches!(s, Self::Prompt { .. } | Self::PromptOwn { .. })) =>
            {
                Err("a prompt sequence needs 1–999 prompt steps".into())
            }
            Self::PromptSequence(steps) => steps.iter().try_for_each(Self::validate),
            Self::Project(what)
                if (what.project()).is_some_and(|p| !crate::mappings::simple_name(p)) =>
            {
                Err(crate::projects::NAME_RULE.into())
            }
            Self::Password { name, .. } if !crate::mappings::simple_name(name) => {
                Err("a saved password's name is letters, digits, ., - and _".into())
            }
            Self::TmuxJump(window) if !crate::mappings::simple_name(window) => {
                Err("a tmux agent's window is a simple name (letters, digits, -, _ and .)".into())
            }
            // herdr's own rule for agent names: [a-z][a-z0-9_-]{0,31}.
            Self::RexAttach(name) if !crate::mappings::simple_name(name) => {
                Err("a Rex agent's name is a simple name (letters, digits, -, _ and .)".into())
            }
            Self::HerdrFocus(name)
                if !name.starts_with(|c: char| c.is_ascii_lowercase())
                    || name.len() > 32
                    || !name.bytes().all(|b| {
                        b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-'
                    }) =>
            {
                Err("herdr agent names are lowercase letters, digits, _ and -".into())
            }
            Self::HerdrWindow(word)
                if !crate::herdr::WINDOW.iter().any(|(w, ..)| w == word) =>
            {
                Err(format!("unknown herdr command {word:?}").into())
            }
            Self::T3(command)
                if command.is_empty()
                    || command.len() > 64
                    || !command
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'.') =>
            {
                Err("T3 command must be a name like chat.new".into())
            }
            Self::OrcaJump { agent, folder, pane }
                if !crate::mappings::simple_name(agent.strip_prefix('@').unwrap_or(agent))
                    || !Path::new(folder).is_absolute()
                    || folder.len() > 4096
                    || folder.chars().any(char::is_control)
                    || pane.as_deref().is_some_and(|p| !crate::status::valid_pane(p)) =>
            {
                Err("Orca jump needs an agent name and an absolute folder".into())
            }
            Self::Application(path)
            | Self::AppToggle { path, .. }
            | Self::AppToggleQuit(path)
            | Self::AppQuit(path)
                if !Path::new(path).is_absolute()
                    || !path.ends_with(".desktop")
                    || path.chars().any(char::is_control)
                    || path.len() > 4096 =>
            {
                Err("invalid installed desktop entry path".into())
            }
            Self::Volume { step, .. } if !(1..=100).contains(step) => {
                Err("volume step must be 1..100 percent".into())
            }
            _ => Ok(()),
        }
    }
    pub fn encode(&self) -> String {
        match self {
            Self::Shortcut => "shortcut".into(),
            Self::AgentKnob {
                agent,
                slash,
                choices,
            } => format!("agent-knob:{slash}:{agent}:{}", choices.join(",")),
            Self::Choice(choices) => format!(
                "choice:{}",
                choices
                    .iter()
                    .map(Action::encode)
                    .collect::<Vec<_>>()
                    .join(&STEP_SEPARATOR.to_string())
            ),
            Self::Value {
                path,
                min,
                max,
                decimals,
            } => format!("value:{decimals}:{min}:{max}:{path}"),
            Self::OrcaKeys(steps) => format!(
                "orca-keys:{}",
                steps
                    .iter()
                    .map(Step::encode)
                    .collect::<Vec<_>>()
                    .join(&STEP_SEPARATOR.to_string())
            ),
            Self::Sequence(steps) | Self::PressSequence(steps) => format!(
                "{}:{}",
                match self {
                    Self::PressSequence(_) => "sequence-per-press",
                    _ => "sequence",
                },
                steps
                    .iter()
                    .map(Step::encode)
                    .collect::<Vec<_>>()
                    .join(&STEP_SEPARATOR.to_string())
            ),
            Self::Prompt {
                file,
                target,
                enter,
            } => format!(
                "prompt:{file}:{}:{}",
                target.encode(),
                if *enter { "enter" } else { "paste" }
            ),
            // The text as hex: its lines, tabs and colons can't break the config line.
            Self::PromptOwn {
                file,
                target,
                enter,
                text,
            } => format!(
                "prompt-own:{file}:{}:{}:{}",
                target.encode(),
                if *enter { "enter" } else { "paste" },
                text.bytes().map(|b| format!("{b:02x}")).collect::<String>()
            ),
            Self::Command { window, dir, line } => format!("command:{window}:{dir}:{line}"),
            Self::Application(path) => format!("app:{path}"),
            Self::AppToggle { path, close } => format!(
                "app-toggle:{}:{path}",
                if *close { "close" } else { "minimize" }
            ),
            Self::Volume { up, step } => {
                format!("volume-{}:{step}", if *up { "up" } else { "down" })
            }
            Self::OutputMute => "output-mute".into(),
            Self::Media(media) => format!("media:{}", media.word()),
            Self::SoundCombo(name) => format!("sound-combo:{name}"),
            Self::System(system) => format!("system:{}", system.word()),
            Self::Browser { browser, what } => {
                format!("browser:{}:{}", browser.word(), what.word())
            }
            Self::Playwright(action) => format!("playwright:{}", action.word()),
            Self::Nothing => "nothing".into(),
            Self::SavedSequence(name) => format!("saved-sequence:{name}"),
            Self::MicrophoneMute => "microphone-mute".into(),
            Self::OrcaJump { agent, folder, .. } => format!("orca-jump:{agent}:{folder}"),
            Self::T3(command) => format!("t3:{command}"),
            Self::AppToggleQuit(path) => format!("app-toggle:minimize+hold-quit:{path}"),
            Self::AppQuit(path) => format!("app-quit:{path}"),
            Self::PromptSequence(steps) => format!(
                "prompts:{}",
                steps
                    .iter()
                    .map(Action::encode)
                    .collect::<Vec<_>>()
                    .join(&STEP_SEPARATOR.to_string())
            ),
            Self::HerdrFocus(name) => format!("herdr-focus:{name}"),
            Self::HerdrWindow(word) => format!("herdr:{word}"),
            Self::NewChat { app, file, dir } => format!("new-chat:{}:{file}:{dir}", app.word()),
            Self::CodexChat(id) => format!("codex-chat:{id}"),
            Self::T3Thread(name) => format!("t3-thread:{name}"),
            Self::RexAttach(name) => format!("rex-attach:{name}"),
            Self::TmuxJump(window) => format!("tmux-jump:{window}"),
            Self::Flow => "flow".into(),
            Self::HoldToTalk => "hold-to-talk".into(),
            Self::OpenWhisprAssistant => "openwhispr-assistant".into(),
            Self::TellAgent {
                agent,
                selection,
                review,
            } => {
                format!(
                    "tell-agent:{agent}:{}:{}",
                    u8::from(*selection),
                    u8::from(*review)
                )
            }
            Self::DictatedPrompt { .. } => "dictated-prompt".into(),
            Self::CloseAgent { .. } => "close-agent".into(),
            Self::SettleAgent { .. } => "settle-agent".into(),
            Self::Answer => "answer".into(),
            Self::OpenVibeConsole => "open-vibeconsole".into(),
            Self::WhatNeedsMe => "what-needs-me".into(),
            Self::Password { name, enter } => {
                format!("password:{name}{}", if *enter { ":enter" } else { "" })
            }
            Self::Project(ProjectDo::Start(name)) => format!("project:{name}"),
            Self::Project(ProjectDo::NeedsMe) => "needs-me:project".into(),
            Self::Project(ProjectDo::Handoff(name)) => format!("handoff:{name}"),
        }
    }
    pub fn parse(value: &str) -> Result<Self> {
        let action = match value {
            "shortcut" => Self::Shortcut,
            _ if value.starts_with("prompt:") => {
                let fields: Vec<_> = value.split(':').collect();
                let ["prompt", file, agent, mode] = fields.as_slice() else {
                    return Err("invalid prompt action".into());
                };
                let enter = match *mode {
                    "enter" => true,
                    "paste" => false,
                    _ => return Err("invalid prompt submit mode".into()),
                };
                Self::Prompt {
                    file: (*file).into(),
                    target: Target::parse(agent),
                    enter,
                }
            }
            _ if value.starts_with("prompt-own:") => {
                let fields: Vec<_> = value.split(':').collect();
                let ["prompt-own", file, agent, mode, hex] = fields.as_slice() else {
                    return Err("invalid sequence prompt step".into());
                };
                let bytes = (0..hex.len())
                    .step_by(2)
                    .map(|i| {
                        hex.get(i..i + 2)
                            .and_then(|h| u8::from_str_radix(h, 16).ok())
                    })
                    .collect::<Option<Vec<_>>>()
                    .filter(|_| hex.len() % 2 == 0)
                    .ok_or("invalid sequence prompt text")?;
                Self::PromptOwn {
                    file: (*file).into(),
                    target: Target::parse(agent),
                    enter: match *mode {
                        "enter" => true,
                        "paste" => false,
                        _ => return Err("invalid prompt submit mode".into()),
                    },
                    text: String::from_utf8(bytes)?,
                }
            }
            _ if value.starts_with("agent-knob:") => {
                let mut fields = value.splitn(4, ':').skip(1);
                let (Some(slash), Some(agent), Some(choices)) =
                    (fields.next(), fields.next(), fields.next())
                else {
                    return Err("invalid agent knob".into());
                };
                Self::AgentKnob {
                    agent: agent.into(),
                    slash: slash.into(),
                    choices: choices.split(',').map(String::from).collect(),
                }
            }
            _ if value.starts_with("choice:") => Self::Choice(
                value["choice:".len()..]
                    .split(STEP_SEPARATOR)
                    .map(Action::parse)
                    .collect::<Result<_>>()?,
            ),
            _ if value.starts_with("value:") => {
                let mut fields = value.splitn(5, ':').skip(1);
                let (Some(decimals), Some(min), Some(max), Some(path)) =
                    (fields.next(), fields.next(), fields.next(), fields.next())
                else {
                    return Err("invalid value knob action".into());
                };
                Self::Value {
                    path: path.into(),
                    min: min.parse()?,
                    max: max.parse()?,
                    decimals: decimals.parse()?,
                }
            }
            _ if value.starts_with("orca-keys:") => Self::OrcaKeys(
                value["orca-keys:".len()..]
                    .split(STEP_SEPARATOR)
                    .map(Step::parse)
                    .collect::<Result<_>>()?,
            ),
            _ if value.starts_with("sequence-per-press:") => Self::PressSequence(
                value["sequence-per-press:".len()..]
                    .split(STEP_SEPARATOR)
                    .map(Step::parse)
                    .collect::<Result<_>>()?,
            ),
            _ if value.starts_with("sequence:") => Self::Sequence(
                value["sequence:".len()..]
                    .split(STEP_SEPARATOR)
                    .map(Step::parse)
                    .collect::<Result<_>>()?,
            ),
            _ if value.starts_with("command:") => {
                let mut fields = value.splitn(4, ':').skip(1);
                let (Some(window), Some(dir), Some(line)) =
                    (fields.next(), fields.next(), fields.next())
                else {
                    return Err("invalid command action".into());
                };
                Self::Command {
                    window: window.into(),
                    dir: dir.into(),
                    line: line.into(),
                }
            }
            "output-mute" => Self::OutputMute,
            _ if value.starts_with("playwright:") => {
                Self::Playwright(Playwright::parse(&value["playwright:".len()..])?)
            }
            _ if value.starts_with("browser:") => {
                let rest = &value["browser:".len()..];
                let (browser, what) = rest.split_once(':').ok_or("invalid browser action")?;
                let browser = *Browser::ALL
                    .iter()
                    .find(|b| b.word() == browser)
                    .ok_or("browser must be firefox or chrome")?;
                let what = match what {
                    "new-tab" => BrowserDo::NewTab,
                    "reopen-tab" => BrowserDo::ReopenTab,
                    "next-tab" => BrowserDo::NextTab,
                    "previous-tab" => BrowserDo::PreviousTab,
                    "search-tabs" => BrowserDo::SearchTabs,
                    _ => match what.strip_prefix("open-url:") {
                        Some(url) if web_url(url) => BrowserDo::OpenUrl(url.into()),
                        Some(_) => return Err("a browser URL must be http(s), one line".into()),
                        None => return Err("unknown browser action".into()),
                    },
                };
                if what == BrowserDo::SearchTabs && browser.keys(&what).is_none() {
                    return Err(format!("{} has no tab search shortcut", browser.name()).into());
                }
                Self::Browser { browser, what }
            }
            _ if value.starts_with("system:") => {
                Self::System(System::parse(&value["system:".len()..])?)
            }
            _ if value.starts_with("media:") => Self::Media(
                *Media::ALL
                    .iter()
                    .find(|m| m.word() == &value["media:".len()..])
                    .ok_or("media action must be play-pause, next, previous or stop")?,
            ),
            "nothing" => Self::Nothing,
            "needs-me:project" => Self::Project(ProjectDo::NeedsMe),
            _ if value.starts_with("project:") => {
                Self::Project(ProjectDo::Start(value["project:".len()..].into()))
            }
            _ if value.starts_with("handoff:") => {
                Self::Project(ProjectDo::Handoff(value["handoff:".len()..].into()))
            }
            _ if value.starts_with("password:") => {
                let name = &value["password:".len()..];
                let (name, enter) = match name.strip_suffix(":enter") {
                    Some(name) => (name, true),
                    None => (name, false),
                };
                Self::Password {
                    name: name.into(),
                    enter,
                }
            }
            _ if value.starts_with("sound-combo:") => {
                let name = &value["sound-combo:".len()..];
                if !crate::mappings::simple_name(name) {
                    return Err("a sound combo's name is letters, digits, ., - and _".into());
                }
                Self::SoundCombo(name.into())
            }
            _ if value.starts_with("saved-sequence:") => {
                let name = &value["saved-sequence:".len()..];
                if !crate::mappings::simple_name(name) {
                    return Err("a saved sequence's name is letters, digits, - and _".into());
                }
                Self::SavedSequence(name.into())
            }
            "microphone-mute" => Self::MicrophoneMute,
            // Mappings saved before the merge used separate start and repair actions.
            "flow" | "flow-start" | "flow-repair" => Self::Flow,
            "hold-to-talk" => Self::HoldToTalk,
            "openwhispr-assistant" => Self::OpenWhisprAssistant,
            _ if value.starts_with("tell-agent:") => {
                let fields: Vec<_> = value.split(':').collect();
                let [
                    "tell-agent",
                    agent,
                    selection @ ("0" | "1"),
                    review @ ("0" | "1"),
                ] = fields.as_slice()
                else {
                    return Err("invalid Tell an agent action".into());
                };
                Self::TellAgent {
                    agent: (*agent).into(),
                    selection: *selection == "1",
                    review: *review == "1",
                }
            }
            "answer" => Self::Answer,
            "open-vibeconsole" => Self::OpenVibeConsole,
            "what-needs-me" => Self::WhatNeedsMe,
            _ if value.starts_with("app:") => Self::Application(value[4..].into()),
            _ if value.starts_with("app-toggle:minimize+hold-quit:") => {
                Self::AppToggleQuit(value["app-toggle:minimize+hold-quit:".len()..].into())
            }
            _ if value.starts_with("app-quit:") => Self::AppQuit(value["app-quit:".len()..].into()),
            _ if value.starts_with("app-toggle:") => {
                let (policy, path) = value["app-toggle:".len()..]
                    .split_once(':')
                    .ok_or("invalid app toggle")?;
                Self::AppToggle {
                    path: path.into(),
                    close: match policy {
                        "close" => true,
                        "minimize" => false,
                        _ => return Err("app toggle second press must be minimize or close".into()),
                    },
                }
            }
            _ if value.starts_with("t3:") => Self::T3(value["t3:".len()..].into()),
            _ if value.starts_with("prompts:") => Self::PromptSequence(
                value["prompts:".len()..]
                    .split(STEP_SEPARATOR)
                    .map(Action::parse)
                    .collect::<Result<_>>()?,
            ),
            _ if value.starts_with("herdr-focus:") => {
                Self::HerdrFocus(value["herdr-focus:".len()..].into())
            }
            _ if value.starts_with("herdr:") => Self::HerdrWindow(value["herdr:".len()..].into()),
            _ if value.starts_with("new-chat:") => {
                let mut fields = value.splitn(4, ':').skip(1);
                let (Some(app), Some(file), Some(dir)) = (
                    fields.next().and_then(ChatApp::parse),
                    fields.next(),
                    fields.next(),
                ) else {
                    return Err("invalid new session in an app".into());
                };
                Self::NewChat {
                    app,
                    file: file.into(),
                    dir: dir.into(),
                }
            }
            _ if value.starts_with("codex-chat:") => {
                Self::CodexChat(value["codex-chat:".len()..].into())
            }
            _ if value.starts_with("rex-attach:") => {
                Self::RexAttach(value["rex-attach:".len()..].into())
            }
            _ if value.starts_with("tmux-jump:") => {
                Self::TmuxJump(value["tmux-jump:".len()..].into())
            }
            _ if value.starts_with("orca-jump:") => {
                let (agent, folder) = value["orca-jump:".len()..]
                    .split_once(':')
                    .ok_or("invalid Orca jump")?;
                Self::OrcaJump {
                    agent: agent.into(),
                    folder: folder.into(),
                    pane: None,
                }
            }
            _ if value.starts_with("volume-up:") => Self::Volume {
                up: true,
                step: value[10..].parse()?,
            },
            _ if value.starts_with("volume-down:") => Self::Volume {
                up: false,
                step: value[12..].parse()?,
            },
            _ => return Err("unsupported action".into()),
        };
        action.validate()?;
        Ok(action)
    }
    pub fn description(&self) -> String {
        match self {
            Self::Prompt {
                file,
                target,
                enter,
            } => format!(
                "Prompt {file} → {}{}{}",
                target.description(),
                if *enter { " + Enter" } else { " (paste only)" },
                if matches!(target, Target::Focused { .. }) {
                    "; lands in whichever window has focus"
                } else {
                    ""
                }
            ),
            Self::PromptOwn {
                file,
                target,
                enter,
                ..
            } => format!(
                "Prompt {file} (Edited in this sequence) → {}{}",
                target.description(),
                if *enter { " + Enter" } else { " (paste only)" }
            ),
            Self::Command { window, dir, line } => {
                format!("Run `{line}` in {dir} (tmux window {window})")
            }
            Self::AgentKnob {
                agent,
                slash,
                choices,
            } => format!(
                "{} knob → {agent}: {}",
                if slash == "effort" { "Effort" } else { "Model" },
                choices.join(" | ")
            ),
            Self::Choice(choices) => format!(
                "Choice knob: {}",
                choices
                    .iter()
                    .map(Action::description)
                    .collect::<Vec<_>>()
                    .join(" | ")
            ),
            Self::Value {
                path,
                min,
                max,
                decimals,
            } => format!(
                "Value knob {}–{} → {path}",
                fixed(*min, *decimals),
                fixed(*max, *decimals)
            ),
            Self::OrcaKeys(steps) => format!(
                "Orca: {} (only while Orca is focused)",
                steps
                    .iter()
                    .filter(|s| !matches!(s, Step::Wait(_)))
                    .map(Step::description)
                    .collect::<Vec<_>>()
                    .join(" → ")
            ),
            Self::PressSequence(steps) => format!(
                "Sequence, one step per press: {}",
                steps
                    .iter()
                    .map(Step::description)
                    .collect::<Vec<_>>()
                    .join(" → ")
            ),
            Self::Sequence(steps) => format!(
                "Sequence: {}",
                steps
                    .iter()
                    .map(Step::description)
                    .collect::<Vec<_>>()
                    .join(" → ")
            ),
            Self::Application(path) => format!(
                "Launch {}",
                Path::new(path)
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
            ),
            Self::AppToggle { path, close } => format!(
                "Launch {}; pressed while focused it {}",
                Path::new(path)
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy(),
                if *close { "closes" } else { "minimizes" }
            ),
            Self::Volume { up, step } => format!(
                "Default output volume {} {step}% (100% limit)",
                if *up { "up" } else { "down" }
            ),
            Self::OutputMute => "Toggle default output mute".into(),
            Self::Media(media) => format!("Media key: {}", media.label()),
            Self::SoundCombo(name) => format!("Use sound combo {name}"),
            Self::System(system) => system.label(),
            Self::Browser { browser, what } => format!("{}: {}", browser.name(), what.label()),
            Self::Playwright(action) => action.label(),
            Self::Nothing => "No action (built-in default silenced)".into(),
            Self::SavedSequence(name) => format!("Saved prompt sequence {name} (one step per tap)"),
            Self::MicrophoneMute => "Toggle default microphone mute".into(),
            Self::OrcaJump { agent, folder, .. } => match agent.strip_prefix('@') {
                Some(name) => format!("Orca: jump to {name}"),
                None => format!("Orca: jump to {agent} in {folder}"),
            },
            Self::T3(command) => format!("T3 Code: {command}"),
            Self::AppToggleQuit(path) => format!(
                "{}: tap minimizes/restores, hold 1 s quits",
                desktop_id(path).unwrap_or_else(|| path.clone())
            ),
            Self::AppQuit(path) => {
                format!("Quit {}", desktop_id(path).unwrap_or_else(|| path.clone()))
            }
            Self::PromptSequence(steps) => format!(
                "Prompt sequence: {} steps, one per tap ({} first)",
                steps.len(),
                steps.first().map(Action::description).unwrap_or_default()
            ),
            Self::HerdrFocus(name) => format!("herdr: focus agent {name}"),
            Self::HerdrWindow(word) => (crate::herdr::WINDOW.iter())
                .find(|(w, ..)| w == word)
                .map_or_else(|| "herdr".into(), |(_, name, _)| format!("herdr: {name}")),
            Self::NewChat { app, file, dir } => {
                format!("{}: new session with prompt {file} in {dir}", app.name())
            }
            Self::CodexChat(id) => format!("Codex app: go back to chat {id}"),
            Self::T3Thread(name) => format!("T3 Code: open {name}'s thread"),
            Self::RexAttach(name) => format!("Rex: open {name} in a terminal"),
            Self::TmuxJump(window) => format!("tmux: go to agent {window}"),
            Self::Flow => "Start or repair Wispr Flow".into(),
            Self::HoldToTalk => "Hold to talk (dictation app)".into(),
            Self::OpenWhisprAssistant => "Tell an agent (OpenWhispr Voice Assistant)".into(),
            Self::TellAgent { agent, .. } => format!("Tell an agent ({agent})"),
            Self::DictatedPrompt { agent, .. } => format!("Dictation to {agent}"),
            Self::CloseAgent { agent, .. } => format!("Close {agent}"),
            Self::SettleAgent { agent } => format!("Settle {agent}'s thread"),
            Self::Answer => "Answer the waiting agent".into(),
            Self::OpenVibeConsole => "Open VibeConsole".into(),
            Self::WhatNeedsMe => "What needs me?".into(),
            Self::Password { name, enter } => format!(
                "Type the saved password {name}{}",
                if *enter { ", then Enter" } else { "" }
            ),
            Self::Project(what) => what.label(),
            Self::Shortcut => "Keyboard shortcut".into(),
        }
    }
}

/// How long a dispatched request may take.
pub(crate) const DISPATCH_LIMIT: Duration = Duration::from_secs(5);
/// v9 ticket 13: how long Orca may watch for a sent prompt to start a turn.
const TURN_START: Duration = Duration::from_secs(2);
// Only child dispatch requests are cancellable. Never kill the resulting application.
fn command(program: &str, args: &[String], cancelled: &impl Fn() -> bool) -> Result<String> {
    dispatch(crate::program(program), args, cancelled)
}

pub(crate) struct DispatchFailure {
    message: String,
    pub(crate) stdout: Vec<u8>,
}

impl std::fmt::Display for DispatchFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::fmt::Debug for DispatchFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(self, f)
    }
}

impl std::error::Error for DispatchFailure {}

pub(crate) fn dispatch(
    command: Command,
    args: &[String],
    cancelled: &impl Fn() -> bool,
) -> Result<String> {
    let data = dispatch_bytes(command, args, cancelled, 65536, DISPATCH_LIMIT)?;
    Ok(String::from_utf8_lossy(&data).trim().to_string())
}
/// `dispatch` for a launcher, its output thrown away: the app it starts inherits stdout and
/// stderr and outlives it, so with our pipes the app's next print would kill it (SIGPIPE).
pub(crate) fn dispatch_unpiped(
    mut command: Command,
    args: &[String],
    cancelled: &impl Fn() -> bool,
) -> Result<()> {
    let program = command.get_program().to_string_lossy().into_owned();
    if cancelled() {
        return Err("action cancelled before dispatch".into());
    }
    let mut child = command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let status = wait_dispatch(&mut child, &program, cancelled, DISPATCH_LIMIT, || Ok(()))?;
    if !status.success() {
        return Err(format!("{program}: {status}").into());
    }
    Ok(())
}
/// Waits for a dispatched child, running `poll` each turn and once after its exit. Cancelled,
/// past `time` or a failed `poll`: the child is killed.
fn wait_dispatch(
    child: &mut Child,
    program: &str,
    cancelled: &impl Fn() -> bool,
    time: Duration,
    mut poll: impl FnMut() -> Result<()>,
) -> Result<ExitStatus> {
    let started = Instant::now();
    let result = (|| loop {
        poll()?;
        if cancelled() {
            return Err(
                "action cancelled; completed application/audio effects are preserved".into(),
            );
        }
        if started.elapsed() > time {
            return Err(format!("{program} dispatch timed out").into());
        }
        if let Some(status) = child.try_wait()? {
            poll()?;
            return Ok(status);
        }
        thread::sleep(Duration::from_millis(20));
    })();
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}
/// `dispatch`'s output as it came, up to `limit` bytes (more is an error), within `time`.
pub(crate) fn dispatch_bytes(
    mut command: Command,
    args: &[String],
    cancelled: &impl Fn() -> bool,
    limit: usize,
    time: Duration,
) -> Result<Vec<u8>> {
    let program = command.get_program().to_string_lossy().into_owned();
    if cancelled() {
        return Err("action cancelled before dispatch".into());
    }
    let mut child = command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut out = child.stdout.take().unwrap();
    let mut err = child.stderr.take().unwrap();
    use crate::system::files::reads_never_wait;
    if let Err(error) = reads_never_wait(&out).and_then(|()| reads_never_wait(&err)) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(error.into());
    }
    let mut data = Vec::new();
    let mut errors = Vec::new();
    let drain = |reader: &mut dyn Read, data: &mut Vec<u8>| -> io::Result<()> {
        let mut bytes = [0; 4096];
        for _ in 0..16 {
            match reader.read(&mut bytes) {
                Ok(0) => break,
                Ok(n) => {
                    if data.len() + n > limit {
                        let error = "action output limit reached";
                        return Err(io::Error::new(io::ErrorKind::FileTooLarge, error));
                    }
                    data.extend_from_slice(&bytes[..n]);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) => return Err(e),
            }
        }
        Ok(())
    };
    let status = wait_dispatch(&mut child, &program, cancelled, time, || {
        drain(&mut out, &mut data)?;
        drain(&mut err, &mut errors)?;
        Ok(())
    })?;
    if !status.success() {
        return Err(DispatchFailure {
            message: format!(
                "{program}: {status}: {}",
                String::from_utf8_lossy(&errors).trim()
            ),
            stdout: data,
        }
        .into());
    }
    Ok(data)
}
pub fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|s| s.to_string()).collect()
}

/// Desktop ID of an installed entry path, as the catalog and GNOME derive it: the path below
/// its `applications/` directory with `/` turned into `-` (e.g. `kde4-foo.desktop`).
pub fn desktop_id(path: &str) -> Option<String> {
    let (_, below) = path.rsplit_once("/applications/")?;
    Some(below.replace('/', "-"))
}
/// An installed entry's icon file (v7 ticket 72): the `Icon=` of its `[Desktop Entry]`,
/// looked up in `theme`, then `hicolor`, under each icon root (or directly in a root such as
/// `/usr/share/pixmaps`). The file is parsed, never run; an absolute `Icon=` counts only
/// inside a root. None (no icon, missing or bad file) means: draw the stand-in tile.
pub fn app_icon(desktop: &Path, roots: &[PathBuf], theme: &str) -> Option<PathBuf> {
    let text = fs::read_to_string(desktop).ok()?;
    let icon = *entry_fields(&text).get("Icon")?;
    if icon.is_empty() || icon.chars().any(char::is_control) || icon.contains("..") {
        return None;
    }
    if icon.starts_with('/') {
        let path = PathBuf::from(icon);
        return (roots.iter().any(|r| path.starts_with(r)) && path.is_file()).then_some(path);
    }
    if icon.contains('/') {
        return None;
    }
    let sizes = [
        "scalable", "512x512", "256x256", "128x128", "96x96", "64x64", "48x48",
    ];
    roots.iter().find_map(|root| {
        let dirs = [theme, "hicolor"]
            .into_iter()
            .flat_map(|t| sizes.map(|s| root.join(t).join(s).join("apps")))
            .chain([root.clone()]);
        dirs.flat_map(|d| ["svg", "png"].map(|ext| d.join(format!("{icon}.{ext}"))))
            .find(|p| p.is_file())
    })
}

/// [`app_icon`] cached per desktop ID: the app asks once per launcher, not once per draw.
pub struct AppIcons {
    pub roots: Vec<PathBuf>,
    pub theme: String,
    cache: std::collections::HashMap<String, Option<PathBuf>>,
}

impl AppIcons {
    pub fn new(roots: Vec<PathBuf>, theme: &str) -> Self {
        Self {
            roots,
            theme: theme.into(),
            cache: Default::default(),
        }
    }
    pub fn get(&mut self, path: &str) -> Option<PathBuf> {
        let id = desktop_id(path)?;
        let (roots, theme) = (&self.roots, &self.theme);
        self.cache
            .entry(id)
            .or_insert_with(|| app_icon(Path::new(path), roots, theme))
            .clone()
    }
}

/// v7 ticket 98: whether Orca IDE is the focused app. No app focused is "not Orca"; a desktop
/// that can't tell is an error ("focused app unavailable"), never a guess.
pub fn orca_in_front(focused: Result<Option<String>>) -> Result<bool> {
    Ok(not_in_front("Orca", focused)?.is_none())
}
/// Why `app` (one of `AGENT_APPS`) gets no keys: it isn't the focused app. None: it is.
fn not_in_front(app: &str, focused: Result<Option<String>>) -> Result<Option<String>> {
    let front = focused?.is_some_and(|id| agent_app_id(&id) == Some(app));
    Ok((!front).then(|| format!("{app} isn't focused; nothing sent")))
}
const CODEX_APP: &str = "the Codex app";
const TMUX_TERMINAL: &str = "the terminal showing tmux agents";
const TERMINAL_OPENED: &str = "terminal opened on session vibe";
const NO_TMUX_APP: &str = "choose it in 3 Agents › My tmux agents are shown in";
/// v9 ticket 181: the Codex app's desktop IDs: the apps that open its links.
fn codex_ids(cancelled: &dyn Fn() -> bool) -> Vec<String> {
    crate::system::desktop::link_apps(ChatApp::Codex.word(), &cancelled).unwrap_or_default()
}
/// v9 ticket 181: Orca brought to the front, then its keys, as [`orca_keys`] sends them.
fn orca_front_keys(
    steps: &[Step],
    cancelled: &dyn Fn() -> bool,
    tap: &dyn Fn(Vec<crate::key::Key>) -> Result<()>,
) -> Result<Option<String>> {
    let ids = crate::front::installed_ids(ORCA);
    let (front, starting) = open_forward(ORCA, &ids, cancelled, tap)?;
    if let Some(why) = front.withheld(ORCA) {
        return Ok(Some(why));
    }
    if starting.is_some() {
        return Ok(Some(just_started(ORCA)));
    }
    orca_keys(steps, focused_app(gdbus_output), cancelled, tap)
}
/// v7 ticket 98: Orca's keys, tapped only while Orca is focused (`focused` is the window
/// extension's answer). `Ok(None)` when they were sent; `Ok(Some(why))` when nothing was.
fn orca_keys(
    steps: &[Step],
    focused: Result<Option<String>>,
    cancelled: &dyn Fn() -> bool,
    tap: &dyn Fn(Vec<crate::key::Key>) -> Result<()>,
) -> Result<Option<String>> {
    if let Some(why) = not_in_front("Orca", focused)? {
        return Ok(Some(why));
    }
    run_sequence(steps, cancelled, |step| match step {
        Step::Wait(ms) => wait(Duration::from_millis(u64::from(*ms)), cancelled),
        Step::Keys(keys) => tap(keys
            .iter()
            .map(|k| crate::keyboard::key_code(k))
            .collect::<Result<_>>()?),
        _ => Err("Orca keys hold only keys and waits".into()),
    })?;
    Ok(None)
}
/// v9 ticket 137: `command`'s key from T3 Code's own key file, tapped only while T3 Code is
/// focused. `Ok(Ok(done))` when it was sent; `Ok(Err(why))` when T3 Code isn't in front.
/// v9 ticket 181: T3 Code is brought to the front first, once its key is known.
fn t3_press(
    command: &str,
    cancelled: &dyn Fn() -> bool,
    tap: &dyn Fn(Vec<crate::key::Key>) -> Result<()>,
) -> Result<std::result::Result<String, String>> {
    let file = t3_key_file()?;
    let json = std::fs::read_to_string(&file)
        .map_err(|e| format!("T3 key file {}: {e}", file.display()))?;
    let keys = t3_keys(&json, command)?;
    let codes = keys
        .iter()
        .map(|k| crate::keyboard::key_code(k))
        .collect::<Result<_>>()?;
    let ids = crate::front::installed_ids(T3_CODE);
    let (front, starting) = open_forward(T3_CODE, &ids, cancelled, tap)?;
    if let Some(why) = front.withheld(T3_CODE) {
        return Ok(Err(why));
    }
    if starting.is_some() {
        return Ok(Err(just_started(T3_CODE)));
    }
    // Asked again last, just before the tap.
    if let Some(why) = not_in_front("T3 Code", focused_app(gdbus_output))? {
        return Ok(Err(why));
    }
    tap(codes)?;
    Ok(Ok(format!("T3 Code: {command} ({})", keys.join("+"))))
}
const T3_CODE: &str = "T3 Code";
const ORCA: &str = "Orca";
const HERDR: &str = "herdr";
/// v9 ticket 181: the session lets go of held keys and drops queued input (an empty tap
/// request), then `app`, by its desktop `ids`, is brought to the front and confirmed there.
fn bring_forward(
    app: &str,
    ids: &[String],
    cancelled: &dyn Fn() -> bool,
    tap: &dyn Fn(Vec<crate::key::Key>) -> Result<()>,
) -> Result<crate::front::Front> {
    tap(Vec::new()).map_err(|e| format!("letting go of held keys: {e}"))?;
    crate::front::bring(
        app,
        ids,
        &mut |args| command(BUS, args, &cancelled),
        &mut |every| match cancelled() {
            true => Err("cancelled".into()),
            false => {
                std::thread::sleep(every);
                Ok(())
            }
        },
        &mut crate::front::claim,
    )
}
/// v9 ticket 182: how long an app gets from its start to its window in front and its first
/// answer. Measured 28 Dec 2026 on an empty profile: herdr 1.4 s, Orca 2.2 s, T3 Code 2.5 s.
const APP_START: Duration = Duration::from_millis(if cfg!(test) { 600 } else { 20_000 });
const APP_ASKED: Duration = Duration::from_millis(if cfg!(test) { 10 } else { 250 });
thread_local! {
    /// On the shared worker, the only one that starts apps: when each desktop ID was last
    /// launched, by any button, until its window is seen. A press meanwhile waits for that copy.
    static LAUNCHED: std::cell::RefCell<std::collections::HashMap<String, Instant>> = std::cell::RefCell::default();
    /// When the last start of an app, or of a jump's agent, ended ([`Starting`]).
    /// The running job only shows an agent that waits for an answer: one that has ended since is
    /// not started again.
    static SHOWS_ONLY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static STARTS_ENDED: std::cell::RefCell<std::collections::HashMap<String, Instant>> = std::cell::RefCell::default();
}
/// How long a started app's window gets to become the one in front, before a go to runs anyway.
const APP_SETTLE: Duration = Duration::from_millis(if cfg!(test) { 100 } else { 5000 });
/// [`launch`], noted for [`open_forward`].
fn launch_noted(path: &str, cancelled: &dyn Fn() -> bool) -> Result<String> {
    let id = desktop_id(path).unwrap_or_default();
    // Noted first: a launch cancelled halfway may still open it.
    LAUNCHED.with_borrow_mut(|at| at.insert(id.clone(), Instant::now()));
    let said = launch(path, &cancelled);
    if said.is_err() && !cancelled() {
        LAUNCHED.with_borrow_mut(|at| at.remove(&id));
    }
    said
}
/// v9 ticket 182: held while an app, or the agent of a jump (its saved form), starts: presses
/// for it made meanwhile are ignored ([`pressed_while_starting`]).
struct Starting {
    what: String,
    until: Instant,
}
impl Starting {
    fn new(what: impl Into<String>) -> Self {
        Self {
            what: what.into(),
            until: Instant::now() + APP_START,
        }
    }
    /// A pause between two asks; the reason once the time is over or the press is cancelled.
    fn wait(&self, late: &str, cancelled: &dyn Fn() -> bool) -> Result<()> {
        if cancelled() {
            return Err(format!("start {}: cancelled; nothing sent", self.what).into());
        }
        if Instant::now() >= self.until {
            let limit = APP_START.as_secs();
            let what = &self.what;
            return Err(
                format!("start {what}: {late} within {limit} seconds; nothing sent").into(),
            );
        }
        thread::sleep(APP_ASKED);
        Ok(())
    }
}
impl Drop for Starting {
    fn drop(&mut self) {
        STARTS_ENDED.with_borrow_mut(|ended| {
            ended.insert(std::mem::take(&mut self.what), Instant::now());
        });
    }
}
/// Whether `action`, pressed at `at`, was pressed before the start of its app or agent ended.
fn pressed_while_starting(action: &Action, at: Instant) -> bool {
    let app = match action {
        Action::T3(_) | Action::T3Thread(_) => T3_CODE,
        Action::OrcaKeys(_) | Action::OrcaJump { .. } => ORCA,
        Action::HerdrWindow(_) | Action::HerdrFocus(_) => HERDR,
        Action::CodexChat(_)
        | Action::NewChat {
            app: ChatApp::Codex,
            ..
        } => CODEX_APP,
        Action::TmuxJump(_) | Action::RexAttach(_) => "",
        Action::Sequence(steps) => {
            return steps.iter().any(
                |step| matches!(step, Step::Do(action) if pressed_while_starting(action, at)),
            );
        }
        _ => return false,
    };
    STARTS_ENDED.with_borrow(|ended| {
        [app, &action.encode()]
            .iter()
            .any(|what| ended.get(*what).is_some_and(|ended| at <= *ended))
    })
}
/// What a next, previous, new or sidebar command comes to when its app had to be started.
fn just_started(app: &str) -> String {
    format!("Started {app}, it wasn't running; press again for its command")
}
/// v9 ticket 182: [`bring_forward`], and an app that has no window is started first, by its
/// installed desktop entry, and waited for. The [`Starting`] says that it was started now.
fn open_forward(
    app: &str,
    ids: &[String],
    cancelled: &dyn Fn() -> bool,
    tap: &dyn Fn(Vec<crate::key::Key>) -> Result<()>,
) -> Result<(crate::front::Front, Option<Starting>)> {
    use crate::front::Front;
    let mut front = bring_forward(app, ids, cancelled, tap)?;
    let seen = || LAUNCHED.with_borrow_mut(|at| at.retain(|id, _| !ids.contains(id)));
    if front != Front::Closed {
        seen();
        return Ok((front, None));
    }
    let Some((id, path)) = crate::front::entry(ids) else {
        return Ok((front, None)); // its own link opens it
    };
    let starting = Starting::new(app);
    // Its window takes the focus by itself: that change cancels nothing.
    crate::front::claim(&id);
    let opening = LAUNCHED.with_borrow(|at| at.get(&id).is_some_and(|at| at.elapsed() < APP_START));
    if !opening {
        launch_noted(&path, cancelled).map_err(|e| format!("start {app}: {e}; nothing sent"))?;
    }
    let mut opened = None;
    loop {
        starting.wait("its window didn't open", cancelled)?;
        if !crate::front::is_open(ids, &mut |args| command(BUS, args, &cancelled)) {
            continue;
        }
        seen();
        let opened = *opened.get_or_insert_with(Instant::now);
        front = bring_forward(app, ids, cancelled, tap)?;
        // A splash window beside its own passes; two windows of its own stay.
        let done = match front {
            Front::Ready(_) | Front::Unavailable(_) => true,
            Front::Not(_) => opened.elapsed() >= APP_SETTLE,
            Front::Closed | Front::NoEntry => false,
        };
        if done {
            return Ok((front, Some(starting)));
        }
    }
}
/// v9 ticket 182: whether a started `app` takes commands yet; one that can't be asked does.
fn app_answers(app: &str, cancelled: &dyn Fn() -> bool) -> bool {
    match app {
        T3_CODE => crate::t3::answers(cancelled),
        HERDR => crate::herdr::window_answers(cancelled),
        ORCA if orca_program().is_ok() => {
            let said = orca_command(&strings(&["status", "--json"]), &cancelled);
            orca_value(&said)["result"]["runtime"]["state"] == "ready"
        }
        _ => true,
    }
}
/// v9 ticket 182: starts the 3 Agents agent `is` finds, as a prompt to it does. None: there is
/// no such agent, so nothing can be started.
fn start_stopped(
    is: impl Fn(&crate::mappings::Agent) -> bool,
    cancelled: &dyn Fn() -> bool,
) -> Result<Option<String>> {
    let config = crate::mappings::read_config(&crate::mappings::config_path()?)?;
    let Some(agent) = (config.agents.iter()).find(|a| is(a) && !SHOWS_ONLY.get()) else {
        return Ok(None);
    };
    reach_agent(&agent.name, crate::mappings::Ability::Start, cancelled)?;
    Ok(Some(agent.name.clone()))
}
/// v9 ticket 182: `go` to an agent; one that isn't running (`stopped`, its host's words) is
/// started once, and then gone to.
fn go_or_start(
    action: &Action,
    stopped: &str,
    is: impl Fn(&crate::mappings::Agent) -> bool,
    cancelled: &dyn Fn() -> bool,
    go: &dyn Fn() -> Result<String>,
) -> Result<String> {
    let error = match go() {
        Err(e) if e.to_string().ends_with(stopped) => e,
        said => return said,
    };
    let _starting = Starting::new(action.encode());
    let name = start_stopped(is, cancelled)?.ok_or(error)?;
    Ok(format!("Started {name}; {}", go()?))
}
/// `said`, and why `app` isn't in front.
fn with_notice(app: &str, front: &crate::front::Front, said: String) -> String {
    match front.notice(app) {
        // herdr without a window opened a terminal of its own, in front by itself.
        Some(notice) if !said.ends_with(crate::herdr::IN_A_TERMINAL) => {
            format!("{said}; {notice}")
        }
        _ => said,
    }
}
/// One command to herdr's window. `Ok(Err(why))`: herdr was only started now.
fn herdr_window(
    word: &str,
    cancelled: &dyn Fn() -> bool,
    tap: &dyn Fn(Vec<crate::key::Key>) -> Result<()>,
) -> Result<std::result::Result<String, String>> {
    let ids = crate::front::installed_ids(HERDR);
    let (front, starting) = open_forward(HERDR, &ids, cancelled, tap)?;
    if starting.is_some() {
        return Ok(Err(just_started(HERDR)));
    }
    let said = crate::herdr::window(word, cancelled)?;
    Ok(Ok(with_notice(HERDR, &front, said)))
}
/// v9 ticket 181: a non-key action or a link: `app` brought forward first, then `act`, which
/// runs as before when it can't be (with the reason after its own words).
/// v9 ticket 182: an app started now is asked until it answers, then `act` runs.
fn with_front(
    app: &str,
    ids: &[String],
    cancelled: &dyn Fn() -> bool,
    tap: &dyn Fn(Vec<crate::key::Key>) -> Result<()>,
    act: impl FnOnce() -> Result<String>,
) -> Result<String> {
    let (front, starting) = open_forward(app, ids, cancelled, tap)?;
    if let Some(starting) = &starting {
        while cancelled() || !app_answers(app, cancelled) {
            starting.wait("it opened, but didn't answer", cancelled)?;
        }
    }
    let said = act().map(|said| with_notice(app, &front, said));
    match starting {
        None => said,
        Some(_) => said
            .map(|said| format!("Started {app}; {said}"))
            .map_err(|e| format!("Started {app}; {e}").into()),
    }
}
/// The agent apps offered first among launchers (v7 ticket 48).
pub const AGENT_APPS: [&str; 3] = ["Orca", "T3 Code", "herdr"];
/// Which agent app an installed entry path launches, matched by desktop ID, never by Name:
/// GNOME's screen reader is also called "Orca" (`orca.desktop`).
pub fn agent_app(path: &str) -> Option<&'static str> {
    agent_app_id(&desktop_id(path)?)
}
pub(crate) fn agent_app_id(id: &str) -> Option<&'static str> {
    let id = id.to_lowercase();
    if id.starts_with("orca-ide") {
        Some("Orca")
    } else if id.starts_with("com.t3tools.t3code") || id.contains("t3_code") {
        Some("T3 Code") // the AppImageLauncher entry is `appimagekit_<hash>-T3_Code_….desktop`
    } else if id.contains("herdr") {
        Some("herdr")
    } else {
        None
    }
}

/// A live pane in `list-panes -F '#{pane_dead}'` output (remain-on-exit keeps dead ones).
pub fn pane_alive(ok: bool, output: &str) -> bool {
    ok && output.lines().any(|line| line.trim() == "0")
}

/// v7.9 ticket 154: `list-windows -F` format for [`window_id`].
pub const WINDOW_IDS: &str = "#{window_id}\t#{window_name}";

/// v7.9 ticket 154: the `@N` id of the window named exactly `name` in `list-windows -F
/// WINDOW_IDS` output. tmux reads a target `2` as an index and `a.b` as window.pane, even
/// after `=`; an id is never misread. Two windows of that name: None, as tmux refuses an
/// ambiguous target (seen 7 Dec 2026), so nothing goes to the wrong one.
pub fn window_id<'a>(listed: &'a str, name: &str) -> Option<&'a str> {
    let mut ids = (listed.lines())
        .filter_map(|line| line.split_once('\t').filter(|(_, n)| *n == name))
        .map(|(id, _)| id);
    ids.next().filter(|_| ids.next().is_none())
}

/// Asks tmux: its arguments; whether it succeeded, and its words. Err: it couldn't be run.
pub type Tmux<'a> = &'a mut dyn FnMut(&[&str]) -> Result<(bool, String)>;
/// v7.9 ticket 201: the `@N` id of `vibe` window `name`, the one lookup every caller that
/// targets an agent's own window shares. None: no tmux server, no session `vibe` or no
/// window of that exact name; Err: tmux couldn't be run.
pub fn vibe_window(name: &str, tmux: Tmux) -> Result<Option<String>> {
    let (ok, listed) = tmux(&["list-windows", "-t", "=vibe", "-F", WINDOW_IDS])?;
    Ok(ok
        .then(|| window_id(&listed, name))
        .flatten()
        .map(str::to_owned))
}

/// v7.9 ticket 36 (moved to core in ticket 262): a shortcut as one tmux key name for `send-keys` (C- Ctrl, M- Alt, S- Shift,
/// BTab for Shift+Tab, tmux's names for the editing keys); None for what tmux can't send as
/// one key (Meta, punctuation, a modifier alone).
pub fn tmux_key(keys: &[String]) -> Option<String> {
    let (key, mods) = keys.split_last()?;
    let (mut prefix, mut shift) = (String::new(), false);
    for m in mods {
        match m.as_str() {
            "Ctrl" | "RightCtrl" => prefix += "C-",
            "Alt" | "RightAlt" => prefix += "M-",
            "Shift" | "RightShift" => shift = true,
            _ => return None,
        }
    }
    let name = match key.as_str() {
        "Tab" if shift => {
            shift = false;
            "BTab".to_owned()
        }
        k @ ("Up" | "Down" | "Left" | "Right" | "Enter" | "Escape" | "Tab" | "Space" | "Home"
        | "End") => k.to_owned(),
        "Backspace" => "BSpace".into(),
        "Delete" => "DC".into(),
        "Insert" => "IC".into(),
        "PageUp" => "PPage".into(),
        "PageDown" => "NPage".into(),
        k if k.len() == 1 && k.chars().all(|c| c.is_ascii_alphabetic()) => match shift {
            true => {
                shift = false;
                k.to_owned()
            }
            false => k.to_ascii_lowercase(),
        },
        k if k.len() == 1 && k.chars().all(|c| c.is_ascii_digit()) => k.to_owned(),
        k if k
            .strip_prefix('F')
            .and_then(|n| n.parse::<u8>().ok())
            .is_some_and(|n| (1..=12).contains(&n)) =>
        {
            k.to_owned()
        }
        _ => return None,
    };
    Some(format!("{prefix}{}{name}", if shift { "S-" } else { "" }))
}

/// Whether `vibe` window `name` has a live pane; None when tmux cannot be asked.
pub fn window_alive(name: &str) -> Option<bool> {
    window_alive_by(name, &mut tmux_status)
}
/// [`window_alive`], asking through `tmux`.
pub fn window_alive_by(name: &str, tmux: Tmux) -> Option<bool> {
    let Some(id) = vibe_window(name, tmux).ok()? else {
        return Some(false);
    };
    let (ok, panes) = tmux(&["list-panes", "-t", &id, "-F", "#{pane_dead}"]).ok()?;
    Some(pane_alive(ok, &panes))
}

/// v7.9 ticket 107: Claude Code's `/effort` levels, an Effort knob's zones from the low end.
pub const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
/// A model name a Model knob types after `/model`: never a shell string.
fn model_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-.[]".contains(&b))
}

/// Whether the action's observable process runs now (tickets 09–10); None when unknowable.
/// Sequences are answered by the dispatcher instead, and Flow by the session's dictation.
/// `agents` are (name, tmux window) pairs.
pub fn running(action: &Action, agents: &[(String, String)]) -> Option<bool> {
    let window = window_alive;
    match action {
        Action::Command { window: name, .. } => window(name),
        Action::Prompt {
            target: Target::Agent(agent),
            ..
        }
        | Action::PromptOwn {
            target: Target::Agent(agent),
            ..
        } => window(&agents.iter().find(|(name, _)| name == agent)?.1),
        Action::Application(path) | Action::AppToggle { path, .. } => {
            let id = desktop_id(path)?;
            let state = gdbus_output(&windows_call("State", &[&id])).ok()?;
            Some(!state.contains("'none'"))
        }
        _ => None,
    }
}

pub fn t3_key_file() -> Result<std::path::PathBuf> {
    #[cfg(test)]
    if let Some(root) = crate::stand_in() {
        return Ok(root.join("t3-keybindings.json"));
    }
    let home = std::env::var_os("HOME").ok_or("HOME is not set")?;
    Ok(Path::new(&home).join(".t3/userdata/keybindings.json"))
}
/// The keys T3 Code binds `command` to, from its key file (`[{key, command, when}]`), as
/// VibeConsole key names. `mod` is Ctrl on Linux. The first binding wins.
pub fn t3_keys(json: &str, command: &str) -> Result<Vec<String>> {
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("T3 key file is not valid JSON: {e}"))?;
    let list = value
        .as_array()
        .ok_or("T3 key file: expected a list of bindings")?;
    let key = list
        .iter()
        .find(|b| b["command"].as_str() == Some(command))
        .and_then(|b| b["key"].as_str())
        .ok_or_else(|| format!("T3 Code has no key for {command}"))?;
    let mut keys = Vec::new();
    // `mod++` is mod plus the `+` key.
    let (body, plus) = match key.strip_suffix("++") {
        Some(body) => (body, true),
        None => (key, false),
    };
    for part in body.split('+').filter(|p| !p.is_empty()) {
        let name = match part.to_ascii_lowercase().as_str() {
            "mod" | "ctrl" | "control" => "Ctrl".to_owned(),
            "shift" => "Shift".into(),
            "alt" | "option" => "Alt".into(),
            "meta" | "cmd" | "super" => "Meta".into(),
            "enter" | "return" => "Enter".into(),
            "escape" | "esc" => "Escape".into(),
            "tab" => "Tab".into(),
            "space" => "Space".into(),
            "backspace" => "Backspace".into(),
            "arrowup" | "up" => "Up".into(),
            "arrowdown" | "down" => "Down".into(),
            "arrowleft" | "left" => "Left".into(),
            "arrowright" | "right" => "Right".into(),
            "[" => "LeftBracket".into(),
            "]" => "RightBracket".into(),
            "=" => "Equal".into(),
            "-" => "Minus".into(),
            "," => "Comma".into(),
            "." => "Period".into(),
            "/" => "Slash".into(),
            ";" => "Semicolon".into(),
            "`" => "Grave".into(),
            other if other.len() == 1 && other.as_bytes()[0].is_ascii_alphanumeric() => {
                other.to_ascii_uppercase()
            }
            other
                if other.starts_with('f')
                    && other[1..]
                        .parse::<u8>()
                        .is_ok_and(|n| (1..=12).contains(&n)) =>
            {
                other.to_ascii_uppercase()
            }
            _ => return Err(format!("T3 key {key:?} has a key VibeConsole can't press").into()),
        };
        keys.push(name);
    }
    if plus {
        keys.extend(["Shift".to_owned(), "Equal".to_owned()]);
    }
    crate::mappings::parse_shortcut(&keys.join("+"))
}

/// v7 ticket 19: a free Ctrl+Alt key for a T3 command that has none, in T3's notation
/// (`mod+alt+k`). Keys the desktop keeps (Ctrl+Alt+T terminal, D, L, Delete, arrows,
/// F1–F12) and keys already bound are skipped.
pub fn free_t3_key(json: &str) -> Result<String> {
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("T3 key file is not valid JSON: {e}"))?;
    let list = value
        .as_array()
        .ok_or("T3 key file: expected a list of bindings")?;
    let used = list
        .iter()
        .filter_map(|b| b["key"].as_str())
        .map(|k| k.to_ascii_lowercase().replace("ctrl+", "mod+"))
        .collect::<Vec<_>>();
    ('a'..='z')
        .chain('0'..='9')
        .filter(|c| !matches!(c, 't' | 'd' | 'l'))
        .map(|c| format!("mod+alt+{c}"))
        .find(|key| !used.contains(key))
        .ok_or_else(|| "no free Ctrl+Alt key left in T3".into())
}
/// Whether T3's key file binds `key` (its notation) to anything.
pub fn t3_key_taken(json: &str, key: &str) -> Result<bool> {
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("T3 key file is not valid JSON: {e}"))?;
    Ok((value.as_array().into_iter().flatten())
        .filter_map(|b| b["key"].as_str())
        .any(|k| k.to_ascii_lowercase().replace("ctrl+", "mod+") == key))
}
/// T3's key file with `key` bound to `command` added at the end; the user's own bindings
/// stay as they are. An unparseable file is refused, never rewritten.
pub fn add_t3_binding(json: &str, command: &str, key: &str) -> Result<String> {
    let mut value: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("T3 key file is not valid JSON: {e}"))?;
    let list = value
        .as_array_mut()
        .ok_or("T3 key file: expected a list of bindings")?;
    list.push(serde_json::json!({ "key": key, "command": command }));
    Ok(serde_json::to_string_pretty(&value)? + "\n")
}
/// Write T3's key file after copying the current one beside it (`.vibeconsole-backup`).
pub fn write_t3_key_file(text: &str) -> Result<std::path::PathBuf> {
    let path = t3_key_file()?;
    let backup = path.with_extension("json.vibeconsole-backup");
    std::fs::copy(&path, &backup).map_err(|e| {
        format!(
            "T3 key file backup {}: {e}; nothing written",
            backup.display()
        )
    })?;
    write_atomic(&path, text)?;
    Ok(backup)
}

/// Which step of a prompt sequence a pad sends next (v7 ticket 20). Positions live only in
/// the running session, so they start at step 1 after a restart.
#[derive(Default)]
pub struct Positions(std::collections::HashMap<Place, (usize, u64)>);
/// v7.9 ticket 13: whose place a prompt sequence keeps: a pad's own sequence (each pad its
/// own, as v7 ticket 116 agreed), or a saved prompt sequence used as a step, in the step
/// sequence of the pad pressed (the user, 30 Nov 2026: "Per pad; step uses its pad").
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum Place {
    Pad(crate::Control),
    Step(crate::Control, String),
}
impl From<crate::Control> for Place {
    fn from(control: crate::Control) -> Self {
        Self::Pad(control)
    }
}
impl Positions {
    /// A sequence's identity: editing its steps (add, remove, reorder) starts it at step 1.
    fn steps_id(steps: &[Action]) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        steps
            .iter()
            .map(Action::encode)
            .for_each(|s| s.hash(&mut hash));
        hash.finish()
    }
    /// The step this tap sends; None once the last step was sent (v7 ticket 88).
    pub fn current(&self, place: impl Into<Place>, steps: &[Action]) -> Option<usize> {
        let at = match self.0.get(&place.into()) {
            Some(&(at, id)) if id == Self::steps_id(steps) => at,
            _ => 0,
        };
        (at < steps.len()).then_some(at)
    }
    /// Only a tap that was sent moves on; after the last step the sequence is finished.
    pub fn sent(&mut self, place: impl Into<Place>, steps: &[Action]) {
        let place = place.into();
        if let Some(at) = self.current(place.clone(), steps) {
            self.0.insert(place, (at + 1, Self::steps_id(steps)));
        }
    }
    /// Review of v7.9 tickets 15 and 269: steps `gone` left a saved prompt sequence (`old`
    /// became `new`, a single-use prompt used up). Each place in it keeps its next step,
    /// moved back past the steps that went, instead of starting over and replaying.
    pub fn carry(&mut self, old: &[Action], new: &[Action], gone: &dyn Fn(&Action) -> bool) {
        let (was, now) = (Self::steps_id(old), Self::steps_id(new));
        for (at, id) in self.0.values_mut().filter(|(_, id)| *id == was) {
            *at -= old[..(*at).min(old.len())]
                .iter()
                .filter(|a| gone(a))
                .count();
            *id = now;
        }
    }
    /// A one-second hold on a finished sequence: the next tap sends step 1.
    pub fn restart(&mut self, place: impl Into<Place>) {
        self.0.remove(&place.into());
    }
    /// v7.9 ticket 13: a one-second hold on a step sequence's pad: its prompt-sequence steps
    /// start over at their first prompt.
    pub fn restart_steps(&mut self, pad: crate::Control) {
        self.0
            .retain(|place, _| !matches!(place, Place::Step(p, _) if *p == pad));
    }
    /// "3/5", or "done · hold to start over", for the screens.
    pub fn label(&self, place: impl Into<Place>, steps: &[Action]) -> String {
        match self.current(place, steps) {
            Some(at) => format!("{}/{}", at + 1, steps.len()),
            None => "done · hold to start over".into(),
        }
    }
}

/// Orca IDE's CLI (v7 ticket 102), never GNOME's screen reader, which is also called `orca`
/// (`/usr/bin/orca`, a Python script): Orca IDE's own shim first (the login service's PATH is
/// short), else an `orca` on PATH that is Orca IDE's. Not found is an error; nothing else is
/// ever started.
pub fn orca_program() -> Result<String> {
    #[cfg(test)]
    if crate::stand_in().is_some() {
        return Ok("orca".into()); // the stand-in's, never the user's own Orca
    }
    let home = std::env::var_os("HOME").map(PathBuf::from);
    find_orca_cli(home.as_deref(), &crate::mappings::path_var())
        .map(|p| p.to_string_lossy().into_owned())
        .ok_or_else(|| {
            "Orca CLI unavailable: Orca IDE's command not found (~/.config/orca/linux-orca-cli-shim/orca); GNOME's screen reader is never used".into()
        })
}
/// Where Orca IDE's command is, given the home folder and PATH (v7 ticket 102).
fn find_orca_cli(home: Option<&Path>, path: &std::ffi::OsStr) -> Option<PathBuf> {
    let shim = home
        .map(|h| h.join(".config/orca/linux-orca-cli-shim/orca"))
        .filter(|p| crate::system::files::is_program(p));
    shim.or_else(|| crate::mappings::programs_on_path(path, "orca").find(|p| is_orca_ide(p)))
}
/// Orca IDE's command lives under /opt/Orca or is a small script that runs `orca-ide`; the
/// screen reader is neither.
fn is_orca_ide(path: &Path) -> bool {
    fs::canonicalize(path).is_ok_and(|p| p.starts_with("/opt/Orca"))
        || fs::read(path).is_ok_and(|text| {
            text.len() < 64 * 1024 && String::from_utf8_lossy(&text).contains("orca-ide")
        })
}
/// Orca's terminals as (agent, folder, handle), from `orca terminal list --json`. Only
/// those three fields are read; previews and titles (which hold your text) are not.
pub fn orca_terminals(json: &str) -> Result<Vec<(String, String, String)>> {
    orca_terminals_for_pane(&serde_json::from_str(json)?, None)
}

fn orca_terminals_for_pane(
    value: &serde_json::Value,
    pane: Option<&str>,
) -> Result<Vec<(String, String, String)>> {
    let list = value["result"]["terminals"]
        .as_array()
        .ok_or("Orca terminal list: unexpected reply")?;
    Ok(list
        .iter()
        .filter_map(|t| {
            if let Some(pane) = pane {
                let (tab, leaf) = pane.split_once(':')?;
                if t["executionHostId"] != "local" || t["tabId"] != tab || t["leafId"] != leaf {
                    return None;
                }
            }
            Some((
                t["agentIdentity"].as_str()?.to_owned(),
                t["worktreePath"].as_str()?.to_owned(),
                t["handle"].as_str()?.to_owned(),
            ))
        })
        .collect())
}
/// Ask Orca for its terminals and switch to the one running `agent` in `folder`. Every
/// argument is passed as one argument, never through a shell.
fn orca_jump(
    agent: &str,
    folder: &str,
    pane: Option<&str>,
    mut orca: impl FnMut(&[String]) -> Result<String>,
) -> Result<String> {
    let args = |list: &[&str]| list.iter().map(|a| a.to_string()).collect::<Vec<_>>();
    let reply = orca_reply(orca(&args(&["terminal", "list", "--json"])))?;
    let handle = orca_terminal_handle(&serde_json::from_str(&reply)?, agent, folder, pane)?;
    orca(&args(&["terminal", "switch", "--terminal", &handle]))?;
    Ok(format!("Orca: switched to {agent} in {folder}"))
}

/// v9 ticket 102: the terminal of the one session an agent names. An ended one is refused;
/// nothing is started and no other session is taken.
fn orca_chosen(
    kind: &str,
    session: &str,
    mut orca: impl FnMut(&[String]) -> Result<String>,
) -> Result<String> {
    let reply = orca_reply(orca(&strings(&["worktree", "ps", "--json"])))
        .map_err(|e| format!("Orca worktree ps (is Orca running?): {e}"))?;
    let live = crate::status::orca_live_sessions(&reply)
        .ok_or("Orca worktree ps: its reply doesn't say which sessions are live")?;
    let live = crate::status::orca_session(&live, kind, session)?.ok_or_else(|| {
        format!("Orca: the chosen {kind} session has ended; choose another in 3 Agents")
    })?;
    let list = orca_reply(orca(&strings(&["terminal", "list", "--json"])))
        .map_err(|e| format!("Orca terminal list (is Orca running?): {e}"))?;
    let list = serde_json::from_str(&list)?;
    orca_terminal_handle(&list, kind, &live.workspace, Some(&live.pane))
}
/// v9 ticket 102: what a saved jump means, as (kind, folder, chosen session): `@name` is that
/// Orca agent as it is now; anything else is a kind, as before, with the session chosen for it
/// when only one agent of that kind is in the folder.
fn jump_target(
    config: &crate::mappings::Config,
    agent: &str,
    folder: &str,
) -> Result<(String, String, Option<String>)> {
    let mut orca = (config.agents.iter()).filter(|a| a.host.backend().workspaces);
    if let Some(name) = agent.strip_prefix('@') {
        let named = orca.find(|a| a.name == name).ok_or_else(|| {
            format!("Orca agent {name} was renamed or removed; edit this mapping")
        })?;
        let folder = config
            .agent_directory(named)?
            .unwrap_or_else(|| folder.into());
        return Ok((named.launch.clone(), folder, named.session.clone()));
    }
    let mut here = orca.filter(|a| {
        let own = config.agent_directory(a).ok().flatten();
        a.launch == agent && own.is_some_and(|own| same(&own, folder))
    });
    let session = match (here.next(), here.next()) {
        // One without a folder of its own may have chosen a session in another.
        (Some(only), None) if only.project.is_some() => only.session.clone(),
        _ => None,
    };
    Ok((agent.into(), folder.into(), session))
}
/// v9 ticket 102: runs Orca's CLI. `worktree ps` carries every agent's last messages, so its
/// reply passes the 64 KB other commands are held to.
pub(crate) fn orca_command(args: &[String], cancelled: &impl Fn() -> bool) -> Result<String> {
    let command = crate::program(&orca_program()?);
    let limit = match args {
        [bot, list, ..] if bot == "bot" && list == "list" => crate::session::agents::ORCA_ASKED
            .parse()
            .map_or(DISPATCH_LIMIT, Duration::from_secs),
        _ => DISPATCH_LIMIT,
    };
    let data = dispatch_bytes(command, args, cancelled, 8 << 20, limit)?;
    Ok(String::from_utf8_lossy(&data).trim().to_string())
}

fn no_orca_terminal(agent: &str, folder: &str) -> String {
    format!("Orca: no {agent} terminal in {folder}")
}
/// Resolves a unique terminal, optionally requiring an exact local pane.
pub fn orca_terminal_handle(
    reply: &serde_json::Value,
    agent: &str,
    folder: &str,
    pane: Option<&str>,
) -> Result<String> {
    let terminals = orca_terminals_for_pane(reply, pane)?;
    let mut matches = terminals
        .iter()
        .filter(|(a, f, _)| a == agent && same(f, folder));
    let (_, _, handle) = matches
        .next()
        .ok_or_else(|| no_orca_terminal(agent, folder))?;
    if matches.next().is_some() {
        return Err(format!("Orca: more than one {agent} terminal in {folder}").into());
    }
    if handle.is_empty() || handle.starts_with('-') || handle.chars().any(char::is_control) {
        return Err("Orca terminal list: invalid terminal handle".into());
    }
    Ok(handle.clone())
}

/// Orca's JSON reply; null when there is none. Orca writes its refusal to stdout even when it
/// exits unsuccessfully.
pub(crate) fn orca_value(reply: &Result<String>) -> serde_json::Value {
    let stdout = match reply {
        Ok(stdout) => stdout.as_bytes(),
        Err(error) => match error.downcast_ref::<DispatchFailure>() {
            Some(failure) => &failure.stdout,
            None => return serde_json::Value::Null,
        },
    };
    serde_json::from_slice(stdout).unwrap_or_default()
}
pub fn orca_reply(reply: Result<String>) -> Result<String> {
    let value = orca_value(&reply);
    if value["ok"] == serde_json::Value::Bool(false) {
        let message = value["error"]["message"]
            .as_str()
            .unwrap_or("request refused");
        return Err(format!("Orca: {message}").into());
    }
    reply
}
/// How Orca's CLI is told a workspace's folder: as Orca lists it, without a "/" at its end.
pub fn orca_worktree(folder: &str) -> String {
    format!("path:{}", folder.trim_end_matches('/'))
}
/// v7 ticket 49: the terminal of the Orca agent `kind` (e.g. `claude`) in `folder`; when
/// there is none, start it as a terminal (`orca agent launch`), let it `settle`, and look
/// again. Every value is one argument.
fn orca_reach(
    kind: &str,
    folder: &str,
    mut orca: impl FnMut(&[String]) -> Result<String>,
    settle: impl FnOnce() -> Result<()>,
) -> Result<String> {
    // v7.9 ticket 05: each stage names itself when it fails, and nothing runs after it.
    let find = |orca: &mut dyn FnMut(&[String]) -> Result<String>| -> Result<Option<String>> {
        let list = orca_reply(orca(&strings(&["terminal", "list", "--json"])))
            .map_err(|e| format!("Orca terminal list (is Orca running?): {e}"))?;
        Ok(orca_terminals(&list)?
            .into_iter()
            .find(|(a, f, _)| a == kind && same(f, folder))
            .map(|(_, _, handle)| handle))
    };
    if let Some(handle) = find(&mut orca)? {
        return Ok(handle);
    }
    let worktree = orca_worktree(folder);
    orca_reply(orca(&strings(&[
        "agent",
        "launch",
        "--agent",
        kind,
        "--worktree",
        &worktree,
        "--surface",
        "terminal",
        "--json",
    ])))
    .map_err(|e| match e.to_string().as_str() {
        // v7.9 ticket 05: Orca starts agents only in a folder it has as a workspace
        // (`orca worktree list`); a parent folder such as ~/Documents isn't one.
        "Orca: selector_not_found" => format!(
            "Orca agent launch: {folder} isn't an Orca workspace; give this agent a project folder Orca has open (3 Agents › the agent's folder)"
        ),
        error => format!("Orca agent launch: {error}"),
    })?;
    settle()?;
    find(&mut orca)?.ok_or_else(|| {
        format!("Orca: started {kind} in {folder}, but its terminal isn't listed yet; press again")
            .into()
    })
}
/// v7 ticket 49: type `text` into an Orca terminal; with `enter`, Orca bracket-pastes it to
/// a recognized agent and submits. v7.9 ticket 254: the text is an argument because `orca
/// terminal send` (1.4.305, 11 Dec 2026) takes it only as `--text`; its help documents no stdin
/// or file. (`orchestration send --body-file` exists but is agent mail, not a typed prompt.)
/// v9 ticket 13: returns what Orca's receipt says became of it, `{}` standing for the agent.
/// It is sent again only when an old host says it typed nothing (it can't wait for a turn).
fn orca_send(
    handle: &str,
    text: &str,
    enter: bool,
    mut orca: impl FnMut(&[String]) -> Result<String>,
) -> Result<&'static str> {
    let mut send = |wait: bool| {
        let mut args = strings(&["terminal", "send", "--terminal", handle, "--text", text]);
        if enter {
            args.push("--enter".into());
        }
        if wait {
            args.extend(strings(&[
                "--wait-submit",
                &TURN_START.as_secs().to_string(),
            ]));
        }
        args.push("--json".into());
        orca(&args)
    };
    let mut reply = send(enter);
    // Orca gives this code after typing too: only its words tell that nothing was sent.
    let error = &orca_value(&reply)["error"];
    if enter
        && error["code"] == "incompatible_runtime"
        && (error["message"].as_str()).is_some_and(|m| m.contains("No input was sent"))
    {
        reply = send(false);
    }
    let sent = &orca_value(&reply)["result"]["send"];
    let at = |e: String| format!("Orca terminal send (paste): {e}");
    if sent["accepted"] == false {
        let reason = sent["refusedReason"].as_str().unwrap_or("no reason given");
        return Err(at(format!("Orca refused the input: {reason}")).into());
    }
    orca_reply(reply).map_err(|e| at(e.to_string()))?;
    let prompt = &sent["prompt"];
    // An error, so a single-use prompt isn't used up by it.
    if enter && !prompt["submit"]["withheldFor"].is_null() {
        let held = "typed, not submitted: Orca held Enter back; press Enter in its terminal";
        return Err(format!("Orca terminal send (Enter): {held}").into());
    }
    let started = (prompt["stages"].as_array())
        .is_some_and(|stages| stages.iter().any(|stage| stage == "turn_started"));
    Ok(if !enter {
        "typed into {} in Orca · not submitted"
    } else if started {
        "sent to {} in Orca · turn started"
    } else if prompt["observation"] == "permission" {
        "sent to {} in Orca · turn not started: it is waiting for your permission"
    } else if prompt["observation"] == "incarnation_replaced" {
        "sent to {} in Orca · turn start not confirmed: its terminal restarted"
    } else {
        "sent to {} in Orca · turn start not confirmed"
    })
}
/// v7 ticket 49: a prompt file's text for a hosted agent, passed as one argument. Orca writes
/// text without Enter to the terminal verbatim, so control characters, and line breaks or
/// tabs without Enter (typed as keys), are refused rather than guessed.
fn hosted_text(text: &str, enter: bool) -> Result<String> {
    let text = text.trim_end_matches(['\n', '\r']);
    if text.len() > 100_000 {
        return Err("prompt is over 100 KB; too long to pass to the agent's app".into());
    }
    if text
        .chars()
        .any(|c| c.is_control() && c != '\n' && c != '\t')
    {
        return Err("prompt has control characters; the agent's app would type them".into());
    }
    if !enter && text.contains(['\n', '\t']) {
        return Err(
            "a prompt with line breaks or tabs needs Enter on for an agent in Orca or herdr (without it, they are typed as keys)"
                .into(),
        );
    }
    Ok(text.to_owned())
}
/// v7 ticket 49: prompt the herdr agent `name` (`herdr agent prompt`, which submits). It must
/// be running: VibeConsole can't start one (`herdr agent start` needs a pane to run in).
fn herdr_prompt(
    name: &str,
    text: &str,
    mut herdr: impl FnMut(&[String]) -> Result<String>,
) -> Result<()> {
    herdr_running(name, &mut herdr)?;
    herdr_run(&mut herdr, &["agent", "prompt", name, text]).map(drop)
}
/// The herdr agent `name` is running (`herdr agent list`), or say how to fix it.
fn herdr_running(name: &str, herdr: &mut impl FnMut(&[String]) -> Result<String>) -> Result<()> {
    let running = crate::status::herdr_agents(&herdr_run(herdr, &["agent", "list"])?)
        .iter()
        .any(|(agent, _, _)| agent == name);
    if !running {
        return Err(format!("herdr: no agent named {name} is running; start it in herdr").into());
    }
    Ok(())
}
/// Run herdr; a missing herdr says "herdr not installed".
fn herdr_run(herdr: &mut impl FnMut(&[String]) -> Result<String>, args: &[&str]) -> Result<String> {
    herdr(&strings(args)).map_err(|e| {
        if e.downcast_ref::<io::Error>()
            .is_some_and(|e| e.kind() == io::ErrorKind::NotFound)
        {
            "herdr not installed".into()
        } else {
            e
        }
    })
}

/// One launcher-pad press, decided by the Shell extension's view of the app's windows.
fn app_toggle(
    path: &str,
    close: bool,
    mut gdbus: impl FnMut(&[String]) -> Result<String>,
    mut launch: impl FnMut() -> Result<String>,
) -> Result<String> {
    let id = desktop_id(path).ok_or("launcher path is not under an applications directory")?;
    let id = id.as_str();
    let mut call = |method: &str, args: &[&str]| gdbus(&windows_call(method, args));
    let state = match call("State", &[id]) {
        Ok(state) => state,
        Err(error) => {
            launch()?;
            let missing = ["ServiceUnknown", "not provided", "NameHasNoOwner"]
                .iter()
                .any(|s| error.to_string().contains(s));
            return Ok(if missing {
                format!(
                    "Launched {id}; minimize/close unavailable: VibeConsole window extension not enabled. See README, Window control."
                )
            } else {
                format!(
                    "Launched {id}; minimize/close unavailable: window extension cannot identify {id} ({error})"
                )
            });
        }
    };
    let mut apply = |action| -> Result<String> { call("Apply", &[id, action]) };
    match state
        .trim()
        .trim_start_matches("('")
        .trim_end_matches("',)")
    {
        "none" => {
            launch()?;
            Ok(format!("Launched {id}"))
        }
        "minimized" | "background" => {
            apply("restore")?;
            Ok(format!("Restored {id}"))
        }
        "focused" if close => {
            apply("close")?;
            Ok(format!("Asked {id} to close"))
        }
        "focused" => {
            apply("minimize")?;
            Ok(format!("Minimized {id}"))
        }
        other => {
            Err(format!("minimize/close unavailable: unexpected window state {other:?}").into())
        }
    }
}

/// v7 ticket 21: quit an app whose window is open and not minimized; a minimized or closed
/// app is left alone.
fn app_quit(path: &str, mut gdbus: impl FnMut(&[String]) -> Result<String>) -> Result<String> {
    let id = desktop_id(path).ok_or("launcher path is not under an applications directory")?;
    let state = gdbus(&windows_call("State", &[&id]))
        .map_err(|e| format!("quit unavailable (window extension): {e}"))?;
    match state
        .trim()
        .trim_start_matches("('")
        .trim_end_matches("',)")
    {
        "focused" | "background" => {
            gdbus(&windows_call("Apply", &[&id, "close"]))?;
            Ok(format!("Asked {id} to quit"))
        }
        "minimized" | "none" => Ok(format!("{id} is minimized or closed; nothing quit")),
        other => Err(format!("quit unavailable: unexpected window state {other:?}").into()),
    }
}

/// Hold-to-quit pads (v7 ticket 21): a release before one second is a tap; a hold reaching
/// one second is due once. A pause or clear forgets every hold.
#[derive(Default)]
pub struct Holds(std::collections::HashMap<crate::Control, Instant>);
impl Holds {
    pub fn press(&mut self, control: crate::Control, now: Instant) {
        self.0.insert(control, now);
    }
    /// True for a tap (let go before one second); a hold already due, or a release whose
    /// press wasn't seen, is nothing.
    pub fn release(&mut self, control: crate::Control, now: Instant) -> bool {
        self.0
            .remove(&control)
            .is_some_and(|at| now.duration_since(at) < Duration::from_secs(1))
    }
    pub fn due(&mut self, now: Instant) -> Vec<crate::Control> {
        let due = self
            .0
            .iter()
            .filter(|(_, at)| now.duration_since(**at) >= Duration::from_secs(1))
            .map(|(c, _)| *c)
            .collect::<Vec<_>>();
        for control in &due {
            self.0.remove(control);
        }
        due
    }
    pub fn clear(&mut self) {
        self.0.clear();
    }
}

pub fn prompts_dir() -> Result<PathBuf> {
    prompts_dir_for(&crate::mappings::config_path()?)
}
/// Saved prompts live in `prompts/` beside the configuration file.
pub fn prompts_dir_for(config: &Path) -> Result<PathBuf> {
    Ok(config
        .parent()
        .ok_or("configuration directory missing")?
        .join("prompts"))
}

fn tmux(args: &[&str]) -> Result<std::process::Output> {
    // Only new-session can start the server; every other call talks to it.
    let server = args.first() == Some(&"new-session");
    Ok(scoped("tmux", server && in_unit()).args(args).output()?)
}

fn prompt_tmux_args<'a>(path: &'a str, target: &'a str, enter: bool) -> Vec<Vec<&'a str>> {
    let mut commands = vec![
        vec!["load-buffer", "-b", "vibeconsole-prompt", path],
        vec![
            "paste-buffer",
            "-d",
            "-p",
            "-b",
            "vibeconsole-prompt",
            "-t",
            target,
        ],
    ];
    if enter {
        commands.push(vec!["send-keys", "-t", target, "Enter"]);
    }
    commands
}

/// `value` scaled by 10^decimals as text, e.g. (42, 2) → "0.42", (-5, 1) → "-0.5".
pub fn fixed(value: i64, decimals: u8) -> String {
    if decimals == 0 {
        return value.to_string();
    }
    let scale = 10u64.pow(u32::from(decimals));
    let sign = if value < 0 { "-" } else { "" };
    let abs = value.unsigned_abs();
    format!(
        "{sign}{}.{:0width$}",
        abs / scale,
        abs % scale,
        width = usize::from(decimals)
    )
}

pub fn copy_text(text: &str) -> Result<()> {
    let mut child = wl_copy(in_unit())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("wl-copy unavailable ({e}); install wl-clipboard"))?;
    std::io::Write::write_all(
        &mut child.stdin.take().ok_or("wl-copy stdin")?,
        text.as_bytes(),
    )?;
    if !child.wait()?.success() {
        return Err("wl-copy failed".into());
    }
    Ok(())
}

/// v7.9 ticket 80: a Value knob writes only inside the home folder. The file's folder is
/// resolved (`..` and symlinks), and a file that is itself a symlink is followed, so neither
/// leads out. Checked when Configure saves the knob and before every write.
pub fn value_path_allowed(path: &str, home: &Path) -> Result<()> {
    let refused = || -> Box<dyn std::error::Error> {
        format!(
            "Value knob: refused: {path} is outside your home folder ({}); it writes only inside it",
            home.display()
        )
        .into()
    };
    let home = home
        .canonicalize()
        .map_err(|e| format!("Value knob: your home folder {}: {e}", home.display()))?;
    let file = Path::new(path);
    let (Some(folder), Some(name)) = (file.parent(), file.file_name()) else {
        return Err(refused());
    };
    let folder = folder
        .canonicalize()
        .map_err(|e| format!("Value knob: folder {}: {e}", folder.display()))?;
    let target = match file.symlink_metadata() {
        Ok(meta) if meta.file_type().is_symlink() => match file.canonicalize() {
            Ok(target) => target,
            Err(_) => return Err(refused()), // a link to nowhere: never follow it blind
        },
        _ => folder.join(name),
    };
    if target.starts_with(&home) && target != home {
        Ok(())
    } else {
        Err(refused())
    }
}
/// Write `contents` so readers see the old or the new file, never a partial one.
/// Each writer stages in its own 0600 file (`.<pid>.<n>.vibeconsole-tmp`), so overlapping
/// processes never share a temp name. The published file keeps `fs::write`'s umask mode.
pub fn write_atomic(path: &Path, contents: &str) -> Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut last = None;
    for _ in 0..64 {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let mut temporary = path.as_os_str().to_owned();
        temporary.push(format!(".{}.{n}.vibeconsole-tmp", std::process::id()));
        let temporary = PathBuf::from(temporary);
        match write_staging(&temporary, contents) {
            Ok(()) => {
                let published = crate::system::files::umask_mode();
                return fs::rename(&temporary, path)
                    .and_then(|()| crate::system::files::set_mode(path, published))
                    .map_err(|e| {
                        let _ = fs::remove_file(&temporary);
                        e.into()
                    });
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => last = Some(e),
            Err(e) => {
                let _ = fs::remove_file(&temporary);
                return Err(e.into());
            }
        }
    }
    Err(last
        .unwrap_or_else(|| io::Error::other("no free staging name"))
        .into())
}

/// Creates a new owner-only staging file and writes `contents` into it.
fn write_staging(path: &Path, contents: &str) -> io::Result<()> {
    let mut file = crate::system::files::owner_only(&mut fs::OpenOptions::new())
        .write(true)
        .create_new(true)
        .open(path)?;
    if let Err(e) = file.write_all(contents.as_bytes()) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(e);
    }
    Ok(())
}

/// `command` runs as given: `sh -c <line>` for a terminal command, or a program and its
/// arguments, each one argument, with no shell (v7.7 ticket 170).
fn command_tmux_args<'a>(
    session: bool,
    window: &'a str,
    dir: &'a str,
    command: &[&'a str],
    env: &'a [String],
) -> Vec<&'a str> {
    let mut args = if session {
        vec!["new-window", "-t", "=vibe:"]
    } else {
        vec!["new-session", "-d", "-s", "vibe"]
    };
    // Not detached: the new window must be current so the chained set-option targets it
    // before tmux can process the command's exit (verified with tmux 3.7c).
    args.extend(["-n", window, "-c", dir]);
    for variable in env {
        args.extend(["-e", variable.as_str()]);
    }
    args.extend(command);
    args.extend([";", "set-option", "-w", "remain-on-exit", "on"]);
    args
}

/// Startup and user variables as tmux `-e` values: the shell of every agent and command sees
/// them, and expands `${NAME}` itself with its own quoting rules.
fn startup_env(config: &crate::mappings::Config) -> Vec<String> {
    config
        .env
        .iter()
        .chain(&config.vars)
        .map(|(n, v)| format!("{n}={v}"))
        .collect()
}

/// v9 ticket 17: `${PROJECT}` and `${PROJECT_DIR}` are the current project's, for the shell too;
/// with none, a command using either is refused before anything runs.
fn run_command(window: &str, dir: &str, line: &str) -> Result<String> {
    use crate::projects::{fill, values_beside_own, word_in_command};
    let path = crate::mappings::config_path()?;
    let mut config = crate::mappings::read_config(&path)?;
    let mut dir = dir.to_owned();
    let mut project = String::new();
    if let Some(word) = word_in_command(line, &config).or_else(|| word_in_command(&dir, &config)) {
        let values = values_beside_own(&path, &config, word)?;
        dir = fill(&dir, &values);
        let name = crate::projects::current(&path, &config).map(|p| &p.name);
        project = name.map_or(String::new(), |name| format!(" · project {name}"));
        (config.vars).extend(values.into_iter().map(|(name, value)| (name.into(), value)));
    }
    let dir = crate::mappings::absolute_directory(&dir, &config)?;
    show_command(
        window,
        &dir,
        &["sh", "-c", line],
        &startup_env(&config),
        &mut tmux_status,
        &mut open_terminal,
    )
    .map(|done| done + &project)
}

/// v7.7 ticket 170: run a program (each argument one argument, no shell) in a new tmux
/// window `window` of session `vibe` in `dir`, and show the session in a terminal.
pub fn show_program(window: &str, dir: &str, argv: &[&str]) -> Result<String> {
    let config = crate::mappings::read_config(&crate::mappings::config_path()?)?;
    show_command(
        window,
        dir,
        argv,
        &startup_env(&config),
        &mut tmux_status,
        &mut open_terminal,
    )
}
/// tmux's answer: success, then its stdout (or stderr on failure, for the error message).
pub fn tmux_status(args: &[&str]) -> Result<(bool, String)> {
    let output = tmux(args)?;
    let text = if output.status.success() {
        &output.stdout
    } else {
        &output.stderr
    };
    Ok((
        output.status.success(),
        String::from_utf8_lossy(text).trim().to_string(),
    ))
}
/// v7.7 ticket 182: go to a tmux agent's window (`select-window`, the window one argument),
/// then show session `vibe` unless a terminal is already attached. An agent whose window
/// isn't there is named; nothing else runs.
/// v9 ticket 181: with a terminal showing session `vibe`, `front` brings that terminal forward
/// before the window is selected (its notice, when it couldn't); without one a terminal opens.
/// v9 ticket 182: an agent that isn't there is started by `start` first (false: it can't be).
fn tmux_jump(
    window: &str,
    tmux: &mut dyn FnMut(&[&str]) -> Result<(bool, String)>,
    open: &mut dyn FnMut() -> Result<()>,
    front: &mut dyn FnMut() -> Result<Option<String>>,
    start: &mut dyn FnMut() -> Result<bool>,
) -> Result<String> {
    let (id, went) = match vibe_window(window, tmux)? {
        Some(id) => (id, "went to"),
        None if !start()? => return Err(format!("tmux: agent {window} isn't running").into()),
        None => {
            let id = vibe_window(window, tmux)?;
            let why = "ended at once, or two windows have its name; look in tmux";
            (id.ok_or(format!("tmux: agent {window} {why}"))?, "started")
        }
    };
    let (listed, clients) = tmux(&["list-clients", "-t", "=vibe", "-F", "#{client_name}"])?;
    let shown = listed && !clients.trim().is_empty();
    let notice = match shown {
        true => front()?,
        false => None,
    };
    if !tmux(&["select-window", "-t", &id])?.0 {
        return Err(format!("tmux: agent {window} isn't running").into());
    }
    if shown {
        return Ok(match notice {
            Some(notice) => format!("tmux: {went} {window}; {notice}"),
            None => format!("tmux: {went} {window}"),
        });
    }
    open()
        .map_err(|e| format!("tmux: {went} {window}, not shown: {e}. Run: tmux attach -t vibe"))?;
    Ok(format!(
        "tmux: {went} {window}; terminal opened on session vibe"
    ))
}
/// An agent a job started and nobody has shown yet.
#[derive(Clone)]
struct Started {
    job: u64,
    /// None: one in tmux, where a terminal shows them all.
    rex: Option<String>,
}
type Held = Arc<std::sync::Mutex<Vec<Started>>>;
thread_local! {
    /// The current job and its pending pop-ups. Go to may consume one before the job ends.
    static STARTED: std::cell::RefCell<(u64, Held)> = std::cell::RefCell::default();
}
fn held<T>(change: impl FnOnce(u64, &mut Vec<Started>) -> T) -> T {
    STARTED.with_borrow(|(job, held)| {
        change(*job, &mut held.lock().unwrap_or_else(|e| e.into_inner()))
    })
}
fn started(rex: Option<&str>) {
    let rex = rex.map(str::to_owned);
    held(|job, held| held.push(Started { job, rex }));
}
/// Go to opened its terminal, for whichever job started it: no second one opens.
pub(crate) fn shown_in_rex(agent: &str) {
    held(|_, held| held.retain(|s| s.rex.as_deref() != Some(agent)));
}
/// v9 ticket 24: a job's result, with why the started agents aren't shown: they run all the same.
fn with_shown(said: Result<String>, shown: Result<()>) -> Result<String> {
    let Err(e) = shown else {
        return said;
    };
    match said {
        Ok(said) => Ok(format!("{said}; not shown: {e}")),
        Err(error) => Err(format!("{error}; not shown: {e}").into()),
    }
}
/// Shows the agents this job started. Recheck cancellation after finding each terminal.
fn pop_up(
    config: &crate::mappings::Config,
    (in_tmux, in_rex): (bool, &[String]),
    cancelled: &dyn Fn() -> bool,
    tmux: Tmux,
    attach: &mut dyn FnMut(&str) -> Result<Vec<String>>,
    open: &dyn Fn(&[&str]) -> Result<()>,
) -> Result<()> {
    if !config.tmux_popup || cancelled() {
        return Ok(());
    }
    let mut failed = Vec::new();
    if in_tmux {
        match tmux(&["list-clients", "-t", "=vibe", "-F", "#{client_name}"]) {
            Ok((true, clients)) if !clients.trim().is_empty() => {}
            Ok(_) if !cancelled() => failed.extend(open(&ATTACH).err().map(|e| e.to_string())),
            Ok(_) => {}
            Err(e) => failed.push(e.to_string()),
        }
    }
    for name in in_rex.iter().take_while(|_| !cancelled()) {
        let result = attach(name).and_then(|argv| {
            let _opening = crate::rex::Opening::set(name);
            if cancelled() {
                return Ok(());
            }
            open(&argv.iter().map(String::as_str).collect::<Vec<_>>())
        });
        failed.extend(result.err().map(|e| format!("{name}: {e}")));
    }
    if failed.is_empty() || cancelled() {
        Ok(())
    } else {
        Err(failed.join("; ").into())
    }
}
/// Send the command to tmux, then show the session: open a terminal attached to it unless a
/// client already is. Only a successful open is reported as shown.
fn show_command(
    window: &str,
    dir: &str,
    command: &[&str],
    env: &[String],
    tmux: &mut dyn FnMut(&[&str]) -> Result<(bool, String)>,
    open: &mut dyn FnMut() -> Result<()>,
) -> Result<String> {
    if !Path::new(dir).is_dir() {
        return Err(format!("working directory {dir} is missing").into());
    }
    let (session, _) = tmux(&["has-session", "-t", "=vibe"])?;
    let args = command_tmux_args(session, window, dir, command, env);
    let (ok, output) = tmux(&args)?;
    if !ok {
        return Err(format!("tmux {}: {output}", args.join(" ")).into());
    }
    let (listed, clients) = tmux(&["list-clients", "-t", "=vibe", "-F", "#{client_name}"])?;
    if listed && !clients.trim().is_empty() {
        return Ok(format!(
            "Command started in tmux window {window}; session vibe already attached"
        ));
    }
    Ok(match open() {
        Ok(()) => {
            format!("Command started in tmux window {window}; {TERMINAL_OPENED}")
        }
        Err(error) => format!(
            "Command sent to tmux window {window}, sent to tmux, not shown: {error}. Run: tmux attach -t vibe"
        ),
    })
}

/// What a terminal opened on the `vibe` session runs.
const ATTACH: [&str; 4] = ["tmux", "attach-session", "-t", "=vibe"];

/// Go to, Command and pop-ups share the pending attach for session vibe.
fn open_terminal() -> Result<()> {
    open_terminal_unless(&|| false)
}

fn open_terminal_unless(cancelled: &dyn Fn() -> bool) -> Result<()> {
    // shortcut: assumes a fresh launch is still attaching for five seconds. Track its client to support immediate reopen.
    static OPENED: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);
    let mut opened = OPENED.lock().unwrap_or_else(|e| e.into_inner());
    if cancelled() || opened.is_some_and(|at| at.elapsed() < Duration::from_secs(5)) {
        return Ok(());
    }
    crate::system::desktop::open_terminal_running_unless(&ATTACH, cancelled)?;
    *opened = Some(Instant::now());
    Ok(())
}
/// v9 ticket 188: the flag that opens the session on the page "What needs me?".
pub const NEEDS_ME_PAGE: &str = "--needs-me";
/// v7.9 ticket 25: Open VibeConsole: this program's terminal session in a visible terminal,
/// its own unit, so it outlives the login service it pauses. Each argument one argument.
fn open_vibeconsole(page: Option<&str>) -> Result<String> {
    let exe = std::env::current_exe()?;
    let exe = exe.to_str().ok_or("VibeConsole's path is not text")?;
    let argv = [Some(exe), page].into_iter().flatten().collect::<Vec<_>>();
    open_terminal_running(&argv)?;
    Ok("VibeConsole opened in a terminal; it takes over from the login service".into())
}

fn read_prompt(path: &Path) -> Result<Vec<u8>> {
    // 15 Dec 2026: a prompt whose file is gone names its stage and the prompt.
    let contents =
        fs::read(path).map_err(|e| format!("file I/O: prompt {}: {e}", path.display()))?;
    if contents.is_empty() || contents.iter().all(u8::is_ascii_whitespace) {
        return Err(format!("prompt {} is empty", path.display()).into());
    }
    std::str::from_utf8(&contents)?;
    Ok(contents)
}

// ponytail: fixed waits; tmux cannot tell when an agent's TUI is ready. Tune here, or use a
// sequence wait step (ticket 04) when a slower agent needs longer.
const AGENT_START: Duration = Duration::from_millis(if cfg!(test) { 20 } else { 4000 });
const PASTE_SETTLE: Duration = Duration::from_millis(200);

fn wait(duration: Duration, cancelled: &dyn Fn() -> bool) -> Result<()> {
    let end = Instant::now() + duration;
    while Instant::now() < end {
        if cancelled() {
            return Err("prompt cancelled".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

/// Where a prompt for an agent goes, once the agent is running (v7 ticket 49).
enum Reached {
    /// Its tmux window in the `vibe` session, its `@N` id (None: two windows of that name, so
    /// nothing is pasted) and whether this call started it.
    Tmux(String, Option<String>, bool),
    /// Its Orca terminal handle.
    Orca(String),
    /// Its name in herdr's older terminal version, which checks it runs when prompted.
    Herdr(String),
    /// v9 ticket 20: its terminal in herdr-core, and whether this call started it.
    HerdrCore(String, bool),
    /// v7.9 ticket 141: its app-server thread id, and whether this call started it.
    AppServer(String, bool),
    /// v9 ticket 21: its T3 Code thread, in this folder with this model.
    T3 { folder: String, launch: String },
    /// v9 ticket 22: its terminal in Rex, and whether this call started it.
    Rex(crate::rex::Place, bool),
    /// v9 ticket 104: its Home Chat in Orca.
    Bot(String),
}
impl Reached {
    fn remember_popup(&self, agent: &str) {
        match self {
            Self::Tmux(.., true) => started(None),
            Self::Rex(_, true) => started(Some(agent)),
            _ => {}
        }
    }
}

/// 15 Dec 2026: tmux, Orca and Rex agents are checked and started one at a time (two of the
/// Dispatcher's lanes could both find no `vibe` session and both make it); the caller drops
/// it before waiting for its agent to start. App-server and herdr ones don't take it.
fn start_turn(cancelled: &dyn Fn() -> bool) -> Result<std::sync::MutexGuard<'static, ()>> {
    static START: std::sync::Mutex<()> = std::sync::Mutex::new(());
    loop {
        match START.try_lock() {
            Ok(alone) => return Ok(alone),
            Err(std::sync::TryLockError::Poisoned(alone)) => return Ok(alone.into_inner()),
            Err(_) if cancelled() => return Err("cancelled".into()),
            Err(_) => thread::sleep(Duration::from_millis(20)),
        }
    }
}
fn orca_needs_folder(agent: &str) -> String {
    format!("Orca agent {agent} needs a folder; set one in Settings or Agents")
}
/// v9 ticket 182: the one live `kind` session in `folder` or a folder inside it (or `anywhere`),
/// counted as 1 Live counts them. None: Orca says there is none; several are never guessed.
fn orca_running(
    kind: &str,
    folder: &str,
    anywhere: bool,
    mut orca: impl FnMut(&[String]) -> Result<String>,
) -> Result<Option<crate::status::OrcaSession>> {
    let reply = orca_reply(orca(&strings(&["worktree", "ps", "--json"])))
        .map_err(|e| format!("Orca worktree ps: {e}"))?;
    let live = crate::status::orca_live_sessions(&reply)
        .ok_or("Orca worktree ps: its reply doesn't say which sessions are live")?;
    let mut here = (live.into_iter()).filter(|pane| {
        pane.kind == kind && (anywhere || Path::new(&pane.workspace).starts_with(folder))
    });
    let first = here.next();
    match here.next() {
        Some(_) => Err(format!(
            "Orca: more than one {kind} session in {folder}; choose its session in 3 Agents"
        )
        .into()),
        None => Ok(first),
    }
}
/// The terminal of the Orca agent `kind` in `folder`, started when there is none.
fn orca_start(kind: &str, folder: &str, cancelled: &dyn Fn() -> bool) -> Result<String> {
    let mut turn = Some(start_turn(cancelled)?);
    orca_reach(
        kind,
        folder,
        |args| command(&orca_program()?, args, &cancelled),
        || {
            turn.take(); // launched: the next agent may start while this one settles
            wait(AGENT_START, cancelled)
        },
    )
}
/// Make sure the agent runs in its host and say where to send to.
/// `to`: what for; a host that can't do that refuses here, before anything starts.
fn reach_agent(
    agent_name: &str,
    to: crate::mappings::Ability,
    cancelled: &dyn Fn() -> bool,
) -> Result<Reached> {
    let config = crate::mappings::read_config(&crate::mappings::config_path()?)?;
    let agent = config
        .agents
        .iter()
        .find(|a| a.name == agent_name)
        .ok_or("target agent was removed; edit this mapping")?;
    if let Some(why) = agent.host.cannot(to) {
        return Err(format!("send prompt: {why}").into());
    }
    match agent.host {
        crate::mappings::Host::Tmux => {
            let mut turn = Some(start_turn(cancelled)?);
            ensure_agent(&config, agent, &mut |args| tmux(args), &mut || {
                turn.take(); // started: the next agent may start while this one settles
                wait(AGENT_START, cancelled)
            })
            .map(|(window, id, started)| Reached::Tmux(window, id, started))
        }
        crate::mappings::Host::OrcaBot => {
            let id = agent.session.as_deref().unwrap_or_default();
            crate::bots::home_chat(agent_name, id, &mut |args| orca_command(args, &cancelled))
                .map(Reached::Bot)
        }
        crate::mappings::Host::Orca => {
            // v9 ticket 102: a chosen session needs no folder.
            if let Some(session) = &agent.session {
                return orca_chosen(&agent.launch, session, |args| {
                    orca_command(args, &cancelled)
                })
                .map(Reached::Orca);
            }
            let folder =
                (config.agent_directory(agent)?).ok_or_else(|| orca_needs_folder(agent_name))?;
            orca_start(&agent.launch, &folder, cancelled).map(Reached::Orca)
        }
        crate::mappings::Host::Rex => {
            let mut turn = Some(start_turn(cancelled)?);
            crate::rex::reach(
                agent,
                config.agent_directory(agent)?.as_deref(),
                &startup_env(&config),
                &mut |args| crate::rex::run(args, cancelled),
                &crate::rex::ours,
                &mut || {
                    turn.take(); // started: the next agent may start while this one settles
                    wait(AGENT_START, cancelled)
                },
            )
            .map(|(place, started)| Reached::Rex(place, started))
        }
        crate::mappings::Host::Herdr if crate::herdr::core() => {
            let mut turn = Some(start_turn(cancelled)?);
            crate::herdr::reach(
                agent,
                config.agent_directory(agent)?.as_deref(),
                &startup_env(&config),
                &mut |args| crate::herdr::run(args, cancelled),
                &mut crate::herdr::window_does,
                cancelled,
                &mut || {
                    turn.take(); // started: the next agent may start while this one settles
                    wait(AGENT_START, cancelled)
                },
            )
            .map(|(at, started)| Reached::HerdrCore(at, started))
        }
        crate::mappings::Host::Herdr => {
            herdr_running(&agent.name, &mut |args| command("herdr", args, &cancelled))?;
            Ok(Reached::Herdr(agent.name.clone()))
        }
        host => {
            let folder = config.agent_directory(agent)?.ok_or_else(|| {
                let host = host.text();
                format!("{host} agent {agent_name} needs a folder; set one in Settings or Agents")
            })?;
            if !host.backend().threads {
                let launch = agent.launch.clone();
                return Ok(Reached::T3 { folder, launch });
            }
            crate::app_server::ensure(&agent.name, &folder, cancelled)
                .map(|(thread, started)| Reached::AppServer(thread, started))
        }
    }
}

/// v9 ticket 17: the worker's part of Start my project ([`crate::projects::start`]).
fn start_project(name: &str, cancelled: &dyn Fn() -> bool) -> Result<String> {
    let config = crate::mappings::read_config(&crate::mappings::config_path()?)?;
    crate::projects::start(
        &config,
        name,
        &mut |args| {
            // `orca open` waits for Orca to be ready.
            let limit = match args[0] == "open" {
                true => Duration::from_secs(60),
                false => DISPATCH_LIMIT,
            };
            let command = crate::program(&orca_program()?);
            let data = dispatch_bytes(command, args, &cancelled, 65536, limit)?;
            Ok(String::from_utf8_lossy(&data).trim().to_string())
        },
        &mut |agent| {
            reach_agent(agent, crate::mappings::Ability::Start, cancelled).map(|reached| {
                reached.remember_popup(agent);
                ensure_report(agent, &reached)
            })
        },
        cancelled,
    )
}

/// Start the agent's tmux window when missing (`tmux` runs one tmux call, each argument one
/// argument; `started` waits for a new agent to start); returns its window name, its `@N` id
/// and whether it was started now. v7.9 ticket 221: the id comes from this one listing, or
/// from the start itself (`-P`), so a prompt never lists the windows again.
fn ensure_agent(
    config: &crate::mappings::Config,
    agent: &crate::mappings::Agent,
    tmux: &mut dyn FnMut(&[&str]) -> Result<std::process::Output>,
    started: &mut dyn FnMut() -> Result<()>,
) -> Result<(String, Option<String>, bool)> {
    // Lets `agent-status -` hooks know which agent they run in.
    let tag = format!("{}={}", crate::status::AGENT_ENV, agent.name);
    let env = startup_env(config);
    // The directory matters only when a window starts; a running agent ignores it.
    let start = |session: bool,
                 tmux: &mut dyn FnMut(&[&str]) -> Result<std::process::Output>|
     -> Result<Option<String>> {
        let dir = config.agent_directory(agent)?;
        if let Some(dir) = &dir
            && !Path::new(dir).is_dir()
        {
            return Err(
                format!("agent directory {dir} is missing; fix it in Settings or Agents").into(),
            );
        }
        let args = agent_tmux_args(
            session,
            &agent.window,
            &tag,
            &agent.launch,
            dir.as_deref(),
            &env,
        );
        let args = args.iter().map(String::as_str).collect::<Vec<_>>();
        let output = tmux(&args)?;
        if !output.status.success() {
            return Err(format!(
                "tmux {}: {}",
                args[0],
                String::from_utf8_lossy(&output.stderr).trim()
            )
            .into());
        }
        // The id `-P -F #{window_id}` printed; anything else is never used as a target.
        let id = String::from_utf8(output.stdout)?.trim().to_owned();
        Ok(Some(id).filter(|id| id.starts_with('@')))
    };
    let (id, new) = if !tmux(&["has-session", "-t", "=vibe"])?.status.success() {
        (start(false, tmux)?, true)
    } else {
        let windows = tmux(&["list-windows", "-t", "=vibe", "-F", WINDOW_IDS])?;
        if !windows.status.success() {
            return Err("cannot list vibe tmux windows".into());
        }
        let listed = String::from_utf8(windows.stdout)?;
        let missing = !(listed.lines()).any(|line| {
            line.split_once('\t')
                .is_some_and(|(_, name)| name == agent.window)
        });
        if missing {
            (start(true, tmux)?, true)
        } else {
            (window_id(&listed, &agent.window).map(str::to_owned), false)
        }
    };
    if new {
        started()?;
    }
    Ok((agent.window.clone(), id, new))
}
/// v7.9 ticket 04: what an Ensure agent step did, and where to see it.
fn ensure_report(name: &str, reached: &Reached) -> String {
    match reached {
        Reached::Tmux(window, _, true) => {
            format!("started {name} in tmux window vibe:{window} (Live › Go to shows it)")
        }
        Reached::Tmux(window, _, false) => {
            format!("{name} already running in tmux window vibe:{window}")
        }
        Reached::Orca(handle) => format!("{name} ready in Orca (terminal {handle})"),
        Reached::Bot(_) => format!("{name} has its chat in Orca"),
        Reached::HerdrCore(_, true) => format!("started {name} in herdr (Live › Go to shows it)"),
        Reached::Herdr(_) | Reached::HerdrCore(..) => format!("{name} already running in herdr"),
        Reached::Rex(_, true) => format!("started {name} in Rex (Live › Go to shows it)"),
        Reached::Rex(_, false) => format!("{name} already running in Rex"),
        Reached::AppServer(thread, true) => format!("started {name} (app-server, thread {thread})"),
        Reached::AppServer(thread, false) => {
            format!("{name} already running (app-server, thread {thread})")
        }
        Reached::T3 { .. } => match crate::t3::saved_thread(name) {
            Some(_) => format!("{name} has its thread in T3 Code"),
            None => format!("{name}: its first prompt starts its thread in T3 Code"),
        },
    }
}

/// tmux argv starting an agent: a new `vibe` session, or a window in it when `session` exists.
fn agent_tmux_args(
    session: bool,
    window: &str,
    tag: &str,
    launch: &str,
    dir: Option<&str>,
    env: &[String],
) -> Vec<String> {
    let mut args = if session {
        strings(&["new-window", "-t", "=vibe:"])
    } else {
        strings(&["new-session", "-d", "-s", "vibe"])
    };
    // v7.9 ticket 221: print the new window's id, the target a prompt pastes into.
    args.extend(strings(&["-P", "-F", "#{window_id}", "-n", window]));
    if let Some(dir) = dir {
        args.extend(strings(&["-c", dir]));
    }
    args.extend(strings(&["-e", tag]));
    for variable in env {
        args.extend(strings(&["-e", variable]));
    }
    args.push(launch.into());
    args
}

fn send_prompt(
    file: &str,
    agent_name: &str,
    enter: bool,
    cancelled: &dyn Fn() -> bool,
) -> Result<String> {
    if !crate::mappings::simple_name(file) {
        return Err("invalid prompt file or agent".into());
    }
    with_pasted(&prompts_dir()?.join(file), cancelled, |path| {
        send_prompt_at(path, file, agent_name, enter, cancelled)
    })
    .map(|(done, _, project)| done + &project)
}

/// v9 ticket 23: `link` opened by `app`, which is named when it isn't installed.
fn open_in(app: ChatApp, link: &str, cancelled: &dyn Fn() -> bool) -> Result<()> {
    if !opens_links(app.word(), &cancelled)? {
        return Err(app.missing().into());
    }
    open_link(link, &cancelled).map_err(|e| format!("open the {}: {e}", app.name()).into())
}
/// v9 ticket 23: a new session in `app` with the prompt filled in, for the user to send.
fn new_chat(app: ChatApp, file: &str, dir: &str, cancelled: &dyn Fn() -> bool) -> Result<String> {
    use crate::projects::{fill, values_beside_own, word_in_command};
    if !crate::mappings::simple_name(file) {
        return Err("invalid prompt file".into());
    }
    let path = crate::mappings::config_path()?;
    let config = crate::mappings::read_config(&path)?;
    let dir = match word_in_command(dir, &config) {
        Some(word) => fill(dir, &values_beside_own(&path, &config, word)?),
        None => dir.to_owned(),
    };
    let dir = crate::mappings::absolute_directory(&dir, &config)?;
    if !Path::new(&dir).is_dir() {
        return Err(format!("folder {dir} is missing; nothing was opened").into());
    }
    let ((), _, project) = with_pasted(&prompts_dir()?.join(file), cancelled, |path| {
        let text = hosted_text(std::str::from_utf8(&read_prompt(path)?)?, true)?;
        open_in(app, &app.new_session(&text, &dir)?, cancelled)
    })?;
    Ok(format!(
        "Asked the {} for a new session in {dir} with prompt {file}; press send there{project}",
        app.name()
    ))
}

/// Sends a sequence step's own text (v7 ticket 81) like a saved prompt, from a file of its
/// own in the user's runtime directory, deleted once sent; the saved prompt is never touched.
fn with_own_text<T>(text: &str, send: impl FnOnce(&Path) -> Result<T>) -> Result<T> {
    with_own_text_in(&crate::status::state_dir()?, text, send)
}
/// v7 ticket 94: `dir` holds the step's text while it's sent; tests pass a temporary one.
fn with_own_text_in<T>(dir: &Path, text: &str, send: impl FnOnce(&Path) -> Result<T>) -> Result<T> {
    static SENT: AtomicU64 = AtomicU64::new(0);
    fs::create_dir_all(dir)?;
    let n = SENT.fetch_add(1, Ordering::Relaxed);
    let path = dir.join(format!("step-prompt-{}-{n}", std::process::id()));
    write_atomic(&path, text)?;
    let sent = send(&path);
    let _ = fs::remove_file(&path);
    sent
}

/// v7.9 ticket 34: the most a `${SELECTION}` or `${CLIPBOARD}` may insert.
pub(crate) const MAX_PASTED_CHARS: usize = 20_000;
/// The prompt words, whether each is the primary selection, and how a notice names it.
const PASTED: [(&str, bool, &str); 2] = [
    ("${SELECTION}", true, "the selection"),
    ("${CLIPBOARD}", false, "the clipboard"),
];
/// v9 ticket 27: starts `${VARLOCK:NAME}`, an item varlock gives that it doesn't call a secret.
pub const VARLOCK: &str = "${VARLOCK:";
/// v7.9 ticket 34: the refusal for these words outside prompt text.
pub const PASTED_ONLY_IN_PROMPTS: &str = "${SELECTION}, ${CLIPBOARD} and ${VARLOCK:NAME} work only in prompt text, not in a command, directory or name";
/// v7.9 ticket 34: whether `text` holds a word that only prompt text may: `${SELECTION}`,
/// `${CLIPBOARD}` or (v9 ticket 27) `${VARLOCK:NAME}`.
pub fn has_pasted_word(text: &str) -> bool {
    PASTED.iter().any(|(word, ..)| text.contains(word)) || text.contains(VARLOCK)
}
/// v7.9 ticket 34: `send`s the prompt at `path`, with its words filled in when it fires; also
/// gives the clipboard text it read, if any, and (v9 ticket 17) ` · project <name>` when it used
/// the current project's name or folder.
fn with_pasted<T>(
    path: &Path,
    cancelled: &dyn Fn() -> bool,
    send: impl FnOnce(&Path) -> Result<T>,
) -> Result<(T, Option<String>, String)> {
    use crate::projects::{fill, values, word_in};
    let paste = |path: &Path| {
        with_pasted_in(
            crate::status::state_dir,
            path,
            |primary| wl_paste(primary, cancelled),
            |item| {
                let config = crate::mappings::load_config(&crate::mappings::config_path()?)?;
                crate::varlock::Varlock::system().prompt_text(&config, item, cancelled)
            },
            send,
        )
    };
    let text = String::from_utf8(read_prompt(path)?)?;
    let Some(word) = word_in(&text) else {
        return paste(path).map(|(sent, clipboard)| (sent, clipboard, String::new()));
    };
    let config_path = crate::mappings::config_path()?;
    let config = crate::mappings::read_config(&config_path)?;
    let values = values(&config_path, &config, word)?;
    let (sent, clipboard) = with_own_text(&fill(&text, &values), paste)?;
    Ok((sent, clipboard, format!(" · project {}", values[0].1)))
}
/// A prompt with none of the words is sent from its own file. Otherwise each word is read once
/// through `read` (true: the primary selection) or `varlock` and replaced in one pass, so inserted text is
/// never expanded again; the result is sent from a file of its own in `dir()` (asked only
/// then), deleted once sent. Empty, over 20,000 characters, not text or a failed read: nothing is sent, and the
/// notice gives the size, never the text.
fn with_pasted_in<T>(
    dir: impl FnOnce() -> Result<PathBuf>,
    path: &Path,
    read: impl FnMut(bool) -> Result<Vec<u8>>,
    varlock: impl FnMut(&str) -> Result<String>,
    send: impl FnOnce(&Path) -> Result<T>,
) -> Result<(T, Option<String>)> {
    let text = String::from_utf8(read_prompt(path)?)?;
    if !has_pasted_word(&text) {
        return Ok((send(path)?, None));
    }
    let (out, clipboard) = fill_pasted(&text, read, varlock)?;
    Ok((with_own_text_in(&dir()?, &out, send)?, clipboard))
}
/// `text` with its words filled in, each read once, and the clipboard text it read, if any.
pub fn fill_pasted(
    text: &str,
    mut read: impl FnMut(bool) -> Result<Vec<u8>>,
    mut varlock: impl FnMut(&str) -> Result<String>,
) -> Result<(String, Option<String>)> {
    let mut values: [Option<String>; 2] = [None, None];
    let mut items = std::collections::BTreeMap::new();
    let (mut out, mut rest) = (String::new(), text);
    while let Some((at, i)) = (PASTED.iter().map(|(word, ..)| *word))
        .chain([VARLOCK])
        .enumerate()
        .filter_map(|(i, word)| rest.find(word).map(|at| (at, i)))
        .min()
    {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        if let Some(&(word, primary, what)) = PASTED.get(i) {
            if values[i].is_none() {
                values[i] = Some(pasted_text(read(primary), what)?);
            }
            out.push_str(values[i].as_deref().unwrap_or_default());
            rest = &rest[word.len()..];
            continue;
        }
        let (item, after) = (rest[VARLOCK.len()..].split_once('}'))
            .filter(|(item, _)| crate::varlock::valid_item(item))
            .ok_or("validation: write ${VARLOCK:NAME} with a name of letters, digits and _; nothing sent")?;
        if !items.contains_key(item) {
            let value = varlock(item).map_err(|e| format!("{e}; nothing sent"))?;
            let what = format!("varlock's {item}");
            items.insert(item, pasted_text(Ok(value.into_bytes()), &what)?);
        }
        out.push_str(&items[item]);
        rest = after;
    }
    out.push_str(rest);
    let [_, clipboard] = values;
    Ok((out, clipboard))
}
/// v7.9 ticket 256: the clipboard's text before a focused-window prompt replaces it, read as
/// `${CLIPBOARD}` is (text only, same limits); empty, not text or unreadable: None, and the
/// prompt stays on the clipboard. Never saved, logged or shown.
fn earlier_clipboard(cancelled: &dyn Fn() -> bool) -> Option<String> {
    pasted_text(wl_paste(false, cancelled), "the clipboard").ok()
}
/// v7.9 ticket 34: presses paste, then Enter if asked, once the clipboard holds the prompt.
/// The clipboard's earlier text (ticket 256: for every focused-window prompt) is copied back
/// once the window has read the prompt, so Ctrl+V and the next `${CLIPBOARD}` still give what
/// the user copied (as plain text, with Windows line ends made plain).
fn paste_focused(
    shift: bool,
    enter: bool,
    clipboard: Option<String>,
    cancelled: &dyn Fn() -> bool,
    tap: &dyn Fn(Vec<crate::key::Key>) -> Result<()>,
    wl_copy: impl FnOnce() -> Command,
) -> Result<()> {
    tap(crate::keyboard::paste_keys(shift))?;
    if enter || clipboard.is_some() {
        // ponytail: the same fixed settle as Enter; nothing tells when the window has read it.
        wait(PASTE_SETTLE, cancelled)?;
    }
    if let Some(text) = clipboard {
        copy_back(&text, wl_copy())?;
    }
    if enter {
        tap(vec![crate::key::Key::KEY_ENTER])?;
    }
    Ok(())
}
/// The user's clipboard text back on the clipboard, given on `wl-copy`'s input (never an
/// argument).
fn copy_back(text: &str, mut wl_copy: Command) -> Result<()> {
    use std::io::Write;
    let mut child = (wl_copy.stdin(Stdio::piped()))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("restore the clipboard: wl-copy unavailable ({e})"))?;
    // The input closes when written, so wl-copy takes it and serves it.
    let written = (child.stdin.take()).map(|mut input| input.write_all(text.as_bytes()));
    let status = child.wait()?;
    if !matches!(written, Some(Ok(()))) || !status.success() {
        return Err(format!("restore the clipboard: wl-copy failed: {status}").into());
    }
    Ok(())
}
/// What a `wl-paste` read gave, checked; `what` names it in the notice.
fn pasted_text(read: Result<Vec<u8>>, what: &str) -> Result<String> {
    let refuse =
        |why: String| -> Box<dyn std::error::Error> { format!("{why}; nothing sent").into() };
    let over = format!("over {} characters", grouped(MAX_PASTED_CHARS));
    let bytes = read.map_err(|e| match e.downcast_ref::<io::Error>() {
        // `wl_paste` stopped reading at the limit.
        Some(e) if e.kind() == io::ErrorKind::FileTooLarge => refuse(format!("{what} is {over}")),
        _ => refuse(format!("read {what}: {e}")),
    })?;
    let not_text = || {
        refuse(format!(
            "{what} is not text ({} bytes)",
            grouped(bytes.len())
        ))
    };
    // Windows line ends become plain ones; a lone carriage return is not text.
    let text = (std::str::from_utf8(&bytes).map_err(|_| not_text())?).replace("\r\n", "\n");
    if text.trim().is_empty() {
        return Err(refuse(format!("{what} is empty")));
    }
    // A terminal would act on control characters (escape sequences) rather than show them.
    if text
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
    {
        return Err(not_text());
    }
    let chars = text.chars().count();
    if chars > MAX_PASTED_CHARS {
        return Err(refuse(format!(
            "{what} is {} characters, {over}",
            grouped(chars)
        )));
    }
    Ok(text)
}
/// 20006 → "20,006".
fn grouped(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// v9 ticket 98: what a skill run from 0 AI reads: the selection (`primary`) or the clipboard.
pub fn read_pasted(primary: bool) -> Result<Vec<u8>> {
    wl_paste(primary, &|| false)
}

pub fn dictated_text(bytes: Vec<u8>) -> Result<String> {
    pasted_text(Ok(bytes), "dictated text")
}

/// Read the selection before the listening window takes focus.
pub fn dictated_selection() -> Result<String> {
    pasted_text(wl_paste(true, &|| false), "the selection")
}

fn send_prompt_at(
    path: &Path,
    file: &str,
    agent_name: &str,
    enter: bool,
    cancelled: &dyn Fn() -> bool,
) -> Result<String> {
    if !crate::mappings::simple_name(file) || !crate::mappings::simple_name(agent_name) {
        return Err("invalid prompt file or agent".into());
    }
    let text = read_prompt(path)?;
    deliver_prompt(Some(path), &text, agent_name, enter, cancelled)
        .map(|went| format!("Prompt {file} {went}"))
}

/// Returns where it went, no more than the host reported: "sent to claude in Orca · turn
/// started".
fn deliver_prompt(
    path: Option<&Path>,
    text: &[u8],
    agent_name: &str,
    enter: bool,
    cancelled: &dyn Fn() -> bool,
) -> Result<String> {
    if cancelled() {
        return Err("prompt cancelled".into());
    }
    let to = match enter {
        true => crate::mappings::Ability::Send,
        false => crate::mappings::Ability::SendWithoutEnter,
    };
    let reached = reach_agent(agent_name, to, cancelled)?;
    // v9 ticket 158: from here, not from the press: an agent started for it reports its start.
    let at = std::time::SystemTime::now();
    let went = deliver_to(&reached, path, text, agent_name, enter, cancelled)?;
    reached.remember_popup(agent_name);
    DELIVERED.with_borrow_mut(|to| to.push((agent_name.to_owned(), at)));
    Ok(went)
}
fn deliver_to(
    reached: &Reached,
    path: Option<&Path>,
    text: &[u8],
    agent_name: &str,
    enter: bool,
    cancelled: &dyn Fn() -> bool,
) -> Result<String> {
    let (window, id) = match reached {
        Reached::Tmux(window, id, _) => (window, id),
        Reached::Orca(handle) => {
            let text = hosted_text(std::str::from_utf8(text)?, enter)?;
            if cancelled() {
                return Err("prompt cancelled".into());
            }
            let went = orca_send(handle, &text, enter, |args| {
                let orca = crate::program(&orca_program()?);
                let limit = DISPATCH_LIMIT + TURN_START;
                dispatch_bytes(orca, args, &cancelled, 65536, limit)
                    .map(|out| String::from_utf8_lossy(&out).trim().to_owned())
            })?;
            return Ok(went.replace("{}", agent_name));
        }
        Reached::Bot(chat) => {
            let text = hosted_text(std::str::from_utf8(text)?, true)?;
            if cancelled() {
                return Err("prompt cancelled".into());
            }
            return crate::bots::send(agent_name, chat, &text, &mut |args| {
                orca_command(args, &cancelled)
            });
        }
        Reached::Herdr(name) => {
            if path.is_none() {
                return Err("dictation is unavailable on herdr".into());
            }
            let text = hosted_text(std::str::from_utf8(text)?, true)?;
            herdr_prompt(name, &text, |args| command("herdr", args, &cancelled))?;
            return Ok(format!("sent to {agent_name} in herdr"));
        }
        Reached::HerdrCore(at, _) => {
            let text = hosted_text(std::str::from_utf8(text)?, true)?;
            if cancelled() {
                return Err("prompt cancelled".into());
            }
            crate::herdr::send(at, &text, &mut |args| crate::herdr::run(args, cancelled))
                .map_err(|e| format!("send in herdr: {e}"))?;
            return Ok(format!("sent to {agent_name} in herdr"));
        }
        Reached::Rex(place, _) => {
            let text = hosted_text(std::str::from_utf8(text)?, true)?;
            if cancelled() {
                return Err("prompt cancelled".into());
            }
            crate::rex::send(place, &text, enter, &mut |args| {
                crate::rex::run(args, cancelled)
            })
            .map_err(|e| format!("send in Rex: {e}"))?;
            return Ok(format!("sent to {agent_name} in Rex"));
        }
        // v7.9 ticket 142: the prompt is a turn on the agent's thread.
        Reached::AppServer(..) => {
            let text = hosted_text(std::str::from_utf8(text)?, true)?;
            if cancelled() {
                return Err("prompt cancelled".into());
            }
            crate::app_server::send_turn(agent_name, &text)?;
            return Ok(format!("sent to {agent_name} as a turn (app-server)"));
        }
        Reached::T3 { folder, launch } => {
            let text = hosted_text(std::str::from_utf8(text)?, true)?;
            if cancelled() {
                return Err("prompt cancelled".into());
            }
            let went = crate::t3::prompt(agent_name, folder, launch, &text, &mut |args| {
                crate::t3::run(args, crate::t3::LIMIT, cancelled)
            })?;
            return Ok(format!("sent to {agent_name} in T3 Code · {went}"));
        }
    };
    if cancelled() {
        return Err("prompt cancelled".into());
    }
    let file_arg = path
        .map(|p| p.to_str().ok_or("prompt path is not UTF-8"))
        .transpose()?;
    // 15 Dec 2026: each send its own buffer, since two agents' prompts may now run at once
    // (the Dispatcher's per-agent lanes); a shared name could paste one into the other.
    static NEXT_BUFFER: AtomicU64 = AtomicU64::new(0);
    let dictated = file_arg.is_none();
    let buffer = format!(
        "vibeconsole-{}-{}-{}",
        if dictated { "dictation" } else { "prompt" },
        std::process::id(),
        NEXT_BUFFER.fetch_add(1, Ordering::Relaxed)
    );
    let sent = prompt_into_window(
        file_arg.unwrap_or("-"),
        window,
        id.as_deref(),
        enter,
        cancelled,
        &mut |args| {
            let args: Vec<_> = args
                .iter()
                .map(|&arg| {
                    if arg == "vibeconsole-prompt" {
                        buffer.as_str()
                    } else {
                        arg
                    }
                })
                .collect();
            if dictated && args.first() == Some(&"load-buffer") {
                use std::io::Write;
                let mut child = crate::program("tmux")
                    .args(&args)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()?;
                let written = child
                    .stdin
                    .take()
                    .ok_or("tmux stdin unavailable")?
                    .write_all(text);
                let status = child.wait()?;
                written?;
                Ok((status.success(), "could not load the dictated text".into()))
            } else {
                tmux_status(&args)
            }
        },
    );
    if sent.is_err() {
        // Successful paste deletes its buffer. A cancelled or failed paste may not.
        let _ = tmux_status(&["delete-buffer", "-b", &buffer]);
    }
    sent?;
    Ok(match enter {
        true => format!("sent to {agent_name}; tmux attach -t vibe"),
        false => format!("typed into {agent_name}, not submitted; tmux attach -t vibe"),
    })
}
/// v7.9 ticket 201: paste into the agent's window by its id (`2` or `a.b` as a target would
/// be misread); no id gets nothing. Ticket 221: the id is the one `ensure_agent` found.
fn prompt_into_window(
    path: &str,
    window: &str,
    id: Option<&str>,
    enter: bool,
    cancelled: &dyn Fn() -> bool,
    tmux: &mut dyn FnMut(&[&str]) -> Result<(bool, String)>,
) -> Result<()> {
    let id = id.ok_or_else(|| format!("tmux: agent window {window} isn't in session vibe"))?;
    paste_into_tmux(path, id, enter, cancelled, &mut |args| match tmux(args)? {
        (true, _) => Ok(()),
        (false, error) => Err(format!("tmux {}: {error}", args.join(" ")).into()),
    })
}
/// The tmux half of a prompt send: load the file into a buffer, paste it into `target`, then
/// Enter as its own key once the paste has landed. v7 ticket 94: `run` stands in for tmux.
fn paste_into_tmux(
    path: &str,
    target: &str,
    enter: bool,
    cancelled: &dyn Fn() -> bool,
    run: &mut dyn FnMut(&[&str]) -> Result<()>,
) -> Result<()> {
    let commands = prompt_tmux_args(path, target, enter);
    run(&commands[0])?;
    if cancelled() {
        return Err("prompt cancelled".into());
    }
    run(&commands[1])?;
    if enter {
        // Enter after the paste has landed is a separate key, never part of the paste.
        // v7.9 ticket 327: no cancel once pasted: the line would sit in the agent's input.
        std::thread::sleep(PASTE_SETTLE);
        run(&commands[2])?;
    }
    Ok(())
}

// The worker then asks the session to press the paste shortcut (and Enter) on its keyboard.
// The earlier clipboard text is put back after PASTE_SETTLE (ticket 256; `paste_focused`).
// ponytail: a fixed 200 ms; an app that reads the clipboard later pastes (and with Enter
// submits) the earlier text instead. Revisit if a paste-completion signal becomes available.
fn copy_prompt(path: &Path, mut wl_copy: Command) -> Result<()> {
    read_prompt(path)?;
    let status = wl_copy
        .arg("--trim-newline")
        .stdin(fs::File::open(path)?)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("wl-copy unavailable ({e}); install wl-clipboard"))?;
    if !status.success() {
        return Err(format!("wl-copy failed: {status}").into());
    }
    Ok(())
}

struct Job {
    confirmed_flow_repair: bool,
    action: Action,
    node: Option<PathBuf>,
    epoch: u64,
    /// v7.9 ticket 298: `Dispatcher::drop_queued`'s count when it was queued.
    queued: u64,
    /// v9 ticket 182: `Dispatcher::drop_queued_here`'s count when it was queued.
    queued_here: u64,
    /// v9 ticket 182: when it was pressed.
    pressed: Instant,
    /// The sequence's re-press key, held in `sequences` while queued or running.
    key: Option<String>,
    /// v7.9 ticket 156: Go to's own job, not a pad's (`submit_own`); ticket 320: its id.
    own: Option<u64>,
    /// Its place in the order jobs were queued (`Worker::wait_turn`).
    place: u64,
}
/// Keys the worker asks the session to tap on its virtual keyboard, with the reply channel.
/// v9 ticket 181: no keys asks the session to let go of held keys and drop queued input, as a
/// focus change does, without cancelling the job that asks (it is about to move focus).
pub type TapRequest = (
    Vec<crate::key::Key>,
    mpsc::SyncSender<std::result::Result<(), String>>,
);
/// `Dispatcher::submit` error when earlier requests are still waiting.
pub const QUEUE_FULL: &str = "action queue full; request skipped";
/// v9 ticket 116: `Dispatcher::submit` error while a cancelled Flow repair still runs.
pub const FLOW_REOPENING: &str = "Flow is still being reopened; press again in a moment";

/// v9 ticket 158: a job that ended, cancelled or never run too.
pub struct Ended {
    pub job: u64,
    /// The agents a prompt really went to, and when it began to go there.
    delivered: Vec<(String, std::time::SystemTime)>,
    /// When a job that succeeded began to run.
    done: Option<std::time::SystemTime>,
}
impl Ended {
    /// When its prompt went to `agent`; None: it didn't.
    pub fn sent_to(&self, agent: &str) -> Option<std::time::SystemTime> {
        let to = self.delivered.iter().rev().find(|(name, _)| name == agent);
        to.map(|(_, at)| *at).or(self.done)
    }
}
thread_local! {
    /// What the job this worker runs has delivered so far.
    static DELIVERED: std::cell::RefCell<Vec<(String, std::time::SystemTime)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// What a worker reports once a job ends.
struct ActionNotice {
    /// The job's epoch: one from before a cancel is not shown.
    epoch: u64,
    action: Action,
    showing: bool,
    ok: bool,
    text: String,
    /// The job's id when it was `submit_own`'s.
    own: Option<u64>,
}

pub struct Dispatcher {
    requests: mpsc::SyncSender<Job>,
    /// Unbounded: with several workers, a burst of results must not drop one (a dropped one
    /// leaves its pad, knob line or single-use prompt unsettled).
    notices: mpsc::Receiver<ActionNotice>,
    ends: mpsc::Receiver<Ended>,
    /// v7.9 ticket 327: own jobs a cancel overtook: their id and whether they succeeded.
    late: std::sync::Mutex<Vec<(u64, bool)>>,
    /// v7.9 ticket 320: the last own job's id.
    ids: AtomicU64,
    /// Each with the epoch it was asked in: one asked before a cancel is refused, not typed.
    taps: Option<mpsc::Receiver<(u64, TapRequest)>>,
    /// Sequences queued or running; a re-press of the same sequence is ignored.
    sequences: Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    epoch: Arc<AtomicU64>,
    /// The first epoch whose addressed work survives an explicit cancel.
    addressed: Arc<AtomicU64>,
    /// v7.9 ticket 298: bumped to drop the jobs still queued, not the running one.
    queued: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    /// v7.7 ticket 214: how many actions are running (a cancelled one until it returns).
    busy: Arc<AtomicUsize>,
    /// v9 ticket 116: the epoch of the Flow repair the shared worker has, until it returns.
    flow: Arc<std::sync::Mutex<Option<u64>>>,
    /// 15 Dec 2026 (developer test 152): each agent's own jobs (`lane`) run on its own
    /// worker, made on its first job, so one agent's slow start never holds up another's.
    /// Held while a job is placed and queued, so each queue's order is the press order.
    lanes: std::sync::Mutex<(
        u64,
        std::collections::HashMap<String, mpsc::SyncSender<Job>>,
    )>,
    work: Worker,
    workers: std::sync::Mutex<Vec<thread::JoinHandle<()>>>,
}
/// The one action runner every worker shares.
type Runner =
    Arc<dyn Fn(&Action, Option<&Path>, &dyn Fn() -> bool, bool) -> Result<String> + Send + Sync>;
/// Shows the started agents: whether one is in tmux, those in Rex, and whether to stop.
type Show = Arc<dyn Fn((bool, &[String]), &dyn Fn() -> bool) -> Result<()> + Send + Sync>;
/// What each worker (the shared one, and each agent's) needs to run its jobs.
#[derive(Clone)]
struct Worker {
    run: Runner,
    notices: mpsc::Sender<ActionNotice>,
    ends: mpsc::Sender<Ended>,
    /// Jobs queued or running, by place. True for jobs on an agent lane.
    order: Arc<(
        std::sync::Mutex<std::collections::BTreeMap<u64, bool>>,
        std::sync::Condvar,
    )>,
    held: Held,
    show: Show,
    sequences: Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    epoch: Arc<AtomicU64>,
    addressed: Arc<AtomicU64>,
    queued: Arc<AtomicU64>,
    /// v9 ticket 182: as `queued`, for the jobs that act on whatever is in front.
    queued_here: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    busy: Arc<AtomicUsize>,
    flow: Arc<std::sync::Mutex<Option<u64>>>,
}
impl Worker {
    /// Whether a transition cancelled this action. Focus changes cannot retarget a named prompt.
    fn overtook(&self, action: &Action, epoch: u64) -> bool {
        match action {
            action if addressed(action) => epoch < self.addressed.load(Ordering::Acquire),
            _ => epoch != self.epoch.load(Ordering::Acquire),
        }
    }
    fn show_started(
        &self,
        place: u64,
        cancelled: &dyn Fn() -> bool,
        stopped: &dyn Fn() -> bool,
    ) -> Option<Result<()>> {
        let pending = self
            .held
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extract_if(.., |s| s.job == place)
            .collect::<Vec<_>>();
        if pending.is_empty() || cancelled() {
            return None;
        }
        let mut rex = pending
            .iter()
            .filter_map(|s| s.rex.clone())
            .collect::<Vec<_>>();
        rex.sort();
        rex.dedup();
        let tmux = pending.iter().any(|s| s.rex.is_none());
        Some(
            crate::catching(|| (self.show)((tmux, &rex), stopped))
                .unwrap_or_else(|_| Err("an internal error".into())),
        )
    }
    /// Waits until every job queued before `job` that it must follow has finished: all of
    /// them for a shared job, the shared ones for an agent's (other agents' run beside it).
    /// So the press order holds as with one worker, except between two agents' own jobs.
    /// ponytail: a shared job pressed between two agents' prompts chains them (the second
    /// waits for the first's start); let it wait only on lanes it follows if that matters.
    /// False when cancelled while waiting.
    fn wait_turn(&self, job: &Job, lane: bool, cancelled: &dyn Fn() -> bool) -> bool {
        let (jobs, finished) = &*self.order;
        let mut jobs = jobs.lock().unwrap();
        while jobs
            .range(..job.place)
            .any(|(_, earlier_lane)| !lane || !earlier_lane)
        {
            if cancelled() {
                return false;
            }
            jobs = finished
                .wait_timeout(jobs, Duration::from_millis(20))
                .unwrap()
                .0;
        }
        !cancelled() // dropped as the earlier job ended
    }
    fn finished(&self, place: u64) {
        let (jobs, finished) = &*self.order;
        (jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner))
        .remove(&place);
        finished.notify_all();
    }
    /// Runs the jobs `receiver` gets, in order, until the Dispatcher stops.
    fn spawn(&self, receiver: mpsc::Receiver<Job>, lane: bool) -> thread::JoinHandle<()> {
        let w = self.clone();
        thread::spawn(move || {
            let mut last = None; // the action that ran last
            while !w.stop.load(Ordering::Acquire) {
                let job = match receiver.recv_timeout(Duration::from_millis(20)) {
                    Ok(j) => j,
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(_) => break,
                };
                let cancelled =
                    || w.stop.load(Ordering::Acquire) || w.overtook(&job.action, job.epoch);
                // Dropped (ticket 298) or cancelled while waiting its turn: it never runs.
                let dropped_here = || {
                    !addressed(&job.action)
                        && w.queued_here.load(Ordering::Acquire) != job.queued_here
                };
                let dropped = || {
                    cancelled() || w.queued.load(Ordering::Acquire) != job.queued || dropped_here()
                };
                SHOWS_ONLY.set(job.own.is_some());
                DELIVERED.take();
                STARTED.set((job.place, w.held.clone()));
                let popup_cancelled = || {
                    w.stop.load(Ordering::Acquire)
                        || job.epoch < w.addressed.load(Ordering::Acquire)
                };
                let mut showing = false;
                let mut began = None;
                // v9 ticket 182: pressed again while its app or agent was starting: ignored.
                let again = job.own.is_none() && pressed_while_starting(&job.action, job.pressed);
                let result = if again || dropped() || !w.wait_turn(&job, lane, &dropped) {
                    // Said, unless it is what brought the app forward, pressed twice.
                    let said = (again || dropped_here())
                        && job.own.is_none()
                        && last.as_ref() != Some(&job.action);
                    said.then(|| {
                        Err(
                            "not sent: pressed while an app was coming to the front; press again"
                                .into(),
                        )
                    })
                } else {
                    last = Some(job.action.clone());
                    w.busy.fetch_add(1, Ordering::AcqRel);
                    began = Some(std::time::SystemTime::now());
                    if job.action.flow() {
                        *w.flow.lock().unwrap() = Some(job.epoch);
                    }
                    // A runner's panic is its job's error: the worker, and the jobs queued
                    // behind it (their places in the order), live on.
                    let run = || {
                        (w.run)(
                            &job.action,
                            job.node.as_deref(),
                            &cancelled,
                            job.confirmed_flow_repair,
                        )
                    };
                    let result = crate::catching(run)
                        .unwrap_or_else(|_| Err("the action stopped on an internal error".into()));
                    if job.action.flow() {
                        *w.flow.lock().unwrap() = None; // before `busy`: not busy, not refused
                    }
                    // v9 ticket 181: only the shared worker's jobs bring an app forward.
                    if !lane {
                        crate::front::unclaim();
                    }
                    let shown = w.show_started(job.place, &cancelled, &popup_cancelled);
                    showing = shown.is_some();
                    let result = with_shown(result, shown.unwrap_or(Ok(())));
                    w.busy.fetch_sub(1, Ordering::AcqRel);
                    Some(result)
                };
                let _ = w.ends.send(Ended {
                    job: job.place,
                    delivered: DELIVERED.take(),
                    done: began.filter(|_| matches!(result, Some(Ok(_)))),
                });
                if let Some(key) = &job.key {
                    w.sequences.lock().unwrap().remove(key);
                }
                // Ticket 327: an own job a cancel overtook still says whether it succeeded.
                // The open itself can move focus, after the action has already returned.
                let overtaken = if showing {
                    popup_cancelled()
                } else {
                    cancelled()
                };
                let ended = match result {
                    result if overtaken && job.own.is_some() => {
                        Some((matches!(result, Some(Ok(_))), String::new()))
                    }
                    Some(Ok(text)) if !overtaken => Some((true, text)),
                    Some(Err(error)) if !overtaken => {
                        Some((false, format!("Action failed: {error}")))
                    }
                    _ => None,
                };
                if let Some((ok, text)) = ended {
                    let _ = w.notices.send(ActionNotice {
                        epoch: job.epoch,
                        action: job.action,
                        showing,
                        ok,
                        text,
                        own: job.own,
                    });
                }
                w.finished(job.place); // after its result: one waiting on it reports after it
            }
        })
    }
}
/// The agent whose own lane runs `action`: a prompt or dictation to one agent, or Ensure agent
/// alone (Go to's). Anything else, a sequence that also types keys among them, keeps the shared
/// worker, so keys on the desktop stay in order.
fn lane(action: &Action) -> Option<&str> {
    match action {
        Action::Prompt {
            target: Target::Agent(agent),
            ..
        }
        | Action::PromptOwn {
            target: Target::Agent(agent),
            ..
        }
        | Action::DictatedPrompt { agent, .. }
        | Action::CloseAgent { agent, .. }
        | Action::SettleAgent { agent } => Some(agent),
        Action::Sequence(steps) => match steps.as_slice() {
            [Step::Agent(agent)] => Some(agent),
            _ => None,
        },
        _ => None,
    }
}
/// A sequence may finish across a focus change only when none of its steps use the desktop.
fn addressed(action: &Action) -> bool {
    match action {
        Action::Prompt {
            target: Target::Agent(_),
            ..
        }
        | Action::PromptOwn {
            target: Target::Agent(_),
            ..
        }
        | Action::DictatedPrompt { .. }
        | Action::SettleAgent { .. } => true, // v9 ticket 183: T3's own command, not its window
        Action::Sequence(steps) => steps.iter().all(|step| match step {
            Step::Agent(_) | Step::Wait(_) => true,
            Step::Do(action) => addressed(action),
            _ => false,
        }),
        _ => false,
    }
}

impl Default for Dispatcher {
    fn default() -> Self {
        Self::new()
    }
}

impl Dispatcher {
    pub fn with(
        run: impl Fn(&Action, Option<&Path>, &dyn Fn() -> bool) -> Result<String>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self::build(
            Arc::new(AtomicU64::new(0)),
            move |action, node, cancelled, _| run(action, node, cancelled),
            |_, _| Ok(()),
        )
    }
    /// v9 ticket 63: `with` for a test that also reads whether a Flow repair was confirmed.
    #[cfg(any(test, feature = "fakes"))]
    pub fn with_confirmed(run: impl Fn(&Action, bool) + Send + Sync + 'static) -> Self {
        let run = move |action: &Action, _: Option<&Path>, _: &dyn Fn() -> bool, confirmed| {
            run(action, confirmed);
            Ok("done".into())
        };
        Self::build(Arc::default(), run, |_, _| Ok(()))
    }
    fn build(
        epoch: Arc<AtomicU64>,
        run: impl Fn(&Action, Option<&Path>, &dyn Fn() -> bool, bool) -> Result<String>
        + Send
        + Sync
        + 'static,
        show: impl Fn((bool, &[String]), &dyn Fn() -> bool) -> Result<()> + Send + Sync + 'static,
    ) -> Self {
        let (requests, receiver) = mpsc::sync_channel::<Job>(8);
        let (tx, notices) = mpsc::channel();
        let (ended, ends) = mpsc::channel();
        let work = Worker {
            run: Arc::new(run),
            notices: tx,
            ends: ended,
            order: Arc::default(),
            held: Arc::default(),
            show: Arc::new(show),
            sequences: Arc::default(),
            epoch: epoch.clone(),
            addressed: Arc::default(),
            queued: Arc::default(),
            queued_here: Arc::default(),
            stop: Arc::default(),
            busy: Arc::default(),
            flow: Arc::default(),
        };
        let worker = work.spawn(receiver, false);
        Self {
            requests,
            notices,
            ends,
            late: Default::default(),
            taps: None,
            sequences: work.sequences.clone(),
            epoch,
            addressed: work.addressed.clone(),
            queued: work.queued.clone(),
            stop: work.stop.clone(),
            busy: work.busy.clone(),
            flow: work.flow.clone(),
            ids: AtomicU64::new(0),
            lanes: Default::default(),
            workers: std::sync::Mutex::new(vec![worker]),
            work,
        }
    }
    /// v7.7 ticket 214: whether an action (a cancelled one too) is still running.
    pub fn busy(&self) -> bool {
        self.busy.load(Ordering::Acquire) > 0
    }
    /// v9 ticket 116: whether a cancelled Flow repair is still closing or reopening Flow.
    /// Everything submitted meanwhile is refused with [`FLOW_REOPENING`]: it would run late.
    pub fn flow_reopening(&self) -> bool {
        (*self.flow.lock().unwrap())
            .is_some_and(|epoch| epoch != self.epoch.load(Ordering::Acquire))
    }
    pub fn new() -> Self {
        let (taps, tap_requests) = mpsc::sync_channel(4);
        let epoch = Arc::new(AtomicU64::new(0));
        let asked = epoch.clone();
        let run =
            move |action: &Action, node: Option<&Path>, cancelled: &dyn Fn() -> bool, confirmed| {
                let tap = |keys: Vec<crate::key::Key>| tap(&taps, &asked, keys, cancelled);
                perform(action, node.map(|node| (node, confirmed)), cancelled, &tap)
            };
        let mut dispatcher = Self::build(epoch, run, |started, cancelled| {
            let config = crate::mappings::read_config(&crate::mappings::config_path()?)?;
            let attach = &mut |name: &str| crate::rex::attach_to(&config, name, cancelled);
            pop_up(
                &config,
                started,
                cancelled,
                &mut tmux_status,
                attach,
                &|argv| match argv == ATTACH {
                    true => open_terminal_unless(cancelled),
                    false => crate::system::desktop::open_terminal_running_unless(argv, cancelled),
                },
            )
        });
        dispatcher.taps = Some(tap_requests);
        dispatcher
    }
    pub fn submit(&self, action: Action, node: Option<PathBuf>) -> Result<()> {
        self.queue(action, node, false, false).map(|_| ())
    }
    /// v9 ticket 158: `submit`, and the job [`Self::ended`] names once it ended (none for a
    /// re-press ignored while the same sequence is queued or running).
    pub fn submit_job(&self, action: Action) -> Result<Option<u64>> {
        Ok((self.queue(action, None, false, false)?).map(|(job, _)| job))
    }
    /// The jobs that ended since the last call.
    pub fn ended(&self) -> Vec<Ended> {
        self.ends.try_iter().collect()
    }
    /// v7.9 ticket 156: a job that is no pad's (Go to's Ensure agent step): its re-press key
    /// is its own, so a pad's same step queued or running doesn't swallow it, and its result
    /// says `own`, so no pad's status takes it. Ticket 320: the job's id, which its result
    /// carries (none for a re-press ignored while the same sequence is queued or running).
    pub fn submit_own(&self, action: Action) -> Result<Option<u64>> {
        Ok((self.queue(action, None, true, false)?).and_then(|(_, own)| own))
    }
    pub fn submit_confirmed_flow(&self, node: Option<PathBuf>) -> Result<()> {
        self.queue(Action::Flow, node, false, true).map(|_| ())
    }
    fn queue(
        &self,
        action: Action,
        node: Option<PathBuf>,
        own: bool,
        confirmed_flow_repair: bool,
    ) -> Result<Option<(u64, Option<u64>)>> {
        if let Action::DictatedPrompt { agent, text } = &action {
            if !crate::mappings::simple_name(agent) {
                return Err("dictation needs a simple agent name".into());
            }
            dictated_text(text.as_bytes().to_vec())?;
        // Neither can be saved: `@t7` is a terminal in herdr now (`herdr::go_to` checks it).
        } else if !matches!(
            &action,
            Action::CloseAgent { .. } | Action::SettleAgent { .. }
        ) && !matches!(&action, Action::HerdrFocus(at) if at.starts_with('@'))
        {
            action.validate()?;
        }
        if self.flow_reopening() {
            return Err(FLOW_REOPENING.into());
        }
        let sequence = match &action {
            Action::Sequence(_) => Some(format!(
                "{}{}",
                if own { "own:" } else { "" },
                action.encode()
            )),
            // v9 ticket 166: whoever asks, while the agent is being opened no second terminal
            // opens. A cancelled one opens none, so it doesn't count, unless it was too late.
            Action::RexAttach(name) if crate::rex::opening(name) => return Ok(None),
            // ponytail: a sequence opening the same agent does; key its steps if that matters.
            Action::RexAttach(_) => {
                let epoch = self.epoch.load(Ordering::Acquire);
                Some(format!("{epoch}:{}", action.encode()))
            }
            _ => None,
        };
        if let Some(key) = &sequence
            && !self.sequences.lock().unwrap().insert(key.clone())
        {
            return Ok(None); // already queued or running: re-press ignored
        }
        let id = own.then(|| self.ids.fetch_add(1, Ordering::AcqRel) + 1);
        let mut lanes = self.lanes.lock().unwrap();
        let (next, lanes) = &mut *lanes;
        let place = *next;
        *next += 1;
        // Go to's own jobs stay on the shared worker: two Go to's open in press order.
        let on_lane = lane(&action).filter(|_| !own).map(str::to_owned);
        let requests = match &on_lane {
            None => &self.requests,
            Some(agent) => lanes.entry(agent.clone()).or_insert_with(|| {
                let (requests, receiver) = mpsc::sync_channel::<Job>(8);
                (self.workers.lock().unwrap()).push(self.work.spawn(receiver, true));
                requests
            }),
        };
        let (jobs, _) = &*self.work.order;
        let lane = on_lane.is_some();
        jobs.lock().unwrap().insert(place, lane);
        requests
            .try_send(Job {
                confirmed_flow_repair,
                action,
                node,
                epoch: self.epoch.load(Ordering::Acquire),
                queued: self.queued.load(Ordering::Acquire),
                queued_here: self.work.queued_here.load(Ordering::Acquire),
                pressed: Instant::now(),
                key: sequence.clone(),
                own: id,
                place,
            })
            .map_err(|error| {
                self.work.finished(place);
                if let Some(key) = &sequence {
                    self.sequences.lock().unwrap().remove(key);
                }
                match error {
                    mpsc::TrySendError::Full(_) => QUEUE_FULL,
                    mpsc::TrySendError::Disconnected(_) => {
                        "action worker unavailable; request skipped"
                    }
                }
                .into()
            })
            .map(|()| Some((place, id)))
    }
    /// Key taps the worker is waiting on; the session answers each on its keyboard.
    pub fn tap_requests(&self) -> Vec<TapRequest> {
        let Some(taps) = &self.taps else {
            return Vec::new();
        };
        let now = self.epoch.load(Ordering::Acquire);
        taps.try_iter()
            .filter_map(|(epoch, (keys, reply))| {
                if epoch == now {
                    return Some((keys, reply));
                }
                let _ = reply.send(Err("cancelled".into()));
                None
            })
            .collect()
    }
    /// A sequence is queued or running (its re-press is ignored meanwhile).
    pub fn sequence_running(&self, action: &Action) -> bool {
        self.sequences.lock().unwrap().contains(&action.encode())
    }
    /// A finished action: it, whether it succeeded, its text, and its id if it was `own`.
    pub fn notice(&self) -> Option<(Action, bool, String, Option<u64>)> {
        while let Ok(done) = self.notices.try_recv() {
            let overtaken = if done.showing {
                done.epoch < self.addressed.load(Ordering::Acquire)
            } else {
                self.work.overtook(&done.action, done.epoch)
            };
            if !overtaken {
                return Some((done.action, done.ok, done.text, done.own));
            }
            if let Some(id) = done.own {
                self.late.lock().unwrap().push((id, done.ok));
            }
        }
        None
    }
    /// v7.9 ticket 327: own jobs a cancel overtook, read by `notice`: id and success.
    pub fn overtaken(&self) -> Vec<(u64, bool)> {
        std::mem::take(&mut self.late.lock().unwrap())
    }
    pub fn cancel(&self) {
        let epoch = self.epoch.fetch_add(1, Ordering::AcqRel) + 1;
        self.addressed.store(epoch, Ordering::Release);
    }
    /// The foreground changed. The agent a named prompt targets is independent of focus.
    pub fn cancel_for_focus(&self) {
        self.epoch.fetch_add(1, Ordering::AcqRel);
    }
    /// v9 ticket 182: an app is coming to the front: drop the jobs not yet started that act on
    /// whatever is there. A prompt to an agent doesn't, so it still goes out.
    pub fn drop_queued_here(&self) {
        self.work.queued_here.fetch_add(1, Ordering::AcqRel);
    }
    /// v7.9 ticket 298: drop the jobs not yet started; the running one finishes and reports.
    pub fn drop_queued(&self) {
        self.queued.fetch_add(1, Ordering::AcqRel);
    }
}

/// Ask the session to tap `keys` and wait for its answer; a pause answers with an error.
fn tap(
    taps: &mpsc::SyncSender<(u64, TapRequest)>,
    epoch: &AtomicU64,
    keys: Vec<crate::key::Key>,
    cancelled: &dyn Fn() -> bool,
) -> Result<()> {
    // Read before the check: if not cancelled after it, this is still the job's epoch.
    let asked = epoch.load(Ordering::Acquire);
    if cancelled() {
        return Err("cancelled".into());
    }
    let (reply, answer) = mpsc::sync_channel(1);
    taps.try_send((asked, (keys, reply)))
        .map_err(|_| "keyboard request queue full")?;
    loop {
        match answer.recv_timeout(Duration::from_millis(20)) {
            Ok(result) => return result.map_err(Into::into),
            Err(mpsc::RecvTimeoutError::Timeout) if cancelled() => {
                return Err("cancelled".into());
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err("keyboard request dropped".into());
            }
        }
    }
}

fn perform(
    action: &Action,
    flow_keyboard: Option<(&Path, bool)>,
    cancelled: &dyn Fn() -> bool,
    tap: &dyn Fn(Vec<crate::key::Key>) -> Result<()>,
) -> Result<String> {
    match action {
        Action::OrcaKeys(steps) => orca_front_keys(steps, cancelled, tap)
            .map(|sent| sent.unwrap_or_else(|| action.description())),
        Action::Sequence(steps) => {
            // v7.9 ticket 04: each Ensure agent step says what it did, in the result.
            let mut ensured = Vec::new();
            let mut project = None;
            // v9 ticket 181: why the last go to's app isn't in front: the keys after it would
            // reach another window.
            let mut behind: Option<String> = None;
            run_sequence(steps, cancelled, |step| match step {
                // A terminal showing tmux that isn't chosen can't be told: said, not refused.
                step if step.types_in_front()
                    && behind.as_deref().is_some_and(|w| !w.ends_with(NO_TMUX_APP)) =>
                {
                    let why = behind.as_deref().unwrap_or_default();
                    Err(format!("{why}; nothing sent").into())
                }
                Step::Agent(name) => reach_agent(name, crate::mappings::Ability::Send, cancelled)
                    .map(|reached| {
                        reached.remember_popup(name);
                        ensured.push(ensure_report(name, &reached));
                    }),
                Step::Wait(ms) => wait(Duration::from_millis(u64::from(*ms)), cancelled),
                Step::Keys(keys) => tap(keys
                    .iter()
                    .map(|k| crate::keyboard::key_code(k))
                    .collect::<Result<_>>()?),
                // Not sent: stop here, or the next steps' keys would go to another window.
                Step::Do(Action::T3(command)) => t3_press(command, cancelled, tap)?
                    .map(|_| behind = None)
                    .map_err(Into::into),
                // v9 ticket 181: as T3 Code's, Orca's withheld keys stop the sequence.
                Step::Do(Action::OrcaKeys(keys)) => match orca_front_keys(keys, cancelled, tap)? {
                    Some(why) => Err(why.into()),
                    None => {
                        behind = None;
                        Ok(())
                    }
                },
                // v9 ticket 182: herdr only started now: the command its next steps need wasn't sent.
                Step::Do(Action::HerdrWindow(word)) => herdr_window(word, cancelled, tap)?
                    .map(|said| behind = crate::front::notice_in(&said).map(str::to_owned))
                    .map_err(Into::into),
                Step::Do(action) => perform(action, None, cancelled, tap).map(|said| {
                    if action.moves_front() || said.contains(TERMINAL_OPENED) {
                        behind = crate::front::notice_in(&said).map(str::to_owned);
                    }
                    // v9 ticket 17: a step that used the current project names it.
                    let named = said
                        .rsplit_once(" · project ")
                        .map(|(_, name)| name.to_owned());
                    project = named.or(project.take());
                }),
                // The session expands these before a sequence reaches the worker.
                Step::Run(_) | Step::NextPrompt(_) => {
                    Err("a saved sequence step reached the worker unexpanded".into())
                }
            })?;
            let mut done = format!("Sequence finished ({} steps)", steps.len());
            if let Some(why) = behind {
                done += &format!("; {why}");
            }
            if let Some(project) = project {
                done += &format!(" · project {project}");
            }
            if !ensured.is_empty() {
                done = format!("{done}: {}", ensured.join("; "));
            }
            Ok(done)
        }
        Action::Prompt {
            file,
            target: Target::Agent(agent),
            enter,
        } => send_prompt(file, agent, *enter, cancelled),
        Action::DictatedPrompt { agent, text } => {
            let bot = crate::bots::is(agent);
            match bot.then(|| crate::bots::asks(agent, cancelled)) {
                None | Some(Some(false)) => {}
                Some(Some(true)) => {
                    let first = "answer in its chat in Orca";
                    return Err(format!("{agent} is asking you something; {first}").into());
                }
                Some(None) => {
                    let why = "Orca can't tell whether it is asking you something";
                    return Err(format!("dictation not sent to {agent}: {why}").into());
                }
            }
            // A state file of a bot's name is another program's.
            if !bot
                && matches!(
                    crate::status::read(agent),
                    crate::status::AgentState::NeedsInput
                        | crate::status::AgentState::NeedsDecision
                )
            {
                return Err("agent is waiting; use Answer mode".into());
            }
            // v9 ticket 21: T3 Code alone knows, and may take the words as the answer.
            if crate::t3::asks(agent) {
                return Err("agent is waiting; answer in T3 Code".into());
            }
            // v9 ticket 22: Rex too, when the agent has no hooks.
            if crate::rex::asks(agent, cancelled) {
                return Err("agent is waiting; use Answer mode".into());
            }
            deliver_prompt(None, text.as_bytes(), agent, true, cancelled)
                .map(|went| {
                    let went = went.trim_end_matches("; tmux attach -t vibe");
                    format!("Dictation {went} ({} characters)", text.chars().count())
                })
                // Host failures can echo submitted text.
                .map_err(|_| {
                    let look = match bot {
                        true => "; look in its chat before you say it again",
                        false => "",
                    };
                    format!("send dictation: delivery to {agent} failed{look}").into()
                })
        }
        Action::PromptOwn {
            file,
            target: Target::Agent(agent),
            enter,
            text,
        } => with_own_text(text, |path| {
            with_pasted(path, cancelled, |path| {
                send_prompt_at(path, file, agent, *enter, cancelled)
            })
        })
        .map(
            |(done, _, project)| match file == HANDOFF || file == REPORT {
                true => done,
                false => format!("{done} (Edited in this sequence){project}"),
            },
        ),
        Action::PromptOwn {
            file,
            target: Target::Focused { shift },
            enter,
            text,
        } => {
            // Read just before it is replaced, as for a saved prompt below.
            let (earlier, clipboard, project) = with_own_text(text, |path| {
                with_pasted(path, cancelled, |path| {
                    let earlier = earlier_clipboard(cancelled);
                    copy_prompt(path, wl_copy(in_unit()))?;
                    Ok(earlier)
                })
            })?;
            let clipboard = clipboard.or(earlier);
            paste_focused(*shift, *enter, clipboard, cancelled, tap, || {
                wl_copy(in_unit())
            })?;
            Ok(format!(
                "Prompt {file} (Edited in this sequence): paste keys sent to the focused window{project}"
            ))
        }
        Action::Prompt {
            file,
            target: Target::Focused { shift },
            enter,
        } => {
            // Read just before it is replaced: varlock can take seconds.
            let (earlier, clipboard, project) =
                with_pasted(&prompts_dir()?.join(file), cancelled, |path| {
                    let earlier = earlier_clipboard(cancelled);
                    copy_prompt(path, wl_copy(in_unit()))?;
                    Ok(earlier)
                })?;
            let clipboard = clipboard.or(earlier);
            // Enter only after the application has read the clipboard and inserted it.
            paste_focused(*shift, *enter, clipboard, cancelled, tap, || {
                wl_copy(in_unit())
            })?;
            Ok(format!(
                "Prompt {file}: paste keys sent to the focused window{project}"
            ))
        }
        Action::Command { window, dir, line } => run_command(window, dir, line),
        Action::Application(path) => launch_noted(path, cancelled),
        Action::AppToggle { path, close } => app_toggle(
            path,
            *close,
            |args| command(BUS, args, &cancelled),
            || launch_noted(path, cancelled),
        ),
        Action::Flow => {
            let (node, confirmed) = flow_keyboard.ok_or("keyboard has not been registered")?;
            crate::flow::start_or_repair(node, &cancelled, confirmed)
        }
        Action::OpenVibeConsole => open_vibeconsole(None),
        Action::WhatNeedsMe => open_vibeconsole(Some(NEEDS_ME_PAGE)),
        Action::AppToggleQuit(path) => app_toggle(
            path,
            false,
            |args| command(BUS, args, &cancelled),
            || launch_noted(path, cancelled),
        ),
        Action::AppQuit(path) => app_quit(path, |args| command(BUS, args, &cancelled)),
        Action::T3(command) => {
            t3_press(command, cancelled, tap).map(|sent| sent.unwrap_or_else(|why| why))
        }
        Action::T3Thread(name) => {
            let ids = crate::front::installed_ids(T3_CODE);
            with_front(T3_CODE, &ids, cancelled, tap, || {
                crate::t3::go_to(name, cancelled)
            })
        }
        // v9 ticket 181: a new terminal shows it, in front by itself; held keys go first.
        Action::RexAttach(name) => {
            tap(Vec::new()).map_err(|e| format!("letting go of held keys: {e}"))?;
            let is = |a: &crate::mappings::Agent| crate::rex::is(a.host) && a.name == *name;
            go_or_start(action, crate::rex::NOT_RUNNING, is, cancelled, &|| {
                crate::rex::go_to(name, cancelled)
            })
        }
        Action::CloseAgent { agent, finished } => {
            crate::closing::close(agent, *finished, cancelled)
        }
        Action::SettleAgent { agent } => crate::t3::settle(agent, cancelled),
        Action::HerdrWindow(word) => {
            herdr_window(word, cancelled, tap).map(|sent| sent.unwrap_or_else(|why| why))
        }
        Action::NewChat {
            app: ChatApp::Codex,
            file,
            dir,
        } => with_front(CODEX_APP, &codex_ids(cancelled), cancelled, tap, || {
            new_chat(ChatApp::Codex, file, dir, cancelled)
        }),
        Action::NewChat { app, file, dir } => new_chat(*app, file, dir, cancelled),
        Action::CodexChat(id) => {
            with_front(CODEX_APP, &codex_ids(cancelled), cancelled, tap, || {
                open_in(
                    ChatApp::Codex,
                    &crate::chat_apps::codex_chat_link(id),
                    cancelled,
                )?;
                // Never claimed as seen: the app doesn't say what it shows.
                Ok("Asked the Codex app to open the chat".into())
            })
        }
        Action::HerdrFocus(name) => {
            let ids = crate::front::installed_ids(HERDR);
            with_front(HERDR, &ids, cancelled, tap, || {
                if crate::herdr::core() {
                    let is = |a: &crate::mappings::Agent| a.host.backend().named && a.name == *name;
                    return go_or_start(action, crate::herdr::NOT_RUNNING, is, cancelled, &|| {
                        crate::herdr::go_to(name, cancelled)
                    });
                }
                command(
                    "herdr",
                    &["agent".into(), "focus".into(), name.clone()],
                    &cancelled,
                )?;
                Ok(format!("herdr: focused {name}"))
            })
        }
        Action::OrcaJump {
            agent,
            folder,
            pane,
        } => {
            let ids = crate::front::installed_ids(ORCA);
            with_front(ORCA, &ids, cancelled, tap, || {
                let mut orca = |args: &[String]| orca_command(args, &cancelled);
                if pane.is_some() {
                    return orca_jump(agent, folder, pane.as_deref(), orca);
                }
                let config = crate::mappings::read_config(&crate::mappings::config_path()?)?;
                // v9 ticket 104: a bot has a chat, no terminal.
                let bot = (config.agents.iter())
                    .find(|a| a.host.backend().bots && agent.strip_prefix('@') == Some(&a.name));
                if let Some(bot) = bot {
                    let id = bot.session.as_deref().unwrap_or_default();
                    return crate::bots::go_to(&bot.name, id, &mut orca);
                }
                let (kind, folder, session) = jump_target(&config, agent, folder)?;
                let Some(session) = session else {
                    let stopped = no_orca_terminal(&kind, &folder);
                    match orca_jump(&kind, &folder, None, &mut orca) {
                        Err(e) if e.to_string() == stopped => {}
                        said => return said,
                    }
                    // v9 ticket 182: not running: started as a prompt to it does, then shown.
                    // It may run in a folder inside its own, or anywhere when it names none.
                    let named = agent.strip_prefix('@');
                    let named = named.and_then(|n| config.agents.iter().find(|a| a.name == n));
                    let anywhere = named.is_some_and(|a| a.project.is_none());
                    let said = match orca_running(&kind, &folder, anywhere, &mut orca)? {
                        Some(pane) => {
                            let list = orca_reply(orca(&strings(&["terminal", "list", "--json"])))?;
                            let list = serde_json::from_str(&list)?;
                            let at = &pane.workspace;
                            let handle = orca_terminal_handle(&list, &kind, at, Some(&pane.pane))?;
                            orca(&strings(&["terminal", "switch", "--terminal", &handle]))?;
                            format!("Orca: switched to {kind} in {at}")
                        }
                        None => {
                            if let Some(agent) = named
                                && config.agent_directory(agent)?.is_none()
                            {
                                return Err(orca_needs_folder(&agent.name).into());
                            }
                            let _starting = Starting::new(action.encode());
                            let handle = orca_start(&kind, &folder, cancelled)?;
                            orca(&strings(&["terminal", "switch", "--terminal", &handle]))?;
                            format!("Orca: started {kind} in {folder}")
                        }
                    };
                    return Ok(said);
                };
                let handle = orca_chosen(&kind, &session, &mut orca)?;
                orca(&strings(&["terminal", "switch", "--terminal", &handle]))?;
                Ok(format!("Orca: switched to the chosen {kind} session"))
            })
        }
        Action::TmuxJump(window) => {
            let mut front = || -> Result<Option<String>> {
                let config = crate::mappings::read_config(&crate::mappings::config_path()?)?;
                let Some(app) = config.tmux_app else {
                    tap(Vec::new()).map_err(|e| format!("letting go of held keys: {e}"))?;
                    return Ok(Some(format!(
                        "{TMUX_TERMINAL} {}: {NO_TMUX_APP}",
                        crate::front::NOT_FORWARD
                    )));
                };
                let front = bring_forward(TMUX_TERMINAL, &[app], cancelled, tap)?;
                Ok(front.notice(TMUX_TERMINAL))
            };
            let mut starting = None;
            let mut start = || {
                starting = Some(Starting::new(action.encode()));
                let is =
                    |a: &crate::mappings::Agent| a.host.backend().windows && a.window == *window;
                Ok(start_stopped(is, cancelled)?.is_some())
            };
            tmux_jump(
                window,
                &mut tmux_status,
                &mut open_terminal,
                &mut front,
                &mut start,
            )
        }
        Action::Shortcut => Err("shortcut belongs to keyboard output".into()),
        Action::Nothing => Ok(String::new()), // v7 ticket 111: a silenced default
        // v7.8 ticket 10: one tap (down, up) of the media key through the session's keyboard;
        // whether a player took it can't be told, so the notice says only that it was sent.
        Action::Media(media) => {
            tap(vec![media.key()])?;
            Ok(format!("{} sent", media.label()))
        }
        // v7.8 ticket 25: the combo as saved now. pw-dump's output is far over the action
        // output limit, so it runs through the gamepad module's runner (one argument each,
        // no shell, no limit).
        Action::SoundCombo(name) => {
            let config = crate::mappings::read_config(&crate::mappings::config_path()?)
                .map_err(|e| format!("sound combo {name}: config: {e}"))?;
            let combo = (config.sound_combos.iter().find(|c| c.name == *name))
                .ok_or_else(|| format!("sound combo {name}: unavailable: it was deleted"))?;
            crate::sound::apply(combo, &mut *crate::gamepad::run_program())
        }
        Action::Browser { browser, what } => match what {
            BrowserDo::OpenUrl(url) => {
                let installed = |p: &str| crate::emulated().is_some() || on_path(p);
                let (program, mut args) = browser
                    .launcher(&installed)
                    .ok_or_else(|| format!("{}: unavailable: not installed", browser.name()))?;
                args.push(url.clone()); // one argument, never through a shell
                command(program, &args, &cancelled)?;
                Ok(format!("{}: opened {url}", browser.name()))
            }
            _ => browser_keys(*browser, what, focused_app(gdbus_output), tap),
        },
        Action::Playwright(action) => playwright(
            action,
            &playwright_dir()?,
            |p| crate::emulated().is_some() || on_path(p),
            show_program,
        ),
        Action::System(action) => system(
            action,
            |p| crate::emulated().is_some() || on_path(p),
            |program, args| command(program, args, &cancelled),
            tap,
        ),
        Action::Choice(_) | Action::Value { .. } | Action::AgentKnob { .. } => {
            Err("knob actions run in the session".into())
        }
        Action::Password { .. } => Err("a saved password is typed by the session".into()),
        Action::Project(ProjectDo::Start(name)) => start_project(name, cancelled),
        Action::Project(_) => Err("a project's agent is picked by the session".into()),
        Action::Prompt { .. } | Action::PromptOwn { .. } => {
            Err("the project's agent is picked by the session".into())
        }
        _ => audio(action, |args| command(MIXER, args, &cancelled)),
    }
}

// ponytail: steps wait fixed delays; no readiness detection. Use agent status (ticket 06)
// if fixed waits prove unreliable.
fn run_sequence(
    steps: &[Step],
    cancelled: &dyn Fn() -> bool,
    mut run: impl FnMut(&Step) -> Result<()>,
) -> Result<()> {
    for (number, step) in steps.iter().enumerate() {
        if cancelled() {
            return Err(format!("sequence cancelled before step {}", number + 1).into());
        }
        run(step)
            .map_err(|e| format!("step {} ({}) failed: {e}", number + 1, step.description()))?;
    }
    Ok(())
}

impl Drop for Dispatcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.cancel();
        for w in self.workers.get_mut().unwrap().drain(..) {
            let _ = w.join();
        }
    }
}

/// v7.8 ticket 12: the ready-made updates, as terminal commands (visible, hold 1 second);
/// v7.9 ticket 82: in core, so `Action::must_hold` (and every load) knows them.
pub const UPDATES: [(&str, &str); 2] = [
    (
        "sudo dnf upgrade --refresh",
        "System update: sudo dnf upgrade --refresh (visible terminal, hold 1 second)",
    ),
    (
        "flatpak update",
        "Flatpak update: flatpak update (visible terminal, hold 1 second)",
    ),
];
/// v7 ticket 141: every action as it is saved, with one example and what it does, for
/// `vibeconsole describe` and the VibeConsole skills. `<US>` stands for the unit separator
/// that joins steps. A test parses every example and checks the skills list each family.
pub const ACTION_FORMS: [(&str, &str); 38] = [
    (
        "shortcut",
        "Press the keys in the keys field (a pad's default)",
    ),
    (
        "sequence:keys:Ctrl+T<US>wait:500<US>keys:Ctrl+L",
        "Run steps in order: keys, waits, prompts, commands",
    ),
    ("saved-sequence:name", "Run a saved prompt sequence by name"),
    ("nothing", "Silence a control"),
    (
        "orca-keys:keys:Ctrl+K<US>wait:200",
        "Bring Orca IDE to the front and press keys there; closed, it is only opened",
    ),
    (
        "choice:prompt:a:@ctrl-v:paste<US>prompt:b:@ctrl-v:paste",
        "A knob that picks one of 2-16 prompts",
    ),
    (
        "value:2:0:100:/tmp/value",
        "A knob that writes a number between min and max to a file",
    ),
    (
        "prompt:review:@ctrl-v:paste",
        "Paste (or send with Enter) a saved prompt into an agent or the focused window",
    ),
    (
        "prompt-own:step1:@ctrl-v:paste:6869",
        "A sequence step's own prompt text (hex)",
    ),
    (
        "prompts:prompt:a:@ctrl-v:paste<US>prompt:b:@ctrl-v:paste",
        "Send prompts one per press",
    ),
    (
        "command:dev:/tmp:cargo test",
        "Type a command line in a tmux window (needs a one-second hold)",
    ),
    (
        "app:/usr/share/applications/firefox.desktop",
        "Launch an installed app",
    ),
    (
        "app-toggle:minimize:/usr/share/applications/firefox.desktop",
        "Launch it, or minimize it when focused",
    ),
    (
        "app-toggle:close:/usr/share/applications/firefox.desktop",
        "Launch it, or close it when focused",
    ),
    (
        "app-toggle:minimize+hold-quit:/usr/share/applications/firefox.desktop",
        "Tap launches or minimizes; a one-second hold quits",
    ),
    (
        "app-quit:/usr/share/applications/firefox.desktop",
        "Quit an app (needs a one-second hold)",
    ),
    (
        "volume-up:5",
        "Raise the default output volume by a percent",
    ),
    (
        "volume-down:5",
        "Lower the default output volume by a percent",
    ),
    ("output-mute", "Toggle the default output mute"),
    ("microphone-mute", "Toggle the microphone mute"),
    ("flow", "Start or repair Wispr Flow"),
    (
        "hold-to-talk",
        "Use the selected Dictation app (Wispr Flow, Handy, OpenWhispr or Vocalinux) while held",
    ),
    (
        "openwhispr-assistant",
        "Tell an agent: use OpenWhispr's Voice Assistant while held",
    ),
    (
        "answer",
        "Answer the waiting agent: the Xbox controller answers the tmux, Orca, Rex or herdr agent that needs you most (arrows, A Enter, B Escape, X Shift+Tab, Y next), in its window only; pressed again it goes on to the next, and one on the app server, T3 Code or the older herdr is opened there",
    ),
    (
        "open-vibeconsole",
        "Open VibeConsole: from the login service, the terminal session in a visible terminal",
    ),
    (
        "what-needs-me",
        "What needs me?: VibeConsole's list of who waits on you, the oldest first, then the rest; from the login service, VibeConsole opens on it",
    ),
    (
        "orca-jump:claude:/tmp",
        "Jump to an agent in Orca IDE for a folder",
    ),
    (
        "t3:chat.new",
        "Bring T3 Code to the front and run one of its commands; closed, it is only opened",
    ),
    ("herdr-focus:claude", "Focus a herdr agent"),
    (
        "herdr:agent.next",
        "Show the next agent in herdr's window (also `agent.prev`, `tab.new` and `sidebar`); closed, it is only opened",
    ),
    (
        "new-chat:codex:review:${PROJECT_DIR}",
        "Open a new session in the Codex app (or `claude`: the Claude app) with a saved prompt filled in, in a folder (here the current project's); the user presses send",
    ),
    (
        "codex-chat:0199a213-81c0-7800-8aa1-bbab2a035a53",
        "Open a chat of the Codex app again, by its ID",
    ),
    (
        "rex-attach:claude",
        "Open an agent that lives in Rex in a terminal, with `zrex`; one that isn't running is started first",
    ),
    (
        "tmux-jump:claude",
        "Bring a tmux agent's window to the front",
    ),
    (
        "password:login",
        "Type the password saved by that name into its allowed windows (`:enter` at the end presses Enter too); the password itself is never in the config",
    ),
    (
        "project:name",
        "Start a project from the Projects list: its Orca workspace, its agents and its Xbox program, and make it the current project",
    ),
    (
        "needs-me:project",
        "Answer the current project's agent that needs you most, as `answer` does for every agent",
    ),
    (
        "handoff:name",
        "Ask a project's idle agent to write a dated handoff note into the project folder",
    ),
];
impl Action {
    /// The action's family name, as the skills and `describe` list it. The match has no
    /// wildcard: a new action breaks the build here, then needs a row in `ACTION_FORMS`.
    pub fn family(&self) -> &'static str {
        match self {
            Self::Shortcut => "shortcut",
            Self::Sequence(_) => "sequence",
            Self::PressSequence(_) => "sequence-per-press",
            Self::SavedSequence(_) => "saved-sequence",
            Self::Nothing => "nothing",
            Self::OrcaKeys(_) => "orca-keys",
            Self::Choice(_) => "choice",
            Self::AgentKnob { .. } => "agent-knob",
            Self::Value { .. } => "value",
            Self::Prompt { .. } => "prompt",
            Self::Command { .. } => "command",
            Self::Application(_) => "app",
            Self::AppToggle { .. } => "app-toggle",
            Self::Volume { .. } => "volume",
            Self::OutputMute => "output-mute",
            Self::MicrophoneMute => "microphone-mute",
            Self::Media(_) => "media",
            Self::SoundCombo(_) => "sound-combo",
            Self::System(_) => "system",
            Self::Browser { .. } => "browser",
            Self::Playwright(_) => "playwright",
            Self::Flow => "flow",
            Self::HoldToTalk => "hold-to-talk",
            Self::OpenWhisprAssistant => "openwhispr-assistant",
            Self::TellAgent { .. } => "tell-agent",
            Self::Password { .. } => "password",
            Self::Project(ProjectDo::Start(_)) => "project",
            Self::Project(ProjectDo::NeedsMe) => "needs-me",
            Self::Project(ProjectDo::Handoff(_)) => "handoff",
            Self::DictatedPrompt { .. } => "dictated-prompt",
            Self::CloseAgent { .. } => "close-agent",
            Self::SettleAgent { .. } => "settle-agent",
            Self::Answer => "answer",
            Self::OpenVibeConsole => "open-vibeconsole",
            Self::WhatNeedsMe => "what-needs-me",
            Self::OrcaJump { .. } => "orca-jump",
            Self::AppToggleQuit(_) => "app-toggle-quit",
            Self::AppQuit(_) => "app-quit",
            Self::PromptSequence(_) => "prompts",
            Self::PromptOwn { .. } => "prompt-own",
            Self::HerdrFocus(_) => "herdr-focus",
            Self::HerdrWindow(_) => "herdr",
            Self::NewChat { .. } => "new-chat",
            Self::CodexChat(_) => "codex-chat",
            Self::T3Thread(_) => "t3-thread",
            Self::RexAttach(_) => "rex-attach",
            Self::TmuxJump(_) => "tmux-jump",
            Self::T3(_) => "t3",
        }
    }
}

#[cfg(test)]
mod tests {
    /// v7.9 ticket 262: every key name answer mode can send through tmux, and every shortcut
    /// it refuses because tmux can't send it as one key.
    #[test]
    fn tmux_key_names_every_key_and_refuses_the_rest() {
        let key = |keys: &[&str]| super::tmux_key(&super::strings(keys));
        for (keys, name) in [
            (&["Up"][..], "Up"),
            (&["Down"], "Down"),
            (&["Left"], "Left"),
            (&["Right"], "Right"),
            (&["Enter"], "Enter"),
            (&["Escape"], "Escape"),
            (&["Tab"], "Tab"),
            (&["Shift", "Tab"], "BTab"),
            (&["RightShift", "Tab"], "BTab"),
            (&["Backspace"], "BSpace"),
            (&["Delete"], "DC"),
            (&["Insert"], "IC"),
            (&["PageUp"], "PPage"),
            (&["PageDown"], "NPage"),
            (&["Home"], "Home"),
            (&["End"], "End"),
            (&["Space"], "Space"),
            (&["Shift", "Space"], "S-Space"),
            (&["A"], "a"),
            (&["Z"], "z"),
            (&["Shift", "A"], "A"),
            (&["0"], "0"),
            (&["9"], "9"),
            (&["F1"], "F1"),
            (&["F12"], "F12"),
            (&["Shift", "Up"], "S-Up"),
            (&["Ctrl", "C"], "C-c"),
            (&["RightCtrl", "C"], "C-c"),
            (&["Alt", "X"], "M-x"),
            (&["RightAlt", "X"], "M-x"),
            (&["Ctrl", "Alt", "Delete"], "C-M-DC"),
            (&["Ctrl", "Shift", "A"], "C-A"),
            (&["Ctrl", "Shift", "Tab"], "C-BTab"),
            (&["Ctrl", "Shift", "F5"], "C-S-F5"),
        ] {
            assert_eq!(key(keys).as_deref(), Some(name), "{keys:?}");
        }
        for keys in [
            &[][..],
            &["Meta", "A"],
            &["Super", "A"],
            &["Ctrl"],
            &["Shift"],
            &["Alt"],
            &["Ctrl", "Shift"],
            &["Comma"],
            &[","],
            &["Minus"],
            &["F0"],
            &["F13"],
            &["Ctrl", "Comma"],
            &["AB"],
        ] {
            assert_eq!(key(keys), None, "{keys:?}");
        }
    }

    /// v7.9 ticket 80: a Value knob writes only inside the home folder; `..`, a symlinked
    /// folder and a symlinked file that lead out are refused, naming the rule.
    #[test]
    fn value_knob_writes_only_inside_home() {
        use super::value_path_allowed;
        let root = std::env::temp_dir().join(format!("vibeconsole-value-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (home, outside) = (root.join("home"), root.join("outside"));
        std::fs::create_dir_all(home.join("dials")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, home.join("out")).unwrap();
        std::os::unix::fs::symlink(outside.join("x"), home.join("x-link")).unwrap();
        let at = |p: &std::path::Path| p.to_string_lossy().into_owned();
        assert!(value_path_allowed(&at(&home.join("dials/value")), &home).is_ok());
        assert!(value_path_allowed(&at(&home.join("value")), &home).is_ok());
        for bad in [
            outside.join("value"),
            home.join("../outside/value"),
            home.join("out/value"),
            home.join("x-link"),
            home.clone(),
        ] {
            let error = value_path_allowed(&at(&bad), &home)
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("outside your home folder"),
                "{bad:?}: {error}"
            );
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    /// v7.7 ticket 208: the focused window's title from the extension; an extension without
    /// `FocusedTitle` (before a re-login) is "own terminal focus unavailable".
    #[test]
    fn focused_title_reads_the_extension_or_is_unavailable() {
        let reply = |out: &'static str| move |_: &[String]| -> Result<String> { Ok(out.into()) };
        assert_eq!(
            focused_title(reply("('VibeConsole-42',)\n")).unwrap(),
            "VibeConsole-42"
        );
        // A title with an apostrophe comes back double-quoted; it's still read.
        assert_eq!(
            focused_title(reply("(\"Don't stop - YouTube\",)\n")).unwrap(),
            "Don't stop - YouTube"
        );
        let missing = focused_title(|_: &[String]| -> Result<String> {
            Err("No such method 'FocusedTitle'".into())
        })
        .unwrap_err()
        .to_string();
        assert!(
            missing.starts_with("own terminal focus unavailable"),
            "{missing}"
        );
    }
    use super::*;

    /// v7.7 ticket 182: a tmux jump round-trips, refuses a window that isn't a simple name,
    /// selects the window as one argument, opens a terminal only when none is attached, and
    /// names an agent that isn't running.
    #[test]
    fn tmux_jump_selects_the_window_and_names_a_missing_agent() {
        let action = Action::TmuxJump("claude".into());
        assert_eq!(Action::parse(&action.encode()).unwrap(), action);
        for bad in [
            "tmux-jump:",
            "tmux-jump:a b",
            "tmux-jump:../x",
            "tmux-jump:a;b",
        ] {
            assert!(Action::parse(bad).is_err(), "{bad}");
        }
        let run = |session: bool, window: bool, clients: &str| {
            let calls = std::cell::RefCell::new(Vec::new());
            let mut opened = 0;
            let result = tmux_jump(
                "api",
                &mut |args| {
                    calls.borrow_mut().push(args.join(" "));
                    Ok(match args[0] {
                        "has-session" => (session, String::new()),
                        // v7.9 ticket 201: found by exact name, selected by its id.
                        "list-windows" if window => (true, "@3\tapi-2\n@5\tapi\n".into()),
                        "list-windows" => (true, "@3\tapi-2\n".into()),
                        "select-window" => (true, String::new()),
                        _ => (true, clients.to_string()),
                    })
                },
                &mut || {
                    opened += 1;
                    Ok(())
                },
                // v9 ticket 181: the terminal showing it comes forward before the select.
                &mut || {
                    calls.borrow_mut().push("front".into());
                    Ok((clients == "/dev/pts/9").then(|| "not brought forward".into()))
                },
                &mut || Ok(false), // no agent of 3 Agents has this window
            );
            (
                result.map_err(|e| e.to_string()),
                calls.into_inner(),
                opened,
            )
        };
        let (result, calls, opened) = run(true, true, "");
        assert_eq!(calls[2], "select-window -t @5");
        assert!(!calls.contains(&"front".to_string()), "{calls:?}");
        assert!(result.unwrap().contains("terminal opened") && opened == 1);
        let (result, calls, opened) = run(true, true, "/dev/pts/3");
        assert_eq!((result.unwrap(), opened), ("tmux: went to api".into(), 0));
        assert_eq!(calls[2..], ["front", "select-window -t @5"]);
        let (result, _, _) = run(true, true, "/dev/pts/9");
        assert_eq!(result.unwrap(), "tmux: went to api; not brought forward");
        assert_eq!(
            run(true, false, "").0.unwrap_err(),
            "tmux: agent api isn't running"
        );
        let (result, calls, _) = run(false, false, "");
        assert!(result.unwrap_err().contains("isn't running") && calls.len() == 1);
    }

    #[test]
    fn herdr_focus_keeps_to_herdrs_agent_names() {
        let action = Action::HerdrFocus("api-1".into());
        assert_eq!(Action::parse(&action.encode()).unwrap(), action);
        for bad in [
            "herdr-focus:",
            "herdr-focus:API",
            "herdr-focus:-x",
            "herdr-focus:a b",
        ] {
            assert!(Action::parse(bad).is_err(), "{bad}");
        }
    }

    /// v7 ticket 21: a tap minimizes/restores, a one-second hold quits an open app; early
    /// release, pause or clear cancels; a minimized app is never quit.
    #[test]
    fn hold_to_quit_taps_hold_and_cancel() {
        let pad = crate::Control::from_note(10, 42).unwrap();
        let at = Instant::now();
        let ms = |n| at + Duration::from_millis(n);
        let mut holds = Holds::default();
        holds.press(pad, ms(0));
        assert!(holds.due(ms(900)).is_empty());
        assert!(holds.release(pad, ms(950)), "a tap");
        holds.press(pad, ms(2000));
        assert_eq!(holds.due(ms(3000)), [pad]);
        assert!(
            !holds.release(pad, ms(3100)),
            "the hold already quit; its release does nothing"
        );
        holds.press(pad, ms(4000));
        holds.clear();
        assert!(holds.due(ms(6000)).is_empty(), "a pause cancels");
        assert!(!holds.release(pad, ms(6100)));

        let path = "/usr/share/applications/firefox.desktop";
        for (state, quits) in [
            ("focused", true),
            ("background", true),
            ("minimized", false),
            ("none", false),
        ] {
            let mut calls = Vec::new();
            app_quit(path, |args| {
                calls.push(args.join(" "));
                Ok(format!("('{state}',)"))
            })
            .unwrap();
            assert_eq!(
                calls
                    .iter()
                    .any(|c| c.contains("Apply") && c.contains("close")),
                quits,
                "{state}"
            );
        }
        let action = Action::AppToggleQuit(path.into());
        assert_eq!(Action::parse(&action.encode()).unwrap(), action);
        assert_eq!(
            Action::parse(&Action::AppQuit(path.into()).encode()).unwrap(),
            Action::AppQuit(path.into())
        );
    }

    /// 15 Dec 2026: a prompt whose file is gone fails naming its stage and the prompt, never
    /// a bare "No such file or directory"; nothing is sent (it fails before the agent).
    #[test]
    fn a_missing_prompt_file_names_its_stage() {
        let gone =
            std::env::temp_dir().join(format!("vibeconsole-gone-{}/ask", std::process::id()));
        let error = send_prompt_at(&gone, "ask", "claude", true, &|| false)
            .unwrap_err()
            .to_string();
        assert_eq!(
            error,
            format!(
                "file I/O: prompt {}: No such file or directory (os error 2)",
                gone.display()
            )
        );
    }

    /// v7 ticket 20: a prompt sequence sends one step per sent tap, wraps after the last,
    /// and round-trips; only prompts can be steps.
    #[test]
    fn prompt_sequences_send_each_step_once_then_wait_for_a_hold() {
        let prompt = |file: &str| Action::Prompt {
            file: file.into(),
            target: Target::Agent("claude".into()),
            enter: true,
        };
        let steps = vec![prompt("plan"), prompt("build"), prompt("review")];
        let sequence = Action::PromptSequence(steps.clone());
        assert_eq!(Action::parse(&sequence.encode()).unwrap(), sequence);
        assert!(Action::parse("prompts:").is_err());
        assert!(Action::parse("prompts:output-mute").is_err());
        assert_eq!(sequence.agents(), ["claude", "claude", "claude"]);
        let pad = crate::Control::from_note(10, 36).unwrap();
        let mut positions = Positions::default();
        let mut sent = Vec::new();
        for tap in 0..6 {
            let step = positions.current(pad, &steps);
            sent.push(step);
            // The second tap was rejected (queue full): it doesn't move on.
            if tap != 1 {
                positions.sent(pad, &steps);
            }
        }
        // v7 ticket 88: 1, 2, 3, then nothing until a hold starts it over.
        assert_eq!(sent, [Some(0), Some(1), Some(1), Some(2), None, None]);
        assert_eq!(positions.label(pad, &steps), "done · hold to start over");
        positions.restart(pad);
        assert_eq!(positions.label(pad, &steps), "1/3");
        positions.sent(pad, &steps);
        positions.sent(pad, &steps);
        assert_eq!(positions.label(pad, &steps), "3/3");
        // Editing the steps (here a reorder) starts it at step 1; so does a restart.
        let reordered = vec![prompt("build"), prompt("plan"), prompt("review")];
        assert_eq!(positions.current(pad, &reordered), Some(0));
        assert_eq!(positions.current(pad, &steps[..1]), Some(0));
        assert_eq!(Positions::default().label(pad, &steps), "1/3");
    }

    /// Review of v7.9 tickets 15 and 269: a single-use prompt used up leaves its saved prompt
    /// sequence; each place in that sequence keeps its next step instead of starting over (no
    /// replay), whether it was before or after the prompt that went.
    #[test]
    fn a_used_up_prompt_leaving_a_sequence_keeps_each_place() {
        let prompt = |file: &str| Action::Prompt {
            file: file.into(),
            target: Target::Agent("claude".into()),
            enter: true,
        };
        let old = vec![prompt("a"), prompt("b"), prompt("c")];
        let new = vec![prompt("a"), prompt("c")];
        let [early, late, other] = [36, 37, 38].map(|n| crate::Control::from_note(10, n).unwrap());
        let mut positions = Positions::default();
        positions.sent(early, &old); // next: b
        for _ in 0..2 {
            positions.sent(late, &old); // next: c
        }
        let elsewhere = [prompt("x"), prompt("y")];
        positions.sent(other, &elsewhere);
        positions.carry(&old, &new, &|a| a.prompt_files() == ["b"]);
        assert_eq!(positions.current(early, &new), Some(1), "b went: c is next");
        assert_eq!(
            positions.current(late, &new),
            Some(1),
            "c is still next, never a again"
        );
        assert_eq!(
            positions.current(other, &elsewhere),
            Some(1),
            "another sequence untouched"
        );
    }

    /// v7 ticket 102: Orca actions find Orca IDE's command, never GNOME's screen reader (also
    /// called `orca`), even when the screen reader comes first on PATH.
    #[test]
    fn orca_ide_is_found_and_the_screen_reader_never_is() {
        let root =
            std::env::temp_dir().join(format!("vibeconsole-orca-cli-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (reader, ide, home) = (
            root.join("usr-bin"),
            root.join("ide-bin"),
            root.join("home"),
        );
        for dir in [&reader, &ide, &home] {
            fs::create_dir_all(dir).unwrap();
        }
        fs::write(
            reader.join("orca"),
            "#!/usr/bin/python3\n#\n# Orca\n# Copyright The Orca Team\n",
        )
        .unwrap();
        fs::write(
            ide.join("orca"),
            "#!/usr/bin/env bash\nexec '/opt/Orca/resources/bin/orca-ide' \"$@\"\n",
        )
        .unwrap();
        for program in [&reader, &ide] {
            crate::system::files::make_program(&program.join("orca")).unwrap();
        }
        let path = |dirs: &[&PathBuf]| std::env::join_paths(dirs).unwrap();
        // The screen reader first on PATH: skipped; Orca IDE's script further on: used.
        assert_eq!(
            find_orca_cli(Some(&home), &path(&[&reader, &ide])),
            Some(ide.join("orca"))
        );
        // Only the screen reader: nothing; Orca actions then fail instead of starting it.
        assert_eq!(find_orca_cli(Some(&home), &path(&[&reader])), None);
        assert_eq!(find_orca_cli(None, &path(&[])), None);
        // Orca IDE's own shim wins over PATH.
        let shim = home.join(".config/orca/linux-orca-cli-shim");
        fs::create_dir_all(&shim).unwrap();
        fs::write(shim.join("orca"), "#!/usr/bin/env bash\n").unwrap();
        crate::system::files::make_program(&shim.join("orca")).unwrap();
        assert_eq!(
            find_orca_cli(Some(&home), &path(&[&reader])),
            Some(shim.join("orca"))
        );
        fs::remove_dir_all(root).unwrap();
    }

    /// v7 ticket 98: Orca's keys go out only while Orca is focused; in another app nothing is
    /// sent and the result says why; a desktop that can't tell is an error, never a guess.
    #[test]
    fn orca_keys_are_sent_only_while_orca_is_focused() {
        let needs_me = crate::mappings::orca_needs_me_steps();
        let sent = std::cell::RefCell::new(Vec::new());
        let tap = |keys: Vec<crate::key::Key>| {
            sent.borrow_mut().push(keys);
            Ok(())
        };
        let focused = |id: &str| Ok(Some(id.to_owned()));
        assert_eq!(
            orca_keys(&needs_me, focused("orca-ide.desktop"), &|| false, &tap).unwrap(),
            None
        );
        assert_eq!(
            *sent.borrow(),
            [
                vec![crate::key::Key::KEY_LEFTCTRL, crate::key::Key::KEY_J],
                vec![crate::key::Key::KEY_LEFTCTRL, crate::key::Key::KEY_1]
            ]
        );
        sent.borrow_mut().clear();
        for other in [
            focused("org.gnome.Ptyxis.desktop"),
            focused("orca.desktop"),
            Ok(None),
        ] {
            assert_eq!(
                orca_keys(&needs_me, other, &|| false, &tap)
                    .unwrap()
                    .as_deref(),
                Some("Orca isn't focused; nothing sent")
            );
        }
        // v9 ticket 120: a shortcut on the `.` key, as saved, reaches Orca.
        let Action::OrcaKeys(period) = Action::parse("orca-keys:keys:Ctrl+Period").unwrap() else {
            panic!("not Orca keys");
        };
        orca_keys(&period, focused("orca-ide.desktop"), &|| false, &tap).unwrap();
        assert_eq!(
            sent.take(),
            [[crate::key::Key::KEY_LEFTCTRL, crate::key::Key::KEY_DOT]]
        );
        let unknown = orca_keys(&needs_me, Err("no extension".into()), &|| false, &tap);
        assert!(unknown.is_err());
        assert!(
            sent.borrow().is_empty(),
            "nothing sent outside Orca: {:?}",
            sent.borrow()
        );
        // The screen reader's desktop ID is never taken for Orca IDE.
        assert!(!orca_in_front(Ok(Some("orca.desktop".into()))).unwrap());
    }

    /// v7.9 ticket 327: a cancel after tmux's paste still sends its Enter (never a line left
    /// typed but unsent); a cancel before the paste sends neither. tmux is stood in.
    #[test]
    fn a_cancel_after_the_tmux_paste_still_sends_its_enter() {
        for (cancel_after, sent, ok) in [("paste-buffer", 3, true), ("load-buffer", 1, false)] {
            let cancelled = std::cell::Cell::new(false);
            let mut calls = Vec::new();
            let result = paste_into_tmux(
                "/p",
                "=vibe:=claude",
                true,
                &|| cancelled.get(),
                &mut |args| {
                    calls.push(args[0].to_owned());
                    cancelled.set(cancelled.get() || args[0] == cancel_after);
                    Ok(())
                },
            );
            assert_eq!(
                calls.len(),
                sent,
                "cancelled after {cancel_after}: {calls:?}"
            );
            assert_eq!(
                result.is_ok(),
                ok,
                "cancelled after {cancel_after}: {result:?}"
            );
        }
    }

    /// v7 ticket 94: a step's own text is what reaches the agent: the buffer tmux loads holds
    /// the step's text, not the saved prompt's, and the file is gone after the send and after
    /// a failed paste. tmux is stood in; nothing real starts.
    #[test]
    fn a_steps_own_text_is_what_tmux_loads_and_its_file_is_removed() {
        let dir = std::env::temp_dir().join(format!("vibeconsole-own-text-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("plan"), "Saved plan.\n").unwrap();
        let only_plan = |dir: &Path| {
            let names = fs::read_dir(dir)
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect::<Vec<_>>();
            assert_eq!(names, ["plan"], "the step's file is removed");
        };
        let mut calls = Vec::new();
        let mut loaded = String::new();
        let sent = with_own_text_in::<String>(&dir, "Step text.\n", |path| {
            let path = path.to_str().unwrap();
            paste_into_tmux(path, "=vibe:=claude", true, &|| false, &mut |args| {
                calls.push(args.join(" "));
                if args[0] == "load-buffer" {
                    loaded = fs::read_to_string(args[3])?;
                }
                Ok(())
            })?;
            Ok("sent".into())
        });
        assert_eq!(sent.unwrap(), "sent");
        assert_eq!(
            loaded, "Step text.\n",
            "the step's text, not the saved prompt's"
        );
        assert!(
            calls[1].starts_with("paste-buffer") && calls[1].ends_with("-t =vibe:=claude"),
            "{calls:?}"
        );
        assert_eq!(calls.len(), 3, "load, paste, then Enter: {calls:?}");
        only_plan(&dir);
        let failed = with_own_text_in(&dir, "Other text.\n", |path| {
            let path = path.to_str().unwrap();
            paste_into_tmux(path, "=vibe:=claude", false, &|| false, &mut |args| {
                if args[0] == "paste-buffer" {
                    return Err("tmux paste-buffer: can't find session vibe".into());
                }
                Ok(())
            })
            .map(|()| String::new())
        });
        assert!(
            failed
                .unwrap_err()
                .to_string()
                .contains("can't find session")
        );
        only_plan(&dir);
        fs::remove_dir_all(dir).unwrap();
    }

    /// v7.9 ticket 201: a prompt for tmux agent `a.b` pastes into its window id (tmux reads
    /// `=vibe:=a.b` as window `a`, pane `b`); no id gets nothing pasted. Ticket 221: the id
    /// comes from `ensure_agent`'s listing (`a_tmux_prompt_lists_the_windows_once`).
    #[test]
    fn a_prompt_pastes_into_the_agents_window_by_its_id() {
        let mut calls = Vec::new();
        let mut tmux = |args: &[&str]| -> Result<(bool, String)> {
            calls.push(args.join(" "));
            Ok((true, String::new()))
        };
        prompt_into_window("/tmp/p", "a.b", Some("@7"), true, &|| false, &mut tmux).unwrap();
        assert_eq!(
            calls,
            [
                "load-buffer -b vibeconsole-prompt /tmp/p",
                "paste-buffer -d -p -b vibeconsole-prompt -t @7",
                "send-keys -t @7 Enter",
            ]
        );
        calls.clear();
        let mut tmux = |args: &[&str]| -> Result<(bool, String)> {
            calls.push(args.join(" "));
            Ok((true, String::new()))
        };
        let missing = prompt_into_window("/tmp/p", "a.b", None, true, &|| false, &mut tmux);
        assert_eq!(
            missing.unwrap_err().to_string(),
            "tmux: agent window a.b isn't in session vibe"
        );
        assert!(calls.is_empty(), "nothing pasted: {calls:?}");
    }

    /// v7 ticket 81: a sequence step edited "for this sequence only" carries its own text,
    /// kept through the action encoding whatever it holds (lines, tabs, colons, any script);
    /// an empty, oversized or badly encoded text is refused.
    #[test]
    fn a_step_keeps_its_own_text_through_the_encoding() {
        let text = "Plan: read the spec\n\t- then the tickets:\n«ünïcode» 👍\n";
        let own = Action::PromptOwn {
            file: "plan".into(),
            target: Target::Agent("claude".into()),
            enter: true,
            text: text.into(),
        };
        let saved = Action::Prompt {
            file: "build".into(),
            target: Target::Agent("claude".into()),
            enter: false,
        };
        let sequence = Action::PromptSequence(vec![own.clone(), saved]);
        let encoded = sequence.encode();
        assert!(
            !encoded.contains(['\n', '\t']),
            "one TSV field: {encoded:?}"
        );
        assert_eq!(Action::parse(&encoded).unwrap(), sequence);
        assert_eq!(own.prompt_files(), ["plan"], "still names its prompt");
        // Deleting a prompt warns about every sequence step that uses it.
        assert_eq!(sequence.prompt_files(), ["plan", "build"]);
        assert!(
            own.description().contains("Edited in this sequence"),
            "{}",
            own.description()
        );
        for bad in [String::new(), " \n".into(), "x".repeat(64 * 1024 + 1)] {
            let step = Action::PromptOwn {
                file: "plan".into(),
                target: Target::Agent("claude".into()),
                enter: true,
                text: bad,
            };
            assert!(step.validate().is_err());
        }
        assert!(Action::parse("prompt-own:plan:claude:enter:zz").is_err());
        assert!(Action::parse("prompt-own:plan:claude:enter:").is_err());
    }

    /// v7 ticket 19: the free-key helper picks an unused Ctrl+Alt key, keeps every user
    /// binding, and refuses a file it can't read.
    #[test]
    fn free_key_helper_adds_an_unused_ctrl_alt_key_and_keeps_user_keys() {
        let file = r#"[{"key":"mod+alt+a","command":"x.one","when":"!terminalFocus"},
                       {"key":"ctrl+alt+b","command":"x.two"}]"#;
        let key = free_t3_key(file).unwrap();
        assert_eq!(key, "mod+alt+c", "a and b are taken");
        let written = add_t3_binding(file, "chat.newLocal", &key).unwrap();
        let value: serde_json::Value = serde_json::from_str(&written).unwrap();
        assert_eq!(value.as_array().unwrap().len(), 3);
        assert_eq!(
            value[0]["when"], "!terminalFocus",
            "user keys kept as they are"
        );
        assert_eq!(
            t3_keys(&written, "chat.newLocal").unwrap(),
            ["Ctrl", "Alt", "C"]
        );
        let busy = (b'a'..=b'z')
            .map(|c| format!(r#"{{"key":"mod+alt+{}","command":"c"}}"#, c as char))
            .collect::<Vec<_>>()
            .join(",");
        assert_eq!(free_t3_key(&format!("[{busy}]")).unwrap(), "mod+alt+0");
        assert!(free_t3_key("{").is_err());
        assert!(add_t3_binding("not json", "c", "mod+alt+c").is_err());
        assert!(add_t3_binding("{}", "c", "mod+alt+c").is_err());
    }

    /// v7 ticket 17: T3 actions use the user's own T3 key file, read at press time.
    #[test]
    fn t3_commands_use_the_keys_in_t3s_own_file() {
        let file = r#"[
            {"key":"mod+shift+d","command":"composer.dictation","when":"!terminalFocus"},
            {"key":"mod+n","command":"chat.new"},
            {"key":"mod+]","command":"thread.next"},
            {"key":"mod++","command":"preview.zoomIn"},
            {"key":"mod+.","command":"stop"},
            {"key":"f6","command":"workspace.focusNext"}]"#;
        assert_eq!(
            t3_keys(file, "composer.dictation").unwrap(),
            ["Ctrl", "Shift", "D"]
        );
        assert_eq!(t3_keys(file, "chat.new").unwrap(), ["Ctrl", "N"]);
        assert_eq!(
            t3_keys(file, "thread.next").unwrap(),
            ["Ctrl", "RightBracket"]
        );
        assert_eq!(
            t3_keys(file, "preview.zoomIn").unwrap(),
            ["Ctrl", "Shift", "Equal"]
        );
        assert_eq!(t3_keys(file, "workspace.focusNext").unwrap(), ["F6"]);
        assert_eq!(t3_keys(file, "stop").unwrap(), ["Ctrl", "Period"]); // v9 ticket 120
        // A key the user changed is what's pressed.
        let changed = file.replace("mod+n", "mod+alt+n");
        assert_eq!(t3_keys(&changed, "chat.new").unwrap(), ["Ctrl", "Alt", "N"]);
        assert_eq!(
            t3_keys(file, "thread.jump.1").unwrap_err().to_string(),
            "T3 Code has no key for thread.jump.1"
        );
        assert!(
            t3_keys("{", "chat.new")
                .unwrap_err()
                .to_string()
                .starts_with("T3 key file")
        );
        let action = Action::T3("chat.new".into());
        assert_eq!(Action::parse(&action.encode()).unwrap(), action);
        assert!(Action::parse("t3:chat.new; rm").is_err());
    }

    /// A stand-in window extension: `state` for every desktop ID; Focused names `before` until a
    /// restore, then `after` (`after2` from its second answer on). `missing`: no extension.
    fn stand_in_extension(root: &Path, state: &str, before: &str, after: &str, after2: &str) {
        let r = root.display();
        let script = format!(
            "case \"$*\" in \
             *Windows.State*) echo \"('{state}',)\";; \
             *Windows.Apply*count*) echo '(uint32 1,)';; \
             *Windows.Apply*) touch '{r}/restored'; echo '(uint32 1,)';; \
             *Windows.Focused*) if [ -e '{r}/restored' ] || [ '{state}' = focused ]; then \
               if [ -e '{r}/seen' ]; then echo \"('{after2}',)\"; else touch '{r}/seen'; echo \"('{after}',)\"; fi; \
               else echo \"('{before}',)\"; fi;; esac"
        );
        let script = match state {
            "missing" => {
                "echo 'GDBus.Error:org.freedesktop.DBus.Error.ServiceUnknown' >&2; exit 1".into()
            }
            _ => script,
        };
        fs::write(root.join("bin/gdbus"), script).unwrap();
        let _ = fs::remove_file(root.join("restored"));
        let _ = fs::remove_file(root.join("seen"));
    }
    /// A desktop entry the stand-in catalog lists, by its desktop ID.
    fn stand_in_entry(root: &Path, id: &str) {
        let apps = root.join("applications");
        fs::create_dir_all(&apps).unwrap();
        fs::write(
            apps.join(id),
            "[Desktop Entry]\nType=Application\nName=App\nExec=app\n",
        )
        .unwrap();
    }

    /// v9 tickets 137 and 181: a T3 Code button, fired as a pad fires it, first asks the session
    /// to let go of held keys (an empty tap), brings T3 Code to the front and taps its key only
    /// once T3 Code is seen there, and again just before the tap. Otherwise it says why, alone
    /// or as a sequence step, and the steps after it never reach another window.
    #[test]
    fn t3_keys_go_only_to_t3_code_brought_to_the_front() {
        use crate::key::Key as K;
        let (root, stand_in) = stand_in_desktop("t3-front");
        let file = r#"[{"key":"mod+n","command":"chat.new"}]"#;
        fs::write(t3_key_file().unwrap(), file).unwrap();
        let alone = Action::T3("chat.new".into());
        let sequence = Action::Sequence(vec![
            Step::Do(alone.clone()),
            Step::Keys(vec!["Enter".into()]),
        ]);
        let press = |action: &Action| {
            let taps = std::cell::RefCell::new(Vec::new());
            let said = perform(action, None, &|| false, &|keys| {
                taps.borrow_mut().push(keys);
                Ok(())
            });
            (said.map_err(|e| e.to_string()), taps.into_inner())
        };
        let restored = || root.join("restored").exists();
        let chat_new = vec![K::KEY_LEFTCTRL, K::KEY_N];
        let editor = "org.gnome.TextEditor.desktop";
        let nightly = "appimagekit_99c9-T3_Code__Nightly_.desktop";
        let (said, taps) = press(&alone);
        assert_eq!(
            said.unwrap(),
            "T3 Code wasn't brought to the front (no desktop entry for T3 Code was found); nothing sent"
        );
        assert_eq!(taps, [vec![]]);
        for id in ["com.t3tools.T3Code.desktop", nightly] {
            let _ = fs::remove_dir_all(root.join("applications"));
            stand_in_entry(&root, id);
            // Minimized: restored, confirmed, then the key.
            stand_in_extension(&root, "minimized", editor, id, id);
            let (said, taps) = press(&alone);
            assert_eq!(said.unwrap(), "T3 Code: chat.new (Ctrl+N)", "{id}");
            assert_eq!(taps, [vec![], chat_new.clone()], "{id}");
            assert!(restored(), "{id}");
            stand_in_extension(&root, "background", editor, id, id);
            let (said, taps) = press(&sequence);
            assert_eq!(said.unwrap(), "Sequence finished (2 steps)", "{id}");
            assert_eq!(taps, [vec![], chat_new.clone(), vec![K::KEY_ENTER]], "{id}");
            // Already in front: count the windows, restore nothing.
            stand_in_extension(&root, "focused", editor, id, id);
            let (said, taps) = press(&alone);
            assert_eq!(said.unwrap(), "T3 Code: chat.new (Ctrl+N)", "{id}");
            assert_eq!(taps, [vec![], chat_new.clone()], "{id}");
            assert!(!restored(), "{id}");
        }
        // Already in front with two windows: count, restore nothing, send no keys.
        let _ = fs::remove_dir_all(root.join("applications"));
        stand_in_entry(&root, "com.t3tools.T3Code.desktop");
        let r = root.display();
        fs::write(
            root.join("bin/gdbus"),
            format!(
                "case \"$*\" in \
                 *Windows.State*) echo \"('focused',)\";; \
                 *Windows.Apply*count*) echo '(uint32 2,)';; \
                 *Windows.Apply*) touch '{r}/restored'; echo '(uint32 2,)';; \
                 *Windows.Focused*) echo \"('com.t3tools.T3Code.desktop',)\";; esac"
            ),
        )
        .unwrap();
        let _ = fs::remove_file(root.join("restored"));
        let (said, taps) = press(&alone);
        assert_eq!(
            said.unwrap(),
            "T3 Code wasn't brought to the front (it has 2 windows, so which one is meant can't be told); nothing sent"
        );
        assert_eq!(taps, [vec![]]);
        assert!(!restored());
        let _ = fs::remove_dir_all(root.join("applications"));
        stand_in_entry(&root, nightly);
        let gone = "T3 Code wasn't brought to the front (";
        for (state, after, after2, why) in [
            (
                "background",
                editor,
                editor,
                "its window didn't take focus); nothing sent",
            ),
            (
                "missing",
                nightly,
                nightly,
                "the VibeConsole window extension isn't running); nothing sent",
            ),
            // Seen in front, then gone just before the tap.
            ("minimized", nightly, editor, ""),
        ] {
            stand_in_extension(&root, state, editor, after, after2);
            let (said, taps) = press(&alone);
            let said = said.unwrap();
            match why {
                "" => assert_eq!(said, "T3 Code isn't focused; nothing sent"),
                why => assert_eq!(said, format!("{gone}{why}"), "{state}"),
            }
            assert_eq!(taps, [vec![]], "{state}: only held keys let go");
            stand_in_extension(&root, state, editor, after, after2);
            let (said, taps) = press(&sequence);
            let said = said.unwrap_err();
            assert!(
                said.starts_with("step 1 (") && said.contains("nothing sent"),
                "{said}"
            );
            assert_eq!(taps, [vec![]], "{state}: {taps:?}");
        }
        assert_eq!(fs::read_to_string(t3_key_file().unwrap()).unwrap(), file);
        drop(stand_in);
        fs::remove_dir_all(root).unwrap();
    }

    /// v9 ticket 181: herdr's Go to restores herdr's window and confirms it in front before it
    /// asks herdr to focus the agent; without the extension it still does, and says so. Rex's
    /// opens a new terminal, which comes to the front by itself: held keys are let go first.
    #[test]
    fn herdr_is_brought_forward_before_its_agent_and_rex_lets_go_of_keys_first() {
        let (root, stand_in) = stand_in_desktop("herdr-front");
        let r = root.display();
        let log = root.join("order.log");
        stand_in_entry(&root, "dev.herdr.Herdr.desktop");
        fs::write(
            root.join("bin/herdr"),
            format!("echo \"herdr $*\" >> '{r}/order.log'"),
        )
        .unwrap();
        let press = |action: &Action| {
            let taps = std::cell::RefCell::new(Vec::new());
            let said = perform(action, None, &|| false, &|keys| {
                taps.borrow_mut().push(keys);
                Ok(())
            });
            (said.map_err(|e| e.to_string()), taps.into_inner())
        };
        let herdr = "dev.herdr.Herdr.desktop";
        stand_in_extension(&root, "minimized", "org.gnome.Ptyxis.desktop", herdr, herdr);
        let gdbus = fs::read_to_string(root.join("bin/gdbus")).unwrap();
        fs::write(
            root.join("bin/gdbus"),
            format!("echo \"gdbus $(echo \"$*\" | grep -o 'Windows\\.[A-Za-z]*')\" >> '{r}/order.log'; {gdbus}"),
        )
        .unwrap();
        let focus = Action::HerdrFocus("api".into());
        let (said, taps) = press(&focus);
        assert_eq!(said.unwrap(), "herdr: focused api");
        assert_eq!(taps, [vec![]]);
        assert_eq!(
            fs::read_to_string(&log).unwrap(),
            "gdbus Windows.State\ngdbus Windows.Apply\ngdbus Windows.Focused\nherdr agent focus api\n"
        );
        stand_in_extension(&root, "missing", "", "", "");
        let (said, _) = press(&focus);
        assert_eq!(
            said.unwrap(),
            "herdr: focused api; herdr could not be brought forward: the VibeConsole window extension isn't running"
        );
        let (said, taps) = press(&Action::RexAttach("gone".into()));
        assert!(said.is_err(), "{said:?}");
        assert_eq!(taps, [vec![]]);
        drop(stand_in);
        fs::remove_dir_all(root).unwrap();
    }

    /// v9 ticket 181: Orca's keys, alone or as a sequence step, wait for Orca IDE to be brought
    /// to the front; without the window extension they are withheld and the sequence stops.
    #[test]
    fn orca_keys_go_only_to_orca_brought_to_the_front() {
        use crate::key::Key as K;
        let (root, stand_in) = stand_in_desktop("orca-front");
        stand_in_entry(&root, "orca-ide.desktop");
        stand_in_entry(&root, "orca.desktop"); // GNOME's screen reader is never Orca IDE
        let keys = Action::OrcaKeys(vec![Step::Keys(vec!["Ctrl".into(), "J".into()])]);
        let sequence = Action::Sequence(vec![
            Step::Do(keys.clone()),
            Step::Keys(vec!["Enter".into()]),
        ]);
        let press = |action: &Action| {
            let taps = std::cell::RefCell::new(Vec::new());
            let said = perform(action, None, &|| false, &|keys| {
                taps.borrow_mut().push(keys);
                Ok(())
            });
            (said.map_err(|e| e.to_string()), taps.into_inner())
        };
        let ctrl_j = vec![K::KEY_LEFTCTRL, K::KEY_J];
        let orca = "orca-ide.desktop";
        stand_in_extension(&root, "minimized", "org.gnome.Ptyxis.desktop", orca, orca);
        let (said, taps) = press(&keys);
        assert!(said.is_ok(), "{said:?}");
        assert_eq!(taps, [vec![], ctrl_j.clone()]);
        stand_in_extension(&root, "missing", "", "", "");
        let (said, taps) = press(&keys);
        assert_eq!(
            said.unwrap(),
            "Orca wasn't brought to the front (the VibeConsole window extension isn't running); nothing sent"
        );
        assert_eq!(taps, [vec![]]);
        let (said, taps) = press(&sequence);
        assert!(said.unwrap_err().contains("nothing sent"));
        assert_eq!(taps, [vec![]]);
        drop(stand_in);
        fs::remove_dir_all(root).unwrap();
    }

    /// v9 ticket 181: a stand-in for each app and its window: every program it runs writes its
    /// name to `<root>/order.log`, the window calls by their method.
    fn stand_in_apps(name: &str) -> (PathBuf, crate::StandIn) {
        let (root, stand_in) = stand_in_desktop(name);
        let r = root.display();
        for id in [
            "orca-ide.desktop",
            "com.t3tools.T3Code.desktop",
            "dev.herdr.Herdr.desktop",
        ] {
            stand_in_entry(&root, id);
        }
        let log = |what: &str| format!("echo \"{what}\" >> '{r}/order.log'; ");
        let recorded: serde_json::Value =
            serde_json::from_str(include_str!("../../testdata/t3-threads.json")).unwrap();
        fs::write(root.join("t3.json"), recorded["done"].to_string()).unwrap();
        fs::write(
            root.join("orca.json"),
            r#"{"ok":true,"result":{"terminals":[{"handle":"term_1","worktreePath":"/work/app","agentIdentity":"claude","tabId":"tab","leafId":"leaf","executionHostId":"local"}]}}"#,
        )
        .unwrap();
        for (program, script) in [
            ("herdr", log("herdr $*")),
            (
                "orca",
                format!(
                    "{}case \"$*\" in *list*) cat '{r}/orca.json';; esac",
                    log("orca $1 $2")
                ),
            ),
            ("t3", format!("cat '{r}/t3.json'")),
            (
                "gio",
                format!(
                    "case \"$1\" in mime) echo 'Default: chatgpt.desktop';; *) {};; esac",
                    log("gio $1 ${2%%:*}").trim_end_matches("; ")
                ),
            ),
            (
                "tmux",
                format!(
                    "case \"$1\" in has-session) ;; list-windows) printf '@7\\tclaude\\n';; \
                     list-clients) echo /dev/pts/3;; *) {};; esac",
                    log("tmux $1").trim_end_matches("; ")
                ),
            ),
        ] {
            fs::write(root.join("bin").join(program), script).unwrap();
        }
        let config = crate::mappings::Config {
            tmux_app: Some("org.gnome.Ptyxis.desktop".into()),
            ..crate::mappings::Config::default()
        };
        crate::mappings::save_config(&crate::mappings::config_path().unwrap(), &config).unwrap();
        let prompts = prompts_dir().unwrap();
        fs::create_dir_all(&prompts).unwrap();
        fs::write(prompts.join("review"), "Look at it").unwrap();
        let state = crate::status::state_dir().unwrap();
        fs::create_dir_all(&state).unwrap();
        fs::write(state.join("t3-thread-api"), "mcp:1\tt3\t/work/app\n").unwrap();
        (root, stand_in)
    }
    /// [`stand_in_extension`] that also writes each window call to `<root>/order.log`.
    fn logged_extension(root: &Path, state: &str, before: &str, after: &str) {
        stand_in_extension(root, state, before, after, after);
        let gdbus = fs::read_to_string(root.join("bin/gdbus")).unwrap();
        let log = format!(
            "echo \"$(echo \"$*\" | grep -o 'Windows\\.[A-Za-z]*')\" >> '{}/order.log'; ",
            root.display()
        );
        fs::write(root.join("bin/gdbus"), log + &gdbus).unwrap();
    }
    /// `action` as the worker runs it: what it said, the keys tapped and the order of the calls.
    #[allow(clippy::type_complexity)]
    fn pressed(
        root: &Path,
        action: &Action,
    ) -> (
        std::result::Result<String, String>,
        Vec<Vec<crate::key::Key>>,
        Vec<String>,
    ) {
        let log = root.join("order.log");
        let _ = fs::remove_file(&log);
        let _ = fs::remove_file(root.join("restored"));
        let _ = fs::remove_file(root.join("seen"));
        let taps = std::cell::RefCell::new(Vec::new());
        let said = perform(action, None, &|| false, &|keys| {
            taps.borrow_mut().push(keys);
            Ok(())
        });
        crate::front::unclaim();
        let calls = fs::read_to_string(&log).unwrap_or_default();
        (
            said.map_err(|e| e.to_string()),
            taps.into_inner(),
            calls.lines().map(str::to_owned).collect(),
        )
    }
    /// Each app's own go to, jump, next and new, with its window's desktop ID and what it runs.
    fn go_tos(root: &Path) -> Vec<(Action, &'static str, &'static [&'static str])> {
        let jump = |pane: Option<&str>| Action::OrcaJump {
            agent: "claude".into(),
            folder: "/work/app".into(),
            pane: pane.map(str::to_owned),
        };
        let codex: &[&str] = &["gio open codex"];
        vec![
            (
                jump(None),
                "orca-ide.desktop",
                &["orca terminal list", "orca terminal switch"],
            ),
            (
                jump(Some("tab:leaf")), // 1 Live's
                "orca-ide.desktop",
                &["orca terminal list", "orca terminal switch"],
            ),
            (
                Action::T3Thread("api".into()), // 1 Live's
                "com.t3tools.T3Code.desktop",
                &["gio open t3code"],
            ),
            (
                Action::HerdrFocus("api".into()),
                "dev.herdr.Herdr.desktop",
                &["herdr agent focus api"],
            ),
            (
                Action::TmuxJump("claude".into()),
                "org.gnome.Ptyxis.desktop",
                &["tmux select-window"],
            ),
            (
                Action::CodexChat("0199a213-81c0-7800-8aa1-bbab2a035a53".into()),
                "chatgpt.desktop",
                codex,
            ),
            (
                Action::NewChat {
                    app: ChatApp::Codex,
                    file: "review".into(),
                    dir: root.to_str().unwrap().into(),
                },
                "chatgpt.desktop",
                codex,
            ),
        ]
    }

    /// v9 ticket 181: each app's window, minimized or behind, is restored and seen in front
    /// before the app is asked anything; held keys are let go of first, once.
    #[test]
    fn every_apps_go_to_restores_and_sees_its_window_before_it_acts() {
        let (root, stand_in) = stand_in_apps("every-front");
        for state in ["minimized", "background"] {
            for (action, id, runs) in go_tos(&root) {
                logged_extension(&root, state, "org.gnome.TextEditor.desktop", id);
                let (said, taps, calls) = pressed(&root, &action);
                let said = said.unwrap_or_else(|e| panic!("{action:?}: {e}"));
                assert!(!said.contains("brought forward"), "{action:?}: {said}");
                let mut order = vec!["Windows.State", "Windows.Apply", "Windows.Focused"];
                order.extend(runs);
                assert_eq!(calls, order, "{action:?}");
                assert!(root.join("restored").exists(), "{action:?}");
                assert_eq!(taps, [vec![]], "{action:?}");
            }
        }
        drop(stand_in);
        fs::remove_dir_all(root).unwrap();
    }

    /// v9 ticket 181: when a sequence's go to can't bring its app forward, the go to still runs,
    /// but the keys and pastes after it would reach another window: none is sent, and it says why.
    #[test]
    fn a_sequence_types_nothing_after_a_go_to_that_isnt_in_front() {
        use crate::key::Key as K;
        let (root, stand_in) = stand_in_apps("sequence-front");
        let editor = "org.gnome.TextEditor.desktop";
        let enter = || Step::Keys(vec!["Enter".into()]);
        let paste = || {
            Step::Do(Action::Prompt {
                file: "review".into(),
                target: Target::Focused { shift: false },
                enter: false,
            })
        };
        for (action, id, runs) in go_tos(&root) {
            logged_extension(&root, "minimized", editor, id);
            let then_enter = Action::Sequence(vec![Step::Do(action.clone()), enter()]);
            let (said, taps, _) = pressed(&root, &then_enter);
            assert_eq!(said.unwrap(), "Sequence finished (2 steps)", "{action:?}");
            assert_eq!(taps, [vec![], vec![K::KEY_ENTER]], "{action:?}");
            let mut cases = vec![("missing", "the VibeConsole window extension isn't running")];
            if matches!(action, Action::HerdrFocus(_)) {
                // One app is enough: each of these waits out the real 1.5 seconds.
                cases.push(("background", "its window didn't take focus"));
            }
            for (state, why) in cases {
                let typed = match state {
                    "missing" => vec![enter(), paste()],
                    _ => vec![enter()],
                };
                for typed in typed {
                    logged_extension(&root, state, editor, editor);
                    let steps = vec![Step::Do(action.clone()), Step::Wait(1), typed];
                    let (said, taps, calls) = pressed(&root, &Action::Sequence(steps));
                    let said = said.unwrap_err();
                    assert!(
                        said.starts_with("step 3 (") && said.contains(why),
                        "{action:?}: {said}"
                    );
                    assert!(said.ends_with("nothing sent"), "{said}");
                    assert_eq!(taps, [vec![]], "{action:?}: only held keys let go");
                    assert!(
                        calls
                            .iter()
                            .rev()
                            .zip(runs.iter().rev())
                            .all(|(a, b)| a == b),
                        "{action:?}: {calls:?}"
                    );
                }
                if state != "missing" {
                    continue;
                }
                // Nothing typed after it: it finishes, and still says why.
                logged_extension(&root, state, editor, editor);
                let alone = Action::Sequence(vec![Step::Do(action.clone())]);
                let (said, _, _) = pressed(&root, &alone);
                let said = said.unwrap();
                assert!(
                    said.starts_with("Sequence finished (1 steps)") && said.contains(why),
                    "{action:?}: {said}"
                );
            }
        }
        // Another app brought forward since: the keys are for that one.
        logged_extension(&root, "background", editor, "orca-ide.desktop");
        let gdbus = fs::read_to_string(root.join("bin/gdbus")).unwrap();
        let herdr_none =
            format!("case \"$*\" in *State*dev.herdr*) echo '(bad)'; exit 0;; esac; {gdbus}");
        fs::write(root.join("bin/gdbus"), herdr_none).unwrap();
        let go = go_tos(&root);
        let steps = vec![
            Step::Do(go[3].0.clone()),
            Step::Do(go[0].0.clone()),
            enter(),
        ];
        let (said, taps, _) = pressed(&root, &Action::Sequence(steps));
        assert!(said.is_ok(), "{said:?}");
        assert_eq!(taps, [vec![], vec![], vec![K::KEY_ENTER]]);
        drop(stand_in);
        fs::remove_dir_all(root).unwrap();
    }

    /// v9 ticket 181: after a go to that isn't in front, a step that puts its own window there
    /// takes the keys that follow; so does the terminal of a tmux jump that can't be told.
    #[test]
    fn a_sequences_keys_follow_the_last_window_put_in_front() {
        use crate::key::Key as K;
        let (root, stand_in) = stand_in_apps("sequence-moves-on");
        let r = root.display();
        let enter = || Step::Keys(vec!["Enter".into()]);
        fs::write(
            t3_key_file().unwrap(),
            r#"[{"key":"mod+n","command":"chat.new"}]"#,
        )
        .unwrap();
        // herdr has two windows; T3 Code and Orca each come to the front.
        fs::write(
            root.join("bin/gdbus"),
            format!(
                "case \"$*\" in *State*) echo \"('background',)\";; \
                 *Apply*dev.herdr*) echo '(uint32 2,)';; \
                 *Apply*) for a in \"$@\"; do case $a in *.desktop) echo $a > '{r}/now';; esac; done; echo '(uint32 1,)';; \
                 *Focused*) echo \"('$(cat '{r}/now')',)\";; esac"
            ),
        )
        .unwrap();
        let herdr = || Step::Do(Action::HerdrFocus("api".into()));
        for own in [
            Action::T3("chat.new".into()),
            Action::OrcaKeys(vec![Step::Keys(vec!["Ctrl".into(), "J".into()])]),
        ] {
            let steps = vec![herdr(), Step::Do(own.clone()), enter()];
            let (said, taps, _) = pressed(&root, &Action::Sequence(steps));
            assert_eq!(said.unwrap(), "Sequence finished (3 steps)", "{own:?}");
            assert_eq!(taps.last(), Some(&vec![K::KEY_ENTER]), "{own:?}");
        }
        assert!(
            Action::Browser {
                browser: Browser::Firefox,
                what: BrowserDo::OpenUrl("https://example.com".into())
            }
            .moves_front()
        );
        assert!(Action::OpenVibeConsole.moves_front() && Action::WhatNeedsMe.moves_front());
        assert!(Action::System(System::LogOut).moves_front());
        assert!(!Action::System(System::DarkStyle(true)).moves_front());
        // Which terminal shows tmux isn't chosen: said, and the keys go on as before.
        crate::mappings::save_config(
            &crate::mappings::config_path().unwrap(),
            &crate::mappings::Config::default(),
        )
        .unwrap();
        let steps = vec![Step::Do(Action::TmuxJump("claude".into())), enter()];
        let (said, taps, _) = pressed(&root, &Action::Sequence(steps));
        let said = said.unwrap();
        assert!(said.ends_with(NO_TMUX_APP), "{said}");
        assert_eq!(taps, [vec![], vec![K::KEY_ENTER]]);
        // herdr opened a terminal of its own instead: that one is in front.
        let opened = format!("Opened api {}", crate::herdr::IN_A_TERMINAL);
        logged_extension(&root, "missing", "", "");
        let ids = ["dev.herdr.Herdr.desktop".to_owned()];
        let said = with_front(HERDR, &ids, &|| false, &|_| Ok(()), || Ok(opened.clone()));
        assert_eq!(said.unwrap(), opened);
        drop(stand_in);
        fs::remove_dir_all(root).unwrap();
    }

    /// v9 ticket 182: every app closed: its window opens once `gio launch` ran, if `opens`.
    fn closed_apps(root: &Path, id: &str, opens: bool) {
        let r = root.display();
        for gone in ["open", "restored"] {
            let _ = fs::remove_file(root.join(gone));
        }
        fs::write(
            root.join("bin/gdbus"),
            format!(
                "case \"$*\" in \
                 *State*) if [ -e '{r}/open' ]; then echo \"('background',)\"; else echo \"('none',)\"; fi;; \
                 *Apply*) touch '{r}/restored'; echo Windows.Apply >> '{r}/order.log'; echo '(uint32 1,)';; \
                 *Focused*) if [ -e '{r}/restored' ]; then echo \"('{id}',)\"; else echo \"('',)\"; fi;; esac"
            ),
        )
        .unwrap();
        let open = match opens {
            true => format!("touch '{r}/open'"),
            false => ":".into(),
        };
        fs::write(
            root.join("bin/gio"),
            format!(
                "case \"$1\" in mime) echo 'Default: chatgpt.desktop';; \
                 launch) echo \"gio launch ${{2##*/}}\" >> '{r}/order.log'; {open};; \
                 *) echo \"gio $1 ${{2%%:*}}\" >> '{r}/order.log';; esac"
            ),
        )
        .unwrap();
        stand_in_entry(root, "chatgpt.desktop");
        // Orca answers "not ready" once.
        fs::write(
            root.join("bin/orca"),
            format!(
                "echo \"orca $1 $2\" >> '{r}/order.log'; case \"$*\" in *list*) cat '{r}/orca.json';; \
                 status*) if [ -e '{r}/asked' ]; then state=ready; else state=starting; touch '{r}/asked'; fi; \
                 echo \"{{\\\"result\\\":{{\\\"runtime\\\":{{\\\"state\\\":\\\"$state\\\"}}}}}}\";; esac"
            ),
        )
        .unwrap();
        let _ = fs::remove_file(root.join("asked"));
    }

    /// v9 ticket 182: closed, each app is started once by its desktop entry, waited for until it
    /// is in front and answers, and only then asked; the notice says it was started.
    #[test]
    fn a_closed_app_is_started_once_and_waited_for_before_its_go_to() {
        let (root, stand_in) = stand_in_apps("start-app");
        for (action, id, runs) in go_tos(&root) {
            if matches!(action, Action::TmuxJump(_)) {
                continue; // a terminal: opened, not started
            }
            closed_apps(&root, id, true);
            let (said, taps, calls) = pressed(&root, &action);
            let said = said.unwrap_or_else(|e| panic!("{action:?}: {e}"));
            assert!(said.starts_with("Started "), "{action:?}: {said}");
            let mut order = vec![format!("gio launch {id}"), "Windows.Apply".into()];
            if matches!(action, Action::OrcaJump { .. }) {
                order.extend(["orca status --json", "orca status --json"].map(str::to_owned));
            }
            order.extend(runs.iter().map(|run| run.to_string()));
            assert_eq!(calls, order, "{action:?}");
            assert!(taps.iter().all(Vec::is_empty), "{action:?}: {taps:?}");
        }
        // Its thread can't be started without a prompt: T3 Code opens, and it says so.
        closed_apps(&root, "com.t3tools.T3Code.desktop", true);
        let (said, _, calls) = pressed(&root, &Action::T3Thread("none-yet".into()));
        let said = said.unwrap_err();
        assert!(
            said.starts_with("Started T3 Code; no T3 Code thread yet"),
            "{said}"
        );
        assert_eq!(calls.len(), 2, "{calls:?}");
        drop(stand_in);
        fs::remove_dir_all(root).unwrap();
    }

    /// v9 ticket 104: `orca` as recorded, each argument on its own; `b-working` is agent `bug`.
    fn stand_in_bot(name: &str) -> (PathBuf, crate::StandIn, serde_json::Value) {
        let (root, stand_in) = stand_in_apps(name);
        let r = root.display();
        fs::write(
            root.join("bin/orca"),
            format!(
                "for a in \"$@\"; do printf '<%s>' \"$a\" >> '{r}/order.log'; done; echo >> '{r}/order.log'; \
                 case \"$1 $2 $3\" in 'bot chats open') cat '{r}/open.json';; \
                 'bot list --json') cat '{r}/list.json';; 'worktree ps --json') cat '{r}/ps.json';; \
                 'bot chats '*) cat '{r}/chats.json';; 'agent send '*) cat '{r}/send.json';; esac; \
                 grep -q '\"ok\":false' '{r}/send.json' && [ \"$1\" = agent ] && exit 1; exit 0"
            ),
        )
        .unwrap();
        let path = crate::mappings::config_path().unwrap();
        let mut config = crate::mappings::read_config(&path).unwrap();
        let mut bug = crate::mappings::Agent::new("bug", "claude", "bug").unwrap();
        bug.host = crate::mappings::Host::OrcaBot;
        bug.session = Some("b-working".into());
        config.agents = vec![bug];
        crate::mappings::save_config(&path, &config).unwrap();
        let recorded =
            serde_json::from_str(include_str!("../../testdata/orca-bot-chat.json")).unwrap();
        (root, stand_in, recorded)
    }
    /// What Orca said of the message is what the notice says, no more, and it is sent once.
    #[test]
    fn a_prompt_to_a_bot_says_what_orca_said_and_goes_once() {
        let (root, stand_in, replies) = stand_in_bot("bot-send");
        let prompt = "--json $(touch /tmp/x)\n- it's `one` \"argument\"";
        fs::write(prompts_dir().unwrap().join("review"), prompt).unwrap();
        let send = |enter: bool| Action::Prompt {
            file: "review".into(),
            target: Target::Agent("bug".into()),
            enter,
        };
        let ask = "<bot><chats><--bot=b-working><--json>";
        let sent = format!("<agent><send><--id=orca_session_id:chat-1><--text={prompt}><--json>");
        let chats = replies["chats"].to_string();
        for (chats, reply, says, went) in [
            // Recorded from a paused bot: Orca takes it all the same.
            (
                &*chats,
                &replies["accepted"],
                Ok("Prompt review accepted by bug in Orca"),
                true,
            ),
            (
                &chats,
                &replies["queued"],
                Ok("Prompt review accepted by bug in Orca · waits behind its current turn"),
                true,
            ),
            (
                &chats,
                &replies["unknown_chat"],
                Err("nothing was sent"),
                true,
            ),
            (
                &chats,
                &serde_json::json!({"ok": false, "error": {"code": "runtime_error", "message": "lost"}}),
                Err("Orca: lost; look in its chat before you send it again"),
                true,
            ),
            (
                &chats,
                &serde_json::json!({"ok": true, "result": {}}),
                Err("Orca didn't say whether it took the prompt; look in its chat"),
                true,
            ),
            (
                &replies["gone_bot"].to_string(),
                &replies["accepted"],
                Err("is gone"),
                false,
            ),
            (
                r#"{"ok":true,"result":{"chats":[]}}"#,
                &replies["accepted"],
                Err("has no chat yet"),
                false,
            ),
            ("", &replies["accepted"], Err("is Orca running?"), false),
        ] {
            fs::write(root.join("chats.json"), chats).unwrap();
            fs::write(root.join("send.json"), reply.to_string()).unwrap();
            let _ = fs::remove_file(root.join("order.log"));
            let said = perform(&send(true), None, &|| false, &|_| Ok(()));
            match (said.map_err(|e| e.to_string()), says) {
                (Ok(said), Ok(says)) => assert_eq!(said, says),
                (Err(said), Err(says)) => {
                    assert!(said.contains(says) && said.contains("bug"), "{said}");
                    assert!(!said.contains("touch"), "{said}");
                }
                (said, says) => panic!("{said:?}, not {says:?}"),
            }
            let log = fs::read_to_string(root.join("order.log")).unwrap();
            let all = if went {
                format!("{ask}\n{sent}\n")
            } else {
                format!("{ask}\n")
            };
            assert_eq!(log, all);
        }
        // A chat has no input line to leave it in.
        let _ = fs::remove_file(root.join("order.log"));
        let said = perform(&send(false), None, &|| false, &|_| Ok(())).unwrap_err();
        assert!(said.to_string().contains("only whole messages"), "{said}");
        assert!(!root.join("order.log").exists());
        drop(stand_in);
        fs::remove_dir_all(root).unwrap();
    }
    /// Dictated words go like a prompt, unless the bot is asking: they could be taken for the
    /// answer. No failure repeats them, and each points at the chat.
    #[test]
    fn dictation_to_a_bot_waits_for_no_question_and_never_repeats_the_words() {
        let (root, stand_in, replies) = stand_in_bot("bot-dictate");
        let bots: serde_json::Value =
            serde_json::from_str(include_str!("../../testdata/orca-bots.json")).unwrap();
        fs::write(root.join("chats.json"), replies["chats"].to_string()).unwrap();
        fs::write(root.join("list.json"), bots["list"].to_string()).unwrap();
        // Another program of this name waits: that isn't the bot.
        crate::status::write("bug", crate::status::AgentState::NeedsInput).unwrap();
        let dictate = Action::DictatedPrompt {
            agent: "bug".into(),
            text: "secret words".into(),
        };
        let echo = serde_json::json!({"ok": false, "error": {"message": "bad: secret words"}});
        for (state, reply, says, went) in [
            (
                "done",
                &replies["accepted"],
                Ok("Dictation accepted by bug in Orca (12 characters)"),
                1,
            ),
            (
                "waiting",
                &replies["accepted"],
                Err("bug is asking you something; answer in its chat in Orca"),
                0,
            ),
            (
                "done",
                &echo,
                Err(
                    "send dictation: delivery to bug failed; look in its chat before you say it again",
                ),
                1,
            ),
        ] {
            let mut ps = bots["ps"].clone();
            ps["result"]["worktrees"][2]["agents"][0]["state"] = state.into();
            fs::write(root.join("ps.json"), ps.to_string()).unwrap();
            fs::write(root.join("send.json"), reply.to_string()).unwrap();
            let _ = fs::remove_file(root.join("order.log"));
            let said = perform(&dictate, None, &|| false, &|_| Ok(()));
            assert_eq!(
                said.map_err(|e| e.to_string()),
                says.map(str::to_owned).map_err(str::to_owned)
            );
            let log = fs::read_to_string(root.join("order.log")).unwrap();
            assert_eq!(log.matches("<--text=secret words>").count(), went, "{log}");
        }
        // Orca can't tell what it does, paused or not, or gives no answer: the words stay here.
        let unsaid =
            "dictation not sent to bug: Orca can't tell whether it is asking you something";
        let mut cut = bots["ps"].clone();
        cut["result"]["truncated"] = true.into();
        for (paused, ps) in [
            (false, cut.to_string()),
            (true, cut.to_string()),
            (false, "".into()),
        ] {
            let mut list = bots["list"].clone();
            list["result"]["bots"][1]["paused"] = paused.into();
            fs::write(root.join("list.json"), list.to_string()).unwrap();
            fs::write(root.join("ps.json"), ps).unwrap();
            let _ = fs::remove_file(root.join("order.log"));
            let said = perform(&dictate, None, &|| false, &|_| Ok(()));
            assert_eq!(said.unwrap_err().to_string(), unsaid);
            let log = fs::read_to_string(root.join("order.log")).unwrap();
            assert!(!log.contains("<send>"), "{log}");
        }
        drop(stand_in);
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn a_jump_to_a_bot_opens_its_chat_or_says_there_is_none() {
        let (root, stand_in, replies) = stand_in_bot("bot-jump");
        logged_extension(&root, "focused", "", "orca-ide.desktop");
        fs::write(root.join("send.json"), "").unwrap();
        let jump = Action::OrcaJump {
            agent: "@bug".into(),
            folder: "/".into(),
            pane: None,
        };
        let refused = r#"{"ok":false,"error":{"code":"runtime_error","message":"no window"}}"#;
        let opened = replies["opened"].to_string();
        for (chats, open, says) in [
            (
                replies["chats"].to_string(),
                &*opened,
                Ok("Orca: opened bug's chat"),
            ),
            (replies["chats"].to_string(), refused, Err("no window")),
            (
                r#"{"ok":true,"result":{"chats":[]}}"#.into(),
                &opened,
                Err("bug has no chat yet"),
            ),
            (replies["gone_bot"].to_string(), &opened, Err("bug is gone")),
        ] {
            fs::write(root.join("chats.json"), chats).unwrap();
            fs::write(root.join("open.json"), open).unwrap();
            let (said, _, calls) = pressed(&root, &jump);
            match (said, says) {
                (Ok(said), Ok(says)) => assert_eq!(said, says),
                (Err(said), Err(says)) => assert!(said.contains(says), "{said}"),
                (said, says) => panic!("{said:?}, not {says:?}"),
            }
            let opens = "<bot><chats><open><chat-1><--bot=b-working><--focus><--json>";
            let asked = calls.iter().filter(|c| *c == opens).count();
            assert_eq!(
                asked,
                usize::from(says == Ok("Orca: opened bug's chat") || says == Err("no window")),
                "{calls:?}"
            );
            assert!(
                !calls
                    .iter()
                    .any(|c| c.contains("<send>") || c.contains("<launch>"))
            );
        }
        drop(stand_in);
        fs::remove_dir_all(root).unwrap();
    }

    /// v9 ticket 182: next, previous, new and sidebar only open an app that was closed; a
    /// sequence stops there, so its keys go nowhere.
    #[test]
    fn an_app_just_started_gets_no_command() {
        let (root, stand_in) = stand_in_apps("start-no-command");
        fs::write(
            t3_key_file().unwrap(),
            r#"[{"key":"mod+n","command":"chat.new"}]"#,
        )
        .unwrap();
        let keys = Step::Keys(vec!["Ctrl".into(), "J".into()]);
        for (action, app, id) in [
            (
                Action::T3("chat.new".into()),
                "T3 Code",
                "com.t3tools.T3Code.desktop",
            ),
            (
                Action::OrcaKeys(vec![keys.clone()]),
                "Orca",
                "orca-ide.desktop",
            ),
            (
                Action::HerdrWindow("agent.next".into()),
                "herdr",
                "dev.herdr.Herdr.desktop",
            ),
            (
                Action::HerdrWindow("sidebar".into()),
                "herdr",
                "dev.herdr.Herdr.desktop",
            ),
        ] {
            let says = format!("Started {app}, it wasn't running; press again for its command");
            closed_apps(&root, id, true);
            let (said, taps, calls) = pressed(&root, &action);
            assert_eq!(said.unwrap(), says);
            assert_eq!(calls, [format!("gio launch {id}"), "Windows.Apply".into()]);
            assert!(taps.iter().all(Vec::is_empty), "{action:?}: {taps:?}");
            closed_apps(&root, id, true);
            let steps = vec![Step::Do(action.clone()), keys.clone()];
            let (said, taps, _) = pressed(&root, &Action::Sequence(steps));
            let said = said.unwrap_err();
            assert!(
                said.starts_with("step 1 (") && said.ends_with(&says),
                "{said}"
            );
            assert!(taps.iter().all(Vec::is_empty), "{action:?}: {taps:?}");
        }
        drop(stand_in);
        fs::remove_dir_all(root).unwrap();
    }

    /// v9 ticket 182: an app that never opens or never answers, that isn't installed, that
    /// refuses to start, or a press that is cancelled: nothing is sent and the stage is named.
    #[test]
    fn an_app_that_doesnt_start_is_sent_nothing_and_named() {
        let (root, stand_in) = stand_in_apps("start-fails");
        let orca = "orca-ide.desktop";
        let jump = go_tos(&root)[0].0.clone();
        closed_apps(&root, orca, false);
        let (said, _, calls) = pressed(&root, &jump);
        let said = said.unwrap_err();
        assert!(
            said.starts_with("start Orca: its window didn't open within")
                && said.ends_with("nothing sent"),
            "{said}"
        );
        assert_eq!(calls, ["gio launch orca-ide.desktop"]);

        // It opens, but its command line never answers.
        LAUNCHED.take();
        closed_apps(&root, orca, true);
        let script = fs::read_to_string(root.join("bin/orca")).unwrap();
        fs::write(
            root.join("bin/orca"),
            script.replace("state=ready", "state=starting"),
        )
        .unwrap();
        let (said, _, calls) = pressed(&root, &jump);
        let said = said.unwrap_err();
        assert!(
            said.starts_with("start Orca: it opened, but didn't answer"),
            "{said}"
        );
        assert!(!calls.iter().any(|c| c.contains("terminal")), "{calls:?}");

        // Cancelled once it was launched: nothing more, and the next press waits for that copy.
        closed_apps(&root, orca, false);
        let log = root.join("order.log");
        let _ = fs::remove_file(&log);
        let launched = || fs::read_to_string(&log).is_ok_and(|log| log.contains("launch"));
        let said = perform(&jump, None, &launched, &|_| Ok(())).unwrap_err();
        assert!(said.to_string().starts_with("start Orca: "), "{said}");
        assert!(said.to_string().ends_with("nothing sent"), "{said}");
        let (_, _, calls) = pressed(&root, &jump);
        assert!(calls.is_empty(), "a second copy: {calls:?}");
        // Its window was seen since: closed again, it is started again.
        fs::write(root.join("open"), "").unwrap();
        let _ = pressed(&root, &jump);
        assert!(LAUNCHED.with_borrow(|at| at.is_empty()));
        // Another button launched it a moment ago: no second copy.
        closed_apps(&root, orca, false);
        let entry = root.join("applications").join(orca);
        let app = Action::Application(entry.to_str().unwrap().into());
        assert!(pressed(&root, &app).0.is_ok());
        let (_, _, calls) = pressed(&root, &jump);
        assert!(calls.is_empty(), "a second copy: {calls:?}");
        LAUNCHED.take();

        // It opens with two windows: the go to still runs, and says so.
        closed_apps(&root, orca, true);
        let gdbus = fs::read_to_string(root.join("bin/gdbus")).unwrap();
        fs::write(
            root.join("bin/gdbus"),
            gdbus.replace("uint32 1", "uint32 2"),
        )
        .unwrap();
        let (said, _, calls) = pressed(&root, &jump);
        let said = said.unwrap();
        assert!(
            said.starts_with("Started Orca; Orca: switched") && said.contains("2 windows"),
            "{said}"
        );
        assert_eq!(calls.last().unwrap(), "orca terminal switch");

        // gio refuses: said at once.
        closed_apps(&root, orca, true);
        fs::write(root.join("bin/gio"), "exit 2").unwrap();
        let (said, _, calls) = pressed(&root, &jump);
        let said = said.unwrap_err();
        assert!(
            said.starts_with("start Orca: launcher failed to start"),
            "{said}"
        );
        assert!(calls.is_empty(), "{calls:?}");

        // Not installed.
        fs::remove_dir_all(root.join("applications")).unwrap();
        closed_apps(&root, orca, true);
        let keys = Action::OrcaKeys(vec![Step::Keys(vec!["Ctrl".into(), "J".into()])]);
        let (said, taps, calls) = pressed(&root, &keys);
        assert_eq!(
            said.unwrap(),
            "Orca wasn't brought to the front (no desktop entry for Orca was found); nothing sent"
        );
        assert!(
            calls.is_empty() && taps.iter().all(Vec::is_empty),
            "{calls:?}"
        );
        drop(stand_in);
        fs::remove_dir_all(root).unwrap();
    }

    /// v9 ticket 182: three quick presses, as pads queue them, start one app and one only; a
    /// press after it is open runs.
    #[test]
    fn quick_presses_while_an_app_starts_open_one_copy() {
        let (root, stand_in) = stand_in_apps("start-once");
        let id = "com.t3tools.T3Code.desktop";
        fs::write(
            t3_key_file().unwrap(),
            r#"[{"key":"mod+n","command":"chat.new"}]"#,
        )
        .unwrap();
        closed_apps(&root, id, true);
        let there = root.clone();
        let taps = Arc::new(std::sync::Mutex::new(0));
        let tapped = taps.clone();
        let dispatcher = Dispatcher::with(move |action, _, cancelled| {
            let _there = crate::StandIn::set(&there);
            perform(action, None, cancelled, &|keys| {
                *tapped.lock().unwrap() += usize::from(!keys.is_empty());
                Ok(())
            })
        });
        let next = Action::T3("chat.new".into());
        let notice = || {
            let until = Instant::now() + Duration::from_secs(10);
            loop {
                if let Some((_, _, said, _)) = dispatcher.notice() {
                    return said;
                }
                assert!(Instant::now() < until, "no notice");
                thread::sleep(Duration::from_millis(5));
            }
        };
        for _ in 0..3 {
            dispatcher.submit(next.clone(), None).unwrap();
        }
        // Others for T3 Code: not sent, and said so.
        let steps = vec![Step::Do(next.clone()), Step::Keys(vec!["Enter".into()])];
        dispatcher.submit(Action::Sequence(steps), None).unwrap();
        dispatcher
            .submit(Action::T3Thread("api".into()), None)
            .unwrap();
        assert!(notice().starts_with("Started T3 Code"));
        for _ in 0..2 {
            assert!(notice().contains("not sent: pressed while"));
        }
        assert_eq!(*taps.lock().unwrap(), 0);
        dispatcher.submit(next, None).unwrap();
        assert_eq!(notice(), "T3 Code: chat.new (Ctrl+N)");
        assert_eq!(*taps.lock().unwrap(), 1);
        let calls = fs::read_to_string(root.join("order.log")).unwrap();
        assert_eq!(calls.matches("gio launch").count(), 1, "{calls}");
        drop(dispatcher);
        drop(stand_in);
        fs::remove_dir_all(root).unwrap();
    }

    /// v9 ticket 182: what was pressed while an app came to the front: what acts on the window
    /// there is dropped and says so; a prompt to an agent still goes out.
    #[test]
    fn a_prompt_pressed_while_an_app_comes_forward_still_goes_out() {
        let (go, gate) = mpsc::channel::<()>();
        let gate = std::sync::Mutex::new(gate);
        let dispatcher = Dispatcher::with(move |action, _, _| {
            if matches!(action, Action::T3(_)) {
                gate.lock().unwrap().recv().unwrap();
            }
            Ok("done".into())
        });
        let prompt = Action::Prompt {
            file: "hello".into(),
            target: Target::Agent("api".into()),
            enter: true,
        };
        for action in [
            Action::T3("chat.new".into()),
            prompt.clone(),
            Action::OutputMute,
        ] {
            dispatcher.submit(action, None).unwrap();
        }
        while !dispatcher.busy() {
            thread::sleep(Duration::from_millis(1));
        }
        dispatcher.drop_queued_here();
        go.send(()).unwrap();
        let mut said = Vec::new();
        let until = Instant::now() + Duration::from_secs(5);
        while said.len() < 3 && Instant::now() < until {
            said.extend(dispatcher.notice().map(|(action, ok, ..)| (action, ok)));
            thread::sleep(Duration::from_millis(1));
        }
        assert!(said.contains(&(prompt, true)), "{said:?}");
        assert!(said.contains(&(Action::OutputMute, false)), "{said:?}");
    }

    /// v9 ticket 182: a jump to a stopped agent starts it once, as a prompt to it would, and
    /// then shows it; one that runs is only shown.
    #[test]
    fn a_jump_starts_a_stopped_agent_once_and_then_shows_it() {
        // Orca: no terminal of its kind in the folder until `agent launch`.
        let (root, stand_in) = stand_in_apps("start-agent");
        let r = root.display();
        logged_extension(&root, "focused", "", "orca-ide.desktop");
        fs::write(
            root.join("bin/orca"),
            format!(
                "echo \"orca $1 $2\" >> '{r}/order.log'; case \"$*\" in \
                 *'agent launch'*) touch '{r}/runs';; \
                 *list*) if [ -e '{r}/runs' ]; then cat '{r}/orca.json'; else \
                 echo '{{\"ok\":true,\"result\":{{\"terminals\":[]}}}}'; fi;; \
                 *'worktree ps'*) cat '{r}/ps.json';; esac"
            ),
        )
        .unwrap();
        let ps = |workspaces: &[&str]| {
            let trees = workspaces.iter().map(|at| {
                serde_json::json!({"hostId": "local", "path": at, "repo": "app", "agents": [
                    {"agentType": "claude", "paneKey": "tab:leaf", "state": "idle", "hasLivePty": true}]})
            });
            let ps = serde_json::json!({"ok": true, "result": {"hostScope": {"hostIds": ["local"]},
                "worktrees": trees.collect::<Vec<_>>()}});
            fs::write(root.join("ps.json"), ps.to_string()).unwrap();
        };
        let jump = go_tos(&root)[0].0.clone();
        // Running in folders inside its own: never a second one.
        ps(&["/work/app/one", "/work/app/two"]);
        let (said, _, calls) = pressed(&root, &jump);
        assert!(said.unwrap_err().contains("more than one claude session"));
        assert!(!calls.iter().any(|c| c.contains("launch")), "{calls:?}");
        // Named, without a folder: refused as a prompt to it is.
        ps(&[]);
        let path = crate::mappings::config_path().unwrap();
        let mut config = crate::mappings::read_config(&path).unwrap();
        let mut lost = crate::mappings::Agent::new("lost", "claude", "lost").unwrap();
        lost.host = crate::mappings::Host::Orca;
        config.agents = vec![lost];
        crate::mappings::save_config(&path, &config).unwrap();
        let (said, _, calls) = pressed(
            &root,
            &Action::OrcaJump {
                agent: "@lost".into(),
                folder: "/".into(),
                pane: None,
            },
        );
        assert!(said.unwrap_err().contains("needs a folder"));
        assert!(!calls.iter().any(|c| c.contains("launch")), "{calls:?}");
        // Another one in another folder isn't it.
        ps(&["/elsewhere"]);
        let launches =
            |calls: &[String]| calls.iter().filter(|c| *c == "orca agent launch").count();
        let (said, _, calls) = pressed(&root, &jump);
        assert_eq!(said.unwrap(), "Orca: started claude in /work/app");
        assert_eq!(launches(&calls), 1, "{calls:?}");
        assert_eq!(calls.last().unwrap(), "orca terminal switch");
        let (said, _, calls) = pressed(&root, &jump);
        assert_eq!(said.unwrap(), "Orca: switched to claude in /work/app");
        assert_eq!(launches(&calls), 0, "{calls:?}");

        // tmux: no window of its name until it is started.
        fs::write(
            root.join("bin/tmux"),
            format!(
                "echo \"tmux $1\" >> '{r}/order.log'; case \"$1\" in \
                 has-session) [ -e '{r}/window' ];; \
                 new-session) touch '{r}/window'; echo @7;; \
                 list-windows) [ -e '{r}/window' ] && printf '@7\\tclaude\\n';; \
                 list-clients) echo /dev/pts/3;; esac"
            ),
        )
        .unwrap();
        config.agents = vec![crate::mappings::Agent::new("cl", "claude", "claude").unwrap()];
        crate::mappings::save_config(&path, &config).unwrap();
        logged_extension(&root, "focused", "", "org.gnome.Ptyxis.desktop");
        let jump = Action::TmuxJump("claude".into());
        // Only to be shown while it waits for an answer: ended since, it isn't started.
        SHOWS_ONLY.set(true);
        let (said, _, calls) = pressed(&root, &jump);
        assert_eq!(said.unwrap_err(), "tmux: agent claude isn't running");
        assert!(!calls.iter().any(|c| c.contains("new-")), "{calls:?}");
        SHOWS_ONLY.set(false);
        let (said, _, calls) = pressed(&root, &jump);
        assert_eq!(said.unwrap(), "tmux: started claude");
        assert_eq!(calls.iter().filter(|c| *c == "tmux new-session").count(), 1);
        assert_eq!(calls.last().unwrap(), "tmux select-window");
        let (said, _, calls) = pressed(&root, &jump);
        assert_eq!(said.unwrap(), "tmux: went to claude");
        assert!(!calls.iter().any(|c| c.contains("new-")), "{calls:?}");
        let (said, _, _) = pressed(&root, &Action::TmuxJump("other".into()));
        assert_eq!(said.unwrap_err(), "tmux: agent other isn't running");

        // Rex and herdr-core: go to, their one start, go to again.
        for stopped in [crate::rex::NOT_RUNNING, crate::herdr::NOT_RUNNING] {
            let went = std::cell::Cell::new(0);
            let jump = Action::RexAttach("cl".into());
            let _ = fs::remove_file(root.join("window"));
            let said = go_or_start(&jump, stopped, |a| a.name == "cl", &|| false, &|| {
                went.set(went.get() + 1);
                match root.join("window").exists() {
                    true => Ok("Opened cl".into()),
                    false => Err(format!("cl: {stopped}").into()),
                }
            });
            assert_eq!(said.unwrap(), "Started cl; Opened cl");
            assert_eq!(went.get(), 2);
            // Not one of 3 Agents, or another refusal: nothing is started.
            for (named, why) in [(false, stopped), (true, "it can't be read")] {
                let said = go_or_start(&jump, stopped, |_| named, &|| false, &|| Err(why.into()));
                assert_eq!(said.unwrap_err().to_string(), why);
            }
        }
        drop(stand_in);
        fs::remove_dir_all(root).unwrap();
    }

    /// v9 ticket 181: a prompt sent to an agent works in the background: no window is asked
    /// about or moved, and held keys stay held.
    #[test]
    fn a_prompt_to_an_agent_brings_no_window_forward() {
        let (root, stand_in) = stand_in_apps("prompt-stays-behind");
        let mut config =
            crate::mappings::read_config(&crate::mappings::config_path().unwrap()).unwrap();
        let mut agent = crate::mappings::Agent::new("claude", "claude", "claude").unwrap();
        agent.host = crate::mappings::Host::Tmux;
        config.agents = vec![agent];
        crate::mappings::save_config(&crate::mappings::config_path().unwrap(), &config).unwrap();
        logged_extension(&root, "minimized", "", "");
        let prompt = Action::Prompt {
            file: "review".into(),
            target: Target::Agent("claude".into()),
            enter: true,
        };
        for action in [prompt.clone(), Action::Sequence(vec![Step::Do(prompt)])] {
            let (said, taps, calls) = pressed(&root, &action);
            assert!(said.is_ok(), "{said:?}");
            assert_eq!(taps, Vec::<Vec<crate::key::Key>>::new());
            assert!(calls.iter().any(|c| c == "tmux paste-buffer"), "{calls:?}");
            assert!(!calls.iter().any(|c| c.contains("Windows")), "{calls:?}");
        }
        assert!(!root.join("restored").exists());
        drop(stand_in);
        fs::remove_dir_all(root).unwrap();
    }

    /// v7 ticket 15: "jump to agent" finds the handle at press time from Orca's list (only
    /// agent, folder and handle are read) and switches with plain arguments.
    #[test]
    fn orca_jump_resolves_the_handle_at_press_time_and_reports_no_match() {
        let list = r#"{"ok":true,"result":{"terminals":[
            {"handle":"term_1","worktreePath":"/work/app","agentIdentity":"codex","preview":"secret"},
            {"handle":"term_2","worktreePath":"/work/app","agentIdentity":"claude","title":"x"}]}}"#;
        let mut calls = Vec::new();
        let result = orca_jump("claude", "/work/app", None, |args| {
            calls.push(args.to_vec());
            Ok(if args[1] == "list" {
                list.into()
            } else {
                String::new()
            })
        })
        .unwrap();
        assert_eq!(result, "Orca: switched to claude in /work/app");
        assert_eq!(calls[1], ["terminal", "switch", "--terminal", "term_2"]);
        let missing = orca_jump("claude", "/other", None, |_| Ok(list.into())).unwrap_err();
        assert_eq!(missing.to_string(), "Orca: no claude terminal in /other");
        let slash = orca_jump("claude", "/work/app/", None, |_| Ok(list.into()));
        assert!(slash.is_ok(), "{slash:?}");
        let jump = Action::OrcaJump {
            agent: "claude".into(),
            folder: "/work/app".into(),
            pane: None,
        };
        assert_eq!(Action::parse(&jump.encode()).unwrap(), jump);
        assert!(Action::parse("orca-jump:../x:/work").is_err());
        assert!(Action::parse("orca-jump:claude:relative").is_err());
    }

    #[test]
    fn orca_live_jump_uses_the_selected_local_pane() {
        let list = r#"{"result":{"terminals":[
            {"handle":"remote","worktreePath":"/work/app","agentIdentity":"omp","tabId":"tab","leafId":"leaf","executionHostId":"remote"},
            {"handle":"other","worktreePath":"/work/app","agentIdentity":"omp","tabId":"tab","leafId":"other","executionHostId":"local"},
            {"handle":"selected","worktreePath":"/work/app","agentIdentity":"omp","tabId":"tab","leafId":"leaf","executionHostId":"local"}
        ]}}"#;
        let mut calls = Vec::new();
        orca_jump("omp", "/work/app", Some("tab:leaf"), |args| {
            calls.push(args.to_vec());
            Ok(if args[1] == "list" {
                list.into()
            } else {
                String::new()
            })
        })
        .unwrap();
        assert_eq!(calls[1], ["terminal", "switch", "--terminal", "selected"]);
        assert!(orca_jump("omp", "/work/app", Some("tab:gone"), |_| Ok(list.into())).is_err());
    }

    /// v9 ticket 102: with two sessions of one kind in a folder, the chosen one's own terminal is
    /// found; one that ended is refused, and neither another session nor a new one stands in.
    #[test]
    fn a_chosen_orca_session_is_reached_or_said_to_have_ended() {
        let ps = |second: &str| {
            format!(
                r#"{{"ok":true,"result":{{"hostScope":{{"hostIds":["local"]}},"worktrees":[
                {{"hostId":"local","path":"/work/app","repo":"app","agents":[
                {{"agentType":"claude","orcaSessionId":"id-1","paneKey":"tab1:leaf","state":"idle","hasLivePty":true}},
                {{"agentType":"claude","orcaSessionId":"id-2","paneKey":"tab2:leaf","state":"idle","hasLivePty":{second}}}]}}]}}}}"#
            )
        };
        let list = r#"{"ok":true,"result":{"terminals":[
            {"handle":"term_1","worktreePath":"/work/app","agentIdentity":"claude","tabId":"tab1","leafId":"leaf","executionHostId":"local"},
            {"handle":"term_2","worktreePath":"/work/app","agentIdentity":"claude","tabId":"tab2","leafId":"leaf","executionHostId":"local"}]}}"#;
        let mut calls = Vec::new();
        let mut reach = |ps: String| {
            calls.clear();
            let handle = orca_chosen("claude", "id-2", |args| {
                calls.push(args.join(" "));
                Ok(if args[0] == "worktree" {
                    ps.clone()
                } else {
                    list.into()
                })
            });
            (handle.map_err(|e| e.to_string()), calls.clone())
        };
        let (handle, _) = reach(ps("true"));
        assert_eq!(handle.unwrap(), "term_2");
        let (ended, calls) = reach(ps("false"));
        assert_eq!(
            ended.unwrap_err(),
            "Orca: the chosen claude session has ended; choose another in 3 Agents"
        );
        assert_eq!(calls, ["worktree ps --json"], "nothing is started or sent");
        let (unknown, _) = reach("{}".into());
        assert!(
            !unknown.unwrap_err().contains("ended"),
            "not known, so not said"
        );
        // A live session without an ID may be the chosen one.
        let (unknown, _) = reach(ps("true").replace(r#""orcaSessionId":"id-2","#, ""));
        assert_eq!(
            unknown.unwrap_err(),
            "Orca: which claude session is the chosen one can't be told (a live one has no ID)"
        );
    }

    /// v9 ticket 102: a saved jump names an agent (`@name`) or a kind. A name goes to that
    /// agent's session and folder as they are now, so two agents in one folder have a pad each;
    /// a kind follows a choice only while one agent of that kind is there, and never means an
    /// agent that happens to be called that.
    #[test]
    fn a_saved_jump_follows_the_session_its_agent_names() {
        let agent = |name: &str, session: Option<&str>| {
            let mut agent = crate::mappings::Agent::new(name, "claude", name).unwrap();
            agent.host = crate::mappings::Host::Orca;
            agent.project = Some("app".into());
            agent.session = session.map(Into::into);
            agent
        };
        let to = |agents: &[crate::mappings::Agent], jump: &str, folder: &str| {
            let config = crate::mappings::Config {
                agents: agents.to_vec(),
                projects: vec![crate::projects::Project::new("app", "/work/app")],
                ..Default::default()
            };
            jump_target(&config, jump, folder).map_err(|e| e.to_string())
        };
        let is = |kind: &str, folder: &str, id: Option<&str>| {
            Ok((kind.to_owned(), folder.to_owned(), id.map(str::to_owned)))
        };
        let two = [agent("one", Some("id-1")), agent("two", Some("id-2"))];
        let app = "/work/app";
        assert_eq!(to(&two, "@one", app), is("claude", app, Some("id-1")));
        assert_eq!(to(&two, "@two", app), is("claude", app, Some("id-2")));
        assert_eq!(to(&two, "claude", app), is("claude", app, None));
        assert_eq!(
            to(&two[..1], "claude", app),
            is("claude", app, Some("id-1"))
        );
        assert_eq!(
            to(&two[..1], "claude", "/work/app/"),
            is("claude", "/work/app/", Some("id-1"))
        );
        assert_eq!(
            to(&two[..1], "claude", "/other"),
            is("claude", "/other", None)
        );
        // One without a folder may have chosen a session anywhere: not this folder's kind.
        let mut anywhere = agent("one", Some("id-1"));
        anywhere.project = None;
        let config = crate::mappings::Config {
            agents: vec![anywhere],
            agent_dir: Some(app.into()),
            ..Default::default()
        };
        assert_eq!(jump_target(&config, "claude", app).unwrap().2, None);
        // Its folder changed after the pad was saved.
        assert_eq!(to(&two, "@one", "/old"), is("claude", app, Some("id-1")));
        // An agent called codex that runs claude isn't the kind codex.
        let codex = [agent("codex", Some("id-1"))];
        assert_eq!(to(&codex, "codex", app), is("codex", app, None));
        assert_eq!(
            to(&two, "@gone", app).unwrap_err(),
            "Orca agent gone was renamed or removed; edit this mapping"
        );
        let jump = Action::parse("orca-jump:@one:/work/app").unwrap();
        assert_eq!(jump.encode(), "orca-jump:@one:/work/app");
        assert_eq!(jump.description(), "Orca: jump to one");
        assert!(Action::parse("orca-jump:@../x:/work").is_err());
    }

    /// v7 ticket 49: a prompt reaches an Orca-hosted agent through Orca's CLI, every value
    /// one argument: found by kind and folder, started with `orca agent launch` when missing
    /// (then found again), and sent with `orca terminal send`. Orca's own refusals surface.
    #[test]
    fn orca_hosted_agents_are_found_started_and_sent_prompts() {
        let none = r#"{"ok":true,"result":{"terminals":[]}}"#;
        let one = r#"{"ok":true,"result":{"terminals":[
            {"handle":"term_9","worktreePath":"/work/app","agentIdentity":"claude","preview":"secret"}]}}"#;
        let mut calls: Vec<Vec<String>> = Vec::new();
        let mut settled = 0;
        let handle = orca_reach(
            "claude",
            "/work/app",
            |args| {
                calls.push(args.to_vec());
                Ok(match args[1].as_str() {
                    "list" if calls.len() == 1 => none.into(),
                    "list" => one.into(),
                    _ => r#"{"ok":true,"result":{}}"#.into(),
                })
            },
            || {
                settled += 1;
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(handle, "term_9");
        assert_eq!(settled, 1);
        assert_eq!(
            calls[1],
            [
                "agent",
                "launch",
                "--agent",
                "claude",
                "--worktree",
                "path:/work/app",
                "--surface",
                "terminal",
                "--json"
            ]
        );
        // Running already: no launch.
        let mut launched = false;
        orca_reach(
            "claude",
            "/work/app",
            |args| {
                launched |= args[0] == "agent";
                Ok(one.into())
            },
            || Ok(()),
        )
        .unwrap();
        assert!(!launched);
        // A project folder saved with a "/" at its end is the same folder: found, else started
        // by the name Orca has for it.
        let mut asked = Vec::new();
        let mut slash = |list: &str| {
            orca_reach(
                "claude",
                "/work/app/",
                |args| {
                    asked.push(args.join(" "));
                    Ok(list.into())
                },
                || Ok(()),
            )
        };
        assert_eq!(slash(one).unwrap(), "term_9");
        assert!(slash(none).is_err());
        let started = asked
            .iter()
            .filter(|a| a.starts_with("agent"))
            .collect::<Vec<_>>();
        assert_eq!(started.len(), 1, "{asked:?}");
        assert!(
            started[0].contains("path:/work/app --surface"),
            "{started:?}"
        );
        // Started but not listed yet: say so, never guess a terminal.
        let late = orca_reach("claude", "/work/app", |_| Ok(none.into()), || Ok(())).unwrap_err();
        assert!(late.to_string().contains("press again"), "{late}");
        // v7.9 ticket 124: Orca writes this refusal to stdout and exits 1 with empty stderr.
        // The launch stage names the folder, with no wait, second lookup or send.
        let not_found =
            r#"{"ok":false,"error":{"code":"selector_not_found","message":"selector_not_found"}}"#;
        let mut calls: Vec<Vec<String>> = Vec::new();
        let mut settled = 0;
        let error = orca_reach(
            "claude",
            "/home/u/Documents",
            |args| {
                calls.push(args.to_vec());
                if args[0] == "agent" {
                    let mut stub = Command::new("sh");
                    stub.args([
                        "-c",
                        "printf '%s\\n' \"$1\"; exit 1",
                        "orca-stub",
                        not_found,
                    ]);
                    dispatch(stub, &[], &|| false)
                } else {
                    Ok(none.into())
                }
            },
            || {
                settled += 1;
                Ok(())
            },
        )
        .unwrap_err()
        .to_string();
        assert_eq!(
            error,
            "Orca agent launch: /home/u/Documents isn't an Orca workspace; give this agent a project folder Orca has open (3 Agents › the agent's folder)"
        );
        assert_eq!((calls.len(), settled), (2, 0), "{calls:?}");
        // Orca not answering: the list stage, and nothing after it.
        let mut calls = 0;
        let error = orca_reach(
            "claude",
            "/work/app",
            |_| {
                calls += 1;
                Err("Orca CLI exited: connect ECONNREFUSED".into())
            },
            || Ok(()),
        )
        .unwrap_err()
        .to_string();
        assert_eq!(
            error,
            "Orca terminal list (is Orca running?): Orca CLI exited: connect ECONNREFUSED"
        );
        assert_eq!(calls, 1);
        // Another refusal keeps Orca's words, under its stage.
        let other = r#"{"ok":false,"error":{"message":"agent claude is not installed"}}"#;
        let error = orca_reach(
            "claude",
            "/work/app",
            |a| Ok(if a[0] == "agent" { other } else { none }.into()),
            || Ok(()),
        )
        .unwrap_err()
        .to_string();
        assert_eq!(
            error,
            "Orca agent launch: Orca: agent claude is not installed"
        );
        // The whole send, as `send_prompt_at` runs it: look, start, look again, paste.
        let mut verbs = Vec::new();
        let mut log = |args: &[String]| -> Result<String> {
            verbs.push(format!("{} {}", args[0], args[1]));
            Ok(match (args[0].as_str(), verbs.len()) {
                ("terminal", 1) => none.into(),
                ("terminal", _) => one.into(),
                _ => r#"{"ok":true,"result":{}}"#.into(),
            })
        };
        let handle = orca_reach("claude", "/work/app", &mut log, || Ok(())).unwrap();
        orca_send(&handle, "Review this", true, &mut log).unwrap();
        assert_eq!(
            verbs,
            [
                "terminal list",
                "agent launch",
                "terminal list",
                "terminal send"
            ]
        );
        // A refused paste names its stage.
        let refused = orca_send("term_9", "x", true, |_| {
            Ok(r#"{"ok":false,"error":{"message":"terminal_not_found"}}"#.into())
        })
        .unwrap_err()
        .to_string();
        assert_eq!(
            refused,
            "Orca terminal send (paste): Orca: terminal_not_found"
        );

        let mut sent = Vec::new();
        orca_send("term_9", "Review this; rm -rf /", true, |args| {
            sent.push(args.to_vec());
            Ok(r#"{"ok":true}"#.into())
        })
        .unwrap();
        assert_eq!(
            sent[0],
            [
                "terminal",
                "send",
                "--terminal",
                "term_9",
                "--text",
                "Review this; rm -rf /",
                "--enter",
                "--wait-submit",
                "2",
                "--json"
            ]
        );
        let refused = orca_send("term_9", "x", false, |_| {
            Ok(r#"{"ok":false,"error":{"code":"runtime_unavailable","message":"Start the Orca app first."}}"#.into())
        })
        .unwrap_err();
        assert_eq!(
            refused.to_string(),
            "Orca terminal send (paste): Orca: Start the Orca app first."
        );
    }

    /// v9 ticket 13: a send says no more than Orca's receipt does, and is typed again only
    /// when Orca says it typed nothing.
    #[test]
    fn a_send_notice_claims_only_what_orca_reported() {
        let sent = |enter: bool, reply: &str| {
            orca_send("term_9", "x", enter, |_| Ok(reply.into())).map_err(|e| e.to_string())
        };
        let receipt = |stages: &str, observation: &str, more: &str| {
            format!(
                r#"{{"ok":true,"result":{{"send":{{"handle":"term_9","accepted":true,"prompt":{{"requestId":"r","provider":"claude","stages":[{stages}],"observation":"{observation}"{more}}}}}}}}}"#
            )
        };
        let unconfirmed = "sent to {} in Orca · turn start not confirmed";
        for (reply, says) in [
            (
                receipt(r#""input_accepted","turn_started""#, "supported", ""),
                "sent to {} in Orca · turn started",
            ),
            (receipt(r#""input_accepted""#, "supported", ""), unconfirmed),
            (
                receipt(r#""input_accepted""#, "unsupported", ""),
                unconfirmed,
            ),
            (r#"{"ok":true,"result":{}}"#.into(), unconfirmed),
            ("not JSON".into(), unconfirmed),
            (
                receipt(r#""input_accepted""#, "permission", ""),
                "sent to {} in Orca · turn not started: it is waiting for your permission",
            ),
            (
                receipt(r#""input_accepted""#, "incarnation_replaced", ""),
                "sent to {} in Orca · turn start not confirmed: its terminal restarted",
            ),
        ] {
            assert_eq!(sent(true, &reply).as_deref(), Ok(says), "{reply}");
        }
        // Without Enter nothing is submitted, whatever the reply.
        assert_eq!(
            sent(false, r#"{"ok":true}"#).as_deref(),
            Ok("typed into {} in Orca · not submitted")
        );
        let held = receipt(
            r#""input_accepted""#,
            "supported",
            r#","submit":{"withheldFor":"terminal-input"}"#,
        );
        assert_eq!(
            sent(true, &held).unwrap_err(),
            "Orca terminal send (Enter): typed, not submitted: Orca held Enter back; press Enter in its terminal"
        );
        let refused = r#"{"ok":true,"result":{"send":{"accepted":false,"refusedReason":"busy"}}}"#;
        assert_eq!(
            sent(true, refused).unwrap_err(),
            "Orca terminal send (paste): Orca refused the input: busy"
        );

        // An old host refuses the wait before typing: sent once more, without it.
        let tries = |message: &str| {
            let mut calls = Vec::new();
            let result = orca_send("term_9", "x", true, |args| {
                calls.push(args.contains(&"--wait-submit".to_owned()));
                Ok(match calls.len() {
                    1 => format!(
                        r#"{{"ok":false,"error":{{"code":"incompatible_runtime","message":"{message}"}}}}"#
                    ),
                    _ => r#"{"ok":true}"#.into(),
                })
            });
            (calls, result.is_ok())
        };
        assert_eq!(
            tries("This Orca host does not support --wait-submit. No input was sent; update"),
            (vec![true, false], true)
        );
        // The same code after the input was accepted: never typed twice.
        assert_eq!(
            tries("The Orca host changed and accepted input without a receipt."),
            (vec![true], false)
        );
    }

    /// v7 ticket 49: what a hosted agent is sent. Orca types text without Enter verbatim, so a
    /// multi-line prompt without Enter and control characters are refused, not guessed.
    #[test]
    fn hosted_prompt_text_is_one_safe_argument() {
        assert_eq!(hosted_text("Review.\n", false).unwrap(), "Review.");
        assert_eq!(hosted_text("a\nb\n", true).unwrap(), "a\nb");
        assert!(hosted_text("a\nb\n", false).is_err());
        assert!(hosted_text("a\tb", false).is_err());
        assert_eq!(hosted_text("a\tb", true).unwrap(), "a\tb");
        assert!(hosted_text("a\x1b[2Jb", true).is_err());
        assert!(hosted_text(&"x".repeat(100_001), true).is_err());
    }

    /// v9 ticket 26: an agent command saved as a prompt is sent as typed: tmux pastes the
    /// saved file itself, and a hosted agent gets the same text, slash and all.
    #[test]
    fn slash_command_prompts_are_sent_as_typed() {
        let dir = std::env::temp_dir().join(format!("vibeconsole-slash-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        for command in ["/mcp", "/clear", "/exit"] {
            let file = dir.join(&command[1..]);
            fs::write(&file, command).unwrap();
            let (sent, _) = with_pasted_in(
                || panic!("no copy of a plain prompt"),
                &file,
                |_| panic!("no clipboard read"),
                |_| panic!("varlock isn't asked"),
                |path| Ok(path.to_path_buf()),
            )
            .unwrap();
            assert_eq!(sent, file);
            let mut ran = Vec::new();
            paste_into_tmux(
                file.to_str().unwrap(),
                "@1",
                false,
                &|| false,
                &mut |args| {
                    ran.push(args.join(" "));
                    Ok(())
                },
            )
            .unwrap();
            assert!(ran[0].contains(file.to_str().unwrap()), "{ran:?}");
            assert_eq!(hosted_text(command, true).unwrap(), command);
        }
        fs::remove_dir_all(dir).unwrap();
    }

    /// v7 ticket 49: a herdr-hosted agent is found in `herdr agent list` and prompted with
    /// `herdr agent prompt`; one that isn't running is reported (VibeConsole can't start a
    /// herdr agent: `herdr agent start` needs a pane), and herdr missing says so.
    /// v9 ticket 50: what the real agents did with that send. Claude Code and Codex (versions
    /// in the fixtures' README) each got `/mcp`, `/mcp` with a newline (as some saved prompts end), `/clear`
    /// and `/exit` through the keys below (scripts/record-slash-commands.py), each from an
    /// empty input box; the panes after the paste (`-pasted`) and after Enter are in
    /// testdata/slash-commands/, scrubbed. Each paste reached the input box, and each Enter
    /// ran it as a command: its own output shows and the box no longer holds the text.
    /// `mise run slash-commands` (ticket 66) runs this on new panes, in VIBECONSOLE_SLASH_PANES,
    /// and reads the printed lines.
    #[test]
    fn recorded_slash_commands_ran_in_claude_and_codex() {
        // The recorder's keys: a change to the send makes these fixtures out of date.
        let keys = |path: &str, target: &str| {
            vec![
                ["load-buffer", "-b", "vibeconsole-prompt", path].join(" "),
                vec![
                    "paste-buffer",
                    "-d",
                    "-p",
                    "-b",
                    "vibeconsole-prompt",
                    "-t",
                    target,
                ]
                .join(" "),
                ["send-keys", "-t", target, "Enter"].join(" "),
            ]
        };
        let sent = (prompt_tmux_args("P", "T", true).iter())
            .map(|args| args.join(" "))
            .collect::<Vec<_>>();
        assert_eq!(sent, keys("P", "T"), "re-record testdata/slash-commands");
        // The input box: a line starting with the agent's mark just under a ─── rule.
        fn input_box<'a>(pane: &'a str, mark: &str) -> Option<&'a str> {
            let lines = pane.lines().collect::<Vec<_>>();
            (lines.windows(2).rev())
                .find(|w| w[0].starts_with("──────────") && w[1].trim_start().starts_with(mark))
                .map(|w| w[1].trim())
        }
        fn ran(agent: &str, case: &str, pasted: &str, after: &str) -> bool {
            let mark = if agent == "claude" { "❯" } else { "›" };
            let command = format!("/{}", case.trim_end_matches("-newline"));
            if !input_box(pasted, mark).is_some_and(|b| b.contains(&command)) {
                return false; // the paste never reached the box
            }
            // A dialog or the end of the agent hides the box; a box still holding it is text.
            if input_box(after, mark).is_some_and(|b| b.contains(&command)) {
                return false; // left as text
            }
            let dead = after.contains("Pane is dead (status 0");
            let count = |pane: &str, text| pane.matches(text).count();
            match (agent, case) {
                ("claude", "mcp" | "mcp-newline") => {
                    !pasted.contains("esc to close") && after.contains("MCP servers")
                }
                ("codex", "mcp" | "mcp-newline") => {
                    count(after, "MCP Tools") > count(pasted, "MCP Tools")
                }
                ("claude", "clear") => {
                    input_box(after, mark).is_some() && !after.contains("/clear")
                }
                ("codex", "clear") => pasted.contains("MCP Tools") && !after.contains("MCP Tools"),
                ("claude", "exit") => dead && after.contains("claude --resume"),
                ("codex", "exit") => dead && after.contains("codex resume"),
                _ => false,
            }
        }
        let dir = std::env::var_os("VIBECONSOLE_SLASH_PANES").map_or_else(
            || Path::new(env!("CARGO_MANIFEST_DIR")).join("../testdata/slash-commands"),
            PathBuf::from,
        );
        let mut failed = String::new();
        let read = |name: String| fs::read_to_string(dir.join(name));
        for agent in ["claude", "codex"] {
            for case in ["mcp", "mcp-newline", "clear", "exit"] {
                let (Ok(pasted), Ok(after)) = (
                    read(format!("{agent}-{case}-pasted.txt")),
                    read(format!("{agent}-{case}.txt")),
                ) else {
                    println!("slash {agent} {case}: not recorded");
                    failed += &format!("{agent} {case}: no panes\n");
                    continue;
                };
                if !ran(agent, case, &pasted, &after) {
                    let mark = if agent == "claude" { "❯" } else { "›" };
                    let command = format!("/{}", case.trim_end_matches("-newline"));
                    let left = input_box(&after, mark).is_some_and(|b| b.contains(&command));
                    let verdict = ["not seen to run", "left as text"][usize::from(left)];
                    println!("slash {agent} {case}: {verdict}");
                    failed += &format!("{agent} {case}:\n{after}\n");
                    continue;
                }
                // Had Enter left it in the box, or the paste not arrived, it isn't a run.
                assert!(
                    !ran(agent, case, &pasted, &pasted),
                    "{agent} {case}: Enter lost"
                );
                assert!(
                    !ran(agent, case, &after, &after),
                    "{agent} {case}: paste lost"
                );
                println!("slash {agent} {case}: ran");
            }
        }
        assert!(failed.is_empty(), "{failed}");
    }
    #[test]
    fn herdr_hosted_agents_are_prompted_by_name_and_never_started() {
        let list = r#"[{"name":"api","agent_status":"idle","pane_id":"w1:p1"}]"#;
        let mut calls = Vec::new();
        herdr_prompt("api", "Review this", |args| {
            calls.push(args.to_vec());
            Ok(if args[1] == "list" {
                list.into()
            } else {
                String::new()
            })
        })
        .unwrap();
        assert_eq!(calls[1], ["agent", "prompt", "api", "Review this"]);
        let missing = herdr_prompt("docs", "x", |_| Ok(list.into())).unwrap_err();
        assert!(
            missing.to_string().contains("start it in herdr"),
            "{missing}"
        );
        let absent = herdr_prompt("api", "x", |_| {
            Err(io::Error::from(io::ErrorKind::NotFound).into())
        })
        .unwrap_err();
        assert_eq!(absent.to_string(), "herdr not installed");
    }

    /// v7 ticket 12: the focused app comes from the extension; without it the answer is
    /// "unavailable", never a guess.
    #[test]
    fn focused_app_is_read_from_the_extension_and_never_guessed() {
        let reply = |text: &'static str| {
            move |argv: &[String]| -> Result<String> {
                assert!(argv.iter().any(|a| a == "org.vibeconsole.Windows.Focused"));
                Ok(text.to_owned())
            }
        };
        assert_eq!(
            focused_app(reply("('firefox.desktop',)\n"))
                .unwrap()
                .as_deref(),
            Some("firefox.desktop")
        );
        assert_eq!(focused_app(reply("('',)\n")).unwrap(), None);
        assert!(focused_app(reply("('../x; rm',)")).is_err());
        let missing = focused_app(|_: &[String]| -> Result<String> {
            Err("The name org.vibeconsole.Windows was not provided".into())
        })
        .unwrap_err();
        assert!(missing.to_string().starts_with("focused app unavailable"));
    }
    #[test]
    fn prompt_file_and_action_validation_without_tmux() {
        assert_eq!(
            prompt_tmux_args("/tmp/review", "=vibe:=claude", true),
            vec![
                vec!["load-buffer", "-b", "vibeconsole-prompt", "/tmp/review"],
                vec![
                    "paste-buffer",
                    "-d",
                    "-p",
                    "-b",
                    "vibeconsole-prompt",
                    "-t",
                    "=vibe:=claude"
                ],
                vec!["send-keys", "-t", "=vibe:=claude", "Enter"],
            ]
        );
        assert_eq!(
            prompt_tmux_args("/tmp/review", "=vibe:=codex", false).len(),
            2
        );
        let path =
            std::env::temp_dir().join(format!("vibeconsole-prompt-test-{}", std::process::id()));
        fs::write(&path, " \n").unwrap();
        assert!(read_prompt(&path).is_err());
        fs::write(&path, "line 1\nline 2\n").unwrap();
        assert_eq!(read_prompt(&path).unwrap(), b"line 1\nline 2\n");
        fs::remove_file(&path).unwrap();
        assert!(read_prompt(&path).is_err());
        let action = Action::Prompt {
            file: "review".into(),
            target: Target::Agent("claude".into()),
            enter: true,
        };
        assert_eq!(Action::parse(&action.encode()).unwrap(), action);
        for shift in [false, true] {
            let focused = Action::Prompt {
                file: "review".into(),
                target: Target::Focused { shift },
                enter: false,
            };
            assert_eq!(Action::parse(&focused.encode()).unwrap(), focused);
        }
        assert_eq!(
            Action::parse("prompt:review:@ctrl-shift-v:enter").unwrap(),
            Action::Prompt {
                file: "review".into(),
                target: Target::Focused { shift: true },
                enter: true,
            }
        );
        assert!(Action::parse("prompt:review:@other:enter").is_err());
        assert!(Action::parse("prompt:../secret:claude:enter").is_err());
        assert!(Action::parse("prompt:review:claude:bogus").is_err());
    }
    #[test]
    fn command_tmux_args_and_validation() {
        let tail = [
            "-n",
            "Bank-A-Pad-1",
            "-c",
            "/home/u/repo",
            "sh",
            "-c",
            "gh pr create; echo done",
            ";",
            "set-option",
            "-w",
            "remain-on-exit",
            "on",
        ];
        let args = command_tmux_args(
            true,
            "Bank-A-Pad-1",
            "/home/u/repo",
            &["sh", "-c", "gh pr create; echo done"],
            &[],
        );
        assert_eq!(args[..3], ["new-window", "-t", "=vibe:"]);
        assert_eq!(args[3..], tail);
        let args = command_tmux_args(
            false,
            "Bank-A-Pad-1",
            "/home/u/repo",
            &["sh", "-c", "gh pr create; echo done"],
            &[],
        );
        assert_eq!(args[..4], ["new-session", "-d", "-s", "vibe"]);
        assert_eq!(args[4..], tail);
        let command = Action::Command {
            window: "Bank-A-Pad-1".into(),
            dir: "/home/u/repo".into(),
            line: "echo a:b && claude --dangerously-skip-permissions".into(),
        };
        assert_eq!(Action::parse(&command.encode()).unwrap(), command);
        for bad in [
            "command:w:relative:ls",
            "command:w:/a\x1b:ls",
            "command:w:/tmp: ",
            "command:w:/tmp:ls\x07",
            "command:bad name:/tmp:ls",
            "command:w:/tmp",
        ] {
            assert!(Action::parse(bad).is_err(), "{bad}");
        }
        assert!(run_command("w", "/nonexistent/vibeconsole", "ls").is_err());
    }
    /// v7.9 ticket 34: a focused-window prompt that read `${CLIPBOARD}` pastes (and presses
    /// Enter) with the prompt on the clipboard, then puts the user's copied text back, so the
    /// next `${CLIPBOARD}` is still what they copied. Here only text `with_pasted_in` read is
    /// put back; since ticket 256 the perform arms also give the earlier clipboard for every
    /// prompt (`a_focused_window_prompt_puts_the_earlier_clipboard_back`). Stand-in wl-copy
    /// and recording keyboard only.
    #[test]
    fn focused_clipboard_prompt_puts_the_copied_text_back() {
        use crate::key::Key;
        let dir = std::env::temp_dir().join(format!("vibeconsole-restore-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let (prompt, clipboard) = (dir.join("explain"), dir.join("clipboard"));
        // Stand-in for wl-copy: the clipboard is a file holding its last input.
        let wl_copy = || {
            let mut c = Command::new("sh");
            c.arg("-c").arg(format!("cat > {}", clipboard.display()));
            c
        };
        let fire = |text: &str, copied: &str| {
            fs::write(&prompt, text).unwrap();
            let own = dir.join("own");
            let keys = std::cell::RefCell::new(Vec::new());
            let ((), read) = with_pasted_in(
                || Ok(own.clone()),
                &prompt,
                |_| Ok(copied.as_bytes().to_vec()),
                |_| panic!("varlock isn't asked"),
                |path| copy_prompt(path, wl_copy()),
            )
            .unwrap();
            // The paste reads the clipboard at Ctrl+V: what the window got.
            let pasted = std::cell::RefCell::new(None);
            let tap = |k: Vec<Key>| {
                if k == [Key::KEY_LEFTCTRL, Key::KEY_V] {
                    *pasted.borrow_mut() = Some(fs::read_to_string(&clipboard).unwrap());
                }
                keys.borrow_mut().push(k);
                Ok(())
            };
            paste_focused(false, true, read, &|| false, &tap, wl_copy).unwrap();
            let after = fs::read_to_string(&clipboard).unwrap();
            (pasted.into_inner(), keys.into_inner(), after)
        };
        let (pasted, keys, after) = fire("Explain ${CLIPBOARD}", "foo");
        assert_eq!(pasted.as_deref(), Some("Explain foo"));
        assert_eq!(after, "foo", "the copied text is back");
        let paste = vec![Key::KEY_LEFTCTRL, Key::KEY_V];
        assert_eq!(keys, [paste.clone(), vec![Key::KEY_ENTER]]);
        // Firing again pastes the same prompt, not one built on the last.
        assert_eq!(
            fire("Explain ${CLIPBOARD}", &after).0.as_deref(),
            Some("Explain foo")
        );
        // Only the selection read: the clipboard keeps the prompt, as before.
        let (_, _, after) = fire("Explain ${SELECTION}", "bar");
        assert_eq!(after, "Explain bar");
        fs::remove_dir_all(dir).unwrap();
    }

    /// v9 ticket 27: `${VARLOCK:NAME}` is asked for once and never expanded again; when varlock
    /// refuses (a secret, a locked source) or the name can't be one, nothing is sent.
    #[test]
    fn a_prompt_takes_varlocks_public_items_and_nothing_else() {
        let fill = |text: &str| {
            let mut asked = Vec::new();
            let filled = fill_pasted(
                text,
                |_| Ok(b"copied ${VARLOCK:TEAM}".to_vec()),
                |item| {
                    asked.push(item.to_owned());
                    match item {
                        "TEAM" => Ok("Blue ${CLIPBOARD}".into()),
                        _ => Err("varlock: PW is a secret".into()),
                    }
                },
            );
            (filled.map(|(out, _)| out).map_err(|e| e.to_string()), asked)
        };
        let (out, asked) = fill("${VARLOCK:TEAM}, ${CLIPBOARD}, ${VARLOCK:TEAM}.");
        let team = "Blue ${CLIPBOARD}";
        assert_eq!(
            out.unwrap(),
            format!("{team}, copied ${{VARLOCK:TEAM}}, {team}.")
        );
        assert_eq!(asked, ["TEAM"]);
        let (out, _) = fill("${VARLOCK:TEAM} ${VARLOCK:PW}");
        assert_eq!(out.unwrap_err(), "varlock: PW is a secret; nothing sent");
        for text in ["${VARLOCK:}", "${VARLOCK:TEAM", "${VARLOCK:*}"] {
            let (out, asked) = fill(text);
            assert!(
                out.unwrap_err().contains("nothing sent") && asked.is_empty(),
                "{text}"
            );
        }
        assert!(
            has_pasted_word("echo ${VARLOCK:TEAM}"),
            "a command refuses it"
        );
    }

    /// v7.9 ticket 34: a prompt's `${SELECTION}` and `${CLIPBOARD}` are read through the
    /// injected `wl-paste` reader when it fires. Text is sent (each read once, never expanded
    /// again, from a file of its own deleted once sent); empty, over 20,000 characters, not
    /// text or a failed read sends nothing, and the notice gives the size, never the text.
    #[test]
    fn selection_and_clipboard_replies_send_or_refuse_by_size() {
        let dir = std::env::temp_dir().join(format!("vibeconsole-pasted-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let prompt = dir.join("explain");
        // Fires the prompt with these wl-paste replies (primary, clipboard); what reached the
        // agent (None: nothing sent), the reads made, and the notice.
        let fire = |text: &str, primary: Result<Vec<u8>>, clipboard: Result<Vec<u8>>| {
            fs::write(&prompt, text).unwrap();
            let mut replies = [Some(clipboard), Some(primary)];
            let reads = std::cell::RefCell::new(Vec::new());
            let mut sent = None;
            let result = with_pasted_in(
                || Ok(dir.clone()),
                &prompt,
                |is_primary| {
                    reads.borrow_mut().push(is_primary);
                    replies[usize::from(is_primary)].take().unwrap()
                },
                |_| panic!("varlock isn't asked"),
                |path| {
                    sent = Some(fs::read_to_string(path).unwrap());
                    Ok(String::from("Prompt explain sent to claude"))
                },
            );
            let result = result.map(|(done, _)| done).map_err(|e| e.to_string());
            (sent, reads.into_inner(), result)
        };
        let text = |s: &str| Ok(s.as_bytes().to_vec());
        let unread = || Err("not read".into());

        // Text: sent, each word read once, the inserted text not expanded again.
        let (sent, reads, result) = fire(
            "Explain this: ${SELECTION}\nCopied: ${CLIPBOARD} and ${SELECTION}",
            text("fn main() {}"),
            text("${SELECTION} stays"),
        );
        assert_eq!(
            sent.as_deref(),
            Some("Explain this: fn main() {}\nCopied: ${SELECTION} stays and fn main() {}")
        );
        assert_eq!(reads, [true, false]);
        assert_eq!(result.unwrap(), "Prompt explain sent to claude");
        assert_eq!(
            fs::read_dir(&dir).unwrap().count(),
            1,
            "the filled-in file is deleted"
        );
        // Windows line ends arrive as plain ones.
        let (sent, _, _) = fire("${CLIPBOARD}", unread(), text("a\r\nb"));
        assert_eq!(sent.as_deref(), Some("a\nb"));
        // Exactly 20,000 characters (of 2 bytes each) is still sent.
        let (sent, _, _) = fire("${CLIPBOARD}", unread(), text(&"é".repeat(20_000)));
        assert_eq!(sent.map(|s| s.chars().count()), Some(20_000));
        // No word: the saved file is sent as it is, and nothing is read.
        let (sent, reads, _) = fire("Continue", unread(), unread());
        assert_eq!((sent.as_deref(), reads.len()), (Some("Continue"), 0));

        // Empty, too long, not text, a failed read: refused, nothing sent, no text shown.
        let secret = "s3cret-".repeat(2_858); // 20,006 characters
        for (primary, why) in [
            (text(""), "the selection is empty"),
            (text(" \n\t"), "the selection is empty"),
            (
                text(&secret),
                "the selection is 20,006 characters, over 20,000",
            ),
            (
                Ok(vec![0x89, b'P', b'N', b'G', 0xff]),
                "the selection is not text (5 bytes)",
            ),
            (
                text("s3cret-\x1b[31m"),
                "the selection is not text (12 bytes)",
            ),
            (text("s3cret-\rx"), "the selection is not text (9 bytes)"),
            (
                Err(io::Error::new(io::ErrorKind::FileTooLarge, "limit").into()),
                "the selection is over 20,000 characters",
            ),
            (
                Err("wl-paste: exit status: 1: Nothing is copied".into()),
                "read the selection: wl-paste: exit status: 1: Nothing is copied",
            ),
        ] {
            let (sent, _, result) = fire("Explain ${SELECTION}", primary, unread());
            let notice = result.unwrap_err();
            assert_eq!(sent, None, "{why}");
            assert!(notice.contains(why), "{notice}");
            assert!(notice.ends_with("; nothing sent"), "{notice}");
            assert!(!notice.contains("s3cret"), "{notice}");
        }
        // The clipboard is named as the clipboard.
        let (_, _, result) = fire("${CLIPBOARD}", unread(), text(""));
        assert!(result.unwrap_err().contains("the clipboard is empty"));
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn focused_prompt_feeds_the_file_to_wl_copy_and_rejects_empty_files() {
        let dir = std::env::temp_dir().join(format!("vibeconsole-copy-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let (prompt, out) = (dir.join("review"), dir.join("clipboard"));
        // Stand-in for wl-copy: records its stdin and arguments; no real clipboard is touched.
        let fake = || {
            let mut c = Command::new("sh");
            c.arg("-c")
                .arg(format!("cat > {0}; echo \"$0\" >> {0}", out.display()));
            c
        };
        fs::write(&prompt, "line 1\nline 2\n").unwrap();
        copy_prompt(&prompt, fake()).unwrap();
        assert_eq!(
            fs::read_to_string(&out).unwrap(),
            "line 1\nline 2\n--trim-newline\n"
        );
        fs::remove_file(&out).unwrap();
        fs::write(&prompt, "\n").unwrap();
        assert!(copy_prompt(&prompt, fake()).is_err());
        assert!(!out.exists());
        let mut failing = Command::new("false");
        failing.arg("--");
        fs::write(&prompt, "x").unwrap();
        assert!(copy_prompt(&prompt, failing).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn flow_start_and_repair_are_one_action_and_a_pause_releases_held_keys() {
        use crate::{Control, Event, keyboard::Keyboard, mappings::Mapping};
        let pad = Control::from_note(10, 36).unwrap();
        let mut keyboard = Keyboard::new(&[Mapping::new(pad, "Shift", "hold").unwrap()]).unwrap();
        let mut keys = Vec::new();
        keyboard
            .observe(Event::Press(pad), &mut |k, d| {
                keys.push((k, d));
                Ok(())
            })
            .unwrap();
        keyboard
            .pause(&mut |k, d| {
                keys.push((k, d));
                Ok(())
            })
            .unwrap();
        assert_eq!(
            keys,
            [
                (crate::key::Key::KEY_LEFTSHIFT, true),
                (crate::key::Key::KEY_LEFTSHIFT, false)
            ]
        );
        assert_eq!(Action::parse("flow-start").unwrap(), Action::Flow);
        assert_eq!(Action::parse("flow-repair").unwrap(), Action::Flow);
        assert_eq!(Action::parse(&Action::Flow.encode()).unwrap(), Action::Flow);
    }
    #[test]
    fn native_catalog_audio_targets_limits_and_dispatch_are_recorded_only() {
        assert!(
            desktop(
                "[Desktop Entry]\nType=Application\nName=Hidden\nExec=unsafe %U\nHidden=true",
                &["GNOME"]
            )
            .is_none()
        );
        assert_eq!(
            desktop(
                "[Desktop Entry]\nType=Application\nName=Visible\nExec=never execute this",
                &["GNOME"]
            ),
            Some("Visible".into())
        );
        assert!(
            Action::Volume {
                up: true,
                step: 101
            }
            .validate()
            .is_err()
        );
        let mut requests = Vec::new();
        for (id, action) in [
            (42, Action::Volume { up: true, step: 5 }),
            (51, Action::OutputMute),
            (60, Action::MicrophoneMute),
        ] {
            let result = audio(&action, |args| {
                requests.push(args.to_vec());
                Ok(match args[0].as_str() {
                    "inspect" => format!("id {id}, type PipeWire:Interface:Node"),
                    "get-volume" => "Volume: 1.00 [MUTED]".into(),
                    _ => String::new(),
                })
            })
            .unwrap();
            assert!(result.contains("Volume:"));
        }
        assert_eq!(
            requests[1],
            strings(&["set-volume", "42", "5%+", "--limit", "1.0"])
        );
        assert_eq!(requests[4], strings(&["set-mute", "51", "toggle"]));
        assert_eq!(requests[6], strings(&["inspect", "@DEFAULT_AUDIO_SOURCE@"]));
        assert!(audio(&Action::OutputMute, |_| Err("missing target".into())).is_err());
        let (entered, rx) = mpsc::channel();
        let dispatch = Dispatcher::with(move |_, _, cancelled| {
            entered.send(()).unwrap();
            while !cancelled() {
                thread::sleep(Duration::from_millis(1));
            }
            Err("cancelled slow request".into())
        });
        dispatch.submit(Action::OutputMute, None).unwrap();
        rx.recv_timeout(Duration::from_secs(1)).unwrap();
        for _ in 0..8 {
            dispatch.submit(Action::OutputMute, None).unwrap();
        }
        let full = dispatch.submit(Action::OutputMute, None).unwrap_err();
        assert_eq!(full.to_string(), QUEUE_FULL);
        let started = Instant::now();
        dispatch.cancel();
        drop(dispatch);
        assert!(started.elapsed() < Duration::from_secs(1));
    }
    #[test]
    fn sequences_encode_validate_run_in_order_stop_on_failure_and_cancel() {
        let steps = vec![
            Step::Agent("claude".into()),
            Step::Wait(3000),
            Step::Do(Action::Prompt {
                file: "review".into(),
                target: Target::Agent("claude".into()),
                enter: true,
            }),
            Step::Do(Action::Command {
                window: "Bank-A-Pad-1".into(),
                dir: "/tmp".into(),
                line: "echo a:b".into(),
            }),
            Step::Do(Action::Application(
                "/usr/share/applications/x.desktop".into(),
            )),
            Step::Keys(vec!["Ctrl".into(), "V".into()]),
        ];
        let sequence = Action::Sequence(steps.clone());
        assert_eq!(Action::parse(&sequence.encode()).unwrap(), sequence);
        assert_eq!(sequence.agents(), ["claude", "claude"]); // ensure step + prompt step
        let focused = Action::Prompt {
            file: "x".into(),
            target: Target::Focused { shift: false },
            enter: false,
        };
        assert!(focused.agents().is_empty());
        for bad in [
            Action::Sequence(Vec::new()),
            Action::Sequence(vec![Step::Wait(99)]),
            Action::Sequence(vec![Step::Wait(60001)]),
            Action::Sequence(vec![Step::Do(Action::Sequence(vec![Step::Wait(100)]))]),
            Action::Sequence(vec![Step::Do(Action::Value {
                path: "/tmp/v".into(),
                min: 0,
                max: 10,
                decimals: 0,
            })]),
            Action::Sequence(vec![Step::Do(Action::Shortcut)]),
            Action::Sequence(vec![Step::Agent("bad name".into())]),
            Action::Sequence(vec![Step::Wait(100); 33]),
        ] {
            assert!(bad.validate().is_err(), "{bad:?}");
        }
        // Recorded run with a fake clock: waits advance it instead of sleeping.
        let mut clock = 0;
        let mut ran = Vec::new();
        run_sequence(&steps, &|| false, |step| {
            if let Step::Wait(ms) = step {
                clock += u32::from(*ms);
            }
            ran.push((clock, step.clone()));
            Ok(())
        })
        .unwrap();
        assert_eq!(
            ran.iter().map(|(_, s)| s.clone()).collect::<Vec<_>>(),
            steps
        );
        assert_eq!(ran[2].0, 3000); // the prompt runs after the 3 s wait
        let mut ran = Vec::new();
        let error = run_sequence(&steps, &|| false, |step| {
            ran.push(step.clone());
            if matches!(step, Step::Wait(_)) {
                Err("boom".into())
            } else {
                Ok(())
            }
        })
        .unwrap_err()
        .to_string();
        assert_eq!(error, "step 2 (Wait 3000 ms) failed: boom");
        assert_eq!(ran.len(), 2);
        let cancel = std::cell::Cell::new(false);
        ran.clear();
        assert!(
            run_sequence(&steps, &|| cancel.get(), |step| {
                ran.push(step.clone());
                cancel.set(true); // pause during step 1
                Ok(())
            })
            .is_err()
        );
        assert_eq!(ran.len(), 1);
        // Keyboard steps go through the session's tap channel, in order.
        let keys = std::cell::RefCell::new(Vec::new());
        let short = Action::Sequence(vec![
            Step::Keys(vec!["Ctrl".into(), "V".into()]),
            Step::Wait(100),
            Step::Keys(vec!["Enter".into()]),
        ]);
        perform(&short, None, &|| false, &|k| {
            keys.borrow_mut().push(k);
            Ok(())
        })
        .unwrap();
        use crate::key::Key as K;
        assert_eq!(
            keys.into_inner(),
            [vec![K::KEY_LEFTCTRL, K::KEY_V], vec![K::KEY_ENTER]]
        );
        // v7.8 ticket 10: each media action asks for one tap of its key and says it was sent.
        for (media, key) in [
            (Media::PlayPause, K::KEY_PLAYPAUSE),
            (Media::Next, K::KEY_NEXTSONG),
            (Media::Previous, K::KEY_PREVIOUSSONG),
            (Media::Stop, K::KEY_STOPCD),
        ] {
            let keys = std::cell::RefCell::new(Vec::new());
            let action = Action::Media(media);
            assert_eq!(Action::parse(&action.encode()).unwrap(), action);
            let notice = perform(&action, None, &|| false, &|k| {
                keys.borrow_mut().push(k);
                Ok(())
            })
            .unwrap();
            assert_eq!(keys.into_inner(), [vec![key]]);
            assert_eq!(notice, format!("{} sent", media.label()));
        }
        assert!(Action::parse("media:louder").is_err());
    }

    /// v9 ticket 14: Lock screen asks logind, which every desktop has, then GNOME itself. Only
    /// GNOME's answer says it is locked.
    #[test]
    fn lock_screen_asks_logind_before_gnome() {
        const LOGIND: &str = "org.freedesktop.login1.Session.Lock";
        const GNOME: &str = "org.gnome.ScreenSaver.Lock";
        let lock = |fails: &[&str]| {
            let mut asked = Vec::new();
            let mut run = |program: &str, args: &[String]| -> Result<String> {
                assert_eq!(program, "gdbus");
                let method = &args[args.iter().position(|a| a == "--method").unwrap() + 1];
                if method == LOGIND {
                    assert!(args.contains(&"/org/freedesktop/login1/session/_32".to_owned()));
                }
                asked.push(method.clone());
                if fails.contains(&method.as_str()) {
                    return Err("no answer".into());
                }
                Ok("(<('2', objectpath '/org/freedesktop/login1/session/_32')>,)".into())
            };
            let said = system_at(
                &System::Lock,
                Path::new("/nonexistent"),
                |_| true,
                &mut run,
                &|_| panic!("Lock screen taps no key"),
            );
            (said.map_err(|e| e.to_string()), asked[1..].to_vec())
        };
        let both = [LOGIND.to_owned(), GNOME.to_owned()];
        assert_eq!(lock(&[]), (Ok("Lock screen: done".into()), both.to_vec()));
        assert_eq!(lock(&[LOGIND]).0, Ok("Lock screen: done".into()));
        let (said, asked) = lock(&[GNOME]); // KDE and others
        assert_eq!(asked, both);
        assert_eq!(
            said.unwrap(),
            "Lock screen: asked through logind, but the desktop didn't confirm it locked: no answer"
        );
        assert_eq!(
            lock(&[LOGIND, GNOME]).0.unwrap_err(),
            "Lock screen: process: no answer; logind: no answer"
        );
    }

    /// v7.8 ticket 12: each Fedora System action runs its one fixed program with single
    /// arguments through the injected runner (the screenshot taps Print); a program not
    /// installed is unavailable and nothing runs; every word round-trips; panels are fixed.
    #[test]
    fn fedora_system_actions_run_their_fixed_commands() {
        let all = System::FIXED
            .into_iter()
            .chain([System::EmptyTrash, System::Settings("wifi".into())]);
        for action in all {
            let ran = std::cell::RefCell::new(Vec::new());
            let taps = std::cell::RefCell::new(Vec::new());
            let notice = system(
                &action,
                |_| true,
                |p, a| {
                    ran.borrow_mut().push((p.to_owned(), a.to_vec()));
                    Ok(String::new())
                },
                &|k| {
                    taps.borrow_mut().push(k);
                    Ok(())
                },
            )
            .unwrap();
            let encoded = Action::System(action.clone()).encode();
            assert_eq!(
                Action::parse(&encoded).unwrap(),
                Action::System(action.clone())
            );
            let (ran, taps) = (ran.into_inner(), taps.into_inner());
            match &action {
                System::Screenshot => {
                    assert!(ran.is_empty());
                    assert_eq!(taps, [vec![crate::key::Key::KEY_SYSRQ]]);
                }
                System::Lock => assert!(notice.ends_with("done"), "{notice}"), // its own test
                _ => {
                    assert_eq!(ran.len(), 1, "{action:?}");
                    assert!(taps.is_empty());
                    assert!(notice.ends_with("done"), "{notice}");
                }
            }
            let expect = |p: &str, a: &[&str]| (p.to_owned(), strings(a));
            let want = match &action {
                System::Suspend => Some(expect("systemctl", &["suspend"])),
                // v7.9 ticket 241: GNOME's own confirmation, inhibitors honoured (no --force).
                System::ShutDown => Some(expect("gnome-session-quit", &["--power-off"])),
                System::Restart => Some(expect("gnome-session-quit", &["--reboot"])),
                System::LogOut => Some(expect("gnome-session-quit", &["--logout"])),
                System::DoNotDisturb(true) => Some(expect(
                    "gsettings",
                    &[
                        "set",
                        "org.gnome.desktop.notifications",
                        "show-banners",
                        "false",
                    ],
                )),
                System::NightLight(false) => Some(expect(
                    "gsettings",
                    &[
                        "set",
                        "org.gnome.settings-daemon.plugins.color",
                        "night-light-enabled",
                        "false",
                    ],
                )),
                System::DarkStyle(true) => Some(expect(
                    "gsettings",
                    &[
                        "set",
                        "org.gnome.desktop.interface",
                        "color-scheme",
                        "prefer-dark",
                    ],
                )),
                System::WiFi(false) => Some(expect("nmcli", &["radio", "wifi", "off"])),
                System::Bluetooth(true) => Some(expect("bluetoothctl", &["power", "on"])),
                System::EmptyTrash => Some(expect("gio", &["trash", "--empty"])),
                System::Settings(_) => Some(expect("gnome-control-center", &["wifi"])),
                System::Lock => Some(expect(
                    "gdbus",
                    &[
                        "call",
                        "--session",
                        "--dest",
                        "org.gnome.ScreenSaver",
                        "--object-path",
                        "/org/gnome/ScreenSaver",
                        "--method",
                        "org.gnome.ScreenSaver.Lock",
                    ],
                )),
                _ => None,
            };
            if let Some(want) = want {
                assert_eq!(ran.last(), Some(&want), "{action:?}");
            }
        }
        // Not installed: unavailable, by name, and nothing runs.
        let error = system(
            &System::WiFi(true),
            |_| false,
            |_, _| panic!("must not run"),
            &|_| Ok(()),
        )
        .unwrap_err()
        .to_string();
        assert_eq!(error, "Wi-Fi on: unavailable: nmcli isn't installed");
        assert!(Action::parse("system:settings-../../etc").is_err());
        assert!(Action::parse("system:reboot").is_err());
        assert!(System::Suspend.risky() && !System::Lock.risky());
    }

    /// v7.9 ticket 241: Shut down, Restart and Log out are risky (one-second hold, also as a
    /// sequence step) and only ask GNOME to confirm; a failed or missing confirmation names
    /// the stage and never falls back to an immediate command.
    #[test]
    fn ending_the_session_asks_gnome_to_confirm_and_never_falls_back() {
        for action in [System::ShutDown, System::Restart, System::LogOut] {
            assert!(action.risky(), "{action:?}");
            assert!(Action::System(action.clone()).must_hold(), "{action:?}");
            assert!(
                Action::Sequence(vec![Step::Do(Action::System(action.clone()))]).must_hold(),
                "{action:?}"
            );
            let ran = std::cell::RefCell::new(Vec::new());
            let error = system(
                &action,
                |_| true,
                |p, a| {
                    ran.borrow_mut().push((p.to_owned(), a.to_vec()));
                    Err("exit status 1".into())
                },
                &|_| panic!("no keys"),
            )
            .unwrap_err()
            .to_string();
            assert_eq!(ran.borrow().len(), 1, "no fallback: {:?}", ran.borrow());
            assert!(
                error.starts_with(&format!("{}: process: ", action.label())),
                "{error}"
            );
            let error = system(&action, |_| false, |_, _| panic!("must not run"), &|_| {
                Ok(())
            })
            .unwrap_err()
            .to_string();
            assert!(
                error.contains("unavailable: gnome-session-quit isn't installed"),
                "{error}"
            );
        }
        assert_eq!(System::parse("shut-down").unwrap(), System::ShutDown);
        assert_eq!(System::parse("restart").unwrap(), System::Restart);
        assert_eq!(System::parse("log-out").unwrap(), System::LogOut);
    }

    /// v7.8 ticket 14: a browser's keys go only to that browser when it is focused; another
    /// app focused gets nothing; an unknown focus says so; only http(s) URLs are taken, and a
    /// URL opens through the browser's rpm, else its Flatpak, as one argument.
    #[test]
    fn browser_keys_only_reach_the_focused_browser() {
        use crate::key::Key as K;
        let send = |browser, what: &BrowserDo, focused: Result<Option<String>>| {
            let taps = std::cell::RefCell::new(Vec::new());
            let notice = browser_keys(browser, what, focused, &|k| {
                taps.borrow_mut().push(k);
                Ok(())
            });
            (notice, taps.into_inner())
        };
        let firefox = Ok(Some("org.mozilla.firefox.desktop".to_string()));
        let (notice, taps) = send(Browser::Firefox, &BrowserDo::NewTab, firefox);
        assert_eq!(taps, [vec![K::KEY_LEFTCTRL, K::KEY_T]]);
        assert_eq!(notice.unwrap(), "Firefox: New tab");
        let (_, taps) = send(
            Browser::Chrome,
            &BrowserDo::ReopenTab,
            Ok(Some("com.google.Chrome.desktop".into())),
        );
        assert_eq!(taps, [vec![K::KEY_LEFTCTRL, K::KEY_LEFTSHIFT, K::KEY_T]]);
        let terminal = Ok(Some("org.gnome.Ptyxis.desktop".to_string()));
        let (notice, taps) = send(Browser::Firefox, &BrowserDo::NewTab, terminal);
        assert!(taps.is_empty());
        assert_eq!(notice.unwrap(), "Firefox isn't focused; nothing sent");
        let (notice, taps) = send(Browser::Firefox, &BrowserDo::NextTab, Ok(None));
        assert!(taps.is_empty() && notice.unwrap().contains("nothing sent"));
        let (notice, taps) = send(
            Browser::Firefox,
            &BrowserDo::NewTab,
            Err("no extension".into()),
        );
        assert!(taps.is_empty());
        assert!(
            notice
                .unwrap_err()
                .to_string()
                .contains("focused app unavailable")
        );
        // Chrome's shortcut page has no tab search: refused, never guessed.
        assert!(Action::parse("browser:chrome:search-tabs").is_err());
        assert!(Action::parse("browser:firefox:search-tabs").is_ok());
        // URLs: http(s), one line.
        for bad in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "https://a b",
            "ftp://x",
            "https://",
        ] {
            assert!(
                Action::parse(&format!("browser:firefox:open-url:{bad}")).is_err(),
                "{bad}"
            );
        }
        let ok = Action::parse("browser:chrome:open-url:https://example.com/a?b=c:d").unwrap();
        assert_eq!(Action::parse(&ok.encode()).unwrap(), ok);
        // The rpm when installed, else the Flatpak; neither: unavailable.
        let only = |have: &'static [&'static str]| move |p: &str| have.contains(&p);
        assert_eq!(
            Browser::Firefox.launcher(&only(&["firefox"])),
            Some(("firefox", vec![]))
        );
        assert_eq!(
            Browser::Chrome.launcher(&only(&["flatpak"])),
            Some(("flatpak", strings(&["run", "com.google.Chrome"])))
        );
        assert_eq!(Browser::Chrome.launcher(&only(&[])), None);
    }

    /// v7.8 ticket 16: a sequence mixes families: a launch, a media key, a mouse click and a
    /// prompt run in order (the keys through the session's taps) and round-trip; a knob or a
    /// nested sequence is refused; a held step makes the whole sequence held.
    #[test]
    fn every_family_but_knobs_and_sequences_can_be_a_step() {
        let launch =
            Action::Application("/usr/share/applications/org.gnome.Calculator.desktop".into());
        let prompt = Action::Prompt {
            file: "review".into(),
            target: Target::Focused { shift: false },
            enter: true,
        };
        let steps = vec![
            Step::Do(launch.clone()),
            Step::Wait(500),
            Step::Do(Action::Media(Media::PlayPause)),
            Step::Keys(vec!["MouseLeft".into()]),
            Step::Do(Action::System(System::DarkStyle(true))),
            Step::Do(Action::Browser {
                browser: Browser::Firefox,
                what: BrowserDo::NewTab,
            }),
            Step::Do(prompt.clone()),
        ];
        let sequence = Action::Sequence(steps.clone());
        sequence.validate().unwrap();
        assert_eq!(Action::parse(&sequence.encode()).unwrap(), sequence);
        assert!(!sequence.must_hold());
        let mut ran = Vec::new();
        run_sequence(&steps, &|| false, |step| {
            ran.push(step.clone());
            Ok(())
        })
        .unwrap();
        assert_eq!(ran, steps, "in order, each once");
        // The media and click steps go through the session's taps, in order.
        let taps = std::cell::RefCell::new(Vec::new());
        let keys_only = Action::Sequence(steps[2..4].to_vec());
        perform(&keys_only, None, &|| false, &|k| {
            taps.borrow_mut().push(k);
            Ok(())
        })
        .unwrap();
        use crate::key::Key as K;
        assert_eq!(
            taps.into_inner(),
            [vec![K::KEY_PLAYPAUSE], vec![K::BTN_LEFT]]
        );
        for refused in [
            Action::Choice(vec![prompt.clone(), prompt.clone()]),
            Action::Sequence(vec![Step::Wait(100)]),
            Action::PromptSequence(vec![prompt.clone()]),
            Action::SavedSequence("daily".into()),
        ] {
            assert!(
                Action::Sequence(vec![Step::Do(refused.clone())])
                    .validate()
                    .is_err(),
                "{refused:?}"
            );
        }
        let held = Action::Sequence(vec![
            Step::Do(launch),
            Step::Do(Action::System(System::Suspend)),
        ]);
        assert!(held.must_hold());
    }

    /// v7.8 ticket 15: codegen and a saved script run in the Playwright folder with the URL
    /// and the file as single arguments; without npx or the folder's Playwright it's
    /// unavailable and nothing runs; a missing script or a name leaving the folder is refused.
    #[test]
    fn playwright_runs_codegen_and_scripts_as_single_arguments() {
        let folder = std::env::temp_dir().join(format!("vibeconsole-pw-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let shown = std::cell::RefCell::new(Vec::new());
        let run = |action: &Playwright, npx: bool| {
            playwright(
                action,
                &folder,
                |p| npx && p == "npx",
                |window, dir, argv: &[&str]| {
                    shown
                        .borrow_mut()
                        .push((window.to_owned(), dir.to_owned(), strings(argv)));
                    Ok(String::new())
                },
            )
        };
        let codegen = Playwright::Codegen("https://example.com/a b?c=d".into());
        let error = run(&codegen, true).unwrap_err().to_string();
        assert!(
            error.contains("unavailable: install Playwright (npm init playwright)"),
            "{error}"
        );
        std::fs::create_dir_all(folder.join("node_modules/.bin")).unwrap();
        std::fs::write(folder.join("node_modules/.bin/playwright"), "").unwrap();
        assert!(
            run(&codegen, false)
                .unwrap_err()
                .to_string()
                .contains("unavailable")
        );
        assert!(shown.borrow().is_empty(), "nothing ran");
        run(&codegen, true).unwrap();
        let script = Playwright::Script("login-flow".into());
        assert!(
            run(&script, true)
                .unwrap_err()
                .to_string()
                .contains("no login-flow.spec.ts")
        );
        std::fs::write(folder.join("login-flow.spec.ts"), "").unwrap();
        run(&script, true).unwrap();
        let dir = folder.to_string_lossy().into_owned();
        assert_eq!(
            shown.into_inner(),
            [
                (
                    "playwright".into(),
                    dir.clone(),
                    strings(&[
                        "npx",
                        "playwright",
                        "codegen",
                        "https://example.com/a b?c=d"
                    ])
                ),
                (
                    "playwright".into(),
                    dir,
                    strings(&["npx", "playwright", "test", "login-flow.spec.ts"])
                ),
            ]
        );
        assert_eq!(playwright_scripts(&folder), ["login-flow"]);
        for bad in ["../x", "a/b", ".hidden", ""] {
            assert!(
                Action::parse(&format!("playwright:script:{bad}")).is_err(),
                "{bad}"
            );
        }
        assert!(Action::parse("playwright:codegen:file:///etc").is_err());
        let ok = Action::parse("playwright:script:login-flow").unwrap();
        assert_eq!(Action::parse(&ok.encode()).unwrap(), ok);
        std::fs::remove_dir_all(folder).unwrap();
    }

    /// v7.8 ticket 13: a paired device connects and disconnects with its address as one
    /// argument; a malformed address is refused; Turn off finds the controller's Bluetooth
    /// address in sysfs, and over USB is unavailable (nothing runs). Both are held 1 second.
    #[test]
    fn bluetooth_devices_and_turning_the_controller_off() {
        let run_at = |action: &System, sys: &Path| {
            let mut ran = Vec::new();
            let result = system_at(
                action,
                sys,
                |_| true,
                &mut |p, a| {
                    ran.push((p.to_owned(), a.to_vec()));
                    Ok(String::new())
                },
                &|_| Ok(()),
            );
            (result, ran)
        };
        let none = Path::new("/nonexistent");
        for connect in [true, false] {
            let action = System::BluetoothDevice {
                address: "AA:BB:CC:DD:EE:01".into(),
                connect,
            };
            let (result, ran) = run_at(&action, none);
            result.unwrap();
            let verb = if connect { "connect" } else { "disconnect" };
            assert_eq!(
                ran,
                [(
                    "bluetoothctl".to_owned(),
                    strings(&[verb, "AA:BB:CC:DD:EE:01"])
                )]
            );
            let word = Action::System(action.clone()).encode();
            assert_eq!(Action::parse(&word).unwrap(), Action::System(action));
        }
        for bad in [
            "AA:BB:CC:DD:EE",
            "AA:BB:CC:DD:EE:GG",
            "AA:BB:CC:DD:EE:01; reboot",
            "",
        ] {
            assert!(
                Action::parse(&format!("system:bluetooth-connect-{bad}")).is_err(),
                "{bad}"
            );
        }
        // sysfs fixtures: the controller over Bluetooth, then over USB.
        let root = std::env::temp_dir().join(format!("vibeconsole-btoff-{}", std::process::id()));
        let input = |bus: &str, uniq: &str| {
            let _ = std::fs::remove_dir_all(&root);
            let dir = root.join("class/input/input7");
            std::fs::create_dir_all(dir.join("id")).unwrap();
            std::fs::write(dir.join("name"), "Xbox Wireless Controller\n").unwrap();
            std::fs::write(dir.join("uniq"), format!("{uniq}\n")).unwrap();
            std::fs::write(dir.join("id/bustype"), format!("{bus}\n")).unwrap();
        };
        input("0005", "aa:bb:cc:dd:ee:02");
        let (result, ran) = run_at(&System::ControllerOff, &root);
        result.unwrap();
        assert_eq!(
            ran,
            [(
                "bluetoothctl".to_owned(),
                strings(&["disconnect", "AA:BB:CC:DD:EE:02"])
            )]
        );
        input("0006", "09700120417550");
        let (result, ran) = run_at(&System::ControllerOff, &root);
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("unavailable over USB")
        );
        assert!(ran.is_empty());
        let (result, _) = run_at(&System::ControllerOff, none);
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("no Xbox controller")
        );
        assert!(System::ControllerOff.risky());
        std::fs::remove_dir_all(root).unwrap();
    }
    /// v7.9 tickets 255, 256: a stand-in desktop for this thread (see `crate::StandIn`):
    /// `wl-paste` gives `<root>/primary` or `<root>/clipboard`, each `wl-copy` writes
    /// `<root>/copies/<n>`, tmux has agent window `claude` (@7) and saves a loaded prompt to
    /// `<root>/agent`, and `systemd-run` runs the stand-in after `--`.
    fn stand_in_desktop(name: &str) -> (PathBuf, crate::StandIn) {
        let root = std::env::temp_dir().join(format!("vibeconsole-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let stand_in = crate::StandIn::set(&root);
        let r = root.display();
        let bin = root.join("bin");
        fs::create_dir_all(&bin).unwrap();
        for (name, script) in [
            (
                "wl-paste",
                format!(
                    "case \"$*\" in *--primary*) cat '{r}/primary';; *) cat '{r}/clipboard';; esac"
                ),
            ),
            (
                "wl-copy",
                format!("n=$(ls '{r}/copies' | wc -l); cat > '{r}/copies/'$n"),
            ),
            (
                "tmux",
                format!(
                    "case \"$1\" in has-session) ;; list-windows) printf '@7\\tclaude\\n';; \
                     load-buffer) cat \"$4\" > '{r}/agent';; *) echo \"$*\" >> '{r}/tmux.log';; esac"
                ),
            ),
            (
                "systemd-run",
                format!(
                    "while [ \"$1\" != -- ]; do shift; done; shift; p=$1; shift; exec sh '{r}/bin/'$p \"$@\""
                ),
            ),
        ] {
            fs::write(bin.join(name), script).unwrap();
        }
        fs::create_dir_all(root.join("copies")).unwrap();
        (root, stand_in)
    }

    /// v9 ticket 23: fired as a pad fires them, through a stand-in `gio` that knows only Codex's
    /// links: the link is one argument, and an app that isn't there is named and opens nothing.
    #[test]
    fn an_apps_new_session_opens_by_its_link_and_a_missing_app_is_named() {
        let (root, _stand_in) = stand_in_desktop("chat-apps");
        let r = root.display();
        fs::write(
            root.join("bin/gio"),
            format!(
                "[ -e '{r}/broken' ] && echo 'no session' >&2 && exit 3; \
                 case \"$*\" in 'mime x-scheme-handler/codex') echo 'Default: chatgpt.desktop';; \
                 mime*) echo 'No default applications';; *) printf '%s\\n' \"$#\" \"$@\" >> '{r}/opened';; esac"
            ),
        )
        .unwrap();
        let config = crate::mappings::Config {
            vars: ["WORK", "PROJECT_DIR"]
                .map(|name| (name.into(), root.to_str().unwrap().into()))
                .into(),
            ..crate::mappings::Config::default()
        };
        crate::mappings::save_config(&crate::mappings::config_path().unwrap(), &config).unwrap();
        let prompts = prompts_dir().unwrap();
        fs::create_dir_all(&prompts).unwrap();
        fs::write(
            prompts.join("review"),
            "Look at \"${SELECTION}\"\n& fix it\n",
        )
        .unwrap();
        fs::write(root.join("primary"), "a=b").unwrap();
        let fire = |saved: &str| {
            let action = Action::parse(saved).unwrap();
            action.validate().unwrap();
            assert_eq!(action.encode(), saved);
            // v9 ticket 181: only the empty tap that lets go of held keys.
            perform(&action, None, &|| false, &|keys| {
                assert!(keys.is_empty(), "no key is pressed");
                Ok(())
            })
        };
        // v9 ticket 181: without the window extension the link still opens, and says so.
        fs::write(
            root.join("bin/gdbus"),
            "echo 'GDBus.Error:org.freedesktop.DBus.Error.ServiceUnknown' >&2; exit 1",
        )
        .unwrap();
        let said = fire("new-chat:codex:review:${WORK}").unwrap();
        assert!(said.contains("press send there"), "{said}");
        assert!(
            said.ends_with(
                "; the Codex app could not be brought forward: the VibeConsole window extension isn't running"
            ),
            "{said}"
        );
        let opened = || fs::read_to_string(root.join("opened")).unwrap_or_default();
        let link = format!(
            "codex://new?prompt=Look%20at%20%22a%3Db%22%0A%26%20fix%20it&path={}",
            r.to_string().replace('/', "%2F")
        );
        assert_eq!(opened(), format!("2\nopen\n{link}\n"));

        let id = "0199a213-81c0-7800-8aa1-bbab2a035a53";
        fs::remove_file(root.join("opened")).unwrap();
        fire(&format!("codex-chat:{id}")).unwrap();
        assert_eq!(opened(), format!("2\nopen\ncodex://threads/{id}\n"));

        fs::remove_file(root.join("opened")).unwrap();
        for (saved, why) in [
            ("new-chat:claude:review:${WORK}", "not for Fedora"),
            ("new-chat:codex:gone:${WORK}", "prompt"),
            ("new-chat:codex:review:/no/such/folder", "/no/such/folder"),
        ] {
            let error = fire(saved).unwrap_err().to_string();
            assert!(error.contains(why), "{error}");
        }
        assert_eq!(opened(), "");
        // An app that can't be looked up isn't called missing.
        fs::write(root.join("broken"), "").unwrap();
        let error = fire(&format!("codex-chat:{id}")).unwrap_err().to_string();
        assert!(error.contains("no session"), "{error}");
        assert!(!error.contains("isn't installed"), "{error}");
        fs::remove_file(root.join("broken")).unwrap();
        // The user's own variable of a project word's name, from an older config, stays theirs.
        fire("new-chat:codex:review:${PROJECT_DIR}").unwrap();
        assert!(opened().contains(&format!("{link}\n")), "{}", opened());
        for bad in [
            "new-chat:codex:../x:/w",
            "new-chat:codex:review:w",
            "codex-chat:new",
        ] {
            assert!(
                Action::parse(bad).and_then(|a| a.validate()).is_err(),
                "{bad}"
            );
        }
        assert!(Action::parse("new-chat:other:review:/w").is_err());
        let _ = fs::remove_dir_all(root);
    }

    /// v7.9 ticket 255: each of the four prompt kinds (a saved prompt or a step's own text, to
    /// an agent or the focused window) is fired as a pad fires it, through stand-in `wl-paste`,
    /// `wl-copy`, `tmux` and `systemd-run`: `${SELECTION}` and `${CLIPBOARD}` are filled in
    /// what reached the agent or the clipboard, the copied text is put back after a paste, and
    /// an empty selection sends nothing.
    #[test]
    fn every_prompt_kind_fills_in_the_selection_and_clipboard() {
        use crate::key::Key as K;
        let (root, _stand_in) = stand_in_desktop("kinds");
        let config_path = crate::mappings::config_path().unwrap();
        assert!(config_path.starts_with(&root), "{config_path:?}");
        let config = crate::mappings::Config {
            agents: vec![crate::mappings::Agent::new("claude", "claude", "claude").unwrap()],
            ..crate::mappings::Config::default()
        };
        crate::mappings::save_config(&config_path, &config).unwrap();
        let prompts = prompts_dir().unwrap();
        fs::create_dir_all(&prompts).unwrap();
        fs::write(
            prompts.join("ask"),
            "Explain ${SELECTION} like ${CLIPBOARD}",
        )
        .unwrap();
        fs::write(root.join("clipboard"), "a pirate").unwrap();
        let own = "Own: ${SELECTION} like ${CLIPBOARD}".to_owned();
        let saved = |target| Action::Prompt {
            file: "ask".into(),
            target,
            enter: true,
        };
        let edited = |target| Action::PromptOwn {
            file: "ask".into(),
            target,
            enter: true,
            text: own.clone(),
        };
        let agent = || Target::Agent("claude".into());
        let focused = || Target::Focused { shift: false };
        for (action, says) in [
            (saved(agent()), "Explain"),
            (edited(agent()), "Own:"),
            (saved(focused()), "Explain"),
            (edited(focused()), "Own:"),
        ] {
            for primary in ["this regex", ""] {
                for out in ["agent", "copies", "tmux.log"] {
                    let _ = fs::remove_file(root.join(out));
                    let _ = fs::remove_dir_all(root.join(out));
                }
                fs::create_dir_all(root.join("copies")).unwrap();
                fs::write(root.join("primary"), primary).unwrap();
                let taps = std::cell::RefCell::new(Vec::new());
                let done = perform(&action, None, &|| false, &|keys| {
                    taps.borrow_mut().push(keys);
                    Ok(())
                });
                let copies: Vec<String> = (0..fs::read_dir(root.join("copies")).unwrap().count())
                    .map(|n| fs::read_to_string(root.join(format!("copies/{n}"))).unwrap())
                    .collect();
                let to_agent = fs::read_to_string(root.join("agent")).ok();
                if primary.is_empty() {
                    let error = done.unwrap_err().to_string();
                    assert!(
                        error.contains("the selection is empty; nothing sent"),
                        "{action:?}: {error}"
                    );
                    assert_eq!((to_agent, copies.len(), taps.borrow().len()), (None, 0, 0));
                    continue;
                }
                let filled = format!("{says} this regex like a pirate");
                done.unwrap_or_else(|e| panic!("{action:?}: {e}"));
                if matches!(
                    action,
                    Action::Prompt {
                        target: Target::Agent(_),
                        ..
                    } | Action::PromptOwn {
                        target: Target::Agent(_),
                        ..
                    }
                ) {
                    assert_eq!(to_agent.as_deref(), Some(filled.as_str()), "{action:?}");
                    let log = fs::read_to_string(root.join("tmux.log")).unwrap();
                    assert!(log.contains("paste-buffer") && log.contains("@7"), "{log}");
                    assert!(copies.is_empty() && taps.borrow().is_empty());
                } else {
                    // The filled prompt to paste, then the copied text put back.
                    assert_eq!(copies, [filled, "a pirate".into()], "{action:?}");
                    assert_eq!(
                        *taps.borrow(),
                        [vec![K::KEY_LEFTCTRL, K::KEY_V], vec![K::KEY_ENTER]]
                    );
                    assert_eq!(to_agent, None);
                }
            }
        }
        // The filled prompt's own file is gone once sent.
        let runtime = crate::status::state_dir().unwrap();
        assert!(runtime.starts_with(&root));
        let left = fs::read_dir(&runtime).into_iter().flatten().flatten();
        let left = left.map(|entry| entry.file_name());
        let left = left.filter(|name| name != "config-save.lock"); // the test saved a config
        assert_eq!(left.collect::<Vec<_>>(), [""; 0]);
        drop(_stand_in);
        fs::remove_dir_all(root).unwrap();
    }

    /// v7.9 ticket 256: every focused-window prompt, not only one that read `${CLIPBOARD}`,
    /// puts the earlier clipboard text back after the paste; an empty or non-text clipboard is
    /// left holding the prompt, with no error.
    #[test]
    fn a_focused_window_prompt_puts_the_earlier_clipboard_back() {
        let (root, stand_in) = stand_in_desktop("every-paste");
        let prompts = prompts_dir().unwrap();
        fs::create_dir_all(&prompts).unwrap();
        fs::write(prompts.join("hello"), "Hello there").unwrap();
        let target = || Target::Focused { shift: false };
        for action in [
            Action::Prompt {
                file: "hello".into(),
                target: target(),
                enter: false,
            },
            Action::PromptOwn {
                file: "hello".into(),
                target: target(),
                enter: false,
                text: "Hello there".into(),
            },
        ] {
            for (earlier, copies) in [
                ("my word", vec!["Hello there", "my word"]),
                ("", vec!["Hello there"]),
                ("\u{1b}[31mred", vec!["Hello there"]),
            ] {
                let _ = fs::remove_dir_all(root.join("copies"));
                fs::create_dir_all(root.join("copies")).unwrap();
                fs::write(root.join("clipboard"), earlier).unwrap();
                let taps = std::cell::RefCell::new(0);
                let done = perform(&action, None, &|| false, &|_| {
                    *taps.borrow_mut() += 1;
                    Ok(())
                })
                .unwrap_or_else(|e| panic!("{action:?} {earlier:?}: {e}"));
                assert!(
                    done.contains(": paste keys sent to the focused window"),
                    "{done}"
                );
                assert_eq!(*taps.borrow(), 1, "the paste");
                let got: Vec<String> = (0..fs::read_dir(root.join("copies")).unwrap().count())
                    .map(|n| fs::read_to_string(root.join(format!("copies/{n}"))).unwrap())
                    .collect();
                assert_eq!(got, copies, "{action:?} {earlier:?}");
            }
        }
        drop(stand_in);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn typed_sequence_releases_each_chord_before_the_next() {
        use crate::key::Key;
        let mut output = crate::keyboard::Output::recording(&[]).unwrap();
        output.keyboard.resume();
        let action = Action::Sequence(
            ["Shift+T", "Shift+H", "E"]
                .map(|keys| Step::Keys(crate::mappings::parse_shortcut(keys).unwrap()))
                .to_vec(),
        );
        let output = std::cell::RefCell::new(output);
        perform(&action, None, &|| false, &|keys| {
            output.borrow_mut().tap(&keys)
        })
        .unwrap();
        assert_eq!(
            output.into_inner().recorded,
            [
                (Key::KEY_LEFTSHIFT, true),
                (Key::KEY_T, true),
                (Key::KEY_T, false),
                (Key::KEY_LEFTSHIFT, false),
                (Key::KEY_LEFTSHIFT, true),
                (Key::KEY_H, true),
                (Key::KEY_H, false),
                (Key::KEY_LEFTSHIFT, false),
                (Key::KEY_E, true),
                (Key::KEY_E, false),
            ]
        );
    }

    /// v7.9 ticket 156: Go to's own Ensure agent job is queued even while a pad's same step
    /// runs, and its result says it is Go to's, not the pad's.
    #[test]
    fn an_own_job_is_not_swallowed_by_a_pads_same_sequence() {
        let (started, runs) = mpsc::channel();
        let release = Arc::new(AtomicBool::new(false));
        let go = release.clone();
        let dispatch = Dispatcher::with(move |action, _, _| {
            started.send(action.clone()).unwrap();
            while !go.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(1));
            }
            Ok("done".into())
        });
        let ensure = Action::Sequence(vec![Step::Agent("cx".into())]);
        dispatch.submit(ensure.clone(), None).unwrap(); // the pad
        runs.recv_timeout(Duration::from_secs(1)).unwrap();
        dispatch.submit_own(ensure.clone()).unwrap(); // Go to, while the pad's runs
        release.store(true, Ordering::Release);
        assert_eq!(runs.recv_timeout(Duration::from_secs(1)).unwrap(), ensure);
        let deadline = Instant::now() + Duration::from_secs(1);
        let mut own = Vec::new();
        while own.len() < 2 {
            assert!(Instant::now() < deadline);
            own.extend(dispatch.notice().map(|(_, _, _, own)| own.is_some()));
        }
        assert_eq!(own, [false, true]);
    }

    /// Developer test 152 (15 Dec 2026, a real Codex): one agent's slow start held up another
    /// agent's prompt, since every action ran on one worker. Now each agent's prompts and
    /// Ensure agent run in that agent's own order, beside the others: while "slow" is stuck,
    /// "fast" and a pad's start of "other" finish; slow's second prompt waits for its first,
    /// and a shared job (a shortcut) for every job pressed before it.
    #[test]
    fn one_agents_slow_job_doesnt_hold_up_another_agents() {
        let (started, runs) = mpsc::channel();
        let release = Arc::new(AtomicBool::new(false));
        let go = release.clone();
        let dispatch = Dispatcher::with(move |action, _, _| {
            started.send(action.clone()).unwrap();
            while action.agents() == ["slow"] && !go.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(1));
            }
            Ok(action.encode())
        });
        // Dropped before `dispatch` (declared after it): a failing assert releases the stuck
        // job, so the worker's join doesn't hang the test.
        struct Release(Arc<AtomicBool>);
        impl Drop for Release {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Release);
            }
        }
        let _release = Release(release.clone());
        let prompt = |agent: &str, file: &str| Action::Prompt {
            file: file.into(),
            target: Target::Agent(agent.into()),
            enter: true,
        };
        let ensure = |agent: &str| Action::Sequence(vec![Step::Agent(agent.into())]);
        dispatch.submit(prompt("slow", "one"), None).unwrap();
        assert_eq!(
            runs.recv_timeout(Duration::from_secs(1)).unwrap(),
            prompt("slow", "one")
        );
        dispatch.submit(prompt("slow", "two"), None).unwrap();
        dispatch.submit(prompt("fast", "one"), None).unwrap();
        dispatch.submit(ensure("other"), None).unwrap(); // a pad's Ensure agent
        dispatch.submit(Action::OutputMute, None).unwrap();
        let finished = |count: usize| {
            let deadline = Instant::now() + Duration::from_secs(2);
            let mut done = Vec::new();
            while done.len() < count && Instant::now() < deadline {
                done.extend(dispatch.notice().map(|(action, ..)| action));
                thread::sleep(Duration::from_millis(1));
            }
            done
        };
        let mut done = finished(2);
        done.sort_by_key(Action::encode);
        let mut want = vec![prompt("fast", "one"), ensure("other")];
        want.sort_by_key(Action::encode);
        assert_eq!(done, want, "finished while slow's first job is stuck");
        let started: Vec<_> = runs.try_iter().collect();
        assert!(
            !started.contains(&prompt("slow", "two")),
            "slow's second waits"
        );
        assert!(
            !started.contains(&Action::OutputMute),
            "a shared job waits for all before it"
        );
        release.store(true, Ordering::Release);
        assert_eq!(
            finished(3),
            [
                prompt("slow", "one"),
                prompt("slow", "two"),
                Action::OutputMute
            ],
            "in press order"
        );
    }

    /// Review of the per-agent lanes: a shared job dropped (ticket 298) while it waits for an
    /// agent's job never runs; a job that panics frees its place, so later ones still run, and
    /// `busy` comes back down.
    #[test]
    fn a_dropped_or_panicked_job_never_holds_the_order() {
        let (started, runs) = mpsc::channel();
        let release = Arc::new(AtomicBool::new(false));
        let go = release.clone();
        let dispatch = Dispatcher::with(move |action, _, _| {
            started.send(action.clone()).unwrap();
            match action.agents().as_slice() {
                ["slow"] => {
                    while !go.load(Ordering::Acquire) {
                        thread::sleep(Duration::from_millis(1));
                    }
                }
                ["broken"] => panic!("a runner's bug"),
                _ => {}
            }
            Ok(action.encode())
        });
        let prompt = |agent: &str| Action::Prompt {
            file: "p".into(),
            target: Target::Agent(agent.into()),
            enter: true,
        };
        dispatch.submit(prompt("slow"), None).unwrap();
        assert_eq!(
            runs.recv_timeout(Duration::from_secs(1)).unwrap(),
            prompt("slow")
        );
        dispatch.submit(Action::OutputMute, None).unwrap(); // waits for slow's
        thread::sleep(Duration::from_millis(50));
        dispatch.drop_queued();
        release.store(true, Ordering::Release);
        thread::sleep(Duration::from_millis(100));
        assert_eq!(
            runs.try_iter().collect::<Vec<_>>(),
            [],
            "the dropped shortcut never ran"
        );
        dispatch.submit(prompt("broken"), None).unwrap();
        assert_eq!(
            runs.recv_timeout(Duration::from_secs(1)).unwrap(),
            prompt("broken")
        );
        dispatch.submit(Action::OutputMute, None).unwrap();
        assert_eq!(
            runs.recv_timeout(Duration::from_secs(1)).unwrap(),
            Action::OutputMute
        );
        let deadline = Instant::now() + Duration::from_secs(1);
        while dispatch.busy() {
            assert!(Instant::now() < deadline, "busy stayed up after the panic");
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// v9 ticket 116: only a cancelled Flow repair refuses what comes after it, own jobs and
    /// agents' prompts too, until it ends; behind it uncancelled, or behind any other cancelled
    /// action, a press still queues and runs.
    #[test]
    fn only_a_cancelled_flow_repair_refuses_new_actions_until_it_ends() {
        for (first, cancel) in [
            (Action::Flow, true),
            (Action::Flow, false),
            (Action::MicrophoneMute, true),
        ] {
            let refuses = first.flow() && cancel;
            let (started, runs) = mpsc::channel();
            let release = Arc::new(AtomicBool::new(false));
            let (go, slow) = (release.clone(), first.clone());
            let dispatch = Dispatcher::with(move |action, _, _| {
                started.send(action.clone()).unwrap();
                while *action == slow && !go.load(Ordering::Acquire) {
                    thread::sleep(Duration::from_millis(1));
                }
                Ok("done".into())
            });
            let next = || runs.recv_timeout(Duration::from_secs(1)).unwrap();
            dispatch.submit(first.clone(), None).unwrap();
            assert_eq!(next(), first);
            if cancel {
                dispatch.cancel();
            }
            let sequence = Action::Sequence(vec![Step::Wait(100)]);
            let prompt = Action::PromptOwn {
                file: "p".into(),
                target: Target::Agent("claude".into()),
                enter: true,
                text: "hi".into(),
            };
            let later = [Action::OutputMute, sequence.clone(), prompt];
            let mut said: Vec<_> = (later.iter())
                .map(|action| dispatch.submit(action.clone(), None))
                .collect();
            if refuses {
                said.push(dispatch.submit_own(Action::OutputMute).map(drop));
                said.push(dispatch.submit_confirmed_flow(None));
            }
            let queued = dispatch.sequence_running(&sequence);
            // Before any assert: a failed one drops the dispatcher, which waits for the runner.
            release.store(true, Ordering::Release);
            for said in said {
                let said = said.err().map(|e| e.to_string());
                let want = refuses.then(|| FLOW_REOPENING.to_string());
                assert_eq!(said, want, "{first:?} {cancel}");
            }
            assert_eq!(queued, !refuses);
            if refuses {
                let deadline = Instant::now() + Duration::from_secs(1);
                while dispatch.flow_reopening() {
                    assert!(Instant::now() < deadline, "refuses after the repair ended");
                    thread::sleep(Duration::from_millis(1));
                }
                dispatch.submit(sequence.clone(), None).unwrap();
                assert_eq!(next(), sequence);
            } else {
                for _ in &later {
                    assert!(later.contains(&next()));
                }
            }
            thread::sleep(Duration::from_millis(50));
            assert_eq!(runs.try_iter().count(), 0, "nothing replays");
        }
    }

    #[test]
    fn repressing_a_running_sequence_is_ignored_and_taps_wait_for_the_session() {
        let (started, runs) = mpsc::channel();
        let release = Arc::new(AtomicBool::new(false));
        let go = release.clone();
        let dispatch = Dispatcher::with(move |action, _, _| {
            started.send(action.clone()).unwrap();
            while !go.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(1));
            }
            Ok("done".into())
        });
        let sequence = Action::Sequence(vec![Step::Wait(100)]);
        dispatch.submit(sequence.clone(), None).unwrap();
        runs.recv_timeout(Duration::from_secs(1)).unwrap();
        dispatch.submit(sequence.clone(), None).unwrap(); // re-press while running
        release.store(true, Ordering::Release);
        let deadline = Instant::now() + Duration::from_secs(1);
        while dispatch.notice().is_none() {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        }
        assert!(runs.recv_timeout(Duration::from_millis(100)).is_err());
        dispatch.submit(sequence, None).unwrap(); // after it finished: runs again
        runs.recv_timeout(Duration::from_secs(1)).unwrap();
        // tap() blocks until the session answers, and gives up when cancelled.
        let epoch = AtomicU64::new(0);
        let (taps, requests) = mpsc::sync_channel::<(u64, TapRequest)>(4);
        let session = thread::spawn(move || {
            let (_, (keys, reply)) = requests.recv().unwrap();
            reply.send(Ok(())).unwrap();
            keys
        });
        tap(&taps, &epoch, vec![crate::key::Key::KEY_ENTER], &|| false).unwrap();
        assert_eq!(session.join().unwrap(), [crate::key::Key::KEY_ENTER]);
        // A request asked before a cancel is refused, never handed to the keyboard.
        let mut dispatcher = Dispatcher::with(|_, _, _| Ok(String::new()));
        let (taps, requests) = mpsc::sync_channel(4);
        dispatcher.taps = Some(requests);
        let (reply, answer) = mpsc::sync_channel(1);
        taps.send((0, (vec![crate::key::Key::KEY_V], reply)))
            .unwrap();
        dispatcher.cancel();
        assert!(dispatcher.tap_requests().is_empty());
        assert!(answer.recv().unwrap().is_err());
        let (taps, _unanswered) = mpsc::sync_channel::<(u64, TapRequest)>(4);
        let cancel = Arc::new(AtomicBool::new(false));
        let c = cancel.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(50));
            c.store(true, Ordering::Release);
        });
        assert!(
            tap(&taps, &epoch, vec![crate::key::Key::KEY_ENTER], &|| cancel
                .load(Ordering::Acquire))
            .is_err()
        );
    }

    /// v7 ticket 72: a launcher's icon comes from its `.desktop` file's `Icon=`, looked up in
    /// the theme; anything missing or bad gives None (the stand-in tile), never an error.
    #[test]
    fn app_icons_come_from_desktop_files_and_fall_back_to_the_tile() {
        let dir = std::env::temp_dir().join(format!("vibeconsole-icons-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let apps = dir.join("applications");
        let icons = dir.join("icons");
        let pixmaps = dir.join("pixmaps");
        let themed = icons.join("Adwaita/scalable/apps");
        let hicolor = icons.join("hicolor/48x48/apps");
        for d in [&apps, &themed, &hicolor, &pixmaps] {
            fs::create_dir_all(d).unwrap();
        }
        fs::write(themed.join("firefox.svg"), "<svg/>").unwrap();
        fs::write(hicolor.join("orca.png"), "png").unwrap();
        fs::write(pixmaps.join("code.png"), "png").unwrap();
        let entry = |name: &str, body: &str| {
            let path = apps.join(format!("{name}.desktop"));
            fs::write(&path, body).unwrap();
            path.to_string_lossy().into_owned()
        };
        let roots = vec![icons.clone(), pixmaps.clone()];
        let mut found = AppIcons::new(roots, "Adwaita");
        let firefox = entry("firefox", "[Desktop Entry]\nName=Firefox\nIcon=firefox\n");
        let orca = entry("orca-ide", "[Desktop Entry]\nIcon = orca\n");
        let code = entry("code", "[Desktop Entry]\nIcon=code\n");
        let inside = entry(
            "inside",
            &format!(
                "[Desktop Entry]\nIcon={}\n",
                hicolor.join("orca.png").display()
            ),
        );
        assert_eq!(
            found.get(&firefox),
            Some(themed.join("firefox.svg")),
            "theme first"
        );
        assert_eq!(
            found.get(&orca),
            Some(hicolor.join("orca.png")),
            "hicolor after the theme"
        );
        assert_eq!(
            found.get(&code),
            Some(pixmaps.join("code.png")),
            "a root itself"
        );
        assert_eq!(
            found.get(&inside),
            Some(hicolor.join("orca.png")),
            "absolute inside a root"
        );
        let tile = [
            entry("none", "[Desktop Entry]\nName=No icon\n"),
            entry("gone", "[Desktop Entry]\nIcon=not-installed\n"),
            entry("action", "[Desktop Action new]\nIcon=firefox\n"),
            entry("escape", "[Desktop Entry]\nIcon=../../etc/passwd\n"),
            entry("outside", "[Desktop Entry]\nIcon=/etc/hostname\n"),
            entry("subdir", "[Desktop Entry]\nIcon=apps/firefox\n"),
            apps.join("missing.desktop").to_string_lossy().into_owned(),
        ];
        fs::write(apps.join("bad.desktop"), [0xff, 0xfe, 0x00]).unwrap();
        for path in tile
            .iter()
            .chain([&apps.join("bad.desktop").to_string_lossy().into_owned()])
        {
            assert_eq!(found.get(path), None, "{path} gives the stand-in tile");
        }
        // Cached per desktop ID: a later change isn't re-read until the app restarts.
        fs::remove_file(themed.join("firefox.svg")).unwrap();
        assert_eq!(found.get(&firefox), Some(themed.join("firefox.svg")));
        let _ = fs::remove_dir_all(&dir);
    }

    /// One launcher that can't be read (a link to a removed app, a file that isn't text) is
    /// skipped and named; the others are still listed. It still hides one of the same ID below.
    #[test]
    fn a_launcher_that_cannot_be_read_is_skipped_and_named() {
        let dir = std::env::temp_dir().join(format!("vibeconsole-skip-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let [user, system] = ["user", "system"].map(|root| dir.join(root));
        let app = |name: &str| format!("[Desktop Entry]\nType=Application\nName={name}\nExec=x\n");
        for root in [&user, &system] {
            fs::create_dir_all(root).unwrap();
        }
        std::os::unix::fs::symlink(dir.join("removed"), user.join("gone.desktop")).unwrap();
        fs::write(user.join("bytes.desktop"), b"[Desktop Entry]\nName=\xff\n").unwrap();
        fs::write(user.join("good.desktop"), app("Good")).unwrap();
        fs::write(system.join("gone.desktop"), app("Hidden by the link")).unwrap();
        fs::write(system.join("other.desktop"), app("Other")).unwrap();
        // A root that isn't there is no error; one that isn't a folder is.
        let file = dir.join("not-a-folder");
        fs::write(&file, "").unwrap();
        let (apps, skipped) = catalog_at(&[dir.join("none"), user.clone(), file, system], &[]);
        let names = apps.iter().map(|(name, _)| name.as_str());
        assert_eq!(names.collect::<Vec<_>>(), ["Good", "Other"]);
        assert_eq!(skipped.len(), 3, "{skipped:?}");
        for (said, name) in skipped
            .iter()
            .zip(["bytes.desktop", "gone.desktop", "not-a-folder"])
        {
            assert!(said.contains(name), "{said}");
        }
        assert!(skipped[1].contains("No such file"), "{skipped:?}");
        fs::remove_dir_all(dir).unwrap();
    }

    /// Ticket 06: a desktop ID is passed to gio as an identifier; missing, rejected and
    /// failed-to-start launches say which.
    #[test]
    fn launcher_passes_desktop_ids_and_names_missing_rejected_and_failed_to_start() {
        let dir = std::env::temp_dir().join(format!("vibeconsole-launch-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let apps_dir = dir.join("applications");
        fs::create_dir_all(&apps_dir).unwrap();
        let ptyxis = apps_dir.join("org.gnome.Ptyxis.desktop");
        fs::write(
            &ptyxis,
            "[Desktop Entry]\nType=Application\nName=Terminal\nExec=ptyxis\nDBusActivatable=true\n",
        )
        .unwrap();
        let hidden = apps_dir.join("hidden.desktop");
        fs::write(
            &hidden,
            "[Desktop Entry]\nType=Application\nName=Hidden\nExec=x\nNoDisplay=true\n",
        )
        .unwrap();
        let apps = catalog_at(std::slice::from_ref(&apps_dir), &["GNOME"]).0;
        let path = ptyxis.to_str().unwrap();
        let mut sent = Vec::new();
        launch_request(path, &apps, true, |args| {
            sent.push(args.to_vec());
            Ok(String::new())
        })
        .unwrap();
        assert_eq!(sent, [vec!["launch".to_string(), path.to_string()]]);
        let error = |path: &Path, run: &dyn Fn() -> Result<String>| {
            launch_request(path.to_str().unwrap(), &apps, true, |_| run())
                .unwrap_err()
                .to_string()
        };
        let ok = || Ok(String::new());
        assert!(error(&apps_dir.join("gone.desktop"), &ok).starts_with("launcher missing:"));
        assert!(error(&hidden, &ok).starts_with("launcher rejected:"));
        let failing = || Err("gio: exit status: 2: Failed to launch".into());
        assert!(error(&ptyxis, &failing).starts_with("launcher failed to start:"));
        fs::remove_dir_all(dir).unwrap();
    }

    /// A slow request (Flow's quit) may be given longer than the others; it still cancels at once.
    #[test]
    fn a_slow_request_ends_at_its_own_time_limit_or_when_cancelled() {
        let run = |script: &str, time: Duration, cancelled: &dyn Fn() -> bool| {
            let args = strings(&["-c", script]);
            dispatch_bytes(Command::new("sh"), &args, &|| cancelled(), 64, time)
                .map_err(|e| e.to_string())
        };
        let slow = "sleep 0.3; printf done";
        assert_eq!(
            run(slow, Duration::from_millis(50), &|| false),
            Err("sh dispatch timed out".into())
        );
        assert_eq!(
            run(slow, crate::flow::QUIT_LIMIT, &|| false),
            Ok(b"done".to_vec())
        );

        let started = Instant::now();
        let cancel = || started.elapsed() > Duration::from_millis(100);
        let error = run("exec sleep 5", crate::flow::QUIT_LIMIT, &cancel).unwrap_err();
        assert!(error.starts_with("action cancelled; "), "{error}");
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    /// `gio` exits once the app is started: what the app prints afterwards must not kill it.
    #[test]
    fn a_launched_app_outlives_its_launcher_and_may_still_print() {
        let dir = std::env::temp_dir().join(format!("vibeconsole-unpiped-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let marker = dir.join("alive");
        let sh = |script: &str, cancelled: &dyn Fn() -> bool| {
            let args = strings(&["-c", script, &marker.to_string_lossy()]);
            dispatch_unpiped(Command::new("sh"), &args, &|| cancelled())
        };
        let started = sh("(sleep 0.1; echo out; echo err >&2; : > \"$0\") &", &|| {
            false
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        while !marker.exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        let alive = marker.exists();
        fs::remove_dir_all(&dir).unwrap();
        started.unwrap();
        assert!(alive, "the launched app died when it printed");

        // A launcher that fails, or is cancelled while it runs, still says so.
        let error = sh("exit 3", &|| false).unwrap_err().to_string();
        assert!(error.starts_with("sh: exit status: 3"), "{error}");
        let asked = std::cell::Cell::new(0);
        let cancel = || asked.replace(asked.get() + 1) > 0;
        let error = sh("exec sleep 5", &cancel).unwrap_err().to_string();
        assert!(error.starts_with("action cancelled; "), "{error}");

        // Every other dispatch still returns its output, up to its limit.
        let args = strings(&["-c", "printf abc"]);
        let read =
            |limit| dispatch_bytes(Command::new("sh"), &args, &|| false, limit, DISPATCH_LIMIT);
        assert_eq!(read(3).unwrap(), b"abc");
        assert_eq!(
            read(2).unwrap_err().to_string(),
            "action output limit reached"
        );
    }

    /// Ticket 07: a launcher pad asks the Shell extension for its app's windows. None: launch.
    /// Minimized or behind: restore. Focused: the saved second-press action. No extension: launch.
    #[test]
    fn app_toggle_launches_restores_minimizes_or_closes_and_reports_unavailable() {
        let path = "/usr/share/applications/org.gnome.Ptyxis.desktop";
        let run = |close: bool, state: Result<&'static str>| {
            let calls = std::cell::RefCell::new(Vec::new());
            let state = std::cell::RefCell::new(Some(state));
            let result = app_toggle(
                path,
                close,
                |args| {
                    calls.borrow_mut().push(args[9..].join(" "));
                    if args[9].ends_with(".State") {
                        state
                            .borrow_mut()
                            .take()
                            .unwrap()
                            .map(|s| format!("('{s}',)"))
                    } else {
                        Ok("(uint32 2,)".into())
                    }
                },
                || {
                    calls.borrow_mut().push("launch".into());
                    Ok("accepted".into())
                },
            );
            (result.map_err(|e| e.to_string()), calls.into_inner())
        };
        let state = "org.vibeconsole.Windows.State org.gnome.Ptyxis.desktop";
        let apply =
            |action| format!("org.vibeconsole.Windows.Apply org.gnome.Ptyxis.desktop {action}");
        let (result, calls) = run(false, Ok("none"));
        assert!(result.unwrap().starts_with("Launched"));
        assert_eq!(calls, [state.into(), "launch".to_string()]);
        let (result, calls) = run(false, Ok("focused"));
        assert!(result.unwrap().starts_with("Minimized"));
        assert_eq!(calls, [state.into(), apply("minimize")]);
        let (result, calls) = run(true, Ok("focused"));
        assert!(result.unwrap().starts_with("Asked"));
        assert_eq!(calls, [state.into(), apply("close")]);
        for hidden in ["minimized", "background"] {
            let (result, calls) = run(true, Ok(hidden));
            assert!(result.unwrap().starts_with("Restored"));
            assert_eq!(calls, [state.into(), apply("restore")]);
        }
        let (result, calls) = run(
            false,
            Err("The name org.vibeconsole.Windows was not provided".into()),
        );
        let text = result.unwrap();
        assert!(text.contains("minimize/close unavailable") && text.contains("not enabled"));
        assert_eq!(calls, [state.into(), "launch".to_string()]);
        let unknown = Err("GDBus.Error: unknown application org.gnome.Ptyxis.desktop".into());
        assert!(run(false, unknown).0.unwrap().contains("cannot identify")); // not blamed on install
        assert_eq!(
            desktop_id("/usr/share/applications/kde4/foo.desktop").unwrap(),
            "kde4-foo.desktop"
        );
        assert!(desktop_id("/opt/foo.desktop").is_none());
        let (result, _) = run(false, Ok("sideways"));
        assert!(result.unwrap_err().contains("unavailable"));
        let toggle = Action::AppToggle {
            path: path.into(),
            close: true,
        };
        assert_eq!(Action::parse(&toggle.encode()).unwrap(), toggle);
        assert!(Action::parse("app-toggle:close:relative.desktop").is_err());
    }

    /// Ticket 08: after tmux takes the command, a terminal attaches unless one already is;
    /// a terminal failure says "sent to tmux, not shown"; a tmux failure opens nothing.
    #[test]
    fn command_opens_one_attached_terminal_and_never_claims_an_unshown_session() {
        let dir = std::env::temp_dir();
        let dir = dir.to_str().unwrap();
        let run = |clients: &str, tmux_fails: bool, open_fails: bool| {
            let mut tmux_calls = Vec::new();
            let mut opened = 0;
            let result = show_command(
                "Bank-A-Pad-5",
                dir,
                &["sh", "-c", "claude"],
                &[],
                &mut |args| {
                    tmux_calls.push(args[0].to_string());
                    match args[0] {
                        "has-session" => Ok((true, String::new())),
                        "list-clients" => Ok((clients != "ERR", clients.to_string())),
                        _ if tmux_fails => Ok((false, "no server running".into())),
                        _ => Ok((true, String::new())),
                    }
                },
                &mut || {
                    opened += 1;
                    if open_fails {
                        Err("no terminal emulator installed".into())
                    } else {
                        Ok(())
                    }
                },
            );
            (result.map_err(|e| e.to_string()), tmux_calls, opened)
        };
        let (result, calls, opened) = run("", false, false);
        assert!(result.unwrap().contains("terminal opened"));
        assert_eq!(calls, ["has-session", "new-window", "list-clients"]);
        assert_eq!(opened, 1);
        let (result, _, opened) = run("/dev/pts/3\n", false, false);
        assert!(result.unwrap().contains("already attached"));
        assert_eq!(opened, 0);
        let (result, _, opened) = run("ERR", false, false); // failed listing is not a client
        assert!(result.unwrap().contains("terminal opened"));
        assert_eq!(opened, 1);
        let (result, _, _) = run("", false, true);
        let text = result.unwrap();
        assert!(text.contains("sent to tmux, not shown") && !text.contains("terminal opened"));
        let (result, _, opened) = run("", true, false);
        assert!(result.unwrap_err().contains("no server running"));
        assert_eq!(opened, 0);
        // The terminal comes from its desktop entry: program plus X-ExecArg, never a shell line.
        let ptyxis = "[Desktop Entry]\nType=Application\nName=Terminal\nExec=ptyxis\nX-ExecArg=--\nCategories=GNOME;System;TerminalEmulator;\n";
        let xterm = "[Desktop Entry]\nType=Application\nName=XTerm\nExec=xterm %u\nCategories=System;TerminalEmulator;\n";
        let editor =
            "[Desktop Entry]\nType=Application\nName=Editor\nExec=gedit\nCategories=Utility;\n";
        let attach = ATTACH;
        assert_eq!(
            terminal_argv(&[editor, ptyxis], &attach).unwrap()[..2],
            ["ptyxis", "--"]
        );
        assert_eq!(
            terminal_argv(&[xterm], &attach).unwrap(),
            ["xterm", "-e", attach[0], attach[1], attach[2], attach[3]]
        );
        let flatpak = "[Desktop Entry]\nType=Application\nName=T\nExec=/usr/bin/flatpak run org.x.T\nCategories=TerminalEmulator;\n";
        assert_eq!(
            terminal_argv(&[flatpak, xterm], &attach).unwrap()[0],
            "xterm"
        ); // wrappers skipped
        assert!(terminal_argv(&[editor], &attach).is_none());
        // v7.9 ticket 25: Open VibeConsole runs the program itself, one argument.
        assert_eq!(
            terminal_argv(&[ptyxis], &["/home/u/.local/bin/vibeconsole"]).unwrap(),
            ["ptyxis", "--", "/home/u/.local/bin/vibeconsole"]
        );
    }

    /// Ticket 10: a status sequence is running while queued or running, stopped after.
    #[test]
    fn sequence_status_is_running_until_its_worker_finishes() {
        let (release, wait) = mpsc::channel::<()>();
        let wait = std::sync::Mutex::new(wait);
        let dispatcher = Dispatcher::with(move |_, _, _| {
            wait.lock().unwrap().recv().unwrap();
            Ok("done".into())
        });
        let sequence = Action::Sequence(vec![Step::Wait(100)]);
        assert!(!dispatcher.sequence_running(&sequence));
        dispatcher.submit(sequence.clone(), None).unwrap();
        assert!(dispatcher.sequence_running(&sequence));
        release.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while dispatcher.notice().is_none() {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(5));
        }
        assert!(!dispatcher.sequence_running(&sequence));
    }

    /// As a systemd service, anything that must outlive VibeConsole (the tmux server, the
    /// terminal it opens) starts in its own scope; systemd kills the service's group on stop.
    #[test]
    fn long_lived_children_get_their_own_scope_only_inside_a_unit() {
        let argv = |c: &Command| {
            std::iter::once(c.get_program())
                .chain(c.get_args())
                .map(|a| a.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(argv(&scoped("tmux", false)), ["tmux"]);
        assert_eq!(
            argv(&scoped("tmux", true)),
            [
                "systemd-run",
                "--user",
                "--scope",
                "--quiet",
                "--collect",
                "--",
                "tmux"
            ]
        );
        assert_eq!(argv(&launcher(false)), ["gio"]);
        assert_eq!(
            argv(&launcher(true))[..3],
            ["systemd-run", "--user", "--scope"]
        );
        assert_eq!(argv(&launcher(true)).last().unwrap(), "gio");
        assert_eq!(argv(&wl_copy(false)), ["wl-copy"]);
        assert_eq!(
            argv(&wl_copy(true))[..3],
            ["systemd-run", "--user", "--scope"]
        );
        assert_eq!(argv(&wl_copy(true)).last().unwrap(), "wl-copy");
    }

    /// Tickets 11–12: agents start in their override, else the Settings default, else tmux's
    /// default; startup variables reach every agent and command tmux starts.
    #[test]
    fn agents_and_commands_get_their_directory_and_startup_variables() {
        let env = vec!["ANTHROPIC_MODEL=opus".to_string()];
        let tag = "VIBECONSOLE_AGENT=claude";
        let args = agent_tmux_args(false, "claude", tag, "claude", Some("/work/override"), &env);
        assert_eq!(
            args,
            [
                "new-session",
                "-d",
                "-s",
                "vibe",
                "-P",
                "-F",
                "#{window_id}",
                "-n",
                "claude",
                "-c",
                "/work/override",
                "-e",
                tag,
                "-e",
                "ANTHROPIC_MODEL=opus",
                "claude"
            ]
        );
        let args = agent_tmux_args(true, "claude", tag, "claude", None, &[]);
        assert_eq!(
            args,
            [
                "new-window",
                "-t",
                "=vibe:",
                "-P",
                "-F",
                "#{window_id}",
                "-n",
                "claude",
                "-e",
                tag,
                "claude"
            ]
        );
        let args = command_tmux_args(
            true,
            "w",
            "/tmp",
            &["sh", "-c", "echo $ANTHROPIC_MODEL"],
            &env,
        );
        let at = args.iter().position(|a| *a == "-e").unwrap();
        assert_eq!(args[at + 1], "ANTHROPIC_MODEL=opus");
        assert!(at < args.iter().position(|a| *a == "sh").unwrap()); // options before the command
    }
}

#[cfg(test)]
mod forms_tests {
    use super::*;
    #[test]
    fn every_action_form_parses_and_every_family_has_one() {
        let mut families = std::collections::BTreeSet::new();
        for (example, _) in ACTION_FORMS {
            let saved = example.replace("<US>", &STEP_SEPARATOR.to_string());
            let action = Action::parse(&saved).unwrap_or_else(|e| panic!("{example}: {e}"));
            assert_eq!(action.encode(), saved, "{example}");
            families.insert(action.family());
        }
        assert_eq!(families.len(), 36, "{families:?}");
    }
}

#[cfg(test)]
mod ensure_tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;
    /// v7.9 ticket 04: Ensure agent through an injected tmux: no `vibe` session or no window
    /// starts it and says "started … in tmux window vibe:<window>" (after the start wait);
    /// an existing window says "already running"; a tmux failure names its stage. Each name
    /// is one argument; no shell.
    /// v9 ticket 24: off, an agent starts without a window; on, session `vibe` is shown, once.
    /// v9 ticket 185: the same switch for Rex, where each agent has a terminal of its own.
    #[test]
    fn a_started_agent_pops_up_only_when_the_switch_is_on() {
        // `stop`: pause during Rex attach preparation. What opened, sorted.
        let shown = |on: bool, started: (bool, &[String]), clients: &str, stop: bool| {
            let config = crate::mappings::Config {
                tmux_popup: on,
                ..Default::default()
            };
            let paused = std::cell::Cell::new(false);
            let opened = std::sync::Mutex::new(Vec::new());
            let mut tmux = |args: &[&str]| {
                assert_eq!(args[..3], ["list-clients", "-t", "=vibe"]);
                Ok((true, clients.to_owned()))
            };
            let mut attach = |name: &str| {
                paused.set(stop);
                match name {
                    "gone" => Err("ended".into()),
                    _ => Ok(strings(&["zrex", name])),
                }
            };
            let said = pop_up(
                &config,
                started,
                &|| paused.get(),
                &mut tmux,
                &mut attach,
                &|argv| {
                    opened.lock().unwrap().push(argv.join(" "));
                    Ok(())
                },
            );
            let mut opened = opened.into_inner().unwrap();
            opened.sort();
            (opened.join(", "), said.map_err(|e| e.to_string()))
        };
        let run = |on, started, clients| {
            let (opened, said) = shown(on, started, clients, false);
            said.unwrap();
            opened
        };
        let two = strings(&["tee", "bee"]);
        let vibe = "tmux attach-session -t =vibe";
        assert_eq!(run(false, (true, &two), ""), "");
        assert_eq!(run(true, (true, &[]), ""), vibe);
        let client = "/dev/pts/3"; // a terminal shows session vibe already
        assert_eq!(run(true, (true, &[]), client), "");
        assert_eq!(run(true, (false, &two), ""), "zrex bee, zrex tee");
        let all = format!("{vibe}, zrex bee, zrex tee");
        assert_eq!(run(true, (true, &two), ""), all);
        // One can't be shown: the others are.
        let some = strings(&["gone", "tee"]);
        let (opened, said) = shown(true, (false, &some), "", false);
        assert_eq!((&*opened, &*said.unwrap_err()), ("zrex tee", "gone: ended"));
        // Pause during preparation prevents that open and every later one.
        assert_eq!(shown(true, (true, &two), "", true), (vibe.into(), Ok(())));
        assert_eq!(
            shown(true, (false, &two), "", true),
            (String::new(), Ok(()))
        );
        let said = with_shown(Ok("sent to codex".into()), Err("no terminal".into()));
        assert_eq!(said.unwrap(), "sent to codex; not shown: no terminal");
    }

    #[test]
    fn a_popup_belongs_to_its_prompt_even_while_another_job_runs() {
        let (opened, opens) = mpsc::channel();
        let (began, other_began) = mpsc::channel();
        let other_began = std::sync::Mutex::new(other_began);
        let wait = Arc::new(AtomicBool::new(true));
        let other_waits = wait.clone();
        let epoch = Arc::new(AtomicU64::new(0));
        let focus = epoch.clone();
        let dispatcher = Dispatcher::build(
            epoch,
            move |action, _, cancelled, _| {
                let agent = action.agents()[0];
                if agent == "other" {
                    began.send(()).unwrap();
                    while other_waits.load(Ordering::Acquire) {
                        if cancelled() {
                            return Err("other prompt cancelled".into());
                        }
                        thread::sleep(Duration::from_millis(1));
                    }
                } else {
                    other_began
                        .lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(2))?;
                    started(Some(agent));
                }
                Ok(format!("sent to {agent}"))
            },
            move |(_, agents), _| {
                focus.fetch_add(1, Ordering::AcqRel);
                opened.send(agents.to_vec()).unwrap();
                Err("missing terminal".into())
            },
        );
        let prompt = |name: &str| Action::Prompt {
            target: Target::Agent(name.into()),
            file: "p".into(),
            enter: true,
        };
        dispatcher.submit(prompt("first"), None).unwrap();
        dispatcher.submit(prompt("other"), None).unwrap();
        let popup = opens.recv_timeout(Duration::from_secs(2));
        wait.store(false, Ordering::Release);
        assert_eq!(popup.unwrap(), ["first"]);
        let until = Instant::now() + Duration::from_secs(2);
        let mut notices = Vec::new();
        while notices.len() < 2 && Instant::now() < until {
            notices.extend(dispatcher.notice());
            thread::sleep(Duration::from_millis(1));
        }
        assert!(notices.iter().any(|(action, ok, said, _)| {
            *action == prompt("first")
                && *ok
                && said == "sent to first; not shown: missing terminal"
        }));
        assert!(notices.iter().any(|(action, ok, said, _)| {
            *action == prompt("other") && *ok && said == "sent to other"
        }));
    }

    #[test]
    fn popup_focus_keeps_named_sequences_but_pause_stops_the_next_popup() {
        let prompt = |agent: &str| Action::Prompt {
            file: "p".into(),
            target: Target::Agent(agent.into()),
            enter: true,
        };
        let sequence = |agent: &str| {
            Action::Sequence(vec![Step::Agent(agent.into()), Step::Do(prompt(agent))])
        };
        for pause in [false, true] {
            let epoch = Arc::new(AtomicU64::new(0));
            let focus = epoch.clone();
            let (opened, opens) = mpsc::channel();
            let (go, proceed) = mpsc::channel();
            let proceed = std::sync::Mutex::new(proceed);
            let dispatcher = Dispatcher::build(
                epoch,
                |action, _, _, _| {
                    started(Some(action.agents()[0]));
                    Ok("sent".into())
                },
                move |(_, agents), _| {
                    focus.fetch_add(1, Ordering::AcqRel);
                    opened.send(agents[0].clone()).unwrap();
                    if agents[0] == "first" {
                        proceed
                            .lock()
                            .unwrap()
                            .recv_timeout(Duration::from_secs(2))?;
                    }
                    Ok(())
                },
            );
            dispatcher.submit(sequence("first"), None).unwrap();
            dispatcher.submit(sequence("second"), None).unwrap();
            let first = opens.recv_timeout(Duration::from_secs(2)).unwrap();
            assert_eq!(first, "first");
            assert!(dispatcher.busy());
            if pause {
                dispatcher.cancel();
            }
            go.send(()).unwrap();
            let deadline = Instant::now() + Duration::from_secs(2);
            while !dispatcher.work.order.0.lock().unwrap().is_empty() {
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(1));
            }
            assert_eq!(
                opens.try_iter().collect::<Vec<_>>(),
                if pause { vec![] } else { vec!["second"] }
            );
        }
    }

    /// v9 ticket 188: under the login service both open this program in a terminal, What needs
    /// me? on its page. The terminal is a stand-in that keeps what it was given.
    #[test]
    fn the_login_service_opens_vibeconsole_and_what_needs_me_on_its_page() {
        let root = std::env::temp_dir().join(format!("vibeconsole-page-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let _stand_in = crate::StandIn::set(&root);
        fs::create_dir_all(root.join("bin")).unwrap();
        fs::create_dir_all(root.join("applications")).unwrap();
        let entry = "[Desktop Entry]\nType=Application\nName=Terminal\nExec=ptyxis\nX-ExecArg=--\nCategories=TerminalEmulator;\n";
        fs::write(root.join("applications/ptyxis.desktop"), entry).unwrap();
        let log = root.join("argv");
        // In a unit (CI, the service) systemd-run starts it: the same words come last.
        for program in ["ptyxis", "systemd-run"] {
            let keep = format!("printf '%s\\n' \"$@\" > {}\n", log.display());
            fs::write(root.join("bin").join(program), keep).unwrap();
        }
        let exe = std::env::current_exe().unwrap();
        for (action, page) in [
            (Action::OpenVibeConsole, None),
            (Action::WhatNeedsMe, Some("--needs-me")),
        ] {
            let said = perform(&action, None, &|| false, &|_| Ok(())).unwrap();
            assert!(
                said.starts_with("VibeConsole opened in a terminal"),
                "{said}"
            );
            let given = fs::read_to_string(&log).unwrap();
            let after = given
                .lines()
                .skip_while(|word| *word != exe.to_str().unwrap());
            assert_eq!(after.skip(1).collect::<Vec<_>>(), Vec::from_iter(page));
        }
        fs::remove_dir_all(root).unwrap();
    }

    /// v9 ticket 185: a prompt that starts its Rex agent, through a stand-in `rex` that keeps
    /// what it was told in `rex.log`; an opened terminal is written there too.
    #[test]
    fn a_rex_agent_a_prompt_starts_pops_up_once_after_it() {
        let root = std::env::temp_dir().join(format!("vibeconsole-rex-pop-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let _stand_in = crate::StandIn::set(&root);
        fs::create_dir_all(root.join("bin")).unwrap();
        // What Rex says is the agent: a program that carries its mark.
        let mut program = std::process::Command::new("sleep")
            .arg("60")
            .env("VIBECONSOLE_REX", "tee")
            .spawn()
            .unwrap();
        let script = r#"
            case "$*" in
            new*) touch ROOT/runs; echo new >> ROOT/rex.log ;;
            ls*) [ -e ROOT/runs ] && s='{"session_id":"session:1","label":"vibe-tee"}'
                echo "{\"sessions\":[$s]}" ;;
            *' ls -s '*) echo '{"blocks":[{"block_id":"block:1","creator_name":"com.superlogical.terminal"}]}' ;;
            *process) echo '{"child":{"pid":PID}}' ;;
            *program_status) echo '{"records":[]}' ;;
            *modes) echo '{"modes":[]}' ;;
            send*) echo prompt >> ROOT/rex.log ;;
            *) echo "$*" >> ROOT/rex.log ;;
            esac"#;
        let script = (script.replace("ROOT", root.to_str().unwrap()))
            .replace("PID", &program.id().to_string());
        fs::write(root.join("bin/rex"), script).unwrap();
        let scope = "while [ \"$1\" != -- ]; do shift; done; shift; p=$1; shift; exec sh ROOT/bin/$p \"$@\"";
        let scope = scope.replace("ROOT", root.to_str().unwrap());
        fs::write(root.join("bin/systemd-run"), scope).unwrap();
        let prompts = prompts_dir().unwrap();
        fs::create_dir_all(&prompts).unwrap();
        fs::write(prompts.join("hello"), "Hello there").unwrap();
        let mut agent = crate::mappings::Agent::new("tee", "claude", "tee").unwrap();
        agent.host = crate::mappings::Host::Rex;
        let path = crate::mappings::config_path().unwrap();
        let switch = |on: bool| {
            let config = crate::mappings::Config {
                agents: vec![agent.clone()],
                mappings: Vec::new(),
                tmux_popup: on,
                ..Default::default()
            };
            crate::mappings::save_config(&path, &config).unwrap();
        };
        let zrex = root.join("bin/zrex");
        fs::write(&zrex, "").unwrap();
        // As a worker runs it; the log, and what it said.
        let job = |action: &Action, goes: bool, cancel: bool| {
            let log = root.join("rex.log");
            let _ = fs::remove_file(&log);
            let epoch = Arc::new(AtomicU64::new(0));
            let paused = Arc::new(AtomicBool::new(false));
            let (pause, there) = (paused.clone(), root.clone());
            let opens = move |log: &Path| {
                let was = fs::read_to_string(log).unwrap_or_default();
                Ok(fs::write(log, was + "opened\n")?)
            };
            let (presses, pressed) = (opens, log.clone());
            let run = move |action: &Action, _: Option<&Path>, cancelled: &dyn Fn() -> bool, _| {
                let _stand_in = crate::StandIn::set(&there);
                let said = perform(action, None, cancelled, &|_| Ok(()));
                if goes {
                    crate::rex::go_to_by("tee", &|| false, &mut |_| presses(&pressed))?;
                }
                if cancel {
                    pause.store(true, Ordering::Release);
                }
                said
            };
            let (there, path, shows) = (root.clone(), path.clone(), log.clone());
            let show = move |started: (bool, &[String]), cancelled: &dyn Fn() -> bool| {
                let _stand_in = crate::StandIn::set(&there);
                let config = crate::mappings::read_config(&path)?;
                let stop = || paused.load(Ordering::Acquire) || cancelled();
                let attach = &mut |name: &str| crate::rex::attach_to(&config, name, &stop);
                // It finished before its terminal came.
                crate::status::write("tee", crate::status::AgentState::Finished).unwrap();
                pop_up(&config, started, &stop, &mut tmux_status, attach, &|argv| {
                    assert_eq!(argv[1..4], ["-S", "local", "attach"]);
                    opens(&shows)
                })
            };
            let dispatcher = Dispatcher::build(epoch, run, show);
            dispatcher.submit(action.clone(), None).unwrap();
            while !dispatcher.work.order.0.lock().unwrap().is_empty() {
                thread::sleep(Duration::from_millis(2));
            }
            let said = dispatcher.notice().map(|(_, _, said, _)| said);
            let log = fs::read_to_string(&log).unwrap_or_default();
            (
                log.split_whitespace().collect::<Vec<_>>().join(" "),
                said.unwrap_or_default(),
            )
        };
        let run = |action: &Action, cancel: bool| job(action, false, cancel);
        let ends = || fs::remove_file(root.join("runs")).unwrap();
        let prompt = Action::Prompt {
            file: "hello".into(),
            target: Target::Agent("tee".into()),
            enter: true,
        };
        let sent = "Prompt hello sent to tee in Rex";
        switch(false);
        assert_eq!(run(&prompt, false), ("new prompt".into(), sent.into()));
        ends();
        switch(true);
        let (log, said) = run(&prompt, false);
        assert_eq!(log, "new prompt opened");
        assert_eq!(said, sent);
        // Opening it is nobody looking.
        let state = crate::status::read("tee");
        assert_eq!(state, crate::status::AgentState::Finished);
        assert_eq!(run(&prompt, false).0, "prompt", "it runs already");
        // A sequence that starts it.
        ends();
        let start = Step::Agent("tee".into());
        let start = Action::Sequence(vec![start]);
        assert_eq!(run(&start, false).0, "new opened");
        // The user went to it before the job was done: that is the one terminal.
        ends();
        assert_eq!(job(&start, true, false).0, "new opened");
        // Paused since: no terminal opens late.
        ends();
        assert_eq!(run(&prompt, true).0, "new prompt");
        // One that fails takes back only its own: another job started it before.
        ends();
        let runs = root.join("runs");
        started(Some("tee"));
        STARTED.with_borrow_mut(|(job, _)| *job = 1);
        perform(&start, None, &|| runs.exists(), &|_| Ok(())).unwrap_err();
        let left = held(|_, held| std::mem::take(held));
        assert_eq!(left.iter().map(|s| s.job).collect::<Vec<_>>(), [0]);
        // Without zrex the agent has its prompt all the same.
        ends();
        fs::remove_file(&zrex).unwrap();
        let (log, said) = run(&prompt, false);
        assert_eq!(log, "new prompt");
        let why = crate::rex::NO_ZREX;
        assert_eq!(said, format!("{sent}; not shown: tee: {why}"));
        program.kill().unwrap();
        program.wait().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    /// v9 ticket 158: each job says how it ended, by its own number: what went out, also when a
    /// later step failed or a cancel came after, and nothing for one that failed or never ran.
    #[test]
    fn an_ended_job_says_whether_its_prompt_went_out() {
        let prompt = |file: &str| Action::Prompt {
            file: file.into(),
            target: Target::Agent("claude".into()),
            enter: true,
        };
        let now = std::time::SystemTime::now;
        let began = now();
        let dispatcher = Dispatcher::with(|action, _, cancelled| {
            let file = action.prompt_files()[0];
            if file == "half" || file == "late" {
                let to = ("claude".to_owned(), std::time::SystemTime::now());
                DELIVERED.with_borrow_mut(|went| went.push(to));
            }
            if file == "late" {
                while !cancelled() {
                    thread::sleep(Duration::from_millis(2));
                }
            }
            match file {
                "whole" => Ok("sent".into()),
                _ => Err("no".into()),
            }
        });
        let ended = |file: &str, cancel: bool| {
            let job = dispatcher.submit_job(prompt(file)).unwrap().unwrap();
            if cancel {
                while !dispatcher.busy() {
                    thread::sleep(Duration::from_millis(2));
                }
                dispatcher.cancel();
            }
            let until = Instant::now() + Duration::from_secs(5);
            loop {
                if let [ended] = &dispatcher.ended()[..] {
                    assert_eq!(ended.job, job);
                    return ended.sent_to("claude").map(|at| at >= began && at <= now());
                }
                assert!(Instant::now() < until, "{file}: never ended");
                thread::sleep(Duration::from_millis(2));
            }
        };
        assert_eq!(ended("whole", false), Some(true));
        assert_eq!(ended("half", false), Some(true));
        assert_eq!(ended("failed", false), None);
        assert_eq!(ended("late", true), Some(true));
        // Queued behind another when it is cancelled: it never runs.
        dispatcher.submit(prompt("late"), None).unwrap();
        while !dispatcher.busy() {
            thread::sleep(Duration::from_millis(2));
        }
        let job = dispatcher.submit_job(prompt("whole")).unwrap().unwrap();
        dispatcher.cancel();
        let mut all = Vec::new();
        let until = Instant::now() + Duration::from_secs(5);
        while all.len() < 2 {
            assert!(Instant::now() < until, "never ended");
            all.extend(dispatcher.ended());
            thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(all[1].job, job);
        assert_eq!(all[1].sent_to("claude"), None);
    }

    #[test]
    fn ensure_agent_says_what_it_did_and_where() {
        let config = crate::mappings::Config::default();
        let agent = config
            .agents
            .iter()
            .find(|a| a.name == "codex")
            .unwrap()
            .clone();
        let out = |ok: bool, stdout: &str, stderr: &str| std::process::Output {
            status: std::process::ExitStatus::from_raw(if ok { 0 } else { 256 }),
            stdout: stdout.into(),
            stderr: stderr.into(),
        };
        let run = |session: bool, windows: &str, start_ok: bool| {
            let mut calls = Vec::<Vec<String>>::new();
            let mut waited = 0;
            let result = ensure_agent(
                &config,
                &agent,
                &mut |args: &[&str]| {
                    calls.push(args.iter().map(|a| a.to_string()).collect());
                    Ok(match args[0] {
                        "has-session" => out(session, "", ""),
                        "list-windows" => out(true, windows, ""),
                        _ => out(start_ok, "", "no server running on /tmp/tmux-1000/default"),
                    })
                },
                &mut || {
                    waited += 1;
                    Ok(())
                },
            );
            (
                result
                    .map(|(w, id, started)| ensure_report("codex", &Reached::Tmux(w, id, started))),
                calls,
                waited,
            )
        };
        let (said, calls, waited) = run(true, "@1\tclaude\n", true);
        assert_eq!(
            said.unwrap(),
            "started codex in tmux window vibe:codex (Live › Go to shows it)"
        );
        assert_eq!(calls[2][..3], ["new-window", "-t", "=vibe:"]);
        assert_eq!(calls[2][6..8], ["-n", "codex"]);
        assert_eq!(
            calls[2].last().unwrap(),
            &agent.launch,
            "the launch is one argument"
        );
        assert_eq!(waited, 1);
        let (said, calls, waited) = run(false, "", true);
        assert!(said.unwrap().starts_with("started codex"));
        assert_eq!(calls[1][0], "new-session");
        assert_eq!(waited, 1);
        let (said, calls, waited) = run(true, "@1\tclaude\n@2\tcodex\n", true);
        assert_eq!(
            said.unwrap(),
            "codex already running in tmux window vibe:codex"
        );
        assert_eq!((calls.len(), waited), (2, 0), "nothing started, no wait");
        let (said, _, waited) = run(true, "@1\tclaude\n", false);
        let error = said.unwrap_err().to_string();
        assert_eq!(
            error,
            "tmux new-window: no server running on /tmp/tmux-1000/default"
        );
        assert_eq!(waited, 0);
        // In a sequence, the step's failure is named with the step.
        let failed = run_sequence(&[Step::Agent("codex".into())], &|| false, |_| {
            Err(error.clone().into())
        })
        .unwrap_err()
        .to_string();
        assert_eq!(
            failed,
            "step 1 (Ensure agent codex is running) failed: tmux new-window: no server running on /tmp/tmux-1000/default"
        );
        assert_eq!(
            ensure_report("orca-claude", &Reached::Orca("t1".into())),
            "orca-claude ready in Orca (terminal t1)"
        );
        // v7.9 ticket 141
        assert_eq!(
            ensure_report("cx", &Reached::AppServer("t-9".into(), true)),
            "started cx (app-server, thread t-9)"
        );
        assert_eq!(
            ensure_report("cx", &Reached::AppServer("t-9".into(), false)),
            "cx already running (app-server, thread t-9)"
        );
    }

    /// v9 ticket 191: a session of `vibe` that added itself is the agent VibeConsole finds: its row
    /// runs, and a prompt goes to its window and starts none.
    #[test]
    fn a_tmux_session_that_added_itself_gets_the_prompts() {
        let me = crate::status::Me {
            kind: "claude",
            place: Some(Ok(crate::own_terminal::Place {
                host: crate::mappings::Host::Tmux,
                window: "api".into(),
                warning: None,
            })),
            folder: Some("/".into()),
            ..Default::default()
        };
        let none = crate::mappings::Config {
            agents: vec![],
            ..crate::mappings::Config::default()
        };
        let plan = crate::agent_change::add_self(&none, &me, None, || None).unwrap();
        let agent = &plan.next.agents[0];
        let calls = std::cell::RefCell::new(Vec::<String>::new());
        let mut tmux = |args: &[&str]| -> Result<(bool, String)> {
            calls.borrow_mut().push(args.join(" "));
            Ok((
                true,
                match args[0] {
                    "list-windows" => "@1\tclaude\n@2\tapi".into(),
                    "list-panes" => "0".into(),
                    _ => String::new(),
                },
            ))
        };
        assert_eq!(window_alive_by(&agent.window, &mut tmux), Some(true));
        let mut run = |args: &[&str]| {
            let (_, said) = tmux(args)?;
            Ok(std::process::Output {
                status: std::process::ExitStatus::from_raw(0),
                stdout: said.into(),
                stderr: Vec::new(),
            })
        };
        let (window, id, _) = ensure_agent(&plan.next, agent, &mut run, &mut || Ok(())).unwrap();
        prompt_into_window("/tmp/p", &window, id.as_deref(), true, &|| false, &mut tmux).unwrap();
        let calls = calls.into_inner();
        assert!(calls.iter().all(|c| !c.starts_with("new-")), "{calls:?}");
        assert_eq!(calls.last().unwrap(), "send-keys -t @2 Enter");
    }
    /// v7.9 ticket 221: a prompt to a tmux agent lists the `vibe` windows once: the `@N` id
    /// found while making sure the agent runs (or the id tmux prints for a window started
    /// now) is the one the prompt pastes into. `a.b` matches by its exact name, never as
    /// window.pane; two windows of that name get nothing.
    #[test]
    fn a_tmux_prompt_lists_the_windows_once() {
        let config = crate::mappings::Config::default();
        let mut agent = (config.agents.iter())
            .find(|a| a.name == "codex")
            .unwrap()
            .clone();
        agent.window = "a.b".into();
        let calls = std::cell::RefCell::new(Vec::<String>::new());
        let run = |session: bool, windows: &str| {
            calls.borrow_mut().clear();
            let (window, id, _) = ensure_agent(
                &config,
                &agent,
                &mut |args: &[&str]| {
                    calls.borrow_mut().push(args.join(" "));
                    Ok(std::process::Output {
                        status: std::process::ExitStatus::from_raw(
                            if args[0] == "has-session" && !session {
                                256
                            } else {
                                0
                            },
                        ),
                        stdout: match args[0] {
                            "list-windows" => windows,
                            "has-session" => "",
                            _ => "@9\n",
                        }
                        .into(),
                        stderr: Vec::new(),
                    })
                },
                &mut || Ok(()),
            )
            .unwrap();
            let sent = prompt_into_window(
                "/tmp/p",
                &window,
                id.as_deref(),
                true,
                &|| false,
                &mut |args| {
                    calls.borrow_mut().push(args.join(" "));
                    Ok((true, String::new()))
                },
            );
            (sent, calls.borrow().clone())
        };
        let pasted = |id: &str| {
            [
                "load-buffer -b vibeconsole-prompt /tmp/p".to_string(),
                format!("paste-buffer -d -p -b vibeconsole-prompt -t {id}"),
                format!("send-keys -t {id} Enter"),
            ]
        };
        let listing = "list-windows -t =vibe -F #{window_id}\t#{window_name}";
        // Running: one listing, then load, paste and Enter into its id.
        let (sent, calls) = run(true, "@1\ta\n@2\t2\n@7\ta.b\n");
        sent.unwrap();
        assert_eq!(calls[..2], ["has-session -t =vibe", listing]);
        assert_eq!(calls[2..], pasted("@7"));
        // Started now in the session: the id `new-window -P` prints; no second listing.
        let (sent, calls) = run(true, "@1\ta\n");
        sent.unwrap();
        assert!(calls[2].starts_with("new-window -t =vibe: -P -F #{window_id} -n a.b"));
        assert_eq!(calls[3..], pasted("@9"));
        // Started with the session: the id `new-session -P` prints.
        let (sent, calls) = run(false, "");
        sent.unwrap();
        assert!(calls[1].starts_with("new-session -d -s vibe -P -F #{window_id} -n a.b"));
        assert_eq!(calls[2..], pasted("@9"));
        assert_eq!(
            calls
                .iter()
                .filter(|c| c.starts_with("list-windows"))
                .count(),
            0
        );
        // Two windows named `a.b`: neither is picked, nothing started or pasted.
        let (sent, calls) = run(true, "@2\ta.b\n@7\ta.b\n");
        assert_eq!(
            sent.unwrap_err().to_string(),
            "tmux: agent window a.b isn't in session vibe"
        );
        assert_eq!(calls, ["has-session -t =vibe", listing]);
    }
}

#[cfg(test)]
mod write_atomic_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    fn payload(writer: usize) -> String {
        format!("W{writer:02}-")
            + &char::from(b'A' + writer as u8).to_string().repeat(20_000)
            + "\n"
    }

    /// Overlapping writers of one path never publish mixed, partial or unreadable text, and
    /// a staging file is this user's alone (0600).
    #[test]
    fn concurrent_atomic_writes_never_publish_mixed_or_partial_files() {
        let dir =
            std::env::temp_dir().join(format!("vibeconsole-write-atomic-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("agent-demo");
        let payloads: Vec<String> = (0..8).map(payload).collect();
        let finished = AtomicUsize::new(0);
        let saw_temp = AtomicBool::new(false);
        let bad = std::sync::Mutex::new(None::<String>);

        std::thread::scope(|scope| {
            for (writer, text) in payloads.iter().enumerate() {
                let path = path.clone();
                let finished = &finished;
                scope.spawn(move || {
                    for _ in 0..80 {
                        write_atomic(&path, text).unwrap_or_else(|e| {
                            panic!("writer {writer}: {e}");
                        });
                    }
                    finished.fetch_add(1, Ordering::Relaxed);
                });
            }
            let path = path.clone();
            let dir = dir.clone();
            let payloads = payloads.clone();
            let finished = &finished;
            let saw_temp = &saw_temp;
            let bad = &bad;
            scope.spawn(move || {
                while finished.load(Ordering::Relaxed) < 8 {
                    if let Ok(text) = fs::read_to_string(&path)
                        && !text.is_empty()
                        && !payloads.iter().any(|payload| payload == &text)
                    {
                        *bad.lock().unwrap() = Some(format!(
                            "published {} bytes starting {:?}",
                            text.len(),
                            text.chars().take(24).collect::<String>()
                        ));
                        return;
                    }
                    if let Ok(entries) = fs::read_dir(&dir) {
                        for entry in entries.flatten() {
                            let name = entry.file_name();
                            if !name.to_string_lossy().contains(".vibeconsole-tmp") {
                                continue;
                            }
                            saw_temp.store(true, Ordering::Relaxed);
                            if let Ok(meta) = entry.metadata() {
                                let mode = meta.permissions().mode() & 0o777;
                                if mode & 0o077 != 0 {
                                    *bad.lock().unwrap() = Some(format!(
                                        "staging file {} has mode {mode:o}",
                                        entry.path().display()
                                    ));
                                    return;
                                }
                            }
                        }
                    }
                }
            });
        });

        if let Some(why) = bad.lock().unwrap().clone() {
            panic!("{why}");
        }
        let published = fs::read_to_string(&path).unwrap();
        assert!(
            payloads.iter().any(|payload| payload == &published),
            "final file is mixed or partial ({} bytes)",
            published.len()
        );
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name())
            .filter(|name| name.to_string_lossy().contains(".vibeconsole-tmp"))
            .collect();
        assert!(leftovers.is_empty(), "staging files left: {leftovers:?}");
        assert!(
            saw_temp.load(Ordering::Relaxed),
            "the reader never saw a staging file, so its mode was not checked"
        );
        fs::remove_dir_all(dir).unwrap();
    }
}

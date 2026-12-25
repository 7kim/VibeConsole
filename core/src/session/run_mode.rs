//! What the session is doing ([`RunMode`]), why it changed ([`ModeCause`]) and what is open over
//! the run ([`Modes`]). The gate every change goes through is the shell's: it holds the keys,
//! lights and ports a change lets go.

use super::pause::PauseCause;
use crate::{Result, keyboard::Output, mappings};
use std::fmt;

/// What the session is doing, as the journal and `doctor` name it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum RunMode {
    /// Waiting for the Akai's program; nothing runs yet.
    #[default]
    Starting,
    Running,
    /// `cause`: None before the first Run.
    Paused {
        cause: Option<PauseCause>,
    },
    /// `/configure` or a command's menus: mapped controls still fire (v7 ticket 112).
    Configuring,
    /// A screen that captures each press; nothing fires.
    Detecting,
    /// Presses are only listed: no key is sent and nothing starts.
    Practicing,
    /// The MIDI device was lost and is waited for.
    Reconnecting,
    Quitting,
}
impl fmt::Display for RunMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Paused { cause: None } => "paused",
            Self::Paused { cause: Some(cause) } => return write!(f, "paused ({cause})"),
            Self::Configuring => "configuring",
            Self::Detecting => "detecting",
            Self::Practicing => "practicing",
            Self::Reconnecting => "reconnecting",
            Self::Quitting => "quitting",
        })
    }
}

/// v9 ticket 125: the screens a cause names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Configure,
    Detect,
    Practice,
    Learn,
    Recording,
    Text,
    HardPress,
    Pin,
    ButtonDevice,
    ProgSelect,
    XboxProgSelect,
    ProgramName,
    XboxProgramName,
    FeedbackIdle,
    FeedbackCheck,
    Agents,
    History,
    DonePrompt,
    Skill,
    Settings,
}
impl fmt::Display for Page {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Configure => "/configure",
            Self::Detect => "/detect",
            Self::Practice => "/practice",
            Self::Learn => "Learn",
            Self::Recording => "shortcut recording",
            Self::Text => "a text page",
            Self::HardPress => "Hard-press level",
            Self::Pin => "the PIN page",
            Self::ButtonDevice => "Add a button device",
            Self::ProgSelect => "/prog-select",
            Self::XboxProgSelect => "/prog-select (Xbox)",
            Self::ProgramName => "/program-name",
            Self::XboxProgramName => "/program-name (Xbox)",
            Self::FeedbackIdle => "/feedback-idle",
            Self::FeedbackCheck => "/feedback-check",
            Self::Agents => "Agents",
            Self::History => "undo or history",
            Self::DonePrompt => "a done prompt",
            Self::Skill => "a skill",
            Self::Settings => "a settings row",
        })
    }
}

/// v9 ticket 125: why the mode changed, or why a gate let go in the same one. Like
/// [`PauseCause`], a closed list: no text from a config, a prompt or a window title.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModeCause {
    Started,
    Resumed,
    ComboResumed,
    FlowReady,
    Unlocked,
    /// The pause names its own cause ([`PauseCause`]).
    Paused,
    /// None: no single stored program matches.
    ProgramDetected(Option<mappings::Context>),
    ProgramChosen(mappings::Context),
    ProgramChanged,
    XboxProgram(u8),
    ProgramWatchFailed,
    WithoutProgram,
    DeviceLost,
    DeviceBack,
    Opened(Page),
    Closed(Page),
    Quit,
    Crashed,
    // These let keys go and keep the mode.
    ReleaseAll,
    MenuButtons,
    ButtonDevices,
    XboxController,
    XboxDriver,
    TellAgent,
    AnswerMode,
    Saved,
    Reloaded,
    Editor,
}
impl ModeCause {
    /// A program or device change gets its line even when the mode stays and nothing was let go.
    pub fn always(self) -> bool {
        matches!(
            self,
            Self::ProgramDetected(_)
                | Self::ProgramChosen(_)
                | Self::ProgramChanged
                | Self::XboxProgram(_)
                | Self::DeviceLost
                | Self::DeviceBack
        )
    }
}
impl fmt::Display for ModeCause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Started => "VibeConsole started",
            Self::Resumed => "Resume",
            Self::ComboResumed => "View + Menu",
            Self::FlowReady => "Flow is ready",
            Self::Unlocked => "the screen was unlocked",
            Self::Paused => "paused",
            Self::ProgramDetected(None) => "no single stored program matches the Akai",
            Self::ProgramDetected(Some(context)) => {
                return write!(f, "{} detected", mappings::program_label(*context));
            }
            Self::ProgramChosen(context) => {
                return write!(f, "{} chosen", mappings::program_label(*context));
            }
            Self::ProgramChanged => "the Akai's program changed",
            Self::XboxProgram(program) => return write!(f, "Xbox program {program} chosen"),
            Self::ProgramWatchFailed => "the Akai's program can't be read",
            Self::WithoutProgram => "Xbox, keys and button devices run without a verified program",
            Self::DeviceLost => "the MIDI device was lost",
            Self::DeviceBack => "the MIDI device is back",
            Self::Opened(page) => return write!(f, "{page} opened"),
            Self::Closed(page) => return write!(f, "{page} closed"),
            Self::Quit => "quit",
            Self::Crashed => "crash",
            Self::ReleaseAll => "Release all",
            Self::MenuButtons => "VibeConsole's window came to the front or left it",
            Self::ButtonDevices => "a button device or picked key was taken or given back",
            Self::XboxController => "the Xbox controller connected or disconnected",
            Self::XboxDriver => "the Xbox driver was switched",
            Self::TellAgent => "Tell an agent",
            Self::AnswerMode => "answer mode",
            Self::Saved => "assignments saved",
            Self::Reloaded => "Reload from disk",
            Self::Editor => "the editor opened",
        })
    }
}

/// What the session is doing and wants to do: what to resume to, whether output is let through,
/// and the screens open over the run. What decides whether output runs is read here and changed
/// only by the functions below (v9 ticket 148). A new mode needs the proof that the held keys
/// were let go:
///
/// ```
/// use vibeconsole_core::session::run_mode::{Modes, RunMode};
/// let mut modes = Modes::started();
/// let mut keyboard = None; // no output opened yet
/// let (released, result) = modes.let_go(&mut keyboard);
/// modes.enter(&RunMode::Quitting, released, result.is_ok());
/// assert_eq!(modes.mode(false), RunMode::Quitting);
/// ```
/// Without it, or with one made up, it doesn't compile:
/// ```compile_fail,E0061
/// use vibeconsole_core::session::run_mode::{Modes, RunMode};
/// let mut modes = Modes::started();
/// modes.enter(&RunMode::Quitting, true);
/// ```
/// ```compile_fail,E0423
/// use vibeconsole_core::session::run_mode::{Modes, Released, RunMode};
/// let mut modes = Modes::started();
/// modes.enter(&RunMode::Quitting, Released(()), true);
/// ```
/// Nor does one proof used twice, or a field set from outside:
/// ```compile_fail,E0382
/// use vibeconsole_core::session::run_mode::{Modes, RunMode};
/// let mut modes = Modes::started();
/// let (released, _) = modes.let_go(&mut None);
/// modes.enter(&RunMode::Detecting, released, true);
/// modes.enter(&RunMode::Quitting, released, true);
/// ```
/// ```compile_fail,E0616
/// use vibeconsole_core::session::run_mode::Modes;
/// Modes::started().suspended = false;
/// ```
/// ```compile_fail,E0616
/// use vibeconsole_core::session::run_mode::Modes;
/// Modes::started().wanted_run = false;
/// ```
pub struct Modes {
    /// Run is wanted: a pause ends it, a lost device doesn't.
    wanted_run: bool,
    /// Nothing fires: a transition let everything go and nothing has resumed since.
    suspended: bool,
    /// v7.7 ticket 204: why output was last paused (a key, a click, an event; never prompt text).
    pause_cause: Option<PauseCause>,
    /// The Akai's program is the one its mappings are for.
    context_verified: bool,
    /// v7.9 ticket 211: the MIDI input was lost and a reconnect is pending; cleared once open.
    pub midi_lost: bool,
    configuring: bool,
    /// Over `configuring` when Learn opens from Configure.
    detecting: bool,
    practicing: bool,
    quitting: bool,
    /// v7 ticket 144: a screen that holds the Akai's own port (a program query, a rename, a
    /// hardware check) is open: only the Xbox controller fires there.
    akai_owned: bool,
    /// Configure stays silent: piano mappings need Run's confirmation.
    silent: bool,
    /// The Akai's program changed in a menu and isn't detected again yet.
    pending: bool,
    /// The mode last written to the journal, and what the gates since then let go.
    journaled: RunMode,
    /// Why the next line is written; kept till then, as the mode may settle later in the tick.
    why: Option<ModeCause>,
    /// Held keys let go and MIDI messages dropped since the last journal line.
    pub released: usize,
    pub drained: usize,
}
/// The held keys were let go: only [`Modes::let_go`] makes one, and one opens one mode.
pub struct Released(());

impl Modes {
    /// A session that just started.
    pub fn started() -> Self {
        Self {
            wanted_run: false,
            suspended: false,
            pause_cause: None,
            context_verified: true,
            midi_lost: false,
            configuring: false,
            detecting: false,
            practicing: false,
            quitting: false,
            akai_owned: false,
            silent: false,
            pending: false,
            journaled: RunMode::Starting,
            why: Some(ModeCause::Started),
            released: 0,
            drained: 0,
        }
    }
    /// What the session is doing now; `testing`: Detect's speed test captures each press.
    pub fn mode(&self, testing: bool) -> RunMode {
        if self.quitting {
            RunMode::Quitting
        } else if self.detecting || testing {
            RunMode::Detecting
        } else if !self.wanted_run {
            RunMode::Paused {
                cause: self.pause_cause.clone(),
            }
        } else if self.practicing {
            RunMode::Practicing
        } else if self.configuring {
            RunMode::Configuring
        } else if self.midi_lost {
            RunMode::Reconnecting
        } else if self.suspended && !self.context_verified {
            RunMode::Starting
        } else {
            RunMode::Running
        }
    }
    /// The run in words for the status line; `connecting`: MIDI isn't ready yet.
    pub fn label(&self, connecting: bool) -> String {
        if !self.wanted_run {
            // v7.7 ticket 204: with its cause.
            match &self.pause_cause {
                None => "PAUSED".into(),
                Some(cause) => format!("PAUSED ({cause})"),
            }
        } else if !self.context_verified {
            "RUNNING (detecting program; actions inactive)".into()
        } else if self.suspended {
            "RUNNING (menu open; actions suspended)".into()
        } else if connecting {
            "RUNNING (waiting for MIDI/readiness)".into()
        } else {
            "RUNNING".into()
        }
    }
    /// Nothing fires from here on, and every held key is let go; an output that can't is closed.
    pub fn let_go(&mut self, output: &mut Option<Output>) -> (Released, Result<()>) {
        self.suspended = true;
        let result = output.as_mut().map_or(Ok(()), Output::pause);
        if result.is_err() {
            *output = None;
        }
        (Released(()), result)
    }
    /// The gate let everything go (`clean`: with no error): `to`'s screen opens, or the screens
    /// over the run close. True: the mode is settled, so its journal line is due. The shell also
    /// cancelled what waited, restored its feedback and drained the queued MIDI.
    pub fn enter(&mut self, to: &RunMode, _: Released, clean: bool) -> bool {
        match to {
            RunMode::Paused { cause } => {
                self.pause_cause.clone_from(cause);
                self.wanted_run = false;
            }
            RunMode::Quitting => self.quitting = true,
            // A screen opens only once everything was let go.
            RunMode::Configuring | RunMode::Detecting | RunMode::Practicing if !clean => {}
            RunMode::Configuring => {
                self.configuring = true;
                self.practicing = false;
                self.silent = false;
                self.detecting = false;
            }
            RunMode::Detecting => self.detecting = true,
            RunMode::Practicing => {
                self.practicing = true;
                self.wanted_run = true;
            }
            // The screens over the run close; whether it runs is `wanted_run`'s.
            RunMode::Starting | RunMode::Running | RunMode::Reconnecting => {
                self.configuring = false;
                self.detecting = false;
                self.practicing = false;
                self.akai_owned = false;
                return false; // journaled by the tick, once it's known what runs
            }
        }
        true
    }
    /// Run is wanted; nothing fires before [`Self::fire`].
    pub fn want_run(&mut self) {
        self.wanted_run = true;
    }
    pub fn wanted_run(&self) -> bool {
        self.wanted_run
    }
    /// Output runs again: the keyboard has the mappings of now.
    pub fn fire(&mut self) {
        self.suspended = false;
    }
    pub fn suspended(&self) -> bool {
        self.suspended
    }
    /// The run ends right after the gate, which kept its mode: only while nothing fires.
    pub fn stay_paused(&mut self, cause: PauseCause) {
        debug_assert!(self.suspended, "a pause while output runs is a transition");
        if self.suspended {
            self.wanted_run = false;
            self.pause_cause = Some(cause);
        }
    }
    /// Another cause for the pause it is in.
    pub fn name_pause(&mut self, cause: PauseCause) {
        self.pause_cause = Some(cause);
    }
    pub fn pause_cause(&self) -> Option<&PauseCause> {
        self.pause_cause.as_ref()
    }
    /// Whether the Akai's program is the one its mappings are for.
    pub fn verify_context(&mut self, verified: bool) {
        self.context_verified = verified;
    }
    pub fn context_verified(&self) -> bool {
        self.context_verified
    }
    /// Mapped controls fire in a menu.
    pub fn configuring(&self) -> bool {
        self.configuring && !self.silent
    }
    /// A menu is open over the run, silent or not.
    pub fn in_menu(&self) -> bool {
        self.configuring
    }
    pub fn detecting(&self) -> bool {
        self.detecting
    }
    pub fn practicing(&self) -> bool {
        self.practicing
    }
    pub fn akai_owned(&self) -> bool {
        self.akai_owned
    }
    /// The screen just opened holds the Akai's port, or not: only while nothing fires.
    pub fn own_akai(&mut self, owned: bool) {
        debug_assert!(self.suspended, "the Akai changes hands in a transition");
        if self.suspended {
            self.akai_owned = owned;
        }
    }
    pub fn stay_silent(&mut self) {
        self.silent = true;
    }
    /// The Akai's program may change here without closing the screen.
    pub fn follows_programs(&self) -> bool {
        (self.configuring || self.practicing) && !self.akai_owned
    }
    pub fn program_changing(&mut self) {
        self.pending = self.follows_programs();
    }
    pub fn program_detected(&mut self) {
        (self.pending, self.silent) = (false, false);
    }
    pub fn program_pending(&self) -> bool {
        self.pending && self.follows_programs()
    }
    /// Run after a menu goes on for that menu's reason; else the user chose Resume.
    pub fn why_or_resumed(&self) -> ModeCause {
        self.why.unwrap_or(ModeCause::Resumed)
    }
    /// `why` is the next line's cause; returns the one it replaces when that one was due a line
    /// of its own (a program or device change).
    pub fn because(&mut self, why: ModeCause) -> Option<ModeCause> {
        (self.why.replace(why)).filter(|waiting| waiting.always() && *waiting != why)
    }
    /// As [`Self::because`], unless a cause already waits for its line: what follows from it
    /// never hides it.
    pub fn else_because(&mut self, why: ModeCause) {
        self.why.get_or_insert(why);
    }
    pub fn take_why(&mut self) -> Option<ModeCause> {
        self.why.take()
    }
    /// The journal's words for a change to `to`; None: nothing changed or was let go.
    pub fn change(&mut self, to: RunMode, why: Option<ModeCause>) -> Option<String> {
        let same = to == self.journaled;
        if same && self.released + self.drained == 0 && !why.is_some_and(ModeCause::always) {
            return None;
        }
        let why = match (&to, why) {
            (RunMode::Paused { .. }, Some(ModeCause::Paused)) => String::new(), // it says why
            (_, why) => why.map(|why| format!(" ({why})")).unwrap_or_default(),
        };
        let from = std::mem::replace(&mut self.journaled, to.clone());
        let (released, drained) = (
            std::mem::take(&mut self.released),
            std::mem::take(&mut self.drained),
        );
        Some(format!(
            "{from} → {to}{why} | keys released: {released} | MIDI messages dropped: {drained}"
        ))
    }
}
/// Scripted tests put a session in a mode without its shell.
#[cfg(feature = "fakes")]
impl Modes {
    pub fn fake_enter(&mut self, to: &RunMode) {
        self.enter(to, Released(()), true);
    }
    pub fn fake_wanted(&mut self, wanted: bool) {
        self.wanted_run = wanted;
    }
    pub fn fake_suspended(&mut self, suspended: bool) {
        self.suspended = suspended;
    }
    pub fn fake_pause_cause(&mut self, cause: Option<PauseCause>) {
        self.pause_cause = cause;
    }
}

//! Agent status: `vibeconsole agent-status` writes one small file per agent; the session reads them.
use crate::Result;
use crate::config::place::at;
use crate::feedback::Settings;
use crate::own_terminal::{Here, Place};
use crate::system::process;
use std::path::{Path, PathBuf};

/// An agent's state. Files, hook JSON and the command line carry it as its word (`as_str`,
/// read back with `FromStr`); code passes the enum, so every `match` on it is checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AgentState {
    Idle,
    Thinking,
    NeedsInput,
    Finished,
    NeedsDecision,
    /// v7.9 ticket 02: no state file since boot. Read only, never written; lights treat it
    /// as idle.
    NotRunning,
    /// An Orca-hosted agent whose live pane is in another folder.
    OtherFolder,
    /// v9 ticket 102: an Orca agent whose chosen session is no longer live.
    SessionEnded,
    /// v9 ticket 103: an Orca bot that is paused in Orca.
    Paused,
    /// v9 ticket 103: an Orca bot Orca no longer has.
    Gone,
    /// Nobody can say: Orca gave no word VibeConsole knows, or the last report is old and
    /// nothing confirms it (v9 ticket 13).
    StatusUnknown,
}

impl AgentState {
    /// Every state, in declaration order.
    pub const ALL: [AgentState; 11] = [
        Self::Idle,
        Self::Thinking,
        Self::NeedsInput,
        Self::Finished,
        Self::NeedsDecision,
        Self::NotRunning,
        Self::OtherFolder,
        Self::SessionEnded,
        Self::Paused,
        Self::Gone,
        Self::StatusUnknown,
    ];

    /// The word saved in state files and session files, and taken by `agent-status`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Thinking => "thinking",
            Self::NeedsInput => "needs-input",
            Self::Finished => "finished",
            Self::NeedsDecision => "needs-decision",
            Self::NotRunning => "not-running",
            Self::OtherFolder => "other-folder",
            Self::SessionEnded => "session-ended",
            Self::Paused => "paused",
            Self::Gone => "gone",
            Self::StatusUnknown => "status-unknown",
        }
    }

    /// The state as a word on screen, never colour alone (v7.7 spec, 1 Live).
    pub const fn label(self) -> &'static str {
        match self {
            Self::NeedsInput => "NEEDS INPUT",
            Self::NeedsDecision => "DECISION",
            Self::Thinking => "WORKING",
            Self::Finished => "FINISHED",
            Self::NotRunning => "NOT RUNNING",
            Self::OtherFolder => "OTHER FOLDER",
            Self::SessionEnded => "SESSION ENDED",
            Self::Paused => "PAUSED",
            Self::Gone => "GONE",
            Self::StatusUnknown => "STATUS UNKNOWN",
            Self::Idle => "IDLE",
        }
    }

    /// Its place in `BUSY` (lower is more urgent); None for a state that isn't busy.
    pub fn urgency(self) -> Option<usize> {
        BUSY.iter().position(|s| *s == self)
    }

    /// One of the four busy states the status lights show.
    pub fn is_busy(self) -> bool {
        self.urgency().is_some()
    }

    /// The agent waits on the user: it needs input or a decision.
    pub const fn asks(self) -> bool {
        matches!(self, Self::NeedsInput | Self::NeedsDecision)
    }
}

impl std::fmt::Display for AgentState {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The inverse of `as_str`: exactly those words, nothing else.
impl std::str::FromStr for AgentState {
    type Err = String;
    fn from_str(word: &str) -> std::result::Result<Self, String> {
        Self::ALL
            .into_iter()
            .find(|state| state.as_str() == word)
            .ok_or_else(|| format!("unknown agent state {word:?}"))
    }
}

/// The states an agent may report and a state file may hold.
pub const STATES: [AgentState; 5] = [
    AgentState::Idle,
    AgentState::Thinking,
    AgentState::NeedsInput,
    AgentState::Finished,
    AgentState::NeedsDecision,
];

/// A reported state word (`agent-status`, a session hook): one of `STATES`, with the hooks'
/// `ended` (SessionEnd: nothing waits on the agent any more) read as idle.
pub fn reported(word: &str) -> Result<AgentState> {
    let word = if word == "ended" { "idle" } else { word };
    (word.parse().ok())
        .filter(|state| STATES.contains(state))
        .ok_or_else(|| unknown_state(word).into())
}
fn unknown_state(word: &str) -> String {
    let words = STATES.map(AgentState::as_str);
    format!("unknown agent state {word:?}; use {}", words.join(", "))
}
/// Set in every tmux window VibeConsole launches, so hooks from other sessions are ignored.
pub const AGENT_ENV: &str = "VIBECONSOLE_AGENT";

/// Where agent state and context files live (`$XDG_RUNTIME_DIR/vibeconsole`).
// The test build's `return` is needless only because the real path below is compiled out.
#[cfg_attr(any(test, feature = "fakes"), allow(clippy::needless_return))]
pub fn state_dir() -> Result<PathBuf> {
    #[cfg(test)]
    if let Some(root) = crate::stand_in() {
        return Ok(root.join("runtime/vibeconsole"));
    }
    // v7.9 ticket 318: every other test (core's, the cli's) gets a folder of its own process,
    // never the real one: a test can't read or overwrite a running agent's state.
    // Made fresh and owner-only once per process, so a reused pid reads nothing left behind.
    // ponytail: left in the temp folder at exit; tests share it, so they use agent names of
    // their own.
    #[cfg(any(test, feature = "fakes"))]
    {
        static DIR: std::sync::OnceLock<std::result::Result<PathBuf, String>> =
            std::sync::OnceLock::new();
        let dir = DIR.get_or_init(|| {
            let process = format!("vibeconsole-state-{}", std::process::id());
            let dir = std::env::temp_dir().join(process);
            // Removes a symlink itself, never what it points to.
            let _ = std::fs::remove_dir_all(&dir);
            (crate::system::files::owner_only_dir(&mut std::fs::DirBuilder::new()).create(&dir))
                .map(|()| dir)
                .map_err(|e| format!("test state folder: {e}"))
        });
        return dir.clone().map_err(Into::into);
    }
    #[cfg(not(any(test, feature = "fakes")))]
    {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR")
            .filter(|v| !v.is_empty())
            .ok_or("XDG_RUNTIME_DIR is not set")?;
        Ok(PathBuf::from(runtime).join("vibeconsole"))
    }
}

/// Write a validated state for a caller that already checked the configured agent.
pub fn write_in(dir: &Path, agent: &str, state: AgentState) -> Result<()> {
    if !crate::mappings::simple_name(agent) || !STATES.contains(&state) {
        return Err(crate::staged(crate::Stage::Validation)(unknown_state(
            state.as_str(),
        )));
    }

    std::fs::create_dir_all(dir).map_err(crate::staged(crate::Stage::FileIo))?;
    crate::actions::write_atomic(&dir.join(format!("agent-{agent}")), &format!("{state}\n"))
        .map_err(crate::staged(crate::Stage::FileIo))
}

/// v7.9 ticket 144: back to not-running (no state file), as after a reboot.
pub fn forget_in(dir: &Path, agent: &str) {
    if crate::mappings::simple_name(agent) {
        let _ = std::fs::remove_file(dir.join(format!("agent-{agent}")));
    }
}

pub fn named_agent<'a>(
    agents: &'a [crate::mappings::Agent],
    name: &str,
) -> Result<&'a crate::mappings::Agent> {
    agents
        .iter()
        .find(|a| a.name == name)
        .ok_or_else(|| format!("unknown agent {name:?}").into())
}

/// v7.9 ticket 02: an agent with no state file, or only one from before `boot`, never reported
/// since boot: "not-running" (read only, never written; lights treat it as idle). A file
/// that can't be read as a state still means it reported: idle.
fn read_in(dir: &Path, agent: &str, boot: Option<std::time::SystemTime>) -> AgentState {
    let path = dir.join(format!("agent-{agent}"));
    let Ok(modified) = std::fs::metadata(&path).and_then(|m| m.modified()) else {
        return AgentState::NotRunning;
    };
    if boot.is_some_and(|boot| modified < boot) {
        return AgentState::NotRunning;
    }
    let text = std::fs::read_to_string(path).unwrap_or_default();
    (text.trim().parse().ok())
        .filter(|state| STATES.contains(state))
        .unwrap_or(AgentState::Idle)
}

/// When the machine booted, None when it can't be read.
/// Tests pass their own, so none depends on how long this machine has been up.
fn boot_time() -> Option<std::time::SystemTime> {
    if cfg!(any(test, feature = "fakes")) {
        return None;
    }
    process::booted()
}

pub fn write(agent: &str, state: AgentState) -> Result<()> {
    write_in(&state_dir()?, agent, state)
}

pub fn read(agent: &str) -> AgentState {
    state_dir().map_or(AgentState::NotRunning, |d| read_in(&d, agent, boot_time()))
}

/// v9 ticket 13: how long ago `agent` last reported; None: not since boot.
pub fn report_age(agent: &str) -> Option<std::time::Duration> {
    Some(reported_at(agent)?.elapsed().unwrap_or_default())
}
/// When `agent` last reported; None: not since boot.
pub fn reported_at(agent: &str) -> Option<std::time::SystemTime> {
    let file = state_dir().ok()?.join(format!("agent-{agent}"));
    let at = std::fs::metadata(file).ok()?.modified().ok()?;
    (boot_time().is_none_or(|boot| at >= boot)).then_some(at)
}
/// What hook session `id` last reported, and how long ago.
pub fn session_said(id: &str) -> Option<(AgentState, std::time::Duration)> {
    if !valid_session_id(id) {
        return None;
    }
    let file = state_dir().ok()?.join(format!("session-{id}"));
    let at = std::fs::metadata(&file).ok()?.modified().ok()?;
    let text = std::fs::read_to_string(file).ok()?;
    let state = text.split('\t').next()?.parse().ok()?;
    Some((state, at.elapsed().unwrap_or_default()))
}
/// Which report `agent`'s state file holds: a new one, of the same state too, is another file.
/// None without a file.
pub fn report_mark(agent: &str) -> Option<(u64, std::time::SystemTime)> {
    let file = state_dir().ok()?.join(format!("agent-{agent}"));
    let file = std::fs::metadata(file).ok()?;
    Some((
        crate::system::files::identity(&file).1,
        file.modified().ok()?,
    ))
}

/// `agent-status <agent|-> <state> [ignored]`. `-` means "the agent in $VIBECONSOLE_AGENT", and
/// does nothing outside VibeConsole's windows. The optional extra argument is the JSON Codex
/// `notify` appends. Prints nothing: Claude Code adds UserPromptSubmit hook output to the prompt.
pub fn command(args: &[String]) -> Result<()> {
    let (agent, word) = match args {
        [agent, state] | [agent, state, _] => (agent.clone(), state.as_str()),
        _ => return Err("usage: vibeconsole agent-status <agent|-> <state>".into()),
    };
    // The command line is the edge: the word becomes an `AgentState` here, once.
    let state = reported(word)?;
    let hook = agent == "-";
    let reported = report(agent, state, hook);
    // v7.8 ticket 50: a hook's report is filed under the program it ran under (Agents shows
    // each tool's last one); a report no tool can be named for isn't.
    if hook && reported.is_ok() {
        let (_, kind) = agent_process();
        // Best effort: the report itself was written; failing to file it under its tool
        // only leaves Agents' "last report" older.
        if let (false, Ok(dir)) = (kind.is_empty(), state_dir()) {
            let _ = note_report(&dir, kind, state);
        }
    }
    reported
}

/// The agent this hook's session is: (v9 ticket 191) the one whose tmux window is its own terminal,
/// such as a session that was added while it ran, else the one it was started as. The window
/// goes first: tmux hands the name session `vibe` was started with to every window opened later.
/// Best effort: where tmux or the config can't tell, it reports as before.
fn hook_agent() -> Option<String> {
    let by_window = || {
        std::env::var_os("TMUX_PANE")?;
        let config = crate::mappings::read_config(&crate::mappings::config_path().ok()?).ok()?;
        let agents = (config.agents.iter()).filter(|a| a.host.backend().windows);
        let agents = agents.collect::<Vec<_>>();
        agents.first()?;
        let leader = process::terminal_leader(agent_process().0)?;
        let window = crate::own_terminal::vibe_window_of(leader, &mut crate::own_terminal::ask)?;
        Some(agents.iter().find(|a| a.window == window)?.name.clone())
    };
    by_window().or_else(|| {
        std::env::var(AGENT_ENV)
            .ok()
            .filter(|name| !name.is_empty())
    })
}

fn report(agent: String, state: AgentState, hook: bool) -> Result<()> {
    let agent = if hook {
        match hook_agent() {
            Some(name) => name,
            None => return session_hook(state),
        }
    } else {
        agent
    };
    report_named(&agent, state, hook, None, || session_hook(state))
}

/// `outside` reports a hook from a pane that is not the agent's own window as a session.
/// `session_program` is the hook's session id and the program it ran as (v9 ticket 61).
fn report_named(
    agent: &str,
    state: AgentState,
    hook: bool,
    session_program: Option<(&str, &str)>,
    outside: impl FnOnce() -> Result<()>,
) -> Result<()> {
    // v7.7 ticket 197: a hook reads only; the session moves an old mappings.tsv.
    let config = crate::mappings::read_config(&crate::mappings::config_path()?)?;
    let named = named_agent(&config.agents, agent)?;
    let window = &named.window;
    // A process that outlives its window keeps the variable: e.g. Codex's shared app-server
    // daemon, started from the agent's window and then used by other Codex clients. Only a
    // live pane in the agent's own `vibe` window may report, or its own terminal in herdr or Rex.
    if hook && !own_window(pane_window().as_deref(), window) && !own_terminal(named) {
        return outside();
    }
    write(agent, state)?;
    // v7.9 ticket 261: best effort; answer mode then can't tell the pane of a split window.
    // ponytail: pane ids are per tmux server; a second server with its own `vibe` session and
    // a same-named window could keep a foreign id. Keep $TMUX's socket with it if that's seen.
    if let (true, Ok(pane), Ok(dir)) = (hook, std::env::var("TMUX_PANE"), state_dir()) {
        let _ = keep_pane(&dir, agent, &pane);
    }
    // v7.9 ticket 15: best effort; only a single-use prompt's note loses its session id.
    if let (Some((id, program)), Ok(dir)) = (session_program, state_dir())
        && let folder = (TOOLS.iter().find(|tool| tool.program == program))
            .and_then(|tool| std::env::var(tool.folder_variable).ok())
        && keep_last_session(&dir, agent, id, program, folder.as_deref()).is_ok()
    {
        // What it said before it was added as this agent (v9 ticket 191).
        let _ = std::fs::remove_file(dir.join(format!("session-{id}")));
    }
    Ok(())
}

/// v7.9 ticket 15: the session id of a named agent's latest hook event, kept so a
/// single-use prompt's note can name the session it went to. Never the prompt or reply.
/// v9 ticket 61: with the program its hook ran as, so Live reads that program's numbers.
/// v9 ticket 198: and the settings `folder` that program runs with, when its hook sees one: a
/// variable set in the shell is in no launch line. Kept only when usable, else empty: it runs
/// with the usual one. Never shown.
fn keep_last_session(
    dir: &Path,
    agent: &str,
    id: &str,
    program: &str,
    folder: Option<&str>,
) -> Result<()> {
    if !crate::mappings::simple_name(agent)
        || !valid_session_id(id)
        || !programs().any(|known| known == program)
    {
        return Err("invalid agent name, session id or program".into());
    }
    let folder = folder.filter(|f| usable_folder(f)).unwrap_or_default();
    std::fs::create_dir_all(dir)?;
    crate::actions::write_atomic(
        &dir.join(format!("last-session-{agent}")),
        &format!("{id}\t{program}\t{folder}\n"),
    )
}
fn usable_folder(folder: &str) -> bool {
    let path = Path::new(folder);
    path.is_absolute() && !folder.contains(char::is_control) && path.is_dir()
}
/// v9 ticket 198: the settings folder `agent`'s hook kept with session `id`; `usual` when it saw
/// no usable one. None: a file from before that ticket, or of another session.
pub(crate) fn last_folder_in(dir: &Path, agent: &str, id: &str, usual: &Path) -> Option<PathBuf> {
    if !crate::mappings::simple_name(agent) {
        return None;
    }
    let text = std::fs::read_to_string(dir.join(format!("last-session-{agent}"))).ok()?;
    let mut fields = text.trim_end_matches('\n').splitn(3, '\t');
    let folder = (fields.next() == Some(id)).then(|| fields.nth(1))??;
    Some(match usable_folder(folder) {
        true => folder.into(),
        false => usual.into(),
    })
}
/// The id `keep_last_session` kept for `agent`, if any and still valid, and its program: None
/// in a file from before v9 ticket 61, "" for one VibeConsole doesn't know.
pub fn last_session_in(dir: &Path, agent: &str) -> Option<(String, Option<&'static str>)> {
    if !crate::mappings::simple_name(agent) {
        return None;
    }
    let text = std::fs::read_to_string(dir.join(format!("last-session-{agent}"))).ok()?;
    let (id, program) = match text.trim_end_matches('\n').split_once('\t') {
        Some((id, rest)) => {
            let program = rest.split('\t').next();
            let known = programs().find(|known| program == Some(known));
            (id, Some(known.unwrap_or("")))
        }
        None => (text.trim_end(), None),
    };
    valid_session_id(id).then(|| (id.to_owned(), program))
}

/// v7.9 ticket 268: the session id an Orca-hosted agent's hook last reported from `pane` (its
/// one live Orca pane, resolved by the caller) as program `kind`: the newest session file
/// naming both. Orca agents carry no `VIBECONSOLE_AGENT`, so nothing is kept by their name;
/// their hook's session file already holds the pane. None when no event names that pane.
pub fn orca_last_session_in(dir: &Path, pane: &str, kind: &str) -> Option<String> {
    if !valid_pane(pane) {
        return None;
    }
    (std::fs::read_dir(dir).ok()?.flatten())
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let id = (name.strip_prefix("session-")).filter(|id| valid_session_id(id))?;
            let text = std::fs::read_to_string(entry.path()).ok()?;
            let fields = text.trim_end_matches('\n').split('\t').collect::<Vec<_>>();
            ((fields.len() == 5 || fields.len() == 6) && fields[2] == kind && fields[4] == pane)
                .then_some(())?;
            // Review of ticket 268: a session whose process is gone (a crash left its file)
            // is never named; no process found (pid 0) is kept, as `sessions_in` keeps it.
            // A start time, when the file has one, tells a reused PID from the old process.
            let pid = fields[1].parse::<u32>().ok()?;
            let started = match fields.get(5).copied().filter(|at| !at.is_empty()) {
                None => None,
                Some(at) => Some(at.parse::<u64>().ok()?),
            };
            (pid == 0 || (process::exists(pid) && process::same_start(pid, started)))
                .then_some(())?;
            Some((entry.metadata().ok()?.modified().ok()?, id.to_owned()))
        })
        .max()
        .map(|(_, id)| id)
}

/// v7.9 ticket 261: the tmux pane (`%N`) a named agent's own hook last ran in, kept so
/// answer mode sends keys to it even after the user split the agent's window.
fn keep_pane(dir: &Path, agent: &str, pane: &str) -> Result<()> {
    if !crate::mappings::simple_name(agent) || !valid_pane_id(pane) {
        return Err("invalid agent name or tmux pane id".into());
    }
    std::fs::create_dir_all(dir)?;
    crate::actions::write_atomic(&dir.join(format!("pane-{agent}")), &format!("{pane}\n"))
}
/// The pane `keep_pane` kept for `agent`, if any and still a valid pane id.
pub fn agent_pane_in(dir: &Path, agent: &str) -> Option<String> {
    if !crate::mappings::simple_name(agent) {
        return None;
    }
    let text = std::fs::read_to_string(dir.join(format!("pane-{agent}"))).ok()?;
    Some(text.trim_end().to_owned()).filter(|pane| valid_pane_id(pane))
}
fn valid_pane_id(pane: &str) -> bool {
    (pane.strip_prefix('%'))
        .is_some_and(|n| !n.is_empty() && n.len() <= 10 && n.bytes().all(|b| b.is_ascii_digit()))
}

/// v7.9 ticket 03: the most a hook may send; PostToolUse carries the tool's output.
/// v7.9 ticket 50: the most a hook body may be; it's streamed, never held, so this only
/// bounds the time spent reading (a PostToolUse can carry megabytes of tool output).
const STREAM_LIMIT: u64 = 64 << 20;
/// The fields a hook event keeps; a value that isn't a string counts as missing.
#[derive(Default)]
struct Kept {
    name: Option<String>,
    session_id: Option<String>,
    cwd: Option<String>,
}
struct KeptVisitor;
impl<'de> serde::de::Visitor<'de> for KeptVisitor {
    type Value = Kept;
    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a hook's JSON object")
    }
    fn visit_map<M: serde::de::MapAccess<'de>>(
        self,
        mut map: M,
    ) -> std::result::Result<Kept, M::Error> {
        let mut kept = Kept::default();
        while let Some(key) = map.next_key::<String>()? {
            let field = match key.as_str() {
                "hook_event_name" => &mut kept.name,
                "session_id" => &mut kept.session_id,
                "cwd" => &mut kept.cwd,
                _ => {
                    map.next_value::<serde::de::IgnoredAny>()?; // read past, never kept
                    continue;
                }
            };
            *field = map.next_value::<StringOrSkip>()?.0;
        }
        Ok(kept)
    }
    // Anything but an object keeps nothing (refused when checked).
    fn visit_seq<S: serde::de::SeqAccess<'de>>(
        self,
        mut seq: S,
    ) -> std::result::Result<Kept, S::Error> {
        while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
        Ok(Kept::default())
    }
}
/// A kept field's value: a string, or None for any other JSON value (read past).
struct StringOrSkip(Option<String>);
impl<'de> serde::Deserialize<'de> for StringOrSkip {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        struct Visit;
        impl<'de> serde::de::Visitor<'de> for Visit {
            type Value = StringOrSkip;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("any JSON value")
            }
            fn visit_str<E>(self, v: &str) -> std::result::Result<StringOrSkip, E> {
                Ok(StringOrSkip(Some(v.to_owned())))
            }
            fn visit_bool<E>(self, _: bool) -> std::result::Result<StringOrSkip, E> {
                Ok(StringOrSkip(None))
            }
            fn visit_i64<E>(self, _: i64) -> std::result::Result<StringOrSkip, E> {
                Ok(StringOrSkip(None))
            }
            fn visit_u64<E>(self, _: u64) -> std::result::Result<StringOrSkip, E> {
                Ok(StringOrSkip(None))
            }
            fn visit_f64<E>(self, _: f64) -> std::result::Result<StringOrSkip, E> {
                Ok(StringOrSkip(None))
            }
            fn visit_unit<E>(self) -> std::result::Result<StringOrSkip, E> {
                Ok(StringOrSkip(None))
            }
            fn visit_seq<S: serde::de::SeqAccess<'de>>(
                self,
                mut s: S,
            ) -> std::result::Result<StringOrSkip, S::Error> {
                while s.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(StringOrSkip(None))
            }
            fn visit_map<M: serde::de::MapAccess<'de>>(
                self,
                mut m: M,
            ) -> std::result::Result<StringOrSkip, M::Error> {
                while m
                    .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                    .is_some()
                {}
                Ok(StringOrSkip(None))
            }
        }
        d.deserialize_any(Visit)
    }
}

/// v7.9 ticket 03: all that is kept of a hook's JSON. Prompt text, tool input and the
/// transcript path are dropped on arrival, never saved, logged or opened.
#[derive(Debug, PartialEq)]
struct HookEvent {
    state: AgentState,
    session_id: String,
    cwd: String,
    starts_turn: bool,
}

fn valid_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Reads hook JSON (at most `STREAM_LIMIT` bytes) and keeps the event's state, session id
/// and folder. Errors name their stage and never quote the input.
fn read_event(input: impl std::io::Read, events: &Events) -> Result<HookEvent> {
    read_bounded(input, events, STREAM_LIMIT)
}
/// v7.9 ticket 50: the hook JSON is read as a stream: only `hook_event_name`, `session_id`
/// and `cwd` are kept; every other value (prompt text, tool input and output) is skipped as
/// it's read, never held. At most `limit` bytes are read.
fn read_bounded(input: impl std::io::Read, events: &Events, limit: u64) -> Result<HookEvent> {
    let reading = "agent-event: reading the hook input";
    let mut input = std::io::Read::take(std::io::BufReader::new(input), limit + 1);
    let mut de = serde_json::Deserializer::from_reader(&mut input);
    let kept = serde::Deserializer::deserialize_any(&mut de, KeptVisitor).and_then(|kept| {
        de.end()?;
        Ok(kept)
    });
    if input.limit() == 0 {
        return Err(format!("{reading}: over {} MiB", limit >> 20).into());
    }
    // A syntax error names a line and column, never the text.
    let kept = kept.map_err(|e| {
        format!(
            "{reading}: not valid JSON at line {} column {}",
            e.line(),
            e.column()
        )
    })?;
    let checking = "agent-event: checking the hook input";
    let name = kept.name.as_deref().unwrap_or_default();
    let state = events
        .iter()
        .find(|(event, _, _)| *event == name)
        .map(|(_, _, state)| *state)
        .ok_or(format!(
            "{checking}: hook_event_name is missing or not a hook VibeConsole installs"
        ))?;
    let session_id = (kept.session_id.as_deref())
        .filter(|id| valid_session_id(id))
        .ok_or(format!(
            "{checking}: session_id is missing or not letters, digits, - and _"
        ))?;
    let cwd = (kept.cwd.as_deref())
        .filter(|cwd| Path::new(cwd).is_absolute() && !cwd.contains(['\t', '\n']))
        .ok_or(format!(
            "{checking}: cwd is missing or not an absolute path"
        ))?;
    Ok(HookEvent {
        state,
        session_id: session_id.into(),
        cwd: cwd.into(),
        starts_turn: name == "UserPromptSubmit",
    })
}

/// v7.9 ticket 03: `agent-event <claude|codex|omp|pi|opencode>`, the command every agent's hooks run with the
/// event's JSON on stdin. Its state comes from the event name; in an agent's own VibeConsole
/// window it reports for that agent, elsewhere for its session. Prints nothing.
pub fn event_command(args: &[String]) -> Result<()> {
    let tool = match args {
        [kind] => TOOLS.iter().find(|tool| tool.program == kind),
        _ => None,
    }
    .ok_or("usage: vibeconsole agent-event <claude|codex|omp|pi|opencode>, run by an agent's hook with its JSON on stdin")?;
    if std::io::IsTerminal::is_terminal(&std::io::stdin()) {
        return Err("agent-event: reading the hook input: stdin is a terminal, not a hook".into());
    }
    let event = read_event(std::io::stdin(), tool.events)?;
    let dir = state_dir().map_err(|e| format!("agent-event: finding the state folder: {e}"))?;
    let (pid, kind) = agent_process();
    let pane = std::env::var("ORCA_AGENT_PANE").ok();
    let session = || write_session(&dir, &event, pid, tool.program, pane.as_deref());
    let reported = (|| {
        if tool.program == "codex"
            && kind == "codex"
            && crate::app_server::report_hook(
                &dir,
                pid,
                &event.session_id,
                event.state,
                event.starts_turn,
            )?
        {
            return Ok(());
        }
        match hook_agent() {
            Some(agent) => {
                let session_program = Some((event.session_id.as_str(), tool.program));
                report_named(&agent, event.state, true, session_program, session)
            }
            None => session(),
        }
    })()
    .map_err(|e| format!("agent-event: recording the state: {e}"));
    if reported.is_ok() {
        // Best effort, as in `command`: only Agents' "last report" is older on failure.
        let _ = note_report(&dir, tool.program, event.state);
    }
    Ok(reported?)
}

/// Ticket 16: a hook from a session VibeConsole did not start reports by `session_id` and
/// `cwd` from the hook's stdin JSON. Which folder source it lights is decided when read, so
/// Settings changes apply at once. Without hook input (a terminal) nothing is recorded.
fn session_hook(state: AgentState) -> Result<()> {
    if std::io::IsTerminal::is_terminal(&std::io::stdin()) {
        return Ok(());
    }
    let kept = read_old_hook(std::io::stdin())?;
    let (pid, kind) = agent_process();
    let pane = std::env::var("ORCA_AGENT_PANE").ok();
    let dir = state_dir().map_err(|e| format!("agent-status: finding the state folder: {e}"))?;
    record_old_hook(&dir, kept, state, pid, kind, pane.as_deref())
}

/// Old `agent-status - <state>` hooks still send the full hook JSON, including a PostToolUse
/// body. Stream it up to `STREAM_LIMIT`, the same cap as `agent-event`, and keep only
/// `session_id` and `cwd`. Empty stdin records nothing. Errors name their stage and never
/// quote the input.
fn read_old_hook(input: impl std::io::Read) -> Result<Kept> {
    let reading = "agent-status: reading the hook input";
    let mut taken = std::io::Read::take(input, STREAM_LIMIT + 1);
    let mut buffered = std::io::BufReader::new(&mut taken);
    if !skip_json_space(&mut buffered).map_err(|e| format!("{reading}: {e}"))? {
        if taken.limit() == 0 {
            return Err(format!("{reading}: over {} MiB", STREAM_LIMIT >> 20).into());
        }
        return Ok(Kept::default());
    }
    let mut de = serde_json::Deserializer::from_reader(&mut buffered);
    let kept = serde::Deserializer::deserialize_any(&mut de, OldHookVisitor).and_then(|kept| {
        de.end()?;
        Ok(kept)
    });
    if taken.limit() == 0 {
        return Err(format!("{reading}: over {} MiB", STREAM_LIMIT >> 20).into());
    }
    kept.map_err(|e| {
        format!(
            "{reading}: not valid JSON at line {} column {}",
            e.line(),
            e.column()
        )
        .into()
    })
}

/// True when a non-whitespace byte remains; false at end of input.
fn skip_json_space(input: &mut impl std::io::BufRead) -> std::io::Result<bool> {
    loop {
        let buf = input.fill_buf()?;
        if buf.is_empty() {
            return Ok(false);
        }
        if let Some(i) = buf
            .iter()
            .position(|b| !matches!(b, b' ' | b'\n' | b'\r' | b'\t'))
        {
            input.consume(i);
            return Ok(true);
        }
        let n = buf.len();
        input.consume(n);
    }
}

/// Like `KeptVisitor`, but any JSON value is accepted: a non-object keeps nothing, as the
/// old hook path did when it parsed a `Value` and looked up `session_id` and `cwd`.
struct OldHookVisitor;
impl<'de> serde::de::Visitor<'de> for OldHookVisitor {
    type Value = Kept;
    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("hook JSON")
    }
    fn visit_map<M: serde::de::MapAccess<'de>>(
        self,
        map: M,
    ) -> std::result::Result<Kept, M::Error> {
        KeptVisitor.visit_map(map)
    }
    fn visit_seq<S: serde::de::SeqAccess<'de>>(
        self,
        seq: S,
    ) -> std::result::Result<Kept, S::Error> {
        KeptVisitor.visit_seq(seq)
    }
    fn visit_bool<E>(self, _: bool) -> std::result::Result<Kept, E> {
        Ok(Kept::default())
    }
    fn visit_i64<E>(self, _: i64) -> std::result::Result<Kept, E> {
        Ok(Kept::default())
    }
    fn visit_u64<E>(self, _: u64) -> std::result::Result<Kept, E> {
        Ok(Kept::default())
    }
    fn visit_f64<E>(self, _: f64) -> std::result::Result<Kept, E> {
        Ok(Kept::default())
    }
    fn visit_str<E>(self, _: &str) -> std::result::Result<Kept, E> {
        Ok(Kept::default())
    }
    fn visit_unit<E>(self) -> std::result::Result<Kept, E> {
        Ok(Kept::default())
    }
}

fn record_old_hook(
    dir: &Path,
    kept: Kept,
    state: AgentState,
    pid: u32,
    kind: &str,
    pane: Option<&str>,
) -> Result<()> {
    if !STATES.contains(&state) {
        return Err(unknown_state(state.as_str()).into());
    }
    let (Some(id), Some(cwd)) = (kept.session_id.as_deref(), kept.cwd.as_deref()) else {
        return Ok(()); // not a hook payload: nothing to attribute
    };
    if !valid_session_id(id) || cwd.contains(['\t', '\n']) {
        return Err("agent-status: checking the hook input: invalid session_id or cwd".into());
    }
    let event = HookEvent {
        state,
        session_id: id.into(),
        cwd: cwd.into(),
        starts_turn: false,
    };
    write_session(dir, &event, pid, kind, pane)
        .map_err(|e| format!("agent-status: recording the state: {e}").into())
}

/// `kind` is the agent program (`claude`, `codex`) or "" when unknown (v7 ticket 59).
#[cfg(test)]
fn session_report(dir: &Path, input: &str, state: AgentState, pid: u32, kind: &str) -> Result<()> {
    session_report_at(dir, input, state, pid, kind, None)
}

#[cfg(test)]
fn session_report_at(
    dir: &Path,
    input: &str,
    state: AgentState,
    pid: u32,
    kind: &str,
    pane: Option<&str>,
) -> Result<()> {
    record_old_hook(
        dir,
        read_old_hook(input.as_bytes())?,
        state,
        pid,
        kind,
        pane,
    )
}

/// Whether a session is Codex's own memory job, which nobody started: it runs in the `memories`
/// folder of Codex's home, or below it.
fn codex_memory_job(kind: &str, cwd: &str) -> bool {
    let real = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.into());
    kind == "codex"
        && (TOOLS.iter().find(|tool| tool.program == kind))
            .and_then(|codex| codex.hooks_file().ok())
            .is_some_and(|f| real(cwd.as_ref()).starts_with(real(&f.with_file_name("memories"))))
}

/// One session's state file, written atomically; idle removes it, unless it is in an Orca pane
/// and still runs: there Orca's older word would count again (v9 ticket 152).
fn write_session(
    dir: &Path,
    event: &HookEvent,
    pid: u32,
    kind: &str,
    pane: Option<&str>,
) -> Result<()> {
    let (state, cwd) = (event.state, &event.cwd);
    if codex_memory_job(kind, cwd) {
        return Ok(());
    }
    let file = dir.join(format!("session-{}", event.session_id));
    let pane = pane.filter(|pane| valid_pane(pane)).unwrap_or_default();
    if state == AgentState::Idle && (pane.is_empty() || pid == 0) {
        return match std::fs::remove_file(&file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        };
    }
    std::fs::create_dir_all(dir)?;
    let kind = if kind.is_empty() { "-" } else { kind };
    // The start time tells a later reuse of this PID from the process that reported.
    let line = match (pid > 0).then(|| process::started(pid)).flatten() {
        Some(started) => format!("{state}\t{pid}\t{kind}\t{cwd}\t{pane}\t{started}\n"),
        None => format!("{state}\t{pid}\t{kind}\t{cwd}\t{pane}\n"),
    };
    crate::actions::write_atomic(&file, &line)
}

/// The agent process (`claude`, `codex`, `omp`) this hook runs under (Claude Code and Codex run hooks through a shell) and
/// its program name, or (0, "") when none is found; a session whose process is gone is dropped.
fn agent_process() -> (u32, &'static str) {
    let mut pid = process::parent();
    for _ in 0..8 {
        let Some((name, parent)) = process::named(pid) else {
            return (0, "");
        };
        if let Some(kind) = programs().find(|k| *k == name) {
            return (pid, kind);
        }
        match parent {
            Some(parent) if parent > 1 => pid = parent,
            _ => return (0, ""),
        }
    }
    (0, "")
}

/// A session outside VibeConsole's tmux: its state and working folder.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Session {
    pub state: AgentState,
    pub cwd: String,
    /// The agent program that reported it (`claude`, `codex`); "" when not known (v7 ticket 59).
    pub kind: &'static str,
    pub pane: Option<String>,
    /// v9 ticket 03: its hook session ID (the Live page joins numbers by it); "" for
    /// sessions other apps report.
    pub id: String,
    /// v9 ticket 152: who said its state, and why.
    pub said: Said,
}

/// v9 ticket 19: one report of an agent's state: who said it, when, and why if they did.
#[derive(Clone, Debug, PartialEq)]
pub struct Report {
    pub state: AgentState,
    /// One line, shown and never saved or logged.
    pub reason: Option<String>,
    pub at: std::time::SystemTime,
    /// v9 ticket 158: whether `at` is the report's own time; else it is when it was read.
    pub timed: bool,
    pub from: Source,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Hook,
    Orca,
    Herdr,
    AppServer,
    T3,
    Rex,
    /// The agent's own status signal (OSC 7501), as the host it runs in passed it on.
    Signal,
}
impl Source {
    pub const fn text(self) -> &'static str {
        match self {
            Self::Hook => "its hook",
            Self::Orca => "Orca",
            Self::Herdr => "herdr",
            // Its hook and the app server write the same report.
            Self::AppServer => "Codex",
            Self::T3 => "T3 Code",
            Self::Rex => "Rex",
            Self::Signal => "its status signal",
        }
    }
}
/// v9 ticket 19: who said a state, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Said {
    pub from: Source,
    pub reason: Option<String>,
}
impl Said {
    /// `from its status signal: asks permission: Apply 3?`
    pub fn text(&self) -> String {
        match &self.reason {
            Some(reason) => format!("from {}: {reason}", self.from.text()),
            None => format!("from {}", self.from.text()),
        }
    }
}
impl From<Source> for Said {
    fn from(from: Source) -> Self {
        Self { from, reason: None }
    }
}
impl From<Report> for Said {
    fn from(Report { from, reason, .. }: Report) -> Self {
        Self { from, reason }
    }
}
/// A host's time (ms since 1970). None when it is ahead of the clock: it would win until then.
pub(crate) fn host_time(ms: u64) -> Option<std::time::SystemTime> {
    not_ahead(std::time::UNIX_EPOCH.checked_add(std::time::Duration::from_millis(ms))?)
}
fn not_ahead(at: std::time::SystemTime) -> Option<std::time::SystemTime> {
    let now = std::time::SystemTime::now();
    // Rounding and the reply's own way here, not a wrong clock.
    (at <= now + std::time::Duration::from_secs(2)).then(|| at.min(now))
}
/// `2026-12-24T22:20:35.781Z`, or with `+04:00` for the `Z`; None also when it is ahead of the
/// clock.
pub(crate) fn rfc3339(text: &str) -> Option<std::time::SystemTime> {
    let (date, clock) = text.split_once('T')?;
    let numbers = |text: &str, by| {
        let parts = text.split(by).map(str::parse::<u32>);
        parts.collect::<std::result::Result<Vec<_>, _>>().ok()
    };
    let zone = clock.find(['Z', '+', '-'])?;
    let (clock, zone) = clock.split_at(zone);
    let east = match zone.split_at(1) {
        ("Z", "") => 0,
        (sign, zone) => {
            let [hours, minutes] = numbers(zone, ':')?[..] else {
                return None;
            };
            let seconds = i64::from(hours) * 3600 + i64::from(minutes) * 60;
            if sign == "-" { -seconds } else { seconds }
        }
    };
    let [year, month, day] = numbers(date, '-')?[..] else {
        return None;
    };
    let (clock, part) = clock.split_once('.').unwrap_or((clock, "0"));
    let [hour, minute, second] = numbers(clock, ':')?[..] else {
        return None;
    };
    let days = crate::usage::days_from_civil(year.into(), month, day);
    let clock = i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second);
    let seconds = u64::try_from(days.checked_mul(86400)? + clock - east).ok()?;
    let part = std::time::Duration::try_from_secs_f64(format!("0.{part}").parse().ok()?).ok()?;
    not_ahead(std::time::UNIX_EPOCH.checked_add(std::time::Duration::from_secs(seconds) + part)?)
}
/// The status signal in a host's reply: `state`, `kind`, `message` and `observedAt` (ms), as
/// OSC 7501 names them (superlogical.com/rex/docs/build/program-status). None without a time or
/// with a state it adds later. `error` stops the agent with something to look at: finished, and
/// the reason says it failed.
pub fn signal(value: &serde_json::Value) -> Option<Report> {
    let at = host_time(value["observedAt"].as_u64()?)?;
    signal_of(&value["state"], &value["kind"], &value["message"], at)
}
pub(crate) fn signal_of(
    state: &serde_json::Value,
    kind: &serde_json::Value,
    message: &serde_json::Value,
    at: std::time::SystemTime,
) -> Option<Report> {
    let (state, what) = match (state.as_str()?, kind.as_str()) {
        ("idle", _) => (AgentState::Idle, None),
        ("working", _) => (AgentState::Thinking, None),
        ("done", _) => (AgentState::Finished, None),
        ("error", _) => (AgentState::Finished, Some("failed")),
        ("blocked", Some("permission")) => (AgentState::NeedsDecision, Some("asks permission")),
        ("blocked", Some("question")) => (AgentState::NeedsInput, Some("asks a question")),
        ("blocked", Some("auth")) => (AgentState::NeedsInput, Some("needs a sign-in")),
        ("blocked", _) => (AgentState::NeedsInput, None),
        _ => return None,
    };
    let message = message.as_str().map(one_line);
    let reason = [what.map(str::to_owned), message]
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(": ");
    Some(Report {
        state,
        reason: (!reason.is_empty()).then_some(reason),
        at,
        timed: true,
        from: Source::Signal,
    })
}
/// A character you couldn't see.
pub(crate) fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{061C}' | '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}')
}
/// A program's words, safe to show: no control or invisible formatting characters, 200 at most.
pub fn one_line(text: &str) -> String {
    let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let clean = words.chars().filter(|c| !hidden(*c));
    clean.take(200).collect::<String>().trim().to_owned()
}
/// The report that counts: the newest, and of two as old, the later in `reports`. A signal's idle
/// (at rest) doesn't undo a finished turn. A signal the newest report repeats within 5 seconds
/// counts instead: it knows a decision from input, and why; later it may be another question.
/// A hook's decision that Orca calls waiting counts so too (v9 ticket 152).
pub fn newest(reports: impl IntoIterator<Item = Report>) -> Option<Report> {
    let mut reports = reports.into_iter().collect::<Vec<_>>();
    reports.sort_by_key(|r| r.at);
    let mut best = reports.pop()?;
    if (best.from, best.state) == (Source::Signal, AgentState::Idle)
        && reports
            .last()
            .is_some_and(|r| r.state == AgentState::Finished)
    {
        best = reports.pop()?;
    }
    let same = |r: &Report| {
        let decides = (r.from, best.from) == (Source::Hook, Source::Orca)
            && r.state == AgentState::NeedsDecision;
        (r.from == Source::Signal && r.state == best.state
            || (r.from == Source::Signal || decides) && r.state.asks() && best.state.asks())
            && (best.at.duration_since(r.at)).is_ok_and(|gap| gap.as_secs() < 5)
    };
    if let Some(at) = reports.iter().rposition(same) {
        best = reports.swap_remove(at);
    }
    Some(best)
}

#[derive(Clone, Debug)]
pub struct OrcaSession {
    pub kind: String,
    pub workspace: String,
    pub project: String,
    pub pane: String,
    pub state: AgentState,
    /// v9 ticket 102: Orca's own ID for the session, its conversation's title and when it last
    /// did something (ms since 1970); only to choose one, so each may be missing.
    pub id: Option<String>,
    pub title: Option<String>,
    pub updated: Option<u64>,
    /// v9 ticket 19: the agent's own status signal, when it sends one.
    pub signal: Option<Report>,
}
impl OrcaSession {
    /// Orca's own word; None when it gave none VibeConsole knows, or only repeats an idle signal
    /// (which undoes no finished turn, see [`newest`]). Without a time it is of now.
    pub fn report(&self) -> Option<Report> {
        let idle = self.state == AgentState::Idle;
        let repeats = idle && self.signal.as_ref().is_some_and(|s| s.state == self.state);
        let at = self.updated.and_then(host_time);
        (self.state != AgentState::StatusUnknown && !repeats).then(|| Report {
            state: self.state,
            reason: None,
            at: at.unwrap_or_else(std::time::SystemTime::now),
            timed: at.is_some(),
            from: Source::Orca,
        })
    }
}

/// v9 ticket 102: the live session an agent names; None when it ended. An error when a live
/// one of its kind has no ID, so it may be the one.
pub fn orca_session<'a>(
    live: &'a [OrcaSession],
    kind: &str,
    id: &str,
) -> crate::Result<Option<&'a OrcaSession>> {
    let of_kind = || live.iter().filter(|s| s.kind == kind);
    let found = of_kind().find(|s| s.id.as_deref() == Some(id));
    if found.is_none() && of_kind().any(|s| s.id.is_none()) {
        return Err(format!(
            "Orca: which {kind} session is the chosen one can't be told (a live one has no ID)"
        )
        .into());
    }
    Ok(found)
}

/// An ID Orca gives a pane or a session, never read as an option.
pub(crate) fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !id.starts_with('-')
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
}
pub(crate) fn valid_pane(pane: &str) -> bool {
    pane.split_once(':')
        .is_some_and(|(tab, leaf)| valid_id(tab) && valid_id(leaf))
}

/// Orca's local live panes. An incomplete reply cannot establish absence.
pub fn orca_live_sessions(text: &str) -> Option<Vec<OrcaSession>> {
    let reply = serde_json::from_str::<serde_json::Value>(text).ok()?;
    let result = &reply["result"];
    let hosts = result["hostScope"]["hostIds"].as_array()?;
    let worktrees = result["worktrees"].as_array()?;
    if reply["ok"] == false
        || !hosts.iter().any(|host| host == "local")
        || result["truncated"].as_bool() == Some(true)
    {
        return None;
    }
    let mut sessions = Vec::new();
    for worktree in worktrees.iter().filter(|w| w["hostId"] == "local") {
        let workspace = worktree["path"].as_str()?;
        let project = worktree["repo"].as_str()?;
        let agents = worktree["agents"].as_array()?;
        if !workspace.starts_with('/')
            || workspace.chars().any(char::is_control)
            || project.is_empty()
            || project.chars().any(char::is_control)
            || worktree["unverifiableTerminalCount"]
                .as_u64()
                .is_some_and(|n| n > 0)
        {
            return None;
        }
        for agent in agents {
            // v9 ticket 96: null (a bot's chat) or no field is an agent without a terminal.
            match &agent["hasLivePty"] {
                serde_json::Value::Bool(true) => {}
                serde_json::Value::Bool(false) | serde_json::Value::Null => continue,
                _ => return None,
            }
            let kind = agent["agentType"].as_str()?;
            let pane = agent["paneKey"].as_str()?;
            if !crate::mappings::simple_name(kind) || !valid_pane(pane) {
                return None;
            }
            // v9 ticket 152: Orca says "done" for an idle signal too. One that began with that
            // very signal, with no outcome or last words, is an agent at rest: no turn finished.
            let (rests, said) = (orca_rests(agent), &agent["programStatus"]);
            sessions.push(OrcaSession {
                kind: kind.into(),
                workspace: workspace.into(),
                project: project.into(),
                pane: pane.into(),
                state: match orca_state(agent["state"].as_str().unwrap_or_default()) {
                    Some(AgentState::Finished) if rests => AgentState::Idle,
                    state => state.unwrap_or(AgentState::StatusUnknown),
                },
                id: (agent["orcaSessionId"].as_str())
                    .filter(|id| valid_id(id))
                    .map(Into::into),
                title: (agent["conversationName"].as_str())
                    .map(|t| t.chars().filter(|c| !c.is_control()).collect::<String>())
                    .filter(|t| !t.trim().is_empty()),
                updated: agent["updatedAt"].as_u64(),
                signal: signal(said),
            });
        }
    }
    Some(sessions)
}

/// Whether an agent Orca calls done only came to rest.
pub(crate) fn orca_rests(agent: &serde_json::Value) -> bool {
    let (main, said) = (&agent["mainAgent"], &agent["programStatus"]);
    said["state"] == "idle"
        && said["observedAt"].is_u64()
        && main["stateStartedAt"] == said["observedAt"]
        && main["outcome"].is_null()
        && agent["lastAssistantMessage"].is_null()
}

/// Orca's own words (and ours) for a state; None for one it adds later.
pub(crate) fn orca_state(state: &str) -> Option<AgentState> {
    Some(match state {
        "working" | "thinking" | "running" => AgentState::Thinking,
        "waiting" | "blocked" | "needs-input" => AgentState::NeedsInput,
        "done" | "finished" | "completed" => AgentState::Finished,
        "idle" => AgentState::Idle,
        "needs-decision" | "permission" => AgentState::NeedsDecision,
        _ => return None,
    })
}

/// Recorded sessions, dropping those whose agent process is gone, including a PID Linux reused
/// after a crash. v9 ticket 13: one whose process isn't known and whose report is older than
/// `limit` is unknown.
pub fn hook_sessions(limit: std::time::Duration) -> Vec<Session> {
    state_dir()
        .map(|d| sessions_in(&d, limit, process::exists))
        .unwrap_or_default()
}
/// The last `herdr agent list` answer, refreshed on a background thread (2 s at most each),
/// so a slow herdr never stalls the session loop; empty when herdr isn't installed.
fn herdr_list() -> String {
    use std::sync::atomic::{AtomicBool, Ordering};
    static ASKING: AtomicBool = AtomicBool::new(false);
    if !crate::actions::on_path("herdr") {
        return String::new();
    }
    if !ASKING.swap(true, Ordering::AcqRel) {
        std::thread::spawn(|| {
            let answer = crate::program("timeout")
                .args(["2", "herdr", "agent", "list"])
                .output()
                .ok()
                .and_then(|o| herdr_said(&o));
            *HERDR.lock().unwrap_or_else(|e| e.into_inner()) = answer;
            ASKING.store(false, Ordering::Release);
        });
    }
    let last = HERDR.lock().unwrap_or_else(|e| e.into_inner()).clone();
    last.unwrap_or_default()
}
/// The list in herdr's answer. None: it hung, and `timeout` ended it. Any other failure lists
/// nothing, as when its server doesn't run.
fn herdr_said(output: &std::process::Output) -> Option<String> {
    match output.status.code() {
        Some(0) => Some(String::from_utf8_lossy(&output.stdout).into_owned()),
        Some(124) | None => None,
        Some(_) => Some(String::new()),
    }
}
static HERDR: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
/// Whether herdr has answered since the start, or isn't there to. Asks it.
pub(crate) fn herdr_heard() -> bool {
    if !crate::herdr::core() {
        herdr_list();
    }
    herdr_told()
}
/// The same, without a question to `herdr agent list` (v9 ticket 188).
pub(crate) fn herdr_told() -> bool {
    if crate::herdr::core() {
        return crate::herdr::seen("").is_some();
    }
    !crate::actions::on_path("herdr") || HERDR.lock().is_ok_and(|last| last.is_some())
}
/// What `tmux` says of `agents` (busy, finished, or with an old report): those whose window is
/// there; then those now at rest: their window is gone, so their hooks can never report again, or
/// they had `finished` and you used their terminal since. None of those when it can't say.
pub fn tmux_says(
    agents: &[(String, String, AgentState)],
    finished: impl Fn(&str) -> Option<std::time::SystemTime>,
    tmux: crate::actions::Tmux,
) -> (Vec<String>, Vec<String>) {
    let alive = (agents.iter())
        .map(|(_, w, _)| (w.as_str(), crate::actions::window_alive_by(w, tmux)))
        .collect::<std::collections::BTreeMap<_, _>>();
    let mut rest = vanished(agents, |w| alive[w]);
    if (agents.iter()).any(|(_, _, state)| *state == AgentState::Finished) {
        rest.extend(attended(agents, &tmux_used(tmux), finished));
    }
    let there = agents.iter().filter(|a| alive[a.1.as_str()] == Some(true));
    (
        there.map(|(name, ..)| name.clone()).collect(),
        rest.into_iter().map(Into::into).collect(),
    )
}
/// v9 ticket 13: herdr's word for agent `name`'s state in its last answer (`unknown` too);
/// None: it doesn't list it.
pub fn herdr_state(name: &str) -> Option<AgentState> {
    (herdr_agents(&herdr_list()).into_iter())
        .find(|(agent, ..)| agent == name)
        .map(|(_, state, _)| orca_state(&state).unwrap_or(AgentState::StatusUnknown))
}
/// herdr's agents as a light source (v7 ticket 18; herdr.dev/docs/socket-api): each
/// agent's state and folder (`foreground_cwd`, else `cwd`). `done` lights as finished,
/// `unknown` is ignored; no times (see `newest_in_folders`).
pub fn herdr_sessions(json: &str) -> Vec<Session> {
    herdr_agents(json)
        .into_iter()
        .filter_map(|(_, state, folder)| {
            let state = match state.as_str() {
                "working" => AgentState::Thinking,
                "blocked" => AgentState::NeedsInput,
                "done" => AgentState::Finished,
                "idle" => AgentState::Idle,
                _ => return None,
            };
            folder.map(|cwd| Session {
                state,
                cwd,
                kind: "",
                pane: None,
                id: String::new(),
                said: Source::Herdr.into(),
            })
        })
        .collect()
}
/// (name, state, folder) per agent in `herdr agent list` output, whichever envelope it uses.
pub fn herdr_agents(json: &str) -> Vec<(String, String, Option<String>)> {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else {
        return Vec::new();
    };
    let list = [
        &value["result"]["agents"],
        &value["result"],
        &value["agents"],
        &value,
    ]
    .into_iter()
    .find_map(|v| v.as_array());
    let Some(list) = list else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|agent| {
            let name = ["name", "agent"]
                .iter()
                .find_map(|k| agent[*k].as_str())?
                .to_owned();
            let state = ["agent_status", "state", "status"]
                .iter()
                .find_map(|k| agent[*k].as_str())?
                .to_owned();
            let folder = ["foreground_cwd", "cwd"]
                .iter()
                .find_map(|k| agent[*k].as_str())
                .filter(|f| f.starts_with('/') && !f.contains(['\t', '\n']))
                .map(str::to_owned);
            Some((name, state, folder))
        })
        .collect()
}
/// What an app says of a session in a folder: its state there, and each report with a time that
/// says so. None of those: it gave no time.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Outside {
    pub session: Session,
    pub reports: Vec<Report>,
}
/// Orca's live sessions as folder sessions; one whose only word is from ahead of the clock, or
/// one VibeConsole doesn't know, says nothing.
pub(crate) fn orca_outside(live: Vec<OrcaSession>) -> Vec<Outside> {
    (live.into_iter())
        .filter_map(|live| {
            let timed = live.updated.map(|ms| host_time(ms).is_some());
            let word = live.report().filter(|_| timed != Some(false));
            let (word, untimed) = match timed {
                Some(_) => (word, None),
                None => (None, word),
            };
            let reports = word.into_iter().chain(live.signal).collect::<Vec<_>>();
            let said = newest(reports.clone()).or(untimed)?;
            let session = Session {
                state: said.state,
                cwd: live.workspace,
                kind: programs().find(|k| *k == live.kind).unwrap_or(""),
                pane: Some(live.pane),
                id: String::new(),
                said: said.into(),
            };
            Some(Outside { session, reports })
        })
        .collect()
}
/// The hook sessions with what Orca (`live`) and herdr say of folders.
pub fn with_outside(
    hooks: Vec<Session>,
    live: Vec<OrcaSession>,
    limit: std::time::Duration,
) -> Vec<Session> {
    let mut outside = orca_outside(live);
    outside.extend(match crate::herdr::core() {
        true => crate::herdr::sessions(),
        false => untimed(herdr_sessions(&herdr_list())),
    });
    newest_in_folders(hooks, outside, limit)
}
/// The agents in herdr that VibeConsole didn't start.
pub(crate) fn in_herdr() -> Vec<crate::herdr::Theirs> {
    if crate::herdr::core() {
        return crate::herdr::theirs();
    }
    let theirs = |said| crate::herdr::Theirs {
        at: None,
        leader: None,
        app: None,
        said,
    };
    (untimed(herdr_sessions(&herdr_list()))
        .into_iter()
        .map(theirs))
    .collect()
}
/// Whether an agent is at work, by the newest word of its own hooks and of its app, as in its row.
pub(crate) fn at_work(
    hooks: Vec<Session>,
    app: Option<Outside>,
    limit: std::time::Duration,
) -> bool {
    (newest_in_folders(hooks, app.into_iter().collect(), limit).iter())
        .any(|said| said.state != AgentState::Idle)
}
fn untimed(sessions: Vec<Session>) -> Vec<Outside> {
    let untimed = |session| Outside {
        session,
        reports: Vec::new(),
    };
    sessions.into_iter().map(untimed).collect()
}
/// v9 ticket 152: the newest report counts. A session its hook and Orca both see (one pane, one
/// program) stays one; another in a hook's folder takes the place of one when newer than all, since
/// they may be the same. With two terminals or two programs they can't be: both count.
fn newest_in_folders(
    mut hooks: Vec<Session>,
    mut outside: Vec<Outside>,
    limit: std::time::Duration,
) -> Vec<Session> {
    // The newest first, whatever the order of the app's list.
    outside.sort_by_key(|word| std::cmp::Reverse(word.reports.iter().map(|r| r.at).max()));
    let mut last = (hooks.iter())
        .map(|hook| session_said(&hook.id))
        .collect::<Vec<_>>();
    // What says more than a hook's last report; None: the hook's counts.
    let beats = |last: Option<(AgentState, std::time::Duration)>, word: &Outside| {
        let (state, age) = last?;
        let at = std::time::SystemTime::now().checked_sub(age)?;
        let report = |state, from| Report {
            state,
            reason: None,
            at,
            timed: true,
            from,
        };
        if word.reports.is_empty() {
            // As old as what it replaces: its own time isn't known.
            return (age >= limit).then(|| report(word.session.state, word.session.said.from));
        }
        let hook = std::iter::once(report(state, Source::Hook));
        newest(hook.chain(word.reports.clone())).filter(|best| best.from != Source::Hook)
    };
    let mut replaced = vec![false; hooks.len()];
    let mut more = Vec::new();
    for word in outside {
        let theirs = &word.session;
        let program = |hook: &Session| {
            theirs.kind.is_empty() || hook.kind.is_empty() || theirs.kind == hook.kind
        };
        let same =
            |hook: &Session| hook.pane.is_some() && hook.pane == theirs.pane && program(hook);
        if hooks.iter().any(same) {
            for (hook, last) in hooks.iter_mut().zip(&mut last).filter(|(h, _)| same(h)) {
                if let Some(best) = beats(*last, &word) {
                    *last = Some((best.state, best.at.elapsed().unwrap_or_default()));
                    (hook.state, hook.said) = (best.state, best.into());
                } else if let (AgentState::StatusUnknown, Some((state, _))) = (hook.state, *last) {
                    hook.state = state; // too old for itself, but the app has it there
                }
            }
            continue;
        }
        // v9 ticket 13: one that is unknown by now says nothing of its folder.
        let rivals = (0..hooks.len())
            .filter(|&i| {
                let hook = &hooks[i];
                !replaced[i]
                    && hook.cwd == theirs.cwd
                    && program(hook)
                    && hook.state != AgentState::StatusUnknown
                    && (hook.pane.is_none() || theirs.pane.is_none())
            })
            .collect::<Vec<_>>();
        if rivals.iter().all(|&i| beats(last[i], &word).is_some()) {
            let latest = rivals
                .into_iter()
                .min_by_key(|&i| last[i].map(|(_, age)| age));
            latest.into_iter().for_each(|i| replaced[i] = true);
            more.push(word.session);
        }
    }
    let kept = hooks.into_iter().zip(replaced).filter(|(_, gone)| !gone);
    kept.map(|(hook, _)| hook).chain(more).collect()
}

fn sessions_in(
    dir: &Path,
    limit: std::time::Duration,
    alive: impl Fn(u32) -> bool,
) -> Vec<Session> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        // A hook's `write_atomic` staging file is mid-write, not a session.
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("session-") || name.ends_with(".vibeconsole-tmp") {
            continue;
        }
        let text = std::fs::read_to_string(entry.path()).unwrap_or_default();
        // `state pid kind cwd [pane [started]]`; files from before v7 ticket 59 have no kind.
        // `started` is the kernel start time, so a reused PID is not the old process.
        let fields = text.trim_end_matches('\n').split('\t').collect::<Vec<_>>();
        let (Some(&state), Some(&pid), Some(&third)) =
            (fields.first(), fields.get(1), fields.get(2))
        else {
            let _ = std::fs::remove_file(entry.path());
            continue;
        };
        let (kind, cwd) = match fields.get(3).copied() {
            Some(cwd) => (programs().find(|k| *k == third).unwrap_or(""), cwd),
            None => ("", third),
        };
        // Codex's memory job, kept by an older build, goes as one whose process is gone.
        let state = (state.parse().ok())
            .filter(|state| STATES.contains(state) && !codex_memory_job(kind, cwd));
        let pid = pid.parse::<u32>().ok();
        // None: a start field that isn't a number. Older files have no start field.
        let started = match fields.get(5).copied().filter(|at| !at.is_empty()) {
            None => Some(None),
            Some(at) => at.parse().ok().map(Some),
        };
        // No process found (pid 0): nothing but its age tells a crashed one.
        let old = || {
            let at = entry.metadata().and_then(|m| m.modified());
            at.is_ok_and(|at| at.elapsed().unwrap_or_default() >= limit)
        };
        match (state, pid, started) {
            (Some(state), Some(pid), Some(started))
                if pid == 0 || (alive(pid) && process::same_start(pid, started)) =>
            {
                found.push(Session {
                    state: match pid == 0 && state != AgentState::Idle && old() {
                        true => AgentState::StatusUnknown,
                        false => state,
                    },
                    cwd: cwd.to_owned(),
                    kind,
                    pane: fields
                        .get(4)
                        .copied()
                        .filter(|pane| valid_pane(pane))
                        .map(str::to_owned),
                    id: (name.strip_prefix("session-"))
                        .filter(|id| valid_session_id(id))
                        .unwrap_or_default()
                        .to_owned(),
                    said: Source::Hook.into(),
                })
            }
            _ => {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    found
}

/// A hosted agent's name, the state of its most urgent hook session and that session's ID.
pub type Hosted = (String, AgentState, String);
/// v7 ticket 59: sessions that belong to one Orca-hosted agent, matched by host facts only:
/// the same agent kind, inside the agent's folder (the most specific folder wins). `hosted`
/// is (agent name, kind, folder). Returns each matched agent's most urgent state, and the
/// sessions left for folder lights; a session two agents could claim stays a folder session,
/// as does one an agent with no name here (v9 ticket 102: it names its own session) could.
pub fn hosted_states(
    sessions: Vec<Session>,
    hosted: &[(String, String, String)],
) -> (Vec<Hosted>, Vec<Session>) {
    let urgency = |state: AgentState| std::cmp::Reverse(state.urgency().unwrap_or(BUSY.len()));
    let mut states: Vec<Hosted> = Vec::new();
    let mut rest = Vec::new();
    for session in sessions {
        let candidates = hosted
            .iter()
            .filter(|(_, kind, folder)| {
                !session.kind.is_empty() && *kind == session.kind && within(&session.cwd, folder)
            })
            .collect::<Vec<_>>();
        let longest = candidates
            .iter()
            .map(|(_, _, f)| f.trim_end_matches('/').len())
            .max();
        let best = candidates
            .iter()
            .filter(|(_, _, f)| Some(f.trim_end_matches('/').len()) == longest)
            .collect::<Vec<_>>();
        let [(name, _, _)] = best.as_slice() else {
            rest.push(session); // none, or ambiguous: light by folder only
            continue;
        };
        if name.is_empty() {
            rest.push(session);
            continue;
        }
        match states.iter_mut().find(|(n, ..)| n == name) {
            Some(entry) if urgency(session.state) > urgency(entry.1) => {
                (entry.1, entry.2) = (session.state, session.id);
            }
            Some(_) => {}
            None => states.push((name.clone(), session.state, session.id)),
        }
    }
    (states, rest)
}

/// Per light source, the most urgent state of the sessions it matches: the most specific
/// folder containing the session's `cwd`, else Every other session when it is on (one entry
/// per session folder). Returns (folder, state, octave) for busy sources only.
/// v7.9 ticket 47: for each `source_states` entry, the programs that reported its sessions
/// (`claude`, `codex`; from each session file's validated kind, "" ones left out), joined
/// "claude+codex"; entries with none known are left out.
pub fn source_kinds(
    sessions: &[Session],
    folders: &[(String, i8)],
    other: Option<i8>,
) -> Vec<(String, String)> {
    source_states(sessions, folders, other)
        .into_iter()
        .filter_map(|(name, _, _)| {
            let mut kinds = (sessions.iter())
                .filter(|s| s.state != AgentState::Idle && !s.kind.is_empty())
                .filter(|s| source_of(&s.cwd, folders, other).as_deref() == Some(name.as_str()))
                .map(|s| s.kind)
                .collect::<Vec<_>>();
            kinds.sort_unstable();
            kinds.dedup();
            (!kinds.is_empty()).then(|| (name, kinds.join("+")))
        })
        .collect()
}
/// A folder row's busy session: its hook session ID, program and state.
pub type FolderSession = (String, &'static str, AgentState);
/// v9 ticket 03: each `source_states` entry's busy sessions.
/// Review: every one counts, "" for a session other apps report, so one row standing for
/// several is never taken for one.
pub fn source_ids(
    sessions: &[Session],
    folders: &[(String, i8)],
    other: Option<i8>,
) -> Vec<(String, Vec<FolderSession>)> {
    source_states(sessions, folders, other)
        .into_iter()
        .map(|(name, _, _)| {
            let ids = (sessions.iter())
                .filter(|s| s.state != AgentState::Idle)
                .filter(|s| source_of(&s.cwd, folders, other).as_deref() == Some(name.as_str()))
                .map(|s| (s.id.clone(), s.kind, s.state))
                .collect();
            (name, ids)
        })
        .collect()
}
/// v9 ticket 152: who said each `source_states` entry's state; left out when its sessions in that
/// state were told by several, without the reason when they give more than one.
pub fn source_said(
    sessions: &[Session],
    folders: &[(String, i8)],
    other: Option<i8>,
) -> Vec<(String, Said)> {
    (source_states(sessions, folders, other).into_iter())
        .filter(|(_, state, _)| *state != AgentState::StatusUnknown)
        .filter_map(|(name, state, _)| {
            let mut said = (sessions.iter())
                .filter(|s| s.state == state)
                .filter(|s| source_of(&s.cwd, folders, other).as_deref() == Some(name.as_str()))
                .map(|s| &s.said);
            let mut all = said.next()?.clone();
            for other in said {
                if other.from != all.from {
                    return None;
                }
                all.reason = all.reason.filter(|why| other.reason.as_ref() == Some(why));
            }
            Some((name, all))
        })
        .collect()
}
/// v9 ticket 03 review: the agent process of hook session `id` (0: none found).
/// A start time, when the file has one, tells a reused PID from the old process.
pub fn session_pid_in(dir: &Path, id: &str) -> Option<u32> {
    if !valid_session_id(id) {
        return None;
    }
    let text = std::fs::read_to_string(dir.join(format!("session-{id}"))).ok()?;
    let fields = text.trim_end_matches('\n').split('\t').collect::<Vec<_>>();
    let pid = fields.get(1)?.parse::<u32>().ok()?;
    let started = match fields.get(5).copied().filter(|at| !at.is_empty()) {
        None => None,
        Some(at) => Some(at.parse::<u64>().ok()?),
    };
    (pid == 0 || process::same_start(pid, started)).then_some(pid)
}
/// The `source_states` entry a session in `cwd` belongs to: the deepest light folder holding
/// it, else (with `other`) its own folder.
pub(crate) fn source_of(cwd: &str, folders: &[(String, i8)], other: Option<i8>) -> Option<String> {
    let folder = (folders.iter())
        .filter(|(folder, _)| within(cwd, folder))
        .max_by_key(|(folder, _)| folder.len());
    match (folder, other) {
        (Some((folder, _)), _) => Some(folder.clone()),
        (None, Some(_)) => Some(cwd.to_owned()),
        (None, None) => None,
    }
}
pub fn source_states(
    sessions: &[Session],
    folders: &[(String, i8)],
    other: Option<i8>,
) -> Vec<(String, AgentState, i8)> {
    // `BUSY` order, matching `lights`: lower index is more urgent.
    let urgency = |state: AgentState| std::cmp::Reverse(state.urgency().unwrap_or(BUSY.len()));
    let mut busy: Vec<(String, AgentState, i8)> = Vec::new();
    for session in sessions.iter().filter(|s| s.state != AgentState::Idle) {
        let folder = folders
            .iter()
            .filter(|(folder, _)| within(&session.cwd, folder))
            .max_by_key(|(folder, _)| folder.len());
        let (name, light) = match (folder, other) {
            (Some((folder, light)), _) => (folder.clone(), *light),
            // Every other session: one entry per project folder, named by it on screen.
            (None, Some(light)) => (session.cwd.clone(), light),
            (None, None) => continue,
        };
        match busy.iter_mut().find(|(n, _, _)| *n == name) {
            Some(entry) if urgency(session.state) > urgency(entry.1) => entry.1 = session.state,
            Some(_) => {}
            None => busy.push((name, session.state, light)),
        }
    }
    busy
}

/// `cwd` is `folder` or inside it, by whole path components.
fn within(cwd: &str, folder: &str) -> bool {
    let folder = folder.trim_end_matches('/');
    cwd == folder
        || cwd
            .strip_prefix(folder)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// Same 5 s limit as the other tmux lookups hooks run (`own_terminal::ask`). `$TMUX` stays,
/// so the query reaches this pane's server.
const PANE_LOOKUP_LIMIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Asks this pane's tmux, and gives up after [`PANE_LOOKUP_LIMIT`].
fn pane_ask(program: &str, args: &[String]) -> Result<String> {
    let never = || false;
    let said = crate::actions::dispatch_bytes(
        crate::program(program),
        args,
        &never,
        1 << 20,
        PANE_LOOKUP_LIMIT,
    )?;
    String::from_utf8(said)
        .map(|said| said.trim_end().to_owned())
        .map_err(Into::into)
}

/// `session<TAB>window` of the pane in $TMUX_PANE, None when there is no such live pane.
fn pane_window() -> Option<String> {
    let pane = std::env::var("TMUX_PANE").ok();
    pane_window_with(pane.as_deref(), &mut pane_ask)
}

/// Looks the pane up through `run`. A tmux that fails or does not answer is no live pane.
fn pane_window_with(pane: Option<&str>, run: crate::own_terminal::Run<'_>) -> Option<String> {
    let pane = pane.filter(|p| !p.is_empty())?;
    let args = crate::actions::strings(&[
        "display-message",
        "-p",
        "-t",
        pane,
        "#{session_name}\t#{window_name}",
    ]);
    run("tmux", &args).ok()
}

fn own_window(pane: Option<&str>, window: &str) -> bool {
    pane == Some(format!("vibe\t{window}").as_str())
}

/// v9 ticket 20: this hook's agent program runs in its own terminal in herdr or Rex.
fn own_terminal(agent: &crate::mappings::Agent) -> bool {
    let Some(leader) = process::terminal_leader(agent_process().0) else {
        return false;
    };
    // A tmux started in there hands its variables to every pane.
    std::env::var_os("TMUX_PANE").is_none()
        && match crate::rex::is(agent.host) {
            true => crate::rex::ours(leader, &agent.window) == Some(true),
            false => agent.host.backend().named && crate::herdr::hook_is_in(&agent.window),
        }
}

/// v9 ticket 105: the agent session this process was started from, as far as it can be told.
#[derive(Clone, Debug, Default)]
pub struct Me {
    /// The agent of VibeConsole's it already is.
    pub agent: Option<String>,
    /// The program it runs (`claude`); "": no agent program started this process.
    pub kind: &'static str,
    /// Its own pane in Orca.
    pub pane: Option<String>,
    /// v9 ticket 191: its own terminal in tmux, herdr or Rex, or why it can't be reached there;
    /// None: it runs in none of them.
    pub place: Option<std::result::Result<Place, String>>,
    /// The folder it works in.
    pub folder: Option<String>,
    /// The agent it was started as, which its reports go by.
    pub named: Option<String>,
}
impl Me {
    pub fn find(config: &crate::mappings::Config) -> Self {
        let (pid, kind) = agent_process();
        // An agent program with no terminal, such as Codex's shared server, keeps the variables of
        // whoever started it; so does all that runs in a tmux, herdr or Rex started in a pane.
        let leader = process::terminal_leader(pid);
        let var = |name: &str| std::env::var(name).ok();
        let place = leader.and_then(|leader| {
            let here = Here {
                leader,
                agents: &config.agents,
                var: &var,
                started_with: &process::environment,
            };
            here.place(&mut crate::own_terminal::ask)
        });
        let nested = (crate::own_terminal::VARIABLES.iter()).any(|n| std::env::var_os(n).is_some());
        let named = var(AGENT_ENV);
        let agent = (config.agents.iter()).find(|a| named.as_ref() == Some(&a.name));
        let agent = agent
            .filter(|a| own_window(pane_window().as_deref(), &a.window) || own_terminal(a))
            .map(|a| a.name.clone());
        let pane = var("ORCA_AGENT_PANE");
        Self {
            agent,
            kind,
            pane: pane.filter(|pane| leader.is_some() && !nested && valid_pane(pane)),
            place,
            folder: process::folder(pid),
            named,
        }
    }
}

/// v9 ticket 184: how long a finished agent says so, also while its terminal is used.
const FINISHED_FOR: std::time::Duration = std::time::Duration::from_secs(5);
/// A new terminal reports the focus it opens with as use, up to a second later.
const OPENING: u64 = 2;

/// Finished agents to clear: a terminal that shows the agent's window was used after `finished`,
/// the time of its report. `used` is from [`tmux_used`].
pub fn attended<'a>(
    agents: &'a [(String, String, AgentState)],
    used: &[(String, u64)],
    finished: impl Fn(&str) -> Option<std::time::SystemTime>,
) -> Vec<&'a str> {
    let seen = |name: &str, window: &str| {
        let Some(at) = finished(name) else {
            return false;
        };
        let second = at
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |at| at.as_secs());
        at.elapsed().is_ok_and(|age| age >= FINISHED_FOR)
            && used.iter().any(|(w, last)| w == window && *last > second)
    };
    agents
        .iter()
        .filter(|(name, w, state)| *state == AgentState::Finished && seen(name, w))
        .map(|(name, _, _)| name.as_str())
        .collect()
}

/// Busy agents whose tmux window is gone (the agent exited, or `tmux kill-server`). Their hooks
/// can no longer report, so the state would stick, and so would the status lights.
/// `alive` answers per window, None when tmux cannot be asked (then nothing is cleared).
pub fn vanished(
    agents: &[(String, String, AgentState)],
    mut alive: impl FnMut(&str) -> Option<bool>,
) -> Vec<&str> {
    agents
        .iter()
        .filter(|(_, window, state)| state.is_busy() && alive(window) == Some(false))
        .map(|(name, _, _)| name.as_str())
        .collect()
}

/// v9 ticket 184: the window each terminal on session `vibe` shows, and the second it was last
/// used. For tmux 3.8 use is a key, a click or a focus report, never what the agent prints or
/// VibeConsole pastes. It asks for focus reports only with the user's `focus-events` on, and
/// calls a terminal that sends none focused: so that word only rules one out.
pub fn tmux_used(tmux: crate::actions::Tmux) -> Vec<(String, u64)> {
    let format = "#{client_activity} #{client_created} #{client_flags} #{window_name}";
    let Ok((true, listed)) = tmux(&["list-clients", "-t", "=vibe", "-F", format]) else {
        return Vec::new();
    };
    let used = |line: &str| {
        let mut parts = line.splitn(4, ' ');
        let mut second = || parts.next()?.parse::<u64>().ok();
        let (used, opened) = (second()?, second()?);
        let focused = parts.next()?.split(',').any(|flag| flag == "focused");
        (focused && used > opened + OPENING).then_some((parts.next()?.to_owned(), used))
    };
    listed.lines().filter_map(used).collect()
}

/// The tempo light per state (ticket 17): slow and fast are the two BPM values in Patterns.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Tempo {
    Off,
    Slow,
    Fast,
}
/// The octave light per state, on the source's own octave (which agent or folder).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Octave {
    Off,
    Steady,
    Blink,
    /// The source's octave and its negative, twice a second ("needs a decision").
    Alternate,
}
pub const TEMPOS: [(&str, Tempo); 3] = [
    ("off", Tempo::Off),
    ("slow", Tempo::Slow),
    ("fast", Tempo::Fast),
];
pub const OCTAVES: [(&str, Octave); 4] = [
    ("off", Octave::Off),
    ("steady", Octave::Steady),
    ("blink", Octave::Blink),
    ("alternate", Octave::Alternate),
];
pub fn tempo_word(value: Tempo) -> &'static str {
    word(&TEMPOS, value)
}
pub fn octave_word(value: Octave) -> &'static str {
    word(&OCTAVES, value)
}
/// Busy states, most urgent first: the order that decides the shared tempo light.
pub const BUSY: [AgentState; 4] = [
    AgentState::NeedsDecision,
    AgentState::NeedsInput,
    AgentState::Thinking,
    AgentState::Finished,
];

/// v7 ticket 86: what a controller's own light shows for a state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Light {
    Off,
    Steady,
    SlowPulse,
    FastBlink,
    /// Once a second.
    Blink,
    /// v7 ticket 133: the controller's slow blink (also its paused light) and fast fade.
    SlowBlink,
    FastPulse,
    /// v7 ticket 134: on and off at the Status light patterns' slow or fast BPM, switched by
    /// VibeConsole itself (`at_tempo`), like the MPK's tempo light.
    TempoSlow,
    TempoFast,
}
/// Every pattern word. The Xbox button light can show all of them.
pub const LIGHTS: [(&str, Light); 9] = [
    ("off", Light::Off),
    ("steady", Light::Steady),
    ("slow-pulse", Light::SlowPulse),
    ("fast-blink", Light::FastBlink),
    ("blink", Light::Blink),
    ("slow-blink", Light::SlowBlink),
    ("fast-pulse", Light::FastPulse),
    ("tempo-slow", Light::TempoSlow),
    ("tempo-fast", Light::TempoFast),
];
/// v7 ticket 133: what a keyboard's on/off lock LED can show; the controller-only modes are
/// left out.
pub const KEYBOARD_LIGHTS: [(&str, Light); 5] = [
    ("off", Light::Off),
    ("steady", Light::Steady),
    ("slow-pulse", Light::SlowPulse),
    ("fast-blink", Light::FastBlink),
    ("blink", Light::Blink),
];
/// v7 ticket 86: a rumble as a state begins. Declared shortest first: `max` picks the longest.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Rumble {
    Off,
    Short,
    Long,
}
pub const RUMBLES: [(&str, Rumble); 3] = [
    ("off", Rumble::Off),
    ("short", Rumble::Short),
    ("long", Rumble::Long),
];
/// The config word for a pattern value (`LIGHTS`, `RUMBLES`, …).
pub fn word<T: PartialEq>(list: &[(&'static str, T)], value: T) -> &'static str {
    list.iter()
        .find(|(_, v)| *v == value)
        .map_or("off", |(w, _)| w)
}
/// The DualSense light-bar colours offered (v7 ticket 86).
pub const COLOURS: [&str; 6] = ["blue", "orange", "red", "green", "purple", "white"];
/// v7 ticket 86: status-light patterns per device, in `BUSY` order, each device with its own
/// switch under the master Status lights switch. The MPK's are `Patterns`.
/// ponytail: the DualSense rows are kept but drive nothing until VibeConsole reads it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DevicePatterns {
    /// MPK, Xbox, DualSense.
    pub on: [bool; 3],
    pub xbox: [(Light, Rumble); 4],
    pub ps5: [(&'static str, Light, Rumble); 4],
    /// v7 ticket 113 (config v26): the computer keyboard's lock-key LED, off until turned on.
    pub keyboard_on: bool,
    pub keyboard: [Light; 4],
    /// v7 ticket 128 (config v28): which keyboard lights show it, in `KEY_LEDS` order. None
    /// chosen: Scroll Lock, else Caps Lock (ticket 113).
    pub keyboard_leds: [bool; 4],
    /// v7 ticket 132 (config v29): the Xbox button light's brightness per state, 0–50.
    pub xbox_brightness: [u8; 4],
    /// v7.7 ticket 199: the RGB devices (`RGB_DEVICES`: keyboard, speakers, mousepad, mouse
    /// logo) follow one shared effect per state and one resting effect; a device's own
    /// set overrides it while it has one. Each device is off until turned on.
    pub rgb_shared: RgbSet,
    pub rgb_devices: [RgbDevice; 4],
    /// v7 ticket 128: the Razer keyboard's brightness while it shows a state (its own comes
    /// back after). v7.7 ticket 209: one per state, in `BUSY` order. The accessories' and the
    /// mouse's brightness are left alone (ticket 189).
    pub rgb_brightness: [u8; 4],
    /// v7.7 ticket 212 (lights.json v3): breath and spectrum run from VibeConsole's one
    /// clock on every RGB device, so they pulse together; off: each device's own firmware
    /// effect, as before.
    pub rgb_in_step: bool,
    /// v7.7 ticket 237 (lights.json v4): the in-step cycle, in ms (1000–20000), for a breath
    /// or spectrum that sets none.
    pub rgb_step_period: u16,
    /// v9 ticket 206 (lights.json v7): a key held down shows on every light that is on.
    pub held_keys: bool,
    /// v7.8 ticket 28 (lights.json v5): the agent each light device follows, in `FOLLOWERS`
    /// order; None: every agent (the most urgent state wins, as before).
    pub follows: [Option<String>; 7],
}
/// v7.8 ticket 28: the light devices that can follow one agent: (lights.json key, name).
pub const FOLLOWERS: [(&str, &str); 7] = [
    ("mpk", "Akai"),
    ("xbox", "Xbox light and rumble"),
    ("keyboard_leds", "Keyboard LEDs"),
    ("keyboard_rgb", "Keyboard RGB"),
    ("speakers_rgb", "Speakers"),
    ("mousepad_rgb", "Mousepad"),
    ("mouse_rgb", "Mouse"),
];

/// v7.7 ticket 212: the cycle of an in-step breath or spectrum that sets none, so the
/// Razer frames and the G502 run at the same speed. Ticket 237: the shipped default of the
/// Status light patterns setting, and what older lights.json files load.
pub const STEP_PERIOD_MS: u16 = 4000;
/// v7.7 ticket 212: an in-step effect at `ms` into its cycle, as the static colour to write
/// now. Breath fades its colour by its form (sine, square, triangle, sawtooth; shark-fin and
/// exponential as sine) up to its intensity; two colours take a cycle each; spectrum turns
/// the hue once a period. None: an effect that isn't stepped (it stays the firmware's).
pub fn rgb_frame(effect: Rgb, ms: u128, default: u16) -> Option<Rgb> {
    let period = |t: Timing| u128::from(t.period.unwrap_or(default).max(1));
    let peak = |t: Timing| f64::from(t.intensity.unwrap_or(100).min(100)) / 100.0;
    let scale = |c: Colour, level: f64| c.map(|v| (f64::from(v) * level).round() as u8);
    let fade = |x: f64, form: Option<u8>| match form.map(|f| FORMS[usize::from(f) % FORMS.len()]) {
        Some("square") => f64::from(u8::from(x < 0.5)),
        Some("triangle") => 1.0 - (2.0 * x - 1.0).abs(),
        Some("sawtooth") => x,
        _ => (1.0 - (std::f64::consts::TAU * x).cos()) / 2.0,
    };
    let phase = |p: u128| (ms % p) as f64 / p as f64;
    Some(Rgb::Static(match effect {
        Rgb::Breath(c, t) => scale(c, fade(phase(period(t)), t.form) * peak(t)),
        Rgb::BreathTwo(a, b) => {
            let p = period(Timing::default());
            let c = if ms % (2 * p) < p { a } else { b };
            scale(c, fade(phase(p), None))
        }
        Rgb::Spectrum(t) => {
            let h = phase(period(t)) * 6.0;
            let x = 1.0 - (h % 2.0 - 1.0).abs();
            let (r, g, b) = match h as u8 {
                0 => (1.0, x, 0.0),
                1 => (x, 1.0, 0.0),
                2 => (0.0, 1.0, x),
                3 => (0.0, x, 1.0),
                4 => (x, 0.0, 1.0),
                _ => (1.0, 0.0, x),
            };
            let k = peak(t) * 255.0;
            [r, g, b].map(|v: f64| (v * k).round() as u8)
        }
        _ => return None,
    }))
}
/// v7.7 ticket 212: what the G502 is sent for an in-step effect: breath and spectrum get the
/// period the Razer frames use, so it pulses at their speed.
pub fn in_step_mouse(effect: Rgb, default: u16) -> Rgb {
    let fill = |t: Timing| Timing {
        period: Some(t.period.unwrap_or(default)),
        ..t
    };
    match effect {
        Rgb::Breath(c, t) => Rgb::Breath(c, fill(t)),
        Rgb::Spectrum(t) => Rgb::Spectrum(fill(t)),
        other => other,
    }
}
/// v7.7 ticket 199: an effect per busy state (`BUSY` order) and the resting effect shown
/// when idle, paused and after quit. The G502 logo rests on its own stored lighting instead.
#[derive(Clone, Copy, Debug, serde::Deserialize, Eq, PartialEq, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct RgbSet {
    pub rest: Rgb,
    #[serde(with = "crate::config::files::by_state")]
    pub states: [Rgb; 4],
}
/// v7.7 ticket 199: an RGB device's switch and its own set, which overrides the shared one.
#[derive(Clone, Copy, Debug, serde::Deserialize, Eq, PartialEq, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct RgbDevice {
    pub on: bool,
    #[serde(deserialize_with = "crate::config::files::nullable")]
    pub own: Option<RgbSet>,
}
impl DevicePatterns {
    /// The set an RGB device shows: its own, else the shared one.
    pub fn rgb_set(&self, device: usize) -> RgbSet {
        self.rgb_devices[device].own.unwrap_or(self.rgb_shared)
    }
}
/// v7.7 ticket 199: the RGB devices: config key, name shown, and the effects each shows
/// (ticket 193's table: OpenRazer 3.12.4 files, logirgb 0.6.0's logo zone). The Firefly's
/// reactive lights only on a trigger VibeConsole doesn't send, so it isn't offered.
pub const RGB_DEVICES: [(&str, &str, &[RgbKind]); 4] = {
    use RgbKind::*;
    [
        (
            "keyboard_rgb",
            "Keyboard RGB (Razer, needs OpenRazer's driver)",
            &[
                Off,
                Static,
                Breath,
                BreathTwo,
                BreathRandom,
                Reactive,
                Wave,
                Spectrum,
            ],
        ),
        (
            "speakers_rgb",
            "Speakers RGB (Razer Nommo)",
            &[Off, Static, Breath, BreathTwo, BreathRandom, Wave, Spectrum],
        ),
        (
            "mousepad_rgb",
            "Mousepad RGB (Razer Firefly)",
            &[Off, Static, Breath, BreathTwo, BreathRandom, Wave, Spectrum],
        ),
        (
            "mouse_rgb",
            "Mouse light (Logitech G502 logo, needs logirgb)",
            &[Off, Static, Breath, Spectrum],
        ),
    ]
};
/// v7.7 ticket 199: the effects every switched-on device shows (all four when none is on),
/// in `RGB_KINDS` order: what the shared set offers, so no device goes dark.
pub fn shared_kinds(devices: &[RgbDevice; 4]) -> Vec<RgbKind> {
    let any_on = devices.iter().any(|d| d.on);
    RGB_KINDS
        .iter()
        .map(|(_, _, k)| *k)
        .filter(|k| {
            RGB_DEVICES
                .iter()
                .zip(devices)
                .filter(|(_, d)| d.on || !any_on)
                .all(|((_, _, kinds), _)| kinds.contains(k))
        })
        .collect()
}
/// v7.7 ticket 189: the Razer accessories under OpenRazer's `razeraccessory` driver: the
/// config word, the name shown, and what its `device_type` contains.
/// ponytail: matched by model name (the user's Nommo Chroma and Firefly V2); add a
/// Goliathus or Strider here when someone has one.
pub const ACCESSORIES: [(&str, &str, &str); 2] = [
    ("speakers-rgb", "Speakers RGB (Razer Nommo)", "Nommo"),
    ("mousepad-rgb", "Mousepad RGB (Razer Firefly)", "Firefly"),
];
/// v7.7 ticket 199: a colour, red, green and blue.
pub type Colour = [u8; 3];
/// v7.7 ticket 199: the G502 logo's breathe and cycle settings (logirgb 0.6.0); None: as
/// the mouse has it. The Razer devices take no timing (their breath speed is in firmware).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Timing {
    /// 1000–20000 ms.
    pub period: Option<u16>,
    /// An index into `FORMS`.
    pub form: Option<u8>,
    /// 1–100 %.
    pub intensity: Option<u8>,
}
/// logirgb's breathe waveforms.
pub const FORMS: [&str; 7] = [
    "default",
    "sine",
    "square",
    "triangle",
    "sawtooth",
    "shark-fin",
    "exponential",
];
/// v7.7 ticket 199: an RGB effect with its settings (ticket 193's research). A setting left
/// None keeps what VibeConsole did before: reactive speed 2, wave direction 1, the logo's
/// own timing.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Rgb {
    Off,
    Static(Colour),
    Breath(Colour, Timing),
    /// Razer only: two colours in turn.
    BreathTwo(Colour, Colour),
    /// Razer only: random colours.
    BreathRandom,
    /// Speed 1 (short) – 4 (long).
    Reactive(Colour, Option<u8>),
    /// Direction 1 or 2.
    Wave(Option<u8>),
    Spectrum(Timing),
}
impl Rgb {
    pub const SPECTRUM: Rgb = Rgb::Spectrum(Timing {
        period: None,
        form: None,
        intensity: None,
    });
    /// v9 ticket 17: the same effect in `colour`; one that has no colour of its own is steady.
    pub const fn in_colour(self, colour: Colour) -> Rgb {
        match self {
            Self::Off => Self::Off,
            Self::Breath(_, timing) => Self::Breath(colour, timing),
            Self::BreathTwo(_, second) => Self::BreathTwo(colour, second),
            Self::Reactive(_, speed) => Self::Reactive(colour, speed),
            Self::Static(_) | Self::BreathRandom | Self::Wave(_) | Self::Spectrum(_) => {
                Self::Static(colour)
            }
        }
    }
    /// v9 ticket 13: the one colour it shows, if it has one.
    pub const fn colour(self) -> Option<Colour> {
        match self {
            Self::Off => Some([0; 3]),
            Self::Static(c) | Self::Breath(c, _) | Self::BreathTwo(c, _) => Some(c),
            Self::BreathRandom | Self::Reactive(..) | Self::Wave(_) | Self::Spectrum(_) => None,
        }
    }
}
/// v7.7 ticket 199: an effect without its settings, as picked first in the menu.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RgbKind {
    Off,
    Static,
    Breath,
    BreathTwo,
    BreathRandom,
    Reactive,
    Wave,
    Spectrum,
}
/// Each kind: its word in an effect, its menu label.
pub const RGB_KINDS: [(&str, &str, RgbKind); 8] = [
    ("off", "off", RgbKind::Off),
    ("static", "static: one colour", RgbKind::Static),
    (
        "breath",
        "breath: one colour fading in and out",
        RgbKind::Breath,
    ),
    ("breath", "breath: two colours in turn", RgbKind::BreathTwo),
    ("breath", "breath: random colours", RgbKind::BreathRandom),
    (
        "reactive",
        "reactive: lights on each key press",
        RgbKind::Reactive,
    ),
    ("wave", "wave: colours moving across", RgbKind::Wave),
    ("spectrum", "spectrum: a colour cycle", RgbKind::Spectrum),
];
pub fn rgb_kind(effect: Rgb) -> RgbKind {
    match effect {
        Rgb::Off => RgbKind::Off,
        Rgb::Static(_) => RgbKind::Static,
        Rgb::Breath(..) => RgbKind::Breath,
        Rgb::BreathTwo(..) => RgbKind::BreathTwo,
        Rgb::BreathRandom => RgbKind::BreathRandom,
        Rgb::Reactive(..) => RgbKind::Reactive,
        Rgb::Wave(_) => RgbKind::Wave,
        Rgb::Spectrum(_) => RgbKind::Spectrum,
    }
}
/// A colour as `#rrggbb`.
pub fn colour_word(c: Colour) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}
/// v7.7 ticket 199: a colour as `#rrggbb`, `r,g,b` (each 0–255) or one of `COLOURS`, or
/// why not.
/// v7.7 ticket 207: one of a colour's Red, Green or Blue, typed as a whole number 0–255; a
/// wrong one is refused with the reason.
pub fn parse_channel(name: &str, text: &str) -> Result<u8> {
    let text = text.trim();
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(
            format!("{name}: {text:?} isn't a number; type a whole number from 0 to 255").into(),
        );
    }
    text.parse::<u16>()
        .ok()
        .and_then(|n| u8::try_from(n).ok())
        .ok_or_else(|| {
            format!("{name}: {text} is over 255; type a whole number from 0 to 255").into()
        })
}
pub fn parse_colour(text: &str) -> Result<Colour> {
    let text = text.trim();
    if let Some(name) = COLOURS.iter().find(|c| **c == text) {
        return Ok(rgb_bytes(name));
    }
    if let Some(hex) = text.strip_prefix('#') {
        if hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).expect("hex digits");
            return Ok([byte(0), byte(2), byte(4)]);
        }
        return Err(
            format!("{text} isn't a colour: #rrggbb takes six hex digits, 0–9 and a–f").into(),
        );
    }
    let parts = text.split(',').map(str::trim).collect::<Vec<_>>();
    let digits = |p: &&str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
    if parts.len() == 3 && parts.iter().all(digits) {
        let mut out = [0u8; 3];
        for (slot, part) in out.iter_mut().zip(&parts) {
            *slot = part.parse().map_err(|_| {
                format!("{text} isn't a colour: each of r,g,b is 0–255, not {part}")
            })?;
        }
        return Ok(out);
    }
    Err(format!(
        "{text} isn't a colour: type #rrggbb, r,g,b (each 0–255) or one of {}",
        COLOURS.join(", ")
    )
    .into())
}
/// The effect as its config word: `off`, `static #ff0000`, `breath #0000ff period=3000`,
/// `breath #ff0000 #0000ff`, `breath random`, `reactive #ffffff speed=3`,
/// `wave direction=2`, `spectrum intensity=50`. Settings left as they were are left out.
pub fn rgb_word(effect: Rgb) -> String {
    let timing = |t: Timing| {
        let mut out = String::new();
        if let Some(p) = t.period {
            out += &format!(" period={p}");
        }
        if let Some(f) = t.form {
            out += &format!(" form={}", FORMS[usize::from(f) % FORMS.len()]);
        }
        if let Some(i) = t.intensity {
            out += &format!(" intensity={i}");
        }
        out
    };
    match effect {
        Rgb::Off => "off".into(),
        Rgb::Static(c) => format!("static {}", colour_word(c)),
        Rgb::Breath(c, t) => format!("breath {}{}", colour_word(c), timing(t)),
        Rgb::BreathTwo(a, b) => format!("breath {} {}", colour_word(a), colour_word(b)),
        Rgb::BreathRandom => "breath random".into(),
        Rgb::Reactive(c, speed) => format!(
            "reactive {}{}",
            colour_word(c),
            speed.map_or(String::new(), |s| format!(" speed={s}"))
        ),
        Rgb::Wave(d) => format!(
            "wave{}",
            d.map_or(String::new(), |d| format!(" direction={d}"))
        ),
        Rgb::Spectrum(t) => format!("spectrum{}", timing(Timing { form: None, ..t })),
    }
}
/// v7.7 ticket 210: a colour as shown: its name when its bytes equal a named colour, else
/// `custom #rrggbb`.
pub fn colour_name(c: Colour) -> String {
    match COLOURS.iter().find(|n| rgb_bytes(n) == c) {
        Some(n) => n[..1].to_uppercase() + &n[1..],
        None => format!("custom {}", colour_word(c)),
    }
}
/// v7.7 ticket 210: the effect as shown on screen: `Static · White`,
/// `Breath · Blue · 5 s · sine · 25%`, `Spectrum · 1 s`. The config keeps `rgb_word`.
pub fn rgb_name(effect: Rgb) -> String {
    let timing = |t: Timing| {
        let mut out = Vec::new();
        if let Some(p) = t.period {
            out.push(format!("{} s", f64::from(p) / 1000.0));
        }
        if let Some(f) = t.form {
            out.push(FORMS[usize::from(f) % FORMS.len()].to_owned());
        }
        if let Some(i) = t.intensity {
            out.push(format!("{i}%"));
        }
        out
    };
    let parts = match effect {
        Rgb::Off => vec!["Off".into()],
        Rgb::Static(c) => vec!["Static".into(), colour_name(c)],
        Rgb::Breath(c, t) => [vec!["Breath".into(), colour_name(c)], timing(t)].concat(),
        Rgb::BreathTwo(a, b) => vec![
            "Breath".into(),
            format!("{} and {}", colour_name(a), colour_name(b)),
        ],
        Rgb::BreathRandom => vec!["Breath".into(), "random colours".into()],
        Rgb::Reactive(c, s) => [
            vec!["Reactive".into(), colour_name(c)],
            s.map(|s| format!("speed {s}")).into_iter().collect(),
        ]
        .concat(),
        Rgb::Wave(d) => [
            vec!["Wave".into()],
            d.map(|d| format!("direction {d}")).into_iter().collect(),
        ]
        .concat(),
        Rgb::Spectrum(t) => [vec!["Spectrum".into()], timing(Timing { form: None, ..t })].concat(),
    };
    parts.join(" · ")
}
/// v7.7 ticket 199: an effect word, checked in full; also the older `static-red` words
/// (config v32–34), whose named colour becomes its RGB.
pub fn parse_rgb(word: &str) -> Result<Rgb> {
    let fail =
        |why: &str| -> Box<dyn std::error::Error> { format!("RGB effect {word:?}: {why}").into() };
    let mut parts = word.split_whitespace();
    let head = parts.next().ok_or_else(|| fail("is empty"))?;
    let alone = parts.clone().next().is_none();
    if let Some((kind, name)) = head.split_once('-').filter(|_| alone) {
        let colour = COLOURS
            .iter()
            .find(|c| **c == name)
            .map(|c| rgb_bytes(c))
            .ok_or_else(|| fail(&format!("colour must be one of {}", COLOURS.join(", "))))?;
        return match kind {
            "static" => Ok(Rgb::Static(colour)),
            "breath" => Ok(Rgb::Breath(colour, Timing::default())),
            "reactive" => Ok(Rgb::Reactive(colour, None)),
            _ => Err(fail(
                "must be off, static, breath, reactive, wave or spectrum",
            )),
        };
    }
    let (mut colours, mut settings) = (Vec::new(), Vec::new());
    let mut random = false;
    for part in parts {
        match part.split_once('=') {
            Some(pair) => settings.push(pair),
            None if part == "random" => random = true,
            None => colours.push(parse_colour(part).map_err(|e| fail(&e.to_string()))?),
        }
    }
    let number = |key: &str, value: &str, low: u16, high: u16| -> Result<u16> {
        value
            .parse::<u16>()
            .ok()
            .filter(|n| (low..=high).contains(n))
            .ok_or_else(|| fail(&format!("{key} must be {low}–{high}, not {value}")))
    };
    let allowed: &[&str] = match head {
        "breath" => &["period", "form", "intensity"],
        "spectrum" => &["period", "intensity"],
        "reactive" => &["speed"],
        "wave" => &["direction"],
        _ => &[],
    };
    let mut timing = Timing::default();
    let (mut speed, mut direction) = (None, None);
    for (key, value) in settings {
        if !allowed.contains(&key) {
            return Err(fail(&format!("{head} has no {key} setting")));
        }
        match key {
            "period" => timing.period = Some(number(key, value, 1000, 20000)?),
            "intensity" => timing.intensity = Some(number(key, value, 1, 100)? as u8),
            "form" => {
                let f = FORMS
                    .iter()
                    .position(|f| *f == value)
                    .ok_or_else(|| fail(&format!("form must be one of {}", FORMS.join(", "))))?;
                timing.form = Some(f as u8);
            }
            "speed" => speed = Some(number(key, value, 1, 4)? as u8),
            _ => direction = Some(number(key, value, 1, 2)? as u8),
        }
    }
    Ok(match (head, colours.as_slice(), random) {
        ("off", [], false) => Rgb::Off,
        ("static", [c], false) => Rgb::Static(*c),
        ("breath", [c], false) => Rgb::Breath(*c, timing),
        ("breath", [a, b], false) => Rgb::BreathTwo(*a, *b),
        ("breath", [], true) => Rgb::BreathRandom,
        ("reactive", [c], false) => Rgb::Reactive(*c, speed),
        ("wave", [], false) => Rgb::Wave(direction),
        ("spectrum", [], false) => Rgb::Spectrum(timing),
        ("off" | "static" | "breath" | "reactive" | "wave" | "spectrum", ..) => {
            return Err(fail("wrong colours for this effect"));
        }
        _ => {
            return Err(fail(
                "must be off, static, breath, reactive, wave or spectrum",
            ));
        }
    })
}
/// A colour name's red, green and blue: the named shortcuts in `COLOURS`, saved as their
/// RGB (ticket 199).
pub fn rgb_bytes(colour: &str) -> [u8; 3] {
    match colour {
        "blue" => [0, 0, 255],
        "orange" => [255, 128, 0],
        "red" => [255, 0, 0],
        "green" => [0, 255, 0],
        "purple" => [128, 0, 255],
        _ => [255, 255, 255],
    }
}
/// v7 ticket 128: the RGB effect for these source states: the most urgent busy state's.
/// None when nothing is busy (the resting effect then shows).
pub fn rgb_for(states: &[AgentState], set: &RgbSet) -> Option<Rgb> {
    Some(set.states[busy_index(states)?])
}
/// The most urgent busy state among `states`, as its place in `BUSY`; None when all idle.
pub fn busy_index(states: &[AgentState]) -> Option<usize> {
    BUSY.iter().position(|s| states.contains(s))
}
/// The keyboard lights a pattern can use (v7 ticket 128): lock-key LEDs, then a Razer
/// keyboard's M (macro) light through OpenRazer's driver.
pub const KEY_LEDS: [&str; 4] = ["scroll", "caps", "num", "macro"];
impl Default for DevicePatterns {
    /// v7.7 ticket 195: the shipped `lights.json` (`core/defaults/`), not code.
    fn default() -> Self {
        crate::config::shipped_lights().devices.clone()
    }
}
/// xone's Xbox button light brightness at start-up, and its maximum (`GIP_LED_BRIGHTNESS_MAX`).
pub const XBOX_BRIGHTNESS: u8 = 20;
pub const XBOX_MAX_BRIGHTNESS: u8 = 50;
/// Why a keyboard row can't take this pattern word (v7 ticket 133).
pub fn keyboard_light_error(word: &str) -> String {
    let words = KEYBOARD_LIGHTS.iter().map(|(w, _)| *w).collect::<Vec<_>>();
    let (last, rest) = words.split_last().expect("keyboard patterns");
    format!(
        "keyboard light must be {} or {last}, not {word} (a lock LED is only on or off)",
        rest.join(", ")
    )
}
impl DevicePatterns {
    pub fn validate(&self) -> Result<()> {
        // v7.8 ticket 28: an agent's name (an unknown one shows every agent, with a notice).
        for ((key, _), name) in FOLLOWERS.iter().zip(&self.follows) {
            if let Some(name) = name
                && !crate::mappings::simple_name(name)
            {
                let what = format!("lights: follows {name:?}: not an agent name");
                return Err(at(format!("follows.{key}"))(what));
            }
        }
        for (i, state) in BUSY.iter().enumerate() {
            let light = self.keyboard[i];
            if !KEYBOARD_LIGHTS.iter().any(|(_, k)| *k == light) {
                let what = keyboard_light_error(word(&LIGHTS, light));
                return Err(at(format!("keyboard_leds.states.{state}"))(what));
            }
            let b = self.xbox_brightness[i];
            if b > XBOX_MAX_BRIGHTNESS {
                let what =
                    format!("Xbox light brightness must be 0–{XBOX_MAX_BRIGHTNESS}, not {b}");
                return Err(at(format!("xbox.states.{state}.brightness"))(what));
            }
            let (c, ..) = self.ps5[i];
            if !COLOURS.contains(&c) {
                let words = COLOURS.join(", ");
                let what = format!("light-bar colour must be one of {words}, not {c}");
                return Err(at(format!("ps5.states.{state}.colour"))(what));
            }
        }
        Ok(())
    }
}
/// v7 ticket 113: the keyboard LED's pattern for these source states: the most urgent busy
/// state's, as on the MPK and the Xbox button. None when nothing is busy (the LED then
/// shows the real lock state).
pub fn keyboard_light(states: &[AgentState], patterns: &DevicePatterns) -> Option<Light> {
    let busy = BUSY.iter().position(|s| states.contains(s))?;
    Some(patterns.keyboard[busy])
}
/// Whether a one-LED pattern is lit `ms` milliseconds in: blink once a second, fast blink
/// four times a second, slow pulse once every two seconds.
pub fn light_on(light: Light, ms: u64) -> bool {
    match light {
        Light::Off => false,
        Light::Steady => true,
        Light::Blink => ms % 1000 < 500,
        Light::FastBlink => ms % 250 < 125,
        Light::SlowPulse => ms % 2000 < 1000,
        // Not in `KEYBOARD_LIGHTS`, so a keyboard never gets them; the nearest on/off.
        Light::SlowBlink | Light::TempoSlow => ms % 2000 < 1000,
        Light::FastPulse | Light::TempoFast => ms % 500 < 250,
    }
}
/// v7 ticket 134: the shortest on or off time for a light VibeConsole switches itself, so it
/// sends at most 8 changes a second whatever the tempo.
pub const TEMPO_MIN_MS: u64 = 125;
/// v7 ticket 134: whether a light blinking at `bpm` is lit `ms` milliseconds in: on for the
/// first half of each beat, as the MPK's tempo light. Beats shorter than 250 ms are capped.
pub fn tempo_on(bpm: u16, ms: u64) -> bool {
    let beat = (60_000 / u64::from(bpm.max(1))).max(2 * TEMPO_MIN_MS);
    ms % beat < beat / 2
}
/// v7 ticket 134: a tempo pattern as the steady or off it shows at `ms`; others unchanged.
pub fn at_tempo(light: Light, ms: u64, patterns: &Patterns) -> Light {
    let bpm = match light {
        Light::TempoSlow => patterns.slow,
        Light::TempoFast => patterns.fast,
        other => return other,
    };
    if tempo_on(bpm, ms) {
        Light::Steady
    } else {
        Light::Off
    }
}
/// v9 ticket 13: the colour that stands out on `behind`: white, or blue on a bright one.
pub fn held_colour(behind: [u8; 3]) -> [u8; 3] {
    let [r, g, b] = behind.map(u32::from);
    match 299 * r + 587 * g + 114 * b < 128_000 {
        true => [255; 3],
        false => [0, 0, 255],
    }
}
/// The Xbox button light for these source states (v7 ticket 86): the pattern of the most
/// urgent busy state, in `BUSY` order as on the MPK; "off" turns it off. None when no source
/// is busy: the plain running light shows.
/// With its brightness (v7 ticket 132).
pub fn xbox_light(states: &[AgentState], patterns: &DevicePatterns) -> Option<(Light, u8)> {
    let busy = BUSY.iter().position(|s| states.contains(s))?;
    Some((patterns.xbox[busy].0, patterns.xbox_brightness[busy]))
}
/// The rumble due now: the longest of the states that sources newly entered.
pub fn rumble_for(
    before: &[(String, AgentState)],
    now: &[(String, AgentState)],
    patterns: &DevicePatterns,
) -> Rumble {
    now.iter()
        .filter(|(name, state)| {
            before
                .iter()
                .find(|(n, _)| n == name)
                .is_none_or(|(_, was)| was != state)
        })
        .filter_map(|(_, state)| state.urgency())
        .map(|i| patterns.xbox[i].1)
        .max()
        .unwrap_or(Rumble::Off)
}

/// Ticket 17: what each busy state shows, in `BUSY` order, and the two tempos.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Patterns {
    pub slow: u16,
    pub fast: u16,
    pub states: [(Tempo, Octave); 4],
}
impl Default for Patterns {
    /// v7.7 ticket 195: the shipped `lights.json` (`core/defaults/`), not code.
    fn default() -> Self {
        crate::config::shipped_lights().patterns
    }
}
impl Patterns {
    pub fn validate(self) -> Result<Self> {
        for (field, tempo) in [("slow", self.slow), ("fast", self.fast)] {
            if !(1..=300).contains(&tempo) {
                return Err(at(field)("status light tempos must be 1–300 BPM"));
            }
        }
        Ok(self)
    }
}

/// A source's octave light (an agent or a folder): ±1..±4.
pub fn valid_octave(octave: i8) -> Result<i8> {
    if octave == 0 || !(-4..=4).contains(&octave) {
        return Err("status light octave must be ±1..±4".into());
    }
    Ok(octave)
}

/// Busy sources (state, octave) to tempo/arpeggiator/octave settings; None when every source
/// is idle, so the program's own feedback shows. `millis` drives the blinking.
/// - Tempo: the most urgent busy state whose pattern has a tempo sets it; none: arpeggiator off.
/// - Octave: alternate > steady > blink. Sources showing the winning pattern take turns once a
///   second; blink with one source flashes its octave against 0; alternate flips the shown
///   octave's sign twice a second.
// ponytail: one-second turns and the half-second flip are not yet checked on hardware
// (archive/tests/v5/07 gate unrecorded); retune from its measured limit.
pub fn lights(sources: &[(AgentState, i8)], patterns: &Patterns, millis: u128) -> Option<Settings> {
    let busy = sources
        .iter()
        .filter_map(|(state, octave)| {
            let index = state.urgency()?;
            Some((patterns.states[index], *octave))
        })
        .collect::<Vec<_>>();
    if busy.is_empty() {
        return None;
    }
    let tempo = BUSY
        .iter()
        .enumerate()
        .filter(|(i, s)| {
            sources.iter().any(|(state, _)| state == *s) && patterns.states[*i].0 != Tempo::Off
        })
        .map(|(i, _)| match patterns.states[i].0 {
            Tempo::Fast => patterns.fast,
            _ => patterns.slow,
        })
        .next();
    let rank = |octave: Octave| match octave {
        Octave::Off => 0,
        Octave::Blink => 1,
        Octave::Steady => 2,
        Octave::Alternate => 3,
    };
    let best = busy.iter().map(|((_, o), _)| *o).max_by_key(|o| rank(*o));
    let voices = busy
        .iter()
        .filter(|((_, o), _)| Some(*o) == best)
        .map(|(_, octave)| *octave)
        .collect::<Vec<_>>();
    let turn = voices
        .get((millis / 1000) as usize % voices.len().max(1))
        .copied();
    let octave = match (best, turn) {
        (Some(Octave::Alternate), Some(o)) if (millis / 500) % 2 == 1 => -o,
        (Some(Octave::Blink), Some(_)) if voices.len() == 1 && (millis / 1000) % 2 == 1 => 0,
        (Some(Octave::Off), _) | (_, None) => 0,
        (_, Some(o)) => o,
    };
    Some(Settings {
        octave: Some(octave),
        tempo,
        arp: Some(tempo.is_some()),
    })
}

/// (event, matcher, state) per agent tool; both the shown hooks and the installer use them.
/// SessionEnd and Oh My Pi's session_shutdown report idle: the agent is gone and nothing
/// waits on it any more.
type Events = [(&'static str, Option<&'static str>, AgentState)];
const CLAUDE: &Events = &[
    ("UserPromptSubmit", None, AgentState::Thinking),
    // Ticket 17: a multiple-choice question is a decision; a tool approval reports at once
    // (Notification's permission_prompt waits about six seconds); any finished tool means
    // the agent works again.
    (
        "PreToolUse",
        Some("AskUserQuestion"),
        AgentState::NeedsDecision,
    ),
    ("PermissionRequest", None, AgentState::NeedsInput),
    ("PostToolUse", None, AgentState::Thinking),
    (
        "Notification",
        Some("elicitation_dialog|elicitation_url_dialog"),
        AgentState::NeedsInput,
    ),
    ("Stop", None, AgentState::Finished),
    ("SessionEnd", None, AgentState::Idle),
];
const CODEX: &Events = &[
    ("UserPromptSubmit", None, AgentState::Thinking),
    ("PermissionRequest", None, AgentState::NeedsInput),
    ("PostToolUse", None, AgentState::Thinking),
    ("Stop", None, AgentState::Finished),
    ("SessionEnd", None, AgentState::Idle),
];
/// Oh My Pi has no JSON hooks: its extension ([`OMP_EXTENSION`]) sends these event names,
/// `tool_call` only for its `ask` tool (the matcher).
const OMP: &Events = &[
    ("agent_start", None, AgentState::Thinking),
    ("tool_call", Some("ask"), AgentState::NeedsDecision),
    ("tool_approval_requested", None, AgentState::NeedsInput),
    ("tool_result", None, AgentState::Thinking),
    ("agent_end", None, AgentState::Finished),
    ("session_shutdown", None, AgentState::Idle),
];
/// The extension VibeConsole installs for Oh My Pi: its hooks and its status line.
pub const OMP_EXTENSION: &str = include_str!("../agents/omp.ts");
/// v9 ticket 25: Pi's events, sent by [`PI_EXTENSION`]
/// (https://docs.pi.dev/latest/extensions). `agent_end` isn't its end: a retry or a queued
/// message can follow. Pi asks nothing itself; its extensions' dialogs do.
const PI: &Events = &[
    ("session_start", None, AgentState::Idle),
    ("agent_start", None, AgentState::Thinking),
    ("ui_prompt_start", None, AgentState::NeedsInput),
    ("ui_prompt_end", None, AgentState::Thinking),
    ("tool_result", None, AgentState::Thinking),
    ("agent_settled", None, AgentState::Finished),
    ("session_shutdown", None, AgentState::Idle),
];
pub const PI_EXTENSION: &str = include_str!("../agents/pi.ts");
/// v9 ticket 25: OpenCode 2's events, sent by [`OPENCODE_PLUGIN`]
/// (https://opencode.ai/docs/build/plugins/cli); `session.shown` (an idle one) and `tui.closed`
/// (the window closed or left the session) are the plugin's own. A form is OpenCode's question to the user.
const OPENCODE: &Events = &[
    ("session.shown", None, AgentState::Idle),
    ("session.execution.started", None, AgentState::Thinking),
    ("permission.asked", None, AgentState::NeedsInput),
    ("permission.replied", None, AgentState::Thinking),
    ("form.created", None, AgentState::NeedsDecision),
    ("form.replied", None, AgentState::Thinking),
    ("form.cancelled", None, AgentState::Thinking),
    ("session.tool.success", None, AgentState::Thinking),
    ("session.tool.failed", None, AgentState::Thinking),
    ("session.execution.succeeded", None, AgentState::Finished),
    ("session.execution.failed", None, AgentState::Finished),
    ("session.execution.interrupted", None, AgentState::Finished),
    ("tui.closed", None, AgentState::Idle),
];
pub const OPENCODE_PLUGIN: &str = include_str!("../agents/opencode.js");

/// How an agent tool takes VibeConsole's hooks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Install {
    /// Merged into its JSON settings file.
    Json,
    /// A file of its own holding exactly this text.
    File(&'static str),
}

/// v7.8 ticket 74: an agent tool whose hooks report to VibeConsole: its name, its program,
/// the settings file it reads hooks from, and the hooks VibeConsole puts there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tool {
    pub name: &'static str,
    pub program: &'static str,
    /// The variable naming its settings folder, and the folder under HOME without it.
    pub(crate) folder_variable: &'static str,
    pub folder: &'static str,
    pub file: &'static str,
    events: &'static Events,
    install: Install,
    /// Said after an install, before "Restart running agents".
    install_note: &'static str,
    /// Its status line reports context and tokens (v7.7 ticket 162).
    pub statusline: bool,
}
/// Another agent that can report needs one entry here (and, to be installed or asked from
/// VibeConsole, one in `mappings::AgentKind`).
pub const TOOLS: [Tool; 5] = [
    Tool {
        name: "Claude Code",
        program: "claude",
        folder_variable: "CLAUDE_CONFIG_DIR",
        folder: ".claude",
        file: "settings.json",
        events: CLAUDE,
        install: Install::Json,
        install_note: "",
        statusline: true,
    },
    Tool {
        name: "Codex",
        program: "codex",
        folder_variable: "CODEX_HOME",
        folder: ".codex",
        file: "hooks.json",
        events: CODEX,
        install: Install::Json,
        install_note: ". Codex runs new hooks only after you trust them in Codex",
        statusline: false,
    },
    // Its extension shows `vibeconsole statusline` itself; nothing goes in a settings file.
    Tool {
        name: "Oh My Pi",
        program: "omp",
        folder_variable: "PI_CODING_AGENT_DIR",
        folder: ".omp/agent",
        file: "extensions/vibeconsole.ts",
        events: OMP,
        install: Install::File(OMP_EXTENSION),
        install_note: "",
        statusline: false,
    },
    // Not Oh My Pi's file name: with PI_CODING_AGENT_DIR set the two share a folder.
    Tool {
        name: "Pi",
        program: "pi",
        folder_variable: "PI_CODING_AGENT_DIR",
        folder: ".pi/agent",
        file: "extensions/vibeconsole-pi.ts",
        events: PI,
        install: Install::File(PI_EXTENSION),
        install_note: "",
        statusline: false,
    },
    // OpenCode loads a folder's `tui` file as a terminal plugin.
    Tool {
        name: "OpenCode",
        program: "opencode",
        folder_variable: "OPENCODE_CONFIG_DIR",
        folder: ".config/opencode",
        file: "plugins/vibeconsole/tui.js",
        events: OPENCODE,
        install: Install::File(OPENCODE_PLUGIN),
        install_note: ". It needs OpenCode 2",
        statusline: false,
    },
];
/// The agent programs whose hooks report sessions.
fn programs() -> impl Iterator<Item = &'static str> {
    TOOLS.iter().map(|tool| tool.program)
}

impl Tool {
    /// The hooks to paste into its settings file, or its whole extension file.
    pub fn hooks(self) -> String {
        match self.install {
            Install::Json => hooks(self),
            Install::File(text) => text.into(),
        }
    }
    /// The Agents setup's words for what Install does, and its button.
    pub fn install_words(self) -> (&'static str, &'static str) {
        match self.install {
            Install::Json => (
                "Install merges only the missing entries (replacing VibeConsole's old agent-status ones), after a backup; `vibeconsole` must be on PATH. Remove takes only VibeConsole's entries out again, after a backup, and puts back a status line it had replaced.",
                "Install (merge, with backup)",
            ),
            Install::File(_) => (
                "Install writes VibeConsole's extension, a file of its own: the agent's state and numbers. A changed copy is backed up first; `vibeconsole` must be on PATH. Copy puts the extension on the clipboard. Nothing else of the agent's is changed.",
                "Install (with backup)",
            ),
        }
    }
    /// Whether Agents shows the hooks themselves (a whole extension file is too long).
    pub fn shows_hooks(self) -> bool {
        self.install == Install::Json
    }
    /// Ticket 15: the user settings file it reads hooks from.
    pub fn hooks_file(self) -> Result<PathBuf> {
        Ok(self.home()?.join(self.file))
    }
    /// Its own folder on this computer.
    pub fn home(self) -> Result<PathBuf> {
        let dir = match std::env::var_os(self.folder_variable).filter(|v| !v.is_empty()) {
            Some(dir) => PathBuf::from(dir),
            None => {
                let xdg = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
                match (self.folder.strip_prefix(".config/"), xdg) {
                    (Some(folder), Some(xdg)) if xdg.is_absolute() => xdg.join(folder),
                    _ => PathBuf::from(std::env::var_os("HOME").ok_or("HOME is not set")?)
                        .join(self.folder),
                }
            }
        };
        Ok(dir)
    }
    /// v9 tickets 25 and 174: whether anything of VibeConsole's is there for Remove to take away.
    pub fn removable(self) -> bool {
        self.hooks_file()
            .is_ok_and(|path| removable_in(&path, self))
    }
    /// `saved`: where [`install_statusline`] kept the user's own status line.
    pub fn remove_hooks(self, saved: &Path) -> Result<String> {
        remove_in(&self.hooks_file()?, self, saved)
    }
    /// v7.8 ticket 50: Agents' words for its settings file at `path`: hooks installed, not
    /// set up, incomplete (how many missing) or unreadable.
    pub fn hooks_summary(self, path: &Path) -> String {
        if let Install::File(want) = self.install {
            return match std::fs::read(path) {
                Ok(text) if text == want.as_bytes() => "hooks installed",
                Ok(_) => "hooks out of date (not this VibeConsole's extension; Enter: update)",
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => "hooks not set up",
                Err(_) => "hooks unreadable",
            }
            .into();
        }
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return "hooks not set up".into(),
            Err(_) => return "hooks unreadable".into(),
        };
        let settings: Result<serde_json::Value> =
            serde_json::from_str(&text).map_err(|e| e.to_string().into());
        let found = settings.and_then(|settings| {
            let missing = missing(&settings, self)?;
            let old = outdated(&settings, &missing);
            Ok((missing.len() - old.len(), old.len()))
        });
        match found {
            Ok((0, 0)) => "hooks installed".into(),
            // v7.9 ticket 48: only old entries: out of date (they still work); Enter updates.
            Ok((0, _)) => "hooks out of date (old agent-status entries; Enter: update)".into(),
            Ok((missing, 0)) => {
                format!(
                    "hooks incomplete ({missing} of {} missing)",
                    self.events.len()
                )
            }
            Ok((missing, old)) => format!(
                "hooks incomplete ({missing} of {} missing, {old} out of date)",
                self.events.len()
            ),
            Err(_) => "hooks unreadable".into(),
        }
    }
    /// doctor's line.
    pub fn hooks_status(self) -> String {
        match self.hooks_file().and_then(|path| status_in(&path, self)) {
            Ok(state) => format!("{} status hooks: {state}", self.name),
            Err(error) => format!("{} status hooks: unreadable: {error}", self.name),
        }
    }
    /// Merges the missing hooks into its settings file, after a backup.
    pub fn install_hooks(self) -> Result<String> {
        let note = install_in(&self.hooks_file()?, self)?;
        Ok(if note.starts_with("Installed") {
            note.replacen(". Restart", &format!("{}. Restart", self.install_note), 1)
        } else {
            note
        })
    }
}

/// v7.9 ticket 03: every event's hook runs the same command; the state comes from the event.
fn hook_command(tool: Tool) -> String {
    format!("vibeconsole agent-event {}", tool.program)
}
/// Hooks installed before v7.9 ticket 03 (`agent-status - <state>`); still accepted.
const OLD_HOOK: &str = "vibeconsole agent-status - ";

/// Events whose VibeConsole hook `settings` lacks. Refuses anything but a JSON object.
fn missing(settings: &serde_json::Value, tool: Tool) -> Result<Vec<&'static str>> {
    let hooks = settings
        .as_object()
        .ok_or("not a JSON object")?
        .get("hooks");
    Ok(tool
        .events
        .iter()
        .filter(|(event, _, _)| {
            !hooks
                .and_then(|h| h.get(*event))
                .is_some_and(|groups| groups.to_string().contains(&hook_command(tool)))
        })
        .map(|(event, _, _)| *event)
        .collect())
}

/// v7.9 ticket 48: of the `missing` events, those whose groups hold VibeConsole's old
/// `agent-status -` entry (by its exact prefix): out of date, not missing.
fn outdated(settings: &serde_json::Value, missing: &[&'static str]) -> Vec<&'static str> {
    let old = |event: &str| {
        let groups = settings
            .get("hooks")
            .and_then(|h| h.get(event))
            .and_then(|g| g.as_array());
        groups.into_iter().flatten().any(|group| {
            let hooks = group.get("hooks").and_then(|h| h.as_array());
            hooks.into_iter().flatten().any(|hook| {
                hook["command"]
                    .as_str()
                    .is_some_and(|c| c.starts_with(OLD_HOOK))
            })
        })
    };
    missing.iter().copied().filter(|event| old(event)).collect()
}

/// Drops the entries whose command is `ours` from one event's groups, and a group left with no
/// hooks by that; everything else stays.
fn drop_hooks(groups: &mut serde_json::Value, ours: impl Fn(&str) -> bool) {
    let Some(groups) = groups.as_array_mut() else {
        return;
    };
    groups.retain_mut(|group| {
        let Some(list) = group.get_mut("hooks").and_then(|h| h.as_array_mut()) else {
            return true;
        };
        let before = list.len();
        list.retain(|hook| !hook["command"].as_str().is_some_and(&ours));
        before == list.len() || !list.is_empty()
    });
}

/// The file's text with VibeConsole's missing hooks added (old `agent-status -` entries
/// replaced), keeping everything else and its order; None when nothing is missing. `text`
/// None means the file does not exist yet.
fn merge(text: Option<&str>, tool: Tool) -> Result<Option<String>> {
    let events = tool.events;
    let mut settings: serde_json::Value = match text {
        Some(text) => serde_json::from_str(text).map_err(|e| format!("not valid JSON: {e}"))?,
        None => serde_json::json!({}),
    };
    let missing = missing(&settings, tool)?;
    if missing.is_empty() {
        return Ok(None);
    }
    let hooks = settings
        .as_object_mut()
        .ok_or("not a JSON object")?
        .entry("hooks")
        .or_insert_with(|| serde_json::json!({}))
        .as_object_mut()
        .ok_or("\"hooks\" is not a JSON object")?;
    for (event, matcher, _) in events.iter().filter(|(e, _, _)| missing.contains(e)) {
        let mut group = serde_json::json!({
            "hooks": [{"type": "command", "command": hook_command(tool)}]
        });
        if let Some(matcher) = matcher {
            group["matcher"] = (*matcher).into();
        }
        let groups = hooks.entry(*event).or_insert_with(|| serde_json::json!([]));
        drop_hooks(groups, |command| command.starts_with(OLD_HOOK));
        groups
            .as_array_mut()
            .ok_or(format!("\"hooks.{event}\" is not a list"))?
            .push(group);
    }
    Ok(Some(serde_json::to_string_pretty(&settings)? + "\n"))
}

/// v9 ticket 174: `text` without VibeConsole's entries, its other keys in their order, and
/// whether its status line was one of them; None when it has none. `theirs`: the user's own
/// status line command, put back in place of VibeConsole's.
fn without_ours(text: &str, tool: Tool, theirs: Option<&str>) -> Result<Option<(String, bool)>> {
    let mut settings: serde_json::Value =
        serde_json::from_str(text).map_err(|e| format!("not valid JSON: {e}"))?;
    let object = settings.as_object_mut().ok_or("not a JSON object")?;
    let (mut changed, mut line_ours) = (false, false);
    if let Some(hooks) = object.get_mut("hooks") {
        let hooks = hooks
            .as_object_mut()
            .ok_or("\"hooks\" is not a JSON object")?;
        if let Some((event, _)) = hooks.iter().find(|(_, groups)| !groups.is_array()) {
            return Err(format!("\"hooks.{event}\" is not a list").into());
        }
        let ours = hook_command(tool);
        // An event's list emptied by this goes too; one that was empty stays.
        hooks.retain(|_, groups| {
            let before = groups.clone();
            drop_hooks(groups, |c| c == ours || c.starts_with(OLD_HOOK));
            let dropped = *groups != before;
            changed |= dropped;
            !dropped || groups.as_array().is_some_and(|groups| !groups.is_empty())
        });
        if changed && hooks.is_empty() {
            object.shift_remove("hooks"); // `remove` would move the last key here
        }
    }
    if tool.statusline
        && let Some(line) = object.get_mut("statusLine")
        // Alone: a longer command that also runs ours is the user's.
        && line["command"]
            .as_str()
            .is_some_and(|c| is_statusline(c) && c.split_whitespace().count() == 2)
    {
        line_ours = true;
        match theirs {
            Some(theirs) => line["command"] = theirs.into(),
            None => {
                object.shift_remove("statusLine");
            }
        }
    }
    if !changed && !line_ours {
        return Ok(None);
    }
    let text = serde_json::to_string_pretty(&settings)? + "\n";
    Ok(Some((text, line_ours)))
}

/// v7.8 ticket 50: the last hook report from `kind` (`claude`, `codex`): its state, and its
/// time from the file's.
fn note_report(dir: &Path, kind: &str, state: AgentState) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    crate::actions::write_atomic(&dir.join(format!("report-{kind}")), &format!("{state}\n"))
}
pub fn last_report(dir: &Path, kind: &str) -> Option<(std::time::SystemTime, AgentState)> {
    let path = dir.join(format!("report-{kind}"));
    let modified = std::fs::metadata(&path).ok()?.modified().ok()?;
    let text = std::fs::read_to_string(&path).ok()?;
    let state = (text.trim().parse().ok()).filter(|state| STATES.contains(state))?;
    Some((modified, state))
}

/// v7.9 ticket 319: turns typed in Codex's terminal reach Live only through Codex's
/// status hooks (ticket 146): what an app-server agent's note says while they aren't
/// installed, "unavailable" when the check can't tell, nothing when they are.
/// Ticket 322: installed hooks run only once trusted in Codex, so only a report from
/// Codex newer than the hooks file proves they do. Codex trusts each user hook by a hash
/// of its entry, in every folder (codex-rs/hooks/src/engine/discovery.rs, 15 Dec 2026), so
/// one report covers every app-server agent.
pub fn codex_hooks_note(file: Result<PathBuf>, reports: Result<PathBuf>) -> Option<String> {
    let tool = TOOLS.iter().find(|t| t.program == "codex")?;
    match file.as_ref().map(|path| tool.hooks_summary(path)) {
        // Old entries still report.
        Ok(hooks) if hooks == "hooks installed" || hooks.starts_with("hooks out of date") => {
            // Its change time: a copy that keeps an old mtime (`cp -a`, a restored backup)
            // is still newer than the last report.
            let written = (file.ok())
                .and_then(|path| std::fs::metadata(path).ok())
                .map(|m| crate::system::files::changed(&m));
            let reported = (reports.ok()).and_then(|dir| last_report(&dir, tool.program));
            match (written, reported) {
                (Some(written), Some((at, _))) if at > written => None,
                _ => Some(
                    ": unavailable until Codex reports (trust VibeConsole's hooks in Codex)".into(),
                ),
            }
        }
        Ok(hooks) if hooks == "hooks unreadable" => {
            Some(": unavailable (Codex status hooks unreadable)".into())
        }
        Ok(hooks) => Some(format!(
            " aren't seen: Codex status {hooks}; Agents → Status hooks installs them"
        )),
        Err(error) => Some(format!(": unavailable ({error})")),
    }
}

fn status_in(path: &Path, tool: Tool) -> Result<String> {
    if let Install::File(want) = tool.install {
        return match std::fs::read(path) {
            Ok(text) if text == want.as_bytes() => Ok(format!("installed ({})", path.display())),
            Ok(_) => Ok(format!(
                "out of date: {} isn't this VibeConsole's extension; Agents can update it",
                path.display()
            )),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(format!(
                "missing (no {}); Agents can install them",
                path.display()
            )),
            Err(e) => Err(e.into()),
        };
    }
    {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(format!(
                    "missing (no {}); Agents can install them",
                    path.display()
                ));
            }
            Err(e) => return Err(e.into()),
        };
        let settings = serde_json::from_str(&text).map_err(|e| format!("not valid JSON: {e}"))?;
        let missing = missing(&settings, tool)?;
        // v7.9 ticket 48: old `agent-status -` entries are out of date, not missing.
        let old = outdated(&settings, &missing);
        let absent = missing
            .iter()
            .filter(|e| !old.contains(e))
            .copied()
            .collect::<Vec<_>>();
        Ok(match (absent.is_empty(), old.is_empty()) {
            (true, true) => format!("installed ({})", path.display()),
            (true, false) => format!(
                "out of date: old agent-status entries for {} in {}; Agents can update them",
                old.join(", "),
                path.display()
            ),
            (false, true) => format!(
                "missing {} in {}; Agents can install them",
                absent.join(", "),
                path.display()
            ),
            (false, false) => format!(
                "missing {} and old agent-status entries for {} in {}; Agents can install and update them",
                absent.join(", "),
                old.join(", "),
                path.display()
            ),
        })
    }
}

/// Merges VibeConsole's hooks into the tool's settings: a timestamped backup first, then an
/// atomic replace that keeps the file's permissions. Invalid files are refused unchanged.
/// v7.7 ticket 162: an agent's context as Claude Code's status line reports it: the
/// percent of the window used, the window's size, the transcript. Absent fields stay `None`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Context {
    pub used: Option<u8>,
    pub size: Option<u64>,
    pub transcript: Option<PathBuf>,
}
/// `<dir>/<agent>.context`, beside the agent's state file.
pub fn context_file(dir: &Path, agent: &str) -> PathBuf {
    dir.join(format!("{agent}.context"))
}
/// v7.7 ticket 162: `vibeconsole statusline`: Claude Code's status line JSON (`input`) to
/// the agent's context file (atomic). Only for a valid agent name; nothing is guessed.
pub fn write_context(input: &str, agent: &str, dir: &Path) -> Result<()> {
    if !crate::mappings::simple_name(agent) {
        return Err("not a VibeConsole agent".into());
    }
    let json: serde_json::Value = serde_json::from_str(input)?;
    let window = &json["context_window"];
    let used = window["used_percentage"]
        .as_f64()
        .map(|p| p.clamp(0.0, 100.0).round() as u8);
    let size = window["context_window_size"].as_u64();
    let transcript = json["transcript_path"]
        .as_str()
        .filter(|p| p.starts_with('/'));
    let text = format!(
        "{}\t{}\t{}\n",
        used.map_or("-".into(), |u| u.to_string()),
        size.map_or("-".into(), |s| s.to_string()),
        transcript.unwrap_or("-")
    );
    std::fs::create_dir_all(dir)?;
    crate::actions::write_atomic(&context_file(dir, agent), &text)
}
/// The context file of `agent`, or `None` when it reports nothing.
pub fn read_context(dir: &Path, agent: &str) -> Option<Context> {
    let text = std::fs::read_to_string(context_file(dir, agent)).ok()?;
    let mut fields = text.trim_end().split('\t');
    let mut next = || fields.next().filter(|f| *f != "-");
    Some(Context {
        used: next().and_then(|f| f.parse().ok()),
        size: next().and_then(|f| f.parse().ok()),
        transcript: next().map(PathBuf::from),
    })
}
/// v7.7 ticket 162: the session's tokens so far, summed from the transcript's per-message
/// usage (input, output and cache writes; cache reads are the same tokens read again, so
/// they aren't counted). `cache` holds (bytes read, sum): only new lines are read.
pub fn transcript_tokens(path: &Path, cache: &mut (u64, u64)) -> std::io::Result<u64> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path)?;
    if file.metadata()?.len() < cache.0 {
        *cache = (0, 0); // a new transcript in the same place
    }
    file.seek(SeekFrom::Start(cache.0))?;
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    let complete = text.rfind('\n').map_or(0, |at| at + 1);
    for line in text[..complete].lines() {
        let Ok(json) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let usage = &json["message"]["usage"];
        cache.1 += [
            "input_tokens",
            "output_tokens",
            "cache_creation_input_tokens",
            // Oh My Pi's transcript names the same counts `input`, `output` and `cacheWrite`.
            "input",
            "output",
            "cacheWrite",
        ]
        .iter()
        .filter_map(|k| usage[*k].as_u64())
        .sum::<u64>();
    }
    cache.0 += complete as u64;
    Ok(cache.1)
}
/// The command VibeConsole puts in Claude Code's `statusLine`.
pub const STATUSLINE: &str = "vibeconsole statusline";
/// A command that runs `vibeconsole statusline`, by any path or spacing: saving it as the
/// user's own line would make the wrapper call itself without end.
pub fn is_statusline(command: &str) -> bool {
    let words = command.split_whitespace().collect::<Vec<_>>();
    matches!(words[..], [.., program, "statusline"]
        if program == "vibeconsole" || program.ends_with("/vibeconsole"))
}
/// v7.7 ticket 162: point Claude Code's `statusLine` at `vibeconsole statusline`, after a
/// backup. A status line command the user already had is kept in `saved` and the wrapper
/// runs it and prints its output, so their status line stays as it was.
pub fn install_statusline(settings: &Path, saved: &Path) -> Result<String> {
    let refused = |e: String| format!("{} not changed: {e}", settings.display());
    let text = match std::fs::read_to_string(settings) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            return Err(crate::staged(crate::Stage::FileIo)(refused(e.to_string())));
        }
    };
    let mut json: serde_json::Value = match &text {
        Some(text) => serde_json::from_str(text).map_err(|e| {
            crate::staged(crate::Stage::Validation)(refused(format!("not valid JSON: {e}")))
        })?,
        None => serde_json::json!({}),
    };
    let current = json["statusLine"]["command"].as_str().map(str::to_owned);
    if current.as_deref().is_some_and(is_statusline) {
        return Ok("Status line: already installed".into());
    }
    let object = json.as_object_mut().ok_or_else(|| {
        crate::staged(crate::Stage::Validation)(refused("not a JSON object".into()))
    })?;
    if let Some(theirs) = &current {
        if let Some(folder) = saved.parent() {
            std::fs::create_dir_all(folder).map_err(crate::staged(crate::Stage::FileIo))?;
        }
        std::fs::write(saved, theirs).map_err(crate::staged(crate::Stage::FileIo))?;
    }
    let mut line = object
        .get("statusLine")
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    line.insert("type".into(), "command".into());
    line.insert("command".into(), STATUSLINE.into());
    object.insert("statusLine".into(), serde_json::Value::Object(line));
    let mut note = "Status line: installed".to_string();
    let text =
        serde_json::to_string_pretty(&json).map_err(crate::staged(crate::Stage::Validation))?;
    note.push_str(&replace(settings, &(text + "\n")).map_err(crate::staged(crate::Stage::FileIo))?);
    if current.is_some() {
        note.push_str("; your own status line still shows (VibeConsole runs it)");
    }
    Ok(note)
}

/// `path`'s backup name now, never one that is there: an Install writes twice in one second.
/// Its last part isn't `.ts` or `.js`, so no agent loads it.
fn backup_of(path: &Path) -> Result<PathBuf> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs();
    let name = |stamp| PathBuf::from(format!("{}.bak-vibeconsole-{stamp}", path.display()));
    let free = (stamp..).map(name).find(|backup| !backup.exists());
    Ok(free.ok_or("no free backup name")?)
}

/// Writes an agent's `path`: a timestamped backup first (the words that name it are returned),
/// then an atomic replace that keeps the file's permissions. A missing one is created.
fn replace(path: &Path, text: &str) -> Result<String> {
    let mut note = String::new();
    let there = path.exists();
    if there {
        let backup = backup_of(path)?;
        std::fs::copy(path, &backup)?;
        note = format!("; backup {}", backup.display());
    } else if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let temporary = PathBuf::from(format!("{}.vibeconsole-tmp", path.display()));
    let write = || {
        let mut file = std::fs::File::create(&temporary)?;
        if there {
            // Before the text: private settings are never readable by others, not even here.
            file.set_permissions(std::fs::metadata(path)?.permissions())?;
        }
        std::io::Write::write_all(&mut file, text.as_bytes())?;
        std::fs::rename(&temporary, path)
    };
    write().inspect_err(|_| {
        let _ = std::fs::remove_file(&temporary);
    })?;
    Ok(note)
}

fn removable_in(path: &Path, tool: Tool) -> bool {
    match tool.install {
        Install::File(_) => path.exists(),
        Install::Json => std::fs::read_to_string(path)
            .is_ok_and(|text| matches!(without_ours(&text, tool, None), Ok(Some(_)))),
    }
}

/// v9 ticket 174: takes VibeConsole's entries out of the agent's own settings and puts the status
/// line kept in `saved` back; `saved` is deleted only once the settings are saved.
fn remove_entries(path: &Path, tool: Tool, saved: &Path) -> Result<String> {
    let refused = |e: String| format!("{} not changed: {e}", path.display());
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(format!("Nothing to remove (no {})", path.display()));
        }
        Err(e) => return Err(refused(e.to_string()).into()),
    };
    let theirs = match std::fs::read_to_string(saved) {
        _ if !tool.statusline => None,
        // Saved by an older install: ours, not theirs.
        Ok(theirs) => Some(theirs).filter(|theirs| !is_statusline(theirs)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            let what = format!("your own status line in {}: {e}", saved.display());
            return Err(refused(what).into());
        }
    };
    let left = without_ours(&text, tool, theirs.as_deref())
        .map_err(|e| crate::staged(crate::Stage::Validation)(refused(e.to_string())))?;
    let Some((left, line_ours)) = left else {
        return Ok(format!("Nothing to remove in {}", path.display()));
    };
    let mut note = format!("Removed from {}{}", path.display(), replace(path, &left)?);
    if line_ours {
        if theirs.is_some() {
            note.push_str("; your own status line is back");
        }
        if let Err(e) = std::fs::remove_file(saved)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            note.push_str(&format!("; {} is still there: {e}", saved.display()));
        }
    }
    Ok(note + ". Restart running agents to unload them.")
}

/// v9 ticket 25: takes VibeConsole's own extension file away, and the folder made for it. A
/// copy that isn't exactly VibeConsole's is kept under a backup name.
fn remove_file(path: &Path, ours: &str) -> Result<String> {
    let text = match std::fs::read(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(format!("Nothing to remove (no {})", path.display()));
        }
        Err(e) => return Err(e.into()),
    };
    let mut note = format!("Removed {}", path.display());
    if text == ours.as_bytes() {
        std::fs::remove_file(path)?;
    } else {
        let backup = backup_of(path)?;
        std::fs::rename(path, &backup)?;
        note.push_str(&format!(
            "; it had been changed, so it is kept as {}",
            backup.display()
        ));
    }
    if let Some(folder) = path.parent().filter(|f| f.ends_with("vibeconsole")) {
        let _ = std::fs::remove_dir(folder); // only when empty
    }
    Ok(note + ". Restart running agents to unload it.")
}

/// What Remove does to the agent's file at `path`; a failure names its stage.
fn remove_in(path: &Path, tool: Tool, saved: &Path) -> Result<String> {
    match tool.install {
        Install::File(ours) => remove_file(path, ours),
        Install::Json => remove_entries(path, tool, saved),
    }
    .map_err(crate::staged(crate::Stage::FileIo))
}

fn install_in(path: &Path, tool: Tool) -> Result<String> {
    let refused = |e: String| format!("{} not changed: {e}", path.display());
    let text = match std::fs::read_to_string(path) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            return Err(crate::staged(crate::Stage::FileIo)(refused(e.to_string())));
        }
    };
    let merged = match tool.install {
        Install::Json => merge(text.as_deref(), tool)
            .map_err(|e| crate::staged(crate::Stage::Validation)(refused(e.to_string())))?,
        // Its own file: anything but VibeConsole's exact text is replaced, after the backup.
        Install::File(want) => (text.as_deref() != Some(want)).then(|| want.to_owned()),
    };
    let Some(merged) = merged else {
        return Ok(format!("Already installed in {}", path.display()));
    };
    let backup = replace(path, &merged).map_err(crate::staged(crate::Stage::FileIo))?;
    Ok(format!(
        "Installed in {}{backup}. Restart running agents to load them.",
        path.display()
    ))
}

fn hooks(tool: Tool) -> String {
    let groups = tool
        .events
        .iter()
        .map(|(event, matcher, _)| {
            let matcher = matcher.map_or(String::new(), |m| format!("\"matcher\": \"{m}\", "));
            format!(
                "    \"{event}\": [{{{matcher}\"hooks\": [{{\"type\": \"command\", \"command\": \"{}\"}}]}}]",
                hook_command(tool)
            )
        })
        .collect::<Vec<_>>();
    format!("{{\n  \"hooks\": {{\n{}\n  }}\n}}\n", groups.join(",\n"))
}

#[cfg(test)]
mod tests {
    use super::AgentState::{Finished, Idle, NeedsDecision, NeedsInput, NotRunning, Thinking};
    /// A stuck tmux must not block a hook: the pane lookup gives up, and the pane is not
    /// the agent's own window. The runner is injected; no real tmux is started.
    #[test]
    fn a_tmux_that_does_not_answer_is_not_the_agents_own_window() {
        let mut asked = Vec::new();
        let window = pane_window_with(Some("%9"), &mut |program, args| {
            asked.push(format!("{program} {}", args.join(" ")));
            Ok("vibe\tcodex".into())
        });
        assert_eq!(
            asked,
            ["tmux display-message -p -t %9 #{session_name}\t#{window_name}"]
        );
        assert_eq!(window.as_deref(), Some("vibe\tcodex"));
        assert!(own_window(window.as_deref(), "codex"));

        for unanswered in [
            "tmux dispatch timed out",
            "tmux: exit status: 1: no server running",
        ] {
            let window = pane_window_with(Some("%9"), &mut |_, _| Err(unanswered.into()));
            assert_eq!(window, None, "{unanswered}");
            assert!(!own_window(window.as_deref(), "codex"), "{unanswered}");
        }
        assert_eq!(
            pane_window_with(None, &mut |_, _| Ok("vibe\tcodex".into())),
            None
        );
        assert_eq!(
            pane_window_with(Some(""), &mut |_, _| Ok("vibe\tcodex".into())),
            None
        );
    }
    /// The production lookup uses the same short limit as other hook tmux calls: a stand-in
    /// that never answers is given up, and the pane is not the agent's own window.
    #[test]
    fn a_hung_tmux_pane_lookup_gives_up() {
        use std::sync::mpsc;
        use std::time::Duration;

        let root =
            std::env::temp_dir().join(format!("vibeconsole-pane-timeout-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("bin")).unwrap();
        std::fs::write(root.join("bin/tmux"), "exec sleep 30\n").unwrap();

        let (tx, rx) = mpsc::channel();
        let worker_root = root.clone();
        std::thread::spawn(move || {
            let _stand_in = crate::StandIn::set(&worker_root);
            let _ = tx.send(pane_window_with(Some("%9"), &mut pane_ask));
        });
        let answered = rx.recv_timeout(Duration::from_secs(10));
        let _ = std::fs::remove_dir_all(&root);

        assert_eq!(
            answered.expect("tmux pane lookup did not finish within 10 s"),
            None
        );
        assert!(!own_window(None, "codex"));
    }
    /// v9 ticket 107: a herdr that hangs isn't one with no agents.
    #[test]
    fn a_herdr_that_hangs_has_not_answered() {
        for (ends, says) in [
            ("echo '[]'", Some("[]\n")),
            ("exit 1", Some("")),
            ("exit 124", None),
            ("kill -9 $$", None),
        ] {
            let output = std::process::Command::new("sh").args(["-c", ends]).output();
            assert_eq!(herdr_said(&output.unwrap()).as_deref(), says, "{ends}");
        }
    }
    /// Every state and spoken switch reads back from its own word and from no other; a
    /// reported word must be one of `STATES`, with the hooks' `ended` read as idle.
    #[test]
    fn state_and_spoken_words_round_trip() {
        for state in AgentState::ALL {
            assert_eq!(state.as_str().parse(), Ok(state));
        }
        for switch in Spoken::ALL {
            assert_eq!(switch.as_str().parse(), Ok(switch));
        }
        assert!(
            "needs_input".parse::<AgentState>().is_err(),
            "a typo is an error, not idle"
        );
        assert!(
            "working".parse::<AgentState>().is_err(),
            "source words stay at their source"
        );
        assert!("prompts".parse::<Spoken>().is_err());
        assert_eq!(reported("ended").unwrap(), Idle);
        assert_eq!(reported("needs-decision").unwrap(), NeedsDecision);
        let error = reported("other-folder").unwrap_err().to_string();
        assert_eq!(
            error,
            "unknown agent state \"other-folder\"; use idle, thinking, needs-input, finished, needs-decision"
        );
    }
    /// v7.9 ticket 15: a named agent's last session id is kept and read back; a bad id or
    /// a name that could leave the folder is neither written nor read.
    #[test]
    fn a_named_agents_last_session_id_is_kept() {
        let dir = std::env::temp_dir().join(format!("vibeconsole-last-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(last_session_in(&dir, "claude"), None);
        // v9 ticket 61: with the program its hook ran as; older files have none.
        let id = "4f2a-b_9".to_owned();
        for program in ["claude", "codex", "omp", "pi", "opencode"] {
            keep_last_session(&dir, "claude", &id, program, None).unwrap();
            let kept = last_session_in(&dir, "claude");
            assert_eq!(kept, Some((id.clone(), Some(program))));
        }
        assert!(keep_last_session(&dir, "claude", "a/b", "claude", None).is_err());
        assert!(keep_last_session(&dir, "claude", "ok", "other", None).is_err());
        assert!(keep_last_session(&dir, "../x", "ok", "claude", None).is_err());
        for (text, program) in [("4f2a-b_9\n", None), ("4f2a-b_9\tother\n", Some(""))] {
            std::fs::write(dir.join("last-session-old"), text).unwrap();
            assert_eq!(last_session_in(&dir, "old"), Some((id.clone(), program)));
        }
        assert_eq!(last_session_in(&dir, "../x"), None);
        // v9 ticket 198: a folder is kept with that session only, and only a usable one.
        let odd = dir.join("new\nline");
        std::fs::create_dir(&odd).unwrap();
        let (own, gone) = (dir.to_str().unwrap(), dir.join("gone"));
        let usual = Path::new("/usual");
        for (folder, kept) in [
            (Some(own), dir.as_path()),
            (None, usual),
            (Some("."), usual),
            (gone.to_str(), usual),
            (odd.to_str(), usual),
        ] {
            keep_last_session(&dir, "claude", &id, "codex", folder).unwrap();
            let found = last_folder_in(&dir, "claude", &id, usual);
            assert_eq!(found.as_deref(), Some(kept), "{folder:?}");
            assert_eq!(last_folder_in(&dir, "claude", "other", usual), None);
            let session = last_session_in(&dir, "claude");
            assert_eq!(session, Some((id.clone(), Some("codex"))));
        }
        assert_eq!(last_folder_in(&dir, "old", &id, usual), None);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// v9 ticket 96: Orca reports a bot's chat with `hasLivePty` null (recorded 22 Dec 2026,
    /// names and ids replaced); it is no terminal, and it never hides the terminal agents.
    #[test]
    fn an_orca_bot_chat_never_hides_the_terminal_agents() {
        let reply = |chat: &str| {
            format!(
                r#"{{"ok":true,"result":{{"hostScope":{{"hostIds":["local"]}},"worktrees":[
                {{"workspaceKind":"folder-workspace","hostId":"local","path":"/home/u/.orca/bots/one","repo":"Bots","unverifiableTerminalCount":0,"agents":[
                    {{"agentType":"claude","paneKey":"structured-agent-session-1:2","state":"done"{chat}}}]}},
                {{"workspaceKind":"git","hostId":"local","path":"/work/app","repo":"app","unverifiableTerminalCount":0,"agents":[
                    {{"agentType":"claude","paneKey":"tab:leaf","state":"working","hasLivePty":true}}]}},
                {{"workspaceKind":"folder-workspace","hostId":"local","path":"/home/u/.orca/bots/two","repo":"Bots","unverifiableTerminalCount":0,"agents":[
                    {{"agentType":"codex","paneKey":"structured-agent-session-3:4","state":"done"{chat}}}]}}]}}}}"#
            )
        };
        for chat in [r#","hasLivePty":null"#, "", r#","hasLivePty":false"#] {
            let live = orca_live_sessions(&reply(chat)).unwrap_or_else(|| panic!("{chat}"));
            assert_eq!(live.len(), 1, "{chat}");
            assert_eq!(
                (&*live[0].pane, &*live[0].workspace),
                ("tab:leaf", "/work/app")
            );
        }
        // A value Orca never sends is a broken reply, not a missing terminal.
        assert!(orca_live_sessions(&reply(r#","hasLivePty":"yes""#)).is_none());
        assert!(orca_live_sessions(r#"{"ok":true,"result":{}}"#).is_none());
    }
    /// v7.9 ticket 268: an Orca agent's hook event (its pane in ORCA_AGENT_PANE) leaves its
    /// session id findable by that pane and program, the latest event's when several; an
    /// event from another pane or program, or with no pane, is never found for it.
    #[test]
    fn an_orca_agents_last_session_is_found_by_its_pane() {
        let dir =
            std::env::temp_dir().join(format!("vibeconsole-orca-last-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let pane = "2e1aac90-8d65:50c453b6-04fe";
        let event = |id: &str| format!(r#"{{"session_id": "{id}", "cwd": "/work/api"}}"#);
        let report = |id: &str, kind: &str, pane: Option<&str>| {
            session_report_at(&dir, &event(id), Thinking, 0, kind, pane).unwrap()
        };
        assert_eq!(orca_last_session_in(&dir, pane, "claude"), None);
        report("old-1", "claude", Some(pane));
        // Older on disk than the next event, whatever the clock's resolution.
        let old = std::fs::File::options()
            .write(true)
            .open(dir.join("session-old-1"))
            .unwrap();
        old.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(60))
            .unwrap();
        report("new-2", "claude", Some(pane));
        report("codex-3", "codex", Some(pane));
        report("other-4", "claude", Some("2e1aac90-8d65:ffff"));
        report("bare-5", "claude", None);
        // Newest, but its process is gone (beyond any pid the kernel hands out).
        std::fs::write(
            dir.join("session-crashed-6"),
            format!("finished\t4294967295\tclaude\t/work/api\t{pane}\n"),
        )
        .unwrap();
        assert_eq!(
            orca_last_session_in(&dir, pane, "claude").as_deref(),
            Some("new-2")
        );
        assert_eq!(
            orca_last_session_in(&dir, pane, "codex").as_deref(),
            Some("codex-3")
        );
        assert_eq!(
            orca_last_session_in(&dir, "1111:2222", "claude"),
            None,
            "no event there"
        );
        assert_eq!(
            orca_last_session_in(&dir, "", "claude"),
            None,
            "no pane: never the bare one"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
    /// v7.9 ticket 261: the pane a named agent's own hook ran in is kept and read back; a
    /// value that isn't a tmux pane id, or a name that could leave the folder, is neither.
    #[test]
    fn a_named_agents_pane_is_kept() {
        let dir = std::env::temp_dir().join(format!("vibeconsole-pane-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(agent_pane_in(&dir, "claude"), None);
        keep_pane(&dir, "claude", "%12").unwrap();
        assert_eq!(agent_pane_in(&dir, "claude").as_deref(), Some("%12"));
        for bad in ["", "%", "12", "%1a", "@3", "%1;x"] {
            assert!(keep_pane(&dir, "codex", bad).is_err(), "{bad}");
        }
        assert!(keep_pane(&dir, "../x", "%1").is_err());
        assert_eq!(agent_pane_in(&dir, "../x"), None);
        std::fs::write(dir.join("pane-codex"), "-t\n").unwrap();
        assert_eq!(
            agent_pane_in(&dir, "codex"),
            None,
            "a hand-written value isn't trusted"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
    /// v7.8 ticket 50: a tool's last report keeps its state and its time; a file that isn't
    /// a state reads as none.
    #[test]
    fn last_report_reads_what_note_report_wrote() {
        use super::*;
        let dir = std::env::temp_dir().join(format!("vibeconsole-report-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(last_report(&dir, "claude"), None);
        note_report(&dir, "claude", Finished).unwrap();
        let (at, state) = last_report(&dir, "claude").unwrap();
        assert_eq!(state, Finished);
        assert!(at.elapsed().unwrap() < std::time::Duration::from_secs(5));
        assert_eq!(last_report(&dir, "codex"), None);
        std::fs::write(dir.join("report-codex"), "rm -rf\n").unwrap();
        assert_eq!(last_report(&dir, "codex"), None);
        std::fs::remove_dir_all(dir).unwrap();
    }
    /// v7.7 ticket 212: in-step frames: breath fades from dark to its colour at half the
    /// period, scaled by its intensity, by its form; spectrum turns the hue once a period;
    /// static and the firmware-only effects aren't stepped; the G502 gets the same period.
    #[test]
    fn in_step_frames_follow_one_clock() {
        use super::*;
        let frame = |w: &str, ms| rgb_frame(parse_rgb(w).unwrap(), ms, STEP_PERIOD_MS);
        let blue = |b| Some(Rgb::Static([0, 0, b]));
        let w = "breath #0000ff period=5000 form=sine intensity=25";
        assert_eq!(frame(w, 0), blue(0));
        assert_eq!(frame(w, 2500), blue(64), "the peak at 25%");
        assert_eq!(frame(w, 5000), blue(0), "one cycle");
        assert_eq!(
            frame("breath #0000ff", 2000),
            blue(255),
            "default period 4000"
        );
        assert_eq!(
            frame("breath #0000ff period=1000 form=square", 400),
            blue(255)
        );
        assert_eq!(
            frame("breath #0000ff period=1000 form=square", 600),
            blue(0)
        );
        assert_eq!(
            frame("breath #0000ff period=1000 form=triangle", 250),
            blue(128)
        );
        assert_eq!(
            frame("spectrum period=6000", 0),
            Some(Rgb::Static([255, 0, 0]))
        );
        assert_eq!(
            frame("spectrum period=6000", 2000),
            Some(Rgb::Static([0, 255, 0]))
        );
        assert_eq!(
            frame("spectrum period=6000", 4000),
            Some(Rgb::Static([0, 0, 255]))
        );
        for w in [
            "static #ff0000",
            "off",
            "breath random",
            "wave",
            "reactive #ffffff",
        ] {
            assert_eq!(frame(w, 1234), None, "{w}");
        }
        let mouse = |w: &str| rgb_word(in_step_mouse(parse_rgb(w).unwrap(), STEP_PERIOD_MS));
        // v7.7 ticket 237: a set default period is used by both.
        assert_eq!(
            rgb_word(in_step_mouse(parse_rgb("breath #0000ff").unwrap(), 6000)),
            "breath #0000ff period=6000"
        );
        assert_eq!(frame("breath #0000ff", 2000), blue(255));
        assert_eq!(
            rgb_frame(parse_rgb("breath #0000ff").unwrap(), 3000, 6000),
            blue(255),
            "the peak at half of 6000"
        );
        assert_eq!(mouse("breath #0000ff"), "breath #0000ff period=4000");
        assert_eq!(
            mouse("breath #0000ff period=5000"),
            "breath #0000ff period=5000"
        );
        assert_eq!(mouse("spectrum"), "spectrum period=4000");
        assert_eq!(mouse("static #ff0000"), "static #ff0000");
    }
    /// v7.7 ticket 210: effects show words; only a colour off the named list shows its code.
    #[test]
    fn effects_show_their_names() {
        use super::*;
        let name = |w: &str| rgb_name(parse_rgb(w).unwrap());
        assert_eq!(name("static #ffffff"), "Static · White");
        assert_eq!(name("static #12ab34"), "Static · custom #12ab34");
        assert_eq!(
            name("breath #0000ff period=5000 form=sine intensity=25"),
            "Breath · Blue · 5 s · sine · 25%"
        );
        assert_eq!(name("spectrum period=1000"), "Spectrum · 1 s");
        assert_eq!(name("breath #ff0000 #00ff00"), "Breath · Red and Green");
        assert_eq!(name("breath random"), "Breath · random colours");
        assert_eq!(
            name("reactive #ff8000 speed=3"),
            "Reactive · Orange · speed 3"
        );
        assert_eq!(name("wave direction=2"), "Wave · direction 2");
        assert_eq!(name("off"), "Off");
        assert_eq!(
            name("breath #8000ff period=1500"),
            "Breath · Purple · 1.5 s"
        );
    }
    /// v7.7 ticket 162: the status line JSON becomes the agent's context file; tokens are
    /// summed from the transcript and only new lines are read; installing wraps an existing
    /// `statusLine` command and keeps it, once.
    #[test]
    fn statusline_context_tokens_and_install_keep_theirs() {
        use super::*;
        let dir = std::env::temp_dir().join(format!("vibeconsole-ctx-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let transcript = dir.join("t.jsonl");
        let input = format!(
            r#"{{"session_id":"s","transcript_path":"{}","context_window":{{"context_window_size":200000,"used_percentage":61.6,"total_input_tokens":1}}}}"#,
            transcript.display()
        );
        write_context(&input, "claude", &dir).unwrap();
        assert_eq!(
            read_context(&dir, "claude"),
            Some(Context {
                used: Some(62),
                size: Some(200000),
                transcript: Some(transcript.clone())
            })
        );
        write_context(
            r#"{"context_window":{"used_percentage":null}}"#,
            "early",
            &dir,
        )
        .unwrap();
        assert_eq!(
            read_context(&dir, "early"),
            Some(Context::default()),
            "nothing guessed"
        );
        assert!(write_context(&input, "../x", &dir).is_err());
        assert_eq!(read_context(&dir, "codex"), None);

        let usage = |i: u64, o: u64, c: u64| {
            format!(
                r#"{{"message":{{"usage":{{"input_tokens":{i},"output_tokens":{o},"cache_creation_input_tokens":{c},"cache_read_input_tokens":999}}}}}}"#
            )
        };
        let lines = format!(
            "{}\n{{\"type\":\"user\"}}\n{}\n",
            usage(10, 20, 30),
            usage(1, 2, 3)
        );
        std::fs::write(&transcript, lines).unwrap();
        let mut cache = (0, 0);
        assert_eq!(transcript_tokens(&transcript, &mut cache).unwrap(), 66);
        let read = cache.0;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&transcript)
            .unwrap();
        let more = format!("{}\n{{\"partial", usage(100, 0, 0));
        std::io::Write::write_all(&mut file, more.as_bytes()).unwrap();
        assert_eq!(transcript_tokens(&transcript, &mut cache).unwrap(), 166);
        assert!(cache.0 > read, "only the new line was read");
        // Oh My Pi's assistant lines: input, output and cache writes count; cache reads don't.
        let omp = r#"{"type":"message","message":{"role":"assistant","usage":{"input":5,"output":7,"cacheRead":900,"cacheWrite":11,"totalTokens":923}}}"#;
        std::fs::write(&transcript, format!("{omp}\n")).unwrap();
        assert_eq!(transcript_tokens(&transcript, &mut (0, 0)).unwrap(), 23);

        let settings = dir.join(".claude/settings.json");
        let saved = dir.join("statusline-command");
        std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
        std::fs::write(
            &settings,
            r#"{"model":"opus","statusLine":{"type":"command","command":"~/my-line.sh","padding":2}}"#,
        )
        .unwrap();
        let note = install_statusline(&settings, &saved).unwrap();
        assert!(
            note.contains("backup") && note.contains("your own status line"),
            "{note}"
        );
        let json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
        assert_eq!(json["statusLine"]["command"], STATUSLINE);
        assert_eq!(json["statusLine"]["padding"], 2);
        assert_eq!(json["model"], "opus");
        assert_eq!(std::fs::read_to_string(&saved).unwrap(), "~/my-line.sh");
        assert!(
            install_statusline(&settings, &saved)
                .unwrap()
                .contains("already installed")
        );
        assert_eq!(std::fs::read_to_string(&saved).unwrap(), "~/my-line.sh");
        // Ours by a full path is installed already, never saved as theirs.
        std::fs::write(
            &settings,
            r#"{"statusLine":{"type":"command","command":"~/.local/bin/vibeconsole  statusline"}}"#,
        )
        .unwrap();
        assert!(
            install_statusline(&settings, &saved)
                .unwrap()
                .contains("already installed")
        );
        assert_eq!(std::fs::read_to_string(&saved).unwrap(), "~/my-line.sh");
        assert!(!is_statusline("~/my-line.sh") && !is_statusline("myvibeconsole statusline"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
    /// v7 ticket 86: the Xbox button light shows the most urgent busy state whose pattern
    /// lights it; rumble fires once for a source newly in a state that rumbles, the longest
    /// winning; the defaults are the board's (version 34).
    #[test]
    fn xbox_light_and_rumble_follow_each_states_pattern() {
        let p = DevicePatterns::default();
        assert_eq!(p.on, [true, true, true]);
        assert_eq!(
            p.xbox,
            [
                (Light::FastBlink, Rumble::Short), // needs a decision
                (Light::FastBlink, Rumble::Off),   // needs input
                (Light::SlowPulse, Rumble::Off),   // thinking
                (Light::Blink, Rumble::Short),     // finished
            ]
        );
        assert_eq!(p.ps5[0], ("red", Light::FastBlink, Rumble::Short));
        assert_eq!(
            xbox_light(&[Idle], &p),
            None,
            "nothing busy: the running light"
        );
        assert_eq!(
            xbox_light(&[Thinking, Idle], &p),
            Some((Light::SlowPulse, 20))
        );
        assert_eq!(
            xbox_light(&[Finished, Thinking], &p),
            Some((Light::SlowPulse, 20)),
            "BUSY order, as the MPK"
        );
        let mut bright = p.clone();
        bright.xbox_brightness = [50, 35, 5, 20]; // v7 ticket 132: each state's own brightness
        assert_eq!(
            xbox_light(&[Finished, NeedsDecision], &bright),
            Some((Light::FastBlink, 50))
        );
        assert_eq!(
            xbox_light(&[Thinking], &bright),
            Some((Light::SlowPulse, 5))
        );
        let mut quiet = p.clone();
        quiet.xbox[0].0 = Light::Off;
        assert_eq!(
            xbox_light(&[NeedsDecision, Thinking], &quiet),
            Some((Light::Off, 20)),
            "a state set to off turns the light off"
        );
        let src = |s: AgentState| ("claude".to_string(), s);
        let codex = |s: AgentState| ("codex".to_string(), s);
        assert_eq!(
            rumble_for(&[src(Thinking)], &[src(Finished)], &p),
            Rumble::Short
        );
        assert_eq!(
            rumble_for(&[src(Finished)], &[src(Finished)], &p),
            Rumble::Off,
            "once"
        );
        assert_eq!(
            rumble_for(&[src(Thinking)], &[src(NeedsInput)], &p),
            Rumble::Off
        );
        assert_eq!(rumble_for(&[], &[src(Idle)], &p), Rumble::Off);
        // One source staying put while another changes: only the change counts.
        let before = [src(Finished), codex(Thinking)];
        assert_eq!(
            rumble_for(&before, &[src(Finished), codex(NeedsInput)], &p),
            Rumble::Off
        );
        assert_eq!(
            rumble_for(&before, &[src(Finished), codex(NeedsDecision)], &p),
            Rumble::Short
        );
        // Going busy again rumbles only if that state's pattern says so; the longest wins.
        let mut busy = p.clone();
        busy.xbox[2].1 = Rumble::Short;
        assert_eq!(
            rumble_for(&[src(Finished)], &[src(Thinking)], &p),
            Rumble::Off
        );
        assert_eq!(
            rumble_for(&[src(Finished)], &[src(Thinking)], &busy),
            Rumble::Short
        );
        let mut long = p.clone();
        long.xbox[3].1 = Rumble::Long;
        let both = [src(Finished), codex(NeedsDecision)];
        assert_eq!(
            rumble_for(&[], &both, &long),
            Rumble::Long,
            "the longest wins"
        );
    }

    use super::*;

    /// v9 ticket 19: recorded status signals (idle, working, blocked, done, error), each with its
    /// reason, against Orca's own word. An older one, or one it adds later, changes nothing.
    /// v9 ticket 152: the file says which are recordings.
    #[test]
    fn recorded_signals_give_the_state_and_the_reason_and_an_old_one_changes_nothing() {
        use AgentState::*;
        let live = orca_live_sessions(include_str!("../../testdata/orca-status-signals.json"));
        let seen = (live.unwrap().iter())
            .map(|s| {
                let best = newest([s.report(), s.signal.clone()].into_iter().flatten()).unwrap();
                (best.state, best.reason, best.from)
            })
            .collect::<Vec<_>>();
        let said = |state, reason: &str, from| (state, Some(reason.to_owned()), from);
        assert_eq!(
            seen,
            [
                // At rest doesn't undo a finished turn nobody has looked at.
                (Finished, None, Source::Orca),
                said(Thinking, "Installing updates", Source::Signal),
                said(
                    NeedsDecision,
                    "asks permission: Apply 3 to add, 1 to change?",
                    Source::Signal
                ),
                said(NeedsInput, "asks a question", Source::Signal),
                said(
                    NeedsInput,
                    "needs a sign-in: Password required",
                    Source::Signal
                ),
                said(Finished, "Upgraded 12 packages", Source::Signal),
                said(Finished, "failed: rsync failed", Source::Signal),
                (Thinking, None, Source::Orca),
                // Orca's word for the same wait, just after: the signal knows more.
                said(NeedsDecision, "asks permission: Same wait", Source::Signal),
                (Thinking, None, Source::Orca),
                (Thinking, None, Source::Orca),
                (Idle, None, Source::Signal),
                // Much later: it may be another question.
                (NeedsInput, None, Source::Orca),
                // v9 ticket 152: Orca calls an idle signal "done"; with no turn finished, it isn't.
                (Idle, None, Source::Signal),
            ]
        );
    }

    /// v9 ticket 19: a program's words are untrusted: nothing hidden in them, no endless line,
    /// and one from ahead of the clock is ignored.
    #[test]
    fn a_signal_is_shown_as_one_safe_line_and_never_from_the_future() {
        let value = |message: &str, at: u64| serde_json::json!({"state": "working", "message": message, "observedAt": at});
        let hostile = format!("\u{1b}[31mred\u{202e}\n{}", "x".repeat(900));
        let report = signal(&value(&hostile, 1)).unwrap();
        let reason = report.reason.unwrap();
        assert!(reason.starts_with("[31mred xxx"), "{reason}");
        assert_eq!(reason.chars().count(), 200);
        let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_secs() * 1000;
        for ahead in [now + 3_600_000, u64::MAX] {
            assert_eq!(signal(&value("later", ahead)), None);
        }
        assert_eq!(signal(&value(" ", 1)).unwrap().reason, None);
        let undated = serde_json::json!({"state": "blocked"});
        assert_eq!(signal(&undated), None, "it can't be compared");
    }

    /// v7.9 ticket 02: an agent that never reported since boot is not running, never idle or
    /// busy from an old file or from another agent's session.
    #[test]
    fn an_agent_that_never_reported_since_boot_reads_as_not_running() {
        let dir = std::env::temp_dir().join(format!("vibeconsole-never-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // The user's folder on 29 Nov 2026: one Claude session, no agent file for codex.
        let claude = "thinking\t0\tclaude\t/home/me/VibeConsole\t\n";
        std::fs::write(dir.join("session-ce9d0bbe"), claude).unwrap();
        // A Codex session another app started reports as a session, not as the codex agent.
        std::fs::write(
            dir.join("session-01a2258a"),
            "thinking\t0\tcodex\t/srv/other\t\n",
        )
        .unwrap();
        let now = std::time::SystemTime::now();
        assert_eq!(read_in(&dir, "codex", Some(now)), NotRunning);
        let found = sessions_in(&dir, std::time::Duration::MAX, |_| true);
        let claude = found.iter().find(|s| s.kind == "claude").unwrap();
        assert_eq!(claude.state, Thinking, "Claude shows by its own state");
        // A file from before boot doesn't count; one written since does.
        write_in(&dir, "codex", Thinking).unwrap();
        let later = now + std::time::Duration::from_secs(3600);
        assert_eq!(read_in(&dir, "codex", Some(later)), NotRunning);
        assert_eq!(
            read_in(
                &dir,
                "codex",
                Some(now - std::time::Duration::from_secs(60))
            ),
            Thinking
        );
        assert_eq!(
            read_in(&dir, "codex", None),
            Thinking,
            "boot time unknown: the file counts"
        );
        // Not running is never busy: no light, no tmux check, no busy time.
        assert_eq!(busy_index(&[NotRunning, Idle]), None);
        let agents = vec![("codex".to_string(), "codex".to_string(), NotRunning)];
        assert!(vanished(&agents, |_| Some(false)).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn state_files_validate_and_finished_clears_only_for_the_attended_window() {
        let dir = std::env::temp_dir().join(format!("vibeconsole-status-{}", std::process::id()));
        let read_in = |dir: &Path, agent: &str| read_in(dir, agent, None);
        assert_eq!(read_in(&dir, "claude"), NotRunning); // nothing written yet
        write_in(&dir, "claude", Thinking).unwrap();
        assert_eq!(read_in(&dir, "claude"), Thinking);
        write_in(&dir, "claude", Finished).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("agent-claude")).unwrap(),
            "finished\n"
        );
        // A word that isn't a state is refused where it's read; a state no agent reports
        // (not-running is only ever read) and a bad name are refused here.
        assert!(reported("busy").is_err());
        for (agent, state) in [("claude", NotRunning), ("../x", Idle), ("", Idle)] {
            assert!(write_in(&dir, agent, state).is_err());
        }
        assert_eq!(read_in(&dir, "claude"), Finished); // rejected writes changed nothing
        // G2: a state file that cannot be written names file I/O.
        std::fs::remove_file(dir.join("agent-claude")).unwrap();
        std::fs::create_dir(dir.join("agent-claude")).unwrap();
        let error = write_in(&dir, "claude", Idle).unwrap_err().to_string();
        assert!(error.starts_with("file I/O: "), "{error}");
        std::fs::remove_dir(dir.join("agent-claude")).unwrap();
        write_in(&dir, "claude", Finished).unwrap();
        std::fs::write(dir.join("agent-codex"), "garbage").unwrap();
        assert_eq!(read_in(&dir, "codex"), Idle);
        std::fs::remove_dir_all(&dir).unwrap();

        let agents = vec![
            ("claude".to_string(), "claude".to_string(), Finished),
            ("codex".to_string(), "codex".to_string(), Finished),
            ("yolo".to_string(), "yolo".to_string(), Thinking),
        ];
        let finished = |_: &str| Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(100));
        let seen = |ok, clients: &str| {
            let used = tmux_used(&mut |_| Ok((ok, clients.to_owned())));
            attended(&agents, &used, finished)
        };
        assert_eq!(seen(true, "101 50 attached,focused claude"), ["claude"]);
        assert!(seen(true, "101 50 attached,focused yolo").is_empty()); // not finished
        assert!(seen(true, "").is_empty()); // no terminal
        assert!(seen(false, "can't find session: vibe").is_empty());
        // Stuck states: only busy agents whose window is known to be gone are cleared.
        let alive = |window: &str| match window {
            "claude" => Some(false), // window closed or tmux server killed
            "codex" => Some(true),
            _ => None, // tmux could not be asked
        };
        assert_eq!(vanished(&agents, alive), ["claude"]);
        // Hooks report only from a live pane in the agent's own vibe window.
        assert!(own_window(Some("vibe\tcodex"), "codex"));
        assert!(!own_window(Some("vibe\tclaude"), "codex")); // another agent's window
        assert!(!own_window(Some("work\tcodex"), "codex")); // another tmux session
        assert!(!own_window(None, "codex")); // pane or tmux server gone (leaked daemon)
        let idle = vec![("claude".to_string(), "claude".to_string(), Idle)];
        assert!(vanished(&idle, alive).is_empty());
        assert!(command(&["claude".into()]).is_err());
        assert!(command(&["a".into(), "b".into(), "c".into(), "d".into()]).is_err());
        let claude = TOOLS[0].hooks();
        assert!(claude.contains("\"matcher\": \"AskUserQuestion\""));
        assert!(claude.contains("\"PermissionRequest\""));
        assert!(claude.contains("agent-event claude"));
        assert!(TOOLS[1].hooks().contains("\"PermissionRequest\""));
    }

    /// Ticket 15: install merges only VibeConsole's missing hooks, keeps everything else and its
    /// order, backs up first, refuses invalid files unchanged; doctor names what is missing.
    /// v7.9 ticket 48: doctor names a file whose VibeConsole hooks are all the old
    /// `agent-status -` entries as out of date, never as missing; the file is only read.
    #[test]
    fn doctor_names_old_hooks_out_of_date() {
        let dir =
            std::env::temp_dir().join(format!("vibeconsole-old-hooks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("hooks.json");
        let tool = TOOLS[1];
        let hooks = (tool.events.iter())
            .map(|(e, _, _)| (e.to_string(), serde_json::json!([{"hooks": [{"type": "command", "command": "vibeconsole agent-status - finished"}]}])))
            .collect::<serde_json::Map<_, _>>();
        let text = serde_json::json!({ "hooks": hooks }).to_string();
        std::fs::write(&path, &text).unwrap();
        let line = status_in(&path, tool).unwrap();
        assert!(
            line.starts_with("out of date: old agent-status entries for "),
            "{line}"
        );
        assert!(line.ends_with("; Agents can update them"), "{line}");
        assert!(!line.contains("missing"), "{line}");
        assert_eq!(
            tool.hooks_summary(&path),
            "hooks out of date (old agent-status entries; Enter: update)"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text, "only read");
        // A look-alike command isn't VibeConsole's old hook.
        let other = text.replace(
            "vibeconsole agent-status - finished",
            "echo vibeconsole agent-status - finished",
        );
        std::fs::write(&path, other).unwrap();
        assert!(
            tool.hooks_summary(&path)
                .starts_with("hooks incomplete (5 of 5 missing)")
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Oh My Pi's hooks are VibeConsole's extension file: written whole when missing, a
    /// changed copy is out of date and backed up before it's replaced, an equal one is kept.
    #[test]
    fn omp_extension_installs_whole_and_backs_up_a_changed_copy() {
        let dir = std::env::temp_dir().join(format!("vibeconsole-omp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let tool = TOOLS[2];
        let path = dir.join(tool.folder).join(tool.file);
        assert_eq!(tool.hooks_summary(&path), "hooks not set up");
        assert!(status_in(&path, tool).unwrap().starts_with("missing (no "));
        let note = install_in(&path, tool).unwrap();
        assert!(
            note.starts_with("Installed in ") && !note.contains("backup"),
            "{note}"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), OMP_EXTENSION);
        assert_eq!(tool.hooks_summary(&path), "hooks installed");
        assert!(status_in(&path, tool).unwrap().starts_with("installed ("));
        assert!(
            install_in(&path, tool)
                .unwrap()
                .starts_with("Already installed")
        );
        std::fs::write(&path, "// my own edit\n").unwrap();
        assert!(tool.hooks_summary(&path).starts_with("hooks out of date"));
        assert!(status_in(&path, tool).unwrap().starts_with("out of date: "));
        let note = install_in(&path, tool).unwrap();
        assert!(note.contains("; backup "), "{note}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), OMP_EXTENSION);
        let backups = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p != &path)
            .collect::<Vec<_>>();
        assert_eq!(backups.len(), 1, "{backups:?}");
        // Oh My Pi loads only `.ts`/`.js` files from the folder: the backup stays unloaded.
        assert!(!backups[0].to_string_lossy().ends_with(".ts"));
        assert_eq!(
            std::fs::read_to_string(&backups[0]).unwrap(),
            "// my own edit\n"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// v9 ticket 25: a real Pi and a real OpenCode session, recorded through VibeConsole's own
    /// extension and plugin (`testdata/live-numbers-fixtures.md`): every call's state in order,
    /// and the numbers the session ended with.
    #[test]
    fn a_recorded_pi_and_opencode_session_fills_state_and_numbers() {
        let dir = std::env::temp_dir().join(format!("vibeconsole-recorded-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for (program, recorded, id, model, tokens, cost) in [
            (
                "pi",
                include_str!("../../testdata/pi-session.jsonl"),
                "01a2ae61-89bf-74b7-9f0d-548bd007d0ab",
                "stand-in",
                None, // from its session file, as Claude Code's
                0.01233,
            ),
            (
                "opencode",
                include_str!("../../testdata/opencode-session.jsonl"),
                "ses_d519e48aaffei8QIlZ7SwEmEsv",
                "Stand In",
                Some(4936),
                0.0,
            ),
        ] {
            let tool = *TOOLS.iter().find(|t| t.program == program).unwrap();
            let mut states = Vec::new();
            for line in recorded.lines() {
                let call: serde_json::Value = serde_json::from_str(line).unwrap();
                let input = call["input"].to_string();
                if call["args"] == "statusline" {
                    crate::numbers::write_claude(&input, "/home/me/.claude", &dir).unwrap();
                    write_context(&input, program, &dir).unwrap();
                    continue;
                }
                assert_eq!(call["args"], format!("agent-event {program}"));
                let event = read_event(input.as_bytes(), tool.events).unwrap();
                assert_eq!((&*event.session_id, &*event.cwd), (id, "/work/app"));
                states.push(event.state);
            }
            states.dedup();
            let asked = [
                Idle, Thinking, Finished, Thinking, NeedsInput, Thinking, Finished, Idle,
            ];
            assert_eq!(states, asked, "{program}");
            let (numbers, _) = crate::numbers::read_claude(&dir, id).unwrap();
            assert_eq!((numbers.used, numbers.size), (Some(12), Some(10_000)));
            assert_eq!(numbers.model.as_deref(), Some(model));
            assert_eq!(numbers.tokens, tokens);
            assert!((numbers.cost.unwrap() - cost).abs() < 1e-9, "{numbers:?}");
            let context = read_context(&dir, program).unwrap();
            assert_eq!((context.used, context.size), (Some(12), Some(10_000)));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// v9 ticket 25: a tool that loads a file of ours (Pi, OpenCode, Oh My Pi): install and
    /// remove leave every other file in its folder as it was; a changed copy is kept as a
    /// backup, never deleted.
    #[test]
    fn installing_and_removing_an_extension_leaves_the_users_files_alone() {
        let root = std::env::temp_dir().join(format!("vibeconsole-remove-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for program in ["pi", "opencode", "omp"] {
            let tool = *TOOLS.iter().find(|t| t.program == program).unwrap();
            let folder = root.join(tool.folder);
            let path = folder.join(tool.file);
            // What a user (and Orca, on this PC) already has there.
            let theirs = [
                "settings.json",
                "tui.json",
                "extensions/mine.ts",
                "plugins/orca.js",
            ];
            for file in theirs {
                std::fs::create_dir_all(folder.join(file).parent().unwrap()).unwrap();
                std::fs::write(folder.join(file), format!("{{ \"their\":  \"{file}\" }}")).unwrap();
            }
            let files = || {
                let mut found = Vec::new();
                let mut folders = vec![folder.clone()];
                while let Some(at) = folders.pop() {
                    for entry in std::fs::read_dir(at).unwrap() {
                        let at = entry.unwrap().path();
                        found.push((at.clone(), std::fs::read(&at).unwrap_or_default()));
                        folders.extend(at.is_dir().then_some(at));
                    }
                }
                found.sort();
                found
            };
            let before = files();
            assert!(!removable_in(&path, tool) && !path.exists());
            assert!(
                remove_in(&path, tool, &root)
                    .unwrap()
                    .starts_with("Nothing to remove")
            );
            install_in(&path, tool).unwrap();
            assert_eq!(tool.hooks_summary(&path), "hooks installed");
            assert!(removable_in(&path, tool));
            let note = remove_in(&path, tool, &root).unwrap();
            assert!(note.starts_with("Removed "), "{note}");
            assert_eq!(files(), before, "{program}: as if it had never been there");
            install_in(&path, tool).unwrap();
            std::fs::write(&path, "// my own edit\n").unwrap();
            let note = remove_in(&path, tool, &root).unwrap();
            assert!(note.contains("kept as "), "{note}");
            assert!(!path.exists());
            let kept = (files().into_iter())
                .filter(|(_, text)| text == b"// my own edit\n")
                .collect::<Vec<_>>();
            assert_eq!(kept.len(), 1);
            let name = kept[0].0.to_string_lossy().into_owned();
            assert!(
                !name.ends_with(".ts") && !name.ends_with(".js"),
                "{name}: never loaded"
            );
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    /// v9 ticket 174: Claude Code and Codex keep our hooks in their own settings: Install then
    /// Remove gives the user's file back, key order and permissions included.
    #[test]
    fn removing_hooks_gives_the_users_settings_back() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("vibeconsole-unhook-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (path, saved) = (dir.join("settings.json"), dir.join("statusline-command"));
        let read = || std::fs::read_to_string(&path).unwrap();
        // Compact text of the parsed file: equal only with the same keys in the same order.
        let json = |text: &str| {
            let value: serde_json::Value = serde_json::from_str(text).unwrap();
            value.to_string()
        };
        let backups = || {
            let names = std::fs::read_dir(&dir).unwrap();
            names
                .filter(|e| {
                    let name = e.as_ref().unwrap().file_name();
                    name.to_string_lossy().contains(".bak-vibeconsole-")
                })
                .count()
        };
        let line =
            r#""statusLine": {"padding": 2, "type": "command", "command": " ~/my-line.sh "}, "#;
        let theirs = r#""hooks": {"Stop": [{"hooks": [{"type": "command", "command": "notify-send done"}]}], "PreCompact": [], "SessionEnd": [{"matcher": "x", "hooks": []}]}, "#;
        for tool in [TOOLS[0], TOOLS[1]] {
            for before in [
                format!(r#"{{"model": "opus", {line}{theirs}"tui": 1, "env": {{}}}}"#),
                format!(r#"{{{theirs}"b": 1, "a": 2}}"#),
                format!(r#"{{{line}"b": 1, "a": 2, "c": 3}}"#),
                "{}".into(),
            ] {
                std::fs::write(&path, &before).unwrap();
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
                let made = backups();
                install_in(&path, tool).unwrap();
                if tool.statusline {
                    install_statusline(&path, &saved).unwrap();
                    // Each write keeps the file it replaced, also within one second.
                    assert_eq!(backups(), made + 2);
                }
                assert!(removable_in(&path, tool));
                let (installed, made) = (read(), backups());
                let note = remove_in(&path, tool, &saved).unwrap();
                assert!(
                    note.starts_with("Removed ") && note.contains("; backup "),
                    "{note}"
                );
                assert_eq!(json(&read()), json(&before), "{}", tool.name);
                assert_eq!(backups(), made + 1);
                let backup = note.split("; backup ").nth(1).unwrap();
                let backup = backup
                    .split([';', ' '])
                    .next()
                    .unwrap()
                    .trim_end_matches('.');
                assert_eq!(std::fs::read_to_string(backup).unwrap(), installed);
                let mode = std::fs::metadata(&path).unwrap().permissions().mode();
                assert_eq!(mode & 0o777, 0o600, "{}", tool.name);
                assert!(!saved.exists(), "deleted once it is back in the settings");
                // Nothing of ours is left: no write, no backup.
                assert!(!removable_in(&path, tool));
                let (text, made) = (read(), backups());
                let note = remove_in(&path, tool, &saved).unwrap();
                assert!(note.starts_with("Nothing to remove"), "{note}");
                assert_eq!((read(), backups()), (text, made));
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// v9 ticket 174: only VibeConsole's own entries go, and a file that can't be read as
    /// settings, or whose saved status line can't be read, is refused unchanged.
    #[test]
    fn removing_hooks_keeps_everything_that_is_not_ours() {
        let dir = std::env::temp_dir().join(format!("vibeconsole-ours-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (path, saved) = (dir.join("settings.json"), dir.join("statusline-command"));
        let read = || std::fs::read_to_string(&path).unwrap();
        let claude = TOOLS[0];
        // Beside ours in one group; old entries, also under an event no longer used; another
        // tool's; a longer command that only runs ours too; a status line that isn't ours.
        std::fs::write(
            &path,
            r#"{"statusLine": {"command": "mine.sh"}, "hooks": {
                "Stop": [{"matcher": "m", "hooks": [
                    {"command": "vibeconsole agent-event claude"}, {"command": "mine"},
                    {"command": "vibeconsole agent-status - finished"}]}, {"hooks": []}],
                "Old": [{"hooks": [{"command": "vibeconsole agent-status - thinking"}]}],
                "PostToolUse": [{"hooks": [{"command": "vibeconsole agent-event codex"}]},
                    {"hooks": [{"command": "log && vibeconsole agent-event claude"}]}]}}"#,
        )
        .unwrap();
        std::fs::write(&saved, "from-before.sh").unwrap();
        remove_in(&path, claude, &saved).unwrap();
        let left: serde_json::Value = serde_json::from_str(&read()).unwrap();
        assert_eq!(
            left,
            serde_json::json!({"statusLine": {"command": "mine.sh"}, "hooks": {
                "Stop": [{"matcher": "m", "hooks": [{"command": "mine"}]}, {"hooks": []}],
                "PostToolUse": [{"hooks": [{"command": "vibeconsole agent-event codex"}]},
                    {"hooks": [{"command": "log && vibeconsole agent-event claude"}]}]}})
        );
        assert!(saved.exists(), "not put back, so not deleted");
        // Our line with none of theirs saved goes; so does a saved one that is ours.
        for theirs in [None, Some("/x/vibeconsole statusline")] {
            let _ = std::fs::remove_file(&saved);
            if let Some(theirs) = theirs {
                std::fs::write(&saved, theirs).unwrap();
            }
            let ours = r#"{"a": 1, "statusLine": {"type": "command", "command": "vibeconsole statusline"}, "b": 2, "c": 3}"#;
            std::fs::write(&path, ours).unwrap();
            remove_in(&path, claude, &saved).unwrap();
            assert_eq!(read(), "{\n  \"a\": 1,\n  \"b\": 2,\n  \"c\": 3\n}\n");
            assert!(!saved.exists());
        }
        let both = r#"{"statusLine": {"command": "~/my-line.sh; vibeconsole statusline"}}"#;
        std::fs::write(&path, both).unwrap();
        assert!(!removable_in(&path, claude), "a longer command is theirs");
        // Refused unchanged, with no backup and theirs still saved.
        let files = || std::fs::read_dir(&dir).unwrap().count();
        std::fs::write(&saved, "mine.sh").unwrap();
        let count = files();
        for bad in [
            "{not json",
            "[1, 2]",
            r#"{"hooks": []}"#,
            r#"{"hooks": {"Stop": 3}}"#,
        ] {
            std::fs::write(&path, bad).unwrap();
            assert!(!removable_in(&path, claude));
            let error = remove_in(&path, claude, &saved).unwrap_err().to_string();
            assert!(error.starts_with("validation: "), "{error}");
            assert!(error.contains("not changed: "), "{error}");
            assert_eq!((read().as_str(), files()), (bad, count));
        }
        // The save fails: theirs is still kept, for the line that still runs it.
        let ours = r#"{"statusLine": {"command": "vibeconsole statusline"}}"#;
        std::fs::write(&path, ours).unwrap();
        let blocked = dir.join("settings.json.vibeconsole-tmp");
        std::fs::create_dir(&blocked).unwrap();
        assert!(remove_in(&path, claude, &saved).is_err());
        std::fs::remove_dir(&blocked).unwrap();
        assert_eq!(read(), ours);
        assert_eq!(std::fs::read_to_string(&saved).unwrap(), "mine.sh");
        let count = files();
        std::fs::write(&saved, [0xff]).unwrap(); // not text: their line can't be put back
        assert!(remove_in(&path, claude, &saved).is_err());
        assert_eq!((read().as_str(), files()), (ours, count));
        assert!(saved.exists());
        // No file at all.
        std::fs::remove_file(&path).unwrap();
        assert!(!removable_in(&path, claude));
        let note = remove_in(&path, claude, &saved).unwrap();
        assert!(note.starts_with("Nothing to remove (no "), "{note}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// PR 763: a hook Remove that cannot read or write the file names its stage.
    #[test]
    fn a_failed_hook_remove_names_its_stage() {
        let dir =
            std::env::temp_dir().join(format!("vibeconsole-unhook-stage-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let saved = dir.join("statusline-command");
        // Claude Code: the settings path is a directory, so the read fails.
        let json = dir.join("settings.json");
        std::fs::create_dir(&json).unwrap();
        let error = remove_in(&json, TOOLS[0], &saved).unwrap_err().to_string();
        assert!(error.starts_with("file I/O: "), "{error}");
        assert!(error.contains("not changed: "), "{error}");
        // Oh My Pi: the extension path is a directory, so the read fails.
        let omp = *TOOLS.iter().find(|t| t.program == "omp").unwrap();
        let file = dir.join(omp.file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::create_dir(&file).unwrap();
        let error = remove_in(&file, omp, &saved).unwrap_err().to_string();
        assert!(error.starts_with("file I/O: "), "{error}");
        // After a real install, a blocked save is still a staged file error and changes nothing.
        let path = dir.join("hooks.json");
        std::fs::write(&path, "{}").unwrap();
        install_in(&path, TOOLS[1]).unwrap();
        let before = std::fs::read_to_string(&path).unwrap();
        let blocked = dir.join("hooks.json.vibeconsole-tmp");
        std::fs::create_dir(&blocked).unwrap();
        let error = remove_in(&path, TOOLS[1], &saved).unwrap_err().to_string();
        assert!(error.starts_with("file I/O: "), "{error}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// E2: a hook Install that cannot read or write the file names file I/O; invalid JSON
    /// stays validation.
    #[test]
    fn a_failed_hook_install_names_its_stage() {
        let dir = std::env::temp_dir().join(format!(
            "vibeconsole-hook-install-stage-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Claude Code: the settings path is a directory, so the read fails.
        let json = dir.join("settings.json");
        std::fs::create_dir(&json).unwrap();
        let error = install_in(&json, TOOLS[0]).unwrap_err().to_string();
        assert!(error.starts_with("file I/O: "), "{error}");
        assert!(error.contains("not changed: "), "{error}");
        // Oh My Pi: the extension path is a directory, so the read fails.
        let omp = *TOOLS.iter().find(|t| t.program == "omp").unwrap();
        let file = dir.join(omp.file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::create_dir(&file).unwrap();
        let error = install_in(&file, omp).unwrap_err().to_string();
        assert!(error.starts_with("file I/O: "), "{error}");
        // Invalid JSON stays validation and changes nothing.
        let path = dir.join("hooks.json");
        std::fs::write(&path, "{not json").unwrap();
        let error = install_in(&path, TOOLS[1]).unwrap_err().to_string();
        assert!(error.starts_with("validation: "), "{error}");
        assert!(error.contains("not changed: "), "{error}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{not json");
        // A blocked save is still a staged file error and changes nothing.
        std::fs::write(&path, "{}").unwrap();
        let before = std::fs::read_to_string(&path).unwrap();
        let blocked = dir.join("hooks.json.vibeconsole-tmp");
        std::fs::create_dir(&blocked).unwrap();
        let error = install_in(&path, TOOLS[1]).unwrap_err().to_string();
        assert!(error.starts_with("file I/O: "), "{error}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// E3: a failed Claude status-line write names its stage.
    #[test]
    fn a_failed_status_line_install_names_its_stage() {
        let dir = std::env::temp_dir().join(format!(
            "vibeconsole-statusline-stage-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let settings = dir.join("settings.json");
        let saved = dir.join("statusline-command");
        std::fs::write(
            &settings,
            r#"{"statusLine":{"type":"command","command":"~/my-line.sh"}}"#,
        )
        .unwrap();
        // Keeping their own line fails: the saved path is a directory.
        std::fs::create_dir(&saved).unwrap();
        let error = install_statusline(&settings, &saved)
            .unwrap_err()
            .to_string();
        assert!(error.starts_with("file I/O: "), "{error}");
        std::fs::remove_dir(&saved).unwrap();
        // The settings path is a directory, so the read fails.
        let blocked = dir.join("blocked.json");
        std::fs::create_dir(&blocked).unwrap();
        let error = install_statusline(&blocked, &saved)
            .unwrap_err()
            .to_string();
        assert!(error.starts_with("file I/O: "), "{error}");
        // Invalid JSON is refused and names validation.
        std::fs::write(&settings, "{not json").unwrap();
        let error = install_statusline(&settings, &saved)
            .unwrap_err()
            .to_string();
        assert!(error.starts_with("validation: "), "{error}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn hooks_install_merges_backs_up_and_refuses_invalid_files() {
        let dir = std::env::temp_dir().join(format!("vibeconsole-hooks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("settings.json");
        assert!(
            status_in(&path, TOOLS[0])
                .unwrap()
                .starts_with("missing (no ")
        );
        // A missing file is created with all three hooks.
        assert!(
            install_in(&path, TOOLS[0])
                .unwrap()
                .starts_with("Installed")
        );
        assert!(status_in(&path, TOOLS[0]).unwrap().starts_with("installed"));
        let created: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            created["hooks"]["Notification"][0]["matcher"],
            "elicitation_dialog|elicitation_url_dialog"
        );
        assert_eq!(
            created["hooks"]["PreToolUse"][0]["matcher"],
            "AskUserQuestion"
        );
        // An existing file keeps its keys, order, other hooks and permissions.
        let existing = r#"{"theme": "dark", "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "notify-send done"}]}]}, "tui": "fullscreen"}"#;
        std::fs::write(&path, existing).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(
            status_in(&path, TOOLS[0]).unwrap(),
            format!(
                "missing UserPromptSubmit, PreToolUse, PermissionRequest, PostToolUse, Notification, Stop, SessionEnd in {}; Agents can install them",
                path.display()
            )
        );
        let note = install_in(&path, TOOLS[0]).unwrap();
        assert!(note.contains("backup "), "{note}");
        let text = std::fs::read_to_string(&path).unwrap();
        let merged: serde_json::Value = serde_json::from_str(&text).unwrap();
        let keys = merged.as_object().unwrap().keys().collect::<Vec<_>>();
        assert_eq!(keys, ["theme", "hooks", "tui"]);
        assert_eq!(
            merged["hooks"]["Stop"][0]["hooks"][0]["command"],
            "notify-send done"
        );
        assert_eq!(
            merged["hooks"]["Stop"][1]["hooks"][0]["command"],
            "vibeconsole agent-event claude"
        );
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let backups = std::fs::read_dir(&dir)
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .contains(".bak-vibeconsole-")
            })
            .count();
        assert_eq!(backups, 1);
        // A second install changes nothing.
        assert!(
            install_in(&path, TOOLS[0])
                .unwrap()
                .starts_with("Already installed")
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        // Invalid JSON, a non-object, or a malformed hooks entry is refused unchanged.
        for bad in [
            "{not json",
            "[1, 2]",
            r#"{"hooks": []}"#,
            r#"{"hooks": {"Stop": 3}}"#,
        ] {
            std::fs::write(&path, bad).unwrap();
            assert!(install_in(&path, TOOLS[1]).is_err(), "{bad}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), bad);
        }
        std::fs::write(&path, "{not json").unwrap();
        assert!(status_in(&path, TOOLS[1]).is_err()); // doctor: unreadable
        assert!(TOOLS[1].hooks().contains("vibeconsole agent-event codex"));
        // v7.9 ticket 03: old `agent-status -` entries are replaced, the user's own kept.
        let old = r#"{"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "vibeconsole agent-status - finished"}]}, {"hooks": [{"type": "command", "command": "notify-send done"}, {"type": "command", "command": "vibeconsole agent-status - finished"}]}]}}"#;
        std::fs::write(&path, old).unwrap();
        assert!(
            install_in(&path, TOOLS[1])
                .unwrap()
                .starts_with("Installed")
        );
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("agent-status"), "{text}");
        let merged: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            merged["hooks"]["Stop"],
            serde_json::json!([
                {"hooks": [{"type": "command", "command": "notify-send done"}]},
                {"hooks": [{"type": "command", "command": "vibeconsole agent-event codex"}]}
            ])
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// v7.9 ticket 50: a hook body far over 1 MiB (a PostToolUse with huge tool output, the
    /// kept fields before and after it) still sets its session's state; the output is read
    /// past, never kept. One without valid kept fields is refused with its stage, writing
    /// nothing; past the stream's cap it's refused as over.
    #[test]
    fn large_hook_bodies_still_set_the_state() {
        let dir = std::env::temp_dir().join(format!("vibeconsole-big-hook-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        const OUTPUT: &str = "SECRET-TOOL-OUTPUT ";
        let body = |id: &str| {
            format!(
                r#"{{"session_id": "{id}", "tool_response": {{"stdout": "{}", "lines": [1, 2, {{"x": null}}]}}, "cwd": "/work/big", "hook_event_name": "PostToolUse"}}"#,
                OUTPUT.repeat(5 * (1 << 20) / OUTPUT.len())
            )
        };
        let tool = TOOLS[0];
        let big = body("big-1");
        assert!(big.len() > 5 << 20);
        let event = read_event(big.as_bytes(), tool.events).unwrap();
        assert_eq!(
            (event.state, event.session_id.as_str(), event.cwd.as_str()),
            (Thinking, "big-1", "/work/big")
        );
        write_session(&dir, &event, 0, tool.program, None).unwrap();
        for entry in std::fs::read_dir(&dir).unwrap() {
            let text = std::fs::read_to_string(entry.unwrap().path()).unwrap();
            assert!(!text.contains("SECRET"), "{text}");
        }
        let before = std::fs::read_dir(&dir).unwrap().count();
        let error = read_event(body("../x").as_bytes(), tool.events)
            .unwrap_err()
            .to_string();
        assert!(
            error.starts_with("agent-event: checking the hook input: session_id"),
            "{error}"
        );
        assert!(!error.contains("SECRET"), "{error}");
        let error = read_bounded(big.as_bytes(), tool.events, 1 << 20)
            .unwrap_err()
            .to_string();
        assert_eq!(error, "agent-event: reading the hook input: over 1 MiB");
        assert_eq!(
            std::fs::read_dir(&dir).unwrap().count(),
            before,
            "nothing written"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// v7.9 ticket 03: Claude Code and Codex hook JSON, prompt text and tool input included,
    /// set each session's state; only the event, session id, folder and kind are kept; bad
    /// input is refused with its stage and writes nothing; old `agent-status` still works.
    #[test]
    fn agent_events_keep_only_safe_fields_and_refuse_bad_input() {
        let dir = std::env::temp_dir().join(format!("vibeconsole-events-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        const SECRET: &str = "SECRET-PROMPT-TEXT";
        let fixture = |event: &str, id: &str, cwd: &str| {
            serde_json::json!({
                "session_id": id, "transcript_path": "/home/me/.claude/t.jsonl", "cwd": cwd,
                "hook_event_name": event, "prompt": SECRET,
                "tool_name": "Bash", "tool_input": {"command": SECRET},
                "last_assistant_message": SECRET,
            })
            .to_string()
        };
        let send = |tool: Tool, json: &str| {
            let event = read_event(json.as_bytes(), tool.events)?;
            write_session(&dir, &event, 0, tool.program, None)?;
            note_report(&dir, tool.program, event.state)
        };
        let states = || {
            let mut found = sessions_in(&dir, std::time::Duration::MAX, |_| true)
                .into_iter()
                .map(|s| (s.kind, s.cwd, s.state))
                .collect::<Vec<_>>();
            found.sort_by_key(|(kind, cwd, state)| (*kind, cwd.clone(), state.as_str()));
            found
        };
        let (claude, codex, omp) = (TOOLS[0], TOOLS[1], TOOLS[2]);
        for (tool, event, state) in [
            (claude, "UserPromptSubmit", Thinking),
            (claude, "PreToolUse", NeedsDecision),
            (claude, "PermissionRequest", NeedsInput),
            (claude, "PostToolUse", Thinking),
            (claude, "Notification", NeedsInput),
            (claude, "Stop", Finished),
            (codex, "UserPromptSubmit", Thinking),
            (codex, "PermissionRequest", NeedsInput),
            (codex, "PostToolUse", Thinking),
            (codex, "Stop", Finished),
            (omp, "agent_start", Thinking),
            (omp, "tool_call", NeedsDecision),
            (omp, "tool_approval_requested", NeedsInput),
            (omp, "tool_result", Thinking),
            (omp, "agent_end", Finished),
        ] {
            let id = format!("{}-1", tool.program);
            let cwd = format!("/work/{}", tool.program);
            send(tool, &fixture(event, &id, &cwd)).unwrap();
            let kept = states();
            assert!(
                kept.contains(&(tool.program, cwd, state)),
                "{event}: {kept:?}"
            );
            assert_eq!(last_report(&dir, tool.program).unwrap().1, state);
        }
        // The prompt, tool input and transcript path are in no file afterwards.
        for entry in std::fs::read_dir(&dir).unwrap() {
            let text = std::fs::read_to_string(entry.unwrap().path()).unwrap();
            assert!(!text.contains(SECRET) && !text.contains(".jsonl"), "{text}");
        }
        // SessionEnd (Oh My Pi's session_shutdown) ends a session; an event VibeConsole
        // doesn't install is refused.
        send(codex, &fixture("SessionEnd", "codex-1", "/work/codex")).unwrap();
        send(omp, &fixture("session_shutdown", "omp-1", "/work/omp")).unwrap();
        assert_eq!(states(), [("claude", "/work/claude".into(), Finished)]);
        let before = std::fs::read_dir(&dir).unwrap().count();
        // (A large body is read as a stream since v7.9 ticket 50: large_hook_bodies_…)
        for (json, stage) in [
            (
                format!("{{\"prompt\": \"{SECRET}"),
                "reading the hook input: not valid JSON",
            ),
            (
                fixture("Stop", "../x", "/w"),
                "checking the hook input: session_id",
            ),
            (
                fixture("Stop", "a b", "/w"),
                "checking the hook input: session_id",
            ),
            (
                fixture("Stop", "ok", "work/app"),
                "checking the hook input: cwd",
            ),
            (
                fixture("Stop", "ok", "/w\tx"),
                "checking the hook input: cwd",
            ),
            (
                fixture("PreToolUse", "ok", "/w"),
                "checking the hook input: hook_event_name",
            ),
            ("[]".into(), "checking the hook input: hook_event_name"),
        ] {
            // Codex installs no PreToolUse hook.
            let error = send(codex, &json).unwrap_err().to_string();
            assert!(
                error.starts_with(&format!("agent-event: {stage}")),
                "{error}"
            );
            assert!(!error.contains(SECRET), "{error}");
        }
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), before); // nothing written
        assert_eq!(states(), [("claude", "/work/claude".into(), Finished)]);
        assert!(event_command(&[]).is_err() && event_command(&["cursor".into()]).is_err());
        // Old `agent-status - <state>` hooks still set a session's state.
        session_report(
            &dir,
            r#"{"session_id": "old", "cwd": "/old", "hook_event_name": "Stop"}"#,
            NeedsInput,
            0,
            "claude",
        )
        .unwrap();
        assert!(states().contains(&("claude", "/old".into(), NeedsInput)));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Codex's own memory job (its hooks run in Codex's `memories` folder) is nobody's session,
    /// by either hook command; the same folder of another program, a neighbour and a user's own
    /// "memories" project are.
    #[test]
    fn codexs_memory_job_is_never_a_session() {
        let dir = std::env::temp_dir().join(format!("vibeconsole-memories-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let folder = TOOLS[1].hooks_file().unwrap().with_file_name("memories");
        let folder = folder.to_str().unwrap();
        let sessions = || {
            let found = sessions_in(&dir, std::time::Duration::MAX, |_| true);
            found
                .into_iter()
                .map(|s| (s.kind, s.cwd))
                .collect::<Vec<_>>()
        };
        let pane = Some("tab:leaf");
        for (tool, cwd, shows) in [
            (TOOLS[1], folder.to_owned(), false),
            (TOOLS[1], format!("{folder}/rollouts"), false),
            (TOOLS[1], format!("{folder}-old"), true),
            (TOOLS[1], "/work/memories".into(), true),
            (TOOLS[0], folder.to_owned(), true),
        ] {
            let json = serde_json::json!({"session_id": "job", "cwd": cwd,
                "hook_event_name": "UserPromptSubmit"})
            .to_string();
            let want = shows.then(|| (tool.program, cwd.clone()));
            let event = read_event(json.as_bytes(), tool.events).unwrap();
            write_session(&dir, &event, 1, tool.program, pane).unwrap();
            // Its Orca pane's session stays the user's own.
            let last = orca_last_session_in(&dir, "tab:leaf", tool.program);
            assert_eq!(last.is_some(), shows, "{cwd}");
            assert_eq!(sessions(), Vec::from_iter(want.clone()), "{cwd}");
            let _ = std::fs::remove_file(dir.join("session-job"));
            session_report(&dir, &json, Thinking, 1, tool.program).unwrap();
            assert_eq!(sessions(), Vec::from_iter(want), "{cwd}");
            let _ = std::fs::remove_file(dir.join("session-job"));
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// v7 ticket 18: herdr's agent list lights folders (foreground cwd first); done is
    /// finished, unknown is ignored, and our hooks win.
    #[test]
    fn herdr_agents_light_their_folders_and_our_hooks_win() {
        let list = r#"{"id":"1","result":{"agents":[
            {"name":"api","pane_id":"w1:p1","agent_status":"working","cwd":"/home","foreground_cwd":"/work/api"},
            {"name":"docs","pane_id":"w1:p2","agent_status":"blocked","cwd":"/work/docs"},
            {"name":"old","pane_id":"w1:p3","agent_status":"done","cwd":"/work/old"},
            {"name":"odd","pane_id":"w1:p4","agent_status":"unknown","cwd":"/work/odd"}]}}"#;
        let found = herdr_sessions(list);
        assert_eq!(
            found,
            [
                Session {
                    state: Thinking,
                    cwd: "/work/api".into(),
                    kind: "",
                    pane: None,
                    id: String::new(),
                    said: Source::Herdr.into(),
                },
                Session {
                    state: NeedsInput,
                    cwd: "/work/docs".into(),
                    kind: "",
                    pane: None,
                    id: String::new(),
                    said: Source::Herdr.into(),
                },
                Session {
                    state: Finished,
                    cwd: "/work/old".into(),
                    kind: "",
                    pane: None,
                    id: String::new(),
                    said: Source::Herdr.into(),
                },
            ]
        );
        assert!(herdr_sessions("").is_empty());
        let names = herdr_agents(list)
            .into_iter()
            .map(|a| a.0)
            .collect::<Vec<_>>();
        assert_eq!(names, ["api", "docs", "old", "odd"]);
        let hooks = vec![Session {
            state: Idle,
            cwd: "/work/api".into(),
            kind: "",
            pane: None,
            id: String::new(),
            said: Source::Hook.into(),
        }];
        let all = newest_in_folders(hooks, untimed(found), std::time::Duration::MAX);
        assert_eq!(all.len(), 3);
    }

    /// v9 ticket 102: a session in the folder of an agent that names its own (no name here)
    /// stays a folder session: not that agent's, nor another agent's there.
    #[test]
    fn a_session_beside_a_chosen_one_still_lights_its_folder() {
        let waiting = || {
            vec![Session {
                state: AgentState::NeedsInput,
                cwd: "/work/app".into(),
                kind: "claude",
                pane: None,
                id: String::new(),
                said: Source::Hook.into(),
            }]
        };
        let at = |name: &str| (name.to_owned(), "claude".to_owned(), "/work/app".to_owned());
        for hosted in [vec![at("")], vec![at(""), at("other")]] {
            let (states, rest) = hosted_states(waiting(), &hosted);
            assert_eq!((states.len(), rest.len()), (0, 1), "{hosted:?}");
        }
    }

    /// v9 ticket 13: a session that is unknown by now hides no live one in its folder.
    #[test]
    fn an_old_report_hides_no_live_session() {
        let session = |state, kind| Session {
            state,
            cwd: "/work/a".into(),
            kind,
            pane: None,
            id: String::new(),
            said: Source::Hook.into(),
        };
        let states = |hook| {
            let word = untimed(vec![session(Thinking, "")]);
            let limit = std::time::Duration::MAX;
            let all = newest_in_folders(vec![session(hook, "claude")], word, limit);
            all.iter().map(|s| s.state).collect::<Vec<_>>()
        };
        assert_eq!(
            states(AgentState::StatusUnknown),
            [AgentState::StatusUnknown, Thinking]
        );
        assert_eq!(states(Idle), [Idle], "a hook that is current wins");
    }

    /// v9 ticket 152: which hook session an app's word is about, when it can't always be told.
    #[test]
    fn a_word_from_outside_takes_the_place_of_one_hook_session_at_most() {
        let now = std::time::SystemTime::now();
        let ago = |secs| now - std::time::Duration::from_secs(secs);
        let dir = state_dir().unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        let session = |state, kind, pane: &str, id: &str| Session {
            state,
            cwd: "/work/one-place".into(),
            kind,
            pane: (!pane.is_empty()).then(|| pane.into()),
            id: id.into(),
            said: Source::Hook.into(),
        };
        let hook = |state, secs, kind, pane, id: &str| {
            let file = dir.join(format!("session-{id}"));
            let pid = std::process::id();
            crate::actions::write_atomic(&file, &format!("{state}\t{pid}\t-\t/work/one-place\n"))
                .unwrap();
            let file = std::fs::File::options().append(true).open(file).unwrap();
            file.set_modified(ago(secs)).unwrap();
            session(state, kind, pane, id)
        };
        let word = |state, secs, pane| {
            let report = Report {
                state,
                reason: None,
                at: ago(secs),
                timed: true,
                from: Source::Orca,
            };
            Outside {
                session: Session {
                    said: Source::Orca.into(),
                    ..session(state, "claude", pane, "")
                },
                reports: vec![report],
            }
        };
        let states = |hooks, words| {
            let found = newest_in_folders(hooks, words, std::time::Duration::from_secs(1800));
            found.iter().map(|s| s.state).collect::<Vec<_>>()
        };
        let old = || hook(NeedsInput, 600, "claude", "", "place-old");
        let new = || hook(Finished, 300, "claude", "", "place-new");
        // Two hook sessions, one word newer than both: the other still waits.
        let one = states(vec![old(), new()], vec![word(Thinking, 60, "a:1")]);
        assert_eq!(one, [NeedsInput, Thinking]);
        // Two of Orca's terminals, in either order: the second hides behind no replaced hook.
        for turned in [false, true] {
            let mut words = vec![word(Thinking, 60, "a:1"), word(NeedsInput, 900, "a:2")];
            if turned {
                words.reverse();
            }
            assert_eq!(states(vec![old()], words), [Thinking, NeedsInput]);
        }
        // Another program is another session; one that isn't known, in the same pane, is not.
        let codex = hook(NeedsInput, 600, "codex", "", "place-codex");
        let both = states(vec![codex], vec![word(Thinking, 60, "a:1")]);
        assert_eq!(both, [NeedsInput, Thinking]);
        let unnamed = hook(NeedsInput, 600, "", "a:1", "place-unnamed");
        assert_eq!(
            states(vec![unnamed], vec![word(Thinking, 60, "a:1")]),
            [Thinking]
        );
        // Orca's "waiting" for the decision the hook just named.
        let decides = hook(NeedsDecision, 61, "claude", "a:1", "place-decides");
        let asked = states(vec![decides], vec![word(NeedsInput, 60, "a:1")]);
        assert_eq!(asked, [NeedsDecision]);
        for id in ["old", "new", "codex", "unnamed", "decides"] {
            let _ = std::fs::remove_file(dir.join(format!("session-place-{id}")));
        }
    }

    /// v9 ticket 152: at rest undoes no finished turn, however Orca passes the idle signal on;
    /// a hook's own idle in an Orca pane is kept to beat Orca's older word.
    #[test]
    fn an_idle_signal_keeps_a_finished_turn_and_an_idle_hook_is_kept_in_its_pane() {
        let reply = include_str!("../../testdata/orca-status-signals.json");
        let live = orca_live_sessions(reply).unwrap();
        let rests = live.iter().find(|s| s.workspace == "/work/app13").unwrap();
        assert_eq!(rests.state, Idle);
        let signal = rests.signal.clone().unwrap();
        let hook = Report {
            state: Finished,
            reason: None,
            at: signal.at - std::time::Duration::from_secs(1),
            timed: true,
            from: Source::Hook,
        };
        let best = newest(
            [Some(hook), rests.report(), Some(signal)]
                .into_iter()
                .flatten(),
        );
        assert_eq!(best.unwrap().state, Finished);

        let dir = std::env::temp_dir().join(format!("vibeconsole-rest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let hook = r#"{"session_id": "rest", "cwd": "/work/rest"}"#;
        let kept = |pid, pane| {
            session_report_at(&dir, hook, Thinking, pid, "claude", pane).unwrap();
            session_report_at(&dir, hook, Idle, pid, "claude", pane).unwrap();
            dir.join("session-rest").exists()
        };
        assert!(kept(1, Some("a:1")));
        assert!(!kept(0, Some("a:1")) && !kept(1, None));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// v7 ticket 59: a session from Claude in an Orca-hosted agent's folder lights that
    /// agent's own state; a session two agents could claim, or of another kind, stays a
    /// folder session; files written before the kind was recorded still read.
    #[test]
    fn orca_hosted_agents_light_their_own_state_and_ambiguous_ones_light_by_folder() {
        let dir = std::env::temp_dir().join(format!("vibeconsole-hosted-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let hook = |id: &str, cwd: &str| format!(r#"{{"session_id": "{id}", "cwd": "{cwd}"}}"#);
        session_report(&dir, &hook("a1", "/work/app/src"), NeedsInput, 0, "claude").unwrap();
        session_report(&dir, &hook("b2", "/work/app"), Thinking, 0, "claude").unwrap();
        session_report_at(
            &dir,
            &hook("c3", "/work/app"),
            Finished,
            0,
            "codex",
            Some("tab:pane"),
        )
        .unwrap();
        session_report(&dir, &hook("d4", "/work/both"), Thinking, 0, "claude").unwrap();
        std::fs::write(dir.join("session-e5"), "thinking\t0\t/work/old\n").unwrap();
        let mut sessions = sessions_in(&dir, std::time::Duration::MAX, |_| true);
        assert_eq!(
            sessions
                .iter()
                .find(|s| s.kind == "codex")
                .unwrap()
                .pane
                .as_deref(),
            Some("tab:pane")
        );
        sessions.sort_by(|a, b| (&a.cwd, a.kind).cmp(&(&b.cwd, b.kind)));
        let hosted = [
            (
                "orca-claude".to_owned(),
                "claude".to_owned(),
                "/work/app/".to_owned(),
            ),
            (
                "one".to_owned(),
                "claude".to_owned(),
                "/work/both".to_owned(),
            ),
            (
                "two".to_owned(),
                "claude".to_owned(),
                "/work/both".to_owned(),
            ),
        ];
        let (states, rest) = hosted_states(sessions, &hosted);
        let states = (states.iter().map(|s| (s.0.as_str(), s.1))).collect::<Vec<_>>();
        assert_eq!(states, [("orca-claude", NeedsInput)]);
        let rest = rest
            .iter()
            .map(|s| (s.cwd.as_str(), s.kind, s.state))
            .collect::<Vec<_>>();
        assert_eq!(
            rest,
            [
                ("/work/app", "codex", Finished),
                ("/work/both", "claude", Thinking),
                ("/work/old", "", Thinking),
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A crashed hook whose PID Linux reused must not keep its last state, and Orca must
    /// not name that dead session. Older files that stored only the PID still count while
    /// that PID exists. The writer records the process start time so a later reuse shows.
    #[test]
    fn a_reused_pid_does_not_keep_a_crashed_hook_session() {
        let dir =
            std::env::temp_dir().join(format!("vibeconsole-pid-reuse-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pid = std::process::id();
        let started = process::started(pid).expect("this process has a start time");
        let reused = started.wrapping_add(1);
        let pane = "tab:leaf";
        let write = |id: &str, line: String| {
            std::fs::write(dir.join(format!("session-{id}")), line).unwrap();
        };
        write(
            "live-1",
            format!("thinking\t{pid}\tclaude\t/work/live\t{pane}\t{started}\n"),
        );
        write(
            "reused-2",
            format!("needs-input\t{pid}\tclaude\t/work/dead\t{pane}\t{reused}\n"),
        );
        write("old-3", format!("finished\t{pid}\tclaude\t/work/old\t\n"));
        // The reused file is newer, so a PID-only check would name it for Orca.
        let newer = std::fs::File::options()
            .write(true)
            .open(dir.join("session-reused-2"))
            .unwrap();
        newer
            .set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(60))
            .unwrap();
        let mut found = sessions_in(&dir, std::time::Duration::MAX, process::exists);
        found.sort_by(|a, b| a.id.cmp(&b.id));
        let ids = found.iter().map(|s| s.id.as_str()).collect::<Vec<_>>();
        assert_eq!(ids, ["live-1", "old-3"], "{ids:?}");
        assert!(
            !dir.join("session-reused-2").exists(),
            "the reused session file is dropped"
        );
        assert_eq!(
            orca_last_session_in(&dir, pane, "claude").as_deref(),
            Some("live-1")
        );
        session_report_at(
            &dir,
            r#"{"session_id": "written-4", "cwd": "/work/live"}"#,
            Thinking,
            pid,
            "claude",
            Some(pane),
        )
        .unwrap();
        let text = std::fs::read_to_string(dir.join("session-written-4")).unwrap();
        assert_eq!(
            text,
            format!("thinking\t{pid}\tclaude\t/work/live\t{pane}\t{started}\n")
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The PID stored for a hook session is that session's process only while the start
    /// time still matches. A reused PID is gone; an older file without a start time still
    /// returns the stored PID.
    #[test]
    fn a_reused_pid_is_not_the_hook_session_process() {
        let dir = std::env::temp_dir().join(format!(
            "vibeconsole-session-pid-reuse-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pid = std::process::id();
        let started = process::started(pid).expect("this process has a start time");
        let reused = started.wrapping_add(1);
        std::fs::write(
            dir.join("session-live-1"),
            format!("thinking\t{pid}\tclaude\t/work/live\t\t{started}\n"),
        )
        .unwrap();
        std::fs::write(
            dir.join("session-reused-2"),
            format!("needs-input\t{pid}\tclaude\t/work/dead\t\t{reused}\n"),
        )
        .unwrap();
        std::fs::write(
            dir.join("session-old-3"),
            format!("finished\t{pid}\tclaude\t/work/old\t\n"),
        )
        .unwrap();
        std::fs::write(
            dir.join("session-none-4"),
            "thinking\t0\tclaude\t/work/none\t\n",
        )
        .unwrap();
        assert_eq!(session_pid_in(&dir, "live-1"), Some(pid));
        assert_eq!(session_pid_in(&dir, "reused-2"), None);
        assert_eq!(session_pid_in(&dir, "old-3"), Some(pid));
        assert_eq!(session_pid_in(&dir, "none-4"), Some(0));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Ticket 16: sessions outside tmux report by session_id and cwd, end on SessionEnd or
    /// when their process is gone, and light the most specific matching folder.
    #[test]
    fn outside_sessions_light_their_most_specific_folder() {
        let dir = std::env::temp_dir().join(format!("vibeconsole-sessions-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let hook = |id: &str, cwd: &str| {
            format!(r#"{{"session_id": "{id}", "cwd": "{cwd}", "hook_event_name": "Stop"}}"#)
        };
        session_report(&dir, &hook("a1", "/work/app/src"), Thinking, 0, "").unwrap();
        session_report(&dir, &hook("b2", "/work/app"), NeedsInput, 4242, "").unwrap();
        session_report(&dir, &hook("c3", "/work/apple"), Finished, 7, "").unwrap(); // not in /work/app
        session_report(&dir, &hook("d4", "/home/me"), Thinking, 0, "").unwrap();
        assert!(session_report(&dir, &hook("../x", "/w"), Thinking, 0, "").is_err());
        assert!(session_report(&dir, &hook("e5", "/w"), NotRunning, 0, "").is_err());
        session_report(&dir, "{}", Thinking, 0, "").unwrap(); // not a hook payload: ignored
        session_report(&dir, "", Thinking, 0, "").unwrap();
        // The process of b2 is gone: dropped (and its file removed).
        let alive = |pid: u32| pid != 4242;
        let mut found = sessions_in(&dir, std::time::Duration::MAX, alive);
        found.sort_by(|a, b| a.cwd.cmp(&b.cwd));
        let cwds = found.iter().map(|s| s.cwd.as_str()).collect::<Vec<_>>();
        assert_eq!(cwds, ["/home/me", "/work/app/src", "/work/apple"]);
        assert!(!dir.join("session-b2").exists());
        // SessionEnd ("ended" reaches here as idle) removes a session.
        session_report(&dir, &hook("d4", "/home/me"), Idle, 0, "").unwrap();
        assert_eq!(sessions_in(&dir, std::time::Duration::MAX, alive).len(), 2);
        let light = |octave: i8| octave;
        let folders = vec![
            ("/work".to_owned(), light(2)),
            ("/work/app/".to_owned(), light(3)),
        ];
        let sessions = vec![
            Session {
                state: Thinking,
                cwd: "/work/app/src".into(),
                kind: "",
                pane: None,
                id: String::new(),
                said: Source::Hook.into(),
            },
            Session {
                state: NeedsInput,
                cwd: "/work/app".into(),
                kind: "",
                pane: None,
                id: String::new(),
                said: Source::Hook.into(),
            },
            Session {
                state: Finished,
                cwd: "/work/apple".into(),
                kind: "",
                pane: None,
                id: String::new(),
                said: Source::Hook.into(),
            },
            Session {
                state: Thinking,
                cwd: "/home/me".into(),
                kind: "",
                pane: None,
                id: String::new(),
                said: Source::Hook.into(),
            },
            Session {
                state: Idle,
                cwd: "/work".into(),
                kind: "",
                pane: None,
                id: String::new(),
                said: Source::Hook.into(),
            },
        ];
        // /work/app wins over /work; its two sessions combine to the most urgent.
        assert_eq!(
            source_states(&sessions, &folders, None),
            [
                ("/work/app/".to_owned(), NeedsInput, light(3)),
                ("/work".to_owned(), Finished, light(2)),
            ]
        );
        // Every other session catches what no folder matched, only when on.
        let other = source_states(&sessions, &folders, Some(light(-2)));
        assert_eq!(other[2], ("/home/me".to_owned(), Thinking, light(-2)));
        assert!(source_states(&sessions, &[], None).is_empty());
        // v7.9 ticket 47: each entry's reporting programs, from the sessions' kinds; an entry
        // with none known is left out, never guessed.
        let mut kinds = sessions.clone();
        kinds[0].kind = "codex";
        kinds[1].kind = "claude";
        kinds[3].kind = "codex";
        assert_eq!(
            source_kinds(&kinds, &folders, Some(light(-2))),
            [
                ("/work/app/".to_owned(), "claude+codex".to_owned()),
                ("/home/me".to_owned(), "codex".to_owned()),
            ]
        );
        assert!(source_kinds(&sessions, &folders, Some(light(-2))).is_empty());
        assert!(within("/a/b", "/a/b") && within("/a/b/c", "/a/b/") && !within("/a/bc", "/a/b"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Tickets 14 and 17: the default pattern table, priorities, the once-a-second turns and
    /// the half-second alternate ±, and edited patterns.
    #[test]
    fn agent_states_map_to_status_lights_by_pattern_and_priority() {
        let config = crate::mappings::Config::default();
        let (claude, codex) = (config.agents[0].octave, config.agents[1].octave);
        assert_eq!((claude, codex), (1, -1)); // spec defaults
        let patterns = Patterns::default();
        let light = |claude_state, codex_state, millis| {
            lights(
                &[(claude_state, claude), (codex_state, codex)],
                &patterns,
                millis,
            )
        };
        let set = |octave, tempo, arp| Settings {
            octave: Some(octave),
            tempo,
            arp: Some(arp),
        };
        assert_eq!(light(Idle, Idle, 0), None); // program feedback shows
        assert_eq!(light(Thinking, Idle, 0), Some(set(0, Some(50), true)));
        assert_eq!(light(NeedsInput, Idle, 0), Some(set(1, Some(240), true)));
        assert_eq!(
            light(Idle, NeedsInput, 1000),
            Some(set(-1, Some(240), true))
        );
        // Needs input beats thinking for the tempo; the steady octave beats a finished blink.
        assert_eq!(
            light(Thinking, NeedsInput, 0),
            Some(set(-1, Some(240), true))
        );
        assert_eq!(
            light(Finished, NeedsInput, 0),
            Some(set(-1, Some(240), true))
        );
        // One finished agent blinks its octave against 0; arpeggiator off, tempo untouched.
        assert_eq!(light(Finished, Idle, 0), Some(set(1, None, false)));
        assert_eq!(light(Finished, Idle, 1000), Some(set(0, None, false)));
        assert_eq!(light(Finished, Idle, 2000), Some(set(1, None, false)));
        // Two finished, or two needing input: their own octaves take turns once a second.
        for both in [Finished, NeedsInput] {
            assert_eq!(light(both, both, 0).unwrap().octave, Some(1));
            assert_eq!(light(both, both, 1000).unwrap().octave, Some(-1));
        }
        // Thinking plus a finished agent: slow blink and the finished octave blinking.
        assert_eq!(light(Thinking, Finished, 0), Some(set(-1, Some(50), true)));
        assert_eq!(
            light(Thinking, Finished, 1000),
            Some(set(0, Some(50), true))
        );
        // Ticket 17: a decision flips the agent's octave twice a second and beats needs input.
        assert_eq!(light(NeedsDecision, Idle, 0), Some(set(1, Some(240), true)));
        assert_eq!(
            light(NeedsDecision, Idle, 500),
            Some(set(-1, Some(240), true))
        );
        assert_eq!(
            light(NeedsDecision, Idle, 1000),
            Some(set(1, Some(240), true))
        );
        assert_eq!(
            light(NeedsDecision, NeedsInput, 500).unwrap().octave,
            Some(-1)
        );
        assert_eq!(light(Idle, NeedsDecision, 0).unwrap().octave, Some(-1));
        assert_eq!(light(Idle, NeedsDecision, 500).unwrap().octave, Some(1));
        // Edited patterns: thinking names its agent, finished blinks the tempo fast.
        let mut edited = Patterns::default();
        edited.states[2] = (Tempo::Slow, Octave::Steady);
        edited.states[3] = (Tempo::Fast, Octave::Off);
        edited.slow = 90;
        assert_eq!(
            lights(&[(Thinking, 4)], &edited, 0),
            Some(set(4, Some(90), true))
        );
        assert_eq!(
            lights(&[(Finished, 4)], &edited, 0),
            Some(set(0, Some(240), true))
        );
        // The most urgent state with a tempo sets it: finished (fast) loses to thinking (slow).
        assert_eq!(
            lights(&[(Thinking, 1), (Finished, 2)], &edited, 0)
                .unwrap()
                .tempo,
            Some(90)
        );
        assert_eq!(lights(&[], &patterns, 0), None);
        assert!(valid_octave(0).is_err() && valid_octave(5).is_err() && valid_octave(-4).is_ok());
        for (word, tempo) in TEMPOS {
            assert_eq!(tempo_word(tempo), word);
        }
        for (word, octave) in OCTAVES {
            assert_eq!(octave_word(octave), word);
        }
    }

    /// v7 ticket 113: the keyboard LED follows the most urgent busy state's pattern, and a
    /// pattern is lit or dark by time.
    #[test]
    fn the_keyboard_light_follows_the_most_urgent_state() {
        let mut patterns = DevicePatterns::default();
        assert!(!patterns.keyboard_on, "off until turned on");
        patterns.keyboard = [Light::Steady, Light::FastBlink, Light::Off, Light::Blink];
        assert_eq!(
            keyboard_light(&[Thinking, NeedsDecision], &patterns),
            Some(Light::Steady)
        );
        assert_eq!(keyboard_light(&[Finished], &patterns), Some(Light::Blink));
        assert_eq!(keyboard_light(&[Idle], &patterns), None);
        assert!(light_on(Light::Steady, 123) && !light_on(Light::Off, 0));
        assert!(light_on(Light::Blink, 100) && !light_on(Light::Blink, 600));
        assert!(light_on(Light::FastBlink, 10) && !light_on(Light::FastBlink, 200));
        assert!(light_on(Light::SlowPulse, 900) && !light_on(Light::SlowPulse, 1500));
    }
}

/// v7.9 ticket 44: what spoken feedback may say, each switched on by the user; all off by
/// default. Only these fixed phrases with an agent's name, a program's name, a layer number
/// or an error's stage: never prompt text. settings.json keeps each as its word (`as_str`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spoken {
    Decision,
    Input,
    Finished,
    Pause,
    Program,
    Layer,
    Error,
}
impl Spoken {
    /// Every switch, in the order the menu lists them and settings.json saves them.
    pub const ALL: [Spoken; 7] = [
        Self::Decision,
        Self::Input,
        Self::Finished,
        Self::Pause,
        Self::Program,
        Self::Layer,
        Self::Error,
    ];
    /// Its settings.json word.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Decision => "decision",
            Self::Input => "input",
            Self::Finished => "finished",
            Self::Pause => "pause",
            Self::Program => "program",
            Self::Layer => "layer",
            Self::Error => "error",
        }
    }
    /// Its row in the Spoken feedback menu.
    pub const fn row(self) -> &'static str {
        match self {
            Self::Decision => "<Agent> needs a decision",
            Self::Input => "<Agent> needs input",
            Self::Finished => "<Agent> finished",
            Self::Pause => "Paused / Running",
            Self::Program => "Program <name>",
            Self::Layer => "Layer <n>",
            Self::Error => "Error: <stage>",
        }
    }
}
impl std::str::FromStr for Spoken {
    type Err = String;
    fn from_str(word: &str) -> std::result::Result<Self, String> {
        Self::ALL
            .into_iter()
            .find(|switch| switch.as_str() == word)
            .ok_or_else(|| format!("unknown spoken feedback {word:?}"))
    }
}
/// v7.9 ticket 44: an agent's new state as a spoken phrase, with its switch.
pub fn agent_phrase(name: &str, state: AgentState) -> Option<(Spoken, String)> {
    match state {
        AgentState::NeedsDecision => Some((Spoken::Decision, format!("{name} needs a decision"))),
        AgentState::NeedsInput => Some((Spoken::Input, format!("{name} needs input"))),
        AgentState::Finished => Some((Spoken::Finished, format!("{name} finished"))),
        _ => None,
    }
}
/// v7.9 ticket 44: spoken feedback's queue: one phrase at a time; a newer phrase replaces
/// the one waiting; the next starts at least `GAP` after the last one ended.
#[derive(Default)]
pub struct Speech {
    waiting: Option<String>,
    speaking: bool,
    ended: Option<std::time::Instant>,
}
impl Speech {
    pub const GAP: std::time::Duration = std::time::Duration::from_millis(1500);
    pub fn say(&mut self, phrase: String) {
        self.waiting = Some(phrase);
    }
    /// The phrase to start now, if one waits and nothing is in flight or too recent.
    pub fn next(&mut self, now: std::time::Instant) -> Option<String> {
        if self.speaking
            || self
                .ended
                .is_some_and(|e| now.duration_since(e) < Self::GAP)
        {
            return None;
        }
        let phrase = self.waiting.take()?;
        self.speaking = true;
        Some(phrase)
    }
    /// The phrase in flight ended (spoken, failed or discarded) at `now`.
    pub fn done(&mut self, now: std::time::Instant) {
        self.speaking = false;
        self.ended = Some(now);
    }
}

#[cfg(test)]
mod speech_tests {
    use super::*;
    /// v7.9 ticket 44: one phrase in flight; the newest waiting one wins; 1.5 s between the
    /// end of one and the start of the next.
    #[test]
    fn one_phrase_at_a_time_newest_wins_and_spacing_is_kept() {
        use std::time::{Duration, Instant};
        let at = Instant::now();
        let ms = |n| at + Duration::from_millis(n);
        let mut speech = Speech::default();
        assert_eq!(speech.next(ms(0)), None, "nothing to say");
        speech.say("Paused".into());
        assert_eq!(speech.next(ms(0)).as_deref(), Some("Paused"));
        speech.say("Claude needs input".into());
        speech.say("Layer 2".into());
        assert_eq!(speech.next(ms(100)), None, "Paused is in flight");
        speech.done(ms(800));
        assert_eq!(speech.next(ms(2299)), None, "1.5 s after it ended");
        assert_eq!(
            speech.next(ms(2300)).as_deref(),
            Some("Layer 2"),
            "the newest won"
        );
        speech.done(ms(2600));
        assert_eq!(speech.next(ms(9000)), None, "said once");
        assert_eq!(
            agent_phrase("Claude", AgentState::NeedsInput),
            Some((Spoken::Input, "Claude needs input".into()))
        );
        assert_eq!(agent_phrase("Claude", AgentState::Thinking), None);
    }
}

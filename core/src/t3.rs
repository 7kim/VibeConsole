//! v9 ticket 21: agents in T3 Code. Each agent is one T3 Code thread, driven by T3's own command
//! on this computer (`t3 thread start|send|show --json`, recorded from 0.1.17 in
//! `testdata/t3-threads.json`). Its first prompt starts the thread; the thread's id is kept, so
//! later prompts, its state, its reply and "go to" are that same thread, also after a restart.
use crate::Result;
use crate::actions::strings;
use crate::status::{AgentState, Report, Source};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{
    Mutex, PoisonError,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant, SystemTime};

/// `launch` of an agent that takes T3 Code's own model for the project.
pub const DEFAULT_MODEL: &str = "t3";
pub const MODEL_RULE: &str = "its model must be provider/model as T3 Code names them (e.g. codex/gpt-5.5), or t3 for T3's own default";
/// One `t3` call; it starts in under half a second, a new thread's worktree takes longer.
pub(crate) const LIMIT: Duration = Duration::from_secs(20);
/// Asking about a thread, also from a screen that waits for it.
const SHOW_LIMIT: Duration = Duration::from_secs(5);
/// How often a thread's state is asked: each ask is a whole `t3` process (0.4 s).
const EVERY: Duration = Duration::from_secs(5);
/// After T3 Code didn't answer.
const RETRY: Duration = Duration::from_secs(30);

/// `t3`, or `provider/model`: words T3 gets as single arguments.
pub fn valid_launch(launch: &str) -> bool {
    let word =
        |w: &str| !w.is_empty() && !w.starts_with('-') && !w.contains(|c: char| c.is_whitespace());
    launch == DEFAULT_MODEL
        || (launch.split_once('/')).is_some_and(|(provider, model)| word(provider) && word(model))
}
/// A thread id T3 gave (`mcp:<uuid>`), safe as an argument and in a line of a file.
pub(crate) fn valid_thread(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 200
        && !id.starts_with('-')
        && (id.bytes()).all(|b| b.is_ascii_alphanumeric() || b":-_.%".contains(&b))
}
/// Beside the usage counts, so a thread outlives a reboot; tests keep to their own state folder.
fn file(kind: &str, agent: &str) -> Result<PathBuf> {
    if !crate::mappings::simple_name(agent) {
        return Err("invalid agent name".into());
    }
    #[cfg(any(test, feature = "fakes"))]
    let dir = crate::status::state_dir()?;
    #[cfg(not(any(test, feature = "fakes")))]
    let dir = crate::usage::dir()?.with_file_name("t3");
    Ok(dir.join(format!("t3-{kind}-{agent}")))
}
/// The agent's saved line: its thread, then the model and folder it was started with.
fn line(agent: &str) -> Option<(String, String)> {
    let text = std::fs::read_to_string(file("thread", agent).ok()?).ok()?;
    let (id, with) = text.trim_end_matches('\n').split_once('\t')?;
    valid_thread(id).then(|| (id.into(), with.into()))
}
pub fn saved_thread(agent: &str) -> Option<String> {
    Some(line(agent)?.0)
}
/// The agent's thread and the folder it was started in, which its settings may no longer name.
pub fn started(agent: &str) -> Option<(String, String)> {
    let (id, with) = line(agent)?;
    Some((id, with.split_once('\t')?.1.into()))
}
/// The agent's next prompt starts a new thread; the old one stays in T3 Code.
pub fn forget(agent: &str) -> Result<()> {
    for kind in ["thread", "seen", "joined"] {
        match std::fs::remove_file(file(kind, agent)?) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(format!("T3 thread file: {e}").into());
            }
            _ => {}
        }
    }
    lock().remove(agent);
    Ok(())
}
/// After agent `old` was saved as `new` (name, host), or removed: its thread goes with its name,
/// and is forgotten once it is no T3 Code agent, so a later agent of that name starts its own.
pub fn follow(
    old: &crate::mappings::Agent,
    new: Option<(&str, crate::mappings::Host)>,
) -> Result<()> {
    match new {
        Some((name, host)) if host == old.host && host.backend().server.is_some() => {
            match name == old.name {
                true => Ok(()),
                false => rename(&old.name, name),
            }
        }
        _ => forget(&old.name),
    }
}
/// A renamed agent keeps its thread.
pub fn rename(old: &str, new: &str) -> Result<()> {
    forget(new)?;
    for kind in ["thread", "seen", "joined"] {
        match std::fs::rename(file(kind, old)?, file(kind, new)?) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(format!("T3 thread file: {e}").into());
            }
            _ => {}
        }
    }
    lock().remove(old);
    Ok(())
}
/// Whether the user went to the agent since `run` finished: T3 goes on saying "completed", also
/// after a reboot, so the run is written down.
pub fn attended(agent: &str, run: &str) -> bool {
    file("seen", agent)
        .and_then(|file| Ok(std::fs::read_to_string(file)?))
        .is_ok_and(|seen| seen == run)
}
pub fn attend(agent: &str, run: &str) -> Result<()> {
    crate::actions::write_atomic(&file("seen", agent)?, run)
}
/// The hook session found to be the agent's `thread`: written down, so that another process, which
/// didn't see both speak at once, knows it too.
pub fn joined(agent: &str, thread: &str) -> Option<String> {
    let text = std::fs::read_to_string(file("joined", agent).ok()?).ok()?;
    let (of, session) = text.split_once('\t')?;
    (of == thread).then(|| session.to_owned())
}
pub fn join(agent: &str, thread: &str, session: &str) -> Result<()> {
    let line = format!("{thread}\t{session}");
    crate::actions::write_atomic(&file("joined", agent)?, &line)
}
fn program() -> Result<Command> {
    crate::installed("t3").map(crate::program).ok_or_else(|| {
        "T3 Code's t3 command isn't installed; its docs (t3.codes/docs/install) say how".into()
    })
}
/// One `t3` call, each argument one argument; its error is T3's own line.
pub(crate) fn run(
    args: &[String],
    limit: Duration,
    cancelled: &dyn Fn() -> bool,
) -> Result<String> {
    let data = crate::actions::dispatch_bytes(program()?, args, &cancelled, 4 << 20, limit)?;
    Ok(String::from_utf8_lossy(&data).trim().to_owned())
}
fn json(stage: &str, text: &str) -> Result<Value> {
    serde_json::from_str(text).map_err(|e| format!("{stage}: not JSON: {e}").into())
}
/// T3's words for a thread it no longer has (the second from the real t3, 27 Dec 2026).
fn deleted(error: &str) -> bool {
    error.contains("is no longer available") || error.contains("The thread was not found.")
}
/// Sends `text` to the agent's thread, or starts it with `text` in `folder` when it has none, or
/// has one started with another folder or model, or T3 no longer has it. Returns what T3 said
/// became of it.
pub fn prompt(
    agent: &str,
    folder: &str,
    launch: &str,
    text: &str,
    run: &mut dyn FnMut(&[String]) -> Result<String>,
) -> Result<&'static str> {
    let with = format!("{launch}\t{folder}");
    let mut gone = false;
    if let Some((id, _)) = line(agent).filter(|(_, started)| *started == with) {
        match run(&strings(&["thread", "send", "--json", "--", &id, text])) {
            Ok(reply) => {
                let reply = json("T3 Code thread send", &reply)?;
                lock().remove(agent); // what it said before the prompt is old
                return Ok(match reply["delivery"].as_str() {
                    Some("started") => "turn started",
                    Some("answered") => "answered its question",
                    Some("queued") => "queued behind its current turn",
                    _ => "turn start not confirmed",
                });
            }
            Err(e) if deleted(&e.to_string()) => gone = true,
            Err(e) => return Err(format!("T3 Code thread send: {e}").into()),
        }
    }
    let mut args = strings(&["thread", "start", "--json"]);
    if let Some((provider, model)) = launch.split_once('/') {
        args.extend(strings(&["--provider", provider, "--model", model]));
    }
    args.extend(strings(&["--", folder, text]));
    let reply = run(&args).map_err(|e| {
        let e = e.to_string();
        let fix = if e.contains("No T3 Code project matches") {
            "; add the folder as a project in T3 Code"
        } else if e.contains("no default model") {
            "; choose the project's model in T3 Code, or set this agent's in 3 Agents"
        } else if e.contains("timed out") || e.contains("cancelled") {
            "; the thread may have started: look in T3 Code before you send it again"
        } else {
            ""
        };
        format!("T3 Code thread start: {e}{fix}")
    })?;
    let reply = json("T3 Code thread start", &reply)?;
    let id = (reply["threadId"].as_str())
        .filter(|id| valid_thread(id))
        .ok_or("T3 Code thread start: no valid thread id in the reply")?;
    let file = file("thread", agent)?;
    (std::fs::create_dir_all(file.parent().ok_or("no folder")?).map_err(Into::into))
        .and_then(|()| crate::actions::write_atomic(&file, &format!("{id}\t{with}\n")))
        .map_err(|e| {
            format!("T3 Code thread start: it started, but keeping its id failed: {e}; the next prompt starts another")
        })?;
    lock().remove(agent);
    Ok(match gone {
        true => "new thread started; T3 Code no longer has the old one",
        false => "new thread started",
    })
}

/// What `t3 thread show --json` says of a thread.
#[derive(Clone, Debug)]
pub struct Thread {
    pub report: Report,
    /// Opens exactly this thread in the T3 Code app.
    pub link: Option<String>,
    /// Its latest run, by T3's id.
    pub run: String,
    /// Its last message, when that is the agent's.
    pub reply: Option<String>,
    /// The program it runs (`claude`, `codex`); None for others and for a provider the user named.
    pub program: Option<&'static str>,
    /// The worktree it runs in; None: its project's folder.
    pub worktree: Option<String>,
    /// v9 ticket 183: settled (or archived): off T3 Code's active list, still saved.
    pub settled: bool,
}
pub fn thread(text: &str) -> Result<Thread> {
    let shown = json("T3 Code thread show", text)?;
    let thread = &shown["thread"];
    let status = (thread["status"].as_str()).ok_or("T3 Code thread show: no status")?;
    let waits = thread["pendingRequestCount"].as_u64().unwrap_or(0) > 0;
    let asks = (thread["pendingQuestionRequestIds"].as_array()).is_some_and(|ids| !ids.is_empty());
    let settled = thread["settled"] == true || thread["archived"] == true;
    let (state, reason) = match status {
        _ if waits && asks => (AgentState::NeedsInput, Some("asks a question".into())),
        _ if waits => (AgentState::NeedsDecision, Some("asks permission".into())),
        "preparing" | "queued" | "starting" | "running" | "waiting" => (AgentState::Thinking, None),
        "completed" | "failed" if settled => (AgentState::Idle, None),
        "completed" => (AgentState::Finished, None),
        "failed" => {
            let why = shown["error"].as_str().map(crate::status::one_line);
            let why = why.filter(|w| !w.is_empty()).map(|w| format!(": {w}"));
            (
                AgentState::Finished,
                Some(format!("failed{}", why.unwrap_or_default())),
            )
        }
        "idle" | "interrupted" | "cancelled" | "rolled_back" => (AgentState::Idle, None),
        // A state T3 adds later is never guessed.
        _ => (AgentState::StatusUnknown, None),
    };
    let reply = (shown["messages"].as_array().and_then(|m| m.last()))
        .filter(|m| m["role"] == "assistant")
        .and_then(|m| m["text"].as_str());
    let at = (thread["updatedAt"].as_str()).and_then(crate::status::rfc3339);
    Ok(Thread {
        report: Report {
            state,
            reason,
            at: at.unwrap_or_else(SystemTime::now),
            timed: at.is_some(),
            from: Source::T3,
        },
        link: thread["link"].as_str().and_then(app_link),
        run: (thread["latestRunId"].as_str().unwrap_or_default()).to_owned(),
        reply: reply.map(str::to_owned),
        program: match thread["providerInstanceId"].as_str() {
            Some("claudeAgent") => Some("claude"),
            Some("codex") => Some("codex"),
            _ => None,
        },
        worktree: thread["worktreePath"].as_str().map(str::to_owned),
        settled,
    })
}
/// T3's web link to a thread, as the one its app opens itself (`promptLinkAppPath`, 0.1.17); a
/// link of another shape is not used.
fn app_link(link: &str) -> Option<String> {
    let path = link.strip_prefix("https://app.t3.codes/threads/")?;
    let (environment, thread) = path.split_once('/')?;
    (valid_thread(environment) && valid_thread(thread))
        .then(|| format!("t3code://threads/{environment}/{thread}"))
}
fn show(id: &str, messages: &str) -> Vec<String> {
    strings(&["thread", "show", "--json", "--messages", messages, "--", id])
}
const GONE: &str = "T3 Code no longer has its thread; its next prompt starts a new one";
fn shown(
    id: &str,
    messages: &str,
    run: &mut dyn FnMut(&[String]) -> Result<String>,
) -> Result<Thread> {
    let said = run(&show(id, messages)).map_err(|e| match deleted(&e.to_string()) {
        true => GONE.into(),
        false => e,
    })?;
    thread(&said)
}
/// The agent's last reply, asked now. None: it hasn't replied to the last prompt.
pub fn read(agent: &str) -> Result<Option<String>> {
    Ok(read_thread(agent)?.reply)
}
/// Its thread with that reply, asked now.
pub fn read_thread(agent: &str) -> Result<Thread> {
    let id = saved_thread(agent).ok_or(NO_THREAD)?;
    shown(&id, "1", &mut |args| run(args, SHOW_LIMIT, &|| false))
}
/// Asked now: whether its thread waits on a question or a permission.
pub fn asks(agent: &str) -> bool {
    let shown = saved_thread(agent)
        .and_then(|id| run(&show(&id, "0"), SHOW_LIMIT, &|| false).ok())
        .and_then(|text| thread(&text).ok());
    shown.is_some_and(|t| {
        matches!(
            t.report.state,
            AgentState::NeedsInput | AgentState::NeedsDecision
        )
    })
}
pub const NO_THREAD: &str = "no T3 Code thread yet; its first prompt starts one";

/// v9 ticket 183: settles the agent's saved thread once its turn is over, with `t3 thread
/// settle`: it leaves T3 Code's active list, stays saved and shows as idle, and the agent's next
/// prompt goes to that same thread and brings it back. Nothing is closed or deleted. On a
/// worker: up to three `t3` calls. Err: why it wasn't settled; then nothing was done, unless the
/// call was cut short, which the error says. A re-read that fails after `thread settle` still
/// succeeded is Ok: the settle ran, and T3 didn't say the new state.
pub fn settle(agent: &str, cancelled: &dyn Fn() -> bool) -> Result<String> {
    settle_with(agent, &mut |args| {
        let limit = match args.get(1).map(String::as_str) {
            Some("show") => SHOW_LIMIT,
            _ => LIMIT,
        };
        run(args, limit, cancelled)
    })
}
/// [`settle`], with each `t3` call made by `run`.
pub fn settle_with(
    agent: &str,
    run: &mut dyn FnMut(&[String]) -> Result<String>,
) -> Result<String> {
    settle_thread(agent, run).map_err(|e| format!("settle {agent}'s thread: {e}").into())
}
fn settle_thread(agent: &str, run: &mut dyn FnMut(&[String]) -> Result<String>) -> Result<String> {
    let id = saved_thread(agent).ok_or(NO_THREAD)?;
    let before = shown(&id, "0", run)?;
    match before.report.state {
        AgentState::Thinking => return Err("it is working; settle it once its turn is over".into()),
        AgentState::NeedsInput | AgentState::NeedsDecision => {
            return Err("it is waiting for your answer in T3 Code".into());
        }
        AgentState::StatusUnknown => {
            return Err(
                "T3 Code gave a state VibeConsole doesn't know; settle it in T3 Code".into(),
            );
        }
        _ if before.settled => return Ok(format!("{agent}'s thread is settled already.")),
        _ => {}
    }
    run(&strings(&["thread", "settle", "--", &id])).map_err(|e| {
        let e = e.to_string();
        if deleted(&e) {
            GONE.to_owned()
        } else if lacks_settle(&e) {
            "the installed T3 CLI has no `t3 thread settle`; update T3 Code".to_owned()
        } else if e.contains("timed out") || e.contains("cancelled;") {
            format!("{e}; it may be settled: look in T3 Code")
        } else {
            e
        }
    })?;
    match shown(&id, "0", run) {
        Ok(after) => {
            let settled = after.settled;
            lock().insert(
                agent.into(),
                (Instant::now(), Some(Seen::Thread(Box::new(after)))),
            );
            // Not its state: an interrupted thread is idle without being settled.
            Ok(match settled {
                true => format!("Settled {agent}'s thread; its next prompt brings it back."),
                false => format!(
                    "Asked T3 Code to settle {agent}'s thread, but it doesn't show it as settled"
                ),
            })
        }
        Err(why) => {
            // The settle already ran. Drop the old finished cache so the row doesn't keep it.
            lock().insert(agent.into(), (Instant::now(), Some(Seen::Unknown)));
            Ok(format!(
                "Asked T3 Code to settle {agent}'s thread; T3 Code didn't say its new state: {why}"
            ))
        }
    }
}
/// An older `t3` that has no `thread settle` (its words, whatever its version says).
fn lacks_settle(error: &str) -> bool {
    let error = error.to_lowercase();
    [
        "unknown command",
        "unknown subcommand",
        "unrecognized",
        "no such command",
        "invalid command",
    ]
    .iter()
    .any(|w| error.contains(w))
}

/// What T3 Code last said of an agent's thread.
#[derive(Clone, Debug)]
pub enum Seen {
    /// It has no thread any more or yet, or T3 Code isn't running.
    NotRunning,
    /// T3 Code couldn't be asked.
    Unknown,
    Thread(Box<Thread>),
}
/// What T3 Code said last, as a test has it.
#[cfg(any(test, feature = "fakes"))]
pub fn answered(agent: &str, seen: Option<Seen>) {
    lock().insert(agent.into(), (Instant::now(), seen));
}
type Last = BTreeMap<String, (Instant, Option<Seen>)>;
fn lock() -> std::sync::MutexGuard<'static, Last> {
    static LAST: Mutex<Last> = Mutex::new(BTreeMap::new());
    LAST.lock().unwrap_or_else(PoisonError::into_inner)
}
/// Keeps what a background ask about thread `id` got. `before`: when the answer it found was kept.
fn polled(agent: &str, id: &str, before: Option<Instant>, seen: Seen) {
    // A prompt may have started another thread meanwhile.
    if saved_thread(agent).as_deref() != Some(id) {
        return;
    }
    let mut last = lock();
    // A settle or a prompt overtook it: what it says is older than what is known.
    if last.get(agent).map(|(at, _)| *at) == before {
        last.insert(agent.into(), (Instant::now(), Some(seen)));
    }
}
/// Whether T3 Code gave no usable answer when it was last asked about `agent`. Asks nothing.
pub(crate) fn failed(agent: &str) -> bool {
    matches!(lock().get(agent), Some((_, Some(Seen::Unknown))))
}
/// T3 Code's last answer for `agent`, asked again on a background thread when old, one agent at a
/// time, so a slow T3 never stalls the session. None: not answered yet.
pub fn seen(agent: &str) -> Option<Seen> {
    static ASKING: AtomicBool = AtomicBool::new(false);
    let Some(id) = saved_thread(agent) else {
        return Some(Seen::NotRunning);
    };
    let last = lock().get(agent).cloned();
    let every = match &last {
        Some((_, Some(Seen::Thread(_)))) => EVERY,
        _ => RETRY,
    };
    if last.as_ref().is_none_or(|(at, _)| at.elapsed() >= every)
        && !ASKING.swap(true, Ordering::AcqRel)
    {
        let agent = agent.to_owned();
        let before = last.as_ref().map(|(at, _)| *at);
        std::thread::spawn(move || {
            let seen = match shown(&id, "0", &mut |args| run(args, SHOW_LIMIT, &|| false)) {
                Ok(thread) => Seen::Thread(Box::new(thread)),
                Err(e) if e.to_string().contains(NO_SERVER) || e.to_string() == GONE => {
                    Seen::NotRunning
                }
                Err(_) => Seen::Unknown,
            };
            polled(&agent, &id, before, seen);
            ASKING.store(false, Ordering::Release);
        });
    }
    last?.1
}
const NO_SERVER: &str = "No running T3 Code server";
/// v9 ticket 182: T3 Code's server takes commands: asked for a thread there can't be.
pub(crate) fn answers(cancelled: &dyn Fn() -> bool) -> bool {
    !run(&show("none", "0"), SHOW_LIMIT, cancelled).is_err_and(|e| {
        [NO_SERVER, "timed out"]
            .iter()
            .any(|w| e.to_string().contains(w))
    })
}
/// Asks T3 Code's app to open the agent's own thread, by the link T3 gives for it now. On a
/// worker: it waits for `t3` and `gio`.
pub(crate) fn go_to(agent: &str, cancelled: &dyn Fn() -> bool) -> Result<String> {
    let id = saved_thread(agent).ok_or(NO_THREAD)?;
    let shown = shown(&id, "0", &mut |args| run(args, SHOW_LIMIT, cancelled))?;
    let link = (shown.link).ok_or("T3 Code gave no link to its thread; update T3 Code")?;
    crate::system::desktop::open_link(&link, &cancelled)
        .map_err(|e| format!("open T3 Code: {e}"))?;
    // Never claimed as seen: T3 Code doesn't say what it shows.
    Ok(format!("Asked T3 Code to open {agent}'s thread."))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recorded(part: &str) -> String {
        let all: Value =
            serde_json::from_str(include_str!("../../testdata/t3-threads.json")).unwrap();
        all[part].to_string()
    }

    #[test]
    fn a_recorded_thread_gives_its_state_reason_reply_and_exact_link() {
        let said = |part: &str| thread(&recorded(part)).unwrap();
        let state = |part: &str| {
            let report = said(part).report;
            (report.state, report.reason)
        };
        assert_eq!(state("running"), (AgentState::Thinking, None));
        assert_eq!(
            state("permission"),
            (AgentState::NeedsDecision, Some("asks permission".into()))
        );
        assert_eq!(
            state("failed"),
            (
                AgentState::Finished,
                Some("failed: the stand-in failed".into())
            )
        );
        assert_eq!(state("done"), (AgentState::Finished, None));
        let done = said("done");
        assert_eq!(done.reply.as_deref(), Some("Hello from the stand-in."));
        assert_eq!(
            said("running").reply,
            None,
            "its last message is the user's"
        );
        let link = done.link.unwrap();
        assert!(
            link.starts_with("t3code://threads/d7049842-") && link.contains("/mcp%3A"),
            "{link}"
        );
        let mut value: Value = serde_json::from_str(&recorded("done")).unwrap();
        value["thread"]["settled"] = true.into();
        let settled = thread(&value.to_string()).unwrap().report.state;
        assert_eq!(settled, AgentState::Idle);
        value["thread"]["status"] = "a later word".into();
        value["thread"]["link"] = "https://elsewhere.example/threads/a/b".into();
        let later = thread(&value.to_string()).unwrap();
        assert_eq!(later.report.state, AgentState::StatusUnknown);
        assert_eq!(later.link, None);
        // As the field T3 adds for a question (`pendingQuestionRequestIds`, its contracts).
        let mut value: Value = serde_json::from_str(&recorded("permission")).unwrap();
        value["thread"]["pendingQuestionRequestIds"] = serde_json::json!(["r1"]);
        let asks = thread(&value.to_string()).unwrap().report;
        assert_eq!(asks.state, AgentState::NeedsInput);
        assert!(thread("{}").is_err() && thread("not json").is_err());
        let at = crate::status::rfc3339("2026-12-24T22:20:35.781Z").unwrap();
        let since = at.duration_since(SystemTime::UNIX_EPOCH).unwrap();
        assert_eq!(since.as_secs(), 1_798_150_835);
        assert_eq!(crate::status::rfc3339("yesterday"), None);
    }

    /// v9 ticket 183: a finished thread is settled with one `t3 thread settle` for the saved
    /// thread; its row says idle, and the next prompt goes to that same thread. A thread that is
    /// working, waiting, missing or deleted, or a `t3` without the command, settles nothing and
    /// says why.
    #[test]
    fn a_finished_thread_is_settled_once_and_its_next_prompt_brings_it_back() {
        let agent = "t3-settle";
        forget(agent).unwrap();
        prompt(agent, "/w", "t3", "first", &mut |_| Ok(recorded("start"))).unwrap();
        let id = saved_thread(agent).unwrap();
        let mut settled: Value = serde_json::from_str(&recorded("done")).unwrap();
        settled["thread"]["settled"] = true.into();
        let settled = settled.to_string();
        let show = format!("thread show --json --messages 0 -- {id}");
        let settle = format!("thread settle -- {id}");
        let mut calls = Vec::new();
        let mut done = false;
        let said = settle_with(agent, &mut |args| {
            calls.push(args.join(" "));
            match args[1].as_str() {
                "settle" => {
                    done = true;
                    Ok(String::new())
                }
                _ if done => Ok(settled.clone()),
                _ => Ok(recorded("done")),
            }
        })
        .unwrap();
        assert_eq!(
            said,
            "Settled t3-settle's thread; its next prompt brings it back."
        );
        assert_eq!(calls, [show.clone(), settle.clone(), show.clone()]);
        match seen(agent) {
            Some(Seen::Thread(thread)) => assert_eq!(thread.report.state, AgentState::Idle),
            other => panic!("{other:?}"),
        }
        let mut next = Vec::new();
        prompt(agent, "/w", "t3", "again", &mut |args| {
            next.push(args.join(" "));
            Ok(recorded("send"))
        })
        .unwrap();
        assert_eq!(next, [format!("thread send --json -- {id} again")]);
        // Settled already: nothing more is run.
        let mut calls = Vec::new();
        let said = settle_with(agent, &mut |args| {
            calls.push(args.join(" "));
            Ok(settled.clone())
        });
        assert_eq!(said.unwrap(), "t3-settle's thread is settled already.");
        assert_eq!(calls, std::slice::from_ref(&show));
        // Each reason settles nothing.
        let deleted = "t3: exit status: 1: The thread was not found.";
        // The real t3 0.1.18's words for a subcommand it lacks (29 Dec 2026).
        let older = "t3: exit status: 1: ERROR\n  Unknown subcommand \"settle\" for \"t3 thread\"";
        for (show_said, settle_said, why) in [
            (
                Ok(recorded("running")),
                Ok(""),
                "it is working; settle it once its turn is over",
            ),
            (
                Ok(recorded("permission")),
                Ok(""),
                "it is waiting for your answer in T3 Code",
            ),
            (Err(deleted), Ok(""), GONE),
            (Ok(recorded("done")), Err(deleted), GONE),
            (
                Ok(recorded("done")),
                Err(older),
                "the installed T3 CLI has no `t3 thread settle`; update T3 Code",
            ),
        ] {
            let mut settles = 0;
            let error = settle_with(agent, &mut |args| match args[1].as_str() {
                "settle" => {
                    settles += 1;
                    settle_said.map(str::to_owned).map_err(Into::into)
                }
                _ => show_said.clone().map_err(Into::into),
            })
            .unwrap_err();
            assert_eq!(
                error.to_string(),
                format!("settle t3-settle's thread: {why}")
            );
            let tried = show_said.is_ok() && !why.starts_with("it is");
            assert_eq!(settles, usize::from(tried), "{why}");
        }
        forget(agent).unwrap();
        let error = settle_with(agent, &mut |_| panic!("nothing is asked")).unwrap_err();
        assert_eq!(
            error.to_string(),
            "settle t3-settle's thread: no T3 Code thread yet; its first prompt starts one"
        );
    }

    /// A thread that was interrupted already reads as idle, so only T3's own word says it is
    /// settled. A settle cut short may have reached T3, and says so.
    #[test]
    fn a_settle_is_claimed_only_when_t3_says_so() {
        let agent = "t3-settle-claim";
        forget(agent).unwrap();
        prompt(agent, "/w", "t3", "first", &mut |_| Ok(recorded("start"))).unwrap();
        let mut idle: Value = serde_json::from_str(&recorded("done")).unwrap();
        idle["thread"]["status"] = "interrupted".into();
        let said = settle_with(agent, &mut |args| match args[1].as_str() {
            "settle" => Ok(String::new()),
            _ => Ok(idle.to_string()),
        })
        .unwrap();
        assert_eq!(
            said,
            "Asked T3 Code to settle t3-settle-claim's thread, but it doesn't show it as settled"
        );
        for cut in ["t3 dispatch timed out", "action cancelled; preserved"] {
            let error = settle_with(agent, &mut |args| match args[1].as_str() {
                "settle" => Err(cut.into()),
                _ => Ok(idle.to_string()),
            })
            .unwrap_err();
            assert_eq!(
                error.to_string(),
                format!(
                    "settle t3-settle-claim's thread: {cut}; it may be settled: look in T3 Code"
                )
            );
        }
        forget(agent).unwrap();
    }

    /// After `thread settle` ran, a failed re-read is not a failed settle: T3 was asked, and
    /// the row is unknown until the next poll.
    #[test]
    fn a_settle_whose_re_read_fails_still_counts_as_asked() {
        let agent = "t3-settle-reread";
        forget(agent).unwrap();
        prompt(agent, "/w", "t3", "first", &mut |_| Ok(recorded("start"))).unwrap();
        let mut shows = 0;
        let said = settle_with(agent, &mut |args| match args[1].as_str() {
            "settle" => Ok(String::new()),
            _ => {
                shows += 1;
                match shows {
                    1 => Ok(recorded("done")),
                    _ => Err("t3: timed out".into()),
                }
            }
        })
        .unwrap();
        assert_eq!(
            said,
            "Asked T3 Code to settle t3-settle-reread's thread; T3 Code didn't say its new state: t3: timed out"
        );
        assert_eq!(shows, 2);
        match seen(agent) {
            Some(Seen::Unknown) => {}
            other => panic!("{other:?}"),
        }
        forget(agent).unwrap();
    }

    /// A background ask that began before a settle or a prompt, and answers after it, is old: it
    /// doesn't bring the finished state back. One that nothing overtook is kept.
    #[test]
    fn an_ask_overtaken_by_a_settle_or_a_prompt_is_dropped() {
        let agent = "t3-overtaken";
        forget(agent).unwrap();
        prompt(agent, "/w", "t3", "first", &mut |_| Ok(recorded("start"))).unwrap();
        let id = saved_thread(agent).unwrap();
        let finished = || Seen::Thread(Box::new(thread(&recorded("done")).unwrap()));
        let kept_at = || lock().get(agent).map(|(at, _)| *at);
        let state = || match lock().get(agent) {
            Some((_, Some(Seen::Thread(thread)))) => Some(thread.report.state),
            _ => None,
        };
        polled(agent, &id, kept_at(), finished());
        assert_eq!(state(), Some(AgentState::Finished), "the first answer");
        polled(agent, &id, kept_at(), finished());
        assert_eq!(state(), Some(AgentState::Finished), "asked again");

        let before = kept_at();
        let mut settled: Value = serde_json::from_str(&recorded("done")).unwrap();
        settled["thread"]["settled"] = true.into();
        let mut done = false;
        settle_with(agent, &mut |args| match args[1].as_str() {
            "settle" => {
                done = true;
                Ok(String::new())
            }
            _ if done => Ok(settled.to_string()),
            _ => Ok(recorded("done")),
        })
        .unwrap();
        polled(agent, &id, before, finished());
        assert_eq!(state(), Some(AgentState::Idle), "settled meanwhile");

        let before = kept_at();
        prompt(agent, "/w", "t3", "again", &mut |_| Ok(recorded("send"))).unwrap();
        polled(agent, &id, before, finished());
        assert_eq!(state(), None, "prompted meanwhile");
        forget(agent).unwrap();
    }

    #[test]
    fn the_first_prompt_starts_the_thread_and_the_next_go_to_it() {
        let agent = "t3-prompts";
        forget(agent).unwrap();
        let mut calls = Vec::new();
        let mut send = |folder: &str, launch: &str, text: &str, answer: Result<String>| {
            let mut answers = vec![Ok(recorded("start")), answer];
            prompt(agent, folder, launch, text, &mut |args| {
                calls.push(args.to_vec());
                match args[1] == "send" {
                    true => answers.pop().unwrap(),
                    false => Ok(recorded("start")),
                }
            })
            .map_err(|e| e.to_string())
        };
        let ok = || Ok(recorded("send"));
        assert_eq!(
            send("/w", "t3", "--wait; $(x)", ok()).unwrap(),
            "new thread started"
        );
        assert_eq!(send("/w", "t3", "next", ok()).unwrap(), "turn started");
        let queued = Ok(recorded("send").replace("\"started\"", "\"queued\""));
        assert_eq!(
            send("/w", "t3", "more", queued).unwrap(),
            "queued behind its current turn"
        );
        let down = Err("t3: exit status: 1: No running T3 Code server uses /x".into());
        let error = send("/w", "t3", "lost", down).unwrap_err();
        assert!(error.starts_with("T3 Code thread send: "), "{error}");
        // Another model or folder, and a thread T3 no longer has, start a new one.
        assert_eq!(
            send("/w", "codex/m", "other", ok()).unwrap(),
            "new thread started"
        );
        let gone = Err("t3: exit status: 1: Thread x is no longer available.".into());
        assert!(
            send("/w", "codex/m", "gone", gone)
                .unwrap()
                .contains("no longer has")
        );
        // The other words the real t3 has for it (27 Dec 2026).
        let deleted = "t3: exit status: 1: The thread was not found. Thread ids belong to one \
            environment: for a thread on a linked one, find it with `t3_environment_links` and \
            pass its `environmentId` to a tool that takes one.";
        assert!(
            send("/w", "codex/m", "deleted", Err(deleted.into()))
                .unwrap()
                .contains("no longer has")
        );
        // Not the thread: nothing is started.
        let other = Err("t3: exit status: 1: The project was not found.".into());
        assert!(send("/w", "codex/m", "kept", other).is_err());
        // Its state and Go to are asked the same way, and say so without T3's own words.
        let ask = shown("mcp:gone", "0", &mut |_| Err(deleted.into())).unwrap_err();
        assert_eq!(ask.to_string(), GONE);
        let id = saved_thread(agent).unwrap();
        let words = calls.iter().map(|c| c.join(" ")).collect::<Vec<_>>();
        assert_eq!(
            words,
            [
                "thread start --json -- /w --wait; $(x)".to_owned(),
                format!("thread send --json -- {id} next"),
                format!("thread send --json -- {id} more"),
                format!("thread send --json -- {id} lost"),
                "thread start --json --provider codex --model m -- /w other".into(),
                format!("thread send --json -- {id} gone"),
                "thread start --json --provider codex --model m -- /w gone".into(),
                format!("thread send --json -- {id} deleted"),
                "thread start --json --provider codex --model m -- /w deleted".into(),
                format!("thread send --json -- {id} kept"),
            ]
        );
        assert_eq!(calls[0].len(), 6, "the prompt is one argument");
        forget(agent).unwrap();
        // A failed start keeps nothing, names its stage and says what to do.
        let refused = |why: &'static str| {
            prompt(agent, "/w", "t3", "x", &mut |_| Err(why.into()))
                .unwrap_err()
                .to_string()
        };
        assert!(refused("No T3 Code project matches '/w'.").ends_with("as a project in T3 Code"));
        assert!(refused("the project has no default model.").contains("3 Agents"));
        let odd = prompt(agent, "/w", "t3", "x", &mut |_| {
            Ok(r#"{"threadId":"a\tb"}"#.into())
        });
        assert!(odd.is_err());
        assert_eq!(saved_thread(agent), None);
        assert!(matches!(seen(agent), Some(Seen::NotRunning)));
        assert!(
            go_to(agent, &|| false)
                .unwrap_err()
                .to_string()
                .contains("first prompt")
        );
    }

    #[test]
    fn a_rename_keeps_the_thread_and_forget_drops_it_with_what_was_seen() {
        let (old, new) = ("t3-old-name", "t3-new-name");
        prompt(old, "/w", "t3", "x", &mut |_| Ok(recorded("start"))).unwrap();
        let id = saved_thread(old);
        assert!(id.is_some());
        attend(old, "run:1").unwrap();
        rename(old, new).unwrap();
        assert_eq!((saved_thread(old), saved_thread(new)), (None, id));
        assert!(attended(new, "run:1") && !attended(new, "run:2") && !attended(old, "run:1"));
        forget(new).unwrap();
        assert!(saved_thread(new).is_none() && !attended(new, "run:1"));
        rename(old, new).unwrap(); // no thread: nothing to move
        let late = prompt(old, "/w", "t3", "x", &mut |_| {
            Err("t3: dispatch timed out".into())
        });
        assert!(late.unwrap_err().to_string().contains("may have started"));
    }

    #[test]
    fn a_model_is_two_plain_words() {
        for good in ["t3", "codex/gpt-5.5", "opencode/openai/gpt"] {
            assert!(valid_launch(good), "{good}");
        }
        for bad in ["claude", "codex/", "/m", "--x/m", "codex/-m", "codex/a b"] {
            assert!(!valid_launch(bad), "{bad}");
        }
    }
}

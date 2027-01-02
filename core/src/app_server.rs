//! v7.9 ticket 141: app-server agents. Ensure agent starts one `codex app-server --listen
//! unix://<socket>` per agent and starts its thread. The socket carries JSON-RPC as WebSocket
//! text frames (RFC 6455); [`connect`] does the client side, and the calls reuse
//! `codex_probe`'s stage-named requests. v7.9 ticket 142: a prompt is a `turn/start`; the
//! reader thread turns `turn/started` and `turn/completed` into the agent's state. Every
//! message passes [`kept`] first: agent output is dropped on arrival. v7.9 ticket 144: quit
//! (the owner lock's release) interrupts a running turn and stops each server; a server that
//! exits leaves its agent not-running, and the next start resumes the saved thread.
use crate::Result;
use crate::codex_probe::{self, LIMIT, Tokens};
use crate::status::AgentState;
use crate::system::sockets::{UnixDatagram, UnixStream};
use crate::system::{files, process, terminal};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// A thread id VibeConsole keeps or passes on: letters, digits and `-`.
pub fn valid_thread(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}
/// The agent's socket in the state folder (the name is a validated agent name).
pub fn socket_path(dir: &Path, agent: &str) -> PathBuf {
    dir.join(format!("app-server-{agent}.sock"))
}
/// The agent's saved thread id, beside its state file.
pub fn thread_path(dir: &Path, agent: &str) -> PathBuf {
    dir.join(format!("thread-{agent}"))
}
/// v7.9 ticket 151: what Live shows for an agent whose last turn failed, after its name.
pub(crate) const TURN_FAILED: &str = "turn/completed: the turn failed";
/// Marks the agent's last turn failed (only that: no agent text); its next turn/started, or
/// the connection closing (not-running), removes it.
fn failed_path(dir: &Path, agent: &str) -> PathBuf {
    dir.join(format!("failed-{agent}"))
}
/// v7.9 ticket 145: the method of the server request waiting on the agent, until it's
/// settled or its turn or connection ends.
fn waiting_path(dir: &Path, agent: &str) -> PathBuf {
    dir.join(format!("waiting-{agent}"))
}
/// v7.9 ticket 145: the method of a request VibeConsole answered `cancel` at stop, until the
/// agent's next turn starts.
fn cancelled_path(dir: &Path, agent: &str) -> PathBuf {
    dir.join(format!("cancelled-{agent}"))
}
/// A request's method as Live may show it: a plain method name, else "a server request".
fn method_name(method: Option<&str>) -> String {
    method
        .filter(|m| {
            !m.is_empty()
                && m.len() <= 80
                && m.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"/_-.".contains(&b))
        })
        .unwrap_or("a server request")
        .to_owned()
}
/// v7.9 ticket 153: the agent's last turn, numbers only: the thread's token total at its end
/// (Codex's `tokenUsage.total` counts the whole thread, 5 Dec) and its duration in ms, each
/// "?" when the turn didn't report it. Gone with the connection, like the state.
fn last_turn_path(dir: &Path, agent: &str) -> PathBuf {
    dir.join(format!("turn-{agent}"))
}
/// What Live shows after the agent's name: its last turn ("last turn 2.1 s · thread 9025
/// tokens", ticket 153) and whether it failed (ticket 151). A file that isn't two numbers shows nothing.
pub fn turn_notes(dir: &Path, agent: &str) -> Vec<String> {
    if !crate::mappings::simple_name(agent) {
        return Vec::new();
    }
    let mut notes = Vec::new();
    let text = std::fs::read_to_string(last_turn_path(dir, agent)).unwrap_or_default();
    // Some(None) for "?", None for anything but a number.
    let number = |w: &str| match w {
        "?" => Some(None),
        w => w.parse::<u64>().ok().map(Some),
    };
    if let [tokens, ms] = text.split_whitespace().collect::<Vec<_>>()[..]
        && let (Some(tokens), Some(ms)) = (number(tokens), number(ms))
    {
        notes.push(format!(
            "last turn {} s · thread {} tokens",
            ms.map_or("?".into(), |ms| format!("{:.1}", ms as f64 / 1000.0)),
            tokens.map_or("?".into(), |t| t.to_string())
        ));
    }
    if failed_path(dir, agent).exists() {
        notes.push(TURN_FAILED.into());
    }
    let method = |path| {
        std::fs::read_to_string(path)
            .ok()
            .map(|m| method_name(Some(m.trim())))
    };
    if let Some(m) = method(waiting_path(dir, agent)) {
        notes.push(format!(
            "waiting: {m}; answer it in Codex's terminal (Go to)"
        ));
    }
    if let Some(m) = method(cancelled_path(dir, agent)) {
        notes.push(format!("{m}: VibeConsole answered cancel at stop"));
    }
    notes
}
/// v7.9 ticket 143: the agent's saved thread id, when it is a valid one.
pub fn saved_thread(dir: &Path, agent: &str) -> Option<String> {
    let text = std::fs::read_to_string(thread_path(dir, agent)).ok()?;
    Some(text.trim().to_owned()).filter(|id| valid_thread(id))
}

struct HookRoute {
    registration: PathBuf,
    socket: PathBuf,
}

impl HookRoute {
    fn remove(&self) {
        let _ = std::fs::remove_file(&self.registration);
        let _ = std::fs::remove_file(&self.socket);
    }
}

/// The process start time distinguishes a reused PID after a crash.
fn hook_route(dir: &Path, pid: u32) -> Option<HookRoute> {
    let started = process::started(pid)?;
    Some(HookRoute {
        registration: dir.join(format!("hook-server-{pid}-{started}")),
        socket: dir.join(format!("h{pid:x}-{started:x}")),
    })
}

/// Report only the registered server's own thread. Other hooks keep the session path.
pub(crate) fn report_hook(
    dir: &Path,
    pid: u32,
    thread: &str,
    state: AgentState,
    starts_turn: bool,
) -> Result<bool> {
    let Some(route) = hook_route(dir, pid) else {
        return Ok(false);
    };
    let Ok(saved) = std::fs::read_to_string(route.registration) else {
        return Ok(false);
    };
    if saved.trim_end() != thread || !valid_thread(thread) {
        return Ok(false);
    }
    let hook = UnixDatagram::unbound()?;
    hook.set_nonblocking(true)?;
    let word = if starts_turn { "start" } else { state.as_str() };
    match hook.send_to(word.as_bytes(), route.socket) {
        Ok(_) => Ok(true),
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::ConnectionRefused | io::ErrorKind::NotFound
            ) =>
        {
            Ok(false)
        }
        Err(e) => Err(e.into()),
    }
}

/// `initialize`, `initialized`, then `thread/start` in `cwd` (workspace-write, never asks,
/// kept on disk). The thread id is checked, then saved atomically in `dir`; nothing is saved
/// when a stage fails. Ticket 144: with a saved thread, `thread/resume` it instead; a failed
/// resume is an error, never a new thread.
pub fn start_thread(
    agent: &str,
    cwd: &str,
    dir: &Path,
    from: &Receiver<io::Result<String>>,
    to: &mut impl Write,
    limit: Duration,
    cancelled: &dyn Fn() -> bool,
) -> Result<String> {
    let mut tokens = Tokens::default();
    // v7.9 ticket 148: Pause or clear ends any of these waits, naming its stage.
    let mut call = |method: &str, id, params, to: &mut _| {
        codex_probe::call_or_cancel(
            from,
            to,
            id,
            method,
            params,
            &mut tokens,
            limit,
            cancelled,
            &|_| {},
        )
    };
    let client =
        json!({"clientInfo": {"name": "vibeconsole", "version": env!("CARGO_PKG_VERSION")}});
    call("initialize", 1, client, to)?;
    codex_probe::send(to, &json!({"method": "initialized"}), "initialized")?;
    if let Some(saved) = saved_thread(dir, agent) {
        let params = json!({"threadId": saved, "cwd": cwd, "sandbox": "workspace-write", "approvalPolicy": "never", "excludeTurns": true});
        let resumed = call("thread/resume", 2, params, to).and_then(|reply| {
            match reply["thread"]["id"].as_str() {
                Some(id) if id == saved => Ok(()),
                _ => Err("thread/resume: the reply names another thread".into()),
            }
        });
        resumed.map_err(|e| {
            let file = thread_path(dir, agent);
            format!(
                "{e}; no new thread was started (to start one, delete {})",
                file.display()
            )
        })?;
        return Ok(saved);
    }
    let params = json!({"cwd": cwd, "sandbox": "workspace-write", "approvalPolicy": "never", "ephemeral": false});
    let reply = call("thread/start", 2, params, to)?;
    let id = (reply["thread"]["id"].as_str())
        .filter(|id| valid_thread(id))
        .ok_or("thread/start: no valid thread id in the reply (letters, digits and - only)")?;
    let saved = (std::fs::create_dir_all(dir).map_err(Into::into))
        .and_then(|()| crate::actions::write_atomic(&thread_path(dir, agent), &format!("{id}\n")));
    saved.map_err(|e| format!("thread/start: save the thread id: {e}"))?;
    Ok(id.to_owned())
}

/// The privacy filter: of a message, only `id`, `method`, the thread and turn ids, the
/// turn's status and duration, token numbers and an error's message. None: not JSON.
pub fn kept(text: &str) -> Option<Value> {
    let m: Value = serde_json::from_str(text).ok()?;
    let mut out = serde_json::Map::new();
    let mut put = |key: &str, value: Value| {
        if !value.is_null() {
            out.insert(key.into(), value);
        }
    };
    let (params, result) = (&m["params"], &m["result"]);
    put("id", m["id"].clone());
    put("method", m["method"].clone());
    put(
        "error",
        // An error's text could quote the thread: only its code is kept.
        if m["error"].is_object() {
            json!({"message": format!("codex error {}", m["error"]["code"])})
        } else {
            Value::Null
        },
    );
    let turn = |t: &Value| {
        json!({"id": t["id"], "status": t["status"], "durationMs": t["durationMs"]}).filter_null()
    };
    put(
        "params",
        json!({
            "threadId": params["threadId"],
            "requestId": params["requestId"],
            "turn": turn(&params["turn"]),
            "tokenUsage": {"total": numbers(&params["tokenUsage"]["total"])},
        })
        .filter_null(),
    );
    put(
        "result",
        json!({"thread": {"id": result["thread"]["id"]}, "turn": turn(&result["turn"])})
            .filter_null(),
    );
    Some(Value::Object(out))
}
fn numbers(v: &Value) -> Value {
    let only = v
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, n)| n.is_number());
    Value::Object(only.map(|(k, n)| (k.clone(), n.clone())).collect())
}
trait FilterNull {
    fn filter_null(self) -> Value;
}
impl FilterNull for Value {
    /// Nulls and empty objects removed, deep; an object left empty is null.
    fn filter_null(self) -> Value {
        match self {
            Value::Object(map) => {
                let map: serde_json::Map<_, _> = (map.into_iter())
                    .map(|(k, v)| (k, v.filter_null()))
                    .filter(|(_, v)| !v.is_null())
                    .collect();
                if map.is_empty() {
                    Value::Null
                } else {
                    Value::Object(map)
                }
            }
            other => other,
        }
    }
}

/// Ticket 145: the server requests left open for Codex's terminal, in the order they arrived:
/// each one's id key, id and method. Kept in arrival order, never sorted by the id's text
/// (that put request 10 before request 9), so the first is the one that has waited longest.
#[derive(Default)]
struct Pending(Vec<(String, (Value, String))>);
impl Pending {
    /// A request with an id already open replaces it in place and keeps its place.
    fn insert(&mut self, key: String, request: (Value, String)) {
        match self.0.iter_mut().find(|(k, _)| *k == key) {
            Some((_, open)) => *open = request,
            None => self.0.push((key, request)),
        }
    }
    fn remove(&mut self, key: &str) -> Option<(Value, String)> {
        let at = self.0.iter().position(|(k, _)| k == key)?;
        Some(self.0.remove(at).1)
    }
    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    fn clear(&mut self) {
        self.0.clear();
    }
    /// The open requests, oldest first.
    fn values(&self) -> impl Iterator<Item = &(Value, String)> {
        self.0.iter().map(|(_, open)| open)
    }
    /// The open requests, oldest first.
    fn into_values(self) -> impl Iterator<Item = (Value, String)> {
        self.0.into_iter().map(|(_, open)| open)
    }
}
/// Live's waiting note: the method of the oldest request still open, or none.
fn show_waiting(waiting: &Path, pending: &Pending, agent: &str) {
    let oldest = pending.values().next();
    let Some((_, method)) = oldest else {
        let _ = std::fs::remove_file(waiting);
        return;
    };
    if let Err(e) = crate::actions::write_atomic(waiting, &format!("{method}\n")) {
        crate::note(format_args!(
            "app-server agent {agent}: {method}: not shown on Live: {e}"
        ));
    }
}
/// What a notification does to the agent's state: `turn/started` thinking; `turn/completed`
/// finished (completed), idle (interrupted, failed, or another status, noted naming its stage).
/// A failed turn is marked for Live ([`turn_notes`]) until the next `turn/started`; every
/// turn's token total (`thread/tokenUsage/updated`) and duration are kept as its last turn.
/// Every turn's end clears `running`; `turn/started` sets `running` and keeps the turn's id
/// (ticket 144: quit interrupts it). The connection closing (the server exited, or its
/// messages broke) leaves the agent not-running and marks the session closed; nothing is
/// written after that.
fn turn_events(
    dir: PathBuf,
    agent: String,
    shared: Arc<Shared>,
) -> impl FnMut(Value) + Send + 'static {
    *shared.live.lock().unwrap_or_else(PoisonError::into_inner) =
        Some((dir.clone(), agent.clone()));
    // The thread's token total since this turn started; None until a tokenUsage reports it.
    let mut tokens = None;
    let mut hook_state = AgentState::Idle;
    let mut native_completed = false;
    move |message| {
        let mut turn = shared.turn.lock().unwrap_or_else(PoisonError::into_inner);
        let mut pending = shared
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let waiting = waiting_path(&dir, &agent);
        // Ticket 145: a server request stays open for Codex's terminal (Go to); Live names the
        // oldest one still open.
        if let Some(id) = message.get("id") {
            pending.insert(
                id.to_string(),
                (id.clone(), method_name(message["method"].as_str())),
            );
            show_waiting(&waiting, &pending, &agent);
            if let Err(e) = crate::status::write_in(&dir, &agent, AgentState::NeedsInput) {
                crate::note(format_args!(
                    "app-server agent {agent}: state needs-input: {e}"
                ));
            }
            return;
        }
        let state = match message["method"].as_str() {
            Some("serverRequest/resolved") => {
                let id = message["params"]["requestId"].to_string();
                if pending.remove(&id).is_none() {
                    return;
                }
                show_waiting(&waiting, &pending, &agent);
                if !pending.is_empty() {
                    return;
                }
                if shared.running.load(Ordering::SeqCst) {
                    AgentState::Thinking
                } else {
                    match hook_state {
                        AgentState::Thinking | AgentState::NeedsInput => AgentState::Thinking,
                        state => state,
                    }
                }
            }
            Some("thread/tokenUsage/updated") => {
                tokens = message["params"]["tokenUsage"]["total"]["totalTokens"].as_u64();
                *shared.tokens.lock().unwrap_or_else(PoisonError::into_inner) = tokens;
                return;
            }
            Some(HOOK) => {
                let word = message["state"].as_str().unwrap_or_default();
                let state = match word {
                    "start" => {
                        native_completed = false;
                        let _ = std::fs::remove_file(failed_path(&dir, &agent));
                        let _ = std::fs::remove_file(cancelled_path(&dir, &agent));
                        AgentState::Thinking
                    }
                    // SessionEnd concerns the TUI client. Reader close reflects server exit.
                    _ if native_completed => return,
                    "thinking" => AgentState::Thinking,
                    "needs-input" => AgentState::NeedsInput,
                    "finished" => AgentState::Finished,
                    _ => return,
                };
                hook_state = state;
                if !pending.is_empty() {
                    return;
                }
                state
            }
            Some("turn/started") => {
                let id = message["params"]["turn"]["id"]
                    .as_str()
                    .filter(|id| valid_thread(id))
                    .map(str::to_owned);
                if let (Some(current), Some(id)) = (turn.as_ref(), id.as_ref())
                    && current != id
                {
                    return;
                }
                // A start whose id was already seen belongs to an earlier prompt.
                if turn.is_none()
                    && shared.running.load(Ordering::SeqCst)
                    && id.as_ref().is_some_and(|id| prior_id(&shared, id))
                {
                    return;
                }
                // Idle after a timeout falls through: a late start owns the agent until it ends.
                // During an id-less turn, record only the first unseen start and do not bind it.
                if shared.running.load(Ordering::SeqCst)
                    && turn.is_none()
                    && shared.prior_open.load(Ordering::SeqCst)
                    && let Some(id) = id.as_ref()
                {
                    let mut held = shared
                        .held_start
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    match held.as_deref() {
                        None => {
                            // First unseen start: record it, do not bind. It may be the old turn.
                            remember_prior(&shared, id);
                            *held = Some(id.clone());
                            return;
                        }
                        Some(first) if first != id => {
                            // A second unseen start is the current turn. The first stays recorded.
                            *turn = Some(id.clone());
                            remember_prior(&shared, id);
                            drop(held);
                        }
                        Some(_) => return,
                    }
                }
                native_completed = false;
                tokens = None;
                *shared.tokens.lock().unwrap_or_else(PoisonError::into_inner) = None;
                // Keep the id from the turn/start reply when this start has none.
                if let Some(id) = id {
                    remember_prior(&shared, &id);
                    *turn = Some(id);
                }
                shared.began.store(true, Ordering::SeqCst);
                // A late start after a timed-out turn/start still owns the agent until it ends.
                shared.running.store(true, Ordering::SeqCst);
                let _ = std::fs::remove_file(failed_path(&dir, &agent));
                let _ = std::fs::remove_file(cancelled_path(&dir, &agent));
                AgentState::Thinking
            }
            Some(CLOSED) => {
                if let Some(route) = &shared.hook {
                    route.remove();
                }
                shared.running.store(false, Ordering::SeqCst);
                shared.began.store(false, Ordering::SeqCst);
                shared.awaiting_reply.store(false, Ordering::SeqCst);
                *shared
                    .held_completion
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = None;
                *turn = None;
                pending.clear();
                let _ = std::fs::remove_file(&waiting);
                crate::status::forget_in(&dir, &agent);
                let _ = std::fs::remove_file(failed_path(&dir, &agent));
                let _ = std::fs::remove_file(last_turn_path(&dir, &agent));
                shared.prior_open.store(false, Ordering::SeqCst);
                *shared
                    .held_start
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = None;
                shared
                    .prior_ids
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clear();
                shared.closed.store(true, Ordering::SeqCst);
                return;
            }
            Some("turn/completed") => {
                let id = message["params"]["turn"]["id"]
                    .as_str()
                    .filter(|id| valid_thread(id));
                if let (Some(current), Some(id)) = (turn.as_deref(), id)
                    && current != id
                {
                    return;
                }
                if turn.is_none()
                    && shared.running.load(Ordering::SeqCst)
                    && id.is_some_and(|id| prior_id(&shared, id))
                {
                    // Limit: one unseen start and its completion may be the old turn or the
                    // current id-less turn. Ignoring that completion keeps a known-old end
                    // from clearing the current prompt. The current turn still ends on a
                    // completion with another id, with no id, or when the connection closes.
                    return;
                }
                // The caller hasn't processed the turn/start reply: keep this end until it does.
                if shared.awaiting_reply.load(Ordering::SeqCst) {
                    *shared
                        .held_completion
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner) = Some(message.clone());
                    return;
                }
                hook_state = AgentState::Idle;
                native_completed = true;
                shared.running.store(false, Ordering::SeqCst);
                shared.began.store(false, Ordering::SeqCst);
                shared.awaiting_reply.store(false, Ordering::SeqCst);
                shared.prior_open.store(false, Ordering::SeqCst);
                if let Some(id) = id {
                    remember_prior(&shared, id);
                }
                *turn = None;
                pending.clear();
                let _ = std::fs::remove_file(&waiting);
                let word = |n: Option<u64>| n.map_or("?".into(), |n| n.to_string());
                let ms = message["params"]["turn"]["durationMs"].as_u64();
                let numbers = format!("{} {}\n", word(tokens), word(ms));
                if let Err(e) =
                    crate::actions::write_atomic(&last_turn_path(&dir, &agent), &numbers)
                {
                    crate::note(format_args!(
                        "app-server agent {agent}: turn/completed: its tokens and duration: {e}"
                    ));
                }
                match message["params"]["turn"]["status"].as_str() {
                    Some("completed") => AgentState::Finished,
                    Some("interrupted") => AgentState::Idle,
                    Some("failed") => {
                        let marked =
                            crate::actions::write_atomic(&failed_path(&dir, &agent), "failed\n");
                        if let Err(e) = marked {
                            crate::note(format_args!(
                                "app-server agent {agent}: {TURN_FAILED}; not shown on Live: {e}"
                            ));
                        }
                        AgentState::Idle
                    }
                    status => {
                        crate::note(format_args!(
                            "app-server agent {agent}: turn/completed: the turn ended {}",
                            status.unwrap_or("without a status")
                        ));
                        AgentState::Idle
                    }
                }
            }
            _ => return,
        };
        if let Err(e) = crate::status::write_in(&dir, &agent, state) {
            crate::note(format_args!("app-server agent {agent}: state {state}: {e}"));
        }
    }
}

/// After a `turn/start` timeout, how long to wait for `turn/started` before treating the
/// turn as never started. Codex returns the turn object at once and emits `turn/started`
/// when it begins; a start that never comes must not refuse every later prompt.
const STARTED_GRACE: Duration = Duration::from_secs(2);

/// Whether `turn/started` arrived, waiting up to `grace` for a late one.
fn turn_began(shared: &Shared, grace: Duration) -> bool {
    let since = Instant::now();
    loop {
        if started(shared) {
            return true;
        }
        if shared.closed.load(Ordering::SeqCst) || since.elapsed() >= grace {
            return started(shared);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The current prompt's turn has started: a valid id, or a start with none.
fn started(shared: &Shared) -> bool {
    shared.began.load(Ordering::SeqCst)
        || shared
            .turn
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some()
}

fn prior_id(shared: &Shared, id: &str) -> bool {
    shared
        .prior_ids
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .any(|seen| seen == id)
}

fn remember_prior(shared: &Shared, id: &str) {
    let mut ids = shared
        .prior_ids
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if !ids.iter().any(|seen| seen == id) {
        ids.push(id.to_owned());
    }
}

/// Record a turn id from a reply, including one the next prompt discards.
fn remember_reply(shared: &Shared, message: &Value) {
    if let Some(id) = message["result"]["turn"]["id"]
        .as_str()
        .filter(|id| valid_thread(id))
    {
        remember_prior(shared, id);
    }
}

/// Apply a `turn/completed` that arrived before the caller processed the `turn/start` reply.
fn apply_held_completion(shared: &Shared) {
    let mut turn = shared.turn.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(message) = shared
        .held_completion
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()
    else {
        return;
    };
    let id = message["params"]["turn"]["id"]
        .as_str()
        .filter(|id| valid_thread(id));
    if let (Some(current), Some(id)) = (turn.as_deref(), id)
        && current != id
    {
        return;
    }
    if turn.is_none() && id.is_some_and(|id| prior_id(shared, id)) {
        return;
    }
    shared.running.store(false, Ordering::SeqCst);
    shared.began.store(false, Ordering::SeqCst);
    shared.prior_open.store(false, Ordering::SeqCst);
    if let Some(id) = id {
        remember_prior(shared, id);
    }
    shared.prior_open.store(false, Ordering::SeqCst);
    *turn = None;
    drop(turn);
    let Some((dir, agent)) = shared
        .live
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
    else {
        return;
    };
    let tokens = *shared.tokens.lock().unwrap_or_else(PoisonError::into_inner);
    let word = |n: Option<u64>| n.map_or("?".into(), |n| n.to_string());
    let ms = message["params"]["turn"]["durationMs"].as_u64();
    let numbers = format!("{} {}\n", word(tokens), word(ms));
    if let Err(e) = crate::actions::write_atomic(&last_turn_path(&dir, &agent), &numbers) {
        crate::note(format_args!(
            "app-server agent {agent}: turn/completed: its tokens and duration: {e}"
        ));
    }
    let state = match message["params"]["turn"]["status"].as_str() {
        Some("completed") => AgentState::Finished,
        Some("failed") => {
            let marked = crate::actions::write_atomic(&failed_path(&dir, &agent), "failed\n");
            if let Err(e) = marked {
                crate::note(format_args!(
                    "app-server agent {agent}: {TURN_FAILED}; not shown on Live: {e}"
                ));
            }
            AgentState::Idle
        }
        Some("interrupted") => AgentState::Idle,
        status => {
            crate::note(format_args!(
                "app-server agent {agent}: turn/completed: the turn ended {}",
                status.unwrap_or("without a status")
            ));
            AgentState::Idle
        }
    };
    if let Err(e) = crate::status::write_in(&dir, &agent, state) {
        crate::note(format_args!("app-server agent {agent}: state {state}: {e}"));
    }
}

/// Sends `text` as a `turn/start` on `thread` and waits for its reply; refused while a turn
/// runs (nothing sent).
#[allow(clippy::too_many_arguments)]
fn turn(
    from: &Receiver<io::Result<String>>,
    to: &mut impl Write,
    id: i64,
    thread: &str,
    shared: &Shared,
    text: &str,
    limit: Duration,
    grace: Duration,
) -> Result<()> {
    if shared.running.swap(true, Ordering::SeqCst) {
        return Err("turn/start: a turn is running; nothing was sent".into());
    }
    shared.began.store(false, Ordering::SeqCst);
    shared.awaiting_reply.store(true, Ordering::SeqCst);
    *shared
        .held_completion
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = None;
    {
        let mut turn = shared.turn.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(id) = turn.take() {
            remember_prior(shared, &id);
        }
    }
    // A reply that came after its call gave up. Keep its turn id before dropping it.
    while let Ok(line) = from.try_recv() {
        if let Ok(message) = line
            && let Ok(message) = serde_json::from_str::<Value>(&message)
        {
            remember_reply(shared, &message);
        }
    }
    let params = json!({"threadId": thread, "input": [{"type": "text", "text": text}]});
    let sent = codex_probe::call_or_cancel(
        from,
        to,
        id,
        "turn/start",
        params,
        &mut Tokens::default(),
        limit,
        &|| false,
        &|message| remember_reply(shared, message),
    );
    if let Ok(reply) = &sent {
        if let Some(turn_id) = reply["turn"]["id"].as_str().filter(|id| valid_thread(id)) {
            remember_prior(shared, turn_id);
            *shared.turn.lock().unwrap_or_else(PoisonError::into_inner) = Some(turn_id.to_owned());
            shared.prior_open.store(false, Ordering::SeqCst);
        } else {
            // Codex accepted the turn; a missing id must not leave the prompt waiting forever.
            shared.began.store(true, Ordering::SeqCst);
        }
        shared.awaiting_reply.store(false, Ordering::SeqCst);
        apply_held_completion(shared);
    }
    // No reply in time: keep `running` only if the turn started; otherwise a later prompt
    // would fail "a turn is running" until the server exits.
    if sent
        .as_ref()
        .is_err_and(|e| e.to_string().contains(": no reply in "))
    {
        let began = turn_began(shared, grace);
        let turn = shared.turn.lock().unwrap_or_else(PoisonError::into_inner);
        // Clear the reply wait under the same lock the reader holds, then apply a held end.
        shared.awaiting_reply.store(false, Ordering::SeqCst);
        if !began && !shared.began.load(Ordering::SeqCst) && turn.is_none() {
            shared.running.store(false, Ordering::SeqCst);
            shared.prior_open.store(true, Ordering::SeqCst);
            *shared
                .held_start
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = None;
        } else {
            drop(turn);
            apply_held_completion(shared);
        }
    } else if sent.is_err() {
        shared.running.store(false, Ordering::SeqCst);
        shared.awaiting_reply.store(false, Ordering::SeqCst);
        shared.began.store(false, Ordering::SeqCst);
        *shared
            .held_completion
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
    }
    sent.map(drop)
}

/// A prompt for a running app-server agent (Ensure agent ran first).
pub fn send_turn(agent: &str, text: &str) -> Result<()> {
    send_turn_in(&SESSIONS, agent, text)
}
/// Ticket 152: only `agent`'s session is held while its turn/start waits.
fn send_turn_in(sessions: &Sessions, agent: &str, text: &str) -> Result<()> {
    let not_running = || format!("turn/start: {agent} isn't running");
    let slot = (sessions.lock().unwrap_or_else(PoisonError::into_inner))
        .get(agent)
        .cloned()
        .ok_or_else(not_running)?;
    let mut held = slot.lock().unwrap_or_else(PoisonError::into_inner);
    let session = held.as_mut().ok_or_else(not_running)?;
    if !session.open() {
        return Err(not_running().into());
    }
    session.next_id += 1;
    let s = session;
    turn(
        &s.from,
        &mut s.to,
        s.next_id,
        &s.thread,
        &s.shared,
        text,
        LIMIT,
        STARTED_GRACE,
    )
}

/// One running app-server agent and its connection.
struct Session {
    child: Child,
    thread: String,
    to: Box<dyn Write + Send>,
    from: Receiver<io::Result<String>>,
    /// The last request id (initialize 1, thread/start 2).
    next_id: i64,
    shared: Arc<Shared>,
    /// The state folder it was started in: its socket, thread and state files.
    dir: PathBuf,
}
impl Session {
    /// Its child still runs and its connection is open (ticket 150: a server that sent a close
    /// frame while its process lives on is not open; Ensure agent restarts it).
    fn open(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None)) && !self.shared.closed.load(Ordering::SeqCst)
    }
}
/// What the session and its reader thread share.
#[derive(Default)]
struct Shared {
    /// The live process and thread identity shared with its `agent-event` hook commands.
    hook: Option<HookRoute>,
    /// A turn was sent and hasn't ended.
    running: AtomicBool,
    /// `turn/started` arrived for the prompt now in flight, even with no valid turn id.
    began: AtomicBool,
    /// A prompt was sent and the caller hasn't processed its `turn/start` reply.
    awaiting_reply: AtomicBool,
    /// The running turn's id, from `turn/started` or the `turn/start` reply.
    turn: Mutex<Option<String>>,
    /// Every turn id seen on this session, so a late event cannot end the current prompt.
    prior_ids: Mutex<Vec<String>>,
    /// The previous prompt timed out without a bound turn id.
    ///
    /// State table. `seen` is every turn id recorded on this session. A reply's turn id is
    /// recorded when the reader receives it, before later notifications. Codex may deliver
    /// `turn/start`'s reply and `turn/started` in either order, so a start is not proof that
    /// its reply already arrived.
    ///
    /// | State | Event | Result |
    /// | idle, prior_open | start with unseen id | bind it, running; the late turn owns the agent |
    /// | idle, prior_open | completion | stay idle; record the id |
    /// | idle | late reply | record its turn id |
    /// | running, id bound | start or completion with another id | ignore |
    /// | running, id-less, prior_open | first unseen start | record the id, do not bind |
    /// | running, id-less, prior_open | second unseen start | bind it as the current turn |
    /// | running, id-less | completion of a seen id | ignore |
    /// | running, id-less | completion of the first recorded start, no second start | ignore; see limit |
    /// | running, id-less | completion of an unseen id, no start recorded | end the turn; see limit |
    /// | running, reply has id | later old events | ignore |
    ///
    /// Limit: after a timeout, one unseen start and a completion of that same id look the
    /// same whether they belong to the old turn or to the current id-less turn. The first
    /// start is recorded and not bound, and its completion does not clear `running`, so a
    /// known-old end cannot clear the current prompt. The current turn still ends on a
    /// completion whose id was never that recorded start, on a completion with no id, or
    /// when the connection closes. A second unseen start binds the current turn, and the
    /// first start's id stays recorded so its later completion is ignored.
    prior_open: AtomicBool,
    /// The first unseen `turn/started` id during an id-less turn after a timeout.
    held_start: Mutex<Option<String>>,
    /// A `turn/completed` that arrived before the caller processed the `turn/start` reply.
    held_completion: Mutex<Option<Value>>,
    /// Where Live writes this agent's state, set when the reader starts.
    live: Mutex<Option<(PathBuf, String)>>,
    /// The thread token total seen for the current turn.
    tokens: Mutex<Option<u64>>,
    /// Ticket 145: the server request left open for Codex's terminal: its id and method.
    pending: Mutex<Pending>,
    /// The reader ended (the server exited or the connection broke); nothing more is written.
    closed: AtomicBool,
}
/// One agent's session, held alone while it starts, stops or sends (ticket 152: a slow agent
/// never holds up another); empty before its first start and after a stop.
type Slot = Arc<Mutex<Option<Session>>>;
/// Locked only to look up or add a slot, never across a wait.
type Sessions = Mutex<BTreeMap<String, Slot>>;
/// The sessions this process started (the one holding the owner lock runs Ensure agent).
static SESSIONS: Sessions = Mutex::new(BTreeMap::new());

/// v7.9 ticket 149: whether this process holds a live server for `agent` (its child still
/// runs, its connection is open). None while a start, stop or prompt holds the sessions:
/// a screen drawing never waits on them.
pub fn running(agent: &str) -> Option<bool> {
    fn held<T>(lock: &Mutex<T>) -> Option<std::sync::MutexGuard<'_, T>> {
        match lock.try_lock() {
            Ok(held) => Some(held),
            Err(std::sync::TryLockError::Poisoned(p)) => Some(p.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => None,
        }
    }
    let Some(slot) = held(&SESSIONS)?.get(agent).cloned() else {
        return Some(false);
    };
    Some(held(&slot)?.as_mut().is_some_and(Session::open))
}

/// Ensure agent for an app-server agent: its running session, else a new server and thread in
/// `folder`. Returns the thread id and whether it started now.
pub fn ensure(agent: &str, folder: &str, cancelled: &dyn Fn() -> bool) -> Result<(String, bool)> {
    // Ticket 152: the agent's own slot, held through the start, so two Ensure agent calls
    // for it never start two servers and other agents never wait on it.
    let slot = (SESSIONS.lock().unwrap_or_else(PoisonError::into_inner))
        .entry(agent.to_owned())
        .or_default()
        .clone();
    let mut held = slot.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(session) = held.as_mut()
        && session.open()
    {
        return Ok((session.thread.clone(), false));
    }
    // Ticket 144: an exited or unreachable server is stopped as at quit (its reader done, so
    // nothing it writes late reaches the new one), and a new one resumes the saved thread.
    if let Some(old) = held.take() {
        let old = BTreeMap::from([(agent.to_owned(), old)]);
        for (agent, e) in stop(old, Duration::ZERO) {
            crate::note(format_args!("app-server agent {agent}: {e}"));
        }
    }
    let session = start(
        crate::program("codex"),
        agent,
        folder,
        &crate::status::state_dir()?,
        cancelled,
    )?;
    let thread = session.thread.clone();
    *held = Some(session);
    Ok((thread, true))
}

/// Start `program app-server --listen unix://<socket>` in `folder`, wait for its socket and
/// start the thread. On any failure the child is stopped and its socket removed.
fn start(
    mut program: Command,
    agent: &str,
    folder: &str,
    dir: &Path,
    cancelled: &dyn Fn() -> bool,
) -> Result<Session> {
    let stage = |e: &dyn std::fmt::Display| format!("start codex app-server: {e}");
    if !crate::mappings::simple_name(agent) {
        return Err(stage(&"invalid agent name").into());
    }
    if !Path::new(folder).is_dir() {
        return Err(
            format!("agent directory {folder} is missing; fix it in Settings or Agents").into(),
        );
    }
    std::fs::create_dir_all(dir)
        .and_then(|()| files::make_dir_owner_only(dir))
        .map_err(|e| stage(&format!("state folder {}: {e}", dir.display())))?;
    let socket = socket_path(dir, agent);
    let url = format!(
        "unix://{}",
        socket
            .to_str()
            .ok_or_else(|| stage(&"socket path is not UTF-8"))?
    );
    // Unix socket paths hold 107 bytes.
    if url.len() - "unix://".len() > 107 {
        return Err(stage(&format!(
            "the socket path {url} is over 107 bytes; use a shorter agent name"
        ))
        .into());
    }
    // A socket left by an earlier run: only this process starts this agent's server.
    let _ = std::fs::remove_file(&socket);
    // Ticket 145: a waiting note from an earlier run names no request of this server.
    let _ = std::fs::remove_file(waiting_path(dir, agent));
    let mut child = program
        .args(["app-server", "--listen", &url])
        .current_dir(folder)
        .env_remove(crate::status::AGENT_ENV)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| stage(&e))?;
    let (hook, hook_socket) = hook_route(dir, child.id())
        .and_then(|route| {
            // A socket or registration left by a dead process has no owner.
            route.remove();
            match UnixDatagram::bind(&route.socket) {
                Ok(socket) => Some((route, socket)),
                Err(e) => {
                    crate::note(format_args!(
                        "app-server agent {agent}: listening for hook reports: {e}"
                    ));
                    None
                }
            }
        })
        .unzip();
    let shared = Arc::new(Shared {
        hook,
        ..Shared::default()
    });
    let started = (|| -> Result<(String, Frames, Receiver<io::Result<String>>)> {
        let since = Instant::now();
        let (mut to, from) = loop {
            if let Some(status) = child.try_wait()? {
                return Err(
                    stage(&format!("it exited before its socket opened ({status})")).into(),
                );
            }
            if cancelled() {
                return Err(stage(&"cancelled").into());
            }
            let events = turn_events(dir.to_owned(), agent.to_owned(), shared.clone());
            match connect_with_hook(
                &socket,
                LIMIT,
                hook_socket.as_ref(),
                Some(shared.clone()),
                events,
            ) {
                Ok(connection) => break connection,
                Err(e) if since.elapsed() >= LIMIT => {
                    return Err(stage(&format!("no socket in {} s: {e}", LIMIT.as_secs())).into());
                }
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        };
        files::make_owner_only(&socket).map_err(|e| stage(&e))?;
        let thread = start_thread(agent, folder, dir, &from, &mut to, LIMIT, cancelled)?;
        // Serialize registration with disconnect so there is no hook route to a closed reader.
        let _turn = shared.turn.lock().unwrap_or_else(PoisonError::into_inner);
        if !shared.closed.load(Ordering::SeqCst)
            && let Some(route) = &shared.hook
            && let Err(e) =
                crate::actions::write_atomic(&route.registration, &format!("{thread}\n"))
        {
            crate::note(format_args!(
                "app-server agent {agent}: registering hook reports: {e}"
            ));
        }
        Ok((thread, to, from))
    })();
    match started {
        Ok((thread, to, from)) => Ok(Session {
            child,
            thread,
            to: Box::new(to),
            from,
            next_id: 2,
            shared,
            dir: dir.to_owned(),
        }),
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_file(&socket);
            if let Some(route) = &shared.hook {
                route.remove();
            }
            // Ticket 145: a request during the start is left unanswered; the error names it.
            let open = std::mem::take(
                &mut *shared
                    .pending
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner),
            );
            let _ = std::fs::remove_file(waiting_path(dir, agent));
            match open.into_values().next() {
                Some((_, method)) => {
                    crate::status::forget_in(dir, agent);
                    Err(format!("{error}; codex asked for {method} during the start").into())
                }
                None => Err(error),
            }
        }
    }
}

const NOT_STOPPED: &str = "stop codex app-server";
/// Ticket 144: how long a stopped server gets after SIGTERM before SIGKILL (once seen
/// ignoring SIGTERM for 10 s).
const KILL_AFTER: Duration = Duration::from_secs(30);
/// Ticket 144: how long quit waits, for all agents at once, for `turn/interrupt`'s answers.
const INTERRUPT_WAIT: Duration = Duration::from_secs(5);
/// How long stop waits, for all readers at once, for each reader's last word.
const READER_WAIT: Duration = Duration::from_secs(2);
/// Ticket 218: quit's app-server stop at its longest, whatever the number of agents; the
/// login service's `TimeoutStopSec` must stay above it.
pub const STOP_WORST_CASE: Duration = INTERRUPT_WAIT
    .saturating_add(KILL_AFTER)
    .saturating_add(READER_WAIT);

/// v9 ticket 24: ends `agent`'s server as at quit; its saved thread stays for the next start.
/// Says what else went wrong; an error only when the server couldn't be stopped.
pub fn close(agent: &str) -> Result<String> {
    let slot = (SESSIONS.lock().unwrap_or_else(PoisonError::into_inner))
        .get(agent)
        .cloned();
    let mut held = slot
        .as_ref()
        .map(|slot| slot.lock().unwrap_or_else(PoisonError::into_inner));
    let session = (held.as_mut().and_then(|held| held.take()))
        .ok_or("this VibeConsole isn't running it (app-server)")?;
    let errors = stop(BTreeMap::from([(agent.to_owned(), session)]), KILL_AFTER);
    match errors.into_iter().map(|(_, e)| e).collect::<Vec<_>>() {
        errors if errors.is_empty() => Ok(String::new()),
        errors if errors.iter().any(|e| e.starts_with(NOT_STOPPED)) => {
            Err(errors.join("; ").into())
        }
        errors => Ok(format!(" (app-server: {})", errors.join("; "))),
    }
}
/// Ticket 144: quit, or the owner lock's release: every server this process started gets its
/// running turn interrupted and is stopped; the saved threads stay for the next start.
pub fn stop_all() {
    // Ticket 152: each slot emptied, waiting for a start under way; the map lock isn't held
    // meanwhile, and a start that ends now still has its session taken and stopped.
    let slots = (SESSIONS.lock().unwrap_or_else(PoisonError::into_inner))
        .iter()
        .map(|(agent, slot)| (agent.clone(), slot.clone()))
        .collect::<Vec<_>>();
    let sessions = (slots.into_iter())
        .filter_map(|(agent, slot)| {
            let session = slot.lock().unwrap_or_else(PoisonError::into_inner).take()?;
            Some((agent, session))
        })
        .collect::<BTreeMap<_, _>>();
    if sessions.is_empty() {
        return;
    }
    crate::note(format_args!(
        "Stopping {} app-server agent(s) (up to {} s)…",
        sessions.len(),
        STOP_WORST_CASE.as_secs()
    ));
    for (agent, e) in stop(sessions, KILL_AFTER) {
        crate::note(format_args!("app-server agent {agent}: {e}"));
    }
}

/// All at once, so the waits don't add up: `turn/interrupt` for each running turn (answers
/// awaited up to [`INTERRUPT_WAIT`] in all), SIGTERM to each child, SIGKILL to any still
/// running `kill_after` later. Then each reader's last word (awaited up to [`READER_WAIT`] in
/// all), and the socket and state file (not-running) go; the thread file stays. Returns the errors, each naming its stage.
fn stop(sessions: BTreeMap<String, Session>, kill_after: Duration) -> Vec<(String, String)> {
    let mut errors = Vec::new();
    let mut sessions: Vec<_> = sessions.into_iter().collect();
    let since = Instant::now();
    for (agent, s) in &mut sessions {
        // Ticket 145: a request still open (the terminal didn't settle it) is answered cancel,
        // never accept, and Live says so until the next turn starts.
        // ponytail: a terminal answer still in flight may get this cancel too; Codex drops a
        // reply for a request it already resolved, but Live then says cancel.
        let open = std::mem::take(
            &mut *s
                .shared
                .pending
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        let _ = std::fs::remove_file(waiting_path(&s.dir, agent));
        let alive = matches!(s.child.try_wait(), Ok(None));
        let cancelled = alive && !open.is_empty();
        let turn = s
            .shared
            .turn
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        for (id, method) in open.into_values().filter(|_| alive) {
            let reply = if method.ends_with("/requestApproval") {
                json!({"id": id, "result": {"decision": "cancel"}})
            } else if method == "item/tool/requestUserInput" && turn.is_some() {
                // Ticket 316: ToolRequestUserInputResponse with no answers, what Codex's TUI
                // sends for an unanswered question (rust-v0.177.4, codex-rs/tui/src/bottom_pane/
                // request_user_input/mod.rs); the model goes on without one, so only when the
                // turn's interrupt follows (its id known). Never an answer.
                json!({"id": id, "result": {"answers": {}}})
            } else {
                json!({"id": id, "error": {"code": -32000, "message": "cancelled by VibeConsole"}})
            };
            match codex_probe::send(&mut s.to, &reply, &method) {
                Ok(()) => {
                    let marked = crate::actions::write_atomic(
                        &cancelled_path(&s.dir, agent),
                        &format!("{method}\n"),
                    );
                    if let Err(e) = marked {
                        errors.push((
                            agent.clone(),
                            format!("{method}: answered cancel; not shown on Live: {e}"),
                        ));
                    }
                }
                Err(e) => errors.push((agent.clone(), e.to_string())),
            }
        }
        let Some(turn) = turn else {
            if s.shared.running.load(Ordering::SeqCst) {
                let e = "turn/interrupt: the turn hasn't reported its id yet; not interrupted";
                errors.push((agent.clone(), e.into()));
            }
            continue;
        };
        // An exited server has no turn left to interrupt (and would only make Ensure wait).
        if !matches!(s.child.try_wait(), Ok(None)) {
            continue;
        }
        // A late reply would read as the interrupt's answer.
        while s.from.try_recv().is_ok() {}
        s.next_id += 1;
        let params = json!({"threadId": s.thread, "turnId": turn});
        let wait = INTERRUPT_WAIT.saturating_sub(since.elapsed());
        let mut tokens = Tokens::default();
        let sent = codex_probe::call(
            &s.from,
            &mut s.to,
            s.next_id,
            "turn/interrupt",
            params,
            &mut tokens,
            wait,
        );
        // A cancelled approval ends the turn itself (seen 4 Dec), so the interrupt may find none.
        if let Err(e) = sent
            && !cancelled
        {
            errors.push((agent.clone(), e.to_string()));
        }
    }
    for (_, s) in &mut sessions {
        if matches!(s.child.try_wait(), Ok(None)) {
            process::ask_to_end(&s.child);
        }
    }
    let deadline = Instant::now() + kill_after;
    for (agent, s) in &mut sessions {
        let stopped = loop {
            match s.child.try_wait() {
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(50))
                }
                Ok(None) => break s.child.kill().and_then(|()| s.child.wait()).map(drop),
                done => break done.map(drop),
            }
        };
        if let Err(e) = stopped {
            errors.push((agent.clone(), format!("{NOT_STOPPED}: {e}")));
        }
    }
    // Ticket 218: one reader wait for all, after every child is stopped.
    // ponytail: a reader lagging over READER_WAIT could still write once more; a session
    // generation number would stop that if it is ever seen.
    let read = Instant::now() + READER_WAIT;
    for (agent, s) in &sessions {
        while !s.shared.closed.load(Ordering::SeqCst) && Instant::now() < read {
            std::thread::sleep(Duration::from_millis(10));
        }
        if let Some(route) = &s.shared.hook {
            route.remove();
        }
        let _ = std::fs::remove_file(socket_path(&s.dir, agent));
        crate::status::forget_in(&s.dir, agent);
    }
    errors
}

/// The client half of a WebSocket: each flush sends what was written as one masked text
/// frame (without the trailing newline `codex_probe::send` writes).
pub struct Frames {
    out: Arc<Mutex<UnixStream>>,
    buf: Vec<u8>,
}
impl Write for Frames {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.buf.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        let text = std::mem::take(&mut self.buf);
        let text = text.strip_suffix(b"\n").unwrap_or(&text);
        let mut out = self.out.lock().unwrap_or_else(PoisonError::into_inner);
        out.write_all(&frame(0x1, text, true))
    }
}

/// Connect to `socket` and upgrade to WebSocket. A thread reads the messages, each through
/// [`kept`]: replies arrive on the receiver; notifications and server requests go to
/// `notify`, and last [`CLOSED`] when the connection ends.
pub fn connect(
    socket: &Path,
    limit: Duration,
    notify: impl FnMut(Value) + Send + 'static,
) -> io::Result<(Frames, Receiver<io::Result<String>>)> {
    connect_with_hook(socket, limit, None, None, notify)
}

fn connect_with_hook(
    socket: &Path,
    limit: Duration,
    hook: Option<&UnixDatagram>,
    shared: Option<Arc<Shared>>,
    mut notify: impl FnMut(Value) + Send + 'static,
) -> io::Result<(Frames, Receiver<io::Result<String>>)> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(limit))?;
    // ponytail: a fixed key and Sec-WebSocket-Accept unchecked: an owner-only local socket
    // with no proxy in between; check it if the server ever sits behind one.
    stream.write_all(
        b"GET / HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
          Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n",
    )?;
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() > 8192 {
            return Err(io::Error::other("the upgrade reply is too long"));
        }
        let mut byte = [0];
        stream.read_exact(&mut byte)?;
        head.push(byte[0]);
    }
    if !head.starts_with(b"HTTP/1.1 101") {
        let line = String::from_utf8_lossy(&head);
        return Err(io::Error::other(format!(
            "upgrade refused: {}",
            line.lines().next().unwrap_or_default()
        )));
    }
    stream.set_read_timeout(None)?;
    let out = Arc::new(Mutex::new(stream.try_clone()?));
    let (tx, rx) = std::sync::mpsc::channel();
    let pong = out.clone();
    let hook = hook.map(UnixDatagram::try_clone).transpose()?;
    std::thread::spawn(move || {
        loop {
            let mut reader = HookReader {
                stream: &mut stream,
                hook: hook.as_ref(),
                notify: &mut notify,
            };
            let text = match read_message(&mut reader, &pong) {
                Ok(Some(text)) => text,
                Ok(None) => break,
                Err(e) => {
                    let _ = tx.send(Err(e));
                    break;
                }
            };
            let Some(message) = kept(&text) else { continue };
            drop(text);
            if message["method"] == HOOK {
                continue;
            }
            // Record a reply's turn id before any later notification on this thread.
            if let Some(shared) = &shared
                && message.get("id").is_some()
                && message.get("method").is_none()
            {
                remember_reply(shared, &message);
            }
            // Notifications and server requests (ticket 145) go to `notify`; replies to calls.
            if message.get("id").is_none() || message.get("method").is_some() {
                notify(message);
            } else if tx.send(Ok(message.to_string())).is_err() {
                break;
            }
        }
        notify(json!({"method": CLOSED}));
    });
    Ok((
        Frames {
            out,
            buf: Vec::new(),
        },
        rx,
    ))
}

/// Poll on each stream read so pings and partial frames cannot starve status hooks.
struct HookReader<'a, F> {
    stream: &'a mut UnixStream,
    hook: Option<&'a UnixDatagram>,
    notify: &'a mut F,
}

impl<F: FnMut(Value)> Read for HookReader<'_, F> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if output.is_empty() {
            return Ok(0);
        }
        if let Some(hook) = self.hook {
            take_hooks(hook, self.stream, self.notify)?;
        }
        self.stream.read(output)
    }
}

/// Apply readable hooks on the same reader as native notifications. An external hook
/// has no lock that could hold the reader or shutdown open.
fn take_hooks(
    hook: &UnixDatagram,
    stream: &UnixStream,
    notify: &mut impl FnMut(Value),
) -> io::Result<()> {
    let inputs = [terminal::input(hook), terminal::input(stream)];
    loop {
        let [hooks, messages] = match terminal::readable(inputs, -1) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            ready => ready?,
        };
        if hooks.bytes {
            let mut body = [0; 32];
            let len = hook.recv(&mut body)?;
            if let Ok(word) = std::str::from_utf8(&body[..len]) {
                notify(json!({"method": HOOK, "state": word}));
            }
        }
        if messages.any {
            return Ok(());
        }
    }
}

/// Private reader message for a matched Codex hook; it never comes from the WebSocket.
const HOOK: &str = "vibeconsole/hook";

/// What the reader hands `notify` last: the connection ended (ticket 144). Not a Codex method.
const CLOSED: &str = "vibeconsole/closed";

/// One frame: FIN set, the payload length, and (from a client) a mask.
fn frame(opcode: u8, payload: &[u8], masked: bool) -> Vec<u8> {
    let bit = if masked { 0x80 } else { 0 };
    let mut frame = vec![0x80 | opcode];
    match payload.len() {
        n if n < 126 => frame.push(bit | n as u8),
        n if n <= 0xffff => {
            frame.push(bit | 126);
            frame.extend((n as u16).to_be_bytes());
        }
        n => {
            frame.push(bit | 127);
            frame.extend((n as u64).to_be_bytes());
        }
    }
    let mask = if masked {
        use std::hash::{BuildHasher, Hasher};
        let key = std::hash::RandomState::new().build_hasher().finish() as u32;
        frame.extend(key.to_be_bytes());
        key.to_be_bytes()
    } else {
        [0; 4]
    };
    frame.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    frame
}

/// The next text message (its fragments joined); a ping is answered on `out`. None: the
/// server closed the connection.
fn read_message(from: &mut impl Read, out: &Mutex<UnixStream>) -> io::Result<Option<String>> {
    const MOST: u64 = 64 << 20;
    let mut text = Vec::new();
    loop {
        let mut head = [0; 2];
        match from.read_exact(&mut head) {
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
            read => read?,
        }
        let len = match head[1] & 0x7f {
            126 => {
                let mut n = [0; 2];
                from.read_exact(&mut n)?;
                u64::from(u16::from_be_bytes(n))
            }
            127 => {
                let mut n = [0; 8];
                from.read_exact(&mut n)?;
                let len = u64::from_be_bytes(n);
                // RFC 6455 §5.2: the most significant bit of a 64-bit length MUST be 0.
                if len >> 63 != 0 {
                    return Err(io::Error::other(
                        "read websocket frame: a 64-bit length with the top bit set",
                    ));
                }
                len
            }
            n => u64::from(n),
        };
        if len
            .checked_add(text.len() as u64)
            .is_none_or(|total| total > MOST)
        {
            return Err(io::Error::other(
                "read websocket frame: a message over 64 MiB",
            ));
        }
        let mut mask = [0; 4];
        if head[1] & 0x80 != 0 {
            from.read_exact(&mut mask)?;
        }
        let mut payload = vec![0; len as usize];
        from.read_exact(&mut payload)?;
        payload
            .iter_mut()
            .enumerate()
            .for_each(|(i, b)| *b ^= mask[i % 4]);
        match head[0] & 0x0f {
            0x8 => return Ok(None),
            0x9 => {
                let pong = frame(0xA, &payload, true);
                out.lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .write_all(&pong)?;
            }
            0xA => {}
            _ => {
                text.extend(payload);
                if head[0] & 0x80 != 0 {
                    return String::from_utf8(text).map(Some).map_err(io::Error::other);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("vibeconsole-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
    /// Recorded replies, all queued at once by a background thread, possibly before any send.
    /// A call that drains stale replies before it sends (`turn`, `stop`'s turn/interrupt) can
    /// drop them and fail "exited first" (ticket 185): test it with `answers()` instead.
    fn recorded(lines: &[&str]) -> Receiver<io::Result<String>> {
        codex_probe::lines(io::Cursor::new(lines.join("\n").into_bytes()))
    }

    /// Recorded replies (shaped as codex-cli 0.172.0 sends them): initialize, initialized,
    /// thread/start with workspace-write, never and not ephemeral; the thread id is saved.
    /// Each failing stage is named and saves nothing; a bad thread id is refused.
    #[test]
    fn start_thread_sends_the_three_messages_and_saves_the_thread() {
        let dir = folder("app-server-start");
        let start = r#"{"id":2,"result":{"thread":{"id":"019a-b7c2"},"approvalPolicy":"never","sandbox":{"type":"workspaceWrite"}}}"#;
        let mut sent = Vec::new();
        let replies = recorded(&[
            r#"{"id":1,"result":{}}"#,
            r#"{"method":"thread/started","params":{}}"#,
            start,
        ]);
        let id = start_thread("cx", "/w", &dir, &replies, &mut sent, LIMIT, &|| false).unwrap();
        assert_eq!(id, "019a-b7c2");
        assert_eq!(
            std::fs::read_to_string(thread_path(&dir, "cx")).unwrap(),
            "019a-b7c2\n"
        );
        let sent: Vec<Value> = String::from_utf8(sent)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let methods: Vec<_> = sent.iter().map(|m| m["method"].as_str().unwrap()).collect();
        assert_eq!(methods, ["initialize", "initialized", "thread/start"]);
        assert_eq!(
            sent[2]["params"],
            json!({"cwd": "/w", "sandbox": "workspace-write", "approvalPolicy": "never", "ephemeral": false})
        );

        let fails = |replies: &[&str]| {
            let _ = std::fs::remove_file(thread_path(&dir, "cx"));
            let limit = Duration::from_millis(50);
            let error = start_thread(
                "cx",
                "/w",
                &dir,
                &recorded(replies),
                &mut Vec::new(),
                limit,
                &|| false,
            )
            .unwrap_err();
            assert!(!thread_path(&dir, "cx").exists(), "nothing saved: {error}");
            error.to_string()
        };
        assert_eq!(fails(&[]), "initialize: codex app-server exited first");
        let refused = r#"{"id":1,"error":{"message":"bad client"}}"#;
        assert_eq!(fails(&[refused]), r#"initialize: "bad client""#);
        let error = r#"{"id":2,"error":{"code":-32600,"message":"not logged in"}}"#;
        assert_eq!(
            fails(&[r#"{"id":1,"result":{}}"#, error]),
            r#"thread/start: "not logged in""#
        );
        let bad = r#"{"id":2,"result":{"thread":{"id":"t1; rm -rf ~"}}}"#;
        assert!(
            fails(&[r#"{"id":1,"result":{}}"#, bad])
                .starts_with("thread/start: no valid thread id")
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The real socket path, end to end: a stand-in server upgrades the connection, reads the
    /// client's masked frames, answers in unmasked (one long, one fragmented) frames and pings;
    /// the client answers the ping and starts the thread.
    #[test]
    fn websocket_client_starts_a_thread_over_a_unix_socket() {
        let dir = folder("app-server-ws");
        let socket = socket_path(&dir, "cx");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                stream.read_exact(&mut byte).unwrap();
                head.push(byte[0]);
            }
            let head = String::from_utf8(head).unwrap();
            assert!(
                head.starts_with("GET / HTTP/1.1\r\n") && head.contains("Upgrade: websocket"),
                "{head}"
            );
            stream.write_all(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n").unwrap();
            let out = Mutex::new(stream.try_clone().unwrap());
            let mut got = vec![read_message(&mut stream, &out).unwrap().unwrap()];
            // A ping first; the long reply (over 125 bytes) arrives in two fragments.
            stream.write_all(&frame(0x9, b"hi", false)).unwrap();
            let long = format!(
                r#"{{"id":1,"result":{{"userAgent":"{}"}}}}"#,
                "x".repeat(300)
            );
            let (a, b) = long.as_bytes().split_at(100);
            let mut first = frame(0x1, a, false);
            first[0] &= 0x7f; // not the last fragment
            stream.write_all(&first).unwrap();
            stream.write_all(&frame(0x0, b, false)).unwrap();
            let mut pong = [0; 8];
            stream.read_exact(&mut pong).unwrap();
            got.push(read_message(&mut stream, &out).unwrap().unwrap());
            got.push(read_message(&mut stream, &out).unwrap().unwrap());
            let start = r#"{"id":2,"result":{"thread":{"id":"t-9"}}}"#;
            stream
                .write_all(&frame(0x1, start.as_bytes(), false))
                .unwrap();
            (pong, got)
        });
        let (mut to, from) = connect(&socket, LIMIT, |_| {}).unwrap();
        let id = start_thread("cx", "/w", &dir, &from, &mut to, LIMIT, &|| false).unwrap();
        assert_eq!(id, "t-9");
        let (pong, got) = server.join().unwrap();
        assert_eq!(pong[0], 0x8A, "a final pong");
        assert_eq!(pong[1], 0x80 | 2, "masked, its payload the ping's");
        let methods: Vec<String> = got
            .iter()
            .map(|t| {
                serde_json::from_str::<Value>(t).unwrap()["method"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            })
            .collect();
        assert_eq!(methods, ["initialize", "initialized", "thread/start"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A continuation whose 64-bit length is `u64::MAX` used to overflow `len + text.len()`:
    /// debug panicked and killed the reader; release wrapped, passed the 64 MiB check, and
    /// tried a huge allocation. RFC 6455 requires that length's top bit to be 0. The reader
    /// refuses it with an error that names the stage.
    #[test]
    fn a_64_bit_websocket_length_near_max_is_refused_naming_the_stage() {
        let (client, _server) = UnixStream::pair().unwrap();
        let out = Mutex::new(client);
        let mut first = frame(0x1, b"{", false);
        first[0] &= 0x7f; // not the last fragment, so `text` is non-empty
        let mut bytes = first;
        bytes.push(0x80); // FIN, continuation
        bytes.push(127); // 64-bit length, unmasked as the server sends
        bytes.extend_from_slice(&u64::MAX.to_be_bytes());
        let error = read_message(&mut io::Cursor::new(bytes), &out)
            .expect_err("a length near u64::MAX is refused");
        assert_eq!(
            error.to_string(),
            "read websocket frame: a 64-bit length with the top bit set"
        );

        // A first frame whose 64-bit length has the top bit set is refused the same way.
        let mut top = vec![0x81, 127];
        top.extend_from_slice(&(1u64 << 63).to_be_bytes());
        let error = read_message(&mut io::Cursor::new(top), &out)
            .expect_err("a 64-bit length with the top bit set is refused");
        let text = error.to_string();
        assert_eq!(
            text,
            "read websocket frame: a 64-bit length with the top bit set"
        );
    }

    /// The `start codex app-server` stage, without real Codex: a program that can't start, or
    /// one that exits before its socket opens, is named; a missing folder is refused first.
    #[test]
    fn start_names_its_stage_and_leaves_no_socket() {
        let dir = folder("app-server-spawn");
        let work = dir.to_str().unwrap();
        let no = || false;
        let error = start(Command::new("/nonexistent/codex"), "cx", work, &dir, &no)
            .err()
            .unwrap();
        assert!(
            error.to_string().starts_with("start codex app-server: "),
            "{error}"
        );
        let error = start(Command::new("true"), "cx", work, &dir, &no)
            .err()
            .unwrap();
        assert!(
            error
                .to_string()
                .starts_with("start codex app-server: it exited before its socket opened"),
            "{error}"
        );
        assert!(!socket_path(&dir, "cx").exists());
        let error = start(Command::new("true"), "cx", "/nonexistent/w", &dir, &no)
            .err()
            .unwrap();
        assert_eq!(
            error.to_string(),
            "agent directory /nonexistent/w is missing; fix it in Settings or Agents"
        );
        let long = "a".repeat(80);
        let error = start(Command::new("true"), &long, work, &dir, &no)
            .err()
            .unwrap();
        assert!(error.to_string().contains("is over 107 bytes"), "{error}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// v7.9 ticket 317 (ticket 145's review fix): a request Codex sends while the start waits
    /// on initialize is left unanswered, and the start's error names its stage and the method.
    #[test]
    fn a_request_during_the_start_is_named_in_its_error() {
        let dir = folder("app-server-start-request");
        let socket = socket_path(&dir, "cx");
        let spawned = dir.join("spawned");
        // The stand-in program marks its start (after start removed any old socket) and stays.
        let mut program = Command::new("sh");
        program.args(["-c", &format!("touch {}; exec sleep 60", spawned.display())]);
        let server = std::thread::spawn(move || {
            while !spawned.exists() {
                std::thread::sleep(Duration::from_millis(5));
            }
            let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
            let (mut stream, _) = listener.accept().unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                stream.read_exact(&mut byte).unwrap();
                head.push(byte[0]);
            }
            stream
                .write_all(b"HTTP/1.1 101 Switching Protocols\r\n\r\n")
                .unwrap();
            let out = Mutex::new(stream.try_clone().unwrap());
            stream
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            let initialize = read_message(&mut stream, &out).unwrap().unwrap();
            assert!(
                initialize.contains(r#""method":"initialize""#),
                "{initialize}"
            );
            for line in [
                r#"{"id":0,"method":"item/tool/requestUserInput","params":{"threadId":"t-9","turnId":"u1","itemId":"i1","questions":[],"isBlocking":true}}"#,
                r#"{"id":1,"error":{"code":-32600,"message":"not logged in"}}"#,
            ] {
                stream
                    .write_all(&frame(0x1, line.as_bytes(), false))
                    .unwrap();
            }
            // Everything the client sends until the start has failed (its reader keeps the
            // connection open, so a read timeout ends the wait).
            stream
                .set_read_timeout(Some(Duration::from_millis(300)))
                .unwrap();
            let mut sent = Vec::new();
            while let Ok(Some(message)) = read_message(&mut stream, &out) {
                sent.push(message);
            }
            sent
        });
        let error = start(program, "cx", dir.to_str().unwrap(), &dir, &|| false)
            .err()
            .unwrap();
        assert_eq!(
            error.to_string(),
            r#"initialize: "codex error -32600"; codex asked for item/tool/requestUserInput during the start"#
        );
        assert_eq!(
            server.join().unwrap(),
            Vec::<String>::new(),
            "left unanswered"
        );
        assert!(
            turn_notes(&dir, "cx").is_empty(),
            "Live keeps no waiting note"
        );
        assert!(!socket_path(&dir, "cx").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Live names the request that has waited longest, whatever its id: request 9 arrived
    /// before request 10, so Live names 9's method until it's settled, then 10's.
    #[test]
    fn live_names_the_request_that_has_waited_longest() {
        let dir = folder("app-server-oldest-request");
        let mut events = turn_events(dir.clone(), "cx".into(), Arc::new(Shared::default()));
        events(
            kept(r#"{"id":9,"method":"item/commandExecution/requestApproval","params":{}}"#)
                .unwrap(),
        );
        events(
            kept(r#"{"id":10,"method":"item/fileChange/requestApproval","params":{}}"#).unwrap(),
        );
        assert_eq!(
            turn_notes(&dir, "cx"),
            [
                "waiting: item/commandExecution/requestApproval; answer it in Codex's terminal (Go to)"
            ]
        );
        events(
            kept(
                r#"{"method":"serverRequest/resolved","params":{"threadId":"t-9","requestId":9}}"#,
            )
            .unwrap(),
        );
        assert_eq!(
            turn_notes(&dir, "cx"),
            ["waiting: item/fileChange/requestApproval; answer it in Codex's terminal (Go to)"]
        );
        assert_eq!(state(&dir), "needs-input", "request 10 is still open");
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn state(dir: &Path) -> String {
        std::fs::read_to_string(dir.join("agent-cx"))
            .unwrap_or_default()
            .trim()
            .to_owned()
    }

    #[test]
    fn terminal_hooks_report_only_for_their_own_app_server_thread() {
        let dir = folder("app-server-terminal-hooks");
        let pid = std::process::id();
        let route = hook_route(&dir, pid).unwrap();
        let registration = route.registration.clone();
        let hook = UnixDatagram::bind(&route.socket).unwrap();
        crate::actions::write_atomic(&registration, "t-9\n").unwrap();
        let shared = Arc::new(Shared {
            hook: Some(route),
            ..Shared::default()
        });
        let mut events = turn_events(dir.clone(), "cx".into(), shared);
        let report =
            |id, state, starts_turn| report_hook(&dir, pid, id, state, starts_turn).unwrap();
        let (mut signal, mut reader) = UnixStream::pair().unwrap();
        let mut read_hook = |events: &mut _| {
            signal.write_all(b"X").unwrap();
            take_hooks(&hook, &reader, events).unwrap();
            reader.read_exact(&mut [0]).unwrap();
        };
        assert!(!report("other-thread", AgentState::Thinking, true));
        assert!(!report_hook(&dir, 0, "t-9", AgentState::Thinking, true).unwrap());
        assert!(!dir.join("agent-cx").exists());

        assert!(report("t-9", AgentState::Thinking, true));
        read_hook(&mut events);
        assert_eq!(state(&dir), "thinking");
        events(json!({"id": 42, "method": "item/tool/requestUserInput"}));
        assert!(report("t-9", AgentState::Thinking, false));
        read_hook(&mut events);
        assert_eq!(state(&dir), "needs-input");
        events(json!({"method": "serverRequest/resolved", "params": {"requestId": 42}}));
        assert_eq!(state(&dir), "thinking");

        events(json!({"id": 43, "method": "item/tool/requestUserInput"}));
        assert!(report("t-9", AgentState::Finished, false));
        read_hook(&mut events);
        assert_eq!(state(&dir), "needs-input");
        events(json!({"method": "serverRequest/resolved", "params": {"requestId": 43}}));
        assert_eq!(state(&dir), "finished");
        assert!(!dir.join("session-t-9").exists());
        events(json!({"method": "turn/completed", "params": {"turn": {"status": "interrupted"}}}));
        assert!(report("t-9", AgentState::Finished, false));
        read_hook(&mut events);
        assert_eq!(state(&dir), "idle");

        assert!(report("t-9", AgentState::Thinking, true));
        read_hook(&mut events);
        assert_eq!(state(&dir), "thinking");
        events(json!({"method": CLOSED}));
        assert!(!registration.exists());
        assert!(!report("t-9", AgentState::Finished, false));
        assert!(!dir.join("agent-cx").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// v7.9 ticket 153: each turn's duration and the thread's token total are kept (the
    /// numbers only) and shown; a number the turn didn't report is "?", never the last one's.
    /// Ticket 151's failed turn shows beside it; the connection closing clears both.
    #[test]
    fn a_turns_tokens_and_duration_are_kept_and_shown() {
        let dir = folder("app-server-tokens");
        let mut events = turn_events(dir.clone(), "cx".into(), Arc::new(Shared::default()));
        let turn = |method: &str, rest: &str| {
            kept(&format!(r#"{{"method":"{method}","params":{{"threadId":"t-9","turn":{{"id":"u1"{rest}}}}}}}"#)).unwrap()
        };
        let tokens = |total: i64| {
            kept(&format!(r#"{{"method":"thread/tokenUsage/updated","params":{{"threadId":"t-9","turnId":"u1","tokenUsage":{{"last":{{"totalTokens":5}},"total":{{"cachedInputTokens":8000,"inputTokens":9000,"outputTokens":25,"totalTokens":{total}}}}}}}}}"#)).unwrap()
        };
        assert!(turn_notes(&dir, "cx").is_empty());
        events(turn("turn/started", r#","status":"inProgress""#));
        events(tokens(9025));
        events(turn(
            "turn/completed",
            r#","status":"completed","durationMs":2100"#,
        ));
        assert_eq!(
            turn_notes(&dir, "cx"),
            ["last turn 2.1 s · thread 9025 tokens"]
        );
        events(turn("turn/started", r#","status":"inProgress""#));
        events(turn("turn/completed", r#","status":"interrupted""#));
        assert_eq!(turn_notes(&dir, "cx"), ["last turn ? s · thread ? tokens"]);
        events(turn("turn/started", r#","status":"inProgress""#));
        events(tokens(9100));
        events(turn(
            "turn/completed",
            r#","status":"failed","durationMs":400"#,
        ));
        assert_eq!(
            turn_notes(&dir, "cx"),
            [
                "last turn 0.4 s · thread 9100 tokens",
                "turn/completed: the turn failed"
            ]
        );
        events(json!({"method": CLOSED}));
        assert!(turn_notes(&dir, "cx").is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// v7.9 ticket 142: a prompt is a turn/start on the thread; turn/started gives thinking,
    /// turn/completed finished (completed) or idle (interrupted, failed); a second prompt
    /// while the turn runs is refused and sends nothing; an error reply names turn/start.
    #[test]
    fn a_prompt_is_a_turn_and_its_events_set_the_state() {
        let dir = folder("app-server-turn");
        let shared = Arc::new(Shared::default());
        let running = &shared.running;
        let mut events = turn_events(dir.clone(), "cx".into(), shared.clone());
        let (mut to, reply) =
            answers(r#"{"id":3,"result":{"turn":{"id":"u1","status":"inProgress"}}}"#);
        turn(
            &reply,
            &mut to,
            3,
            "t-9",
            &shared,
            "Fix the bug.",
            LIMIT,
            STARTED_GRACE,
        )
        .unwrap();
        let sent: Value = serde_json::from_slice(&to.0.lock().unwrap()).unwrap();
        assert_eq!(
            sent,
            json!({"id": 3, "method": "turn/start", "params": {"threadId": "t-9", "input": [{"type": "text", "text": "Fix the bug."}]}})
        );
        let mut second = Vec::new();
        let refused = turn(
            &recorded(&[]),
            &mut second,
            4,
            "t-9",
            &shared,
            "x",
            LIMIT,
            STARTED_GRACE,
        )
        .unwrap_err();
        assert_eq!(
            refused.to_string(),
            "turn/start: a turn is running; nothing was sent"
        );
        assert!(second.is_empty());

        let notice = |method: &str, status: &str| {
            kept(&format!(r#"{{"method":"{method}","params":{{"threadId":"t-9","turn":{{"id":"u1","status":"{status}"}}}}}}"#)).unwrap()
        };
        events(notice("turn/started", "inProgress"));
        assert_eq!(state(&dir), "thinking");
        assert!(running.load(Ordering::SeqCst));
        events(notice("turn/completed", "completed"));
        assert_eq!(state(&dir), "finished");
        assert!(!running.load(Ordering::SeqCst), "the next prompt may go");
        events(notice("turn/completed", "interrupted"));
        assert_eq!(state(&dir), "idle");
        assert!(!failed_path(&dir, "cx").exists());
        events(notice("turn/started", "inProgress"));
        events(notice("turn/completed", "failed"));
        assert_eq!(state(&dir), "idle");
        // Ticket 151: Live names the failed turn's stage until the next turn starts.
        assert!(failed_path(&dir, "cx").exists());
        events(notice("turn/completed", "interrupted"));
        assert!(
            failed_path(&dir, "cx").exists(),
            "only a turn/started clears it"
        );
        events(notice("turn/started", "inProgress"));
        assert!(!failed_path(&dir, "cx").exists());
        events(notice("turn/completed", "interrupted"));
        assert!(!running.load(Ordering::SeqCst), "the next prompt may go");

        // The filter keeps an error's code, never its text; a stale reply is skipped.
        let error = kept(r#"{"id":5,"error":{"code":-32600,"message":"quoting the thread"}}"#);
        let (mut to, error) = answers(&error.unwrap().to_string());
        stale(&to, r#"{"id":4,"result":{}}"#);
        let failed = turn(
            &error,
            &mut to,
            5,
            "t-9",
            &shared,
            "x",
            LIMIT,
            STARTED_GRACE,
        )
        .unwrap_err();
        assert_eq!(failed.to_string(), r#"turn/start: "codex error -32600""#);
        assert!(
            !running.load(Ordering::SeqCst),
            "a failed send doesn't block the next"
        );
        // No reply in time and no turn/started: running is cleared after the grace.
        let (_open, silent) = std::sync::mpsc::channel();
        let quick = Duration::from_millis(30);
        let failed = turn(
            &silent,
            &mut Vec::new(),
            6,
            "t-9",
            &shared,
            "x",
            quick,
            quick,
        )
        .unwrap_err();
        assert_eq!(failed.to_string(), "turn/start: no reply in 0.03 s");
        assert!(
            !running.load(Ordering::SeqCst),
            "a timed-out turn that never started doesn't block the next"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A turn/start that times out with no `turn/started` must not refuse every later prompt.
    #[test]
    fn a_timed_out_turn_start_without_started_lets_the_next_prompt_go() {
        let shared = Arc::new(Shared::default());
        let (_open, silent) = std::sync::mpsc::channel();
        let quick = Duration::from_millis(30);
        let failed = turn(
            &silent,
            &mut Vec::new(),
            6,
            "t-9",
            &shared,
            "x",
            quick,
            quick,
        )
        .unwrap_err();
        assert_eq!(failed.to_string(), "turn/start: no reply in 0.03 s");
        let (mut to, reply) = answers(r#"{"id":7,"result":{}}"#);
        turn(
            &reply,
            &mut to,
            7,
            "t-9",
            &shared,
            "again",
            LIMIT,
            STARTED_GRACE,
        )
        .expect("turn/start: a timed-out turn that never started cannot refuse every later prompt");
        let sent: Value = serde_json::from_slice(&to.0.lock().unwrap()).unwrap();
        assert_eq!(sent["method"], "turn/start");
        assert_eq!(sent["params"]["input"][0]["text"], "again");
    }

    /// A turn/start timeout after `turn/started` still refuses the next prompt until the turn ends.
    #[test]
    fn a_timed_out_turn_start_keeps_running_once_the_turn_started() {
        let dir = folder("app-server-timeout-started");
        let shared = Arc::new(Shared::default());
        let running = &shared.running;
        let started = shared.clone();
        let started_dir = dir.clone();
        let starter = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(10));
            let mut events = turn_events(started_dir, "cx".into(), started);
            events(
                kept(r#"{"method":"turn/started","params":{"threadId":"t-9","turn":{"id":"u1","status":"inProgress"}}}"#)
                    .unwrap(),
            );
        });
        let (_open, silent) = std::sync::mpsc::channel();
        let quick = Duration::from_millis(30);
        let grace = Duration::from_millis(200);
        let failed = turn(
            &silent,
            &mut Vec::new(),
            6,
            "t-9",
            &shared,
            "x",
            quick,
            grace,
        )
        .unwrap_err();
        starter.join().unwrap();
        assert_eq!(failed.to_string(), "turn/start: no reply in 0.03 s");
        assert!(running.load(Ordering::SeqCst));
        let mut second = Vec::new();
        let refused = turn(
            &recorded(&[]),
            &mut second,
            7,
            "t-9",
            &shared,
            "again",
            LIMIT,
            STARTED_GRACE,
        )
        .unwrap_err();
        assert_eq!(
            refused.to_string(),
            "turn/start: a turn is running; nothing was sent"
        );
        assert!(second.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A late reply to a timed-out turn/start must not fail the next prompt after that
    /// prompt was already sent.
    #[test]
    fn a_late_reply_during_the_next_prompt_is_skipped() {
        for late in [
            r#"{"id":6,"result":{"turn":{"id":"u1","status":"inProgress"}}}"#,
            r#"{"id":6,"error":{"code":-32600,"message":"late"}}"#,
        ] {
            let shared = Arc::new(Shared::default());
            let (tx, from) = std::sync::mpsc::channel();
            let quick = Duration::from_millis(40);
            let failed =
                turn(&from, &mut Vec::new(), 6, "t-9", &shared, "x", quick, quick).unwrap_err();
            assert_eq!(failed.to_string(), "turn/start: no reply in 0.04 s");

            let sent = Arc::new(Mutex::new(Vec::new()));
            struct Flag(Arc<Mutex<Vec<u8>>>);
            impl Write for Flag {
                fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                    self.0.lock().unwrap().extend_from_slice(bytes);
                    Ok(bytes.len())
                }
                fn flush(&mut self) -> io::Result<()> {
                    Ok(())
                }
            }
            let seen = sent.clone();
            let reply = tx.clone();
            let late = late.to_owned();
            let waiter = std::thread::spawn(move || {
                let since = Instant::now();
                while seen.lock().unwrap().is_empty() && since.elapsed() < Duration::from_secs(2) {
                    std::thread::sleep(Duration::from_millis(2));
                }
                reply.send(Ok(late)).unwrap();
                std::thread::sleep(Duration::from_millis(20));
                reply
                    .send(Ok(r#"{"id":7,"result":{}}"#.to_owned()))
                    .unwrap();
            });
            turn(
                &from,
                &mut Flag(sent),
                7,
                "t-9",
                &shared,
                "again",
                Duration::from_millis(500),
                STARTED_GRACE,
            )
            .unwrap_or_else(|e| {
                panic!("turn/start: a late reply to the timed-out prompt failed the next one: {e}")
            });
            waiter.join().unwrap();
        }
    }

    /// An old turn's completion must not clear `running` while a new prompt is pending.
    #[test]
    fn an_old_turns_completion_does_not_clear_a_pending_prompt() {
        let dir = folder("app-server-old-complete");
        let shared = Arc::new(Shared::default());
        let mut events = turn_events(dir.clone(), "cx".into(), shared.clone());
        events(
            kept(r#"{"method":"turn/started","params":{"threadId":"t-9","turn":{"id":"u1","status":"inProgress"}}}"#)
                .unwrap(),
        );
        events(
            kept(r#"{"method":"turn/completed","params":{"threadId":"t-9","turn":{"id":"u1","status":"completed"}}}"#)
                .unwrap(),
        );
        let (tx, from) = std::sync::mpsc::channel();
        let sent = Arc::new(Mutex::new(Vec::new()));
        struct Flag(Arc<Mutex<Vec<u8>>>);
        impl Write for Flag {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let seen = sent.clone();
        let reply = tx.clone();
        let waiter = std::thread::spawn(move || {
            let since = Instant::now();
            while seen.lock().unwrap().is_empty() && since.elapsed() < Duration::from_secs(2) {
                std::thread::sleep(Duration::from_millis(2));
            }
            std::thread::sleep(Duration::from_millis(30));
            reply
                .send(Ok(r#"{"id":7,"result":{}}"#.to_owned()))
                .unwrap();
        });
        let pending = shared.clone();
        let notify_dir = dir.clone();
        let notify = std::thread::spawn(move || {
            let since = Instant::now();
            while !pending.running.load(Ordering::SeqCst)
                && since.elapsed() < Duration::from_secs(2)
            {
                std::thread::sleep(Duration::from_millis(2));
            }
            std::thread::sleep(Duration::from_millis(10));
            let mut events = turn_events(notify_dir, "cx".into(), pending.clone());
            events(
                kept(r#"{"method":"turn/completed","params":{"threadId":"t-9","turn":{"id":"u1","status":"completed"}}}"#)
                    .unwrap(),
            );
            pending.running.load(Ordering::SeqCst)
        });
        turn(
            &from,
            &mut Flag(sent),
            7,
            "t-9",
            &shared,
            "again",
            Duration::from_millis(500),
            STARTED_GRACE,
        )
        .unwrap();
        waiter.join().unwrap();
        assert!(
            notify.join().unwrap(),
            "turn/completed: an old turn cleared running while the next prompt was pending"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A `turn/started` with a missing or invalid id still owns the agent after a timeout.
    #[test]
    fn a_started_turn_without_a_valid_id_keeps_running_after_timeout() {
        let dir = folder("app-server-started-no-id");
        let shared = Arc::new(Shared::default());
        let started = shared.clone();
        let started_dir = dir.clone();
        let starter = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(10));
            let mut events = turn_events(started_dir, "cx".into(), started);
            events(
                kept(r#"{"method":"turn/started","params":{"threadId":"t-9","turn":{"status":"inProgress"}}}"#)
                    .unwrap(),
            );
        });
        let (_open, silent) = std::sync::mpsc::channel();
        let failed = turn(
            &silent,
            &mut Vec::new(),
            6,
            "t-9",
            &shared,
            "x",
            Duration::from_millis(30),
            Duration::from_millis(200),
        )
        .unwrap_err();
        starter.join().unwrap();
        assert_eq!(failed.to_string(), "turn/start: no reply in 0.03 s");
        assert!(
            shared.running.load(Ordering::SeqCst),
            "turn/started: a start with no valid id still keeps the turn running"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A `turn/started` with no valid id must keep the id from the `turn/start` reply, so an
    /// old turn's completion cannot clear the current turn.
    #[test]
    fn a_started_turn_without_an_id_keeps_the_reply_id() {
        let dir = folder("app-server-keep-reply-id");
        let shared = Arc::new(Shared::default());
        let mut events = turn_events(dir.clone(), "cx".into(), shared.clone());
        let (mut to, reply) =
            answers(r#"{"id":3,"result":{"turn":{"id":"u2","status":"inProgress"}}}"#);
        turn(
            &reply,
            &mut to,
            3,
            "t-9",
            &shared,
            "go",
            LIMIT,
            STARTED_GRACE,
        )
        .unwrap();
        events(
            kept(r#"{"method":"turn/started","params":{"threadId":"t-9","turn":{"status":"inProgress"}}}"#)
                .unwrap(),
        );
        events(
            kept(r#"{"method":"turn/completed","params":{"threadId":"t-9","turn":{"id":"u1","status":"completed"}}}"#)
                .unwrap(),
        );
        assert!(
            shared.running.load(Ordering::SeqCst),
            "turn/completed: an old turn cleared running after a start with no id"
        );
        assert_eq!(shared.turn.lock().unwrap().as_deref(), Some("u2"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A successful `turn/start` reply with no turn id must still let that turn's completion
    /// clear `running`, even when `turn/started` never arrives.
    #[test]
    fn a_reply_without_a_turn_id_still_ends_on_completion() {
        let dir = folder("app-server-reply-no-id");
        let shared = Arc::new(Shared::default());
        let mut events = turn_events(dir.clone(), "cx".into(), shared.clone());
        let (mut to, reply) = answers(r#"{"id":3,"result":{}}"#);
        turn(
            &reply,
            &mut to,
            3,
            "t-9",
            &shared,
            "go",
            LIMIT,
            STARTED_GRACE,
        )
        .unwrap();
        events(
            kept(r#"{"method":"turn/completed","params":{"threadId":"t-9","turn":{"id":"u1","status":"completed"}}}"#)
                .unwrap(),
        );
        assert!(
            !shared.running.load(Ordering::SeqCst),
            "turn/completed: a reply with no turn id left the agent stuck running"
        );
        let (mut next, reply) = answers(r#"{"id":4,"result":{}}"#);
        turn(
            &reply,
            &mut next,
            4,
            "t-9",
            &shared,
            "again",
            LIMIT,
            STARTED_GRACE,
        )
        .expect("turn/start: a reply with no turn id cannot refuse the next prompt");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// While the current turn has no id, a completion from any earlier turn must not clear it.
    #[test]
    fn a_stale_completion_from_an_older_turn_does_not_clear_an_id_less_turn() {
        let dir = folder("app-server-stale-older");
        let shared = Arc::new(Shared::default());
        let mut events = turn_events(dir.clone(), "cx".into(), shared.clone());
        let notice = |method: &str, id: &str, status: &str| {
            kept(&format!(
                r#"{{"method":"{method}","params":{{"threadId":"t-9","turn":{{"id":"{id}","status":"{status}"}}}}}}"#
            ))
            .unwrap()
        };
        events(notice("turn/started", "u1", "inProgress"));
        events(notice("turn/completed", "u1", "completed"));
        events(notice("turn/started", "u2", "inProgress"));
        events(notice("turn/completed", "u2", "completed"));
        let (mut to, reply) = answers(r#"{"id":3,"result":{}}"#);
        turn(
            &reply,
            &mut to,
            3,
            "t-9",
            &shared,
            "go",
            LIMIT,
            STARTED_GRACE,
        )
        .unwrap();
        events(notice("turn/completed", "u1", "completed"));
        assert!(
            shared.running.load(Ordering::SeqCst),
            "turn/completed: a stale end from an older turn cleared the current id-less turn"
        );
        events(notice("turn/completed", "u3", "completed"));
        assert!(
            !shared.running.load(Ordering::SeqCst),
            "turn/completed: the current id-less turn's own end must clear running"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A completion that arrives before the caller processes an id-less turn/start reply
    /// must still end the turn once that reply lands.
    #[test]
    fn a_completion_before_an_id_less_reply_is_applied_when_the_reply_lands() {
        let dir = folder("app-server-complete-before-reply");
        let shared = Arc::new(Shared::default());
        let mut events = turn_events(dir.clone(), "cx".into(), shared.clone());
        let (tx, from) = std::sync::mpsc::channel();
        let sent = Arc::new(Mutex::new(Vec::new()));
        struct Flag(Arc<Mutex<Vec<u8>>>);
        impl Write for Flag {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let seen = sent.clone();
        let waiter = std::thread::spawn({
            let shared = shared.clone();
            move || {
                turn(
                    &from,
                    &mut Flag(seen),
                    3,
                    "t-9",
                    &shared,
                    "go",
                    LIMIT,
                    STARTED_GRACE,
                )
                .map_err(|e| e.to_string())
            }
        });
        let since = Instant::now();
        while sent.lock().unwrap().is_empty() && since.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(
            !sent.lock().unwrap().is_empty(),
            "turn/start: the prompt was not sent"
        );
        events(
            kept(r#"{"method":"turn/completed","params":{"threadId":"t-9","turn":{"id":"u1","status":"completed"}}}"#)
                .unwrap(),
        );
        tx.send(Ok(r#"{"id":3,"result":{}}"#.to_owned())).unwrap();
        waiter.join().unwrap().unwrap();
        assert!(
            !shared.running.load(Ordering::SeqCst),
            "turn/completed: a completion before the id-less reply left the agent stuck running"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A late turn/start reply discarded by the next prompt must still record its turn id.
    #[test]
    fn a_late_reply_records_its_turn_id_before_the_next_prompt() {
        let dir = folder("app-server-late-reply-id");
        let shared = Arc::new(Shared::default());
        let mut events = turn_events(dir.clone(), "cx".into(), shared.clone());
        let (tx, from) = std::sync::mpsc::channel();
        let failed = turn(
            &from,
            &mut Vec::new(),
            6,
            "t-9",
            &shared,
            "x",
            Duration::from_millis(30),
            Duration::from_millis(30),
        )
        .unwrap_err();
        assert_eq!(failed.to_string(), "turn/start: no reply in 0.03 s");
        tx.send(Ok(
            r#"{"id":6,"result":{"turn":{"id":"uA","status":"inProgress"}}}"#.to_owned(),
        ))
        .unwrap();
        let reply = tx.clone();
        let waiter = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            reply
                .send(Ok(r#"{"id":7,"result":{}}"#.to_owned()))
                .unwrap();
        });
        turn(
            &from,
            &mut Vec::new(),
            7,
            "t-9",
            &shared,
            "again",
            Duration::from_millis(500),
            STARTED_GRACE,
        )
        .unwrap();
        waiter.join().unwrap();
        events(
            kept(r#"{"method":"turn/completed","params":{"threadId":"t-9","turn":{"id":"uA","status":"completed"}}}"#)
                .unwrap(),
        );
        assert!(
            shared.running.load(Ordering::SeqCst),
            "turn/completed: a late reply's turn id was discarded and its end cleared the next turn"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A stale completion from a turn older than the remembered-id window must not clear an id-less turn.
    #[test]
    fn a_stale_completion_older_than_the_id_window_does_not_clear_an_id_less_turn() {
        let dir = folder("app-server-id-window");
        let shared = Arc::new(Shared::default());
        let mut events = turn_events(dir.clone(), "cx".into(), shared.clone());
        for n in 0..40 {
            let id = format!("t{n}");
            let (mut to, reply) = answers(&format!(
                r#"{{"id":{},"result":{{"turn":{{"id":"{id}","status":"inProgress"}}}}}}"#,
                n + 3
            ));
            turn(
                &reply,
                &mut to,
                n + 3,
                "t-9",
                &shared,
                "go",
                LIMIT,
                STARTED_GRACE,
            )
            .unwrap();
            events(
                kept(&format!(
                    r#"{{"method":"turn/started","params":{{"threadId":"t-9","turn":{{"id":"{id}","status":"inProgress"}}}}}}"#
                ))
                .unwrap(),
            );
            events(
                kept(&format!(
                    r#"{{"method":"turn/completed","params":{{"threadId":"t-9","turn":{{"id":"{id}","status":"completed"}}}}}}"#
                ))
                .unwrap(),
            );
        }
        let (mut to, reply) = answers(r#"{"id":50,"result":{}}"#);
        turn(
            &reply,
            &mut to,
            50,
            "t-9",
            &shared,
            "again",
            LIMIT,
            STARTED_GRACE,
        )
        .unwrap();
        events(
            kept(r#"{"method":"turn/completed","params":{"threadId":"t-9","turn":{"id":"t0","status":"completed"}}}"#)
                .unwrap(),
        );
        assert!(
            shared.running.load(Ordering::SeqCst),
            "turn/completed: an evicted old turn id cleared the current id-less turn"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A late turn/started with an unrecorded old id must not become the current id-less turn.
    #[test]
    fn a_late_start_with_an_unrecorded_old_id_does_not_bind_the_current_turn() {
        let dir = folder("app-server-late-start-id");
        let shared = Arc::new(Shared::default());
        let mut events = turn_events(dir.clone(), "cx".into(), shared.clone());
        let (_open, silent) = std::sync::mpsc::channel();
        let failed = turn(
            &silent,
            &mut Vec::new(),
            6,
            "t-9",
            &shared,
            "x",
            Duration::from_millis(30),
            Duration::from_millis(30),
        )
        .unwrap_err();
        assert_eq!(failed.to_string(), "turn/start: no reply in 0.03 s");
        let (mut to, reply) = answers(r#"{"id":7,"result":{}}"#);
        turn(
            &reply,
            &mut to,
            7,
            "t-9",
            &shared,
            "again",
            LIMIT,
            STARTED_GRACE,
        )
        .unwrap();
        events(
            kept(r#"{"method":"turn/started","params":{"threadId":"t-9","turn":{"id":"uOld","status":"inProgress"}}}"#)
                .unwrap(),
        );
        events(
            kept(r#"{"method":"turn/started","params":{"threadId":"t-9","turn":{"id":"uNow","status":"inProgress"}}}"#)
                .unwrap(),
        );
        events(
            kept(r#"{"method":"turn/completed","params":{"threadId":"t-9","turn":{"id":"uNow","status":"completed"}}}"#)
                .unwrap(),
        );
        assert!(
            !shared.running.load(Ordering::SeqCst),
            "turn/completed: a late old start bound the current turn and its own end was ignored"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// After a timed-out turn/start, a completion must still be able to clear running.
    #[test]
    fn a_completion_after_a_timed_out_reply_clears_running() {
        let dir = folder("app-server-timeout-complete");
        let shared = Arc::new(Shared::default());
        let mut events = turn_events(dir.clone(), "cx".into(), shared.clone());
        let started = shared.clone();
        let started_dir = dir.clone();
        let starter = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(10));
            let mut events = turn_events(started_dir, "cx".into(), started);
            events(
                kept(r#"{"method":"turn/started","params":{"threadId":"t-9","turn":{"id":"u1","status":"inProgress"}}}"#)
                    .unwrap(),
            );
        });
        let (_open, silent) = std::sync::mpsc::channel();
        let failed = turn(
            &silent,
            &mut Vec::new(),
            6,
            "t-9",
            &shared,
            "x",
            Duration::from_millis(30),
            Duration::from_millis(200),
        )
        .unwrap_err();
        starter.join().unwrap();
        assert_eq!(failed.to_string(), "turn/start: no reply in 0.03 s");
        events(
            kept(r#"{"method":"turn/completed","params":{"threadId":"t-9","turn":{"id":"u1","status":"completed"}}}"#)
                .unwrap(),
        );
        assert!(
            !shared.running.load(Ordering::SeqCst),
            "turn/completed: a completion after the timed-out reply left the agent stuck running"
        );
        assert!(!shared.awaiting_reply.load(Ordering::SeqCst));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// An id-less turn that ends on its completion must remember that id, so a duplicate
    /// cannot clear the next id-less turn.
    #[test]
    fn a_completion_without_a_start_is_remembered_for_the_next_id_less_turn() {
        let dir = folder("app-server-complete-no-start");
        let shared = Arc::new(Shared::default());
        let mut events = turn_events(dir.clone(), "cx".into(), shared.clone());
        let (mut to, reply) = answers(r#"{"id":3,"result":{}}"#);
        turn(
            &reply,
            &mut to,
            3,
            "t-9",
            &shared,
            "go",
            LIMIT,
            STARTED_GRACE,
        )
        .unwrap();
        events(
            kept(r#"{"method":"turn/completed","params":{"threadId":"t-9","turn":{"id":"u1","status":"completed"}}}"#)
                .unwrap(),
        );
        assert!(!shared.running.load(Ordering::SeqCst));
        let (mut next, reply) = answers(r#"{"id":4,"result":{}}"#);
        turn(
            &reply,
            &mut next,
            4,
            "t-9",
            &shared,
            "again",
            LIMIT,
            STARTED_GRACE,
        )
        .unwrap();
        events(
            kept(r#"{"method":"turn/completed","params":{"threadId":"t-9","turn":{"id":"u1","status":"completed"}}}"#)
                .unwrap(),
        );
        assert!(
            shared.running.load(Ordering::SeqCst),
            "turn/completed: a duplicate end cleared the next id-less turn"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A late reply queued before an old completion must be recorded before that completion runs.
    #[test]
    fn a_queued_late_reply_is_recorded_before_the_old_completion() {
        let dir = folder("app-server-reply-before-complete");
        let socket = socket_path(&dir, "cx");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                stream.read_exact(&mut byte).unwrap();
                head.push(byte[0]);
            }
            stream
                .write_all(b"HTTP/1.1 101 Switching Protocols\r\n\r\n")
                .unwrap();
            let out = Mutex::new(stream.try_clone().unwrap());
            read_message(&mut stream, &out).unwrap().unwrap(); // first turn/start, no reply
            let second = read_message(&mut stream, &out).unwrap().unwrap();
            let id = serde_json::from_str::<Value>(&second).unwrap()["id"].clone();
            let reply = json!({"id": id, "result": {}}).to_string();
            stream
                .write_all(&frame(0x1, reply.as_bytes(), false))
                .unwrap();
            go_rx.recv().unwrap();
            let late = r#"{"id":1,"result":{"turn":{"id":"uOld","status":"inProgress"}}}"#;
            stream
                .write_all(&frame(0x1, late.as_bytes(), false))
                .unwrap();
            let done = r#"{"method":"turn/completed","params":{"threadId":"t-9","turn":{"id":"uOld","status":"completed"}}}"#;
            stream
                .write_all(&frame(0x1, done.as_bytes(), false))
                .unwrap();
            done_tx.send(()).unwrap();
            stream
        });
        let shared = Arc::new(Shared::default());
        let events = turn_events(dir.clone(), "cx".into(), shared.clone());
        let (mut to, from) =
            connect_with_hook(&socket, LIMIT, None, Some(shared.clone()), events).unwrap();
        let failed = turn(
            &from,
            &mut to,
            1,
            "t-9",
            &shared,
            "x",
            Duration::from_millis(40),
            Duration::from_millis(20),
        )
        .unwrap_err();
        assert_eq!(failed.to_string(), "turn/start: no reply in 0.04 s");
        turn(
            &from,
            &mut to,
            2,
            "t-9",
            &shared,
            "again",
            LIMIT,
            STARTED_GRACE,
        )
        .unwrap();
        go_tx.send(()).unwrap();
        done_rx.recv().unwrap();
        let since = Instant::now();
        while shared.running.load(Ordering::SeqCst) && since.elapsed() < Duration::from_millis(300)
        {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            shared.running.load(Ordering::SeqCst),
            "turn/completed: an old completion ran before its queued reply was recorded"
        );
        drop(to);
        let _ = server.join();
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// An old completion whose id was never seen cannot be told from the current id-less
    /// turn's own completion. This pins that limit.
    #[test]
    fn an_unseen_completion_id_still_ends_an_id_less_turn() {
        let dir = folder("app-server-unseen-complete");
        let shared = Arc::new(Shared::default());
        let mut events = turn_events(dir.clone(), "cx".into(), shared.clone());
        let (_open, silent) = std::sync::mpsc::channel();
        let failed = turn(
            &silent,
            &mut Vec::new(),
            6,
            "t-9",
            &shared,
            "x",
            Duration::from_millis(30),
            Duration::from_millis(30),
        )
        .unwrap_err();
        assert_eq!(failed.to_string(), "turn/start: no reply in 0.03 s");
        let (mut to, reply) = answers(r#"{"id":7,"result":{}}"#);
        turn(
            &reply,
            &mut to,
            7,
            "t-9",
            &shared,
            "again",
            LIMIT,
            STARTED_GRACE,
        )
        .unwrap();
        // Limit: Codex does not say which prompt an unseen completion id belongs to. After a
        // timeout with no reply and no start, that id may be the old turn or the current one.
        // The current id-less turn treats it as its own end, because ignoring it would leave
        // the agent busy when the current reply and start also carried no id.
        events(
            kept(r#"{"method":"turn/completed","params":{"threadId":"t-9","turn":{"id":"uGhost","status":"completed"}}}"#)
                .unwrap(),
        );
        assert!(
            !shared.running.load(Ordering::SeqCst),
            "turn/completed: an unseen id is the only end an id-less turn can show"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// An old start and its completion must not clear the next id-less turn.
    #[test]
    fn an_old_start_and_its_completion_do_not_clear_the_next_id_less_turn() {
        let dir = folder("app-server-old-start-complete");
        let shared = Arc::new(Shared::default());
        let mut events = turn_events(dir.clone(), "cx".into(), shared.clone());
        let (_open, silent) = std::sync::mpsc::channel();
        let failed = turn(
            &silent,
            &mut Vec::new(),
            6,
            "t-9",
            &shared,
            "x",
            Duration::from_millis(30),
            Duration::from_millis(30),
        )
        .unwrap_err();
        assert_eq!(failed.to_string(), "turn/start: no reply in 0.03 s");
        let (mut to, reply) = answers(r#"{"id":7,"result":{}}"#);
        turn(
            &reply,
            &mut to,
            7,
            "t-9",
            &shared,
            "again",
            LIMIT,
            STARTED_GRACE,
        )
        .unwrap();
        events(
            kept(r#"{"method":"turn/started","params":{"threadId":"t-9","turn":{"id":"uOld","status":"inProgress"}}}"#)
                .unwrap(),
        );
        events(
            kept(r#"{"method":"turn/completed","params":{"threadId":"t-9","turn":{"id":"uOld","status":"completed"}}}"#)
                .unwrap(),
        );
        assert!(
            shared.running.load(Ordering::SeqCst),
            "turn/completed: an old start and its completion cleared the current id-less turn"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A late start after a timeout, while no prompt is in flight, still owns the agent.
    #[test]
    fn a_late_start_while_idle_keeps_the_agent_busy_until_it_ends() {
        let dir = folder("app-server-late-start-idle");
        let shared = Arc::new(Shared::default());
        let mut events = turn_events(dir.clone(), "cx".into(), shared.clone());
        let (_open, silent) = std::sync::mpsc::channel();
        let failed = turn(
            &silent,
            &mut Vec::new(),
            6,
            "t-9",
            &shared,
            "x",
            Duration::from_millis(30),
            Duration::from_millis(30),
        )
        .unwrap_err();
        assert_eq!(failed.to_string(), "turn/start: no reply in 0.03 s");
        events(
            kept(r#"{"method":"turn/started","params":{"threadId":"t-9","turn":{"id":"uOld","status":"inProgress"}}}"#)
                .unwrap(),
        );
        assert!(
            shared.running.load(Ordering::SeqCst),
            "turn/started: a late start while idle left the agent free"
        );
        let (mut to, reply) = answers(r#"{"id":7,"result":{}}"#);
        let refused = turn(
            &reply,
            &mut to,
            7,
            "t-9",
            &shared,
            "again",
            LIMIT,
            STARTED_GRACE,
        )
        .unwrap_err();
        assert_eq!(
            refused.to_string(),
            "turn/start: a turn is running; nothing was sent"
        );
        events(
            kept(r#"{"method":"turn/completed","params":{"threadId":"t-9","turn":{"id":"uOld","status":"completed"}}}"#)
                .unwrap(),
        );
        assert!(!shared.running.load(Ordering::SeqCst));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// After a timeout, one unseen start and its completion cannot be told from the current
    /// id-less turn's own start and completion. The chosen behavior keeps `running` set.
    #[test]
    fn one_unseen_start_and_its_completion_leave_an_id_less_turn_running() {
        let dir = folder("app-server-one-start-complete");
        let shared = Arc::new(Shared::default());
        let mut events = turn_events(dir.clone(), "cx".into(), shared.clone());
        let (_open, silent) = std::sync::mpsc::channel();
        let failed = turn(
            &silent,
            &mut Vec::new(),
            6,
            "t-9",
            &shared,
            "x",
            Duration::from_millis(30),
            Duration::from_millis(30),
        )
        .unwrap_err();
        assert_eq!(failed.to_string(), "turn/start: no reply in 0.03 s");
        let (mut to, reply) = answers(r#"{"id":7,"result":{}}"#);
        turn(
            &reply,
            &mut to,
            7,
            "t-9",
            &shared,
            "again",
            LIMIT,
            STARTED_GRACE,
        )
        .unwrap();
        events(
            kept(r#"{"method":"turn/started","params":{"threadId":"t-9","turn":{"id":"uNow","status":"inProgress"}}}"#)
                .unwrap(),
        );
        events(
            kept(r#"{"method":"turn/completed","params":{"threadId":"t-9","turn":{"id":"uNow","status":"completed"}}}"#)
                .unwrap(),
        );
        assert!(
            shared.running.load(Ordering::SeqCst),
            "turn/completed: the sole unseen start was treated as the current turn"
        );
        events(
            kept(r#"{"method":"turn/completed","params":{"threadId":"t-9","turn":{"id":"uEnd","status":"completed"}}}"#)
                .unwrap(),
        );
        assert!(
            !shared.running.load(Ordering::SeqCst),
            "turn/completed: a later unseen id must still be able to end the id-less turn"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A prompt on a session whose connection closed fails at turn/start, so Ensure agent
    /// restarts the server (ticket 150: a close frame while the process lives on).
    #[test]
    fn a_prompt_on_a_closed_session_fails_and_sends_nothing() {
        let dir = folder("app-server-closed-send");
        let sessions = Sessions::default();
        let child = Command::new("sleep").arg("60").spawn().unwrap();
        let (to, from) = answers(r#"{"id":5,"result":{}}"#);
        let session = stand_in(&dir, child, from, None, &to);
        let slot: Slot = Arc::new(Mutex::new(Some(session)));
        sessions.lock().unwrap().insert("cc".into(), slot);
        let failed = send_turn_in(&sessions, "cc", "x").unwrap_err();
        assert_eq!(failed.to_string(), "turn/start: cc isn't running");
        assert!(
            to.0.lock().unwrap().is_empty(),
            "turn/start: nothing was sent on a closed session"
        );
        let all = (sessions.into_inner().unwrap().into_iter())
            .filter_map(|(agent, slot)| Some((agent, slot.lock().unwrap().take()?)))
            .collect();
        stop(all, Duration::ZERO);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// v7.9 ticket 142: agent output (messages, deltas, commands) never passes the filter:
    /// not to a call's reply, not to the state file. Over the real socket path, with a
    /// stand-in server that sends a turn with agent text in it.
    #[test]
    fn agent_text_never_reaches_a_reply_or_a_state_file() {
        let secret = "SECRET-agent-said-this";
        let delta = format!(
            r#"{{"method":"item/agentMessage/delta","params":{{"threadId":"t-9","delta":"{secret}"}}}}"#
        );
        assert_eq!(
            kept(&delta).unwrap(),
            json!({"method": "item/agentMessage/delta", "params": {"threadId": "t-9"}})
        );
        assert_eq!(kept("not json"), None);

        let dir = folder("app-server-privacy");
        let socket = socket_path(&dir, "cx");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let lines = [
            format!(r#"{{"id":7,"result":{{"turn":{{"id":"u1","status":"inProgress","items":[{{"text":"{secret}"}}]}}}}}}"#),
            r#"{"method":"turn/started","params":{"threadId":"t-9","turn":{"id":"u1","status":"inProgress"}}}"#.into(),
            delta,
            format!(r#"{{"method":"item/completed","params":{{"threadId":"t-9","item":{{"type":"commandExecution","command":"{secret}","aggregatedOutput":"{secret}"}}}}}}"#),
            format!(r#"{{"method":"turn/completed","params":{{"threadId":"t-9","turn":{{"id":"u1","status":"completed","durationMs":2100,"items":[{{"text":"{secret}"}}]}}}}}}"#),
        ];
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                stream.read_exact(&mut byte).unwrap();
                head.push(byte[0]);
            }
            stream
                .write_all(b"HTTP/1.1 101 Switching Protocols\r\n\r\n")
                .unwrap();
            let out = Mutex::new(stream.try_clone().unwrap());
            read_message(&mut stream, &out).unwrap().unwrap(); // the turn/start
            for line in lines {
                stream
                    .write_all(&frame(0x1, line.as_bytes(), false))
                    .unwrap();
            }
            stream
        });
        let shared = Arc::new(Shared::default());
        let events = turn_events(dir.clone(), "cx".into(), shared.clone());
        let (mut to, from) = connect(&socket, LIMIT, events).unwrap();
        turn(
            &from,
            &mut to,
            7,
            "t-9",
            &shared,
            "go",
            LIMIT,
            STARTED_GRACE,
        )
        .unwrap();
        let _stream = server.join().unwrap();
        let since = Instant::now();
        while state(&dir) != "finished" && since.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(state(&dir), "finished");
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_file() {
                assert!(
                    !std::fs::read_to_string(&path).unwrap().contains(secret),
                    "{path:?}"
                );
            }
        }
        assert!(
            from.try_recv().is_err(),
            "notifications never reach the reply channel"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// v7.9 ticket 144: with a saved thread, the start resumes it (thread/resume with the saved
    /// id, nothing else); a failed resume names thread/resume and starts no new thread.
    #[test]
    fn a_saved_thread_is_resumed_never_replaced() {
        let dir = folder("app-server-resume");
        std::fs::write(thread_path(&dir, "cx"), "t-9\n").unwrap();
        let mut sent = Vec::new();
        let replies = recorded(&[
            r#"{"id":1,"result":{}}"#,
            r#"{"id":2,"result":{"thread":{"id":"t-9"}}}"#,
        ]);
        let id = start_thread("cx", "/w", &dir, &replies, &mut sent, LIMIT, &|| false).unwrap();
        assert_eq!(id, "t-9");
        let sent: Vec<Value> = String::from_utf8(sent)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let methods: Vec<_> = sent.iter().map(|m| m["method"].as_str().unwrap()).collect();
        assert_eq!(methods, ["initialize", "initialized", "thread/resume"]);
        assert_eq!(
            sent[2]["params"],
            json!({"threadId": "t-9", "cwd": "/w", "sandbox": "workspace-write", "approvalPolicy": "never", "excludeTurns": true})
        );

        let mut sent = Vec::new();
        let refused = recorded(&[
            r#"{"id":1,"result":{}}"#,
            r#"{"id":2,"error":{"code":-32600,"message":"no rollout"}}"#,
        ]);
        let error =
            start_thread("cx", "/w", &dir, &refused, &mut sent, LIMIT, &|| false).unwrap_err();
        assert_eq!(
            error.to_string(),
            format!(
                r#"thread/resume: "no rollout"; no new thread was started (to start one, delete {})"#,
                thread_path(&dir, "cx").display()
            )
        );
        assert!(!String::from_utf8(sent).unwrap().contains("thread/start"));
        assert_eq!(saved_thread(&dir, "cx").as_deref(), Some("t-9"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// v7.9 ticket 148: Pause or clear cancels a start waiting on initialize or thread/start,
    /// naming the stage, within a second; nothing is saved.
    #[test]
    fn a_cancel_ends_a_waiting_start_naming_its_stage() {
        let dir = folder("app-server-cancel");
        for (replies, stage) in [
            (vec![], "initialize"),
            (vec![r#"{"id":1,"result":{}}"#], "thread/start"),
        ] {
            let (talk, silent) = std::sync::mpsc::channel();
            for reply in replies {
                talk.send(Ok(reply.to_owned())).unwrap();
            }
            // A notification every 5 ms: the wait never times out, yet a cancel still ends it.
            let chatty = talk.clone();
            std::thread::spawn(move || {
                let note = r#"{"method":"thread/tokenUsage/updated","params":{}}"#;
                while chatty.send(Ok(note.to_owned())).is_ok() {
                    std::thread::sleep(Duration::from_millis(5));
                }
            });
            let since = Instant::now();
            let cancelled = || since.elapsed() > Duration::from_millis(50);
            let error = start_thread(
                "cx",
                "/w",
                &dir,
                &silent,
                &mut Vec::new(),
                LIMIT,
                &cancelled,
            )
            .unwrap_err();
            assert_eq!(error.to_string(), format!("{stage}: cancelled"));
            assert!(
                since.elapsed() < Duration::from_secs(1),
                "{:?}",
                since.elapsed()
            );
            assert!(!thread_path(&dir, "cx").exists(), "nothing saved");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// v7.9 ticket 149: no session is not running; a start or prompt holding the sessions
    /// gives "unknown" at once, never a wait.
    #[test]
    fn running_never_waits_on_a_start() {
        // Another test may hold the sessions for an instant: then None, never Some(true).
        assert_ne!(running("nobody-149"), Some(true));
        let held = SESSIONS.lock().unwrap();
        let since = Instant::now();
        assert_eq!(running("nobody-149"), None);
        assert!(since.elapsed() < Duration::from_millis(100));
        drop(held);
    }

    /// v7.9 ticket 144: the server closing the connection (it crashed or was stopped) ends the
    /// turn and leaves the agent not-running (no state file).
    #[test]
    fn a_closed_server_leaves_the_agent_not_running() {
        let dir = folder("app-server-closed");
        crate::status::write_in(&dir, "cx", crate::status::AgentState::Thinking).unwrap();
        std::fs::write(failed_path(&dir, "cx"), "failed\n").unwrap();
        let socket = socket_path(&dir, "cx");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                stream.read_exact(&mut byte).unwrap();
                head.push(byte[0]);
            }
            stream
                .write_all(b"HTTP/1.1 101 Switching Protocols\r\n\r\n")
                .unwrap();
        }); // the stream drops: the server is gone
        let shared = Arc::new(Shared::default());
        shared.running.store(true, Ordering::SeqCst);
        *shared.turn.lock().unwrap() = Some("u1".to_owned());
        let events = turn_events(dir.clone(), "cx".into(), shared.clone());
        let _connection = connect(&socket, LIMIT, events).unwrap();
        server.join().unwrap();
        let since = Instant::now();
        while !shared.closed.load(Ordering::SeqCst) && since.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            shared.closed.load(Ordering::SeqCst),
            "Ensure agent starts it again"
        );
        assert!(!dir.join("agent-cx").exists(), "not-running");
        assert!(
            !failed_path(&dir, "cx").exists(),
            "ticket 151: an old turn's failure goes with it"
        );
        assert!(!shared.running.load(Ordering::SeqCst));
        assert_eq!(*shared.turn.lock().unwrap(), None);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// v7.9 ticket 150: a server whose process lives on but sent a close frame (its socket
    /// still open) counts as not running, so Ensure agent restarts it.
    #[test]
    fn a_close_frame_leaves_a_live_server_not_running() {
        let dir = folder("app-server-close-frame");
        let socket = socket_path(&dir, "cx150");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let (go, close) = std::sync::mpsc::channel::<()>();
        let (done, hold) = std::sync::mpsc::channel::<()>();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                stream.read_exact(&mut byte).unwrap();
                head.push(byte[0]);
            }
            stream
                .write_all(b"HTTP/1.1 101 Switching Protocols\r\n\r\n")
                .unwrap();
            close.recv().unwrap();
            stream.write_all(&frame(0x8, &[], false)).unwrap();
            let _ = hold.recv(); // the socket stays open until the test ends
        });
        let shared = Arc::new(Shared::default());
        let events = turn_events(dir.clone(), "cx150".into(), shared.clone());
        let (to, from) = connect(&socket, LIMIT, events).unwrap();
        // Not in SESSIONS: any owner lock dropped by a parallel test empties it.
        let mut session = Session {
            child: Command::new("sleep").arg("60").spawn().unwrap(),
            thread: "t-9".into(),
            to: Box::new(to),
            from,
            next_id: 2,
            shared,
            dir: dir.clone(),
        };
        assert!(session.open(), "open before the close frame");
        go.send(()).unwrap();
        let since = Instant::now();
        while session.open() && since.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!session.open(), "a closed connection is not open");
        assert!(
            matches!(session.child.try_wait(), Ok(None)),
            "its process still runs"
        );
        let stopped = stop(BTreeMap::from([("cx150".into(), session)]), Duration::ZERO);
        assert_eq!(stopped, []);
        drop(done);
        server.join().unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// What a stand-in session wrote, readable after the session is gone; from [`answers`],
    /// each flush (a send) also queues its reply.
    #[derive(Clone, Default)]
    struct Sink(
        Arc<Mutex<Vec<u8>>>,
        Option<(std::sync::mpsc::Sender<io::Result<String>>, String)>,
    );
    impl Write for Sink {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            if let Some((tx, reply)) = &self.1 {
                let _ = tx.send(Ok(reply.clone()));
            }
            Ok(())
        }
    }
    /// A stand-in server that answers each send with `reply`, never before it: a reply queued
    /// before the send is drained as stale (ticket 185: a recorded reply raced its turn/start
    /// and failed "exited first"). The channel stays open while the sink lives.
    fn answers(reply: &str) -> (Sink, Receiver<io::Result<String>>) {
        let (tx, rx) = std::sync::mpsc::channel();
        (Sink(Arc::default(), Some((tx, reply.into()))), rx)
    }
    /// Queues `line` now, before any send: a stale reply.
    fn stale(sink: &Sink, line: &str) {
        sink.1.as_ref().unwrap().0.send(Ok(line.into())).unwrap();
    }
    /// A session on a stand-in child (never real Codex), its reader already done.
    fn stand_in(
        dir: &Path,
        child: Child,
        from: Receiver<io::Result<String>>,
        turn: Option<&str>,
        to: &Sink,
    ) -> Session {
        let shared = Arc::new(Shared::default());
        shared.closed.store(true, Ordering::SeqCst);
        shared.running.store(turn.is_some(), Ordering::SeqCst);
        *shared.turn.lock().unwrap() = turn.map(str::to_owned);
        Session {
            child,
            thread: "t-9".into(),
            to: Box::new(to.clone()),
            from,
            next_id: 4,
            shared,
            dir: dir.to_owned(),
        }
    }

    /// v7.9 ticket 144: quit during a turn sends turn/interrupt for it, then stops the child;
    /// the socket and state file go, the thread file stays. A child that ignores SIGTERM is
    /// killed after the limit; the waits are shared, not added up.
    #[test]
    fn stop_interrupts_the_turn_then_stops_the_child() {
        let dir = folder("app-server-stop");
        for agent in ["cx", "cy"] {
            std::fs::write(thread_path(&dir, agent), "t-9\n").unwrap();
            std::fs::write(socket_path(&dir, agent), "").unwrap();
            crate::status::write_in(&dir, agent, crate::status::AgentState::Thinking).unwrap();
        }
        let (sink, from) = answers(r#"{"id":5,"result":{}}"#);
        stale(&sink, r#"{"id":3,"result":{}}"#); // late turn/start reply
        let quiet = Command::new("sleep").arg("60").spawn().unwrap();
        // Ignores SIGTERM (as once seen for 10 s); ticket 214: says so with a marker file.
        let ready = dir.join("trap-set");
        let stubborn = Command::new("sh")
            .args(["-c", "trap '' TERM; : > \"$0\"; exec sleep 60"])
            .arg(&ready)
            .spawn()
            .unwrap();
        let set_by = Instant::now() + Duration::from_secs(5);
        while !ready.exists() {
            assert!(Instant::now() < set_by, "no SIGTERM trap in 5 s: {ready:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
        let cx = stand_in(&dir, quiet, from, Some("u1"), &sink);
        let cy = stand_in(&dir, stubborn, recorded(&[]), None, &Sink::default());
        let sessions = BTreeMap::from([("cx".to_owned(), cx), ("cy".to_owned(), cy)]);
        let since = Instant::now();
        let short = Duration::from_millis(300);
        let errors = stop(sessions, short);
        assert_eq!(errors, []);
        let took = since.elapsed();
        assert!(took >= short && took < Duration::from_secs(3), "{took:?}");
        let sent: Value = serde_json::from_slice(&sink.0.lock().unwrap()).unwrap();
        assert_eq!(
            sent,
            json!({"id": 5, "method": "turn/interrupt", "params": {"threadId": "t-9", "turnId": "u1"}})
        );
        for agent in ["cx", "cy"] {
            assert!(!socket_path(&dir, agent).exists(), "{agent}");
            assert!(
                !dir.join(format!("agent-{agent}")).exists(),
                "{agent} not-running"
            );
            assert_eq!(saved_thread(&dir, agent).as_deref(), Some("t-9"));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// v7.9 ticket 145: a server request sets needs-input and names its method on Live, and
    /// stays open: nothing is sent back and it never reaches a call's reply. Its command never
    /// passes the filter. serverRequest/resolved (the terminal answered it) settles it.
    #[test]
    fn a_waiting_request_shows_needs_input_and_stays_open() {
        let secret = "SECRET-rm-rf";
        let dir = folder("app-server-request");
        let socket = socket_path(&dir, "cx");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let lines = [
            r#"{"method":"turn/started","params":{"threadId":"t-9","turn":{"id":"u1","status":"inProgress"}}}"#.to_owned(),
            format!(r#"{{"id":0,"method":"item/commandExecution/requestApproval","params":{{"threadId":"t-9","turnId":"u1","command":"{secret}"}}}}"#),
        ];
        let (said, heard) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                stream.read_exact(&mut byte).unwrap();
                head.push(byte[0]);
            }
            stream
                .write_all(b"HTTP/1.1 101 Switching Protocols\r\n\r\n")
                .unwrap();
            for line in lines {
                stream
                    .write_all(&frame(0x1, line.as_bytes(), false))
                    .unwrap();
            }
            // Anything the client sends back while the request is open.
            let out = Mutex::new(stream.try_clone().unwrap());
            stream
                .set_read_timeout(Some(Duration::from_millis(300)))
                .unwrap();
            let _ = said.send(read_message(&mut stream, &out).ok().flatten());
            stream
        });
        let shared = Arc::new(Shared::default());
        let mut events = turn_events(dir.clone(), "cx".into(), shared.clone());
        let (_to, from) = connect(
            &socket,
            LIMIT,
            turn_events(dir.clone(), "cx".into(), shared.clone()),
        )
        .unwrap();
        let since = Instant::now();
        while state(&dir) != "needs-input" && since.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(state(&dir), "needs-input");
        assert_eq!(
            turn_notes(&dir, "cx"),
            [
                "waiting: item/commandExecution/requestApproval; answer it in Codex's terminal (Go to)"
            ]
        );
        assert_eq!(heard.recv().unwrap(), None, "nothing is sent back");
        let _stream = server.join().unwrap();
        assert!(
            from.try_recv().is_err(),
            "a request never reaches a call's reply"
        );
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_file() {
                assert!(
                    !std::fs::read_to_string(&path).unwrap().contains(secret),
                    "{path:?}"
                );
            }
        }
        // Another request's answer settles nothing; this one's does.
        let resolved = |id: u32| {
            kept(&format!(r#"{{"method":"serverRequest/resolved","params":{{"threadId":"t-9","requestId":{id}}}}}"#)).unwrap()
        };
        shared.running.store(true, Ordering::SeqCst); // the turn VibeConsole sent
        events(kept(r#"{"id":2,"method":"item/fileChange/requestApproval","params":{}}"#).unwrap());
        events(resolved(9));
        assert_eq!(state(&dir), "needs-input");
        events(resolved(2));
        assert_eq!(state(&dir), "needs-input", "request 0 is still open");
        assert_eq!(
            turn_notes(&dir, "cx"),
            [
                "waiting: item/commandExecution/requestApproval; answer it in Codex's terminal (Go to)"
            ]
        );
        events(resolved(0));
        assert_eq!(state(&dir), "thinking");
        assert!(turn_notes(&dir, "cx").is_empty());
        // Settled with no turn running: idle, never a thinking nothing clears.
        shared.running.store(false, Ordering::SeqCst);
        events(kept(r#"{"id":4,"method":"item/tool/requestUserInput","params":{}}"#).unwrap());
        events(resolved(4));
        assert_eq!(state(&dir), "idle");
        // A method name that isn't a plain name is never shown as it came.
        events(kept(r#"{"id":1,"method":"x\u001b[2J; rm","params":{}}"#).unwrap());
        assert_eq!(state(&dir), "needs-input");
        assert_eq!(
            turn_notes(&dir, "cx"),
            ["waiting: a server request; answer it in Codex's terminal (Go to)"]
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// v7.9 ticket 145: a request still open at stop is answered `cancel` (an approval's
    /// decision; ticket 316: a question no answers; any other request an error), before the
    /// turn's interrupt, and Live says so until the next turn starts. No reply ever carries
    /// accept.
    #[test]
    fn an_open_request_is_answered_cancel_at_stop() {
        let dir = folder("app-server-cancel-request");
        let (sink, from) = answers(r#"{"id":5,"result":{}}"#);
        let child = Command::new("sleep").arg("60").spawn().unwrap();
        let cx = stand_in(&dir, child, from, Some("u1"), &sink);
        cx.shared.pending.lock().unwrap().insert(
            "0".into(),
            (json!(0), "item/commandExecution/requestApproval".into()),
        );
        let errors = stop(
            BTreeMap::from([("cx".to_owned(), cx)]),
            Duration::from_millis(300),
        );
        assert_eq!(errors, []);
        let bytes = sink.0.lock().unwrap().clone();
        let sent: Vec<Value> = serde_json::Deserializer::from_slice(&bytes)
            .into_iter::<Value>()
            .map(|v| v.unwrap())
            .collect();
        assert_eq!(
            sent,
            [
                json!({"id": 0, "result": {"decision": "cancel"}}),
                json!({"id": 5, "method": "turn/interrupt", "params": {"threadId": "t-9", "turnId": "u1"}}),
            ]
        );
        assert!(!String::from_utf8_lossy(&bytes).contains("accept"));
        assert_eq!(
            turn_notes(&dir, "cx"),
            ["item/commandExecution/requestApproval: VibeConsole answered cancel at stop"]
        );
        let mut events = turn_events(dir.clone(), "cx".into(), Arc::new(Shared::default()));
        events(
            kept(r#"{"method":"turn/started","params":{"threadId":"t-9","turn":{"id":"u2"}}}"#)
                .unwrap(),
        );
        assert!(turn_notes(&dir, "cx").is_empty());

        // Ticket 316: a question gets Codex's own no-answer reply (ToolRequestUserInputResponse
        // with no answers, as its TUI sends when one times out), only when the turn's interrupt
        // follows; with no turn id yet, or any other request, an error reply, never a decision.
        let error =
            json!({"id": 3, "error": {"code": -32000, "message": "cancelled by VibeConsole"}});
        let interrupt = json!({"id": 5, "method": "turn/interrupt", "params": {"threadId": "t-9", "turnId": "u1"}});
        for (method, turn, replies) in [
            (
                "item/tool/requestUserInput",
                Some("u1"),
                vec![
                    json!({"id": 3, "result": {"answers": {}}}),
                    interrupt.clone(),
                ],
            ),
            ("item/tool/requestUserInput", None, vec![error.clone()]),
            ("mcpServer/elicitation/request", None, vec![error.clone()]),
        ] {
            let (sink, from) = answers(r#"{"id":5,"result":{}}"#);
            let child = Command::new("sleep").arg("60").spawn().unwrap();
            let cx = stand_in(&dir, child, from, turn, &sink);
            (cx.shared.pending.lock().unwrap()).insert("3".into(), (json!(3), method.into()));
            stop(
                BTreeMap::from([("cx".to_owned(), cx)]),
                Duration::from_millis(300),
            );
            let bytes = sink.0.lock().unwrap().clone();
            let sent: Vec<Value> = serde_json::Deserializer::from_slice(&bytes)
                .into_iter::<Value>()
                .map(|v| v.unwrap())
                .collect();
            assert_eq!(sent, replies, "{method} {turn:?}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// v7.9 ticket 218: two agents whose readers both lag share one reader wait, not one
    /// each; each still loses its socket and state file and keeps its thread file.
    #[test]
    fn lagging_readers_share_one_wait() {
        let dir = folder("app-server-readers");
        let mut sessions = BTreeMap::new();
        for agent in ["ra", "rb"] {
            std::fs::write(thread_path(&dir, agent), "t-9\n").unwrap();
            std::fs::write(socket_path(&dir, agent), "").unwrap();
            crate::status::write_in(&dir, agent, crate::status::AgentState::Idle).unwrap();
            let child = Command::new("sleep").arg("60").spawn().unwrap();
            let s = stand_in(&dir, child, recorded(&[]), None, &Sink::default());
            s.shared.closed.store(false, Ordering::SeqCst); // its reader never ends
            sessions.insert(agent.to_owned(), s);
        }
        let since = Instant::now();
        assert_eq!(stop(sessions, Duration::ZERO), []);
        let took = since.elapsed();
        assert!(took >= READER_WAIT && took < 2 * READER_WAIT, "{took:?}");
        // Quit's note ("up to N s") is this constant: 5 + 30 + 2.
        assert_eq!(STOP_WORST_CASE, Duration::from_secs(37));
        for agent in ["ra", "rb"] {
            assert!(!socket_path(&dir, agent).exists(), "{agent}");
            assert!(!dir.join(format!("agent-{agent}")).exists(), "{agent}");
            assert_eq!(saved_thread(&dir, agent).as_deref(), Some("t-9"));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// v7.9 ticket 152: while agent A's turn/start waits on a silent stand-in, a prompt for
    /// agent B goes at once; A's still completes when its reply comes.
    #[test]
    fn a_slow_agent_never_holds_up_another() {
        let dir = folder("app-server-per-agent");
        // Its own sessions: any owner lock dropped by a parallel test empties the global ones.
        let sessions = Sessions::default();
        let sleep = || Command::new("sleep").arg("60").spawn().unwrap();
        let (reply_a, from_a) = std::sync::mpsc::channel();
        let to_a = Sink::default();
        let a = stand_in(&dir, sleep(), from_a, None, &to_a);
        let (to_b, from_b) = answers(r#"{"id":5,"result":{}}"#);
        let b = stand_in(&dir, sleep(), from_b, None, &to_b);
        for (agent, session) in [("ca", a), ("cb", b)] {
            // stand_in marks the reader done; a prompt needs an open session.
            session.shared.closed.store(false, Ordering::SeqCst);
            let slot: Slot = Arc::new(Mutex::new(Some(session)));
            sessions.lock().unwrap().insert(agent.into(), slot);
        }
        std::thread::scope(|scope| {
            let slow =
                scope.spawn(|| send_turn_in(&sessions, "ca", "x").map_err(|e| e.to_string()));
            // A sent (so its reply can't be drained as stale), holding its session.
            while to_a.0.lock().unwrap().is_empty() && !slow.is_finished() {
                std::thread::sleep(Duration::from_millis(5));
            }
            let since = Instant::now();
            send_turn_in(&sessions, "cb", "y").unwrap();
            assert!(
                since.elapsed() < Duration::from_secs(1),
                "{:?}",
                since.elapsed()
            );
            assert!(!slow.is_finished(), "A still waits for its reply");
            reply_a
                .send(Ok(r#"{"id":5,"result":{}}"#.to_owned()))
                .unwrap();
            slow.join().unwrap().unwrap();
        });
        let all = (sessions.into_inner().unwrap().into_iter())
            .filter_map(|(agent, slot)| Some((agent, slot.lock().unwrap().take()?)))
            .collect();
        stop(all, Duration::ZERO); // cleanup: neither turn reported started, so none interrupted
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// v7.9 ticket 144, as a user quits: the owner lock's release stops the app-servers this
    /// copy started (here a stand-in child) and leaves the thread for the next start.
    #[test]
    fn releasing_the_owner_lock_stops_the_app_servers() {
        let dir = folder("app-server-owner");
        std::fs::write(thread_path(&dir, "cz"), "t-9\n").unwrap();
        std::fs::write(socket_path(&dir, "cz"), "").unwrap();
        crate::status::write_in(&dir, "cz", crate::status::AgentState::Idle).unwrap();
        let child = Command::new("sleep").arg("60").spawn().unwrap();
        let pid = child.id();
        let session = stand_in(&dir, child, recorded(&[]), None, &Sink::default());
        let lock = dir.join("owner.lock");
        let name = format!("vibeconsole-test-owner-app-server-{}", std::process::id());
        let owner = crate::owner::Owner::at_named(&lock, &name, "terminal session").unwrap();
        let slot: Slot = Arc::new(Mutex::new(Some(session)));
        SESSIONS.lock().unwrap().insert("cz".into(), slot.clone());
        drop(owner);
        assert!(slot.lock().unwrap().is_none());
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        assert!(stat.is_empty(), "the stand-in child was reaped: {stat}");
        assert!(!socket_path(&dir, "cz").exists());
        assert!(!dir.join("agent-cz").exists(), "not-running");
        assert_eq!(saved_thread(&dir, "cz").as_deref(), Some("t-9"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}

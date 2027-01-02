//! v9 ticket 22: agents in Rex. Each agent is one Rex session, `vibe-<window>`, driven by Rex's
//! own command on this computer (recorded from 1.0.1 in `testdata/rex-agent.json`). After its
//! server restarts, Rex brings a session back with a plain shell where the agent was, and a
//! prompt typed there would run as commands: only a terminal whose program carries our mark is
//! an agent. Rex keeps what `--env` sets for that shell too, so the mark is set by `env`.
use crate::Result;
use crate::actions::strings;
use crate::mappings::Host;
use crate::status::{Report, signal_of};
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::BufRead;
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, PoisonError, mpsc};
use std::time::{Duration, Instant};

const LABEL: &str = "vibe-";
const MARK: &str = "VIBECONSOLE_REX";
const TERMINAL: &str = "com.superlogical.terminal";
pub const NO_REX: &str =
    "Rex isn't installed; its docs (superlogical.com/rex/docs/installation) say how";
pub const NO_ZREX: &str = "zrex isn't installed; Go to needs it (github.com/sirn/zrex)";
const NO_SERVER: &str = "no Rex server is running";
/// Its terminal is gone, or no longer the agent's.
pub(crate) const ENDED: &str = "it ended, or another program is in its terminal now";
pub(crate) const NOT_RUNNING: &str = "it isn't running in Rex; a prompt starts it";
/// One call takes 0.03 s; starting Rex's server takes longer.
const LIMIT: Duration = Duration::from_secs(10);

/// One `rex` call, each argument one argument.
pub(crate) type Run<'a> = &'a mut dyn FnMut(&[String]) -> Result<String>;
/// Whether the program with this id was started as the agent of this window; None: it can't be read.
pub(crate) type Ours<'a> = &'a dyn Fn(u32, &str) -> Option<bool>;

pub fn is(host: Host) -> bool {
    host == Host::Rex
}
/// Where a new agent lives: in Rex when it is installed.
pub fn new_agents() -> Host {
    match crate::installed("rex") {
        Some(_) => Host::Rex,
        None => Host::default(),
    }
}
pub(crate) fn run(args: &[String], cancelled: &dyn Fn() -> bool) -> Result<String> {
    let data = crate::actions::dispatch_bytes(command(args)?, args, &cancelled, 80 << 20, LIMIT)?;
    Ok(String::from_utf8_lossy(&data).trim_end().to_owned())
}
fn command(args: &[String]) -> Result<Command> {
    let program = crate::installed("rex").ok_or(NO_REX)?;
    // Only `new` may start Rex's server, which must outlive the login service.
    let starts = args.first().is_some_and(|a| a == "new") && crate::system::desktop::in_unit();
    let mut command = crate::system::desktop::scoped(&program, starts);
    // The agent's folder is on this computer, so its server is too.
    command.env_remove("REX_SERVER");
    // A server gives what it was started with to every shell: started from an agent's own
    // terminal, it would pass that agent's mark on.
    command
        .env_remove(MARK)
        .env_remove(crate::status::AGENT_ENV);
    Ok(command)
}
pub(crate) fn ours(pid: u32, window: &str) -> Option<bool> {
    marked(&crate::system::process::environment(pid), window)
}
fn marked(set: &[Vec<u8>], window: &str) -> Option<bool> {
    let mark = format!("{MARK}={window}");
    // Rex sets some for every program, so none at all is one of another account, or just ended.
    set.iter()
        .any(|v| !v.is_empty())
        .then(|| set.iter().any(|v| v == mark.as_bytes()))
}
fn ask(run: Run, args: &[&str]) -> Result<Value> {
    let mut all = strings(args);
    all.insert(args.len().min(1), "--autostart=false".into());
    let text = run(&all)?;
    serde_json::from_str(&text).map_err(|e| format!("rex {}: not JSON: {e}", args[0]).into())
}
/// An id Rex gave (`block:<uuid>`), safe as an argument.
fn id(value: &Value) -> Option<String> {
    (value.as_str())
        .filter(|id| crate::t3::valid_thread(id))
        .map(str::to_owned)
}
fn window(label: &Value) -> Option<String> {
    Some(label.as_str()?.strip_prefix(LABEL)?.to_owned())
}

/// Our sessions in Rex.
#[derive(Clone, Debug, Default)]
pub(crate) struct Rows(BTreeMap<String, Session>);
#[derive(Clone, Debug, Default)]
struct Session {
    window: String,
    blocks: BTreeMap<String, Block>,
}
#[derive(Clone, Debug, Default)]
enum Block {
    /// Our agent, with its status records by their id.
    Agent(BTreeMap<String, Report>),
    #[default]
    Other,
    /// Whether it is our agent can't be told, and why.
    Unsure(String),
}
/// An agent's own terminal.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Place {
    session: String,
    block: String,
    /// Nothing else is in its session.
    alone: bool,
}
impl Rows {
    /// Asks Rex for the sessions of `only`, or of every agent.
    fn ask(run: Run, ours: Ours, only: Option<&str>) -> Result<Self> {
        let listed = match ask(run, &["ls", "--json"]) {
            Err(e) if e.to_string().contains(NO_SERVER) => return Ok(Self::default()),
            listed => listed?,
        };
        let mut rows = Self::default();
        for session in listed["sessions"].as_array().ok_or("rex ls: no sessions")? {
            let (Some(sid), Some(window)) = (id(&session["session_id"]), window(&session["label"]))
            else {
                continue;
            };
            if only.is_some_and(|only| only != window) {
                continue;
            }
            let mut blocks = BTreeMap::new();
            let listed = match ask(run, &["block", "ls", "-s", &sid, "--json"]) {
                Err(e) if gone(&e) => continue,
                listed => listed?,
            };
            for block in listed["blocks"]
                .as_array()
                .ok_or("rex block ls: no blocks")?
            {
                let bid = id(&block["block_id"]).ok_or("rex block ls: no valid block id")?;
                let asked = match block["creator_name"] == TERMINAL {
                    false => Ok(false),
                    true => is_agent(run, ours, &bid, &window),
                };
                let status = ["block", "call", "-b", &bid, "program_status"];
                let block = match asked {
                    Ok(false) => Ok(Block::Other),
                    Ok(true) => ask(run, &status).map(|said| Block::Agent(records(&said))),
                    Err(e) => Err(e),
                };
                let block = match block {
                    Err(e) if gone(&e) => continue,
                    block => block.unwrap_or_else(|e| Block::Unsure(e.to_string())),
                };
                blocks.insert(bid, block);
            }
            rows.0.insert(sid, Session { window, blocks });
        }
        Ok(rows)
    }
    /// One line of `rex events --all --json`. `agent` tells whether a terminal is our agent's.
    pub(crate) fn hear(
        &mut self,
        event: &Value,
        agent: &mut dyn FnMut(&str, &str) -> Result<bool>,
    ) {
        let said = &event["payload"];
        if event["type"] == "session_created" {
            let session = &said["session"];
            if let (Some(sid), Some(window)) =
                (id(&session["session_id"]), window(&session["label"]))
            {
                let session = self.0.entry(sid).or_default();
                session.window = window;
            }
            return;
        }
        let Some(sid) = said["session_id"].as_str() else {
            return;
        };
        if event["type"] == "session_destroyed" {
            self.0.remove(sid);
            return;
        }
        let said = &said["event"];
        let of = &said["payload"];
        if said["type"] == "session_label_changed" {
            match (window(&of["label"]), id(&event["payload"]["session_id"])) {
                (Some(window), Some(sid)) => self.0.entry(sid).or_default().window = window,
                _ => drop(self.0.remove(sid)),
            }
            return;
        }
        let (Some(session), Some(bid)) = (self.0.get_mut(sid), id(&of["block_id"])) else {
            return;
        };
        if said["type"] == "block_closed" {
            session.blocks.remove(&bid);
            return;
        }
        if said["type"] != "block_event" || of["creator_name"] != TERMINAL {
            return;
        }
        let (name, of) = (of["name"].as_str().unwrap_or_default(), &of["payload"]);
        if name == "child_exited" {
            session.blocks.remove(&bid);
            return;
        }
        if !matches!(
            name,
            "process_changed" | "program_status_changed" | "program_status_removed"
        ) {
            return;
        }
        let block = session.blocks.entry(bid.clone()).or_default();
        // Its first program is the login shell that starts the agent: asked again until it is.
        if !matches!(block, Block::Agent(_)) {
            *block = match agent(&bid, &session.window) {
                Ok(true) => Block::Agent(BTreeMap::new()),
                Ok(false) => Block::Other,
                Err(e) => Block::Unsure(e.to_string()),
            };
        }
        let Block::Agent(records) = block else {
            return;
        };
        if name == "program_status_changed" {
            let key = of["id"].as_str().unwrap_or_default();
            match record(&of["record"]) {
                Some(report) => drop(records.insert(key.into(), report)),
                None => drop(records.remove(key)),
            }
        } else if name == "program_status_removed" {
            for key in of["ids"].as_array().into_iter().flatten() {
                records.remove(key.as_str().unwrap_or_default());
            }
        }
    }
    fn agents<'a>(
        &'a self,
        window: &'a str,
    ) -> impl Iterator<
        Item = (
            &'a String,
            &'a Session,
            &'a String,
            &'a BTreeMap<String, Report>,
        ),
    > {
        (self.0.iter())
            .filter(move |(_, session)| session.window == window)
            .flat_map(|(sid, session)| {
                (session.blocks.iter()).filter_map(move |(bid, block)| match block {
                    Block::Agent(records) => Some((sid, session, bid, records)),
                    _ => None,
                })
            })
    }
    /// Why it can't be told whether the agent runs, when none was found.
    fn unsure(&self, window: &str) -> Option<&str> {
        let sessions = self.0.values().filter(|s| s.window == window);
        sessions
            .flat_map(|s| s.blocks.values())
            .find_map(|block| match block {
                Block::Unsure(why) => Some(why.as_str()),
                _ => None,
            })
    }
    fn place(&self, window: &str) -> Result<Option<Place>> {
        let mut found = self.agents(window).map(|(sid, session, bid, _)| Place {
            session: sid.clone(),
            block: bid.clone(),
            alone: session.blocks.len() == 1,
        });
        let first = found.next();
        match found.next() {
            None if first.is_none() => match self.unsure(window) {
                Some(why) => Err(why.into()),
                None => Ok(None),
            },
            None => Ok(first),
            Some(_) => {
                Err(format!("two agents run in sessions {LABEL}{window}; close one in Rex").into())
            }
        }
    }
    /// What the agent's own status signal says; the outer None: it isn't running. A part of it
    /// that waits for the user counts before its own state, which may go on.
    pub(crate) fn state(&self, window: &str) -> Option<Option<Report>> {
        let (.., records) = self.agents(window).next()?;
        let waits = (records.values().filter(|r| r.state.asks())).max_by_key(|r| r.at);
        let newest = || records.values().max_by_key(|r| r.at);
        Some(waits.or_else(|| records.get("")).or_else(newest).cloned())
    }
}
/// It ended between two calls.
fn gone(error: &impl ToString) -> bool {
    error.to_string().contains("not found")
}
fn is_agent(run: Run, ours: Ours, block: &str, window: &str) -> Result<bool> {
    let process = ask(run, &["block", "call", "-b", block, "process"])?;
    let pid = process["child"]["pid"].as_u64();
    let Some(pid) = pid.and_then(|pid| u32::try_from(pid).ok()) else {
        return Ok(false);
    };
    ours(pid, window).ok_or_else(|| {
        format!("the program in Rex's session {LABEL}{window} can't be read, so whether it is the agent can't be told").into()
    })
}
fn records(reply: &Value) -> BTreeMap<String, Report> {
    (reply["records"].as_array().into_iter().flatten())
        .filter_map(|r| Some((r["id"].as_str().unwrap_or_default().to_owned(), record(r)?)))
        .collect()
}
fn record(said: &Value) -> Option<Report> {
    let at = crate::status::rfc3339(said["updated_at"].as_str()?)?;
    signal_of(&said["state"], &said["kind"], &said["msg"], at)
}

/// v9 ticket 191: the window whose agent this process's own terminal, `block`, is, by the mark its
/// first process was started with. None: `block` is another terminal's, for that isn't `leader`.
pub(crate) fn own(
    block: &str,
    leader: u32,
    started_with: &dyn Fn(u32) -> Vec<Vec<u8>>,
    run: Run,
) -> Result<Option<String>> {
    let block = id(&block.into()).ok_or("its terminal in Rex has no usable ID")?;
    let process = ask(run, &["block", "call", "-b", &block, "process"])?;
    if process["child"]["pid"] != leader {
        return Ok(None);
    }
    let mark = format!("{MARK}=");
    let window = (started_with(leader).iter())
        .find_map(|v| std::str::from_utf8(v).ok()?.strip_prefix(&mark).map(str::to_owned))
        .ok_or("VibeConsole reaches only what it started in Rex, and it didn't start this; add an agent in 3 Agents and start it from there")?;
    let ours: Ours = &|pid, window| marked(&started_with(pid), window);
    match Rows::ask(run, ours, Some(&window))?.place(&window)? {
        Some(place) if place.block == block => Ok(Some(window)),
        _ => Err(format!(
            "it is no longer in the session {LABEL}{window} VibeConsole started it in"
        )
        .into()),
    }
}
fn find(window: &str, run: Run, ours: Ours) -> Result<Place> {
    Ok((Rows::ask(run, ours, Some(window))?.place(window)?).ok_or(NOT_RUNNING)?)
}
/// The agent's terminal, started in `folder` with `env` (`NAME=value`) when it isn't there, and
/// whether this call started it. `started` waits for a new agent.
pub(crate) fn reach(
    agent: &crate::mappings::Agent,
    folder: Option<&str>,
    env: &[String],
    run: Run,
    ours: Ours,
    started: &mut dyn FnMut() -> Result<()>,
) -> Result<(Place, bool)> {
    let window = &agent.window;
    let rows = Rows::ask(run, ours, Some(window))?;
    if let Some(place) = rows.place(window)? {
        return Ok((place, false));
    }
    if let Some(folder) = folder.filter(|f| !std::path::Path::new(f).is_dir()) {
        let fix = "fix it in Settings or Agents";
        return Err(format!("agent directory {folder} is missing; {fix}").into());
    }
    // An agent that ended leaves its session with nothing in it.
    for (sid, _) in rows.0.iter().filter(|(_, s)| s.blocks.is_empty()) {
        let _ = run(&strings(&["kill", "--autostart=false", sid]));
    }
    let mut args = strings(&["new", "--json"]);
    if let Some(folder) = folder {
        args.extend(strings(&["--cwd", folder]));
    }
    args.extend([format!("{LABEL}{window}"), "--".into(), "env".into()]);
    args.extend(env.iter().cloned());
    args.push(format!("{}={}", crate::status::AGENT_ENV, agent.name));
    args.push(format!("{MARK}={window}"));
    args.extend(strings(&["/bin/sh", "-c", &agent.launch]));
    forget_report(&agent.name);
    run(&args).map_err(|e| format!("start in Rex: {e}"))?;
    started()?;
    ask_again();
    let place = Rows::ask(run, ours, Some(window))?.place(window)?;
    let place = place.ok_or_else(|| {
        let launch = &agent.launch;
        format!("start in Rex: {launch} ended at once; run it in a terminal to see why")
    })?;
    Ok((place, true))
}
/// Pastes `text` as one piece, with Enter after it. Rex 1.0.1 has no `--submit`, only its docs.
pub(crate) fn send(place: &Place, text: &str, enter: bool, run: Run) -> Result<()> {
    let modes = ask(run, &["block", "call", "-b", &place.block, "modes"])?;
    let pastes = (modes["modes"].as_array().into_iter().flatten())
        .any(|m| m["number"] == 2004 && m["ansi"] != true && m["set"] == true);
    let mut typed = match pastes {
        true => format!("\x1b[200~{text}\x1b[201~"),
        false if text.contains(['\n', '\t']) => {
            return Err("the agent takes no pasted text just now, so line breaks and tabs would be typed as keys".into());
        }
        false => text.to_owned(),
    };
    if enter {
        typed.push('\r');
    }
    let args = [
        "send",
        "--autostart=false",
        "-b",
        &place.block,
        "--",
        &typed,
    ];
    run(&strings(&args)).map(drop)
}
/// Where the agent's answer keys go: its own terminal, by its block id.
pub(crate) fn answers_at(window: &str, run: Run, ours: Ours) -> Result<String> {
    find(window, run, ours).map(|place| place.block)
}
/// Presses one key in `block`, only while it still holds the agent.
pub(crate) fn press(block: &str, window: &str, key: &str, run: Run, ours: Ours) -> Result<()> {
    match is_agent(run, ours, block, window) {
        Ok(true) => {}
        Err(e) if e.to_string().contains(NO_SERVER) => return Err(NO_SERVER.into()),
        Err(e) if !gone(&e) => return Err(e),
        _ => return Err(ENDED.into()),
    }
    run(&strings(&[
        "send-key",
        "--autostart=false",
        "-b",
        block,
        key,
    ]))
    .map(drop)
}
/// The agent's screen and what scrolled off it.
pub fn read(window: &str) -> Result<String> {
    read_with(window, &mut |args| run(args, &|| false), &ours)
}
fn read_with(window: &str, run: Run, ours: Ours) -> Result<String> {
    let block = find(window, run, ours)?.block;
    let args = [
        "capture",
        "--autostart=false",
        "-b",
        &block,
        "--trim",
        "--unwrap",
    ];
    run(&strings(&args))
}
/// Ends the agent; what else the user put in its session stays.
pub fn close(agent: &crate::mappings::Agent) -> Result<()> {
    close_with(&agent.window, &mut |args| run(args, &|| false), &ours)?;
    forget_report(&agent.name);
    Ok(())
}
/// What its hooks said was of a run that is over.
pub(crate) fn forget_report(agent: &str) {
    if let Ok(dir) = crate::status::state_dir() {
        crate::status::forget_in(&dir, agent);
    }
}
/// Asked now: whether the agent `name` waits on a question or a permission.
pub(crate) fn asks(name: &str, cancelled: &dyn Fn() -> bool) -> bool {
    let config = crate::mappings::config_path().and_then(|p| crate::mappings::read_config(&p));
    let agents = config.map(|c| c.agents).unwrap_or_default();
    (agents.iter().find(|a| a.name == name && is(a.host)))
        .is_some_and(|a| asks_with(&a.window, &mut |args| run(args, cancelled), &ours))
}
/// Asked now, not the state last heard.
pub(crate) fn seen_now(window: &str, cancelled: &dyn Fn() -> bool) -> Result<Seen> {
    let rows = Rows::ask(&mut |args| run(args, cancelled), &ours, Some(window))?;
    Ok(match rows.state(window) {
        Some(signal) => Seen::Running(signal),
        None if rows.unsure(window).is_some() => Seen::Unknown,
        None => Seen::NotRunning,
    })
}
fn asks_with(window: &str, run: Run, ours: Ours) -> bool {
    let rows = Rows::ask(run, ours, Some(window));
    let said = rows.ok().and_then(|rows| rows.state(window)).flatten();
    said.is_some_and(|said| said.state.asks())
}
fn close_with(window: &str, run: Run, ours: Ours) -> Result<()> {
    let place = find(window, run, ours)?;
    let args = match place.alone {
        true => strings(&["kill", "--autostart=false", &place.session]),
        false => strings(&["block", "close", "--autostart=false", &place.block]),
    };
    run(&args)?;
    ask_again();
    Ok(())
}
/// What Go to opens in a terminal. Checked first: `zrex` makes a session it doesn't find.
fn attach(window: &str, zrex: Option<String>, run: Run, ours: Ours) -> Result<Vec<String>> {
    let zrex = zrex.ok_or(NO_ZREX)?;
    let place = find(window, run, ours)?;
    let to = [
        "-S",
        "local",
        "attach",
        &place.session,
        "--block",
        &place.block,
    ];
    Ok([vec![zrex], strings(&to)].concat())
}
pub(crate) fn go_to(name: &str, cancelled: &dyn Fn() -> bool) -> Result<String> {
    go_to_by(name, cancelled, &mut |argv| {
        crate::actions::open_terminal_running(argv)
    })
}
/// [`go_to`], in the terminal that `open` starts.
pub(crate) fn go_to_by(
    name: &str,
    cancelled: &dyn Fn() -> bool,
    open: &mut dyn FnMut(&[&str]) -> Result<()>,
) -> Result<String> {
    let config = crate::mappings::read_config(&crate::mappings::config_path()?)?;
    let run = &mut |args: &[String]| run(args, cancelled);
    let said = go_with(&config, name, run, &ours, cancelled, open)?;
    crate::actions::shown_in_rex(name);
    Ok(said)
}
/// v9 ticket 166: the agents whose terminal can't be stopped from opening any more.
static OPENING: Mutex<Vec<String>> = Mutex::new(Vec::new());
pub(crate) struct Opening<'a>(&'a str);
impl<'a> Opening<'a> {
    pub(crate) fn set(name: &'a str) -> Self {
        let mut opening = OPENING.lock().unwrap_or_else(PoisonError::into_inner);
        opening.push(name.into());
        Self(name)
    }
}
impl Drop for Opening<'_> {
    fn drop(&mut self) {
        let mut opening = OPENING.lock().unwrap_or_else(PoisonError::into_inner);
        opening.retain(|name| name != self.0);
    }
}
pub(crate) fn opening(name: &str) -> bool {
    let opening = OPENING.lock().unwrap_or_else(PoisonError::into_inner);
    opening.iter().any(|opening| opening == name)
}
fn go_with(
    config: &crate::mappings::Config,
    name: &str,
    run: Run,
    ours: Ours,
    cancelled: &dyn Fn() -> bool,
    open: &mut dyn FnMut(&[&str]) -> Result<()>,
) -> Result<String> {
    let mut opened = || -> Result<()> {
        let argv = attach_with(config, name, run, ours)?;
        // Set before the last look: a press after it is ignored, or this one opens nothing.
        let _opening = Opening::set(name);
        if cancelled() {
            return Err("cancelled".into());
        }
        open(&argv.iter().map(String::as_str).collect::<Vec<_>>())
    };
    opened().map_err(|e| format!("{name}: {e}"))?;
    Ok(format!(
        "Opened {name} in a terminal (Ctrl+\\ leaves it running)."
    ))
}
/// What a terminal that shows the agent `name` runs.
pub(crate) fn attach_to(
    config: &crate::mappings::Config,
    name: &str,
    cancelled: &dyn Fn() -> bool,
) -> Result<Vec<String>> {
    attach_with(config, name, &mut |args| run(args, cancelled), &ours)
}
fn attach_with(
    config: &crate::mappings::Config,
    name: &str,
    run: Run,
    ours: Ours,
) -> Result<Vec<String>> {
    let agent = (config.agents.iter().find(|a| a.name == name))
        .ok_or("this agent was removed; look in 3 Agents")?;
    if !is(agent.host) {
        return Err(format!("it is in {} now, not in Rex", agent.host.text()).into());
    }
    if let Some(why) = missing(agent.host) {
        return Err(why.into());
    }
    attach(&agent.window, crate::installed("zrex"), run, ours)
}
/// What an agent on `host` lacks on this computer, for its row.
pub fn missing(host: Host) -> Option<&'static str> {
    is(host).then(lacks).flatten()
}
/// What Go to lacks on this computer.
pub fn lacks() -> Option<&'static str> {
    match (crate::installed("rex"), crate::installed("zrex")) {
        (None, _) => Some(NO_REX),
        (_, None) => Some(NO_ZREX),
        _ => None,
    }
}

/// What Rex last said of an agent.
#[derive(Clone, Debug)]
pub enum Seen {
    NotInstalled,
    NotRunning,
    /// Rex couldn't be asked.
    Unknown,
    /// With what its own status signal says, if it sends one.
    Running(Option<Report>),
}
/// Rex's event stream, followed on a background thread while an agent's state is asked for.
struct Watch {
    follows: bool,
    asked: Instant,
    ended: Option<Instant>,
    again: bool,
    /// None: not answered yet; an error: Rex couldn't be asked.
    rows: Option<std::result::Result<Rows, ()>>,
}
fn lock() -> std::sync::MutexGuard<'static, Option<Watch>> {
    static WATCH: Mutex<Option<Watch>> = Mutex::new(None);
    WATCH.lock().unwrap_or_else(PoisonError::into_inner)
}
fn ask_again() {
    if let Some(watch) = &mut *lock() {
        watch.again = true;
    }
}
/// After the stream ended or Rex had no server.
pub(crate) const RETRY: Duration = Duration::from_secs(5);
/// Nobody asked for this long: the stream is closed.
pub(crate) const UNASKED: Duration = Duration::from_secs(30);
/// Everything is asked again, in case the stream left something out.
const WHOLE: Duration = Duration::from_secs(60);
pub fn seen(window: &str) -> Option<Seen> {
    if crate::installed("rex").is_none() {
        return Some(Seen::NotInstalled);
    }
    let mut lock = lock();
    let watch = lock.get_or_insert_with(|| Watch {
        follows: false,
        asked: Instant::now(),
        ended: None,
        again: false,
        rows: None,
    });
    watch.asked = Instant::now();
    if !watch.follows && watch.ended.is_none_or(|at| at.elapsed() >= RETRY) {
        watch.follows = true;
        std::thread::spawn(|| {
            let followed = follow();
            if let Some(watch) = &mut *self::lock() {
                if followed.is_err() {
                    watch.rows = Some(Err(()));
                }
                watch.follows = false;
                watch.ended = Some(Instant::now());
            }
        });
    }
    Some(match watch.rows.as_ref()? {
        Err(()) => Seen::Unknown,
        Ok(rows) => match rows.state(window) {
            None if rows.unsure(window).is_some() => Seen::Unknown,
            None => Seen::NotRunning,
            Some(report) => Seen::Running(report),
        },
    })
}
/// Whether it couldn't be asked when it was last tried.
pub(crate) fn refused() -> bool {
    let watch = lock();
    (watch.as_ref()).is_some_and(|watch| matches!(watch.rows, Some(Err(()))))
}
pub(crate) struct Stream(Child);
impl Drop for Stream {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
/// What `command` prints, line by line, until the stream is dropped.
pub(crate) fn lines(mut command: Command) -> Result<(Stream, mpsc::Receiver<String>)> {
    (command.stdin(Stdio::null()))
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    crate::system::process::ends_with_us(crate::system::process::on_its_own(&mut command));
    let mut stream = Stream(command.spawn()?);
    let out = stream.0.stdout.take().ok_or("events: no output")?;
    let (sender, lines) = mpsc::channel();
    std::thread::spawn(move || {
        // `BufRead::lines` reports invalid UTF-8 as `InvalidData` and consumes that line, so the
        // next `next` is the following line. A real read error or EOF still ends the reader.
        for line in std::io::BufReader::new(out).lines() {
            match line {
                Ok(line) => {
                    if sender.send(line).is_err() {
                        return;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {}
                Err(_) => return,
            }
        }
    });
    Ok((stream, lines))
}
fn follow() -> Result<()> {
    let run = &mut |args: &[String]| run(args, &|| false);
    let publish = |rows: &Rows| {
        if let Some(watch) = &mut *lock() {
            watch.rows = Some(Ok(rows.clone()));
        }
    };
    if let Err(e) = ask(run, &["ls", "--json"]) {
        if e.to_string().contains(NO_SERVER) {
            publish(&Rows::default());
            return Ok(());
        }
        return Err(e);
    }
    let args = strings(&["events", "--autostart=false", "--all", "--json"]);
    let mut command = command(&args)?;
    command.args(&args);
    let (_stream, lines) = lines(command)?;
    // Rex doesn't say when it starts to listen, but tells of our own next call; what happens
    // after that is in the stream, so nothing is lost between it and the first full answer.
    let mut heard = Vec::new();
    let until = Instant::now() + LIMIT;
    while heard.is_empty() {
        ask(run, &["ls", "--json"])?;
        match lines.recv_timeout(Duration::from_millis(300)) {
            Ok(line) => heard.push(line),
            Err(mpsc::RecvTimeoutError::Timeout) if Instant::now() < until => {}
            Err(_) => return Err("rex events: no events".into()),
        }
    }
    loop {
        if let Some(watch) = &mut *lock() {
            watch.again = false;
        }
        let mut rows = Rows::ask(run, &ours, None)?;
        let whole = Instant::now();
        loop {
            heard.extend(lines.try_iter());
            for line in heard.drain(..) {
                if let Ok(event) = serde_json::from_str(&line) {
                    rows.hear(&event, &mut |block, window| {
                        is_agent(run, &ours, block, window)
                    });
                }
            }
            publish(&rows);
            match lines.recv_timeout(Duration::from_secs(1)) {
                Ok(line) => heard.push(line),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(_) => return Ok(()), // Rex's server stopped, or its command: asked again soon.
            }
            let mut lock = lock();
            let Some(watch) = &mut *lock else {
                return Ok(());
            };
            if watch.asked.elapsed() >= UNASKED {
                watch.rows = None;
                return Ok(());
            }
            if watch.again || whole.elapsed() >= WHOLE {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::status::AgentState;

    fn recorded() -> Value {
        serde_json::from_str(include_str!("../../testdata/rex-agent.json")).unwrap()
    }
    const SESSION: &str = "session:01a2add8-88ca-7d97-8c6b-be68ca18c788";
    const BLOCK: &str = "block:01a2add8-88ca-7e58-8959-403f84a1372a";
    const AGENT_PID: u32 = 369809;
    fn agent(pid: u32, window: &str) -> Option<bool> {
        Some(pid == AGENT_PID && window == "tee")
    }
    /// Rex with the recorded answers; `edit` changes them first. Returns its calls.
    struct Rex {
        said: Value,
        calls: Vec<Vec<String>>,
        /// Nothing runs until `new`.
        starts: bool,
    }
    impl Rex {
        fn new() -> Self {
            Self {
                said: recorded(),
                calls: Vec::new(),
                starts: false,
            }
        }
        fn run(&mut self, args: &[String]) -> Result<String> {
            self.calls.push(args.to_vec());
            let line = args.join(" ").replace(" --autostart=false", "");
            let part = match line.as_str() {
                l if l.starts_with("new ") => {
                    self.starts = false;
                    "new"
                }
                "ls --json" if self.starts => return Ok(r#"{"sessions":[]}"#.into()),
                "ls --json" => "ls",
                l if l.starts_with("block ls") => "blocks",
                l if l.ends_with(" process") => "process",
                l if l.ends_with(" modes") => "modes",
                l if l.ends_with(" program_status") => "status",
                l if l.starts_with("capture") => "capture",
                _ => return Ok(String::new()),
            };
            Ok(match &self.said[part] {
                Value::String(text) => text.clone(),
                value => value.to_string(),
            })
        }
        /// Its calls that aren't questions.
        fn did(&self) -> Vec<Vec<&str>> {
            (self.calls.iter())
                .map(|c| c.iter().map(String::as_str).collect::<Vec<_>>())
                .filter(|c| {
                    !matches!(
                        c[..],
                        ["ls", ..]
                            | ["block", _, "ls" | "call", ..]
                            | ["block", "--autostart=false", ..]
                    )
                })
                .collect()
        }
    }
    fn tee() -> crate::mappings::Agent {
        crate::mappings::Agent::new("tee", "claude --model 'x y'; $(z)", "tee").unwrap()
    }

    /// v9 ticket 191: a session VibeConsole started is added by its mark, as the agent of the same
    /// session in Rex; then its row shows it running, and a prompt goes there and starts nothing.
    #[test]
    fn a_session_adds_itself_by_the_mark_it_was_started_with() {
        use crate::agent_change::add_self;
        use crate::mappings::Config;
        let set = |pid| match pid == AGENT_PID {
            true => vec![b"VIBECONSOLE_REX=tee".to_vec(), b"REX_BLOCK=x".to_vec()],
            false => vec![b"REX_BLOCK=x".to_vec()],
        };
        let mut rex = Rex::new();
        let window = own(BLOCK, AGENT_PID, &set, &mut |a| rex.run(a))
            .unwrap()
            .unwrap();
        let me = crate::status::Me {
            kind: "claude",
            place: Some(Ok(crate::own_terminal::Place {
                host: Host::Rex,
                window,
                warning: None,
            })),
            folder: Some("/srv/app".into()),
            named: Some("tee-old".into()),
            ..Default::default()
        };
        let none = Config {
            agents: vec![],
            ..Config::default()
        };
        let add = |config: &Config| add_self(config, &me, None, || panic!("Orca is asked"));
        let plan = add(&none).unwrap();
        let agent = &plan.next.agents[0];
        // Its reports go by the name it was started with.
        assert_eq!((&*agent.name, &*agent.window), ("tee-old", "tee"));
        assert_eq!((agent.host, &*agent.launch), (Host::Rex, "claude"));
        assert_eq!(plan.next.agent_folder(agent), Some("/srv/app"));
        let ours: Ours = &|pid, window| marked(&set(pid), window);
        let rows = Rows::ask(&mut |a| rex.run(a), ours, None).unwrap();
        assert!(rows.state(&agent.window).is_some());
        let run: Run = &mut |a| rex.run(a);
        let there = reach(agent, None, &[], run, ours, &mut || panic!("started"));
        let (place, started) = there.unwrap();
        send(&place, "plan it", true, &mut |a| rex.run(a)).unwrap();
        assert!(!started);
        let typed = "\x1b[200~plan it\x1b[201~\r";
        assert_eq!(
            rex.did(),
            [["send", "--autostart=false", "-b", BLOCK, "--", typed]]
        );
        let error = add(&plan.next).err().unwrap().to_string();
        assert!(error.contains("already agent tee-old"), "{error}");

        // What isn't certain, and what VibeConsole can't reach.
        let refused =
            |block: &str, set: &dyn Fn(u32) -> Vec<Vec<u8>>, edit: &dyn Fn(&mut Rex), why: &str| {
                let mut rex = Rex::new();
                edit(&mut rex);
                let said = own(block, AGENT_PID, set, &mut |a| rex.run(a));
                let error = said.unwrap_err().to_string();
                assert!(error.contains(why), "{why}: {error}");
                assert!(rex.did().is_empty());
            };
        refused(
            BLOCK,
            &|_| vec![b"A=b".to_vec()],
            &|_| {},
            "didn't start this",
        );
        refused("--all", &set, &|_| {}, "no usable ID");
        refused(
            BLOCK,
            &set,
            &|rex| rex.starts = true,
            "no longer in the session vibe-tee",
        );
        refused(
            BLOCK,
            &set,
            &|rex| rex.said["process"] = "late".into(),
            "not JSON",
        );
        // A tmux, herdr or Orca started in that terminal: a terminal of its own.
        assert_eq!(own(BLOCK, 7, &set, &mut |a| rex.run(a)).unwrap(), None);
    }

    #[test]
    fn start_prompt_read_and_close_are_exact_commands() {
        let mut rex = Rex::new();
        rex.starts = true;
        let mut waited = 0;
        let (place, started) = reach(
            &tee(),
            Some("/"),
            &["A=b c".into()],
            &mut |args| rex.run(args),
            &agent,
            &mut || {
                waited += 1;
                Ok(())
            },
        )
        .unwrap();
        assert!(started && waited == 1);
        assert_eq!(
            rex.did(),
            [[
                "new",
                "--json",
                "--cwd",
                "/",
                "vibe-tee",
                "--",
                "env",
                "A=b c",
                "VIBECONSOLE_AGENT=tee",
                "VIBECONSOLE_REX=tee",
                "/bin/sh",
                "-c",
                "claude --model 'x y'; $(z)"
            ]]
        );
        assert_eq!(
            (place.session.as_str(), place.block.as_str(), place.alone),
            (SESSION, BLOCK, true)
        );
        // Already there: nothing starts again.
        let mut rex = Rex::new();
        let again = reach(&tee(), None, &[], &mut |a| rex.run(a), &agent, &mut || {
            panic!("waited")
        });
        assert_eq!(again.unwrap(), (place.clone(), false));
        send(&place, "two\nlines; $(x)", true, &mut |a| rex.run(a)).unwrap();
        send(&place, "--no enter", false, &mut |a| rex.run(a)).unwrap();
        let text = read_with("tee", &mut |a| rex.run(a), &agent).unwrap();
        assert!(text.contains("Hello from the stand-in."), "{text}");
        close_with("tee", &mut |a| rex.run(a), &agent).unwrap();
        let send = ["send", "--autostart=false", "-b", BLOCK, "--"];
        assert_eq!(
            rex.did(),
            [
                [&send[..], &["\x1b[200~two\nlines; $(x)\x1b[201~\r"]].concat(),
                [&send[..], &["\x1b[200~--no enter\x1b[201~"]].concat(),
                vec![
                    "capture",
                    "--autostart=false",
                    "-b",
                    BLOCK,
                    "--trim",
                    "--unwrap"
                ],
                vec!["kill", "--autostart=false", SESSION],
            ]
        );
        // Every question names its server's own ids, and none may start a server.
        for call in rex.calls.iter().filter(|c| c[0] != "new") {
            assert_eq!(call[1], "--autostart=false", "{call:?}");
        }
        // The user's own split beside the agent stays.
        let mut rex = Rex::new();
        let mut other = rex.said["blocks"]["blocks"][0].clone();
        other["block_id"] = "block:other".into();
        other["creator_name"] = "com.superlogical.browser".into();
        rex.said["blocks"]["blocks"]
            .as_array_mut()
            .unwrap()
            .push(other);
        close_with("tee", &mut |a| rex.run(a), &agent).unwrap();
        assert_eq!(rex.calls.last().unwrap()[..2], ["block", "close"]);
        assert_eq!(rex.calls.last().unwrap().last().unwrap(), BLOCK);
    }

    /// Rex's server restarted: the session is back, with a login shell where the agent was.
    #[test]
    fn a_shell_rex_brought_back_never_gets_a_prompt() {
        let mut rex = Rex::new();
        rex.said["process"] = rex.said["process_restored"].clone();
        let gone = read_with("tee", &mut |a| rex.run(a), &agent).unwrap_err();
        assert_eq!(gone.to_string(), NOT_RUNNING);
        assert!(close_with("tee", &mut |a| rex.run(a), &agent).is_err());
        assert!(rex.did().is_empty(), "{:?}", rex.did());
        // A prompt starts it again beside that shell, which is the user's to close.
        let ended = reach(&tee(), None, &[], &mut |a| rex.run(a), &agent, &mut || {
            Ok(())
        });
        assert!(ended.unwrap_err().to_string().contains("ended at once"));
        assert_eq!(rex.did().len(), 1);
        assert_eq!(rex.did()[0][0], "new");
    }

    /// A Rex server of another account: never one more agent at every press.
    #[test]
    fn an_agent_that_cant_be_told_is_neither_prompted_nor_started_again() {
        let mut rex = Rex::new();
        let hidden = |_: u32, _: &str| None;
        let refused = reach(&tee(), None, &[], &mut |a| rex.run(a), &hidden, &mut || {
            Ok(())
        });
        let refused = refused.unwrap_err().to_string();
        assert!(refused.contains("can't be read"), "{refused}");
        assert!(rex.did().is_empty(), "{:?}", rex.did());
        assert_eq!(ours(std::process::id(), "tee"), Some(false));
        assert_eq!(ours(u32::MAX, "tee"), None);
    }

    /// One terminal that can't be told, or that closed meanwhile, says nothing of other agents.
    #[test]
    fn one_unreadable_terminal_leaves_the_other_agents_known() {
        let mut rex = Rex::new();
        let other = serde_json::json!({"session_id": "session:bee", "label": "vibe-bee"});
        let sessions = rex.said["ls"]["sessions"].as_array_mut().unwrap();
        sessions.insert(0, other);
        let half = |_: u32, window: &str| (window == "tee").then_some(true);
        let rows = Rows::ask(&mut |a| rex.run(a), &half, None).unwrap();
        assert!(rows.state("tee").is_some() && rows.unsure("tee").is_none());
        assert!(rows.state("bee").is_none() && rows.unsure("bee").is_some());
        let rows = Rows::ask(
            &mut |a| match a.contains(&"session:bee".into()) {
                true => Err("rex: exit status: 3: session target not found".into()),
                false => rex.run(a),
            },
            &agent,
            None,
        );
        assert!(rows.unwrap().state("tee").is_some());
    }

    #[test]
    fn an_agent_that_waits_is_told_just_before_words_are_sent() {
        let mut rex = Rex::new();
        assert!(!asks_with("tee", &mut |a| rex.run(a), &agent));
        let record = &mut rex.said["status"]["records"][0];
        record["state"] = "blocked".into();
        record["kind"] = "permission".into();
        assert!(asks_with("tee", &mut |a| rex.run(a), &agent));
    }

    #[test]
    fn a_program_that_takes_no_paste_gets_one_line_only() {
        let mut rex = Rex::new();
        for mode in rex.said["modes"]["modes"].as_array_mut().unwrap() {
            mode["set"] = false.into();
        }
        let place = find("tee", &mut |a| rex.run(a), &agent).unwrap();
        send(&place, "one", true, &mut |a| rex.run(a)).unwrap();
        assert_eq!(rex.did()[0].last(), Some(&"one\r"));
        assert!(send(&place, "one\ntwo", true, &mut |a| rex.run(a)).is_err());
        assert_eq!(rex.did().len(), 1);
    }

    #[test]
    fn the_recorded_events_drive_the_state() {
        let mut rows = Rows::default();
        let mut told = Vec::new();
        let mut asked = 0;
        for event in recorded()["events"].as_array().unwrap() {
            rows.hear(event, &mut |block, window| {
                assert_eq!((block, window), (BLOCK, "tee"));
                asked += 1;
                Ok(asked > 1) // first the login shell that starts it
            });
            let now = rows.state("tee").map(|r| r.map(|r| (r.state, r.reason)));
            if told.last() != Some(&now) {
                told.push(now);
            }
        }
        use AgentState::*;
        let said = |state, reason: &str| Some(Some((state, Some(reason.to_owned()))));
        assert_eq!(
            told,
            [
                None,
                Some(Some((Idle, None))),
                said(Thinking, "Reading"),
                said(Finished, "Said hello"),
                said(Thinking, "Reading"),
                said(NeedsDecision, "asks permission: Apply 3 to add?"),
                said(Thinking, "Reading"),
                said(NeedsInput, "asks a question: Which one?"),
                said(Thinking, "Reading"),
                said(Finished, "failed: the stand-in failed"),
                None, // renamed in Rex, and back
                said(Finished, "failed: the stand-in failed"),
                None,
            ]
        );
        assert!(rows.0.is_empty());
    }

    /// A worker that waits counts before the agent that goes on, and is taken away again.
    #[test]
    fn a_waiting_part_counts_and_an_exit_ends_it() {
        let mut rex = Rex::new();
        let mut rows = Rows::ask(&mut |a| rex.run(a), &agent, None).unwrap();
        let idle = rows.state("tee").unwrap().unwrap();
        assert_eq!(idle.state, AgentState::Idle);
        let event = |name: &str, payload: Value| {
            serde_json::json!({"type": "session_event", "payload": {"session_id": SESSION, "event":
                {"type": "block_event", "payload": {"block_id": BLOCK, "creator_name": TERMINAL,
                 "name": name, "payload": payload}}}})
        };
        let mut hear = |name: &str, payload: Value| {
            rows.hear(&event(name, payload), &mut |_, _| panic!("asked"));
            rows.state("tee").map(|r| r.unwrap().state)
        };
        let at = "2026-12-25T19:33:01.276837533+04:00";
        let part = serde_json::json!({"id": "a/b", "record":
            {"state": "blocked", "kind": "question", "updated_at": at}});
        let changed = "program_status_changed";
        assert_eq!(hear(changed, part), Some(AgentState::NeedsInput));
        let removed = serde_json::json!({"ids": ["a/b"], "reason": "report"});
        assert_eq!(
            hear("program_status_removed", removed),
            Some(AgentState::Idle)
        );
        let exit = serde_json::json!({"exit_code": 0});
        assert_eq!(hear("child_exited", exit), None);
    }

    #[test]
    fn go_to_names_what_is_missing_and_opens_only_a_running_agent() {
        let mut rex = Rex::new();
        let none = attach("tee", None, &mut |a| rex.run(a), &agent).unwrap_err();
        assert_eq!(none.to_string(), NO_ZREX);
        assert!(rex.calls.is_empty());
        let zrex = || Some("/x/zrex".to_owned());
        let argv = attach("tee", zrex(), &mut |a| rex.run(a), &agent).unwrap();
        assert_eq!(
            argv,
            [
                "/x/zrex", "-S", "local", "attach", SESSION, "--block", BLOCK
            ]
        );
        assert!(attach("bee", zrex(), &mut |a| rex.run(a), &agent).is_err());
        let off = recorded()["no_server"].as_str().unwrap().to_owned();
        let off = attach("tee", zrex(), &mut |_| Err(off.clone().into()), &agent);
        assert_eq!(off.unwrap_err().to_string(), NOT_RUNNING);
    }

    /// v9 ticket 166: what a button's jump opens, and everything that opens nothing.
    #[test]
    fn a_jump_opens_one_terminal_or_says_why_not() {
        let mut tee = tee();
        tee.name = "tee-2".into(); // renamed: its session keeps the window's name
        tee.host = Host::Rex;
        let config = |agent: Option<&crate::mappings::Agent>| crate::mappings::Config {
            agents: agent.cloned().into_iter().collect(),
            ..Default::default()
        };
        let opened = std::cell::RefCell::new(Vec::<Vec<String>>::new());
        let jump = |config: &crate::mappings::Config, rex: &mut Rex, ours: Ours, stop: bool| {
            let mut open = |argv: &[&str]| {
                opened.borrow_mut().push(strings(argv));
                Ok(())
            };
            let said = go_with(
                config,
                "tee-2",
                &mut |args| rex.run(args),
                ours,
                &|| stop,
                &mut open,
            );
            assert!(rex.did().is_empty(), "{:?}", rex.did()); // it only asks
            said.map_err(|e| e.to_string())
        };
        let there = crate::FakeInstalled::set(&["rex", "zrex"]);
        let said = jump(&config(Some(&tee)), &mut Rex::new(), &agent, false).unwrap();
        assert!(said.starts_with("Opened tee-2 in a terminal"), "{said}");
        let zrex = ["zrex", "-S", "local", "attach", SESSION, "--block", BLOCK];
        assert_eq!(opened.take(), [strings(&zrex)]);

        let mut moved = tee.clone();
        moved.host = Host::Tmux;
        let mut stopped = Rex::new();
        stopped.starts = true; // no session
        let mut shell = Rex::new();
        shell.said["process"] = shell.said["process_restored"].clone();
        let hidden = |_: u32, _: &str| None;
        for (config, mut rex, ours, stop, why) in [
            (config(None), Rex::new(), &agent as Ours, false, "removed"),
            (
                config(Some(&moved)),
                Rex::new(),
                &agent,
                false,
                "in tmux now",
            ),
            (config(Some(&tee)), stopped, &agent, false, NOT_RUNNING),
            (config(Some(&tee)), shell, &agent, false, NOT_RUNNING),
            (
                config(Some(&tee)),
                Rex::new(),
                &hidden,
                false,
                "can't be read",
            ),
            (config(Some(&tee)), Rex::new(), &agent, true, "cancelled"),
        ] {
            let error = jump(&config, &mut rex, ours, stop).unwrap_err();
            assert!(
                error.starts_with("tee-2: ") && error.contains(why),
                "{error}"
            );
        }
        drop(there);
        for (names, why) in [(&["zrex"][..], NO_REX), (&["rex"], NO_ZREX)] {
            let _there = crate::FakeInstalled::set(names);
            let mut rex = Rex::new();
            let error = jump(&config(Some(&tee)), &mut rex, &agent, false).unwrap_err();
            assert_eq!(error, format!("tee-2: {why}"));
            assert!(rex.calls.is_empty());
        }
        assert!(opened.take().is_empty());
    }

    /// Its new window takes the focus, which can be a transition before it counts as opened.
    #[test]
    fn a_press_after_a_transition_opens_no_second_terminal_while_one_opens() {
        use crate::actions::{Action, Dispatcher};
        let (said, says) = mpsc::channel();
        let (go, gate) = mpsc::channel::<()>();
        let gate = Mutex::new(gate);
        let dispatcher = Dispatcher::with(move |action, _, cancelled| {
            if *action == Action::OutputMute {
                said.send("the marker").unwrap();
                return Ok("done".into());
            }
            let _there = crate::FakeInstalled::set(&["rex", "zrex"]);
            let mut agent_of = tee();
            agent_of.name = "tee-late".into();
            agent_of.host = Host::Rex;
            let config = crate::mappings::Config {
                agents: vec![agent_of],
                ..Default::default()
            };
            let mut rex = Rex::new();
            let run = &mut |args: &[String]| rex.run(args);
            go_with(&config, "tee-late", run, &agent, cancelled, &mut |_| {
                said.send("opens").unwrap();
                gate.lock().unwrap().recv().unwrap();
                Ok(())
            })
        });
        let press = || {
            let jump = Action::RexAttach("tee-late".into());
            dispatcher.submit(jump, None).unwrap();
        };
        press();
        assert_eq!(says.recv().unwrap(), "opens");
        dispatcher.cancel();
        press();
        press();
        go.send(()).unwrap();
        go.send(()).unwrap(); // a second one would open
        dispatcher.submit(Action::OutputMute, None).unwrap();
        assert_eq!(says.recv().unwrap(), "the marker");
    }

    #[test]
    fn without_rex_the_agent_says_so() {
        // No program is looked up in a test, so Rex is never there.
        assert!(matches!(seen("tee"), Some(Seen::NotInstalled)));
        assert_eq!(missing(Host::Rex), Some(NO_REX));
        assert_eq!(missing(Host::Tmux), None);
        let error = run(&strings(&["ls"]), &|| false).unwrap_err();
        assert_eq!(error.to_string(), NO_REX);
    }

    /// Rex and herdr share this reader. One line that isn't UTF-8 used to end it, so later
    /// events never arrived and states stopped updating until the next retry.
    #[test]
    fn an_event_line_that_is_not_utf8_is_skipped() {
        let mut command = Command::new("sh");
        command.args(["-c", r"printf 'before\n\377\nafter\n'"]);
        let (_stream, heard) = lines(command).unwrap();
        let wait = Duration::from_secs(2);
        assert_eq!(heard.recv_timeout(wait).as_deref(), Ok("before"));
        assert_eq!(
            heard.recv_timeout(wait).as_deref(),
            Ok("after"),
            "the reader stopped at a line that isn't UTF-8"
        );
        assert!(matches!(
            heard.recv_timeout(wait),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ));
    }
}

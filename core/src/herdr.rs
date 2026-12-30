//! v9 ticket 20: agents in herdr. The desktop app and `hc` share herdr-core, a server that keeps
//! terminals alive (recorded from 0.1.23 in `testdata/herdr-agent.json`); the older terminal
//! version, `herdr`, is a separate program and is used only without herdr-core. A "kept" terminal
//! whose program is lost comes back as a plain shell with the same name and labels, and a prompt
//! typed there would run as commands: only its recorded command tells the agent apart.
use crate::Result;
use crate::actions::strings;
use crate::rex::Seen;
use crate::status::{Outside, Report, Session, signal_of};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, PoisonError, TryLockError, mpsc};
use std::time::{Duration, Instant};

/// herdr-core's own name; `hc` may be another program's.
const CORE: &str = "herdr-core";
const LABEL: &str = "vibeconsole";
const MARK: &str = "VIBECONSOLE_HERDR";
pub(crate) const NOT_RUNNING: &str = "it isn't running in herdr; a prompt starts it";
const NO_WINDOW: &str = "herdr's window isn't open";
const NO_APP: &str = "herdr's desktop app isn't installed (herdr.dev)";
/// A person's unfinished words in the agent's input hold a prompt back for up to a minute; a
/// call ended before that has typed nothing.
const LIMIT: Duration = Duration::from_secs(10);
/// What the app's window can do for a button: the word saved, its name and the app's command.
pub const WINDOW: [(&str, &str, &[&str]); 4] = [
    ("agent.next", "Next agent", &["agent.next"]),
    ("agent.prev", "Previous agent", &["agent.prev"]),
    ("tab.new", "New tab", &["tab.new"]),
    (
        "sidebar",
        "Show or hide the sidebar",
        &["layout.toggle", "--id", "sidebar"],
    ),
];

/// One `herdr-core` call, each argument one argument.
pub(crate) type Run<'a> = &'a mut dyn FnMut(&[String]) -> Result<String>;
/// One command to the app's open window, as [`window_does`].
pub(crate) type App<'a> = &'a mut dyn FnMut(&[&str], &dyn Fn() -> bool) -> Result<()>;

/// Whether herdr agents live in herdr-core here, not in the older terminal version.
pub fn core() -> bool {
    crate::installed(CORE).is_some()
}
fn command(args: &[String]) -> Result<Command> {
    let program = crate::installed(CORE).ok_or("herdr-core isn't installed (herdr.dev/core)")?;
    // Only `run` may start its server, which must outlive the login service.
    let starts = args.first().is_some_and(|a| a == "run") && crate::system::desktop::in_unit();
    let mut command = crate::system::desktop::scoped(&program, starts);
    // Inside one of its terminals: the agent would be that one's child, and a prompt its message.
    command
        .env_remove("HC_TERMINAL_ID")
        .env_remove(crate::status::AGENT_ENV);
    Ok(command)
}
pub(crate) fn run(args: &[String], cancelled: &dyn Fn() -> bool) -> Result<String> {
    // Every call starts a stopped server.
    if args.first().is_none_or(|a| a != "run") && !running() {
        return Err(NOT_RUNNING.into());
    }
    let limit = 80 << 20;
    let data = crate::actions::dispatch_bytes(command(args)?, args, &cancelled, limit, LIMIT);
    match data {
        Ok(data) => Ok(String::from_utf8_lossy(&data).trim_end().to_owned()),
        Err(error) => Err(plain(&error.to_string()).into()),
    }
}
/// herdr's own words out of its error: `{"error":{"kind":…,"message":…}}`, as `message (kind)`.
fn plain(error: &str) -> String {
    let said = (error.find('{')).and_then(|at| serde_json::from_str::<Value>(&error[at..]).ok());
    let said = said.as_ref().map(|said| &said["error"]);
    match said.map(|said| (said["message"].as_str(), said["kind"].as_str())) {
        Some((Some(message), Some(kind))) => {
            format!("{} ({kind})", crate::status::one_line(message))
        }
        _ => match said.and_then(Value::as_str) {
            Some(message) => crate::status::one_line(message),
            None => error.to_owned(),
        },
    }
}
/// Its server answers, asked without starting it.
fn running() -> bool {
    #[cfg(test)]
    if crate::stand_in().is_some() {
        return true;
    }
    crate::emulated().is_some() || socket().is_some_and(|s| crate::system::process::listens(&s))
}
/// Where the server listens, by its own rules (its `paths.rs`).
fn socket() -> Option<PathBuf> {
    let set = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
    if let Some(socket) = set("HC_SOCKET") {
        return Some(socket.into());
    }
    let config = match set("XDG_CONFIG_HOME") {
        Some(dir) => PathBuf::from(dir),
        None => PathBuf::from(set("HOME")?).join(".config"),
    };
    let config = std::fs::read_to_string(config.join("herdr-core/config.toml")).unwrap_or_default();
    if let Some(socket) = configured_socket(&config) {
        return Some(socket);
    }
    let session = set("HC_SESSION").unwrap_or_else(|| "default".into());
    let folder = Path::new(&set("XDG_RUNTIME_DIR")?).join(CORE);
    Some(folder.join(session).with_added_extension("sock"))
}
fn configured_socket(config: &str) -> Option<PathBuf> {
    config.lines().find_map(|line| {
        let value = line.trim().strip_prefix("socket")?.trim_start();
        let value = value.strip_prefix('=')?.trim_start();
        let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        value[1..].split(quote).next().map(PathBuf::from)
    })
}
fn json(text: &str) -> Result<Value> {
    serde_json::from_str(text).map_err(|e| format!("herdr: not JSON: {e}").into())
}
/// `t7`; one on another machine (`box/t7`) isn't on this computer.
fn address(value: &Value) -> Option<String> {
    (value.as_str())
        .filter(|a| a.starts_with('t') && a.bytes().all(|b| b.is_ascii_alphanumeric()))
        .map(str::to_owned)
}

/// Terminals by address, as `herdr-core get` tells of them.
#[derive(Clone, Debug, Default)]
pub(crate) struct Rows(BTreeMap<String, Value>);
#[derive(Debug, PartialEq)]
enum Kind {
    Agent,
    /// Another's, over, or the shell that came back where the agent was.
    Other,
    /// Whether it is the agent can't be told, and why.
    Unsure(String),
}
/// An agent in herdr VibeConsole didn't start.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Theirs {
    /// `t7`; None in the older terminal version, which can't be asked for one.
    pub at: Option<String>,
    /// The first process of its terminal.
    pub leader: Option<u32>,
    /// What its program calls itself (`claude-code`).
    pub app: Option<String>,
    pub said: Outside,
}
fn labelled(terminal: &Value, window: &str) -> bool {
    terminal["labels"][LABEL] == window
}
/// Its program's own status, while that program and not a shell is in front. herdr drops the
/// status when the program ends, but can't see into what holds a shell of its own (`ssh`).
fn reports(terminal: &Value) -> bool {
    const SHELLS: [&str; 22] = [
        "sh",
        "bash",
        "zsh",
        "fish",
        "dash",
        "ksh",
        "nu",
        "elvish",
        "xonsh",
        "pwsh",
        "csh",
        "tcsh",
        "mksh",
        "ash",
        "ssh",
        "mosh-client",
        "tmux",
        "screen",
        "zellij",
        "su",
        "sudo",
        "login",
    ];
    let front = terminal["foreground"]["name"].as_str();
    terminal["status"].is_object()
        && front.is_some_and(|name| {
            let name = name.trim_start_matches('-').split([':', ' ']).next();
            !SHELLS.contains(&name.unwrap_or_default())
        })
}
fn kind(terminal: &Value, window: &str) -> Kind {
    if terminal["state"] != "live" {
        return Kind::Other;
    }
    let mark = format!("{MARK}={window}");
    let marked = (terminal["argv"].as_array()).is_some_and(|argv| argv.contains(&mark.into()));
    let labelled = labelled(terminal, window);
    if marked && terminal["pid"].is_null() {
        return Kind::Unsure(format!(
            "{window} was lost and herdr is bringing its terminal back; try again"
        ));
    }
    match marked || ((labelled || terminal["name"] == window) && reports(terminal)) {
        true => Kind::Agent,
        false if labelled || terminal["name"] != window => Kind::Other,
        false => Kind::Unsure(format!(
            "whether herdr's terminal {window} is an agent can't be told: it reports no status"
        )),
    }
}
impl Rows {
    fn ask(run: Run, window: &str) -> Result<Self> {
        let label = format!("{LABEL}={window}");
        let mut rows = Self::default();
        for args in [
            &["ls", "--json", "--label", &label][..],
            &["ls", "--json"][..],
        ] {
            let listed = match run(&strings(args)) {
                Err(e) if e.to_string() == NOT_RUNNING => return Ok(rows),
                listed => json(&listed?)?,
            };
            let all = args.len() == 2;
            for row in listed["terminals"]
                .as_array()
                .ok_or("herdr ls: no terminals")?
            {
                let Some(at) = address(&row["address"]) else {
                    continue;
                };
                if all && row["name"] != window || rows.0.contains_key(&at) {
                    continue;
                }
                match run(&strings(&["get", "--json", &at])) {
                    Err(e) if e.to_string().ends_with("(not_found)") => {} // ended meanwhile
                    said => drop(rows.0.insert(at, json(&said?)?)),
                }
            }
        }
        Ok(rows)
    }
    /// One line of `herdr-core events`: everything first, then each change.
    fn hear(&mut self, event: &Value) {
        if let Some(all) = event["terminals"].as_array() {
            self.0 = (all.iter())
                .filter_map(|t| Some((address(&t["address"])?, t.clone())))
                .collect();
            return;
        }
        let said = &event["params"];
        let Some(at) = address(&said["terminal"]) else {
            return;
        };
        match said["type"].as_str().unwrap_or_default() {
            "removed" => drop(self.0.remove(&at)),
            "created" | "restarted" => drop(self.0.insert(at, said["data"].clone())),
            what => {
                let Some(terminal) = self.0.get_mut(&at) else {
                    return;
                };
                match what {
                    "foreground" => terminal["foreground"] = said["data"].clone(),
                    "finished" => terminal["state"] = "finished".into(),
                    "lost" => terminal["pid"] = Value::Null,
                    "status" | "labels" | "name" => {
                        let (Some(terminal), Some(data)) =
                            (terminal.as_object_mut(), said["data"].as_object())
                        else {
                            return;
                        };
                        terminal.extend(data.clone());
                    }
                    _ => {}
                }
            }
        }
    }
    fn unsure(&self, window: &str) -> Option<String> {
        self.0.values().find_map(|t| match kind(t, window) {
            Kind::Unsure(why) => Some(why),
            _ => None,
        })
    }
    /// The agent's terminal.
    fn place(&self, window: &str) -> Result<Option<String>> {
        let mut found = (self.0.iter()).filter(|(_, t)| kind(t, window) == Kind::Agent);
        match (found.next(), found.next()) {
            (Some(_), Some(_)) => {
                Err(format!("two terminals in herdr are {window}; close one").into())
            }
            (Some((at, _)), None) => Ok(Some(at.clone())),
            _ => match self.unsure(window) {
                Some(why) => Err(why.into()),
                None => Ok(None),
            },
        }
    }
    fn seen(&self, window: &str) -> Seen {
        match (self.0.values()).find(|t| kind(t, window) == Kind::Agent) {
            Some(agent) => Seen::Running(report(agent)),
            None if self.unsure(window).is_some() => Seen::Unknown,
            None => Seen::NotRunning,
        }
    }
    /// What VibeConsole didn't start, for the folder lights and rows.
    fn theirs(&self) -> Vec<Theirs> {
        (self.0.iter())
            .filter(|(_, t)| not_ours(t))
            .filter_map(|(at, t)| {
                let report = report(t)?;
                let session = Session {
                    state: report.state,
                    cwd: folder(t)?.into(),
                    kind: "",
                    pane: None,
                    id: String::new(),
                    said: report.clone().into(),
                };
                Some(Theirs {
                    at: Some(at.clone()),
                    leader: t["pid"].as_u64().and_then(|pid| pid.try_into().ok()),
                    app: (t["status"]["app"].as_str())
                        .map(crate::status::one_line)
                        .filter(|app| !app.is_empty()),
                    said: Outside {
                        session,
                        reports: vec![report],
                    },
                })
            })
            .collect()
    }
}
/// An agent in a terminal VibeConsole didn't start.
fn not_ours(terminal: &Value) -> bool {
    terminal["state"] == "live" && terminal["labels"][LABEL].is_null() && reports(terminal)
}
fn folder(terminal: &Value) -> Option<&str> {
    (terminal["foreground"]["cwd"].as_str()).or(terminal["cwd"].as_str())
}
fn report(terminal: &Value) -> Option<Report> {
    let at = crate::status::host_time(terminal["status_ms"].as_u64()?)?;
    let said = &terminal["status"];
    signal_of(&said["state"], &said["kind"], &said["msg"], at)
}

/// Whether this process, an agent's hook, runs in the terminal of the agent in `window`.
pub(crate) fn hook_is_in(window: &str) -> bool {
    let at = std::env::var("HC_TERMINAL_ID").ok().map(Value::from);
    at.and_then(|at| address(&at))
        .is_some_and(|at| hook_in(&at, window, &mut |args| run(args, &|| false)))
}
fn hook_in(at: &str, window: &str, run: Run) -> bool {
    let said = run(&strings(&["get", "--json", at])).and_then(|said| json(&said));
    said.is_ok_and(|terminal| kind(&terminal, window) == Kind::Agent)
}
/// v9 ticket 191: the name by which VibeConsole finds this process's own terminal, at `at`: the
/// window of an agent there already (`known`), or its name in herdr. None: `at` is another
/// terminal's, for its first process isn't `leader`.
pub(crate) fn own(at: &str, leader: u32, known: &[&str], run: Run) -> Result<Option<String>> {
    let at = address(&at.into()).ok_or("its terminal in herdr has no address on this computer")?;
    let terminal = json(&run(&strings(&["get", "--json", &at]))?)?;
    if terminal["state"] != "live" || terminal["pid"] != leader {
        return Ok(None);
    }
    if let Some(window) = (known.iter()).find(|w| kind(&terminal, w) == Kind::Agent) {
        return Ok(Some((*window).to_owned()));
    }
    let name = terminal["name"].as_str().filter(|name| !name.is_empty());
    let name = name.ok_or("its terminal has no name in herdr; name it there first")?;
    match find(name, run)? == at {
        true => Ok(Some(name.to_owned())),
        false => Err(format!("another terminal in herdr goes by the name {name}").into()),
    }
}
pub(crate) fn find(window: &str, run: Run) -> Result<String> {
    Ok((Rows::ask(run, window)?.place(window)?).ok_or(NOT_RUNNING)?)
}
/// The agent's terminal, started in `folder` with `env` (`NAME=value`) when it isn't there, and
/// whether this call started it. `started` waits for a new agent.
pub(crate) fn reach(
    agent: &crate::mappings::Agent,
    folder: Option<&str>,
    env: &[String],
    run: Run,
    app: App,
    cancelled: &dyn Fn() -> bool,
    started: &mut dyn FnMut() -> Result<()>,
) -> Result<(String, bool)> {
    let window = &agent.window;
    if let Some(at) = Rows::ask(run, window)?.place(window)? {
        return Ok((at, false));
    }
    // Before ticket 20 nothing started a herdr agent, and its name was saved as its command.
    let known = |name: &str| (crate::mappings::AgentKind::ALL.iter()).any(|k| k.binary() == name);
    if agent.launch == agent.name && !known(&agent.name) {
        return Err(format!(
            "{} has no launch command; set it in 3 Agents (its own name as one: exec {0})",
            agent.name
        )
        .into());
    }
    if let Some(folder) = folder.filter(|f| !Path::new(f).is_dir()) {
        let fix = "fix it in Settings or Agents";
        return Err(format!("agent directory {folder} is missing; {fix}").into());
    }
    let start = |named: bool| {
        let mut args = strings(&["run", "--json", "--bg", "--no-parent"]);
        args.extend(["--label".into(), format!("{LABEL}={window}")]);
        if named {
            args.extend(strings(&["--name", window]));
        }
        if let Some(folder) = folder {
            args.extend(strings(&["--cwd", folder]));
        }
        args.extend(strings(&["--", "env"]));
        args.extend(env.iter().cloned());
        args.push(format!("{}={}", crate::status::AGENT_ENV, agent.name));
        args.push(format!("{MARK}={window}"));
        args.extend(strings(&["/bin/sh", "-c", &agent.launch]));
        args
    };
    crate::rex::forget_report(&agent.name);
    let begun = match run(&start(true)) {
        // The shell that came back holds the name, or herdr takes no such name (`t7`): its
        // label is enough.
        Err(e)
            if ["(name_taken)", "(invalid_params)"].map(|k| e.to_string().ends_with(k))
                != [false; 2] =>
        {
            run(&start(false))
        }
        begun => begun,
    };
    begun.map_err(|e| format!("start in herdr: {e}"))?;
    ask_again();
    started()?;
    let at = Rows::ask(run, window)?.place(window)?.ok_or_else(|| {
        let launch = &agent.launch;
        format!("start in herdr: {launch} ended at once; run it in a terminal to see why")
    })?;
    let _ = give_tab(&at, folder, app, cancelled); // the agent runs whatever the window says
    Ok((at, true))
}
const NO_SPACE: &str = "no space to keep it in";
const KEEP_AGAIN: Duration = Duration::from_millis(if cfg!(test) { 1 } else { 200 });
const TAB_WAIT: Duration = Duration::from_millis(if cfg!(test) { 75 } else { 2000 });
const SPACE_GRACE: Duration = Duration::from_secs(2);
/// A recent space request may still take effect after its caller stopped waiting.
static SPACE_REQUESTED: Mutex<Option<Instant>> = Mutex::new(None);

/// Keeps the agent in a tab. Create a space only in a window without one, then retry within
/// the same deadline, including time spent waiting for another agent's space request.
fn give_tab(at: &str, folder: Option<&str>, app: App, cancelled: &dyn Fn() -> bool) -> Result<()> {
    let deadline = Instant::now() + TAB_WAIT;
    let stopped = || cancelled() || Instant::now() >= deadline;
    let wait =
        || std::thread::sleep(KEEP_AGAIN.min(deadline.saturating_duration_since(Instant::now())));
    let mut requested = loop {
        if stopped() {
            return Err(if cancelled() {
                "action cancelled before dispatch"
            } else {
                "herdr window: timed out waiting to keep the tab"
            }
            .into());
        }
        match SPACE_REQUESTED.try_lock() {
            Ok(requested) => break requested,
            Err(TryLockError::Poisoned(requested)) => break requested.into_inner(),
            Err(TryLockError::WouldBlock) => wait(),
        }
    };
    let keep = ["terminal.keep", "--terminal", at];
    let no_space = |said: &Result<()>| matches!(said, Err(e) if e.to_string() == NO_SPACE);
    let mut said = app(&keep, &stopped);
    if no_space(&said) && !stopped() {
        if requested.is_none_or(|at| at.elapsed() >= SPACE_GRACE) {
            let mut space = vec!["space.new", "--focus", "false"];
            if let Some(folder) = folder.filter(|f| Path::new(f).is_dir()) {
                space.extend(["--folder", folder]);
            }
            let new = app(&space, &stopped);
            // A request killed after dispatch may still have made the space.
            if new.as_ref().err().map(|e| e.to_string()).is_none_or(|e| {
                e.ends_with("dispatch timed out") || e.starts_with("action cancelled;")
            }) {
                *requested = Some(Instant::now());
            }
            new.map_err(|e| format!("{NO_SPACE}; space creation was not confirmed: {e}"))?;
        }
        while no_space(&said) && !stopped() {
            said = app(&keep, &stopped);
            if no_space(&said) {
                wait();
            }
        }
    }
    if said.is_ok() {
        *requested = None;
    }
    said
}
/// Shows the terminal `at` in the app's window; `tab`: in a tab of its own. Why it got none, when
/// the window may still show it.
fn show(
    at: &str,
    tab: bool,
    folder: Option<&str>,
    app: App,
    cancelled: &dyn Fn() -> bool,
) -> Result<Option<String>> {
    let refused = match tab {
        true => give_tab(at, folder, app, cancelled)
            .err()
            .map(|e| e.to_string()),
        false => None,
    };
    // `agent.focus` would say it is shown all the same.
    if let Some(why) = refused.as_ref().filter(|why| why.starts_with(NO_SPACE)) {
        return Err(format!("herdr's window can't show it: {why}; open a space there").into());
    }
    app(&["agent.focus", "--terminal", at], cancelled)?;
    Ok(refused)
}
/// herdr's only refusal that says nothing was typed and that ends by itself.
const STARTING: &str = "is still starting: its output has not settled (unavailable)";
/// Pastes `text` and presses Enter; herdr itself refuses while the agent waits for an answer.
/// In a terminal's first ten seconds it first waits, five at most, for a screen that stands still
/// (herdr-core 0.1.23, `input.rs`), and Claude Code's start screen never does: then it is asked
/// again, as herdr does for its own templates.
pub(crate) fn send(at: &str, text: &str, run: Run) -> Result<()> {
    let args = strings(&["send", "--json", at, "--", text]);
    let mut said = run(&args);
    for _ in 0..3 {
        match &said {
            Err(e) if e.to_string().ends_with(STARTING) => said = run(&args),
            _ => break,
        }
    }
    match said {
        Ok(_) => Ok(()),
        Err(e) if e.to_string().ends_with(STARTING) => {
            Err("the agent is still starting; nothing was typed, so send it again".into())
        }
        Err(e) if e.to_string().ends_with("(blocked)") => {
            Err("the agent is waiting; use Answer mode, or answer in herdr".into())
        }
        Err(e) if e.to_string().ends_with("timed out") => Err(
            "herdr didn't take it; unfinished words in the agent's input hold a prompt back".into(),
        ),
        Err(e) => Err(e),
    }
}
/// Presses one key in the terminal `at`, only while it still holds the agent. Never `send --force`.
pub(crate) fn press(at: &str, window: &str, key: &str, run: Run) -> Result<()> {
    let terminal = match run(&strings(&["get", "--json", at])) {
        Err(e) if e.to_string().ends_with("(not_found)") || e.to_string() == NOT_RUNNING => {
            return Err(crate::rex::ENDED.into());
        }
        said => json(&said?)?,
    };
    match kind(&terminal, window) {
        Kind::Agent => run(&strings(&["keys", "--json", at, key])).map(drop),
        Kind::Other => Err(crate::rex::ENDED.into()),
        Kind::Unsure(why) => Err(why.into()),
    }
}
/// The agent's screen and what scrolled off it.
pub fn read(window: &str) -> Result<String> {
    read_with(window, &mut |args| run(args, &|| false))
}
fn read_with(window: &str, run: Run) -> Result<String> {
    let at = find(window, run)?;
    let said = json(&run(&strings(&["read", "--json", "--lines", "500", &at]))?)?;
    Ok((said["text"].as_str().ok_or("herdr read: no text")?).to_owned())
}
pub fn close(agent: &crate::mappings::Agent) -> Result<()> {
    close_with(&agent.window, &mut |args| run(args, &|| false))?;
    crate::rex::forget_report(&agent.name);
    Ok(())
}
/// Asked now, not the state last heard.
pub(crate) fn seen_now(window: &str, cancelled: &dyn Fn() -> bool) -> Result<Seen> {
    Ok(Rows::ask(&mut |args| run(args, cancelled), window)?.seen(window))
}
fn close_with(window: &str, run: Run) -> Result<()> {
    let at = find(window, run)?;
    run(&strings(&["kill", "--json", &at])).map(drop)
}
/// One command to the app's open window (`herdr-app do …`): no key is pressed.
pub(crate) fn window_does(args: &[&str], cancelled: &dyn Fn() -> bool) -> Result<()> {
    let app = crate::installed("herdr-app").ok_or(NO_APP)?;
    let args = [&["do"], args].concat();
    let command = crate::program(&app);
    match crate::actions::dispatch_bytes(command, &strings(&args), &cancelled, 65536, LIMIT) {
        Ok(_) => Ok(()),
        Err(e) if e.to_string().contains("no Herdr window") => Err(NO_WINDOW.into()),
        // Its help doesn't say whether it prints its error or logs it.
        Err(e) => {
            let printed = e.downcast_ref::<crate::actions::DispatchFailure>();
            let printed = printed.map_or("".into(), |f| String::from_utf8_lossy(&f.stdout));
            let said = match printed.contains('{') {
                true => printed.trim_end().to_owned(),
                false => e.to_string(),
            };
            Err(plain(&said).into())
        }
    }
}
/// v9 ticket 182: the app's window takes commands; also when there is no `herdr-app` to ask.
pub(crate) fn window_answers(cancelled: &dyn Fn() -> bool) -> bool {
    crate::installed("herdr-app").is_none_or(|app| {
        let args = strings(&["status"]);
        crate::actions::dispatch_bytes(crate::program(&app), &args, &cancelled, 1 << 20, LIMIT)
            .is_ok()
    })
}
pub(crate) fn window(word: &str, cancelled: &dyn Fn() -> bool) -> Result<String> {
    let (_, name, args) = (WINDOW.iter().find(|(w, ..)| *w == word)).ok_or("unknown command")?;
    window_does(args, cancelled)?;
    Ok(format!("herdr: {name}"))
}
/// How [`go_to`]'s answer ends when it opened a terminal instead of using herdr's window.
pub(crate) const IN_A_TERMINAL: &str = "in a terminal (Ctrl+\\ leaves it running).";
/// Shows `name`'s terminal in the app's window when that is open, else in a terminal.
/// `@t7`: that terminal, of an agent VibeConsole didn't start; its tabs are the user's own.
pub(crate) fn go_to(name: &str, cancelled: &dyn Fn() -> bool) -> Result<String> {
    let theirs = name.strip_prefix('@');
    let run: Run = &mut |args| self::run(args, cancelled);
    let (at, folder) = match theirs {
        Some(at) => (there(at, run)?, None),
        None => {
            let config = crate::mappings::read_config(&crate::mappings::config_path()?)?;
            let agent = (config.agents.iter()).find(|a| a.name == name && a.host.backend().named);
            let folder = agent.and_then(|a| config.agent_directory(a).ok()?);
            (find(agent.map_or(name, |a| &a.window), run)?, folder)
        }
    };
    let name = theirs.map_or(name, |_| "the agent");
    match show(
        &at,
        theirs.is_none(),
        folder.as_deref(),
        &mut window_does,
        cancelled,
    ) {
        Ok(Some(why)) => {
            return Ok(format!(
                "Asked herdr's window to show {name}, but it gave it no tab: {why}"
            ));
        }
        Ok(None) => {
            return Ok(format!(
                "herdr's window shows {name}; whether it is in front can't be told"
            ));
        }
        Err(e) if ![NO_WINDOW, NO_APP].contains(&e.to_string().as_str()) => return Err(e),
        Err(_) if cancelled() => return Err("going to the agent was cancelled".into()),
        Err(_) => {}
    }
    let program = crate::installed(CORE).ok_or("herdr-core isn't installed (herdr.dev/core)")?;
    crate::actions::open_terminal_running(&[&program, "attach", &at])?;
    Ok(format!("Opened {name} {IN_A_TERMINAL}"))
}
/// The terminal `at`, while the agent VibeConsole didn't start is still in it.
fn there(at: &str, run: Run) -> Result<String> {
    const ENDED: &str = "that agent has ended in herdr";
    let at = address(&at.into()).ok_or("not a herdr terminal")?;
    let terminal = match run(&strings(&["get", "--json", &at])) {
        Err(e) if e.to_string().ends_with("(not_found)") || e.to_string() == NOT_RUNNING => {
            return Err(ENDED.into());
        }
        said => json(&said?)?,
    };
    not_ours(&terminal).then_some(at).ok_or(ENDED.into())
}
/// The named agents in herdr-core, for a list to pick from.
pub fn named() -> Result<Vec<String>> {
    let listed = match run(&strings(&["ls", "--json"]), &|| false) {
        Err(e) if e.to_string() == NOT_RUNNING => return Ok(Vec::new()),
        listed => json(&listed?)?,
    };
    Ok((listed["terminals"].as_array().into_iter().flatten())
        .filter(|t| address(&t["address"]).is_some() && t["status"].is_string())
        .filter_map(|t| t["name"].as_str().map(str::to_owned))
        .filter(|name| crate::mappings::herdr_name(name))
        .collect())
}

/// Its events, followed on a background thread while a state is asked for.
struct Watch {
    follows: bool,
    asked: Instant,
    ended: Option<Instant>,
    /// None: not answered yet; an error: herdr couldn't be asked.
    rows: Option<std::result::Result<Rows, ()>>,
}
fn lock() -> std::sync::MutexGuard<'static, Option<Watch>> {
    static WATCH: Mutex<Option<Watch>> = Mutex::new(None);
    WATCH.lock().unwrap_or_else(PoisonError::into_inner)
}
/// A start may have started the server: don't wait for the next try.
fn ask_again() {
    if let Some(watch) = &mut *lock() {
        watch.ended = None;
    }
}
fn watched<T>(look: impl FnOnce(&std::result::Result<Rows, ()>) -> T) -> Option<T> {
    let mut lock = lock();
    let watch = lock.get_or_insert_with(|| Watch {
        follows: false,
        asked: Instant::now(),
        ended: None,
        rows: None,
    });
    watch.asked = Instant::now();
    if !watch.follows
        && watch
            .ended
            .is_none_or(|at| at.elapsed() >= crate::rex::RETRY)
    {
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
    watch.rows.as_ref().map(look)
}
pub fn seen(window: &str) -> Option<Seen> {
    watched(|rows| rows.as_ref().map_or(Seen::Unknown, |r| r.seen(window)))
}
/// Whether it couldn't be asked when it was last tried.
pub(crate) fn refused() -> bool {
    let watch = lock();
    (watch.as_ref()).is_some_and(|watch| matches!(watch.rows, Some(Err(()))))
}
pub(crate) fn theirs() -> Vec<Theirs> {
    watched(|rows| rows.as_ref().map_or(Vec::new(), Rows::theirs)).unwrap_or_default()
}
pub(crate) fn sessions() -> Vec<Outside> {
    theirs().into_iter().map(|t| t.said).collect()
}
fn follow() -> Result<()> {
    let mut rows = Rows::default();
    let publish = |rows: &Rows| {
        if let Some(watch) = &mut *lock() {
            watch.rows = Some(Ok(rows.clone()));
        }
    };
    if !running() {
        publish(&rows);
        return Ok(());
    }
    let args = strings(&["events", "--json"]);
    let mut command = command(&args)?;
    command.args(&args);
    let (_stream, lines) = crate::rex::lines(command)?;
    let mut any = false;
    loop {
        match lines.recv_timeout(Duration::from_secs(1)) {
            Ok(line) => {
                for line in std::iter::once(line).chain(lines.try_iter()) {
                    if let Ok(event) = serde_json::from_str(&line) {
                        rows.hear(&event);
                        any = true;
                    }
                }
                if any {
                    publish(&rows);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            // Its server stopped: asked again soon.
            Err(_) if any => return Ok(()),
            Err(_) => return Err("herdr events: no events".into()),
        }
        let mut lock = lock();
        let Some(watch) = &mut *lock else {
            return Ok(());
        };
        if watch.asked.elapsed() >= crate::rex::UNASKED {
            watch.rows = None;
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::status::AgentState;

    fn recorded() -> Value {
        serde_json::from_str(include_str!("../../testdata/herdr-agent.json")).unwrap()
    }
    fn agent() -> crate::mappings::Agent {
        let mut agent = crate::mappings::Agent::new("tee", "claude --x 'a b'", "tee").unwrap();
        agent.host = crate::mappings::Host::Herdr;
        agent
    }
    /// herdr-core with its recorded answers: `get` is what a terminal says, None: none is there.
    struct Core {
        said: Value,
        get: Option<&'static str>,
        /// What a start leaves behind.
        starts: Option<&'static str>,
        calls: Vec<Vec<String>>,
    }
    impl Core {
        fn new(get: Option<&'static str>) -> Self {
            Self {
                said: recorded(),
                get,
                starts: Some("get"),
                calls: Vec::new(),
            }
        }
        fn run(&mut self, args: &[String]) -> Result<String> {
            self.calls.push(args.to_vec());
            let failed = |said: &Value| plain(&format!("herdr-core: {}", said.as_str().unwrap()));
            Ok(match args[0].as_str() {
                "ls" if self.get.is_none() => r#"{"terminals":[]}"#.into(),
                "ls" => self.said["ls"].to_string(),
                "get" => self.said[self.get.unwrap()].to_string(),
                "run" if self.get.is_some() && args.contains(&"--name".into()) => {
                    return Err(failed(&self.said["taken"]).into());
                }
                "run" => {
                    self.get = self.starts;
                    self.said["run"].to_string()
                }
                "send" if self.get == Some("get_blocked") => {
                    return Err(failed(&self.said["blocked"]).into());
                }
                word => self.said[word].to_string(),
            })
        }
        /// Its calls that aren't questions.
        fn did(&self) -> Vec<Vec<&str>> {
            (self.calls.iter())
                .filter(|c| !["ls", "get"].contains(&c[0].as_str()))
                .map(|c| c.iter().map(String::as_str).collect())
                .collect()
        }
        fn reach(&mut self, folder: Option<&str>) -> Result<(String, bool)> {
            self.reach_with(folder, &mut |_, _| Err(NO_WINDOW.into()))
        }
        fn reach_with(&mut self, folder: Option<&str>, app: App) -> Result<(String, bool)> {
            let env = ["A=b c".to_owned()];
            let run: Run = &mut |a| self.run(a);
            reach(&agent(), folder, &env, run, app, &|| false, &mut || Ok(()))
        }
    }

    /// Claude's start screen keeps moving, so herdr refuses for the agent's first ten seconds
    /// without typing: only that is tried again, a few times, and never a send that may have
    /// typed something.
    #[test]
    fn a_prompt_waits_for_an_agent_still_drawing_its_start() {
        const STARTING: &str = "t7 is still starting: its output has not settled (unavailable)";
        let sent = |refusals: usize, why: &'static str| {
            let mut calls = Vec::new();
            let said = send("t7", "plan it", &mut |args| {
                calls.push(args.join(" "));
                match calls.len() <= refusals {
                    true => Err(why.into()),
                    false => Ok("{}".into()),
                }
            });
            assert!(calls.iter().all(|c| c == "send --json t7 -- plan it"));
            (said.map_err(|e| e.to_string()), calls.len())
        };
        assert_eq!(sent(1, STARTING), (Ok(()), 2));
        let (never, tries) = sent(usize::MAX, STARTING);
        assert!(tries <= 4, "{tries}");
        assert!(never.unwrap_err().contains("nothing was typed"));
        for other in [
            "t7 is gone (unavailable)",
            "herdr-core dispatch timed out",
            "action cancelled before dispatch",
        ] {
            let (said, tries) = sent(usize::MAX, other);
            assert!(said.is_err() && tries == 1, "{other}: {tries}");
        }
    }
    /// v9 ticket 191: a session here is added by the name VibeConsole finds this terminal by; then
    /// the agent's row shows it running, and a prompt goes there and starts nothing.
    #[test]
    fn a_session_adds_itself_by_its_terminals_name() {
        use crate::agent_change::add_self;
        use crate::mappings::{Config, Host};
        use crate::own_terminal::Place;
        const LEADER: u32 = 689268;
        let _core = crate::FakeInstalled::set(&["herdr-core"]);
        let add = |config: &Config, window: String, name: Option<&str>| {
            let window = Ok(Place {
                host: Host::Herdr,
                window,
                warning: None,
            });
            let me = crate::status::Me {
                kind: "claude",
                place: Some(window),
                folder: Some("/home/user/My Site.v2".into()),
                ..Default::default()
            };
            add_self(config, &me, name, || panic!("Orca is asked"))
        };
        let none = Config {
            agents: vec![],
            ..Config::default()
        };
        // One VibeConsole started, and one it didn't, which says its own status.
        for theirs in [false, true] {
            let mut core = Core::new(Some("get"));
            if theirs {
                core.said["get"]["argv"] = serde_json::json!(["claude"]);
                core.said["get"]["labels"] = serde_json::json!({});
            }
            let window = own("t9", LEADER, &[], &mut |a| core.run(a))
                .unwrap()
                .unwrap();
            let plan = add(&none, window.clone(), None).unwrap();
            let agent = &plan.next.agents[0];
            assert_eq!((&*agent.name, &*agent.window), ("my-site-v2-claude", "tee"));
            assert_eq!((agent.host, &*agent.launch), (Host::Herdr, "claude"));
            assert_eq!(plan.next.agent_folder(agent), Some("/home/user/My Site.v2"));
            assert!(plan.says.contains("this session in herdr"), "{}", plan.says);
            let rows = Rows::ask(&mut |a| core.run(a), &agent.window).unwrap();
            assert!(matches!(rows.seen(&agent.window), Seen::Running(Some(_))));
            let (run, app): (Run, App) = (&mut |a| core.run(a), &mut |_, _| panic!("a tab"));
            let there = reach(agent, None, &[], run, app, &|| false, &mut || {
                panic!("started")
            });
            let (at, started) = there.unwrap();
            send(&at, "plan it", &mut |a| core.run(a)).unwrap();
            assert!(!started);
            assert_eq!(core.did(), [["send", "--json", "t9", "--", "plan it"]]);
            // Again: it is that agent, also when its terminal's name was changed since.
            core.said["get"]["name"] = "other".into();
            if !theirs {
                let window = own("t9", LEADER, &["x", "tee"], &mut |a| core.run(a));
                assert_eq!(window.unwrap().as_deref(), Some("tee"));
            }
            let error = add(&plan.next, window, None).err().unwrap().to_string();
            assert!(error.contains("already agent my-site-v2-claude"), "{error}");
        }
        assert!(
            add(&none, "tee".into(), Some("My"))
                .err()
                .unwrap()
                .to_string()
                .contains("lowercase")
        );
    }
    #[test]
    fn a_session_that_isnt_certain_here_isnt_added() {
        const LEADER: u32 = 689268;
        let asked = |at: &str, leader: u32, edit: &dyn Fn(&mut Value)| {
            let mut core = Core::new(Some("get"));
            core.said["get"]["argv"] = serde_json::json!(["claude"]);
            core.said["get"]["labels"] = serde_json::json!({});
            edit(&mut core.said);
            let own = own(at, leader, &[], &mut |a| core.run(a)).map_err(|e| e.to_string());
            assert!(core.did().is_empty());
            own
        };
        let refused = |edit: &dyn Fn(&mut Value), why: &str| {
            let error = asked("t9", LEADER, edit).unwrap_err();
            assert!(error.contains(why), "{why}: {error}");
        };
        refused(
            &|said| said["get"]["name"] = Value::Null,
            "no name in herdr",
        );
        refused(
            &|said| said["get"]["status"] = Value::Null,
            "reports no status",
        );
        let late = own("t9", LEADER, &[], &mut |_| Err("timed out".into()));
        assert!(late.is_err());
        refused(
            &|said| {
                let mut twin = said["ls"]["terminals"][0].clone();
                twin["address"] = "t5".into();
                said["ls"]["terminals"].as_array_mut().unwrap().push(twin);
            },
            "two terminals in herdr are tee",
        );
        assert!(
            asked("box/t9", LEADER, &|_| {})
                .unwrap_err()
                .contains("no address")
        );
        // A tmux, Rex or Orca started in that terminal: its programs have a terminal of their own.
        assert_eq!(asked("t9", 7, &|_| {}), Ok(None));
        assert_eq!(
            asked("t9", LEADER, &|said| said["get"]["pid"] = Value::Null),
            Ok(None)
        );
    }
    /// These tests share what is remembered of a space made here.
    static SPACES: Mutex<()> = Mutex::new(());

    /// Herdr's app lists and steps through only agents with a tab: one VibeConsole starts gets
    /// one when the window is open; whatever the window says, the agent runs.
    #[test]
    fn an_agent_started_here_gets_a_tab_in_herdrs_open_window() {
        let _alone = SPACES.lock().unwrap_or_else(PoisonError::into_inner);
        for said in [
            None,
            Some(NO_WINDOW),
            Some(NO_APP),
            Some("This machine's layout is unavailable."),
        ] {
            let mut asked = Vec::new();
            let mut app = |args: &[&str], _: &dyn Fn() -> bool| {
                asked.push(args.join(" "));
                said.map_or(Ok(()), |why| Err(why.into()))
            };
            let mut core = Core::new(None);
            assert_eq!(
                core.reach_with(None, &mut app).unwrap(),
                ("t9".into(), true)
            );
            // Running already: its tab is the user's to close.
            assert_eq!(
                core.reach_with(None, &mut app).unwrap(),
                ("t9".into(), false)
            );
            assert_eq!(asked, ["terminal.keep --terminal t9"], "{said:?}");
        }
    }

    /// Herdr's window with no space in it (27 Dec 2026): only then VibeConsole makes one.
    #[test]
    fn an_agent_gets_a_tab_when_herdrs_window_has_no_space() {
        let _alone = SPACES.lock().unwrap_or_else(PoisonError::into_inner);
        // A tab was kept since: the next time there is no space, one is made.
        let kept = || give_tab("t9", None, &mut |_, _| Ok(()), &|| false).unwrap();
        let tries = |asked: &[String]| asked.iter().filter(|a| a.starts_with("terminal")).count();
        /// The app, where `makes`: a new space takes the tab. Its calls.
        fn app(makes: bool, asked: &mut Vec<String>, args: &[&str]) -> Result<()> {
            let made = asked.iter().any(|call| call.starts_with("space.new"));
            asked.push(args.join(" "));
            match args[0] {
                "terminal.keep" if !(made && makes) => Err("no space to keep it in".into()),
                _ => Ok(()),
            }
        }
        let folder = std::env::temp_dir();
        let folder = folder.to_str().unwrap();
        let keep = "terminal.keep --terminal t9";
        let space = &*format!("space.new --focus false --folder {folder}");
        let focus = "agent.focus --terminal t9";
        for makes in [true, false] {
            let mut asked = Vec::new();
            let started = Core::new(None)
                .reach_with(Some(folder), &mut |args, _| app(makes, &mut asked, args));
            assert_eq!(started.unwrap(), ("t9".into(), true));
            assert_eq!(asked[..3], [keep, space, keep]);
            if makes {
                assert_eq!(tries(&asked), 2);
            } else {
                assert!(tries(&asked) > 2);
            }
            kept();
        }
        let go = |makes| {
            let mut asked = Vec::new();
            let said = show(
                "t9",
                true,
                Some(folder),
                &mut |args, _| app(makes, &mut asked, args),
                &|| false,
            );
            (said.map_err(|e| e.to_string()), asked)
        };
        let (said, asked) = go(true);
        assert_eq!(said, Ok(None));
        assert_eq!(asked, [keep, space, keep, focus]);
        // None can be had: the window shows nothing of it, though it would say it does.
        let (said, asked) = go(false);
        assert!(said.unwrap_err().contains("no space to keep it in"));
        assert_eq!(asked[..3], [keep, space, keep]);
        assert!(tries(&asked) > 2);
        kept();
        let mut asked = Vec::new();
        let refused = show(
            "t9",
            true,
            Some("/nope"),
            &mut |args, _| {
                asked.push(args.join(" "));
                match args[0] {
                    "terminal.keep" => Err("no space to keep it in".into()),
                    _ => Err("a dialog is open".into()),
                }
            },
            &|| false,
        );
        let refused = refused.unwrap_err().to_string();
        assert!(refused.contains("a dialog is open"), "{refused}");
        // Its folder is gone since: the app picks one.
        assert_eq!(asked, [keep, "space.new --focus false"]);
        // It takes the app a moment to have it.
        let slow = |takes: usize| {
            let mut asked = Vec::new();
            let said = show(
                "t9",
                true,
                Some(folder),
                &mut |args, _| {
                    asked.push(args[0].to_owned());
                    let kept = asked.iter().filter(|a| *a == "terminal.keep").count();
                    match args[0] {
                        "terminal.keep" if kept < takes => Err("no space to keep it in".into()),
                        _ => Ok(()),
                    }
                },
                &|| false,
            );
            let spaces = asked.iter().filter(|a| *a == "space.new").count();
            (said.map_err(|e| e.to_string()), spaces)
        };
        assert_eq!(slow(4), (Ok(None), 1));
        // Never in time: it may still be there, so another press makes no second one.
        assert!(slow(usize::MAX).0.is_err());
        let (said, spaces) = slow(usize::MAX);
        assert!(said.is_err());
        assert_eq!(spaces, 0);
        assert_eq!(slow(1), (Ok(None), 0)); // it came: once it is closed, another is made
        assert_eq!(slow(2), (Ok(None), 1));
        // Stopped before it answered: it may have made one. Stopped later: it isn't asked on.
        let stopped = |at: usize, why: &str| {
            let mut asked = Vec::new();
            give_tab(
                "t9",
                None,
                &mut |args, _| {
                    asked.push(args[0].to_owned());
                    match args[0] {
                        _ if asked.len() > at => Err(why.into()),
                        "space.new" => Ok(()),
                        _ => Err(NO_SPACE.into()),
                    }
                },
                &|| false,
            )
            .unwrap_err();
            asked.len()
        };
        assert_eq!(stopped(1, "herdr-app dispatch timed out"), 2);
        assert_eq!(slow(3), (Ok(None), 0));
        assert_eq!(stopped(1, "herdr-app dispatch timed out"), 2);
        *SPACE_REQUESTED.lock().unwrap() = Instant::now().checked_sub(SPACE_GRACE);
        assert_eq!(slow(3), (Ok(None), 1));
        assert_eq!(stopped(1, "a dialog is open"), 2);
        assert_eq!(slow(3), (Ok(None), 1));
        assert_eq!(stopped(4, "action cancelled before dispatch"), 5);
        kept();
        // A cancelled waiter doesn't dispatch after the job holding the space lock.
        {
            let _held = SPACE_REQUESTED.lock().unwrap();
            let checks = std::cell::Cell::new(0);
            let cancelled = || {
                checks.set(checks.get() + 1);
                checks.get() > 1
            };
            let error = give_tab(
                "t9",
                None,
                &mut |_, _| panic!("unexpected dispatch"),
                &cancelled,
            )
            .unwrap_err();
            assert!(error.to_string().contains("action cancelled"));
        }

        // Another refusal: no space is made, and it isn't claimed that the window shows it.
        let mut asked = Vec::new();
        let said = show(
            "t9",
            true,
            Some(folder),
            &mut |args, _| {
                asked.push(args[0].to_owned());
                match args[0] {
                    "terminal.keep" => Err("herdr-app dispatch timed out".into()),
                    _ => Ok(()),
                }
            },
            &|| false,
        );
        assert_eq!(said.unwrap().unwrap(), "herdr-app dispatch timed out");
        assert_eq!(asked, ["terminal.keep", "agent.focus"]);
        // One of the user's own keeps the pane it has.
        let mut asked = Vec::new();
        let theirs = show(
            "t7",
            false,
            None,
            &mut |args, _| {
                asked.push(args.join(" "));
                Ok(())
            },
            &|| false,
        );
        assert_eq!(theirs.unwrap(), None);
        assert_eq!(asked, ["agent.focus --terminal t7"]);
    }

    /// Its help says the app prints `{"error": …}` and exits 1, not where to.
    #[test]
    fn the_apps_own_words_are_heard_wherever_it_prints_them() {
        let root =
            std::env::temp_dir().join(format!("vibeconsole-herdr-do-{}", std::process::id()));
        let _stand_in = crate::StandIn::set(&root);
        std::fs::create_dir_all(root.join("bin")).unwrap();
        for to in ["", " >&2", " | tee /dev/stderr"] {
            let script = format!("echo '{{\"error\": \"no space to keep it in\"}}'{to}; exit 1");
            std::fs::write(root.join("bin/herdr-app"), script).unwrap();
            let error = window_does(&["terminal.keep"], &|| false).unwrap_err();
            assert_eq!(error.to_string(), "no space to keep it in", "{to:?}");
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn start_prompt_read_and_close_are_exact_commands() {
        let mut core = Core::new(None);
        let folder = std::env::temp_dir();
        let folder = folder.to_str().unwrap();
        assert_eq!(core.reach(Some(folder)).unwrap(), ("t9".into(), true));
        let text = "--force $(touch x)\nsecond";
        send("t9", text, &mut |a| core.run(a)).unwrap();
        let screen = read_with("tee", &mut |a| core.run(a)).unwrap();
        assert!(screen.contains("stand-in ready"), "{screen}");
        close_with("tee", &mut |a| core.run(a)).unwrap();
        assert_eq!(
            core.did(),
            [
                vec![
                    "run",
                    "--json",
                    "--bg",
                    "--no-parent",
                    "--label",
                    "vibeconsole=tee",
                    "--name",
                    "tee",
                    "--cwd",
                    folder,
                    "--",
                    "env",
                    "A=b c",
                    "VIBECONSOLE_AGENT=tee",
                    "VIBECONSOLE_HERDR=tee",
                    "/bin/sh",
                    "-c",
                    "claude --x 'a b'",
                ],
                vec!["send", "--json", "t9", "--", text],
                vec!["read", "--json", "--lines", "500", "t9"],
                vec!["kill", "--json", "t9"],
            ]
        );
        let mut core = Core::new(Some("get"));
        assert_eq!(core.reach(None).unwrap(), ("t9".into(), false));
        assert!(core.did().is_empty(), "a running agent isn't started again");
        let gone = Core::new(None).reach(Some("/nope")).unwrap_err();
        assert!(gone.to_string().contains("/nope is missing"), "{gone}");
        let mut old = agent();
        old.launch = "tee".into();
        let mut core = Core::new(None);
        let app: App = &mut |_, _| Ok(());
        let none = reach(
            &old,
            None,
            &[],
            &mut |a| core.run(a),
            app,
            &|| false,
            &mut || Ok(()),
        )
        .unwrap_err();
        assert!(none.to_string().contains("no launch command"), "{none}");
        assert!(core.did().is_empty());
        let mut core = Core::new(None);
        core.starts = Some("get_ended");
        let ended = core.reach(None).unwrap_err().to_string();
        assert!(ended.contains("ended at once"), "{ended}");
    }

    /// A kept terminal comes back as a shell with the agent's name and label.
    #[test]
    fn the_shell_herdr_brings_back_never_gets_a_prompt() {
        let mut core = Core::new(Some("get_restored"));
        assert!(find("tee", &mut |a| core.run(a)).is_err());
        assert_eq!(core.reach(None).unwrap(), ("t9".into(), true));
        let did = core.did();
        assert_eq!(did.len(), 2, "{did:?}");
        assert!(did[0].contains(&"--name") && !did[1].contains(&"--name"));
        assert!(did[1].contains(&"vibeconsole=tee"));

        let mut core = Core::new(Some("get_lost"));
        let lost = core.reach(None).unwrap_err().to_string();
        assert!(
            lost.contains("try again") && core.did().is_empty(),
            "{lost}"
        );
    }

    /// `herdr-core run --name tee …` by the user: an agent once its program says so.
    #[test]
    fn a_terminal_of_the_users_is_the_agent_only_when_it_reports_a_status() {
        let mut theirs = recorded()["get"].clone();
        theirs["labels"] = serde_json::json!({});
        theirs["argv"] = serde_json::json!(["claude"]);
        assert_eq!(kind(&theirs, "tee"), Kind::Agent);
        assert_eq!(kind(&theirs, "other"), Kind::Other);
        for name in ["-zsh", "tcsh", "ssh", "tmux: client"] {
            let mut shell = theirs.clone();
            shell["foreground"]["name"] = name.into();
            assert!(matches!(kind(&shell, "tee"), Kind::Unsure(_)), "{name}");
        }
        theirs["status"] = Value::Null;
        assert!(matches!(kind(&theirs, "tee"), Kind::Unsure(_)));
        let mut core = Core::new(Some("get"));
        core.said["get"] = theirs;
        let unsure = core.reach(None).unwrap_err().to_string();
        assert!(unsure.contains("can't be told"), "{unsure}");
        assert!(core.did().is_empty(), "{:?}", core.did());
    }

    #[test]
    fn a_hook_speaks_for_the_agent_only_from_its_terminal() {
        let hook = |get| hook_in("t9", "tee", &mut |a| Core::new(Some(get)).run(a));
        assert!(hook("get"));
        assert!(!hook("get_restored") && !hook("get_ended"));
        assert!(!hook_in("t9", "other", &mut |a| Core::new(Some("get")).run(a)));
    }

    #[test]
    fn a_waiting_agent_gets_no_prompt() {
        let mut core = Core::new(Some("get_blocked"));
        let waits = send("t9", "yes", &mut |a| core.run(a)).unwrap_err();
        assert_eq!(
            waits.to_string(),
            "the agent is waiting; use Answer mode, or answer in herdr"
        );
        let late = send("t9", "x", &mut |_| {
            Err("herdr-core dispatch timed out".into())
        });
        assert!(late.unwrap_err().to_string().contains("unfinished words"));
    }

    #[test]
    fn the_recorded_events_drive_the_state() {
        let mut rows = Rows::default();
        let mut states = Vec::new();
        for event in recorded()["events"].as_array().unwrap() {
            rows.hear(event);
            let state = match rows.seen("tee") {
                Seen::Running(Some(said)) => format!("{:?} {:?}", said.state, said.reason),
                seen => format!("{seen:?}"),
            };
            if states.last() != Some(&state) {
                states.push(state);
            }
            assert!(rows.theirs().is_empty(), "ours has its own row");
        }
        assert_eq!(
            states,
            [
                "NotRunning",
                "Running(None)",
                "Idle None",
                "Thinking None",
                "NeedsDecision Some(\"asks permission\")",
                "Finished None",
                "NeedsInput Some(\"asks a question\")",
                "Finished Some(\"failed\")",
                "Finished None",
                "Running(None)",
                "Unknown",    // lost
                "NotRunning", // a shell came back
            ]
        );
    }

    #[test]
    fn another_agent_in_herdr_lights_its_folder() {
        let mut theirs = recorded()["get_blocked"].clone();
        theirs["labels"] = serde_json::json!({});
        let mut rows = Rows::default();
        rows.hear(&serde_json::json!({"terminals": [theirs]}));
        let sessions = rows.theirs();
        assert_eq!(sessions[0].said.session.cwd, "/home/user/site");
        assert_eq!(sessions[0].said.session.state, AgentState::NeedsDecision);
        assert_eq!(sessions[0].at.as_deref(), Some("t9"));
        assert_eq!(sessions[0].leader, Some(689268));
        assert_eq!(sessions[0].app.as_deref(), Some("standin"));
    }

    /// Go to one VibeConsole didn't start: its own terminal, only while the agent is in it.
    #[test]
    fn going_to_an_agent_of_the_users_needs_it_there() {
        let to = |at: &str, edit: &dyn Fn(&mut Value)| {
            let mut core = Core::new(Some("get"));
            core.said["get"]["labels"] = serde_json::json!({});
            edit(&mut core.said["get"]);
            there(at, &mut |a| core.run(a)).map_err(|e| e.to_string())
        };
        assert_eq!(to("t9", &|_| {}), Ok("t9".into()));
        assert!(to("t9; rm", &|_| {}).is_err() && to("--all", &|_| {}).is_err());
        let ended =
            |said: std::result::Result<String, String>| said.unwrap_err().contains("has ended");
        assert!(ended(to("t9", &|t| t["status"] = Value::Null)));
        assert!(ended(to("t9", &|t| t["state"] = "finished".into())));
    }

    #[test]
    fn the_servers_socket_can_be_set_in_its_config() {
        let set = configured_socket("# socket = \"no\"\nsocket = '/run/x.sock' # mine\n");
        assert_eq!(set, Some("/run/x.sock".into()));
        assert_eq!(configured_socket("socket_mode = 1\nshell = [\"nu\"]"), None);
    }

    #[test]
    fn errors_are_herdrs_own_words() {
        let error = format!(
            "herdr-core: exit status: 3: {}",
            recorded()["none"].as_str().unwrap()
        );
        assert_eq!(plain(&error), "no terminal \"tee-none\" (not_found)");
        assert_eq!(
            plain(r#"herdr-app: {"error": "no space yet"}"#),
            "no space yet"
        );
        assert_eq!(
            plain("herdr-core dispatch timed out"),
            "herdr-core dispatch timed out"
        );
    }
}

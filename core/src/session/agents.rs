//! The agents: what each is doing (v9 ticket 13), where it runs, its numbers and how long it has
//! waited, as every page and light reads them. A state is the newest report: what the agent's host
//! or its status signal says of it, or its own hook. A report older than the limit (`Config::stale_after_minutes`) counts
//! only while the host confirms the agent is there; else the state is unknown, shown with the
//! report's age.

use super::lights::{Known, Lights};
use crate::actions::Action;
use crate::herdr::Theirs;
use crate::mappings;
use crate::numbers::{self, Numbers};
pub use crate::status::Said;
use crate::status::{AgentState, OrcaSession, Report, Session, Source, newest};
use crate::system::clock::local;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

pub struct Agents {
    /// (agent, tmux window, state), refreshed every `STATUS_EVERY`.
    pub states: Vec<Known>,
    /// v7.7 ticket 151: each agent's host and folder, in `states` order.
    pub places: Vec<(mappings::Host, Option<String>)>,
    pub orca_places: BTreeMap<String, OrcaPlace>,
    /// v9 ticket 103: each Orca bot among the agents: Orca's name for it now, and what it does.
    pub bots: BTreeMap<String, (Option<String>, Report)>,
    /// The folders of those bots, whose chats' hook sessions are the bots' own.
    pub bot_homes: Vec<PathBuf>,
    /// The bots Orca has told of since the start, and those it told of for the first time just
    /// now: what they did before isn't news.
    pub bots_told: BTreeSet<String>,
    pub bots_first: BTreeSet<String>,
    /// v9 ticket 13: how old the last report of each agent or outside folder is whose state
    /// is unknown because of it, and the limit (`Config::stale_after_minutes`).
    pub report_ages: BTreeMap<String, Duration>,
    /// v9 ticket 158: when the report behind each agent's state was made, by its own time.
    /// None for a word without one (herdr's older list, a host that says only that the agent
    /// isn't running, Orca or T3 Code leaving the time out): then nobody knows it is new.
    pub report_times: BTreeMap<String, SystemTime>,
    /// v9 ticket 19: who said each agent's or outside folder's state, and why.
    pub said: BTreeMap<String, Said>,
    pub stale_after: Duration,
    /// v7.9 tickets 151, 153: each app-server agent's last turn (duration, thread tokens,
    /// failed) as Live shows it, "cx: last turn 2.1 s · thread 9025 tokens"; refreshed with
    /// the states.
    pub turn_notes: Vec<String>,
    /// v7.7 ticket 151: folder → project (its git top-level folder's name), found in the
    /// status refresh, never while drawing.
    pub projects: BTreeMap<String, String>,
    /// v7.7 ticket 161: per agent (or outside session), its state and since when; seconds
    /// busy (not idle) per 7½-minute slot, the last eight kept; in memory only.
    pub since: BTreeMap<String, (AgentState, Instant)>,
    /// v9 ticket 192: since when an agent's app hasn't told of it; only those it hasn't.
    pub silent: BTreeMap<String, Instant>,
    pub busy: BTreeMap<String, std::collections::VecDeque<(u64, u32)>>,
    pub tracked_at: Instant,
    pub started: Instant,
    /// v7.7 ticket 162: per agent, (percent used, window size, tokens so far) from its
    /// context file and transcript; read in the status refresh; transcripts by bytes read.
    /// v9 ticket 03: each row's numbers by its session ID (key: the agent's name, or a
    /// folder row's folder), and when they were reported.
    pub contexts: BTreeMap<String, (Numbers, std::time::SystemTime)>,
    pub token_cache: BTreeMap<PathBuf, (u64, u64)>,
    /// v9 ticket 03: Codex session files by session ID, how far each was read, and IDs with
    /// no file yet (looked for again after a while).
    pub codex_files: BTreeMap<String, PathBuf>,
    pub codex_reads: BTreeMap<PathBuf, numbers::CodexRead>,
    pub codex_missing: BTreeMap<String, Instant>,
    /// v9 ticket 03: `<CODEX_HOME>/sessions` (tests set their own; none by default).
    pub codex_sessions: Option<PathBuf>,
    /// v9 ticket 03: each folder row's busy sessions.
    pub folder_ids: BTreeMap<String, Vec<crate::status::FolderSession>>,
    /// v9 ticket 152: who said each folder row's state, when that can be told.
    pub folder_said: BTreeMap<String, Said>,
    /// Each folder row's agents, by where they run.
    pub folder_elsewhere: BTreeMap<String, Elsewhere>,
    /// v9 ticket 152: each live Orca agent's hook session as [`Self::settle`] found it, for that
    /// refresh's numbers only.
    pub hook_ids: BTreeMap<String, Option<String>>,
    /// Each agent's launch line (as `places`).
    pub launches: Vec<String>,
    /// A Codex session's own home is asked of its process; tests keep to `codex_sessions`.
    pub ask_processes: bool,
    /// Where processes and their parents are read; tests have a made-up folder.
    pub processes: PathBuf,
    /// v9 ticket 163: per T3 Code thread, the hook session found to be its own (its ID, program)
    /// and the folder the thread runs in.
    pub t3_sessions: BTreeMap<String, (String, &'static str, PathBuf)>,
    /// v9 ticket 24: the agents to close once they have finished.
    pub closing: BTreeMap<String, Closing>,
    /// Being closed now, not yet answered.
    pub closing_now: BTreeSet<String>,
    /// v9 ticket 183: T3 Code agents whose thread is being settled, not yet answered.
    pub settling: BTreeSet<String>,
}
/// What a folder row's agents, none started by VibeConsole, are called when herdr tells
/// (`claude · herdr`), and what shows the one when there is only one.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Elsewhere {
    pub name: Option<String>,
    pub go: Option<Action>,
}
/// A hook session, and the first process of its terminal.
type Hook = (Session, Option<u32>);
/// `source`: a folder's row.
/// A hook and herdr or Orca telling of one terminal are one agent; whatever can't be told apart
/// counts as another, so Go to never shows the wrong one.
fn elsewhere(
    hooks: &[Hook],
    herdr: Vec<Theirs>,
    orca: Vec<OrcaSession>,
    limit: Duration,
    source: impl Fn(&str) -> Option<String>,
) -> BTreeMap<String, Elsewhere> {
    let mut found = BTreeMap::<String, Vec<Elsewhere>>::new();
    let mut add = |folders: &[String], one: Elsewhere| {
        let rows = folders.iter().filter_map(|folder| source(folder));
        for row in rows.collect::<BTreeSet<_>>() {
            found.entry(row).or_default().push(one.clone());
        }
    };
    let in_herdr = |theirs: &Theirs| Elsewhere {
        name: (theirs.app.as_deref()).map(|app| app.strip_suffix("-code").unwrap_or(app).into()),
        go: (theirs.at.as_ref()).map(|at| Action::HerdrFocus(format!("@{at}"))),
    };
    let in_orca = |live: &OrcaSession| Elsewhere {
        name: None,
        go: Some(Action::OrcaJump {
            agent: live.kind.clone(),
            folder: live.workspace.clone(),
            pane: Some(live.pane.clone()),
        }),
    };
    // Every hook of one terminal is its one agent's.
    let mut rest = hooks.iter().collect::<Vec<_>>();
    let mut own = |is: &dyn Fn(&Hook) -> bool| {
        let (own, others) = std::mem::take(&mut rest).into_iter().partition(|h| is(h));
        rest = others;
        let own: Vec<&Hook> = own;
        own.into_iter()
            .map(|(hook, _)| hook.clone())
            .collect::<Vec<_>>()
    };
    for theirs in &herdr {
        let hooks = own(&|(_, leader)| leader.is_some() && *leader == theirs.leader);
        let mut folders = hooks.iter().map(|h| h.cwd.clone()).collect::<Vec<_>>();
        folders.push(theirs.said.session.cwd.clone());
        if crate::status::at_work(hooks, Some(theirs.said.clone()), limit) {
            add(&folders, in_herdr(theirs));
        }
    }
    for live in &orca {
        let hooks = own(&|(hook, _)| hook.pane.as_ref() == Some(&live.pane));
        let mut folders = hooks.iter().map(|h| h.cwd.clone()).collect::<Vec<_>>();
        folders.push(live.workspace.clone());
        let said = crate::status::orca_outside(vec![live.clone()]).pop();
        // One that says nothing certain counts too.
        let unsure = hooks.is_empty() && said.is_none() && live.state != AgentState::Idle;
        if unsure || crate::status::at_work(hooks, said, limit) {
            add(&folders, in_orca(live));
        }
    }
    for (hook, _) in rest.iter().filter(|(h, _)| h.state != AgentState::Idle) {
        add(std::slice::from_ref(&hook.cwd), Elsewhere::default());
    }
    (found.into_iter())
        .map(|(row, all)| {
            let names =
                (all.iter().map(|one| one.name.as_deref())).collect::<Option<BTreeSet<_>>>();
            let name = names.map(|names| {
                format!(
                    "{} · herdr",
                    names.into_iter().collect::<Vec<_>>().join("+")
                )
            });
            let go = match &all[..] {
                [one] => one.go.clone(),
                _ => None,
            };
            (row, Elsewhere { name, go })
        })
        .collect()
}
/// Where a "close when finished" is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Closing {
    Waiting,
    Sent,
    /// It wasn't closed; not tried again before then.
    Again(Instant),
}

impl Default for Agents {
    fn default() -> Self {
        Self {
            states: Vec::new(),
            places: Vec::new(),
            orca_places: BTreeMap::new(),
            bots: BTreeMap::new(),
            bot_homes: Vec::new(),
            bots_told: BTreeSet::new(),
            bots_first: BTreeSet::new(),
            report_ages: BTreeMap::new(),
            report_times: BTreeMap::new(),
            said: BTreeMap::new(),
            stale_after: Duration::from_secs(30 * 60),
            turn_notes: Vec::new(),
            projects: BTreeMap::new(),
            since: BTreeMap::new(),
            silent: BTreeMap::new(),
            busy: BTreeMap::new(),
            tracked_at: Instant::now(),
            started: Instant::now(),
            contexts: BTreeMap::new(),
            token_cache: BTreeMap::new(),
            codex_files: BTreeMap::new(),
            codex_reads: BTreeMap::new(),
            codex_missing: BTreeMap::new(),
            codex_sessions: None,
            folder_ids: BTreeMap::new(),
            folder_said: BTreeMap::new(),
            folder_elsewhere: BTreeMap::new(),
            hook_ids: BTreeMap::new(),
            launches: Vec::new(),
            ask_processes: false,
            processes: crate::system::process::PROCESSES.into(),
            t3_sessions: BTreeMap::new(),
            closing: BTreeMap::new(),
            closing_now: BTreeSet::new(),
            settling: BTreeSet::new(),
        }
    }
}

/// What a host says of an agent just now.
enum Heard {
    /// With the report's own time, when it has one.
    State(AgentState, Said, Option<SystemTime>),
    /// Unknown, its last report this old.
    Old(Duration),
    /// It is there; its last report says what it does.
    There,
    /// Not asked yet: its last report counts.
    NotAsked,
    /// The host doesn't know it, or can't say.
    Nothing,
}

impl From<Report> for Heard {
    fn from(report: Report) -> Self {
        let at = report.timed.then_some(report.at);
        Self::State(report.state, report.into(), at)
    }
}

impl Agents {
    /// v9 ticket 103: the agents that are Orca bots, by the IDs saved for them, as Orca last told
    /// of them (`known`; None: no answer).
    pub fn hear_bots(
        &mut self,
        config: &mappings::Config,
        known: impl FnOnce() -> Option<crate::bots::Bots>,
    ) {
        let bots = (config.agents.iter()).filter(|a| a.host.backend().bots);
        let mut bots = bots.peekable();
        let listed = bots.peek().is_some();
        let known = bots.peek().and_then(|_| known());
        // A missed answer moves no bot: their folders stay as last told.
        if known.is_some() || !listed {
            self.bot_homes.clear();
        }
        self.bots_first.clear();
        self.bots = bots
            .filter_map(|agent| {
                let id = agent.session.as_deref()?;
                let state = |state| Report {
                    state,
                    reason: None,
                    at: SystemTime::now(),
                    timed: false,
                    from: Source::Orca,
                };
                let report = match &known {
                    None => state(AgentState::StatusUnknown),
                    Some(bots) => bots.report(id).unwrap_or_else(|| state(AgentState::Gone)),
                };
                // Without a time of Orca's, it has been so since it was first heard.
                let mut report = report;
                if let Some((_, was)) = self.bots.get(&agent.name)
                    && (was.state, was.timed, report.timed) == (report.state, false, false)
                {
                    report.at = was.at;
                }
                let bot = known.as_ref().and_then(|bots| bots.get(id));
                self.bot_homes
                    .extend(bot.and_then(|bot| bot.home.clone()).map(PathBuf::from));
                if known.is_some() && self.bots_told.insert(agent.name.clone()) {
                    self.bots_first.insert(agent.name.clone());
                }
                Some((
                    agent.name.clone(),
                    (bot.map(|bot| bot.name.clone()), report),
                ))
            })
            .collect();
        // Not told yet since the start: the folder Orca keeps its bots in stands for them all.
        if listed && self.bots_told.is_empty() {
            let all = std::env::home_dir().map(|home| home.join(".orca/bots"));
            self.bot_homes = all.into_iter().collect();
        }
    }
    /// v9 ticket 104: whether `agent` is an Orca bot.
    pub fn is_bot(&self, agent: &str) -> bool {
        self.bots.contains_key(agent)
    }
    /// v9 ticket 21: whether `agent` is a T3 Code thread.
    pub fn in_t3(&self, agent: &str) -> bool {
        (self.states.iter().zip(&self.places))
            .any(|((name, ..), (host, _))| name == agent && *host == mappings::Host::T3)
    }
    /// Who runs where, as `config`, Orca (`live`, asked only when it hosts an agent or folders
    /// have lights) and the hooks' sessions say; the sessions outside go to the lights. Returns
    /// Orca agents' states by their own hook sessions, for [`Self::settle`].
    pub fn hear(
        &mut self,
        config: &mappings::Config,
        live: impl FnOnce() -> Option<Vec<crate::status::OrcaSession>>,
        lights: &mut Lights,
    ) -> Vec<crate::status::Hosted> {
        // v7 ticket 59: an Orca-hosted agent's sessions light its own octave light; the
        // rest light by folder.
        let has_orca = config.agents.iter().any(|a| a.host.backend().workspaces);
        let mut sessions = if config.status_lights || has_orca {
            crate::status::hook_sessions(self.stale_after)
        } else {
            Vec::new()
        };
        self.join_t3(config, &mut sessions);
        // v9 ticket 103: a listed bot's own chat has its row; a terminal in its folder is another.
        let terminal = |pane: &str| !pane.starts_with("structured-agent-session-");
        sessions.retain(|s| {
            s.pane.as_deref().is_some_and(terminal)
                || !self
                    .bot_homes
                    .iter()
                    .any(|home| Path::new(&s.cwd).starts_with(home))
        });
        let other = config.light_other_on.then_some(config.light_other);
        let folders = config.light_folders();
        let lit = config.status_lights && (other.is_some() || !folders.is_empty());
        let live = (has_orca || lit).then(live).flatten();
        self.orca_places = orca_places(config, live.as_deref(), &sessions);
        // The panes of listed agents' sessions, whose hooks or Orca's word are no folder's.
        let mut listed = (self.orca_places.values())
            .filter_map(OrcaPlace::live)
            .map(|(live, _)| live.pane.clone())
            .collect::<BTreeSet<_>>();
        sessions.retain(|s| s.pane.as_ref().is_none_or(|pane| !listed.contains(pane)));
        listed.extend(sessions.iter().filter_map(|s| s.pane.clone()));
        let (hosted, mut sessions) = if config.status_lights {
            let orca = config
                .agents
                .iter()
                .filter(|a| a.host.backend().workspaces)
                .filter_map(|a| {
                    let folder = config.agent_directory(a).ok()??;
                    // v9 ticket 102: one that names its session takes no other's state.
                    let name = match a.session {
                        None => a.name.clone(),
                        Some(_) => String::new(),
                    };
                    Some((name, a.launch.clone(), folder))
                })
                .collect::<Vec<_>>();
            crate::status::hosted_states(sessions, &orca)
        } else {
            (Vec::new(), Vec::new())
        };
        for pane in sessions.iter().filter_map(|s| s.pane.as_ref()) {
            listed.remove(pane);
        }
        self.folder_elsewhere.clear();
        if lit {
            let mut live = live.unwrap_or_default();
            live.retain(|s| !listed.contains(&s.pane));
            let herdr = crate::status::in_herdr();
            let leader = |hook: &Session| {
                let dir = crate::status::state_dir().ok()?;
                let pid = crate::status::session_pid_in(&dir, &hook.id)?;
                crate::system::process::terminal_leader(pid)
            };
            let hooks = (sessions.iter())
                .map(|hook| {
                    (
                        hook.clone(),
                        (!herdr.is_empty()).then(|| leader(hook)).flatten(),
                    )
                })
                .collect::<Vec<_>>();
            let row = |cwd: &str| crate::status::source_of(cwd, &folders, other);
            self.folder_elsewhere = elsewhere(&hooks, herdr, live.clone(), self.stale_after, row);
            sessions = crate::status::with_outside(sessions, live, self.stale_after);
        }
        let (light_sessions, light_kinds) = if config.status_lights {
            (
                crate::status::source_states(&sessions, &folders, other),
                crate::status::source_kinds(&sessions, &folders, other)
                    .into_iter()
                    .collect(),
            )
        } else {
            Default::default()
        };
        (lights.sessions, lights.kinds) = (light_sessions, light_kinds);
        // v9 ticket 03: which hook sessions each folder row stands for, to join numbers.
        self.folder_ids = if config.status_lights {
            crate::status::source_ids(&sessions, &folders, other)
                .into_iter()
                .collect()
        } else {
            BTreeMap::new()
        };
        self.folder_said = (crate::status::source_said(&sessions, &folders, other).into_iter())
            .filter(|_| config.status_lights)
            .collect();
        hosted
    }
    /// v9 ticket 163: takes out of `sessions` each one that is a T3 Code agent's own, whose row says
    /// what T3 Code does. Whatever isn't sure stays: a hidden agent is worse than two rows.
    fn join_t3(&mut self, config: &mappings::Config, sessions: &mut Vec<crate::status::Session>) {
        use crate::t3::Seen;
        // Links and a slash at the end don't make another folder.
        let real = |folder: &str| std::fs::canonicalize(folder).unwrap_or_else(|_| folder.into());
        let agents = (config.agents.iter())
            .filter_map(|a| {
                let server = a.host.backend().server?;
                let (id, started_in) = crate::t3::started(&a.name)?;
                let seen = crate::t3::seen(&a.name);
                let folder = match (&seen, self.t3_sessions.get(&id)) {
                    (Some(Seen::Thread(thread)), _) => {
                        real(thread.worktree.as_deref().unwrap_or(&started_in))
                    }
                    (None, Some((.., folder))) => folder.clone(),
                    _ => real(&started_in),
                };
                Some((server, id, folder, seen, a.name.clone()))
            })
            .collect::<Vec<_>>();
        self.t3_sessions
            .retain(|thread, _| agents.iter().any(|(_, id, ..)| id == thread));
        let Ok(dir) = crate::status::state_dir() else {
            return;
        };
        for (server, id, folder, seen, agent) in &agents {
            if agents.iter().filter(|(_, _, f, ..)| f == folder).count() != 1 {
                continue;
            }
            let own = self
                .t3_sessions
                .get(id)
                .map(|(session, ..)| session.clone())
                .or_else(|| crate::t3::joined(agent, id));
            // Those T3 Code runs there, and those that may be. Its own may have moved on (`cd`).
            let there = (sessions.iter().enumerate())
                .filter(|(_, s)| own.as_ref() == Some(&s.id) || real(&s.cwd) == *folder)
                .map(|(at, s)| {
                    let pid = crate::status::session_pid_in(&dir, &s.id).filter(|pid| *pid > 0);
                    let runs = pid
                        .and_then(|pid| crate::system::process::runs(server, &self.processes, pid));
                    (at, runs)
                })
                .filter(|(_, runs)| *runs != Some(false))
                .collect::<Vec<_>>();
            let [(at, Some(true))] = there[..] else {
                continue;
            };
            let session = &sessions[at];
            let known = own.as_ref() == Some(&session.id);
            let joins = match seen {
                // Being asked again, as after each prompt.
                None => known,
                Some(Seen::Thread(thread)) => {
                    // Another thread's session would be alone here too, once this one's has
                    // ended or before it starts: the first time, both must have just spoken.
                    let together = || {
                        let told = thread.report.at.elapsed().unwrap_or_default();
                        crate::status::session_said(&session.id).is_some_and(|(_, age)| {
                            thread.report.timed && age.abs_diff(told) <= Duration::from_secs(10)
                        })
                    };
                    thread.report.state != AgentState::StatusUnknown
                        && thread.program == Some(session.kind)
                        && (known || together())
                }
                Some(Seen::NotRunning | Seen::Unknown) => false,
            };
            // One in an Orca pane is Orca's to tell.
            if joins && session.pane.is_none() {
                let session = sessions.remove(at);
                if !known {
                    // Not written: only another process may show two rows.
                    let _ = crate::t3::join(agent, id, &session.id);
                }
                (self.t3_sessions).insert(id.clone(), (session.id, session.kind, folder.clone()));
            }
        }
    }
    fn t3_session(&self, agent: &str) -> Option<(String, &'static str)> {
        if self.t3_sessions.is_empty() {
            return None;
        }
        let (id, kind, _) = self.t3_sessions.get(&crate::t3::saved_thread(agent)?)?;
        Some((id.clone(), kind))
    }
    /// Each agent's place, project and last report.
    pub fn read(&mut self, config: &mappings::Config, lights: &Lights) {
        self.launches = config.agents.iter().map(|a| a.launch.clone()).collect();
        self.places = config
            .agents
            .iter()
            .map(|a| {
                let folder = if a.host.backend().workspaces {
                    self.orca_places
                        .get(&a.name)
                        .and_then(OrcaPlace::live)
                        .and_then(|(_, cwd)| cwd.cloned())
                } else {
                    config.agent_directory(a).ok().flatten()
                };
                (a.host, folder)
            })
            .collect();
        let folders = self.places.iter().filter_map(|(_, f)| f.clone());
        let outside = lights.sessions.iter().map(|(f, _, _)| f.clone());
        for folder in folders.chain(outside).collect::<Vec<_>>() {
            if let std::collections::btree_map::Entry::Vacant(entry) = self.projects.entry(folder) {
                let project = project_of(entry.key());
                entry.insert(project);
            }
        }
        let state_dir = crate::status::state_dir().ok();
        self.turn_notes = (config.agents.iter())
            .filter(|a| a.host.backend().threads)
            .flat_map(|a| {
                let notes = (state_dir.as_deref())
                    .map(|d| crate::app_server::turn_notes(d, &a.name))
                    .unwrap_or_default();
                notes.into_iter().map(|n| format!("{}: {n}", a.name))
            })
            .collect();
        // Before the states: a report made in between is new at the next refresh, not now.
        self.report_times = (config.agents.iter())
            .filter_map(|a| Some((a.name.clone(), crate::status::reported_at(&a.name)?)))
            .collect();
        self.states = config
            .agents
            .iter()
            .map(|a| {
                let state = agent_state(a);
                (a.name.clone(), a.window.clone(), state)
            })
            .collect();
    }
    /// The tmux agents whose window is asked about: those that are busy or have an old report.
    pub fn ask_tmux_about(&self) -> Vec<Known> {
        let old =
            |name: &str| crate::status::report_age(name).is_some_and(|age| age >= self.stale_after);
        (self.states.iter().zip(&self.places))
            .filter(|((name, _, state), (host, _))| {
                host.backend().windows && (state.is_busy() || old(name))
            })
            .map(|(agent, _)| agent.clone())
            .collect()
    }
    /// v7.7 ticket 161: what was tracked, seen at `now`: the wait and the last hour.
    pub fn rows_at(&self, now: Instant, lights: &Lights) -> Vec<AgentRow> {
        // v9 ticket 03: the row's numbers and their age; how long it has been in its state.
        let numbers_seen = |key: &str| {
            let (numbers, at) = self.contexts.get(key)?;
            Some((numbers.clone(), at.elapsed().unwrap_or_default()))
        };
        // CI's PTY check: whole minutes only, so an idle screen stays quiet; a row that
        // isn't running has no time in it.
        let in_state = |name: &str, state: AgentState| {
            let running = !matches!(
                state,
                AgentState::NotRunning
                    | AgentState::OtherFolder
                    | AgentState::SessionEnded
                    | AgentState::Paused
                    | AgentState::Gone
                    | AgentState::StatusUnknown
            );
            (self.since.get(name))
                .filter(|(since, _)| running && *since == state)
                .map(|(_, at)| now.saturating_duration_since(*at))
                .filter(|lasted| *lasted >= Duration::from_secs(60))
                .map(|lasted| Duration::from_secs(lasted.as_secs() / 60 * 60))
        };
        let waiting = |name: &str, state: AgentState| {
            (state.asks() || state == AgentState::Finished)
                .then(|| self.since.get(name))
                .flatten()
                .filter(|(since, _)| *since == state)
                .map(|(_, at)| now.saturating_duration_since(*at))
        };
        let hour = |name: &str| {
            let slot = now.saturating_duration_since(self.started).as_secs() / 450;
            let busy = self.busy.get(name);
            (slot.saturating_sub(7)..=slot)
                .map(|s| {
                    let secs = busy
                        .and_then(|b| b.iter().find(|(at, _)| *at == s))
                        .map_or(0, |(_, secs)| *secs);
                    match secs {
                        0 => ' ',
                        1..=112 => '▁',
                        113..=225 => '▃',
                        226..=337 => '▅',
                        _ => '█',
                    }
                })
                .collect::<String>()
        };
        let project = |folder: &Option<String>| {
            folder
                .as_ref()
                .and_then(|f| self.projects.get(f).cloned())
                .unwrap_or_else(|| "—".into())
        };
        let mut rows = self
            .states
            .iter()
            .enumerate()
            .map(|(index, (name, window, state))| {
                let (host, folder) = self
                    .places
                    .get(index)
                    .cloned()
                    .unwrap_or((mappings::Host::Tmux, None));
                let orca = (self.orca_places.get(name).and_then(OrcaPlace::live))
                    .map(|(session, _)| session);
                let state = *state;
                AgentRow {
                    name: name.clone(),
                    project: match self.bots.get(name) {
                        Some((bot, _)) => bot.clone().unwrap_or_else(|| "—".into()),
                        None => orca.map_or_else(|| project(&folder), |s| s.project.clone()),
                    },
                    window: window.clone(),
                    folder,
                    workspace: orca.map(|s| s.workspace.clone()),
                    state,
                    host: Some(host),
                    wait: waiting(name, state).or(self.report_ages.get(name).copied()),
                    hour: hour(name),
                    // Nothing runs: they are its last session's.
                    context: numbers_seen(name).filter(|_| {
                        !matches!(state, AgentState::NotRunning | AgentState::SessionEnded)
                    }),
                    in_state: in_state(name, state),
                    said: self.said.get(name).cloned(),
                    closes: self.closing.contains_key(name),
                    go: None,
                }
            })
            .chain(lights.sessions.iter().map(|(source, state, _)| {
                let folder = Some(source.clone());
                // Waits and hours stay keyed by the folder's name ([`Self::track`]).
                let key = folder_name(source).to_owned();
                // v7.9 ticket 47: the program that reported it, when the hook said; its
                // project (or folder) shows beside it, so the row reads "codex · project".
                let elsewhere = self
                    .folder_elsewhere
                    .get(source)
                    .cloned()
                    .unwrap_or_default();
                let name = (elsewhere.name)
                    .or_else(|| lights.kinds.get(source).cloned())
                    .unwrap_or_else(|| key.clone());
                AgentRow {
                    project: project(&folder),
                    window: String::new(),
                    folder,
                    workspace: None,
                    state: *state,
                    host: None,
                    wait: waiting(&key, *state).or(self.report_ages.get(source).copied()),
                    hour: hour(&key),
                    context: numbers_seen(source),
                    in_state: in_state(&key, *state),
                    said: self.said.get(source).cloned(),
                    closes: false,
                    go: elsewhere.go,
                    name,
                }
            }))
            .collect::<Vec<_>>();
        // Most urgent first; within a state, the longest wait on top.
        rows.sort_by_key(|row| {
            // Every state is listed, so a new one won't compile until it has a rank.
            let rank = match row.state {
                AgentState::NeedsInput => 0,
                AgentState::NeedsDecision => 1,
                AgentState::Thinking => 2,
                AgentState::Idle
                | AgentState::NotRunning
                | AgentState::OtherFolder
                | AgentState::SessionEnded
                | AgentState::Paused
                | AgentState::Gone
                | AgentState::StatusUnknown => 3,
                AgentState::Finished => 4,
            };
            (rank, std::cmp::Reverse(row.wait))
        });
        rows
    }
    /// v7.7 ticket 162: each agent's context file and transcript tokens (new lines only).
    /// v9 ticket 03: by session ID first, for every host: a tmux or herdr agent's last hook
    /// session, an Orca agent's live pane's, a folder row's one busy session (several: whose
    /// numbers is unknown, so none). Then a tmux agent's own context file.
    pub fn read_contexts(&mut self) {
        let mut found = std::mem::take(&mut self.hook_ids);
        let Ok(dir) = crate::status::state_dir() else {
            return;
        };
        // (row key, its session ID and whether Codex reported it, whether an agent's own
        // context file may stand in)
        let mut rows = Vec::new();
        for (index, (name, _, _)) in self.states.iter().enumerate() {
            // v9 ticket 103: Orca gives no numbers for a bot; a file of its name is another
            // program's.
            if self.bots.contains_key(name) {
                continue;
            }
            let orca = self.places.get(index).map(|(host, _)| *host) == Some(mappings::Host::Orca);
            // Review: the program, past `env` and `NAME=value` words, by its file name.
            let launch = self.launches.get(index).cloned().unwrap_or_default();
            let codex = program_of(&launch) == Some("codex");
            let started = self.t3_session(name).is_none() && !orca;
            // v9 ticket 61: a tmux agent's by the program its hook ran as; a file without one
            // goes by the launch command.
            let mut own = true;
            let id = match self.orca_places.get(name).and_then(OrcaPlace::live) {
                None if let Some((id, kind)) = self.t3_session(name) => Some((id, kind == "codex")),
                Some((session, _)) => (found.remove(name).unwrap_or_else(|| hook_session(session)))
                    .map(|id| (id, session.kind == "codex")),
                None if !orca => match crate::status::last_session_in(&dir, name) {
                    Some((id, None)) => Some((id, codex)),
                    // Review: its own context file is an earlier program's.
                    Some((id, Some(program @ ("codex" | "")))) => {
                        own = false;
                        (program == "codex").then_some((id, true))
                    }
                    // Every other one reports through `vibeconsole statusline`.
                    Some((id, Some(_))) => Some((id, false)),
                    None => None,
                },
                None => None,
            };
            rows.push((name.clone(), id, own, started.then_some(launch)));
        }
        for (folder, ids) in &self.folder_ids {
            let id = match &ids[..] {
                [(id, kind, _)] if !id.is_empty() => Some((id.clone(), *kind == "codex")),
                _ => None,
            };
            rows.push((folder.clone(), id, false, None));
        }
        self.contexts.clear();
        for (key, id, agent, launch) in rows {
            let started = launch.as_deref().map(|launch| (key.as_str(), launch));
            let found = (id
                .and_then(|(id, codex)| self.session_numbers(&dir, &id, codex, started)))
            .or_else(|| agent.then(|| self.agent_context(&dir, &key)).flatten());
            if let Some(found) = found {
                self.contexts.insert(key, found);
            }
        }
    }
    /// A transcript's tokens so far, new lines only.
    fn transcript_tokens(&mut self, path: Option<PathBuf>) -> Option<u64> {
        let path = path?;
        let cache = self.token_cache.entry(path.clone()).or_default();
        crate::status::transcript_tokens(&path, cache).ok()
    }
    /// v9 ticket 03: session `id`'s numbers: Claude's status line's, or (`codex`) its Codex
    /// session file's, found under the Codex home that session runs with (`agent`: as in `session_home`).
    fn session_numbers(
        &mut self,
        dir: &Path,
        id: &str,
        codex: bool,
        agent: Option<(&str, &str)>,
    ) -> Option<(Numbers, std::time::SystemTime)> {
        if !codex {
            let (mut found, at) = numbers::read_claude(dir, id)?;
            if found.transcript.is_some() {
                found.tokens = self.transcript_tokens(found.transcript.clone());
            }
            return Some((found, at));
        }
        let file = match self.codex_files.get(id) {
            Some(file) => file.clone(),
            None => {
                // ponytail: a Codex session whose file isn't there yet is looked for again
                // every 30 s, each time through every day folder of its Codex home.
                if (self.codex_missing.get(id))
                    .is_some_and(|at| at.elapsed() < Duration::from_secs(30))
                {
                    return None;
                }
                let sessions = self.codex_sessions.clone()?;
                let (home, ask) = (sessions.parent()?, self.ask_processes);
                let sessions =
                    numbers::session_home(dir, (id, "codex"), agent, home, ask).join("sessions");
                let Some(file) = numbers::codex_file(&sessions, id) else {
                    self.codex_missing.insert(id.to_owned(), Instant::now());
                    return None;
                };
                self.codex_files.insert(id.to_owned(), file.clone());
                file
            }
        };
        let read = self.codex_reads.entry(file.clone()).or_default();
        // Review: a failed read keeps what was read before.
        let _ = numbers::read_codex(&file, read);
        let found = read.numbers.clone();
        let at = std::fs::metadata(&file).ok()?.modified().ok()?;
        (found != Numbers::default()).then_some((found, at))
    }
    /// v7.7 ticket 162: a tmux agent's own context file (its status line with
    /// `VIBECONSOLE_AGENT`), when no session's numbers are known.
    fn agent_context(
        &mut self,
        dir: &Path,
        name: &str,
    ) -> Option<(Numbers, std::time::SystemTime)> {
        let context = crate::status::read_context(dir, name)?;
        let file = crate::status::context_file(dir, name);
        let at = std::fs::metadata(file).ok()?.modified().ok()?;
        let tokens = self.transcript_tokens(context.transcript.clone());
        let found = Numbers {
            used: context.used,
            size: context.size,
            tokens,
            transcript: context.transcript,
            ..Numbers::default()
        };
        Some((found, at))
    }
    /// v7.7 ticket 161: each agent's state change time and busy seconds, at `now` (the status
    /// refresh calls it; tests pass a clock).
    pub fn track(&mut self, now: Instant, lights: &Lights) -> Vec<Duration> {
        let elapsed = now
            .saturating_duration_since(self.tracked_at)
            .min(Duration::from_secs(5));
        self.tracked_at = now;
        let slot = now.saturating_duration_since(self.started).as_secs() / 450;
        let states = (self.states.iter().map(|(n, _, s)| (n.clone(), *s)))
            .chain((lights.sessions.iter()).map(|(f, s, _)| (folder_name(f).to_owned(), *s)))
            .collect::<Vec<_>>();
        let mut answered = Vec::new();
        for (name, state) in states {
            let since = self.since.entry(name.clone()).or_insert((state, now));
            if since.0 != state {
                // v7.7 ticket 164: needs you → anything else is an answer.
                if since.0.asks() && state != AgentState::StatusUnknown {
                    answered.push(now.saturating_duration_since(since.1));
                }
                *since = (state, now);
            }
            if state.is_busy() {
                let busy = self.busy.entry(name).or_default();
                match busy.back_mut() {
                    Some((at, secs)) if *at == slot => *secs += elapsed.as_secs() as u32,
                    _ => busy.push_back((slot, elapsed.as_secs() as u32)),
                }
                while busy.front().is_some_and(|(at, _)| *at + 7 < slot) {
                    busy.pop_front();
                }
            }
        }
        answered
    }
    /// Settles `states`, read from the agents' own reports just now. `hosted`: Orca
    /// agents' states by their own hook sessions, whose process still runs.
    pub fn settle(
        &mut self,
        hosted: &[crate::status::Hosted],
        lights: &Lights,
        tmux_there: impl Fn(&str) -> Option<bool>,
    ) {
        self.report_ages.clear();
        self.hook_ids = (self.orca_places.iter())
            .filter_map(|(name, place)| Some((name.clone(), hook_session(place.live()?.0))))
            .collect();
        self.said.clone_from(&self.folder_said);
        for i in 0..self.states.len() {
            let name = &self.states[i].0;
            let age = crate::status::report_age(name);
            let unknown = (AgentState::StatusUnknown, None);
            let mut said = age.map(|_| Said {
                from: match self.places.get(i) {
                    Some((host, _)) if host.backend().threads => Source::AppServer,
                    _ => Source::Hook,
                },
                reason: None,
            });
            let (state, old) = match self.heard(i, hosted, &tmux_there) {
                Heard::State(state, by, at) => {
                    said = Some(by);
                    match at {
                        Some(at) => self.report_times.insert(name.clone(), at),
                        None => self.report_times.remove(name),
                    };
                    (state, None)
                }
                Heard::Old(age) => (AgentState::StatusUnknown, Some(age)),
                Heard::Nothing if age.is_some_and(|age| age >= self.stale_after) => {
                    (AgentState::StatusUnknown, age)
                }
                // Only Orca knows whether an agent of its that never reported runs.
                _ if age.is_none() && self.orca_places.contains_key(name) => unknown,
                _ => (self.states[i].2, None),
            };
            if let Some(age) = old {
                self.report_ages.insert(name.clone(), age);
            }
            if let Some(said) = said.filter(|_| state != AgentState::StatusUnknown) {
                self.said.insert(name.clone(), said);
            }
            self.states[i].2 = state;
        }
        // Outside sessions: `hear` already settled them; only a hook's goes unknown.
        let folders = (lights.sessions.iter())
            .filter(|(_, state, _)| *state == AgentState::StatusUnknown)
            .map(|(folder, ..)| folder.clone())
            .collect::<Vec<_>>();
        for folder in folders {
            let ids = self.folder_ids.get(&folder).into_iter().flatten();
            let age = (ids.filter_map(|(id, ..)| crate::status::session_said(id)))
                .map(|(_, age)| age)
                .min();
            if let Some(age) = age {
                self.report_ages.insert(folder, age);
            }
        }
    }
    fn heard(
        &self,
        agent: usize,
        hosted: &[crate::status::Hosted],
        tmux_there: impl Fn(&str) -> Option<bool>,
    ) -> Heard {
        use mappings::Host;
        let (name, window, _) = &self.states[agent];
        let by = |from: Source, state| Heard::State(state, from.into(), None);
        let hook = |state, age| {
            let at = SystemTime::now().checked_sub(age);
            Heard::State(state, Source::Hook.into(), at)
        };
        let orca = |state| by(Source::Orca, state);
        match self.places.get(agent).map_or(Host::Tmux, |p| p.0) {
            Host::Orca => match self.orca_places.get(name) {
                Some(OrcaPlace::NotRunning) => orca(AgentState::NotRunning),
                Some(OrcaPlace::OtherFolder(_)) => orca(AgentState::OtherFolder),
                Some(OrcaPlace::Ended) => orca(AgentState::SessionEnded),
                Some(OrcaPlace::Live(live, _))
                    if live.report().is_some() || live.signal.is_some() =>
                {
                    // The host's word wins over our hook as old; its status signal is the
                    // agent's own and wins over both.
                    match orca_report(live, self.hook_ids.get(name).cloned().flatten()) {
                        Some(report) => report.into(),
                        None => Heard::There,
                    }
                }
                place => match hosted.iter().find(|(n, ..)| n == name) {
                    // Too old for itself; Orca having it there still makes it count.
                    Some((_, AgentState::StatusUnknown, id)) => {
                        match (crate::status::session_said(id), place) {
                            (Some((state, age)), Some(OrcaPlace::Live(..))) => hook(state, age),
                            (Some((_, age)), _) => Heard::Old(age),
                            (None, _) => Heard::Nothing,
                        }
                    }
                    // Its state and time read together.
                    Some((_, state, id)) => match crate::status::session_said(id) {
                        Some((state, age)) => hook(state, age),
                        None => by(Source::Hook, *state),
                    },
                    None if matches!(place, Some(OrcaPlace::Live(..))) => Heard::There,
                    None => Heard::Nothing,
                },
            },
            Host::OrcaBot => match self.bots.get(name) {
                // Only Orca's word: a state file of this name is another program's. Orca doesn't
                // say when you read a finished chat, so one is at rest once it is old, or gone to
                // or sent to from here since (`to_idle` writes that down).
                Some((_, report)) => {
                    let mut report = report.clone();
                    let old = || report.at.elapsed().is_ok_and(|age| age >= self.stale_after);
                    let attended = || {
                        crate::status::read(name) == AgentState::Idle
                            && crate::status::report_age(name)
                                .is_some_and(|age| report.at.elapsed().is_ok_and(|said| age < said))
                    };
                    if report.state == AgentState::Finished && (old() || attended()) {
                        report.state = AgentState::Idle;
                    }
                    report.into()
                }
                None => Heard::NotAsked,
            },
            Host::Tmux => match tmux_there(name) {
                Some(true) => Heard::There,
                Some(false) => Heard::Nothing,
                None => Heard::NotAsked,
            },
            Host::Herdr if crate::herdr::core() => {
                self.seen(name, Source::Herdr, crate::herdr::seen(window))
            }
            // herdr's list gives no time, so a fresh report of ours is taken as the newer.
            Host::Herdr => match crate::status::herdr_state(name) {
                None => Heard::Nothing,
                Some(AgentState::StatusUnknown) => Heard::There,
                Some(_)
                    if crate::status::report_age(name).is_some_and(|a| a < self.stale_after) =>
                {
                    Heard::There
                }
                Some(state) => by(Source::Herdr, state),
            },
            Host::T3 => match crate::t3::seen(name) {
                None => Heard::NotAsked,
                Some(crate::t3::Seen::NotRunning) => by(Source::T3, AgentState::NotRunning),
                Some(crate::t3::Seen::Unknown) => by(Source::T3, AgentState::StatusUnknown),
                Some(crate::t3::Seen::Thread(thread)) => {
                    let Report { state, at, .. } = thread.report;
                    // Going to a finished agent attends to it (`to_idle` writes that down); T3
                    // keeps saying finished until its next turn.
                    let attended = crate::status::read(name) == AgentState::Idle
                        && (crate::status::report_age(name))
                            .is_some_and(|age| at.elapsed().is_ok_and(|said| age < said));
                    let attended = state == AgentState::Finished
                        && if attended {
                            // Kept past a reboot; not kept, this session's own mark still counts.
                            if !crate::t3::attended(name, &thread.run) {
                                let _ = crate::t3::attend(name, &thread.run);
                            }
                            true
                        } else {
                            crate::t3::attended(name, &thread.run)
                        };
                    match state {
                        AgentState::Finished if attended => Report {
                            state: AgentState::Idle,
                            reason: None,
                            ..thread.report
                        }
                        .into(),
                        _ => thread.report.into(),
                    }
                }
            },
            Host::Rex => self.seen(name, Source::Rex, crate::rex::seen(window)),
            // Not running is already its state (`agent_state`).
            Host::AppServer => match crate::app_server::running(name) {
                Some(_) => Heard::There,
                None => Heard::NotAsked,
            },
        }
    }
    /// What Rex or herdr-core last said of agent `name`, beside its own hook's report.
    fn seen(&self, name: &str, from: Source, seen: Option<crate::rex::Seen>) -> Heard {
        use crate::rex::Seen;
        let (state, reason) = match seen {
            None => return Heard::NotAsked,
            Some(Seen::NotInstalled) => {
                (AgentState::NotRunning, Some(crate::rex::NO_REX.to_owned()))
            }
            Some(Seen::NotRunning) => (AgentState::NotRunning, None),
            // It couldn't be asked: the agent's own report, with its age, is what there is.
            Some(Seen::Unknown) if crate::status::report_age(name).is_some() => {
                return Heard::Nothing;
            }
            Some(Seen::Unknown) => (AgentState::StatusUnknown, None),
            Some(Seen::Running(signal)) => {
                return match with_own_hook(name, signal, self.stale_after) {
                    None => Heard::There,
                    Some(report) => report.into(),
                };
            }
        };
        Heard::State(state, Said { from, reason }, None)
    }
    /// ` · WORKING`-style words for a page: the state, and an old report's age.
    pub fn state_text(&self, name: &str, state: AgentState) -> String {
        match self.report_ages.get(name) {
            Some(age) => format!("{}, last report {}", state.label(), age_text(*age)),
            None => state.label().into(),
        }
    }
}

/// One row of the Live Agents pane (v7.7 ticket 151). `host` is None for a session found by
/// Status light sources: VibeConsole can't go to it.
#[derive(Clone, Debug)]
pub struct AgentRow {
    pub name: String,
    pub project: String,
    pub folder: Option<String>,
    pub workspace: Option<String>,
    pub window: String,
    pub state: AgentState,
    pub host: Option<mappings::Host>,
    /// v7.7 ticket 161: how long it has waited for you (needs input, decision, finished).
    pub wait: Option<Duration>,
    /// v7.7 ticket 161: how busy it was in each 7½ minutes of the last hour (▁▃▅█).
    pub hour: String,
    /// v7.7 ticket 162: percent of the context used, tokens so far; `None`
    /// for an agent that doesn't report them. v9 ticket 03: all its session's numbers, and
    /// how old they are.
    pub context: Option<(Numbers, Duration)>,
    /// v9 ticket 03: how long it has been in its state.
    pub in_state: Option<Duration>,
    /// v9 ticket 19: who said its state, and why.
    pub said: Option<Said>,
    /// v9 ticket 24: it is closed once it has finished.
    pub closes: bool,
    /// Shows one VibeConsole didn't start, where it runs.
    pub go: Option<Action>,
}
impl AgentRow {
    /// `agent` before anything is known of it.
    pub fn unknown(agent: &mappings::Agent) -> Self {
        Self {
            name: agent.name.clone(),
            project: String::new(),
            folder: None,
            workspace: None,
            window: agent.window.clone(),
            state: AgentState::StatusUnknown,
            host: Some(agent.host),
            wait: None,
            hour: String::new(),
            context: None,
            in_state: None,
            said: None,
            closes: false,
            go: None,
        }
    }
}
/// An agent's own signal beside its hook's last report, which may also be that the user went to
/// it (`to_idle`): that counts however long ago, another old one only without a signal.
fn with_hook(
    signal: Option<Report>,
    hook: Option<(Duration, AgentState)>,
    stale_after: Duration,
) -> Option<Report> {
    let hook = hook
        .filter(|(age, state)| signal.is_none() || *state == AgentState::Idle || *age < stale_after)
        .and_then(|(age, state)| {
            Some(Report {
                state,
                reason: None,
                at: std::time::SystemTime::now().checked_sub(age)?,
                timed: true,
                from: Source::Hook,
            })
        });
    newest(hook.into_iter().chain(signal))
}
/// The newer of an agent's own signal and its hook's last report.
pub(crate) fn with_own_hook(
    name: &str,
    signal: Option<Report>,
    stale_after: Duration,
) -> Option<Report> {
    let hook = crate::status::report_age(name).map(|age| (age, crate::status::read(name)));
    with_hook(signal, hook, stale_after)
}
/// The newest of what `live`'s hook session (`hook`), Orca and its own status signal said.
pub(crate) fn orca_report(
    live: &crate::status::OrcaSession,
    hook: Option<String>,
) -> Option<Report> {
    let reports = [hook_report(hook), live.report(), live.signal.clone()];
    newest(reports.into_iter().flatten())
}
/// `live`'s own hook session, by its Orca pane. Reads every session file.
pub(crate) fn hook_session(live: &crate::status::OrcaSession) -> Option<String> {
    let dir = crate::status::state_dir().ok()?;
    crate::status::orca_last_session_in(&dir, &live.pane, &live.kind)
}
fn hook_report(id: Option<String>) -> Option<Report> {
    let (state, age) = crate::status::session_said(&id?)?;
    Some(Report {
        state,
        reason: None,
        at: std::time::SystemTime::now().checked_sub(age)?,
        timed: true,
        from: Source::Hook,
    })
}
/// v9 ticket 03: `Opus 4.6 · $1.24 · 3 min ago`: the model, the cost so far, the numbers' age.
pub fn numbers_text(numbers: &Numbers, age: Duration) -> String {
    format!(
        "{} · {} · {}",
        numbers.model.as_deref().unwrap_or("—"),
        numbers.cost.map_or("—".into(), |c| format!("${c:.2}")),
        age_text(age)
    )
}
/// v9 ticket 03: how old numbers are, in whole minutes (an idle screen redraws at most once
/// a minute): `under a minute ago`, `3 min ago`, `2 h ago`.
pub fn age_text(age: Duration) -> String {
    if age < Duration::from_secs(60) {
        return "under a minute ago".into();
    }
    format!("{} ago", wait_text(Some(age), false).trim_start())
}
/// v9 ticket 03: a reset time: `18:30` within a day, else `Fri 09:00`.
pub fn reset_text(resets: u64, now: u64) -> String {
    if resets <= now + 24 * 3600 {
        return clock(resets);
    }
    let day = local(resets).map_or("", |at| {
        ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"][at.weekday]
    });
    format!("{day} {}", clock(resets))
}
/// v9 ticket 03: each account's limits once, from its newest report: `Claude · 5h 58% left,
/// resets 18:30 · week 80% left, resets Fri 09:00 · 3 min ago`. A window past its reset is
/// left out (what is left then isn't known); an account with none left says nothing.
pub fn account_lines(
    reports: &BTreeMap<String, (Numbers, std::time::SystemTime)>,
    now: std::time::SystemTime,
) -> Vec<String> {
    let mut newest: BTreeMap<&str, (&Numbers, std::time::SystemTime)> = BTreeMap::new();
    for (numbers, at) in reports.values() {
        let Some(account) = numbers.account.as_deref() else {
            continue;
        };
        if numbers.limits.is_empty() || newest.get(account).is_some_and(|(_, seen)| seen >= at) {
            continue;
        }
        newest.insert(account, (numbers, *at));
    }
    let secs = now
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let codex_accounts = newest.keys().filter(|a| a.starts_with("codex")).count();
    (newest.iter())
        .filter_map(|(account, (numbers, at))| {
            let label = match account.split_once(':') {
                Some(("claude", dir)) if dir.ends_with("/.claude") => "Claude".to_owned(),
                Some(("claude", dir)) => format!("Claude ({})", folder_name(dir)),
                Some(("codex", home)) if codex_accounts > 1 && home.starts_with('/') => {
                    format!("Codex ({})", folder_name(home))
                }
                Some(("codex", id)) if codex_accounts > 1 => {
                    let tail: String = id
                        .chars()
                        .rev()
                        .take(4)
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                        .collect();
                    format!("Codex …{tail}")
                }
                _ if account.starts_with("codex") => "Codex".to_owned(),
                _ => return None,
            };
            let windows = (numbers.limits.iter())
                .filter(|l| l.resets > secs)
                .map(|l| {
                    format!(
                        "{} {}% left, resets {}",
                        l.name,
                        100 - l.used.min(100),
                        reset_text(l.resets, secs)
                    )
                })
                .collect::<Vec<_>>();
            let age = now.duration_since(*at).unwrap_or_default();
            (!windows.is_empty())
                .then(|| format!("{label} · {} · {}", windows.join(" · "), age_text(age)))
        })
        .collect()
}
/// v7.7 ticket 162: `▰▰▰▱▱ 62%`, or `—`.
pub fn context_text(used: Option<u8>) -> String {
    match used {
        Some(p) => {
            let filled = usize::from(p.min(100) + 10) / 20;
            format!("{}{} {p}%", "▰".repeat(filled), "▱".repeat(5 - filled))
        }
        None => "—".into(),
    }
}
/// v7.7 ticket 162: `1.4M`, `240k`, `950`, or `—`.
pub fn tokens_text(tokens: Option<u64>) -> String {
    match tokens {
        Some(t) if t >= 1_000_000 => format!("{:.1}M", t as f64 / 1e6),
        Some(t) if t >= 1_000 => format!("{}k", t / 1000),
        Some(t) => t.to_string(),
        None => "—".into(),
    }
}
/// v7.7 ticket 161: a wait as `40s`, `4m`, `1h` (short) or `40 s`, `4 min`, `1 h`.
pub fn wait_text(wait: Option<Duration>, short: bool) -> String {
    let Some(wait) = wait else {
        return String::new();
    };
    let secs = wait.as_secs();
    let (n, unit) = match secs {
        0..60 => (secs, if short { "s" } else { " s" }),
        60..3600 => (secs / 60, if short { "m" } else { " min" }),
        _ => (secs / 3600, if short { "h" } else { " h" }),
    };
    format!(" {n}{unit}")
}
/// `folder` with the home folder as `~`.
pub fn tilde(folder: &str) -> String {
    match std::env::var("HOME") {
        Ok(home)
            if !home.is_empty()
                && folder
                    .strip_prefix(&home)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('/')) =>
        {
            format!("~{}", &folder[home.len()..])
        }
        _ => folder.to_owned(),
    }
}
impl AgentRow {
    /// The folder with the home folder as `~`, or `—` (a herdr agent without one).
    pub fn place(&self) -> String {
        let Some(folder) = self.folder.as_ref().or(self.workspace.as_ref()) else {
            return "—".into();
        };
        tilde(folder)
    }
    pub fn place_suffix(&self) -> &'static str {
        if self.folder.is_none() && self.workspace.is_some() {
            " (workspace)"
        } else {
            ""
        }
    }
}
/// The program that `launch` runs, by its file name.
pub(crate) fn program_of(launch: &str) -> Option<&str> {
    let program = (launch.split_whitespace()).find(|word| *word != "env" && !word.contains('='));
    program.and_then(|p| Path::new(p).file_name()?.to_str())
}
/// v7.9 ticket 02: an agent's own state file. Only a tmux agent's hooks write it, so only
/// there does no file mean not running; Orca and herdr places decide the rest.
pub fn agent_state(agent: &mappings::Agent) -> AgentState {
    // Only Orca knows what its bot does.
    if agent.host.backend().bots {
        return AgentState::StatusUnknown;
    }
    // v7.9 ticket 149: an app-server agent runs only while this process holds its server;
    // while a start or prompt is under way, what its turns last reported (no file: not-running).
    if agent.host.backend().threads {
        match crate::app_server::running(&agent.name) {
            Some(false) => return AgentState::NotRunning,
            None => return crate::status::read(&agent.name),
            Some(true) => {}
        }
    }
    match crate::status::read(&agent.name) {
        AgentState::NotRunning if !agent.host.backend().windows => AgentState::Idle,
        state => state,
    }
}
pub fn folder_name(folder: &str) -> &str {
    folder.rsplit('/').find(|p| !p.is_empty()).unwrap_or(folder)
}
/// A folder's project: the name of the nearest folder above it holding `.git` (a folder, or
/// a file in a worktree), else the folder's own name. No git process is started.
pub fn project_of(folder: &str) -> String {
    let path = Path::new(folder);
    path.ancestors()
        .find(|dir| dir.join(".git").exists())
        .and_then(|dir| dir.file_name())
        .map_or_else(
            || folder_name(folder).into(),
            |n| n.to_string_lossy().into(),
        )
}

pub enum OrcaPlace {
    Live(crate::status::OrcaSession, Option<String>),
    NotRunning,
    /// v7.8 ticket 70: live panes of its kind, all outside its folder (their workspaces).
    OtherFolder(Vec<String>),
    /// v7.8 ticket 71: more than one live pane matched (their workspaces); never a guess.
    Several(Vec<String>),
    /// v9 ticket 102: the session chosen for it isn't live; no other is taken.
    Ended,
    /// Orca didn't answer, or the agent's folder is invalid.
    Unknown,
}

impl OrcaPlace {
    pub fn live(&self) -> Option<(&crate::status::OrcaSession, Option<&String>)> {
        match self {
            Self::Live(session, cwd) => Some((session, cwd.as_ref())),
            _ => None,
        }
    }
}

/// Resolve an Orca entry by agent kind and, if set explicitly, workspace.
pub fn orca_places(
    config: &mappings::Config,
    live: Option<&[crate::status::OrcaSession]>,
    hooks: &[crate::status::Session],
) -> BTreeMap<String, OrcaPlace> {
    config
        .agents
        .iter()
        .filter(|a| a.host.backend().workspaces)
        .map(|agent| (agent.name.clone(), orca_place(config, agent, live, hooks)))
        .collect()
}

pub(crate) fn orca_place(
    config: &mappings::Config,
    agent: &mappings::Agent,
    live: Option<&[crate::status::OrcaSession]>,
    hooks: &[crate::status::Session],
) -> OrcaPlace {
    let folder = (agent.project.as_ref())
        .map(|_| config.agent_directory(agent))
        .transpose();
    let (Some(live), Ok(folder)) = (live, folder) else {
        return OrcaPlace::Unknown;
    };
    let chosen =
        (agent.session.as_deref()).map(|id| crate::status::orca_session(live, &agent.launch, id));
    let named = match chosen {
        None => None,
        Some(Ok(Some(named))) => Some(named),
        Some(Ok(None)) => return OrcaPlace::Ended,
        Some(Err(_)) => return OrcaPlace::Unknown,
    };
    let mut panes = live.iter().filter(|pane| {
        if let Some(named) = named {
            return pane.pane == named.pane;
        }
        pane.kind == agent.launch
            && folder
                .as_ref()
                .and_then(Option::as_deref)
                // v7.8 ticket 69: the folder or any folder inside it, by path component.
                .is_none_or(|f| Path::new(&pane.workspace).starts_with(f))
    });
    let Some(pane) = panes.next() else {
        // No folder matches every pane, so this is non-empty only for an agent with a folder.
        let elsewhere = live
            .iter()
            .filter(|pane| pane.kind == agent.launch)
            .map(|pane| pane.workspace.clone())
            .collect::<Vec<_>>();
        return if elsewhere.is_empty() {
            OrcaPlace::NotRunning
        } else {
            OrcaPlace::OtherFolder(elsewhere)
        };
    };
    let others = panes.map(|p| p.workspace.clone()).collect::<Vec<_>>();
    if !others.is_empty() {
        return OrcaPlace::Several([vec![pane.workspace.clone()], others].concat());
    }
    let mut folders = hooks.iter().filter_map(|hook| {
        (hook.pane.as_deref() == Some(&pane.pane)
            && hook.kind == pane.kind
            && Path::new(&hook.cwd).is_absolute()
            && !hook.cwd.chars().any(char::is_control))
        .then_some(&hook.cwd)
    });
    let cwd = folders
        .next()
        .filter(|first| folders.all(|f| f == *first))
        .cloned();
    OrcaPlace::Live(pane.clone(), cwd)
}

/// The controller loop uses the latest result while Orca runs off-thread.
pub fn orca_snapshot() -> Option<Vec<crate::status::OrcaSession>> {
    let live = snapshot(&LIVE, || {
        let ps = orca_json(&["worktree", "ps", "--json"])?;
        Some((crate::status::orca_live_sessions(&ps)?, told(&ps)?))
    });
    live.map(|(live, _)| live)
}
/// Each with the whole reply it came from.
static LIVE: OrcaCache<(Vec<crate::status::OrcaSession>, Arc<Value>)> =
    Mutex::new((None, OrcaKnown::NEW));
static BOTS: OrcaCache<(crate::bots::Bots, Arc<Value>)> = Mutex::new((None, OrcaKnown::NEW));
fn told(ps: &str) -> Option<Arc<Value>> {
    serde_json::from_str(ps).ok().map(Arc::new)
}
/// v9 ticket 188: what Orca last told the open session; kept in memory only.
#[derive(Clone, Debug, Default)]
pub struct OrcaTold {
    /// Its list of conversations (`worktree ps`).
    pub ps: Arc<Value>,
    /// The live terminals it told of; None: it gave no usable answer, or none yet.
    pub live: Option<Vec<crate::status::OrcaSession>>,
    pub bots: Option<crate::bots::Bots>,
    /// v9 ticket 201: its command wasn't found when it was last asked.
    pub missing: bool,
}
static ORCA_MISSING: AtomicBool = AtomicBool::new(false);
/// What the last answers to [`orca_snapshot`] and [`orca_bots_snapshot`] were. Asks nothing.
pub fn orca_told() -> OrcaTold {
    fn last<T: Clone>(cache: &OrcaCache<T>) -> (Option<Instant>, Option<T>) {
        let known = cache.lock().unwrap_or_else(|e| e.into_inner());
        (known.0, known.1.live.clone())
    }
    let ((live_at, live), (bots_at, bots)) = (last(&LIVE), last(&BOTS));
    let ((live, live_ps), (bots, bots_ps)) = (live.unzip(), bots.unzip());
    OrcaTold {
        live,
        // The one asked last: a question ends when no agent needs it any more.
        ps: match bots_at > live_at {
            true => bots_ps.or(live_ps),
            false => live_ps.or(bots_ps),
        }
        .unwrap_or_default(),
        bots,
        missing: ORCA_MISSING.load(Ordering::Relaxed),
    }
}
/// v9 ticket 103: the same, of Orca's bots. Asked only while an agent is one.
// ponytail: `worktree ps` runs a second time for them; share its text if that ever costs.
pub fn orca_bots_snapshot() -> Option<crate::bots::Bots> {
    let bots = snapshot(&BOTS, || {
        let list = orca_json(&["bot", "list", "--json"])?;
        // Half an answer is a missed one: one of those changes nothing.
        let ps = orca_json(&["worktree", "ps", "--json"])?;
        Some((crate::bots::read(&list, Some(&ps))?, told(&ps)?))
    });
    bots.map(|(bots, _)| bots)
}
type OrcaCache<T> = Mutex<(Option<Instant>, OrcaKnown<T>)>;
/// A question this old has no answer any more: both calls of the longest, with their kills, end
/// before it.
const LOST: Duration = Duration::from_secs(15);
/// What `cache` knows; `ask` runs on its own thread, at most every four seconds and never beside
/// one that may still answer.
fn snapshot<T: Clone + Send>(cache: &'static OrcaCache<T>, ask: fn() -> Option<T>) -> Option<T> {
    let mut known = cache.lock().unwrap_or_else(|e| e.into_inner());
    if known.1.asking.is_some_and(|since| since.elapsed() >= LOST) {
        known.1.answered(None);
    }
    if known.1.asking.is_none()
        && known
            .0
            .is_none_or(|last| last.elapsed() >= Duration::from_secs(4))
    {
        let now = Instant::now();
        (known.0, known.1.asking) = (Some(now), Some(now));
        std::thread::spawn(move || {
            let answer = ask();
            let mut known = cache.lock().unwrap_or_else(|e| e.into_inner());
            // A lost one's answer comes too late.
            if known.1.asking == Some(now) {
                known.1.answered(answer);
            }
        });
    }
    known.1.live.clone()
}
/// v9 ticket 102: what Orca last said is live. One missed answer keeps it, so a slow moment
/// doesn't put a waiting agent's light out and alert again; the second says nothing is known.
struct OrcaKnown<T> {
    live: Option<T>,
    missed: bool,
    /// Since when a question is under way.
    asking: Option<Instant>,
}
impl<T> OrcaKnown<T> {
    const NEW: Self = Self {
        live: None,
        missed: false,
        asking: None,
    };
    fn answered(&mut self, answer: Option<T>) {
        let missed = answer.is_none();
        if !missed || self.missed {
            self.live = answer;
        }
        self.missed = missed;
        self.asking = None;
    }
}

/// Orca's live agent panes, or None when its CLI is missing, slow, fails or answers
/// something invalid. Blocks up to 3 s.
pub fn orca_live() -> Option<Vec<crate::status::OrcaSession>> {
    crate::status::orca_live_sessions(&orca_json(&["worktree", "ps", "--json"])?)
}
/// How long Orca gets for its list of bots, in seconds: it waits about 4 itself for a paired
/// computer that is off (v9 tickets 105, 190).
pub const ORCA_ASKED: &str = "10";
/// Orca's answer to what is asked again and again, when it comes in time.
pub(crate) fn orca_json(args: &[&str]) -> Option<String> {
    match args.first() {
        Some(&"bot") => orca_asked(args),
        _ => orca_json_within("2", args),
    }
}
/// Orca's answer to what is asked once, while someone waits for it.
pub fn orca_asked(args: &[&str]) -> Option<String> {
    orca_json_within(ORCA_ASKED, args)
}
fn orca_json_within(seconds: &str, args: &[&str]) -> Option<String> {
    let program = crate::actions::orca_program();
    ORCA_MISSING.store(program.is_err(), Ordering::Relaxed);
    let program = program.ok()?;
    let output = crate::program("timeout")
        .args(["--kill-after=1", seconds, &program])
        .args(args)
        .output()
        .ok()
        .filter(|output| output.status.success())?;
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// `HH:MM` local time for seconds since 1970 (v7.7 ticket 163).
pub fn clock(secs: u64) -> String {
    local(secs).map_or("unknown".into(), |at| {
        format!("{:02}:{:02}", at.hour, at.minute)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Go to is offered for the one agent a folder row stands for, never for one of several: a
    /// hook and herdr or Orca telling of one terminal are one.
    #[test]
    fn a_folder_rows_only_agent_can_be_gone_to() {
        let hook = |pane: Option<&str>, leader| {
            let session = Session {
                state: AgentState::Thinking,
                cwd: "/w/app".into(),
                kind: "claude",
                pane: pane.map(Into::into),
                id: "1".into(),
                said: Source::Hook.into(),
            };
            (session, leader)
        };
        let says = |state, at| Report {
            state,
            reason: None,
            at,
            timed: true,
            from: Source::Herdr,
        };
        let herdr = |at: &str, leader, app: &str| Theirs {
            at: Some(at.into()),
            leader: Some(leader),
            app: Some(app.into()),
            said: crate::status::Outside {
                session: Session {
                    kind: "",
                    id: String::new(),
                    ..hook(None, None).0
                },
                reports: vec![says(AgentState::Thinking, SystemTime::now())],
            },
        };
        let orca = || OrcaSession {
            kind: "claude".into(),
            workspace: "/w/app".into(),
            project: "app".into(),
            pane: "tab:leaf".into(),
            state: AgentState::Thinking,
            id: None,
            title: None,
            updated: None,
            signal: None,
        };
        let row = |hooks: &[(Session, Option<u32>)], theirs: Vec<Theirs>, live| {
            let source = |cwd: &str| Some(cwd.to_owned());
            let mut found = elsewhere(hooks, theirs, live, Duration::from_secs(3600), source);
            let row = found.remove("/w/app").unwrap_or_default();
            assert!(found.is_empty(), "{found:?}");
            (row.name, row.go.map(|go| go.encode()))
        };
        let name = |name: &str| Some(name.to_owned());
        let (t7, t8) = (
            || herdr("t7", 70, "claude-code"),
            || herdr("t8", 80, "codex"),
        );
        let to_t7 = || (name("claude · herdr"), name("herdr-focus:@t7"));
        assert_eq!(row(&[], vec![t7()], vec![]), to_t7());
        assert_eq!(row(&[hook(None, Some(70))], vec![t7()], vec![]), to_t7());
        // Another terminal's hook, or two in herdr.
        assert_eq!(
            row(&[hook(None, Some(1))], vec![t7()], vec![]),
            (None, None)
        );
        assert_eq!(row(&[hook(None, None)], vec![t7()], vec![]), (None, None));
        assert_eq!(
            row(&[], vec![t7(), t8()], vec![]),
            (name("claude+codex · herdr"), None)
        );
        // One at rest beside it isn't in the row.
        let mut rests = t8();
        rests.said.session.state = AgentState::Idle;
        assert_eq!(row(&[], vec![t7(), rests], vec![]), to_t7());
        // Orca's by its pane; a hook that names none may be another's.
        let to_orca = || (None, name("orca-jump:claude:/w/app"));
        assert_eq!(row(&[], vec![], vec![orca()]), to_orca());
        let own = [hook(Some("tab:leaf"), None)];
        assert_eq!(row(&own, vec![], vec![orca()]), to_orca());
        assert_eq!(row(&[hook(None, None)], vec![], vec![orca()]), (None, None));
        // Its newest word counts, as in the row: its own signal says more than Orca's idle.
        let signals = |state, signal| {
            let mut live = orca();
            (live.state, live.updated) = (state, Some(1_000));
            live.signal = Some(Report {
                state: signal,
                reason: None,
                at: SystemTime::now(),
                timed: true,
                from: Source::Signal,
            });
            live
        };
        let asks = || signals(AgentState::Idle, AgentState::NeedsInput);
        assert_eq!(row(&[], vec![], vec![asks()]), to_orca());
        assert_eq!(row(&[], vec![t7()], vec![asks()]), (None, None));
        let rests = signals(AgentState::Thinking, AgentState::Idle);
        assert_eq!(row(&[], vec![t7()], vec![rests]), to_t7());
        // Two hook sessions in one terminal are its one agent's.
        let twice = [hook(None, Some(70)), hook(None, Some(70))];
        assert_eq!(row(&twice, vec![t7()], vec![]), to_t7());
        let twice = [own[0].clone(), own[0].clone()];
        assert_eq!(row(&twice, vec![], vec![orca()]), to_orca());
        // A hook's old word doesn't count once its app says it rests.
        let dir = crate::status::state_dir().unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("session-elsewhere-old"), "thinking\t/w/app\t1\n").unwrap();
        let said = |pane, leader| {
            let (mut session, leader) = hook(pane, leader);
            session.id = "elsewhere-old".into();
            [(session, leader)]
        };
        let now = SystemTime::now() + Duration::from_millis(50);
        let mut rests = t8();
        rests.said.session.state = AgentState::Idle;
        rests.said.reports = vec![says(AgentState::Idle, now)];
        assert_eq!(
            row(&said(None, Some(80)), vec![t7(), rests], vec![]),
            to_t7()
        );
        let mut rests = signals(AgentState::Thinking, AgentState::Idle);
        rests.signal.as_mut().unwrap().at = now;
        assert_eq!(
            row(&said(Some("tab:leaf"), None), vec![t7()], vec![rests]),
            to_t7()
        );
        // Nothing says where a hook alone runs.
        assert_eq!(row(&[hook(None, Some(1))], vec![], vec![]), (None, None));
    }

    /// v9 ticket 22: a finished agent the user went to never lights up again by itself.
    #[test]
    fn gone_to_stays_gone_to_and_an_old_hook_yields_to_the_signal() {
        let minutes = |n: u64| Duration::from_secs(n * 60);
        let said = |state, ago| Report {
            state,
            reason: None,
            at: std::time::SystemTime::now() - minutes(ago),
            timed: true,
            from: Source::Signal,
        };
        let state = |signal, hook| with_hook(signal, hook, minutes(30)).map(|r| r.state);
        let done = || Some(said(AgentState::Finished, 95));
        assert_eq!(
            state(done(), Some((minutes(90), AgentState::Idle))),
            Some(AgentState::Idle)
        );
        assert_eq!(
            state(done(), Some((minutes(90), AgentState::Thinking))),
            Some(AgentState::Finished)
        );
        let again = Some(said(AgentState::Finished, 1));
        assert_eq!(
            state(again, Some((minutes(90), AgentState::Idle))),
            Some(AgentState::Finished)
        );
        assert_eq!(state(None, None), None);
    }

    /// v9 ticket 190: Orca may take longer than the time between two questions.
    #[test]
    fn a_slow_orca_is_never_asked_twice_at_once() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        static ASKED: AtomicUsize = AtomicUsize::new(0);
        static ANSWERS: AtomicBool = AtomicBool::new(false);
        static CACHE: OrcaCache<u8> = Mutex::new((None, OrcaKnown::NEW));
        let look = || {
            snapshot(&CACHE, || {
                ASKED.fetch_add(1, Ordering::SeqCst);
                while !ANSWERS.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Some(7)
            })
        };
        let due = || CACHE.lock().unwrap().0 = None;
        let until = |is: &dyn Fn() -> bool| {
            let end = Instant::now() + Duration::from_secs(5);
            while !is() {
                assert!(Instant::now() < end);
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        assert_eq!(look(), None);
        until(&|| ASKED.load(Ordering::SeqCst) == 1);
        due();
        assert_eq!(look(), None);
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(ASKED.load(Ordering::SeqCst), 1);
        ANSWERS.store(true, Ordering::SeqCst);
        until(&|| CACHE.lock().unwrap().1.asking.is_none());
        due();
        assert_eq!(look(), Some(7));
        until(&|| ASKED.load(Ordering::SeqCst) == 2);
        // One that never ends counts as missed, and another is asked; the second says unknown.
        until(&|| CACHE.lock().unwrap().1.asking.is_none());
        ANSWERS.store(false, Ordering::SeqCst);
        for (asked, says) in [(3, Some(7)), (4, Some(7)), (5, None)] {
            due();
            CACHE.lock().unwrap().1.asking = match asked {
                3 => None,
                _ => Instant::now().checked_sub(LOST),
            };
            assert_eq!(look(), says, "{asked}");
            until(&|| ASKED.load(Ordering::SeqCst) == asked);
        }
        // Those lost answer in the end; only the last one's counts.
        ANSWERS.store(true, Ordering::SeqCst);
        until(&|| CACHE.lock().unwrap().1.live == Some(7));
    }

    /// v9 ticket 102: one missed answer from Orca keeps what was known, so a waiting agent's light
    /// doesn't go out and alert again; a second says nothing is known.
    #[test]
    fn one_missed_answer_from_orca_changes_nothing() {
        let live = Some(Vec::new());
        let mut known = OrcaKnown::NEW;
        let mut after = |answer: Option<Vec<crate::status::OrcaSession>>| {
            known.answered(answer);
            known.live.is_some()
        };
        assert!(!after(None));
        assert!(after(live.clone()));
        assert!(after(None));
        assert!(after(live));
        assert!(after(None));
        assert!(!after(None));
    }
}

//! v9 ticket 106: why an agent is missing or looks wrong: `vibeconsole doctor --all`'s line for each
//! agent, with what Orca reports for it and the one cause, which its menu in the session says too
//! (v9 ticket 192). The states are 3 Agents' own ([`Seen`]). It only reads, and a cause it can't
//! prove is called unknown.

use crate::actions::Tmux;
use crate::mappings::{Agent, Config};
use crate::needs::{LIMIT, Seen, refused, unanswered};
use crate::session::agents::{
    AgentRow, Agents, OrcaPlace, OrcaTold, orca_json, orca_place, program_of,
};
use crate::session::lights::Lights;
use crate::status::{self, AgentState, OrcaSession, TOOLS, Tool};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    Fine,
    OwnWord,
    NotRunning,
    OtherFolder,
    Several,
    Ended,
    Paused,
    Deleted,
    Hooks,
    NoReport,
    OldReport,
    NoAnswer,
    NotInstalled,
    Folder,
    Unlisted,
    Unknown,
}
impl Cause {
    pub const ALL: [Self; 16] = [
        Self::Fine,
        Self::OwnWord,
        Self::NotRunning,
        Self::OtherFolder,
        Self::Several,
        Self::Ended,
        Self::Paused,
        Self::Deleted,
        Self::Hooks,
        Self::NoReport,
        Self::OldReport,
        Self::NoAnswer,
        Self::NotInstalled,
        Self::Folder,
        Self::Unlisted,
        Self::Unknown,
    ];
    /// Its words in the line and in the skill's table.
    pub const fn words(self) -> &'static str {
        match self {
            Self::Fine => "nothing wrong found",
            Self::OwnWord => "a report other than Orca's counts",
            Self::NotRunning => "not running",
            Self::OtherFolder => "runs only in another folder",
            Self::Several => "several sessions match",
            Self::Ended => "its chosen session ended",
            Self::Paused => "the bot is paused",
            Self::Deleted => "the bot is deleted",
            Self::Hooks => "hooks missing",
            Self::NoReport => "no report yet",
            Self::OldReport => "its last report is old",
            Self::NoAnswer => "its app gave no answer",
            Self::NotInstalled => "its app isn't installed",
            Self::Folder => "its folder can't be used",
            Self::Unlisted => "not in 3 Agents",
            Self::Unknown => "cause unknown",
        }
    }
    /// Whether the label of `state`, beside it in the row, says the same.
    const fn is_said_by(self, state: AgentState) -> bool {
        match self {
            Self::NotRunning => matches!(state, AgentState::NotRunning),
            Self::OtherFolder => matches!(state, AgentState::OtherFolder),
            Self::Paused => matches!(state, AgentState::Paused),
            Self::Deleted => matches!(state, AgentState::Gone),
            Self::OldReport => true, // `Agents::state_text` tells its age
            _ => false,
        }
    }
    /// "": there is nothing to fix.
    pub const fn fix(self) -> &'static str {
        match self {
            Self::Fine | Self::OwnWord => "",
            Self::NotRunning => {
                "send it a prompt; that starts it (an Orca agent needs its folder set; start one in the older herdr yourself)"
            }
            Self::OtherFolder => {
                "start it in its own folder, or change its folder with Edit in 3 Agents"
            }
            Self::Several => {
                "set or narrow its folder with Edit, or pick its session with Choose session, in 3 Agents"
            }
            Self::Ended => "pick another session with Choose session in 3 Agents",
            Self::Paused => "resume the bot in Orca",
            Self::Deleted => {
                "pick another bot with Edit, or take the agent out with Remove, in 3 Agents"
            }
            Self::Hooks => {
                "install them in 3 Agents › Reporting, on its program's row, then restart the agent"
            }
            Self::NoReport => {
                "restart it if it ran before its hooks were installed, then send it a prompt; Codex asks once to trust them"
            }
            Self::OldReport => "send it a prompt; its next report counts again",
            Self::NoAnswer => "open that app, then run `vibeconsole doctor --all` again",
            Self::NotInstalled => "install it; 8 System › What works here names what is missing",
            Self::Folder => "set its folder with Edit in 3 Agents",
            Self::Unlisted => "say \"add yourself to VibeConsole\" in it, or add it in 3 Agents",
            Self::Unknown => "look at the agent where it runs",
        }
    }
}
type There<'a> = Box<dyn FnMut(&Agent) -> Option<bool> + 'a>;
/// The facts of this computer that [`Seen`] has not.
pub struct Here<'a> {
    pub installed: &'a dyn Fn(&str) -> bool,
    /// [`Tool::hooks_status`].
    pub hooks: &'a dyn Fn(Tool) -> String,
    /// [`there`].
    there: There<'a>,
    /// [`refused`].
    refused: &'a dyn Fn(&Agent) -> bool,
}
fn installed(program: &str) -> bool {
    match program {
        // GNOME's screen reader has Orca IDE's name. A test finds no program of the user's.
        "orca" if !cfg!(any(test, feature = "fakes")) => crate::actions::orca_program().is_ok(),
        name => crate::installed(name).is_some(),
    }
}
impl<'a> Here<'a> {
    fn of_this_computer(tmux: Tmux<'a>) -> Self {
        Self {
            installed: &installed,
            hooks: &|tool| match tool.program {
                // Nor reads the user's hooks.
                "codex" if cfg!(any(test, feature = "fakes")) => "a status hooks: missing".into(),
                _ if cfg!(any(test, feature = "fakes")) => "a status hooks: installed".into(),
                _ => tool.hooks_status(),
            },
            there: Box::new(move |agent| there(agent, tmux)),
            refused: &refused,
        }
    }
}
type Why = (Cause, String);
/// The cause and its fix, in one line.
fn cause_and_fix((cause, detail): Why) -> String {
    let detail = match detail.is_empty() {
        true => detail,
        false => format!(": {detail}"),
    };
    let fix = match cause.fix() {
        "" => String::new(),
        fix => format!(" · fix: {fix}"),
    };
    format!("{}{detail}{fix}", cause.words())
}
/// v9 ticket 192: since when each agent's app hasn't told of it, for [`now`]; after each refresh.
pub fn time_silence(agents: &mut Agents, config: &Config, orca: &OrcaTold) {
    let silent = |agent: &&Agent| match agent.host.backend() {
        host if host.workspaces => orca.live.is_none(),
        host if host.bots => orca.bots.is_none(),
        _ => unanswered(agent),
    };
    let before = std::mem::take(&mut agents.silent);
    agents.silent = (config.agents.iter().filter(silent))
        .map(|agent| {
            let since = before.get(&agent.name).copied();
            (agent.name.clone(), since.unwrap_or_else(Instant::now))
        })
        .collect();
}
/// v9 ticket 192: what is wrong with agent `name` and its fix, for its menu's title, as the open
/// session knows it: only `tmux` and the hooks' files are asked, no other app is waited for.
/// None: nothing to fix.
pub fn now(
    agents: &mut Agents,
    lights: &Lights,
    config: &Config,
    orca: OrcaTold,
    name: &str,
    tmux: Tmux,
) -> Option<String> {
    let agent = config.agents.iter().find(|a| a.name == name)?;
    let mut seen = Seen::known(agents, lights, config, orca);
    if unanswered(agent) {
        seen.late.push(name.into());
    }
    let row = (seen.rows.iter()).find(|r| r.host.is_some() && r.name == name);
    let row = row.cloned().unwrap_or_else(|| AgentRow::unknown(agent));
    let why = seen.known_cause(agent, &row, &mut Here::of_this_computer(tmux));
    *agents = seen.agents;
    let Some(why) = why else {
        let app = agent.host.backend().text;
        return Some(format!(
            "not known yet: waiting for {app}; look again in a moment"
        ));
    };
    (!why.0.fix().is_empty()).then(|| cause_and_fix(why))
}
/// v9 ticket 201: what is wrong with each agent, by its name, for its row: [`now`]'s cause where
/// what the session knows proves it. No app is asked and no file is read: a cause that needs tmux
/// or the hooks' files is left to the menu, as is one that isn't known. One the state's own words
/// say isn't said again.
pub fn in_rows(
    agents: &mut Agents,
    lights: &Lights,
    config: &Config,
    orca: OrcaTold,
) -> BTreeMap<String, &'static str> {
    let missing = orca.missing;
    let mut seen = Seen::known(agents, lights, config, orca);
    let late = config.agents.iter().filter(|agent| {
        let host = agent.host.backend();
        !host.workspaces && !host.bots && seen.agents.silent.contains_key(&agent.name)
    });
    seen.late.extend(late.map(|agent| agent.name.clone()));
    let mut causes = BTreeMap::new();
    for row in seen.rows.iter().filter(|row| row.host.is_some()) {
        let Some(agent) = config.agents.iter().find(|a| a.name == row.name) else {
            continue;
        };
        let unproven = Cell::new(false);
        let mut here = Here {
            installed: &|program| match program {
                "orca" => !missing,
                name => installed(name),
            },
            hooks: &|_| {
                unproven.set(true);
                String::new()
            },
            // Its state is what its app last said.
            there: Box::new(|agent| match row.state {
                _ if agent.host.backend().windows => {
                    unproven.set(true);
                    None
                }
                AgentState::NotRunning => Some(false),
                AgentState::StatusUnknown => {
                    unproven.set(true);
                    None
                }
                _ => Some(true),
            }),
            refused: &|agent| match agent.host.backend().server {
                Some(_) => row.state != AgentState::NotRunning && crate::t3::failed(&agent.name),
                None => refused(agent),
            },
        };
        let why = seen.known_cause(agent, row, &mut here);
        drop(here);
        let Some((cause, _)) = why.filter(|_| !unproven.get()) else {
            continue;
        };
        if !cause.fix().is_empty() && cause != Cause::Unknown && !cause.is_said_by(row.state) {
            causes.insert(agent.name.clone(), cause.words());
        }
    }
    *agents = seen.agents;
    causes
}

impl Seen {
    /// One line for each agent, in 3 Agents' saved order, then what Orca has beside them.
    pub fn why(&self, mut here: Here) -> Vec<String> {
        let line = |who: String, why| format!("{who} · {}", cause_and_fix(why));
        let mut lines = Vec::new();
        for agent in &self.config.agents {
            let Some(row) = (self.rows.iter()).find(|r| r.host.is_some() && r.name == agent.name)
            else {
                continue;
            };
            let state = self.agents.state_text(&row.name, row.state);
            let orca = match self.orca_says(agent) {
                Some(said) => format!(" · Orca: {said}"),
                None => String::new(),
            };
            let who = format!("Agent {} ({}): {state}{orca}", agent.name, agent.runs());
            lines.push(line(who, self.cause(agent, row, &mut here)));
        }
        lines.extend(self.unlisted());
        lines
    }
    /// v9 ticket 193: fills in what no agent made [`Seen::look`] ask Orca for. A line, when Orca
    /// gave no usable answer and no agent's own line says so.
    fn whole_orca(&mut self, orca: &dyn Fn(&[&str]) -> Option<String>) -> Option<String> {
        let ps = orca(&["worktree", "ps", "--json"]);
        if self.live.is_none() {
            self.live = ps.as_deref().and_then(status::orca_live_sessions);
        }
        if self.bots.is_none() && ps.is_some() {
            self.bots = orca(&["bot", "list", "--json"])
                .and_then(|list| crate::bots::read(&list, ps.as_deref()));
        }
        let (live, bots) = (self.live.is_none(), self.bots.is_none());
        let told = self.config.agents.iter().any(|agent| {
            let host = agent.host.backend();
            host.workspaces && live || host.bots && bots
        });
        let what = match (live, bots) {
            _ if told => return None,
            (false, false) => return None,
            (true, true) => "terminals and bots",
            (true, false) => "terminals",
            (false, true) => "bots",
        };
        Some(format!(
            "Orca: its {what} couldn't be listed: it gave no usable answer"
        ))
    }
    /// The session's states are older than `agent`'s settings, or than what Orca said since.
    // ponytail: what herdr, Rex or T3 Code said since isn't compared; the next refresh, within
    // seconds, has it.
    fn behind(&self, agent: &Agent) -> bool {
        let host = agent.host.backend();
        if host.bots {
            let id = agent.session.as_deref().unwrap_or_default();
            let said = self.bots.as_ref().map(|bots| bots.report(id));
            let said = said.map(|said| said.map_or(AgentState::Gone, |report| report.state));
            return (self.agents.bots.get(&agent.name)).map(|(_, report)| report.state) != said;
        }
        if host.workspaces {
            let kind = |place: &OrcaPlace| std::mem::discriminant(place);
            let place = orca_place(&self.config, agent, self.live.as_deref(), &[]);
            return self.agents.orca_places.get(&agent.name).map(kind) != Some(kind(&place));
        }
        let mut states = self.agents.states.iter().zip(&self.agents.places);
        !states.any(|((name, window, _), (host, _))| {
            (name, window, host) == (&agent.name, &agent.window, &agent.host)
        })
    }
    fn orca_says(&self, agent: &Agent) -> Option<String> {
        let host = agent.host.backend();
        if host.bots {
            let bots = self.bots.as_ref();
            return Some(match bots.map(|bots| bots.get(agent.session.as_deref()?)) {
                None => "no answer".into(),
                Some(None) => "no bot with its ID".into(),
                Some(Some(bot)) => {
                    let name = status::one_line(&bot.name);
                    format!("bot \"{name}\", {}", bot.report.state.label())
                }
            });
        }
        if !host.workspaces {
            return None;
        }
        let place = self.agents.orca_places.get(&agent.name);
        Some(match (self.live.as_ref(), place) {
            (None, _) => "no answer".into(),
            (_, Some(OrcaPlace::Live(live, _))) => {
                format!("live in {}, {}", live.workspace, live.state.label())
            }
            (_, Some(OrcaPlace::OtherFolder(all) | OrcaPlace::Several(all))) => {
                format!("live in {}", all.join(", "))
            }
            (Some(_), Some(OrcaPlace::Ended)) => "its chosen session isn't live".into(),
            (Some(_), Some(OrcaPlace::NotRunning)) => {
                format!("no live {} terminal", agent.launch)
            }
            _ => "which terminal is its own can't be told".into(),
        })
    }
    /// [`Self::cause`]; None: not known yet, as the states are older than what it rests on.
    fn known_cause(&self, agent: &Agent, row: &AgentRow, here: &mut Here) -> Option<Why> {
        let why = self.cause(agent, row, here);
        let yet = match why.0 {
            Cause::Fine | Cause::OwnWord | Cause::NotInstalled | Cause::Folder => false,
            Cause::NoAnswer if (here.refused)(agent) => false,
            Cause::NoAnswer => {
                let since = self.agents.silent.get(&agent.name);
                since.is_none_or(|at| at.elapsed() < LIMIT)
            }
            _ => self.behind(agent),
        };
        (!yet).then_some(why)
    }
    fn cause(&self, agent: &Agent, row: &AgentRow, here: &mut Here) -> Why {
        let host = agent.host.backend();
        let bare = |cause| (cause, String::new());
        if !host.programs.iter().any(|name| (here.installed)(name)) {
            return (Cause::NotInstalled, host.programs.join(" or "));
        }
        if self.late.contains(&agent.name) || (here.refused)(agent) {
            return (Cause::NoAnswer, host.text.into());
        }
        if host.bots {
            return self.bots_cause(agent, row);
        }
        if let Err(error) = self.config.agent_directory(agent) {
            return (Cause::Folder, error.to_string());
        }
        if host.workspaces {
            let place = self.agents.orca_places.get(&agent.name);
            match place {
                _ if self.live.is_none() => return (Cause::NoAnswer, "Orca".into()),
                Some(OrcaPlace::NotRunning) => return bare(Cause::NotRunning),
                Some(OrcaPlace::OtherFolder(_)) => {
                    let own = self.config.agent_directory(agent).ok().flatten();
                    return (
                        Cause::OtherFolder,
                        format!("its folder is {}", own.unwrap_or_default()),
                    );
                }
                Some(OrcaPlace::Several(all)) => return (Cause::Several, all.len().to_string()),
                Some(OrcaPlace::Ended) => return bare(Cause::Ended),
                Some(OrcaPlace::Unknown) | None => {
                    return (
                        Cause::Unknown,
                        "a live terminal has no session ID, so its chosen one can't be told".into(),
                    );
                }
                Some(OrcaPlace::Live(live, _)) if row.state != AgentState::StatusUnknown => {
                    return match live.state == row.state {
                        true => bare(Cause::Fine),
                        false => self.own_word(agent),
                    };
                }
                Some(OrcaPlace::Live(..)) => {}
            }
        }
        let old = self.agents.report_ages.contains_key(&agent.name);
        let there = match host.workspaces {
            true => Some(true),
            false => (here.there)(agent),
        };
        if there == Some(false) || row.state == AgentState::NotRunning && !host.windows {
            // Those take no prompt without a folder.
            let folder = self.config.agent_directory(agent).ok().flatten();
            return match host.turns && folder.is_none() {
                true => (Cause::Folder, "it has none".into()),
                false => bare(Cause::NotRunning),
            };
        }
        if there.is_none() {
            let detail = format!(
                "{} didn't answer, or can't tell which one is its own",
                host.text
            );
            return match old {
                true => (Cause::OldReport, detail),
                false => (Cause::Unknown, detail),
            };
        }
        // Without a report a tmux agent says "not running", and one in herdr or Rex "idle".
        let told = self.agents.said.contains_key(&agent.name) || host.turns;
        let known = !matches!(
            row.state,
            AgentState::StatusUnknown | AgentState::NotRunning
        );
        if known && told {
            return bare(Cause::Fine);
        }
        if host.turns {
            // T3 Code and the app server tell it themselves; their agents' hooks don't.
            return match old {
                true => bare(Cause::OldReport),
                false => (Cause::Unknown, format!("{} doesn't say", host.text)),
            };
        }
        let program = program_of(&agent.launch).unwrap_or_default();
        let Some(tool) = TOOLS.into_iter().find(|tool| tool.program == program) else {
            let detail = "VibeConsole has no hooks for its program, and nothing else tells";
            return (Cause::Unknown, detail.into());
        };
        let hooks = (here.hooks)(tool);
        let said = hooks.split_once(" status hooks: ").map_or("", |(_, s)| s);
        // Those that are out of date still report.
        match old {
            _ if said.starts_with("unreadable") => (Cause::Unknown, hooks),
            _ if said.starts_with("missing") => (Cause::Hooks, hooks),
            true => bare(Cause::OldReport),
            false => bare(Cause::NoReport),
        }
    }
    fn own_word(&self, agent: &Agent) -> Why {
        let said = self.agents.said.get(&agent.name);
        let from = said.map(|said| format!("from {}", said.from.text()));
        (Cause::OwnWord, from.unwrap_or_default())
    }
    fn bots_cause(&self, agent: &Agent, row: &AgentRow) -> Why {
        let Some(bots) = &self.bots else {
            return (Cause::NoAnswer, "Orca".into());
        };
        let id = agent.session.as_deref().unwrap_or_default();
        match (bots.get(id), row.state) {
            (_, AgentState::Gone) => (Cause::Deleted, String::new()),
            (_, AgentState::Paused) => (Cause::Paused, String::new()),
            (None, _) => (
                Cause::Unknown,
                "one of Orca's bots has no usable ID, so it may be this one".into(),
            ),
            (Some(_), AgentState::StatusUnknown) => (
                Cause::Unknown,
                "Orca doesn't tell what its chats do; a bot on a paired computer, or one of two with the same name, is like that".into(),
            ),
            (Some(bot), AgentState::Idle) if bot.report.state == AgentState::Finished => (
                Cause::Fine,
                "its last turn is over, and it is old or you went there since".into(),
            ),
            _ => (Cause::Fine, String::new()),
        }
    }
    /// A line for each of Orca's live terminals and bots that no agent stands for.
    fn unlisted(&self) -> Vec<String> {
        let taken = |live: &OrcaSession| {
            self.config.agents.iter().any(|agent| {
                match self.agents.orca_places.get(&agent.name) {
                    Some(OrcaPlace::Live(own, _)) => own.pane == live.pane,
                    // One of them may be the agent's.
                    Some(OrcaPlace::Several(all)) => {
                        agent.launch == live.kind && all.contains(&live.workspace)
                    }
                    Some(OrcaPlace::Unknown) => agent.launch == live.kind,
                    _ => false,
                }
            })
        };
        let live = self.live.iter().flatten().filter(|live| !taken(live));
        let mut found = live
            .map(|live| {
                let state = live.state.label();
                let why = cause_and_fix((Cause::Unlisted, String::new()));
                format!("Orca {} in {}: {state} · {why}", live.kind, live.workspace)
            })
            .collect::<Vec<_>>();
        let known = |id: &str| {
            let mut bots = (self.config.agents.iter()).filter(|a| a.host.backend().bots);
            bots.any(|agent| agent.session.as_deref() == Some(id))
        };
        let bots = (self.bots.iter().flat_map(|bots| &bots.all)).filter(|bot| !known(&bot.id));
        found.extend(bots.map(|bot| {
            let name = status::one_line(&bot.name);
            let how = match bot.home {
                Some(_) => format!(
                    " · fix: tell an agent \"add the {name} bot as an agent\", or add it in 3 Agents"
                ),
                // As Add agent leaves it out.
                None => ": it can't be added: it is on another computer, or has no name of its own"
                    .to_owned(),
            };
            let (state, words) = (bot.report.state.label(), Cause::Unlisted.words());
            format!("Orca bot \"{name}\": {state} · {words}{how}")
        }));
        found
    }
}
/// Whether the agent's own window, terminal or thread is open: tmux is asked now, any other app
/// was before ([`Seen::look`], the session's refresh). None: it doesn't say.
fn there(agent: &Agent, tmux: Tmux) -> Option<bool> {
    let host = agent.host.backend();
    let seen = match agent.host {
        _ if host.windows => return crate::actions::window_alive_by(&agent.window, tmux),
        _ if host.named && !crate::herdr::core() => {
            return Some(status::herdr_state(&agent.name).is_some());
        }
        _ if host.named => crate::herdr::seen(&agent.window),
        _ if host.server.is_some() => {
            return match crate::t3::seen(&agent.name)? {
                crate::t3::Seen::Thread(_) => Some(true),
                crate::t3::Seen::NotRunning => Some(false),
                crate::t3::Seen::Unknown => None,
            };
        }
        host if crate::rex::is(host) => crate::rex::seen(&agent.window),
        _ => return Some(true), // the app server: its state says it
    };
    match seen? {
        crate::rex::Seen::Running(_) => Some(true),
        crate::rex::Seen::NotRunning | crate::rex::Seen::NotInstalled => Some(false),
        crate::rex::Seen::Unknown => None,
    }
}
/// `doctor --all`'s lines.
pub fn lines(config: Config) -> Vec<String> {
    lines_by(config, &orca_json, &mut crate::actions::tmux_status)
}
/// [`lines`], asking through `orca` (each question once) and `tmux`.
pub fn lines_by(
    config: Config,
    orca: &dyn Fn(&[&str]) -> Option<String>,
    tmux: Tmux,
) -> Vec<String> {
    let answers = RefCell::new(BTreeMap::new());
    let orca = |args: &[&str]| {
        let mut answers = answers.borrow_mut();
        let answer = answers.entry(args.join(" "));
        answer.or_insert_with(|| orca(args)).clone()
    };
    let mut seen = Seen::look(config, &orca, &mut *tmux);
    let unsaid = installed("orca").then(|| seen.whole_orca(&orca)).flatten();
    let mut lines = seen.why(Here::of_this_computer(tmux));
    lines.extend(unsaid);
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mappings::Host;
    use crate::projects::Project;
    use serde_json::{Value, json};

    const INSTALLED: &str = "installed (/h/.claude/settings.json)";
    const MISSING: &str = "missing (no /h/.claude/settings.json); Agents can install them";

    fn agent(name: &str, launch: &str, host: Host) -> Agent {
        let mut agent = Agent::new(name, launch, name).unwrap();
        agent.host = host;
        agent
    }
    fn at(folder: &str, mut agent: Agent) -> Agent {
        agent.project = Some(folder.into());
        agent
    }
    fn of(session: &str, mut agent: Agent) -> Agent {
        agent.session = Some(session.into());
        agent
    }
    /// Orca's recorded replies.
    fn recorded() -> Value {
        serde_json::from_str(include_str!("../../testdata/orca-bots.json")).unwrap()
    }
    /// Each agent's line, with `hooks` for every program and the windows `open` in its app (None:
    /// it doesn't answer).
    fn told(agents: Vec<Agent>, orca: &Value, hooks: &str, open: Option<&[&str]>) -> Vec<String> {
        let config = Config {
            agents,
            projects: vec![
                Project::new("app", "/work/app"),
                Project::new("site", "/work/site"),
            ],
            ..Config::default()
        };
        let answer = |args: &[&str]| {
            let reply = &orca[if args[0] == "bot" { "list" } else { "ps" }];
            (!reply.is_null()).then(|| reply.to_string())
        };
        let mut tmux = |args: &[&str]| {
            let open = open.ok_or("no tmux")?;
            Ok((
                true,
                match args[0] {
                    "list-panes" => "0".to_owned(),
                    _ => open
                        .iter()
                        .enumerate()
                        .map(|(at, name)| format!("@{at}\t{name}\n"))
                        .collect(),
                },
            ))
        };
        let seen = Seen::look(config, &answer, &mut tmux);
        seen.why(Here {
            installed: &|name| name != "t3",
            hooks: &|tool| format!("{} status hooks: {hooks}", tool.name),
            refused: &refused,
            there: Box::new(|agent| match agent.host {
                Host::Tmux => there(agent, &mut tmux),
                _ => open.map(|open| open.contains(&agent.name.as_str())),
            }),
        })
    }
    /// The one line of `lines` that has `who`, which must name `cause`, its fix and no other cause.
    fn names(lines: &[String], who: &str, cause: Cause) -> String {
        let mut own = lines.iter().filter(|line| line.contains(who));
        let line = own.next().unwrap_or_else(|| panic!("{who}: {lines:#?}"));
        assert!(own.next().is_none(), "{who}: {lines:#?}");
        let said = |cause: &Cause| {
            let words = line.split(" · ").map(|part| part.split(": ").next());
            words.into_iter().any(|part| part == Some(cause.words()))
        };
        let causes = Cause::ALL.into_iter().filter(said).collect::<Vec<_>>();
        assert_eq!(causes, [cause], "{line}");
        match cause.fix() {
            "" => assert!(!line.contains("fix: "), "{line}"),
            fix => assert!(line.ends_with(&format!(" · fix: {fix}")), "{line}"),
        }
        line.clone()
    }

    #[test]
    fn an_orca_agent_says_what_orca_reports_and_the_one_cause() {
        let mut orca = recorded();
        let pane = |kind: &str, id: &str| {
            json!({"agentType": kind, "orcaSessionId": id, "paneKey": format!("t:{id}"),
                   "state": "working", "hasLivePty": true})
        };
        let all = &mut orca["ps"]["result"]["worktrees"][0]["agents"];
        *all = json!([
            pane("claude", "one"),
            pane("omp", "two"),
            pane("opencode", "three"),
            pane("opencode", "four"),
            pane("pi", "five")
        ]);
        let lines = told(
            vec![
                agent("fine", "claude", Host::Orca),
                agent("off", "codex", Host::Orca),
                at("site", agent("away", "omp", Host::Orca)),
                agent("many", "opencode", Host::Orca),
                of("gone", agent("ended", "opencode", Host::Orca)),
                at("lost", agent("nowhere", "claude", Host::Orca)),
            ],
            &orca,
            INSTALLED,
            None,
        );
        let fine = names(&lines, "Agent fine ", Cause::Fine);
        assert_eq!(
            fine,
            "Agent fine (Orca claude): WORKING · Orca: live in /work/app, WORKING · nothing wrong found"
        );
        let off = names(&lines, "Agent off ", Cause::NotRunning);
        assert!(off.contains("Orca: no live codex terminal"), "{off}");
        let away = names(&lines, "Agent away ", Cause::OtherFolder);
        assert!(away.contains("Orca: live in /work/app · "), "{away}");
        assert!(away.contains("its folder is /work/site"), "{away}");
        names(&lines, "Agent many ", Cause::Several);
        names(&lines, "Agent ended ", Cause::Ended);
        names(&lines, "Agent nowhere ", Cause::Folder);
        // Its terminal is there, and no agent stands for it; `many`'s two may be its own.
        names(&lines, "Orca pi in /work/app", Cause::Unlisted);
        assert!(!lines.iter().any(|l| l.starts_with("Orca opencode")));
        assert!(!lines.iter().any(|l| l.starts_with("Orca claude")));
    }
    #[test]
    fn a_report_that_counts_more_than_orcas_is_named() {
        let mut orca = recorded();
        let own = &mut orca["ps"]["result"]["worktrees"][0]["agents"][0];
        let now = std::time::SystemTime::UNIX_EPOCH.elapsed().unwrap();
        let now = u64::try_from(now.as_millis()).unwrap();
        own["updatedAt"] = (now - 60_000).into();
        own["programStatus"] = json!({"state": "done", "observedAt": now});
        let agents = vec![agent("own", "claude", Host::Orca)];
        let lines = told(agents, &orca, INSTALLED, None);
        let line = names(&lines, "Agent own ", Cause::OwnWord);
        assert!(line.contains(": FINISHED · Orca: live in /work/app, WORKING"));
        assert!(line.contains("from its status signal"), "{line}");
    }
    #[test]
    fn a_bot_says_whether_it_is_paused_deleted_or_not_told() {
        let bots = || {
            [
                ("quiet", "b-idle"),
                ("night", "b-paused"),
                ("old", "b-deleted"),
                ("bug", "b-working"),
            ]
            .map(|(name, id)| of(id, agent(name, "claude", Host::OrcaBot)))
            .to_vec()
        };
        let mut orca = recorded();
        orca["ps"]["result"]["worktrees"][2]["agents"][0]["state"] = "dreaming".into();
        let lines = told(bots(), &orca, INSTALLED, None);
        let quiet = names(&lines, "Agent quiet ", Cause::Fine);
        assert!(quiet.contains("Orca: bot \"Quiet one\", IDLE"), "{quiet}");
        names(&lines, "Agent night ", Cause::Paused);
        let old = names(&lines, "Agent old ", Cause::Deleted);
        assert!(old.contains("Orca: no bot with its ID"), "{old}");
        names(&lines, "Agent bug ", Cause::Unknown);
        assert!(lines.iter().any(|line| line.ends_with(
            "Orca bot \"Site Architect\": FINISHED · not in 3 Agents · fix: tell an agent \"add the Site Architect bot as an agent\", or add it in 3 Agents"
        )), "{lines:#?}");
        // An ID Orca gives no usable word of is no deleted bot.
        orca["list"]["result"]["bots"][0]["id"] = "--all".into();
        names(
            &told(bots(), &orca, INSTALLED, None),
            "Agent old ",
            Cause::Unknown,
        );
    }
    #[test]
    fn an_orca_that_does_not_answer_is_the_cause_and_nothing_else_is_claimed() {
        let agents = || {
            vec![
                agent("own", "claude", Host::Orca),
                of("b-paused", agent("night", "claude", Host::OrcaBot)),
            ]
        };
        let lines = told(agents(), &Value::Null, MISSING, None);
        for who in ["Agent own ", "Agent night "] {
            let line = names(&lines, who, Cause::NoAnswer);
            assert!(line.contains("Orca: no answer"), "{line}");
        }
        assert_eq!(lines.len(), 2);
        // The bots' list alone missing says nothing against the terminals.
        let mut orca = recorded();
        orca["list"] = Value::Null;
        let lines = told(agents(), &orca, INSTALLED, None);
        names(&lines, "Agent own ", Cause::Fine);
        names(&lines, "Agent night ", Cause::NoAnswer);
    }
    #[test]
    fn a_silent_agent_is_not_running_or_its_hooks_are_missing_or_have_not_reported() {
        let line = |launch: &str, hooks: &str, open: Option<&[&str]>, cause| {
            let agents = vec![agent("why-silent", launch, Host::Tmux)];
            let lines = told(agents, &Value::Null, hooks, open);
            names(&lines, "Agent why-silent ", cause)
        };
        line("claude", MISSING, Some(&[]), Cause::NotRunning);
        let open: Option<&[&str]> = Some(&["why-silent"]);
        let missing = line("env A=1 /usr/bin/claude", MISSING, open, Cause::Hooks);
        assert!(missing.contains("Claude Code status hooks: missing"));
        line("claude", INSTALLED, open, Cause::NoReport);
        line("claude", "unreadable: denied", open, Cause::Unknown);
        line("my-own-agent", MISSING, open, Cause::Unknown);
        line("claude", MISSING, None, Cause::Unknown);
        // In Orca too, when it doesn't know the state either.
        let mut orca = recorded();
        orca["ps"]["result"]["worktrees"][0]["agents"][0]["state"] = "dreaming".into();
        for (hooks, cause) in [(MISSING, Cause::Hooks), (INSTALLED, Cause::NoReport)] {
            let agents = vec![agent("own", "claude", Host::Orca)];
            names(&told(agents, &orca, hooks, None), "Agent own ", cause);
        }
    }
    #[test]
    fn an_old_report_and_an_app_that_is_not_installed_are_named() {
        status::write("why-old", AgentState::Thinking).unwrap();
        let file = status::state_dir().unwrap().join("agent-why-old");
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(7200);
        let open = std::fs::File::options().append(true).open(&file).unwrap();
        open.set_modified(old).unwrap();
        let agents = vec![
            agent("why-old", "claude", Host::Tmux),
            agent("why-t3", "claude", Host::T3),
        ];
        let lines = told(agents, &Value::Null, INSTALLED, None);
        std::fs::remove_file(file).unwrap();
        let line = names(&lines, "Agent why-old ", Cause::OldReport);
        assert!(
            line.contains("STATUS UNKNOWN, last report 2 h ago"),
            "{line}"
        );
        names(&lines, "Agent why-t3 ", Cause::NotInstalled);
    }
    #[test]
    fn what_its_app_says_comes_before_a_report() {
        // Its last report says that it finished, or is at work; its window is gone since.
        for state in [AgentState::Finished, AgentState::Thinking, AgentState::Idle] {
            status::write("why-shut", state).unwrap();
            let agents = vec![agent("why-shut", "claude", Host::Tmux)];
            let lines = told(agents, &Value::Null, INSTALLED, Some(&[]));
            names(&lines, "Agent why-shut ", Cause::NotRunning);
        }
        let file = status::state_dir().unwrap().join("agent-why-shut");
        std::fs::remove_file(file).unwrap();
        for host in [Host::Herdr, Host::Rex] {
            let line = |open, cause| {
                let agents = vec![agent("why-app", "claude", host)];
                let lines = told(agents, &Value::Null, MISSING, open);
                names(&lines, "Agent why-app ", cause)
            };
            line(Some(&[]), Cause::NotRunning);
            if host == Host::Herdr {
                let line = line(None, Cause::Unknown);
                assert!(line.contains("herdr didn't answer"), "{line}");
                assert!(!line.contains("hooks"), "{line}");
            }
        }
        // It takes no prompt without a folder, so a prompt can't be the fix.
        let codex = agent("why-turns", "codex", Host::AppServer);
        for (agent, cause) in [
            (codex.clone(), Cause::Folder),
            (at("app", codex), Cause::NotRunning),
        ] {
            let lines = told(vec![agent], &Value::Null, INSTALLED, Some(&[]));
            names(&lines, "Agent why-turns ", cause);
        }
    }
    /// v9 ticket 193: also while no agent is Orca's; each question once, and only of Orca IDE.
    #[test]
    fn orcas_terminals_and_bots_are_listed_whoever_the_agents_are() {
        let asked = RefCell::new(Vec::new());
        let lines = |agents: Vec<Agent>, orca: &Value| {
            asked.borrow_mut().clear();
            let config = Config {
                agents,
                ..Config::default()
            };
            let answer = |args: &[&str]| {
                asked.borrow_mut().push(args[0].to_owned());
                let reply = &orca[if args[0] == "bot" { "list" } else { "ps" }];
                (!reply.is_null()).then(|| reply.to_string())
            };
            lines_by(config, &answer, &mut |_| Err("no tmux".into()))
        };
        let own = || agent("own", "claude", Host::Orca);
        let bot = || of("b-idle", agent("quiet", "claude", Host::OrcaBot));
        let bots = |lines: &[String]| lines.iter().filter(|l| l.starts_with("Orca bot ")).count();
        let orca = recorded();
        assert!(lines(vec![], &orca).is_empty() && asked.borrow().is_empty());

        let _there = crate::FakeInstalled::set(&["orca"]);
        for (agents, terminals, listed) in [
            (vec![], 1, 4),
            (vec![own()], 0, 4),
            (vec![bot()], 1, 3),
            (vec![own(), bot()], 0, 3),
        ] {
            let said = lines(agents, &orca);
            assert_eq!(bots(&said), listed, "{said:#?}");
            let own = said
                .iter()
                .filter(|l| l.starts_with("Orca claude "))
                .count();
            assert_eq!(own, terminals, "{said:#?}");
            let mut asked = asked.borrow().clone();
            asked.sort();
            assert_eq!(asked, ["bot", "worktree"]);
        }
        let mut far = recorded();
        far["list"]["result"]["bots"][0]["name"] = "Far one".into();
        let said = lines(vec![], &far);
        let line = said.iter().find(|l| l.contains("Far one")).unwrap();
        assert!(
            line.contains("it can't be added") && !line.contains("fix: "),
            "{line}"
        );
        let silent = "Orca: its terminals and bots couldn't be listed: it gave no usable answer";
        assert_eq!(lines(vec![], &Value::Null), [silent]);
        let said = lines(vec![own()], &Value::Null);
        assert_eq!(said.len(), 1, "its own line says it: {said:#?}");
        let mut half = recorded();
        half["list"] = Value::Null;
        let said = lines(vec![own()], &half);
        assert!(
            said[1].starts_with("Orca: its bots couldn't be listed"),
            "{said:#?}"
        );
    }
    #[test]
    fn hooks_that_are_out_of_date_still_report() {
        let mut orca = recorded();
        orca["ps"]["result"]["worktrees"][0]["agents"][0]["state"] = "dreaming".into();
        let hooks = "out of date: old agent-status entries for Stop in x; Agents can update them";
        let agents = vec![agent("own", "claude", Host::Orca)];
        let lines = told(agents, &orca, hooks, None);
        names(&lines, "Agent own ", Cause::NoReport);
    }
    /// The skill's table has each cause once, with doctor's own words and fix, and no other.
    #[test]
    fn the_skills_table_and_doctors_lines_say_the_same() {
        let skill = include_str!("../../.claude/skills/vibeconsole-doctor/SKILL.md");
        let table = skill
            .split("## Why isn't my agent showing?")
            .nth(1)
            .unwrap();
        let table = table.split("\n## ").next().unwrap();
        let rows = (table.lines())
            .filter(|line| line.starts_with("| `"))
            .map(|line| {
                let cells = line.trim_matches('|').split('|').map(str::trim);
                let [words, _, fix] = cells.collect::<Vec<_>>()[..] else {
                    panic!("{line}")
                };
                (words.trim_matches('`').to_owned(), fix.to_owned())
            })
            .collect::<Vec<_>>();
        let causes = Cause::ALL.map(|cause| {
            let fix = match cause.fix() {
                "" => "nothing to fix",
                fix => fix,
            };
            (cause.words().to_owned(), fix.to_owned())
        });
        assert_eq!(rows, causes);
    }
}

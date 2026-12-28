//! v9 ticket 22: agents in Rex on the screens: going to one, and its rows in 3 Agents. Agents in
//! herdr-core (ticket 20) share them.

use super::*;
use vibeconsole_core::answer;
use vibeconsole_core::rex::{self, Seen};

impl Terminal {
    pub(super) fn go_to_rex(&mut self, row: &AgentRow) -> Result<()> {
        if let Some(why) = row.host.and_then(rex::missing) {
            return Err(why.into());
        }
        let open = crate::actions::Action::RexAttach(row.name.clone());
        self.actions.submit(open, None)?;
        self.clear_finished(std::slice::from_ref(&row.name));
        // v9 ticket 182: the worker starts one that isn't running, then shows it.
        self.notice = match row.state {
            AgentState::NotRunning => format!("Starting {} in Rex.", row.name),
            _ => format!("Opening {} in a terminal.", row.name),
        };
        Ok(())
    }
    /// A press attends to the agents it sends to or starts, to those in tmux it goes to, and
    /// (v9 ticket 166) to those in Rex it opens, by what Go to checks first: one that can't open
    /// leaves its agent finished.
    pub(super) fn clear_attended(&mut self, action: &crate::actions::Action) {
        let mut agents = (action.agents().into_iter())
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let shown = action.tmux_jumps();
        let listed = self.agents.states.iter().zip(&self.agents.places);
        let gone_to = listed.filter(|((_, window, _), (host, _))| {
            host.backend().windows && shown.contains(&window.as_str())
        });
        agents.extend(gone_to.map(|((name, ..), _)| name.clone()));
        let mut opened = action.rex_jumps();
        if !opened.is_empty() && rex::lacks().is_none() {
            let listed = self.agents.states.iter().zip(&self.agents.places);
            let there = listed.filter(|(_, (host, _))| rex::is(*host));
            let there = there.map(|((name, ..), _)| name).collect::<Vec<_>>();
            opened.retain(|name| there.contains(&name));
            agents.append(&mut opened);
        }
        self.clear_finished(&agents);
    }
    /// v9 ticket 164: answers an agent in Rex or herdr-core. Every call is made elsewhere: whether its terminal is found is heard by `follow_answer`.
    pub(super) fn answer_by_command(
        &mut self,
        window: String,
        host: mappings::Host,
    ) -> Result<AnswerTarget> {
        self.release_all(ModeCause::AnswerMode)?;
        self.error.clear(); // it would hide what Answer mode says
        let commands = answer::Commands::of(host);
        #[cfg(test)]
        let commands = self.refresh.commands.clone().unwrap_or(commands);
        let to = answer::Answer::to(host, window, commands, self.clock.clone());
        Ok(AnswerTarget::Command(host, to))
    }
    /// Shows such an agent as Go to does; what came of it is heard by `answer_shown`.
    pub(super) fn show_answered(&mut self) {
        let Some((AnswerTarget::Command(host, _), agent)) =
            (self.answer.as_ref()).map(|a| (&a.target, a.agent.clone()))
        else {
            return;
        };
        let show = match rex::is(*host) {
            true => crate::actions::Action::RexAttach(agent),
            false => crate::actions::Action::HerdrFocus(agent),
        };
        if let Err(error) = self.actions.submit_own(show.clone()) {
            self.answer_shown(&show, false, &error.to_string());
        }
    }
}
fn herdr(host: mappings::Host) -> bool {
    host.backend().named && vibeconsole_core::herdr::core()
}
pub(super) fn is(agent: &mappings::Agent) -> bool {
    rex::is(agent.host) || herdr(agent.host)
}
/// A knob's line would start an agent that isn't there.
pub(super) fn not_running(agent: &str, host: mappings::Host, window: &str) -> Option<String> {
    let seen = match host.backend().named {
        // Its older terminal version refuses an agent that isn't there by itself.
        true if !herdr(host) => return None,
        true => vibeconsole_core::herdr::seen(window),
        false => rex::seen(window),
    };
    match seen {
        Some(Seen::Running(_)) => None,
        Some(Seen::NotRunning | Seen::NotInstalled) => Some(format!("{agent} isn't running")),
        _ => Some(format!("whether {agent} runs can't be told")),
    }
}
/// The window of an agent that has none of its own to name. A renamed one in Rex or herdr keeps its
/// session, which goes by its window; so a later agent may find its own name taken.
pub(super) fn window(
    agents: &[mappings::Agent],
    old: Option<&mappings::Agent>,
    host: mappings::Host,
    name: &str,
) -> String {
    if let Some(old) = old.filter(|old| is(old) && old.host == host) {
        return old.window.clone();
    }
    let others = || {
        agents
            .iter()
            .filter(|a| old.is_none_or(|o| o.name != a.name))
    };
    let free = |window: &String| others().all(|a| a.window != *window);
    (std::iter::once(name.to_owned()))
        .chain((2..=65).map(|n| format!("{name}-{n}")))
        .find(free)
        .unwrap_or_else(|| name.into())
}
/// v9 ticket 166: the agents a button can go to.
pub(super) fn names(config: &mappings::Config) -> Vec<String> {
    let there = config.agents.iter().filter(|a| rex::is(a.host));
    there.map(|a| a.name.clone()).collect()
}
/// The jump to one of them, for a button (`starred`) or a sequence's step.
pub(super) fn action(
    ui: &mut impl Ui,
    path: &Path,
    starred: bool,
) -> Result<Option<crate::actions::Action>> {
    let names = names(&mappings::load_config(path).map_err(stage(Stage::FileIo))?);
    if names.is_empty() && !starred {
        let none = "No jump: no agent lives in Rex; add one in 3 Agents.";
        choose(ui, none, &strings(&["Back"]))?;
        return Ok(None);
    }
    if names.is_empty() && JUMP.with(|jump| jump.borrow().is_none()) {
        return Err("validation: no agent lives in Rex; add one in 3 Agents first".into());
    }
    let title = "Go to which Rex agent?\nIt opens in a terminal. Whether an earlier one is still open can't be told, so a later press may open another.";
    let picked = family_list(ui, starred.then_some(path), 24, title, names.clone(), None)?;
    Ok(picked.map(|i| crate::actions::Action::RexAttach(names[i].clone())))
}
/// An agent's state in 3 Agents, with what this computer lacks for it.
pub(super) fn words(agent: &mappings::Agent, state: String) -> String {
    match rex::missing(agent.host) {
        Some(why) => format!("{state} · {why}"),
        None => state,
    }
}

/// 3 Agents › Read its screen.
pub(super) fn read_screen(ui: &mut impl Ui, agent: &mappings::Agent) -> Result<()> {
    let mappings::Agent { name, window, .. } = agent;
    let read = match herdr(agent.host) {
        true => vibeconsole_core::herdr::read(window),
        false => rex::read(window),
    };
    let said = match read {
        Ok(text) => {
            let plain = |line: &str| line.replace(char::is_control, " ");
            let lines = text.lines().map(plain).collect::<Vec<_>>();
            // The newest lines: a long session has many thousands.
            let newest = &lines[lines.len().saturating_sub(500)..];
            let rows = wrapped_rows(ui, newest);
            if !rows.is_empty() {
                choose(ui, &format!("{name}'s screen · Esc: back"), &rows)?;
                return Ok(());
            }
            format!("{name}'s screen is empty.")
        }
        Err(error) => format!("Read its screen: {error}"),
    };
    choose(ui, &said, &strings(&["Back"]))?;
    Ok(())
}

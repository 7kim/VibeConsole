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
        if row.state == AgentState::NotRunning {
            return self.offer_agent_start(&row.name, "Rex");
        }
        let open = crate::actions::Action::RexAttach(row.name.clone());
        self.actions.submit(open, None)?;
        self.clear_finished(std::slice::from_ref(&row.name));
        self.notice = format!("Opening {} in a terminal.", row.name);
        Ok(())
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

//! v9 ticket 22: agents in Rex on the screens: going to one, and its rows in 3 Agents. Agents in
//! herdr-core (ticket 20) share the rows.

use super::*;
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

pub(super) const ROWS: [&str; 2] = ["Read its screen", "Close it"];
pub(super) fn agent_row(
    ui: &mut impl Ui,
    agent: Option<&mappings::Agent>,
    row: usize,
) -> Result<()> {
    let Some(agent) = agent else {
        return Ok(());
    };
    let mappings::Agent { name, window, .. } = agent;
    let said = if row == 0 {
        let read = match herdr(agent.host) {
            true => vibeconsole_core::herdr::read(window),
            false => rex::read(window),
        };
        match read {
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
        }
    } else {
        let sure = format!("Close {name}? What it is doing ends.");
        if question(ui, &sure, &strings(&["Cancel", "Close it"]))? != Some(1) {
            return Ok(());
        }
        let closed = match herdr(agent.host) {
            true => vibeconsole_core::herdr::close(agent),
            false => rex::close(agent),
        };
        match closed {
            Ok(()) => format!("{name} is closed; a prompt starts it again."),
            Err(error) => format!("Not closed: {error}"),
        }
    };
    choose(ui, &said, &strings(&["Back"]))?;
    Ok(())
}

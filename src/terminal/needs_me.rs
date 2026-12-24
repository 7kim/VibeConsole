//! The needs-me button (Answer the waiting agent): the agents waiting on the user, on every host,
//! one after another.

use super::{Terminal, mappings};
use crate::{Result, status::AgentState};
use std::time::Instant;

impl Terminal {
    /// v7.9 ticket 36: the agents waiting on the user, on every host (v9 ticket 19), a decision
    /// before input, the longest wait first.
    pub(super) fn waiting_agents(&self) -> Vec<(String, String, AgentState, mappings::Host)> {
        let now = Instant::now();
        let mut waiting = self
            .agents
            .states
            .iter()
            .enumerate()
            .filter_map(|(i, (name, window, state))| {
                let host = self
                    .agents
                    .places
                    .get(i)
                    .map_or(mappings::Host::Tmux, |p| p.0);
                (state.asks()).then(|| (name.clone(), window.clone(), *state, host))
            })
            .collect::<Vec<_>>();
        waiting.sort_by_key(|(name, _, state, _)| {
            let since = (self.agents.since.get(name))
                .filter(|(s, _)| s == state)
                .map_or(now, |(_, at)| *at);
            (*state != AgentState::NeedsDecision, since)
        });
        waiting
    }

    /// v7.9 ticket 263: the agents waiting where answer mode can't reach them, by host, e.g.
    /// "answering is unavailable on herdr (a, b) and app-server (c)"; None when none waits.
    pub(super) fn waiting_elsewhere(&self) -> Option<String> {
        let elsewhere = mappings::Host::ALL
            .into_iter()
            .filter(|h| h.cannot(mappings::Ability::Answer).is_some());
        let hosts = elsewhere.map(|host| {
            let names = (self.agents.states.iter().zip(&self.agents.places))
                .filter(|((_, _, state), (h, _))| *h == host && state.asks())
                .map(|((name, ..), _)| name.as_str())
                .collect::<Vec<_>>();
            (!names.is_empty()).then(|| format!("{} ({})", host.text(), names.join(", ")))
        });
        let hosts = hosts.flatten().collect::<Vec<_>>();
        (!hosts.is_empty()).then(|| format!("answering is unavailable on {}", hosts.join(" and ")))
    }
    /// v7.9 ticket 36: Answer the waiting agent: the one that needs the user most, or after
    /// one of them, the next. v9 ticket 19: on every host; one the controller can't answer is
    /// gone to instead, and one that can't be reached is passed by. A minute after the last
    /// press it starts over at the most urgent.
    pub(super) fn answer_next(&mut self) -> Result<()> {
        self.answer_among(None)
    }
    /// v9 ticket 17: the same, among the agents of `project` (its name and theirs) only.
    pub(super) fn answer_among(&mut self, project: Option<(&str, &[String])>) -> Result<()> {
        let mut waiting = self.waiting_agents();
        if let Some((_, agents)) = project {
            waiting.retain(|(name, ..)| agents.contains(name));
            // The longest wait first, decision or input.
            waiting.sort_by_key(|(name, _, state, _)| {
                let since = self.agents.since.get(name).filter(|(s, _)| s == state);
                since.map_or_else(Instant::now, |(_, at)| *at)
            });
        }
        let answering = self.answer.as_ref().map(|a| a.agent.clone());
        let tried = (self.needs_me.take()).filter(|(_, at)| at.elapsed().as_secs() < 60);
        let last = tried.map(|(name, _)| name).or_else(|| answering.clone());
        let at = last.and_then(|last| waiting.iter().position(|(name, ..)| *name == last));
        let next = match at {
            Some(at) if waiting.len() == 1 && answering.is_some() => {
                self.notice = format!(
                    "No other agent is waiting; still answering {}",
                    waiting[at].0
                );
                return Ok(());
            }
            Some(at) => waiting[(at + 1) % waiting.len()].clone(),
            None => match waiting.into_iter().next() {
                Some(first) => first,
                None if let Some((name, _)) = project => {
                    self.notice = format!("No agent of project {name} is waiting");
                    return Ok(());
                }
                None => {
                    // One outside the Agents list can't be gone to; it is named.
                    let outside = (self.agent_rows().into_iter())
                        .find(|row| row.host.is_none() && row.state.asks());
                    self.notice = outside.map_or_else(
                        || "No agent is waiting".into(),
                        |row| {
                            format!(
                                "{} in {} is waiting; VibeConsole didn't start it: open it where it runs",
                                row.name, row.project
                            )
                        },
                    );
                    return Ok(());
                }
            },
        };
        self.needs_me = Some((next.0.clone(), Instant::now()));
        if next.3.cannot(mappings::Ability::Answer).is_some() {
            return self.visit_waiting(next);
        }
        // v9 ticket 116: it needs the worker to show session `vibe`; refused before it half
        // starts.
        if next.3 == mappings::Host::Tmux && self.actions.flow_reopening() && !self.tmux_attached()
        {
            return self.no_flow_reopening();
        }
        if self.answer_agent(next)? {
            self.needs_me = None; // from here on, the one being answered is the last
        }
        Ok(())
    }
    /// v9 ticket 19: goes to a waiting agent whose host takes no answers from the controller.
    fn visit_waiting(
        &mut self,
        (agent, _, _, host): (String, String, AgentState, mappings::Host),
    ) -> Result<()> {
        self.end_answer("")?;
        let row = (self.agent_rows().into_iter()).find(|r| r.host.is_some() && r.name == agent);
        let went = row.map_or(Ok(()), |row| self.go_to_agent(&row));
        self.notice = match went {
            Ok(()) => format!(
                "{agent} is waiting: opening it; answering is unavailable on {}, so answer there",
                host.text()
            ),
            Err(error) => format!("{agent} is waiting on {}: {error}", host.text()),
        };
        Ok(())
    }
}

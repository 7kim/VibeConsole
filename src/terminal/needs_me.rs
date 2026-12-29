//! The needs-me button (Answer the waiting agent): the agents waiting on the user, on every host,
//! one after another. And the page "What needs me?" (v9 ticket 188), which only lists them.

use super::{AGENT, AgentRow, Open};
use super::{AnswerTarget, Pages, STATUS_EVERY, Terminal, mappings};
use crate::{Result, actions::Action, status::AgentState};
use std::time::Instant;
use vibeconsole_core::needs::Needs;

/// An agent row by its host, name and folder.
type Whose = (Option<mappings::Host>, String, Option<String>);

impl Terminal {
    /// v9 ticket 188: a press of What needs me? in a terminal session. The command list opens the
    /// page at its next turn, so a key read meanwhile can't act on rows not yet drawn.
    pub(super) fn what_needs_me(&mut self) {
        if self.at_menu {
            self.needs_wanted = true;
        } else {
            self.notice = "What needs me? not opened: the screen that is open stays as it is. Leave it, then press again".into();
        }
    }
    /// The command list's turn: opens the page when it was asked for, and keeps an open one fresh.
    pub(super) fn follow_needs(&mut self) {
        if std::mem::take(&mut self.needs_wanted) {
            if self.pages.needs_agents(self.tab).is_none() {
                self.tab_rows[self.tab] = self.menu;
                self.menu = 0;
            }
            (self.tab, self.pages.focus) = (2, false);
            self.read_needs();
            if self.agents.states.is_empty() {
                // A session that starts on the page read none yet. With the page open this
                // leaves Orca's folder check out.
                self.refresh_agent_states();
                self.read_needs();
            }
        } else if (self.pages.needs.as_ref()).is_some_and(|(_, at)| at.elapsed() >= STATUS_EVERY) {
            self.read_needs();
        }
    }
    /// Only from what the session knows: no host is asked and no state changes.
    fn read_needs(&mut self) {
        #[cfg(not(test))]
        let told = vibeconsole_core::session::agents::orca_told();
        #[cfg(test)]
        let told = self.refresh.orca_told.clone();
        let on = self.needs_places().into_iter().nth(self.menu).flatten();
        let Pages { view, needs, .. } = &mut self.pages;
        let config = view.get_or_insert_default();
        let list = Needs::known(&mut self.agents, &self.lights, config, told);
        *needs = Some((list, Instant::now()));
        // The cursor stays on its agent when the order changes.
        let places = self.needs_places();
        if let Some(at) = places.iter().position(|p| on.is_some() && *p == on) {
            self.menu = at;
        }
    }
    /// Which agent each row of the page is, as the cursor counts them.
    fn needs_places(&self) -> Vec<Option<Whose>> {
        let Some(agents) = self.pages.needs_agents(self.tab) else {
            return Vec::new();
        };
        let rows = self.tab_panes(self.tab, 80, usize::MAX).into_iter();
        rows.flat_map(|(_, rows)| rows)
            .map(|(_, open)| match open {
                Some(Open::Agent(n)) => agents.get(n),
                _ => None,
            })
            .map(|row| row.map(|r| (r.host, r.name.clone(), r.folder.clone())))
            .collect()
    }
    /// Back to 3 Agents' own rows.
    pub(super) fn leave_needs(&mut self) {
        if self.pages.needs.take().is_some() {
            self.menu = self.tab_rows[self.tab];
            self.read_view(None);
        }
    }
    /// Enter on an agent of the page: what 3 Agents offers for it. A command: one of 3 Agents' own
    /// rows was picked, and that command does it.
    pub(super) fn needs_agent(&mut self, row: &AgentRow) -> Option<usize> {
        let listed = self.pages.view.as_ref().filter(|_| row.host.is_some());
        let index = listed.and_then(|c| c.agents.iter().position(|a| a.name == row.name));
        if let Some(index) = index {
            return self.agent_page(AGENT + index).then_some(AGENT + index);
        }
        if let Err(error) = self.agent_buttons(row, Vec::new()) {
            self.notice = error.to_string();
        }
        None
    }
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
    /// v7.9 ticket 36: the answered agent moved on: the next one waiting, or back to normal.
    /// Its app coming in front or leaving changes A (a transition).
    pub(super) fn follow_answer(&mut self) -> Result<()> {
        let Some(answer) = &self.answer else {
            return Ok(());
        };
        if let AnswerTarget::Orca { pane, .. } = &answer.target
            && !self.orca_answer_pane_matches(&answer.agent, pane)
        {
            return self.end_answer("Answer mode ended: the Orca pane changed");
        }
        if let AnswerTarget::Command(_, to) = &answer.target
            && let Some(why) = to.ended()
        {
            let ended = format!("Answer mode ended: {}: {why}", answer.agent);
            // The next press goes on to another one that waits.
            self.needs_me = Some((answer.agent.clone(), Instant::now()));
            return self.end_answer(&ended);
        }
        let waits = (self.agents.states.iter())
            .any(|(name, _, state)| *name == answer.agent && state.asks());
        if !waits {
            let mut waiting = self.waiting_agents();
            waiting.retain(|(.., host)| host.cannot(mappings::Ability::Answer).is_none());
            let none = waiting.is_empty();
            for next in waiting {
                if self.answer_agent(next)? {
                    return Ok(());
                }
            }
            let ended = match (none, self.waiting_elsewhere()) {
                (true, Some(elsewhere)) => format!("Answer mode ended: {elsewhere}"),
                (true, None) => "No agent waits any more: the controller is back".into(),
                (false, _) => {
                    "Answer mode ended: no waiting agent's terminal can be reached".into()
                }
            };
            self.end_answer(&ended)?;
            return Ok(());
        }
        // v9 ticket 135: it would end a dictation; afterwards, what that sends isn't cancelled.
        let in_front = self.answer_in_front();
        if self.voice.is_none() && self.answer.as_ref().is_some_and(|a| a.in_front != in_front) {
            self.release_but_dictated()?;
            if let Some(answer) = &mut self.answer {
                answer.in_front = in_front;
            }
            self.reload_keyboard()?;
        }
        Ok(())
    }
    /// What came of showing the agent being answered, which the notice "Answering …" outlives:
    /// v7.9 ticket 36: a terminal on session vibe; v9 ticket 164: Rex's or herdr's window. Not
    /// shown, the agent can still be answered.
    pub(super) fn answer_shown(&mut self, action: &Action, ok: bool, notice: &str) -> bool {
        let Some(answer) = &self.answer else {
            return false;
        };
        // In the notice: an error would hide what Answer mode says next.
        match action {
            Action::TmuxJump(_) => ok,
            Action::RexAttach(_) | Action::HerdrFocus(_) => {
                if !ok {
                    let why = notice.trim_start_matches("Action failed: ");
                    let why = why.trim_start_matches(&format!("{}: ", answer.agent));
                    self.notice = format!("{} isn't shown: {why} · {}", answer.agent, self.notice);
                }
                true
            }
            _ => false,
        }
    }
}

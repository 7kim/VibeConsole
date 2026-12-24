//! v9 ticket 13: the one state of each agent, which every page and light reads: what its host
//! says of it, else its own last report. A report older than the limit
//! (`Config::stale_after_minutes`) counts only while the host confirms the agent is there;
//! else the state is unknown, shown with the report's age.

use super::*;

/// What a host says of an agent just now.
enum Heard {
    State(AgentState),
    /// Unknown, its last report this old.
    Old(Duration),
    /// It is there; its last report says what it does.
    There,
    /// Not asked yet: its last report counts.
    NotAsked,
    /// The host doesn't know it, or can't say.
    Nothing,
}

impl Terminal {
    /// Settles `agent_states`, read from the agents' own reports just now. `hosted`: Orca
    /// agents' states by their own hook sessions, whose process still runs.
    pub(super) fn settle_agents(&mut self, hosted: &[crate::status::Hosted]) {
        self.report_ages.clear();
        for i in 0..self.agent_states.len() {
            let name = &self.agent_states[i].0;
            let age = crate::status::report_age(name);
            let unknown = (AgentState::StatusUnknown, None);
            let (state, old) = match self.heard(i, hosted) {
                Heard::State(state) => (state, None),
                Heard::Old(age) => (AgentState::StatusUnknown, Some(age)),
                Heard::Nothing if age.is_some_and(|age| age >= self.stale_after) => {
                    (AgentState::StatusUnknown, age)
                }
                // Only Orca knows whether an agent of its that never reported runs.
                _ if age.is_none() && self.orca_places.contains_key(name) => unknown,
                _ => (self.agent_states[i].2, None),
            };
            if let Some(age) = old {
                self.report_ages.insert(name.clone(), age);
            }
            self.agent_states[i].2 = state;
        }
        // Outside sessions: `status::sessions` already settled them.
        let folders = (self.lights.sessions().iter())
            .filter(|(_, state, _)| *state == AgentState::StatusUnknown)
            .map(|(folder, ..)| folder.clone())
            .collect::<Vec<_>>();
        for folder in folders {
            let ids = self.folder_ids.get(&folder).into_iter().flatten();
            let age = (ids.filter_map(|(id, _)| crate::status::session_said(id)))
                .map(|(_, age)| age)
                .min()
                .or_else(crate::status::orca_status_age);
            if let Some(age) = age {
                self.report_ages.insert(folder, age);
            }
        }
    }
    fn heard(&self, agent: usize, hosted: &[crate::status::Hosted]) -> Heard {
        use mappings::Host;
        let name = &self.agent_states[agent].0;
        match self.agent_places.get(agent).map_or(Host::Tmux, |p| p.0) {
            Host::Orca => match self.orca_places.get(name) {
                Some(OrcaPlace::NotRunning) => Heard::State(AgentState::NotRunning),
                Some(OrcaPlace::OtherFolder(_)) => Heard::State(AgentState::OtherFolder),
                Some(OrcaPlace::Ended) => Heard::State(AgentState::SessionEnded),
                Some(OrcaPlace::Live(live, _)) if live.state != AgentState::StatusUnknown => {
                    Heard::State(live.state)
                }
                place => match hosted.iter().find(|(n, ..)| n == name) {
                    // Too old for itself; Orca having it there still makes it count.
                    Some((_, AgentState::StatusUnknown, id)) => {
                        match (crate::status::session_said(id), place) {
                            (Some((state, _)), Some(OrcaPlace::Live(..))) => Heard::State(state),
                            (Some((_, age)), _) => Heard::Old(age),
                            (None, _) => Heard::Nothing,
                        }
                    }
                    Some((_, state, _)) => Heard::State(*state),
                    None if matches!(place, Some(OrcaPlace::Live(..))) => Heard::There,
                    None => Heard::Nothing,
                },
            },
            Host::Tmux => match self.refresh.tmux_there(name) {
                Some(true) => Heard::There,
                Some(false) => Heard::Nothing,
                None => Heard::NotAsked,
            },
            // A fresh report of ours wins over herdr's word, as for folders.
            Host::Herdr => match crate::status::herdr_state(name) {
                None => Heard::Nothing,
                Some(AgentState::StatusUnknown) => Heard::There,
                Some(_)
                    if crate::status::report_age(name).is_some_and(|a| a < self.stale_after) =>
                {
                    Heard::There
                }
                Some(state) => Heard::State(state),
            },
            // Not running is already its state (`agent_state`).
            Host::AppServer => match crate::app_server::running(name) {
                Some(_) => Heard::There,
                None => Heard::NotAsked,
            },
        }
    }
    /// ` · WORKING`-style words for a page: the state, and an old report's age.
    pub(super) fn state_text(&self, name: &str, state: AgentState) -> String {
        match self.report_ages.get(name) {
            Some(age) => format!("{}, last report {}", state.label(), age_text(*age)),
            None => state.label().into(),
        }
    }
}

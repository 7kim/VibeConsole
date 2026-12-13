//! The status lights' own state: which agents and outside-folder sessions they show, what
//! each busy state looks like (ticket 17), the clock their patterns run on, and Test the
//! lights (v7.7 ticket 211).
//!
//! The fields are private. `Terminal` still decides when lights may show at all (running,
//! a verified program, each device's switch), because that needs the rest of the session.

use crate::mappings;
use crate::status::{AgentState, Patterns};
use std::collections::HashMap;
use std::time::Instant;

pub(super) struct Lights {
    /// v7.7 ticket 211: Test the lights: the state every light shows instead of the agents'.
    test: Option<AgentState>,
    /// A transition stopped the test; its screen ends at its next step.
    test_stopped: bool,
    /// Agents' status-light settings, in `agent_states` order; None while Status lights is Off.
    agents: Option<Vec<mappings::Agent>>,
    /// Ticket 16: busy folder sources from sessions VibeConsole did not start
    /// (folder, state, light); empty while Status lights is Off.
    sessions: Vec<(String, AgentState, i8)>,
    /// v7.9 ticket 47: each session entry's reporting programs ("codex"), when known.
    kinds: HashMap<String, String>,
    /// Ticket 17: what each busy state shows, from Settings.
    patterns: Patterns,
    /// Start of the patterns' clock (the once-a-second octave alternation and its kin).
    since: Instant,
}

impl Default for Lights {
    fn default() -> Self {
        Self {
            test: None,
            test_stopped: false,
            agents: None,
            sessions: Vec::new(),
            kinds: HashMap::new(),
            patterns: Patterns::default(),
            since: Instant::now(),
        }
    }
}

impl Lights {
    /// The state Test the lights shows, while it runs.
    pub fn test(&self) -> Option<AgentState> {
        self.test
    }
    pub fn testing(&self) -> bool {
        self.test.is_some()
    }
    /// Whether the test may show `state`: not once a transition stopped it, until its screen
    /// has ended (a `None` step). Clears that stop.
    pub fn may_test(&mut self, state: Option<AgentState>) -> bool {
        if state.is_some() && self.test_stopped {
            return false;
        }
        self.test_stopped = false;
        true
    }
    pub fn set_test(&mut self, state: Option<AgentState>) {
        self.test = state;
    }
    /// A transition ends a running test; its screen ends at its next step.
    pub fn stop_test(&mut self) {
        if self.test.take().is_some() {
            self.test_stopped = true;
        }
    }

    pub fn agents(&self) -> Option<&[mappings::Agent]> {
        self.agents.as_deref()
    }
    pub fn set_agents(&mut self, agents: Option<Vec<mappings::Agent>>) {
        self.agents = agents;
    }

    /// Outside-folder sessions: (folder, state, octave light).
    pub fn sessions(&self) -> &[(String, AgentState, i8)] {
        &self.sessions
    }
    /// The program that reported `folder`'s session, when known.
    pub fn kind(&self, folder: &str) -> Option<&str> {
        self.kinds.get(folder).map(String::as_str)
    }
    pub fn set_sessions(
        &mut self,
        sessions: Vec<(String, AgentState, i8)>,
        kinds: HashMap<String, String>,
    ) {
        self.sessions = sessions;
        self.kinds = kinds;
    }

    pub fn patterns(&self) -> &Patterns {
        &self.patterns
    }
    pub fn set_patterns(&mut self, patterns: Patterns) {
        self.patterns = patterns;
    }
    /// Milliseconds on the patterns' clock.
    pub fn millis(&self) -> u128 {
        self.since.elapsed().as_millis()
    }
    /// What the octave lights show for (state, octave) sources, on this clock.
    pub fn octaves(&self, sources: &[(AgentState, i8)]) -> Option<crate::feedback::Settings> {
        crate::status::lights(sources, &self.patterns, self.millis())
    }
}

/// Tests: set up states directly.
#[cfg(test)]
impl Lights {
    pub fn sessions_mut(&mut self) -> &mut Vec<(String, AgentState, i8)> {
        &mut self.sessions
    }
    pub fn kinds_mut(&mut self) -> &mut HashMap<String, String> {
        &mut self.kinds
    }
    pub fn patterns_mut(&mut self) -> &mut Patterns {
        &mut self.patterns
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// v7.7 ticket 211: a transition stops the test; the stopped screen shows no further
    /// step until it ends, and then a new test may run.
    #[test]
    fn a_stopped_test_waits_for_its_screen_to_end() {
        let mut lights = Lights::default();
        assert!(lights.may_test(Some(AgentState::Thinking)));
        lights.set_test(Some(AgentState::Thinking));
        lights.stop_test();
        assert!(!lights.testing());
        assert!(!lights.may_test(Some(AgentState::Finished)), "stopped");
        assert!(lights.may_test(None), "its screen ends");
        assert!(lights.may_test(Some(AgentState::Finished)), "a new test");
    }
}

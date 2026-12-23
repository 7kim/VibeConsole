//! v7.9 ticket 44: spoken feedback. The switches that are on (from the config), the queue,
//! the `spd-say` in flight, and what was last heard of each thing it speaks about.
//!
//! The fields are private: `Terminal` hands in what it sees (the run state, the layer, an
//! error) and the speaker decides whether that is news worth saying. Starting `spd-say`
//! stays on `Terminal`, which knows how programs are run (and faked in tests).

use crate::mappings::Context;
use crate::status::{Speech, Spoken};
use std::process::Child;
use std::time::Instant;

#[derive(Default)]
pub(super) struct Speaker {
    /// The switches on, from the config's `spoken` list.
    switches: Vec<Spoken>,
    queue: Speech,
    /// The `spd-say` saying the phrase in flight.
    child: Option<Child>,
    last: Said,
}

/// What was last heard of each thing. The first reading of each only records, so nothing
/// stale is said at start.
#[derive(Default)]
struct Said {
    run: Option<bool>,
    /// (Akai program, Xbox program).
    programs: Option<(Context, u8)>,
    layer: Option<u8>,
    error: String,
    agents: bool,
}

impl Speaker {
    /// The switches from a freshly read config.
    pub fn set_switches(&mut self, switches: Vec<Spoken>) {
        self.switches = switches;
    }

    /// Queue `phrase` when its switch is on.
    pub fn say(&mut self, switch: Spoken, phrase: String) {
        if self.switches.contains(&switch) {
            self.queue.say(phrase);
        }
    }

    /// Marks the agents as heard. False the first time, when there is nothing to compare
    /// with yet.
    pub fn hear_agents(&mut self) -> bool {
        std::mem::replace(&mut self.last.agents, true)
    }

    /// "Paused" or "Running" when the run state changed.
    pub fn run(&mut self, run: bool) {
        if self.last.run.replace(run).is_some_and(|was| was != run) {
            self.say(Spoken::Pause, if run { "Running" } else { "Paused" }.into());
        }
    }

    /// Records the (Akai, Xbox) programs and returns the ones heard before, if any. The
    /// phrase needs the config, so `Terminal` works it out and passes it to `say`.
    pub fn programs(&mut self, programs: (Context, u8)) -> Option<(Context, u8)> {
        self.last.programs.replace(programs)
    }

    /// "Layer N" when the layer changed.
    pub fn layer(&mut self, layer: u8) {
        if self
            .last
            .layer
            .replace(layer)
            .is_some_and(|was| was != layer)
        {
            self.say(Spoken::Layer, format!("Layer {layer}"));
        }
    }

    /// A new error's stage: the words before the first colon, never what follows.
    pub fn error(&mut self, error: &str) {
        if error == self.last.error {
            return;
        }
        self.last.error = error.to_owned();
        let stage = error.split(':').next().unwrap_or("").trim();
        if !stage.is_empty() {
            let stage = stage.chars().take(60).collect::<String>();
            self.say(Spoken::Error, format!("Error: {stage}"));
        }
    }

    /// The phrase to start now: none while one is still being said or the gap after it
    /// hasn't passed. Call `started` with what came of it.
    pub fn next(&mut self, now: Instant) -> Option<String> {
        if let Some(child) = &mut self.child {
            if matches!(child.try_wait(), Ok(None)) {
                return None;
            }
            self.child = None;
            self.queue.done(now);
        }
        self.queue.next(now)
    }

    /// The phrase from `next` is being said by `child`, or (None) it ended already or failed.
    pub fn started(&mut self, child: Option<Child>, now: Instant) {
        match child {
            Some(child) => self.child = Some(child),
            None => self.queue.done(now),
        }
    }

    /// Tests: forget when the last phrase ended, so the next one is said at once.
    #[cfg(test)]
    pub fn skip_gap(&mut self) {
        self.queue = Speech::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn speaker(switches: &[Spoken]) -> Speaker {
        let mut speaker = Speaker::default();
        speaker.set_switches(switches.to_vec());
        speaker
    }

    /// The first reading of each thing only records; a change after it is said.
    #[test]
    fn first_readings_only_record() {
        let now = Instant::now();
        let mut speaker = speaker(&[Spoken::Pause, Spoken::Layer]);
        speaker.run(true);
        speaker.layer(1);
        assert!(!speaker.hear_agents());
        assert_eq!(speaker.next(now), None, "nothing at start");
        assert!(speaker.hear_agents());
        speaker.run(false);
        assert_eq!(speaker.next(now).as_deref(), Some("Paused"));
    }

    /// A switched-off kind says nothing; an error says its stage only.
    #[test]
    fn switches_and_error_stages() {
        let now = Instant::now();
        let mut speaker = speaker(&[Spoken::Error]);
        speaker.layer(1);
        speaker.layer(2);
        assert_eq!(speaker.next(now), None, "Layer is off");
        speaker.error("keyboard output: /home/u/secret");
        assert_eq!(speaker.next(now).as_deref(), Some("Error: keyboard output"));
        speaker.started(None, now);
        speaker.skip_gap();
        speaker.error("keyboard output: /home/u/secret");
        assert_eq!(speaker.next(now), None, "the same error is said once");
    }
}

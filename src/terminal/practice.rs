//! v9 ticket 12 (v7.10 enhancement 27, approved addition 3): Practice. A press is looked up as
//! in a run and listed; output stays suspended, so no key is sent, nothing starts and usage
//! counts nothing. Ask's reviews open it with their unsaved setup.

use super::{
    Key, ModeCause, Page, PauseCause, RunMode, Screen, Terminal, Ui, mappings, question, strings,
};
use crate::mappings::{Config, Mapping};
use crate::{Control, Event, Result};
use std::collections::VecDeque;
use std::time::Instant;

/// How many presses the page keeps.
const SHOWN: usize = 12;

#[derive(Default)]
pub(super) struct Practice {
    /// Ask's unsaved setup; None: the saved one.
    candidate: Option<Config>,
    /// Newest first.
    presses: VecDeque<String>,
}

/// An AI reply's review: Save, Cancel, or try it in Practice first and come back here.
pub(super) fn review(ui: &mut impl Ui, text: &str, save: &str, candidate: &Config) -> Result<bool> {
    let choices = strings(&["Cancel", save, "Try in Practice"]);
    loop {
        match question(ui, text, &choices)? {
            Some(1) => return Ok(true),
            Some(2) => ui.practice(Some(candidate))?,
            _ => return Ok(false),
        }
    }
}

impl Terminal {
    /// The setup in use: Practice's candidate, else the saved one.
    pub(super) fn config(&self) -> Result<Config> {
        match self.practice.as_ref().and_then(|p| p.candidate.as_ref()) {
            Some(candidate) => Ok(candidate.clone()),
            None => mappings::load_config(&self.path),
        }
    }
    /// The Practice page until Back. It leaves the run as it found it: paused, or wanted,
    /// unless a pause came meanwhile.
    pub(super) fn practise(&mut self, candidate: Option<&Config>) -> Result<()> {
        let paused = (!self.wanted_run).then(|| self.pause_cause.clone());
        let entered = self.transition(RunMode::Practicing, ModeCause::Opened(Page::Practice));
        // After the gate, which drops a turned knob's waiting send.
        let motion = std::mem::take(&mut self.motion);
        let result = entered.and_then(|()| {
            self.practice = Some(Practice {
                candidate: candidate.cloned(),
                ..Practice::default()
            });
            // An unsaved setup never reaches the Akai's lights; Run builds these again.
            self.resolver = None;
            self.practice_page()
        });
        self.practice = None;
        let left = self.close_screen(Page::Practice, self.modes.practicing());
        if !self.midi_lost {
            self.motion = motion; // each knob's sent level, as after a pause
        }
        let paused = match paused {
            // Also after a lock met here: its unlock resumes only a run.
            Some(cause)
                if self.wanted_run || self.pause_cause == Some(PauseCause::ScreenLocked) =>
            {
                self.transition(RunMode::Paused { cause }, ModeCause::Closed(Page::Practice))
            }
            _ => Ok(()),
        };
        let saved = mappings::load_config(&self.path)
            .map(|config| self.run_mappings = self.context_mappings(&config.mappings));
        result.and(left).and(paused).and(saved)
    }
    fn practice_page(&mut self) -> Result<()> {
        self.practice_ready()?;
        loop {
            if std::mem::take(&mut self.combo_resume) && !self.held_by_lock()? {
                self.transition(RunMode::Practicing, ModeCause::ComboResumed)?;
                self.practice_ready()?;
                self.notice = "Practice again (View + Menu)".into();
            }
            let state = match self.wanted_run {
                true => "Press a pad or button: what it would do is listed. No key is sent and nothing starts.".into(),
                false => format!("{}: presses show nothing. View + Menu goes on.", self.run_label()),
            };
            let tried = match self
                .practice
                .as_ref()
                .is_some_and(|p| p.candidate.is_some())
            {
                true => "Practice · the suggested setup, not saved",
                false => "Practice",
            };
            let presses = (self.practice.iter())
                .flat_map(|p| &p.presses)
                .map(|line| format!("\n{line}"))
                .collect::<String>();
            self.draw(&format!(
                "{tried}\n{state}\nEsc, Enter or Ⓑ held 1 s: back.\n{presses}"
            ))?;
            if matches!(self.key()?, Some(Key::Escape | Key::Enter)) {
                return Ok(());
            }
        }
    }
    /// Practice's own knobs read again, on the mappings in use.
    pub(super) fn practice_ready(&mut self) -> Result<()> {
        if self.modes.practicing() {
            let config = self.config()?;
            self.run_mappings = self.context_mappings(&config.mappings);
            self.motion = crate::motion::Motion::new(&self.run_mappings)?;
        }
        Ok(())
    }
    pub(super) fn practised(&mut self, line: String) {
        if let Some(practice) = &mut self.practice {
            practice.presses.push_front(line);
            practice.presses.truncate(SHOWN);
        }
    }
    /// A press (or a release) while practising: listed, never fired.
    pub(super) fn practice_event(&mut self, event: &Event) -> Result<()> {
        if let Some(output) = &mut self.output {
            let _ = output.observe(event.clone()); // paused: it only tracks what is down
        }
        if !self.wanted_run {
            return Ok(());
        }
        match event {
            Event::Press(control) | Event::Pulse(control) => {
                let Some(mapping) = self.practice_mapping(*control)? else {
                    let line = match control.message {
                        crate::Message::Button | crate::Message::Key(_) => "nothing mapped",
                        _ if self.context_verified => "nothing mapped",
                        _ => "waits for the Akai's program to be detected",
                    };
                    self.practised(format!("{}: {line}", self.name(*control)));
                    return Ok(());
                };
                let line = self.practice_line(*control, &mapping)?;
                if mapping.risky {
                    self.holds.press(*control, Instant::now());
                    self.practised(format!("{line} · hold 1 s"));
                } else {
                    self.practised(line);
                }
            }
            Event::Release(control, _) | Event::UnmatchedRelease(control)
                if self.holds.release(*control, Instant::now()) =>
            {
                let name = match self.practice_mapping(*control)? {
                    Some(mapping) if !mapping.label.is_empty() => mapping.label,
                    _ => self.name(*control),
                };
                self.practised(format!("{name}: let go before 1 s: would do nothing"));
            }
            _ => {}
        }
        Ok(())
    }
    /// A risky control held its one second.
    pub(super) fn practice_held(&mut self, control: Control) -> Result<()> {
        if let Some(mapping) = self.practice_mapping(control)? {
            let line = self.practice_line(control, &mapping)?;
            self.practised(format!("{line} · held 1 s: would run now"));
        }
        Ok(())
    }
    fn practice_mapping(&self, control: Control) -> Result<Option<Mapping>> {
        let midi = !matches!(
            control.message,
            crate::Message::Button | crate::Message::Key(_)
        );
        match midi && !self.context_verified {
            true => Ok(None),
            false => self.fired(control),
        }
    }
    /// The control, the profile or program that wins, and what it does.
    fn practice_line(&self, control: Control, mapping: &Mapping) -> Result<String> {
        let config = self.config()?;
        let profile = (self.profile.as_deref())
            .and_then(|name| config.profile(name))
            .filter(|p| {
                (p.mappings.iter())
                    .any(|m| m.context == mapping.context && m.control == mapping.control)
            });
        let from = match profile {
            Some(profile) => format!("profile {}", profile.name),
            None => mappings::program_label(mapping.context),
        };
        let control = match mapping.label.is_empty() {
            true => self.name(control),
            false => mapping.label.clone(),
        };
        Ok(format!("{control} · {from} · {}", mapping.action_label()))
    }
}

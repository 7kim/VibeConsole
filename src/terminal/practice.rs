//! v9 ticket 12 (v7.10 enhancement 27, approved addition 3): Practice. A press is looked up as
//! in a run and listed; output stays suspended, so no key is sent, nothing starts and usage
//! counts nothing. Ask's reviews open it with their unsaved setup. ← and → try another app
//! profile (v9 ticket 133): a lock kept here only, never saved.

use super::{
    Key, ModeCause, Page, PauseCause, RunMode, Screen, Terminal, Ui, mappings, question, strings,
};
use crate::mappings::{Config, Lock, Mapping};
use crate::{Control, Event, Result};
use std::collections::VecDeque;
use std::time::Instant;

/// How many presses the page keeps.
const SHOWN: usize = 12;

#[derive(Default)]
pub(super) struct Practice {
    /// Ask's unsaved setup; None: the saved one.
    candidate: Option<Config>,
    /// The profile chosen on the page, as the lock it would be; None: the one in use.
    chosen: Option<Lock>,
    /// The profile as Practice opened; None once another app was focused, which decides anew.
    pub(super) before: Option<Option<String>>,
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
    /// The setup in use: Practice's candidate, else the saved one; locked on the profile
    /// chosen there.
    pub(super) fn config(&self) -> Result<Config> {
        let practice = self.practice.as_ref();
        let mut config = match practice.and_then(|p| p.candidate.as_ref()) {
            Some(candidate) => candidate.clone(),
            None => mappings::load_config(&self.path)?,
        };
        if let Some(chosen) = practice.and_then(|p| p.chosen.clone()) {
            config.lock = Some(chosen);
        }
        Ok(config)
    }
    /// The Practice page until Back. It leaves the run as it found it: paused, or wanted,
    /// unless a pause came meanwhile.
    pub(super) fn practise(&mut self, candidate: Option<&Config>) -> Result<()> {
        let paused = (!self.modes.wanted_run).then(|| self.modes.pause_cause.clone());
        let entered = self.transition(RunMode::Practicing, ModeCause::Opened(Page::Practice));
        // After the gate, which drops a turned knob's waiting send.
        let motion = std::mem::take(&mut self.motion);
        let result = entered.and_then(|()| {
            self.practice = Some(Practice {
                candidate: candidate.cloned(),
                before: Some(self.profile.clone()),
                ..Practice::default()
            });
            // An unsaved setup never reaches the Akai's lights; Run builds these again.
            self.resolver = None;
            self.practice_page()
        });
        // Before the run goes on, and even if letting go failed: nothing chosen here stays.
        let restored = self.practice.take().map_or(Ok(()), |practice| {
            let own = self.own_profile(practice.before.clone());
            let own = own.unwrap_or(practice.before.flatten());
            let restored = self.try_profile(own.clone());
            self.profile = own;
            restored
        });
        let left = self.close_screen(Page::Practice, self.modes.practicing());
        if !self.modes.midi_lost {
            self.motion = motion; // each knob's sent level, as after a pause
        }
        let paused = match paused {
            // Also after a lock met here: its unlock resumes only a run.
            Some(cause)
                if self.modes.wanted_run
                    || self.modes.pause_cause == Some(PauseCause::ScreenLocked) =>
            {
                self.transition(RunMode::Paused { cause }, ModeCause::Closed(Page::Practice))
            }
            _ => Ok(()),
        };
        let saved = mappings::load_config(&self.path)
            .map(|config| self.run_mappings = self.context_mappings(&config.mappings));
        result.and(restored).and(left).and(paused).and(saved)
    }
    /// The profile the setup gives without a choice: its lock's, the one `before`
    /// Practice, or that of the app focused since.
    fn own_profile(&self, before: Option<Option<String>>) -> Result<Option<String>> {
        let config = self.config()?;
        Ok(match before {
            Some(profile) if config.lock.is_none() => profile,
            _ => config.choice(self.last_focus.as_deref()),
        })
    }
    fn chosen(&self) -> Option<&Lock> {
        self.practice.as_ref()?.chosen.as_ref()
    }
    /// A profile change whose words stay off the screen: the page names the profile.
    fn try_profile(&mut self, profile: Option<String>) -> Result<()> {
        let said = (self.notice.clone(), self.error.clone());
        self.set_profile(profile)?;
        (self.notice, self.error) = said;
        Ok(())
    }
    /// Tries the profile `chosen`; None: the one in use again.
    fn choose_profile(&mut self, chosen: Option<Lock>) -> Result<()> {
        let Some(practice) = &mut self.practice else {
            return Ok(());
        };
        practice.chosen = chosen;
        let before = practice.before.clone();
        self.resolver = None; // built since by a late connection: no choice reaches the lights
        let profile = self.own_profile(before)?;
        self.try_profile(profile)
    }
    /// ← or →: the one in use, Default, then each profile, and around.
    fn next_profile(&mut self, forward: bool) -> Result<()> {
        let mut order = vec![None, Some(Lock::Default)];
        let config = self.config()?;
        order.extend((config.profiles.into_iter()).map(|p| Some(Lock::Profile(p.name))));
        if order.len() == 2 {
            return Ok(()); // no profile saved: nothing to choose
        }
        let at = (order.iter().position(|o| o.as_ref() == self.chosen())).unwrap_or(0);
        let step = if forward { 1 } else { order.len() - 1 };
        let next = order.swap_remove((at + step) % order.len());
        self.choose_profile(next)
    }
    /// The header's word on the app profile in use, or tried here.
    pub(super) fn profile_chip(&self) -> String {
        let lock = self.pages.view.as_ref().and_then(|c| c.lock.as_ref());
        match (self.chosen(), lock, &self.profile) {
            (Some(Lock::Profile(name)), ..) => format!("{name} profile · tried"),
            (Some(Lock::Default), ..) => "Default · tried".into(),
            (None, Some(Lock::Profile(name)), _) => format!("{name} profile · locked"),
            (None, Some(Lock::Default), _) => "Default · locked".into(),
            (None, None, Some(name)) => format!("{name} profile · focused"),
            (None, None, None) => "Default".into(),
        }
    }
    /// The page's line on the profile tried; empty without any profile.
    fn tried_profile(&self) -> Result<String> {
        if self.config()?.profiles.is_empty() {
            return Ok(String::new());
        }
        let name = self.profile.as_deref().unwrap_or("Default");
        Ok(match self.chosen().is_some() {
            true => format!("\nProfile: {name}, only here · ← → try another"),
            false => format!("\nProfile: {name}, the one in use · ← → try another"),
        })
    }
    fn practice_page(&mut self) -> Result<()> {
        self.practice_ready()?;
        loop {
            // A pause ends the choice too: what goes on after it is the setup's own.
            if !self.modes.wanted_run && self.chosen().is_some() {
                self.choose_profile(None)?;
            }
            if std::mem::take(&mut self.combo_resume) && !self.held_by_lock()? {
                self.transition(RunMode::Practicing, ModeCause::ComboResumed)?;
                self.practice_ready()?;
                self.notice = "Practice again (View + Menu)".into();
            }
            let state = match self.modes.wanted_run {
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
            let profile = self.tried_profile()?;
            self.draw(&format!(
                "{tried}\n{state}{profile}\nEsc, Enter or Ⓑ held 1 s: back.\n{presses}"
            ))?;
            match self.key()? {
                Some(Key::Escape | Key::Enter) => return Ok(()),
                Some(key @ (Key::Left | Key::Right)) if self.modes.wanted_run => {
                    self.next_profile(key == Key::Right)?;
                }
                _ => {}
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
        if !self.modes.wanted_run {
            return Ok(());
        }
        match event {
            Event::Press(control) | Event::Pulse(control) => {
                let Some(mapping) = self.practice_mapping(*control)? else {
                    let line = match control.message {
                        crate::Message::Button | crate::Message::Key(_) => "nothing mapped",
                        _ if self.modes.context_verified => "nothing mapped",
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
        match midi && !self.modes.context_verified {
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

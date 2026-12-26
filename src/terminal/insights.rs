//! v7.7 ticket 164, v9 ticket 18: the usage counts, and 9 Insights from them.

use super::*;
use crate::actions::Action;
use crate::usage::{Day, RANGES, fired_key, flush, saved_word, today, word};
use vibeconsole_core::session::pages::{Insight, project_words};

/// A knob's steps this close together are one turn.
const TURN: Duration = Duration::from_secs(1);

impl Terminal {
    /// A press, and what it fired: its family and word, the keys a shortcut typed, the prompt it
    /// sent. Counts and names only, never the text.
    pub(super) fn count_press(&mut self, control: Control, fired: Option<&Mapping>) {
        let name = self.name(control);
        self.usage_pending
            .add_in(self.project.as_deref(), "press", &name, 1);
        if let Some(project) = &self.project {
            self.usage_pending.add("project", project, 1); // v9 ticket 17
        }
        if let Some(mapping) = fired {
            self.count_fired(control, mapping);
        }
    }
    /// What a press did: at once, or once a risky control's second is up.
    pub(super) fn count_fired(&mut self, control: Control, mapping: &Mapping) {
        let Some(sent) = self.step_of(control, mapping) else {
            return;
        };
        let name = self.name(control);
        let word = match &mapping.action {
            Action::SavedSequence(sequence) => saved_word(sequence, &word(&sent)),
            _ => word(&sent),
        };
        let (family, day) = (mapping.action.family(), &mut self.usage_pending);
        let project = self.project.as_deref();
        day.add_in(project, "family", family, 1);
        day.add_in(project, "fired", &format!("{family}: {word}"), 1);
        day.add_in(project, "control", &fired_key(&name, &word), 1);
        if mapping.action == Action::Shortcut {
            let keys = mapping.keys.iter().map(|k| k.split('+').count() as u64);
            day.add_in(project, "keys", "-", keys.sum());
        }
        for prompt in sent.action.prompt_files() {
            day.add_in(project, "prompt", prompt, 1);
            if let Some(project) = project {
                day.add("project-prompt", project, 1);
            }
        }
    }
    /// `mapping` with the one step this press sends; None: a finished sequence, which sends none.
    fn step_of(&self, control: Control, mapping: &Mapping) -> Option<Mapping> {
        let steps = match &mapping.action {
            Action::PromptSequence(steps) => steps.clone(),
            Action::PressSequence(steps) => Action::per_press(steps),
            Action::SavedSequence(name) => {
                let config = mappings::load_config(&self.path).ok()?;
                mappings::saved_sequence(&config, name)?.to_vec()
            }
            _ => return Some(mapping.clone()),
        };
        let at = self.positions.current(control, &steps)?;
        Some(Mapping {
            action: steps[at].clone(),
            ..mapping.clone()
        })
    }
    /// A choice, model, effort or value knob sent or wrote something (`sent`: a choice's one).
    pub(super) fn count_dial(&mut self, on: impl Fn(&Mapping) -> bool, sent: Option<Action>) {
        let Some(mut mapping) = self.run_mappings.iter().find(|m| on(m)).cloned() else {
            return;
        };
        mapping.action = sent.unwrap_or(mapping.action);
        self.count_turn(mapping.control, Some(&mapping));
    }
    /// v9 ticket 18: a knob's step: a turn counts once, however many steps it has.
    pub(super) fn count_turn(&mut self, control: Control, mapping: Option<&Mapping>) {
        let now = self.clock.now();
        let turning = (self.turned.replace((control, now)))
            .is_some_and(|(c, at)| c == control && now.duration_since(at) < TURN);
        if !turning {
            self.count_press(control, mapping);
        }
    }
    /// Write the counts gathered since the last write into today's file.
    pub(super) fn flush_usage(&mut self) {
        self.usage_at = Instant::now();
        let Some(dir) = &self.usage_dir else {
            return;
        };
        match flush(dir, today(), &self.usage_pending) {
            Ok(()) => self.usage_pending = Day::default(),
            Err(error) => self.notice = format!("usage: {error}; counts kept for the next try"),
        }
    }
    pub(super) fn read_insights(&mut self) {
        if let Some(notice) = self.pages.read_insights(self.usage_dir.as_deref()) {
            self.notice = notice;
        }
    }
    /// Enter on Insights' range or project row, or on a family: everything that fired in it.
    pub(super) fn open_insights(&mut self, open: Insight) -> Result<()> {
        let range = RANGES[self.pages.insights_range].0;
        let (title, rows, at) = match open {
            Insight::Range => {
                self.pages.insights_range = (self.pages.insights_range + 1) % RANGES.len();
                self.flush_usage(); // what was pressed just now counts too
                self.read_insights();
                return Ok(());
            }
            Insight::Project => {
                let rows = (self.pages.insights_projects.iter()).map(|(_, row)| row.clone());
                let at = (self.pages.insights_projects.iter())
                    .position(|(of, _)| *of == self.pages.insights_project);
                let title = format!("Which project's counts? · {range} · Esc: back");
                (title, rows.collect(), at.unwrap_or(0))
            }
            Insight::Family(family) => {
                let Some((name, rows)) = self.pages.fired.get(family).cloned() else {
                    return Ok(());
                };
                let of = project_words(&self.pages.insights_project);
                (
                    format!("What fired · {name} · {range}{of} · Esc: back"),
                    rows,
                    0,
                )
            }
        };
        let projects = self.pages.insights_projects.clone();
        let at_menu = std::mem::replace(&mut self.at_menu, false);
        let picked = choose_at(self, &title, &rows, at);
        self.at_menu = at_menu;
        if let (Some(row), Insight::Project) = (picked?, open) {
            self.pages.insights_project = projects[row].0.clone();
            self.flush_usage();
            self.read_insights();
        }
        Ok(())
    }
}

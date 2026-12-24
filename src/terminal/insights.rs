//! v7.7 ticket 164, v9 ticket 18: the usage counts, and 9 Insights from them.

use super::*;
use crate::actions::Action;
use crate::usage::{Day, RANGES, all_time, flush, load, today, word};

/// A knob's steps this close together are one turn.
const TURN: Duration = Duration::from_secs(1);

impl Terminal {
    /// A press, and what it fired: its family and word, the keys a shortcut typed, the prompt it
    /// sent. Counts and names only, never the text.
    pub(super) fn count_press(&mut self, control: Control, fired: Option<&Mapping>) {
        let name = self.name(control);
        self.usage_pending.add("press", &name, 1);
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
            Action::SavedSequence(sequence) => format!("{sequence}: {}", word(&sent)),
            _ => word(&sent),
        };
        let (family, day) = (mapping.action.family(), &mut self.usage_pending);
        day.add("family", family, 1);
        day.add("fired", &format!("{family}: {word}"), 1);
        day.add("control", &format!("{name} → {word}"), 1);
        if mapping.action == Action::Shortcut {
            let keys = mapping.keys.iter().map(|k| k.split('+').count() as u64);
            day.add("keys", "-", keys.sum());
        }
        for prompt in sent.action.prompt_files() {
            day.add("prompt", prompt, 1);
            if let Some(project) = &self.project {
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
    /// Insights' panes from the last 40 weeks of day files, or more for its range.
    pub(super) fn read_insights(&mut self) {
        self.insights_at = Some(Instant::now());
        let Some(dir) = self.usage_dir.clone() else {
            return;
        };
        let today = today();
        let range = match RANGES[self.pages.insights_range].1 {
            0 => all_time(&dir, today),
            days => days,
        };
        let (days, notices) = load(&dir, today, range.max(280));
        if let Some(notice) = notices.first() {
            self.notice = notice.clone();
        }
        (self.pages.insights, self.pages.fired) =
            insights(&days, today, range, self.pages.insights_range);
    }
    /// Enter on Insights' range row, or on a family: everything that fired in it.
    pub(super) fn open_insights(&mut self, family: Option<usize>) -> Result<()> {
        let Some(family) = family else {
            self.pages.insights_range = (self.pages.insights_range + 1) % RANGES.len();
            self.flush_usage(); // what was pressed just now counts too
            self.read_insights();
            return Ok(());
        };
        let Some((name, rows)) = self.pages.fired.get(family).cloned() else {
            return Ok(());
        };
        let range = RANGES[self.pages.insights_range].0;
        let title = format!("What fired · {name} · {range} · Esc: back");
        let at_menu = std::mem::replace(&mut self.at_menu, false);
        let closed = choose(self, &title, &rows);
        self.at_menu = at_menu;
        closed.map(drop)
    }
}

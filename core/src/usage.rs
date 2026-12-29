//! v7.7 ticket 164: what you use, counted per day, kept on this computer. Counts only:
//! never the text of a key or a prompt. One file per day, `YYYY-MM-DD.tsv`, rows of
//! `kind<TAB>key<TAB>count`, and since v9 ticket 159 `<TAB>project`: the current one's name, empty
//! when there was none. A row without it is from before, or doesn't say.
use crate::Result;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// What is counted: presses per control, fired actions per family, keys typed for you,
/// prompts sent per prompt name, agents answered (key: seconds they waited), and (v9 ticket 18)
/// what fired: `family: word` ([`word`]), and `control → word` for each control.
pub const KINDS: [&str; 9] = [
    "press",
    "family",
    "keys",
    "prompt",
    "answered",
    "project",
    "project-prompt",
    "fired",
    "control",
];
/// 9 Insights' and the report's ranges, in days; 0 is all time.
pub const RANGES: [(&str, i64); 6] = [
    ("today", 1),
    ("last 7 days", 7),
    ("last 30 days", 30),
    ("last 60 days", 60),
    ("last 90 days", 90),
    ("all time", 0),
];

/// v9 ticket 18: what a press fired, in words that hold no text of the user's: never a command,
/// a link, a folder or anything typed. A new action has to choose its word here.
pub fn word(mapping: &crate::mappings::Mapping) -> String {
    use crate::actions::{Action, BrowserDo, Playwright};
    let app = |path: &str| {
        let file = Path::new(path).file_stem().unwrap_or_default();
        file.to_string_lossy().into_owned()
    };
    match &mapping.action {
        Action::Shortcut => mapping.keys.join("+"),
        // Never its steps: keys in a row can spell a text.
        Action::Sequence(_) | Action::PressSequence(_) => match mapping.label.is_empty() {
            true => "a step sequence".into(),
            false => format!("the step sequence on {}", mapping.label),
        },
        Action::Prompt { file, .. }
        | Action::PromptOwn { file, .. }
        | Action::NewChat { file, .. } => file.clone(),
        Action::PromptSequence(_) | Action::Choice(_) => "a prompt sequence".into(),
        Action::SavedSequence(name) | Action::SoundCombo(name) => name.clone(),
        Action::Application(path)
        | Action::AppToggle { path, .. }
        | Action::AppToggleQuit(path)
        | Action::AppQuit(path) => app(path),
        Action::Volume { up, step } => {
            format!("Volume {} {step}%", if *up { "up" } else { "down" })
        }
        Action::Media(media) => media.label().into(),
        Action::Browser {
            what: BrowserDo::OpenUrl(_),
            browser,
        } => {
            format!("Open a link in {}", browser.name())
        }
        Action::Playwright(Playwright::Codegen(_)) => "Playwright codegen".into(),
        Action::Playwright(Playwright::Script(name)) => format!("Playwright script {name}"),
        Action::Command { .. } => "a terminal command".into(),
        Action::Password { .. } => "a saved password".into(),
        Action::OrcaKeys(_) => "Orca's keys".into(),
        Action::Value { .. } => "a value in a file".into(),
        Action::AgentKnob { agent, slash, .. } => format!("/{slash} of {agent}"),
        Action::TellAgent { agent, .. }
        | Action::DictatedPrompt { agent, .. }
        | Action::CloseAgent { agent, .. }
        | Action::SettleAgent { agent } => agent.clone(),
        Action::OrcaJump { agent, .. } => agent.clone(),
        Action::HerdrFocus(name) | Action::RexAttach(name) | Action::TmuxJump(name) => name.clone(),
        action @ (Action::Nothing
        | Action::OutputMute
        | Action::MicrophoneMute
        | Action::System(_)
        | Action::Browser { .. }
        | Action::Flow
        | Action::HoldToTalk
        | Action::OpenWhisprAssistant
        | Action::Answer
        | Action::T3(_)
        | Action::T3Thread(_)
        | Action::HerdrWindow(_)
        | Action::CodexChat(_)
        | Action::OpenVibeConsole
        | Action::WhatNeedsMe
        | Action::Project(_)) => action.description(),
    }
}

/// v9 ticket 159: every word `mapping` can be counted under: a step's own for a sequence that
/// sends one a press, with a saved one's name before it.
pub fn words(mapping: &crate::mappings::Mapping, config: &crate::mappings::Config) -> Vec<String> {
    use crate::actions::Action;
    let step = |action: &Action| {
        word(&crate::mappings::Mapping {
            action: action.clone(),
            ..mapping.clone()
        })
    };
    match &mapping.action {
        Action::PromptSequence(steps) | Action::Choice(steps) => steps.iter().map(step).collect(),
        Action::SavedSequence(name) => {
            let steps = crate::mappings::saved_sequence(config, name).unwrap_or_default();
            steps.iter().map(|s| saved_word(name, &step(s))).collect()
        }
        _ => vec![word(mapping)],
    }
}
/// What a saved sequence's step is counted as.
pub fn saved_word(sequence: &str, step: &str) -> String {
    format!("{sequence}: {step}")
}
/// What `control` firing `word` is counted under (kind `control`).
pub fn fired_key(control: &str, word: &str) -> String {
    name(&format!("{control} → {word}"))
}
/// A name as it is kept: one line of 160 characters.
fn name(name: &str) -> String {
    (name.chars().take(160))
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// A fired family, its count, and what fired in it.
pub type Family<'a> = (&'a str, u64, Vec<(String, u64)>);

/// Counts by (kind, key).
pub type Counts = BTreeMap<(String, String), u64>;
/// v9 ticket 159: which project's counts: None is all, `Some(None)` those with no current project.
pub type OfProject = Option<Option<String>>;

/// One day's counts, and the part of them known by the project that was current.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Day(pub Counts, pub BTreeMap<Option<String>, Counts>);

impl Day {
    /// Adds `n` to (kind, key). The key is a name (a control, a family, a prompt file),
    /// cut to one line of 160 characters.
    pub fn add(&mut self, kind: &'static str, key: &str, n: u64) {
        if n == 0 || !KINDS.contains(&kind) {
            return;
        }
        *self.0.entry((kind.into(), name(key))).or_default() += n;
    }
    /// [`Self::add`], known to be `project`'s (None: no project was current).
    pub fn add_in(&mut self, project: Option<&str>, kind: &'static str, key: &str, n: u64) {
        let mut one = Day::default();
        one.add(kind, key, n);
        if !one.0.is_empty() {
            one.1.insert(project.map(name), one.0.clone());
            self.merge(&one);
        }
    }
    pub fn merge(&mut self, other: &Day) {
        fn add(to: &mut Counts, from: &Counts) {
            for (key, n) in from {
                *to.entry(key.clone()).or_default() += n;
            }
        }
        add(&mut self.0, &other.0);
        for (project, counts) in &other.1 {
            add(self.1.entry(project.clone()).or_default(), counts);
        }
    }
    /// v9 ticket 159: `of`'s counts alone.
    pub fn only(&self, of: &OfProject) -> Day {
        match of {
            None => self.clone(),
            Some(project) => {
                let counts = self.1.get(project).cloned().unwrap_or_default();
                Day(counts.clone(), [(project.clone(), counts)].into())
            }
        }
    }
    /// v9 ticket 159: whether something fired here that has no name: counted before v9 ticket 18.
    pub fn unnamed(&self) -> bool {
        self.total("control") < self.total("family")
    }
    pub fn total(&self, kind: &str) -> u64 {
        self.of(kind).map(|(_, n)| n).sum()
    }
    pub fn of<'a>(&'a self, kind: &'a str) -> impl Iterator<Item = (&'a str, u64)> + 'a {
        self.0
            .iter()
            .filter(move |((k, _), _)| k == kind)
            .map(|((_, key), n)| (key.as_str(), *n))
    }
    /// `kind`'s names and counts, the most first.
    pub fn most<'a>(&'a self, kind: &'a str) -> Vec<(&'a str, u64)> {
        let mut all = self.of(kind).collect::<Vec<_>>();
        all.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
        all
    }
    /// v9 ticket 18: each fired family with its count and what fired in it, the most first. The
    /// counts from before the words were kept are one row of their own.
    pub fn families(&self) -> Vec<Family<'_>> {
        let fired = self.most("fired");
        (self.most("family").into_iter())
            .map(|(family, n)| {
                let mut rows = (fired.iter())
                    .filter_map(|(key, n)| {
                        let (f, word) = key.split_once(": ")?;
                        (f == family).then(|| (word.to_owned(), *n))
                    })
                    .collect::<Vec<_>>();
                let named = rows.iter().map(|(_, n)| n).sum::<u64>();
                if named < n {
                    rows.push(("counted before their names were".into(), n - named));
                }
                (family, n, rows)
            })
            .collect()
    }
    /// v9 ticket 18: what `control` fired, the most first.
    pub fn fired_by(&self, control: &str) -> Vec<(&str, u64)> {
        (self.most("control").into_iter())
            .filter_map(|(key, n)| {
                let (c, word) = key.split_once(" → ")?;
                (c == control).then_some((word, n))
            })
            .collect()
    }
    pub fn text(&self) -> String {
        let known = |at: &(String, String)| self.1.values().filter_map(|c| c.get(at)).sum::<u64>();
        let loose = (self.0.iter())
            .map(|(at, n)| (at, n.saturating_sub(known(at))))
            .filter(|(_, n)| *n > 0)
            .map(|((kind, key), n)| format!("{kind}\t{key}\t{n}\n"));
        let split = self.1.iter().flat_map(|(project, counts)| {
            let project = project.as_deref().unwrap_or_default();
            (counts.iter()).map(move |((kind, key), n)| format!("{kind}\t{key}\t{n}\t{project}\n"))
        });
        loose.chain(split).collect()
    }
    /// A day file; any row that isn't `known kind<TAB>key<TAB>number`, with or without a project,
    /// makes it corrupt.
    pub fn parse(text: &str) -> Result<Day> {
        let mut day = Day::default();
        for (number, line) in text.lines().enumerate() {
            let (kind, key, n, project) = match line.split('\t').collect::<Vec<_>>()[..] {
                [kind, key, n] => (kind, key, n, None),
                [kind, key, n, project] => (kind, key, n, Some(project)),
                _ => return Err(format!("line {}: expected kind, key, count", number + 1).into()),
            };
            let kind = KINDS
                .iter()
                .find(|k| **k == kind)
                .ok_or_else(|| format!("line {}: unknown kind {kind:?}", number + 1))?;
            match project {
                None => day.add(kind, key, n.parse()?),
                Some(p) => day.add_in(Some(p).filter(|p| !p.is_empty()), kind, key, n.parse()?),
            }
        }
        Ok(day)
    }
}

/// `$XDG_STATE_HOME/vibeconsole/usage` (default `~/.local/state`).
pub fn dir() -> Result<PathBuf> {
    let base = match std::env::var_os("XDG_STATE_HOME").filter(|v| !v.is_empty()) {
        Some(state) => PathBuf::from(state),
        None => {
            PathBuf::from(std::env::var_os("HOME").ok_or("HOME is not set")?).join(".local/state")
        }
    };
    if !base.is_absolute() {
        return Err("XDG_STATE_HOME must be absolute".into());
    }
    Ok(base.join("vibeconsole/usage"))
}

/// Days since 1970-01-01 from a civil date (H. Hinnant's algorithm).
pub fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year - era * 400;
    let mp = (i64::from(month) + 9) % 12;
    let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}
/// The civil date of a day number.
pub fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}
/// 0 = Monday … 6 = Sunday (1970-01-01 was a Thursday).
pub fn weekday(days: i64) -> i64 {
    (days + 3).rem_euclid(7)
}
/// Today's day number in local time.
pub fn today() -> i64 {
    day_of(std::time::UNIX_EPOCH.elapsed().map_or(0, |t| t.as_secs()))
}
/// The day number in local time of `at`, in seconds since 1970.
pub fn day_of(at: u64) -> i64 {
    match crate::system::clock::local(at) {
        Some(at) => days_from_civil(at.year.into(), at.month, at.day),
        None => (at / 86400) as i64,
    }
}
pub fn file(dir: &Path, day: i64) -> PathBuf {
    let (y, m, d) = civil(day);
    dir.join(format!("{y:04}-{m:02}-{d:02}.tsv"))
}

/// Adds `pending` to `day`'s file, atomically. A corrupt file is moved aside
/// (`.corrupt`) rather than overwritten, and the day starts again from `pending`.
pub fn flush(dir: &Path, day: i64, pending: &Day) -> Result<()> {
    if pending.0.is_empty() {
        return Ok(());
    }
    std::fs::create_dir_all(dir)?;
    let path = file(dir, day);
    let mut total = match std::fs::read_to_string(&path) {
        Ok(text) => Day::parse(&text).unwrap_or_else(|_| {
            let _ = std::fs::rename(&path, path.with_extension("tsv.corrupt"));
            Day::default()
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Day::default(),
        Err(e) => return Err(e.into()),
    };
    total.merge(pending);
    crate::actions::write_atomic(&path, &total.text())
}

/// The last `count` days up to `today`, oldest first, each with its counts (a missing day
/// is empty); a corrupt file is skipped and named in the notices.
pub fn load(dir: &Path, today: i64, count: i64) -> (Vec<(i64, Day)>, Vec<String>) {
    let mut notices = Vec::new();
    let days = (today - count + 1..=today)
        .map(|day| {
            let path = file(dir, day);
            let counts = match std::fs::read_to_string(&path) {
                Ok(text) => Day::parse(&text).unwrap_or_else(|e| {
                    notices.push(format!("usage: {} skipped ({e})", path.display()));
                    Day::default()
                }),
                Err(e) => {
                    if e.kind() != std::io::ErrorKind::NotFound {
                        notices.push(format!("usage: {} skipped ({e})", path.display()));
                    }
                    Day::default()
                }
            };
            (day, counts)
        })
        .collect();
    (days, notices)
}

/// How many days up to `today` there are day files for; 1 without any.
pub fn all_time(dir: &Path, today: i64) -> i64 {
    let first = (std::fs::read_dir(dir).into_iter().flatten().flatten())
        .filter_map(|file| {
            let name = file.file_name().into_string().ok()?;
            let mut parts = name.strip_suffix(".tsv")?.splitn(3, '-');
            let (y, m, d) = (parts.next()?, parts.next()?, parts.next()?);
            let day = days_from_civil(y.parse().ok()?, m.parse().ok()?, d.parse().ok()?);
            // A name that is no date gives another one back.
            (self::file(dir, day).file_name()?.to_str()? == name).then_some(day)
        })
        .min();
    first.map_or(1, |first| (today - first + 1).max(1))
}

/// The heatmap's band for a day's presses: 0, 1–49, 50–149, 150–299, 300+.
pub fn band(presses: u64) -> usize {
    match presses {
        0 => 0,
        1..=49 => 1,
        50..=149 => 2,
        150..=299 => 3,
        _ => 4,
    }
}

/// (current, longest) runs of days with at least one press; the current run may end
/// yesterday (today isn't over).
pub fn streaks(presses: &[u64]) -> (usize, usize) {
    let mut longest = 0;
    let mut run = 0;
    for &n in presses {
        run = if n > 0 { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    let current = match presses.split_last() {
        Some((0, rest)) => rest.iter().rev().take_while(|n| **n > 0).count(),
        _ => presses.iter().rev().take_while(|n| **n > 0).count(),
    };
    (current, longest)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Counts add up across flushes into a day file that holds only names and numbers;
    /// dates, weekdays, bands and streaks come out right; a corrupt day is skipped.
    #[test]
    fn counts_flush_dates_bands_streaks_and_corrupt_days() {
        let dir = std::env::temp_dir().join(format!("vibeconsole-usage-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let day = days_from_civil(2026, 11, 10);
        assert_eq!(civil(day), (2026, 11, 10));
        assert_eq!(weekday(day), 1, "10 Nov 2026 is a Tuesday");
        assert_eq!(civil(days_from_civil(2024, 2, 29) + 1), (2024, 3, 1));
        let mut pending = Day::default();
        pending.add("press", "Bank A Pad 5", 2);
        pending.add("family", "prompt", 1);
        pending.add("prompt", "review", 1);
        pending.add("keys", "-", 3);
        pending.add("typed", "secret text", 1); // not a kind: never stored
        flush(&dir, day, &pending).unwrap();
        flush(&dir, day, &pending).unwrap();
        let text = std::fs::read_to_string(file(&dir, day)).unwrap();
        assert!(text.contains("press\tBank A Pad 5\t4\n"), "{text}");
        assert!(!text.contains("secret"));
        std::fs::write(file(&dir, day - 1), "press\tPad\tlots\n").unwrap();
        let (days, notices) = load(&dir, day, 3);
        assert_eq!(days.len(), 3);
        assert_eq!(days[2].1.total("press"), 4);
        assert_eq!(days[1].1, Day::default());
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert_eq!(
            [0, 1, 49, 50, 149, 150, 299, 300].map(band),
            [0, 1, 1, 2, 2, 3, 3, 4]
        );
        assert_eq!(
            streaks(&[1, 1, 0, 2, 3, 4, 0]),
            (3, 3),
            "today not over yet"
        );
        assert_eq!(streaks(&[5, 5, 5, 0, 1]), (1, 3));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

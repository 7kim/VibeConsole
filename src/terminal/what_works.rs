//! v9 ticket 28: 8 System › What works here: every feature on this system, and the repair of one
//! that needs a step. Which features and why: `vibeconsole_core::session::features`.
use super::*;
use crate::runtime::{Fix, Problem};
use std::sync::mpsc::{Receiver, RecvError, TryRecvError, channel};
use vibeconsole_core::session::features::{Here, State, features};

/// The page. Opening it only reads; Enter on a feature that needs a step offers its repair.
pub(super) fn what_works(ui: &mut impl Ui, path: &Path) -> Result<()> {
    let mut at = 0;
    loop {
        let config = mappings::load_config(path).map_err(stage(Stage::FileIo))?;
        let Some(found) = ui.what_works(&config)? else {
            return Ok(());
        };
        let (rows, of) = feature_rows(ui, &found);
        let count = |wanted: fn(&State) -> bool| found.iter().filter(|f| wanted(&f.state)).count();
        let title = format!(
            "What works here\n✓ {} work · ! {} need a step (Enter offers it) · ✗ {} unavailable",
            count(|s| matches!(s, State::Works(_))),
            count(|s| matches!(s, State::Step(_))),
            count(|s| matches!(s, State::Unavailable(_))),
        );
        let options = [rows, strings(&["Refresh", "Back"])].concat();
        loop {
            match choose_at(ui, &title, &options, at)? {
                Some(row) if row == of.len() => break, // Refresh
                Some(row) if row < of.len() => {
                    at = row;
                    if let Some(State::Step(problem)) = of[row].map(|f| &found[f].state) {
                        if let Err(error) = ui.fix(problem) {
                            choose(ui, &error.to_string(), &strings(&["Back"]))?;
                        }
                        break;
                    }
                }
                _ => return Ok(()),
            }
        }
    }
}
/// The page's rows, and which feature each one is about (none: a group's heading).
fn feature_rows(ui: &impl Screen, found: &[Feature]) -> (Vec<String>, Vec<Option<usize>>) {
    let (mut rows, mut of) = (Vec::new(), Vec::new());
    let mut group = "";
    for (at, feature) in found.iter().enumerate() {
        if feature.group != group {
            group = feature.group;
            rows.push(format!("── {group}"));
            of.push(None);
        }
        let (mark, why) = match &feature.state {
            State::Works(note) => ("✓", note.clone()),
            State::Step(problem) => {
                let why = &problem.message;
                let why = why.strip_prefix(&feature.name).unwrap_or(why);
                ("!", why.trim_start().to_owned())
            }
            State::Unavailable(why) => ("✗", why.clone()),
        };
        let line = match why.is_empty() {
            true => format!("{mark} {}", feature.name),
            false => format!("{mark} {}: {why}", feature.name),
        };
        let lines = wrapped_rows(ui, &[line]);
        of.extend(lines.iter().map(|_| Some(at)));
        rows.extend(lines);
    }
    (rows, of)
}
impl Terminal {
    /// Waits for a check beside the session, which keeps running. None when the user leaves;
    /// `RecvError` when the check stopped.
    pub(super) fn wait_probe<T>(
        &mut self,
        title: &str,
        probe: &Receiver<T>,
    ) -> Result<Option<std::result::Result<T, RecvError>>> {
        let checking = format!("{title} · Checking…\n> Back");
        self.draw(&checking)?;
        loop {
            match probe.try_recv() {
                Ok(found) => return Ok(Some(Ok(found))),
                Err(TryRecvError::Disconnected) => return Ok(Some(Err(RecvError))),
                Err(TryRecvError::Empty) => {}
            }
            match self.key()? {
                Some(Key::Escape | Key::Enter) => return Ok(None),
                Some(Key::Click(column, row)) if self.details_row_at(column, row) == Some(1) => {
                    return Ok(None);
                }
                _ => {}
            }
            self.draw_frame(&checking)?;
        }
    }
    pub(super) fn probe_features(
        &mut self,
        config: &mappings::Config,
    ) -> Result<Option<Vec<Feature>>> {
        self.read_problems();
        let (problems, config) = (self.pages.problems.clone(), config.clone());
        let pads = self.gamepad.as_ref().map(|pad| pad.connection_info());
        let pads = (pads.iter().flatten())
            .map(|pad| pad.name.clone())
            .collect::<Vec<_>>();
        let xbox = match pads.is_empty() {
            true if self.gamepad.is_none() && !self.xbox_notice.is_empty() => {
                Err(self.xbox_notice.clone())
            }
            true => Err("none is connected".to_owned()),
            false => Ok(format!("connected ({})", pads.join(", "))),
        };
        let codex_reported = self.codex_hooks_note().is_none();
        let (sender, probe) = channel();
        std::thread::Builder::new()
            .spawn(move || drop(sender.send(probed(&problems, &config, xbox, codex_reported))))
            .map_err(stage(Stage::Process))?;
        match self.wait_probe("What works here", &probe)? {
            Some(found) => found.map(Some).map_err(|_| "its check stopped".into()),
            None => Ok(None),
        }
    }
    /// v7.7 ticket 157: Enter on a problem: a fixed command asks first and runs through the
    /// runner (one argument each, never a shell); a shown fix says what to run.
    pub(super) fn fix_problem(&mut self, problem: &Problem) -> Result<()> {
        match &problem.fix {
            Fix::Run { args, ask } => {
                let text = format!("{}\n\n{ask}", problem.message);
                if question(self, &text, &strings(&["Cancel", "Fix"]))? == Some(1) {
                    let args = args.iter().map(String::as_str).collect::<Vec<_>>();
                    let said = match Host::run(self, &args) {
                        Err(e) if e.to_string().contains("dismissed") => {
                            self.notice = format!(
                                "{}: polkit: the password prompt was cancelled; nothing changed",
                                problem.stage
                            );
                            return Ok(());
                        }
                        said => said.map_err(|e| format!("{}: {e}", problem.stage))?,
                    };
                    self.read_problems();
                    // Probed again, never assumed (wispr-flow ticket 01).
                    let said = match said.trim() {
                        _ if self.pages.problems.iter().any(|p| p.stage == problem.stage) => {
                            "fix run, but it is still listed"
                        }
                        "" => "fix run",
                        said => said,
                    };
                    self.notice = format!("{}: {said}", problem.stage);
                }
            }
            Fix::Show(text) => {
                choose(
                    self,
                    &format!("{}\n\n{text}", problem.message),
                    &strings(&["Back"]),
                )?;
            }
            Fix::Flow => {
                self.request_flow()
                    .map_err(|e| format!("{}: {e}", problem.stage))?;
                self.read_problems();
            }
        }
        Ok(())
    }
}
/// The features as this system answers; only reads.
#[cfg(not(test))]
fn probed(
    problems: &[Problem],
    config: &mappings::Config,
    xbox: std::result::Result<String, String>,
    codex_reported: bool,
) -> Vec<Feature> {
    let mut run = crate::gamepad::run_program();
    let hosts = |name: &str| match name {
        // GNOME's screen reader has Orca IDE's name.
        "orca" => crate::actions::orca_program().is_ok(),
        name => vibeconsole_core::installed(name).is_some(),
    };
    let has = |name: &str| match name {
        "varlock" => vibeconsole_core::varlock::installed(),
        name => vibeconsole_core::emulated().is_some() || crate::actions::on_path(name),
    };
    let label = |line: String, label: &str| line.trim_start_matches(label).to_owned();
    features(&Here {
        desktop: &std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default(),
        problems,
        hosts: &hosts,
        has: &has,
        bus_names: crate::actions::bus_names(&mut *run).map_err(|e| e.to_string()),
        opens: &|app| crate::actions::opens_links(app.word(), &|| false),
        dictation: crate::runtime::dictation_state(config),
        lock: label(
            screen_lock::screen_lock_line(
                &screen_lock::screen_lock_now(),
                screen_lock::screen_lock_asking(),
            ),
            "Screen lock: ",
        ),
        inputs: match vibeconsole_core::button_devices::scan() {
            Ok(devices) if devices.is_empty() => Err("no device with keys can be read".into()),
            Ok(devices) => Ok(devices.len()),
            Err(e) => Err(e.to_string()),
        },
        keyboards: crate::recording::permissions().map_err(|e| e.to_string()),
        t3_keys: crate::actions::t3_key_file().is_ok_and(|file| file.is_file()),
        playwright: crate::actions::playwright_dir()
            .is_ok_and(|dir| dir.join("node_modules/.bin/playwright").is_file()),
        agent: config.look.default_agent,
        codex_reported,
        devices: crate::runtime::devices_found(xbox),
        hooks: crate::status::TOOLS.map(|tool| {
            label(
                tool.hooks_status(),
                &format!("{} status hooks: ", tool.name),
            )
        }),
    })
}
/// Tests ask nothing real: a GNOME session where all but `problems` works.
#[cfg(test)]
fn probed(
    problems: &[Problem],
    config: &mappings::Config,
    xbox: std::result::Result<String, String>,
    codex_reported: bool,
) -> Vec<Feature> {
    let mut here = tests::session("GNOME", problems, config.look.default_agent);
    here.codex_reported = codex_reported;
    here.devices = vec![("Xbox controller".into(), xbox)];
    features(&here)
}
#[cfg(test)]
mod tests;

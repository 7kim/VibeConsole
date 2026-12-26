//! v9 ticket 28: 8 System › What works here: every feature on this system, and the repair of one
//! that needs a step. Which features and why: `vibeconsole_core::session::features`.
use super::*;
use crate::gamepad::ControllerConnection;
use crate::runtime::{Fix, Problem};
use std::sync::mpsc::{Receiver, RecvError, TryRecvError, channel};
use vibeconsole_core::session::features::{Here, State, counts, features, plain_text};

/// The page. Opening it only reads; Enter on a feature that needs a step offers its repair.
pub(super) fn what_works(ui: &mut impl Ui, path: &Path) -> Result<()> {
    let mut at = 0;
    loop {
        let config = mappings::load_config(path).map_err(stage(Stage::FileIo))?;
        let Some(found) = ui.what_works(&config)? else {
            return Ok(());
        };
        let (rows, of) = feature_rows(ui, &found);
        let title = format!("What works here\n{}", counts(&found, " (Enter offers it)"));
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
        let lines = wrapped_rows(ui, &[feature.line()]);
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
        let xbox = match &self.gamepad {
            None if !self.xbox_notice.is_empty() => Err(self.xbox_notice.clone()),
            pad => Ok(pad
                .as_ref()
                .map_or_else(Vec::new, |pad| pad.connection_info())),
        };
        let codex_reported = codex_reported(self.codex_hooks_note(), self.reports_dir());
        let (sender, probe) = channel();
        std::thread::Builder::new()
            .spawn(move || drop(sender.send(probed(&problems, &Ok(config), xbox, codex_reported))))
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
type Answer<T> = std::result::Result<T, String>;

/// v9 ticket 175: `vibeconsole what-works`: the page's list as plain text, without a session:
/// only reads, beside the login service.
pub fn what_works_command() -> Result<String> {
    let config = mappings::config_path()
        .and_then(|path| mappings::read_config(&path))
        // Its own words can quote what is saved, and this text is made to be pasted.
        .map_err(|_| "the config can't be read; vibeconsole config check says why".to_owned());
    let xbox = crate::gamepad::Pad::open()
        .map(|pad| pad.connection_info())
        .map_err(|e| e.to_string());
    let mut run = crate::gamepad::run_program();
    let other = crate::runtime::other_desktop();
    let mut problems = crate::runtime::system_problems(&mappings::path_var(), other, &mut run);
    problems.extend(crate::runtime::older_extension(&mut run));
    let codex = crate::status::TOOLS
        .into_iter()
        .find(|t| t.program == "codex");
    let hooks = codex.ok_or("no Codex hooks")?.hooks_file();
    let note = crate::status::codex_hooks_note(hooks, crate::status::state_dir());
    let codex_reported = codex_reported(note, crate::status::state_dir());
    let found = probed(&problems, &config, xbox, codex_reported);
    Ok(plain_text(&crate::version(), &found))
}
/// Whether Codex reported since its hooks were written; without the reports' folder, unknown.
fn codex_reported(note: Option<String>, reports: Result<PathBuf>) -> Answer<bool> {
    reports.map(|_| note.is_none()).map_err(|e| e.to_string())
}
fn default_agent(config: &Answer<mappings::Config>) -> Answer<mappings::AgentKind> {
    config
        .as_ref()
        .map(|c| c.look.default_agent)
        .map_err(Clone::clone)
}
/// The controllers by name, or why there is none.
fn xbox_found(pads: Answer<Vec<ControllerConnection>>) -> Answer<String> {
    let names = pads?.into_iter().map(|pad| pad.name).collect::<Vec<_>>();
    match names.is_empty() {
        true => Err("none is connected".into()),
        false => Ok(format!("connected ({})", names.join(", "))),
    }
}
/// The features as this system answers; only reads.
#[cfg(not(test))]
fn probed(
    problems: &[Problem],
    config: &Answer<mappings::Config>,
    xbox: Answer<Vec<ControllerConnection>>,
    codex_reported: Answer<bool>,
) -> Vec<Feature> {
    let mut run = crate::gamepad::run_program();
    let hosts = |name: &str| match name {
        // GNOME's screen reader has Orca IDE's name.
        "orca" => crate::actions::orca_program().is_ok(),
        name => vibeconsole_core::installed(name).is_some(),
    };
    let has = |name: &str| {
        vibeconsole_core::emulated().is_some()
            || match name {
                "varlock" => vibeconsole_core::varlock::installed(),
                name => crate::actions::on_path(name),
            }
    };
    let label = |line: String, label: &str| line.trim_start_matches(label).to_owned();
    features(&Here {
        desktop: &std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default(),
        problems,
        hosts: &hosts,
        has: &has,
        bus_names: crate::actions::bus_names(&mut *run).map_err(|e| e.to_string()),
        opens: &|app| crate::actions::opens_links(app.word(), &|| false),
        dictation: match config {
            Ok(config) => crate::runtime::dictation_state(config),
            Err(e) => State::Unavailable(format!("which app is picked is unknown: {e}")),
        },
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
        agent: default_agent(config),
        codex_reported,
        devices: crate::runtime::devices_found(xbox_found(xbox)),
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
    config: &Answer<mappings::Config>,
    xbox: Answer<Vec<ControllerConnection>>,
    codex_reported: Answer<bool>,
) -> Vec<Feature> {
    let mut here = tests::session("GNOME", problems, Default::default());
    here.agent = default_agent(config);
    here.codex_reported = codex_reported;
    here.devices = vec![("Xbox controller".into(), xbox_found(xbox))];
    features(&here)
}
#[cfg(test)]
mod tests;

//! What the pages list, gathered: from the config's folder, the PATH and home folder, and what
//! only the shell can answer. Nothing here is asked while a page is drawn.

use super::agents::clock;
use super::dictation::Dictation;
use super::lights::Lights;
use super::pages::*;
use super::problems::*;
use crate::config::{DONE, Earlier, before};
use crate::usage::{RANGES, all_time, load, today};
use crate::{Result, Stage, mappings, staged as stage};
use std::cell::OnceCell;
use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Where the pages' facts are read.
pub struct Places {
    /// The config file; the prompts, history and own skills are beside it.
    pub config: PathBuf,
    /// The PATH programs are looked up on; none found there is run.
    pub path_var: OsString,
    pub home: Option<PathBuf>,
    /// The hooks' last reports.
    pub reports: Option<PathBuf>,
    /// The usage counts' day files.
    pub usage: Option<PathBuf>,
    /// This session names a desktop other than GNOME.
    pub other_desktop: bool,
}

/// What the running shell answers for the pages.
pub trait Outside {
    /// Runs a program through the injected runner.
    fn run(&mut self, args: &[&str]) -> Result<String>;
    fn orca_program() -> Result<String>;
    /// A question to Orca about one folder, answered on a thread of its own. As it stands here
    /// the runner is asked at once, before that thread: a shell that starts programs has its own.
    fn orca_workspace_probe(&mut self, args: &[&str; 9]) -> OrcaWorkspaceProbe {
        let answer = orca_workspace_answer(self.run(args));
        Box::new(move || answer)
    }
    /// Whether the login service is enabled; None: it can't be asked.
    fn login_on(&mut self) -> Option<bool>;
    fn xbox_link(&self) -> (Option<crate::gamepad::Link>, Option<String>);
    /// v9 ticket 210: each controller's driver, when two differ.
    fn mixed_drivers(&self) -> Vec<String>;
    /// Whether VibeConsole's Xbox light rule is installed.
    fn light_rule(&self) -> bool;
    /// Where `tool` keeps its hooks.
    fn hooks_file(&self, tool: crate::status::Tool) -> Result<PathBuf>;
    /// This run's lights, for what it found unavailable.
    fn lights(&self) -> &Lights;
    /// Flow's state: the note, what the desktop lets it bind, and how a shortcut's clashes are found.
    fn dictation(&mut self) -> &mut Dictation;
}

/// A shortcut clash scan in flight: the shortcut it was asked for, and its answer.
pub type ClashProbe = (Vec<String>, std::sync::mpsc::Receiver<Vec<String>>);

pub fn agent_install_status(
    path: &(impl AsRef<OsStr> + ?Sized),
    home: Option<&Path>,
    binary: &str,
) -> Option<String> {
    let on_path = mappings::executable_path(path, binary);
    if binary == "omp"
        && let Some(bin) = home.map(|home| home.join(".bun/bin"))
        && let Some(launcher) = mappings::executable_path(&bin, binary)
    {
        let uses_bun = on_path.as_ref().is_some_and(|found| {
            std::fs::canonicalize(found)
                .ok()
                .zip(std::fs::canonicalize(launcher).ok())
                .is_some_and(|(found, launcher)| found == launcher)
        });
        if on_path.is_none() || (uses_bun && !mappings::executable_on_path(path, "bun")) {
            return Some("installed · unavailable on this PATH".into());
        }
    }
    on_path.map(|_| format!("installed ({binary} on PATH)"))
}
/// v7.8 ticket 47: why `method`'s tool can't install here (None: it can). Bun links what
/// it installs into ~/.bun/bin, so that folder must be on PATH for the agent to be found.
pub fn installer_missing(
    path: &(impl AsRef<OsStr> + ?Sized),
    home: Option<&Path>,
    method: mappings::Installer,
) -> Option<String> {
    let tool = method.tool()?;
    if !mappings::executable_on_path(path, tool) {
        return Some(format!(
            "{} needs {tool}, which isn't on PATH",
            method.word()
        ));
    }
    let bun_bin = home.map(|home| home.join(".bun/bin"));
    if method == mappings::Installer::Bunx
        && !bun_bin.is_some_and(|bin| std::env::split_paths(path).any(|p| p == bin))
    {
        return Some("bunx needs ~/.bun/bin on PATH, where Bun puts what it installs".into());
    }
    None
}
/// [`OrcaFolderCheck`] for `config`: `previous` while its folders are the same. Waits for Orca.
pub fn orca_folder_check(
    previous: Option<OrcaFolderCheck>,
    config: &mappings::Config,
    program: impl FnOnce() -> Result<String>,
    probe: impl FnMut(&[&str; 9]) -> OrcaWorkspaceProbe,
) -> OrcaFolderCheck {
    let folders = orca_folders(config);
    previous
        .filter(|check| check.folders == folders)
        .unwrap_or_else(|| {
            let (refused, unchecked) = check_orca_folders(folders.clone(), program, probe)();
            OrcaFolderCheck {
                folders,
                refused,
                unchecked,
                asking: false,
            }
        })
}
/// The folders of `config`'s Orca agents.
fn orca_folders(config: &mappings::Config) -> BTreeSet<String> {
    (config.agents.iter())
        .filter(|agent| agent.host.backend().workspaces)
        .filter_map(|agent| config.agent_directory(agent).ok().flatten())
        .collect()
}
/// The folders Orca refuses, and why some or all weren't checked.
pub type OrcaFolders = (BTreeSet<String>, Option<String>);
const ORCA_CHECK_TIMEOUT: Duration = Duration::from_secs(3);
pub const ORCA_NO_ANSWER: &str = "Orca didn't answer (is it running?)";
/// One request per folder, with one deadline for the entire list. Asked, and waited for, when
/// what this returns is called.
fn check_orca_folders(
    folders: BTreeSet<String>,
    program: impl FnOnce() -> Result<String>,
    mut probe: impl FnMut(&[&str; 9]) -> OrcaWorkspaceProbe,
) -> Box<dyn FnOnce() -> OrcaFolders + Send> {
    if folders.is_empty() {
        return Box::new(Default::default);
    }
    let program = match program() {
        Ok(program) => program,
        Err(error) => {
            let error = error.to_string();
            return Box::new(|| (BTreeSet::new(), Some(error)));
        }
    };
    let asks = (folders.into_iter())
        .map(|folder| {
            let worktree = crate::actions::orca_worktree(&folder);
            let probe = probe(&orca_workspace_args(&program, &worktree, "--signal=KILL"));
            (folder, probe)
        })
        .collect::<Vec<_>>();
    Box::new(move || {
        let (mut refused, asked) = (BTreeSet::new(), asks.len());
        let deadline = Instant::now() + ORCA_CHECK_TIMEOUT;
        let (send, recv) = std::sync::mpsc::channel();
        for (folder, probe) in asks {
            let send = send.clone();
            // A failed spawn or an expired command contributes no answer.
            let _ = std::thread::Builder::new().spawn(move || {
                if Instant::now() < deadline
                    && let Some(has_workspace) = probe()
                    && Instant::now() < deadline
                {
                    let _ = send.send((folder, has_workspace));
                }
            });
        }
        drop(send);
        let mut answered = 0;
        while let Ok((folder, has_workspace)) =
            recv.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            answered += 1;
            if !has_workspace {
                refused.insert(folder);
            }
        }
        let unchecked = match answered {
            all if all == asked => None,
            0 => Some(ORCA_NO_ANSWER.to_owned()),
            _ => Some("some workspace requests got no reply".into()),
        };
        (refused, unchecked)
    })
}
pub fn orca_workspace_args<'a>(
    program: &'a str,
    worktree: &'a str,
    signal: &'a str,
) -> [&'a str; 9] {
    [
        "timeout",
        signal,
        "3",
        program,
        "worktree",
        "show",
        "--worktree",
        worktree,
        "--json",
    ]
}
pub fn orca_workspace_answer(reply: Result<String>) -> Option<bool> {
    let (output, succeeded) = match reply {
        Ok(output) => (output, true),
        Err(error) => (error.to_string(), false),
    };
    // The runner prefixes Orca's refusal JSON with the command name on exit 1.
    let json = output.strip_prefix("timeout: ").unwrap_or(&output);
    let reply: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
    if reply["ok"] == false && reply["error"]["code"] == "selector_not_found" {
        Some(false)
    } else if succeeded && reply["ok"] == true {
        Some(true)
    } else {
        None
    }
}
pub type OrcaWorkspaceProbe = Box<dyn FnOnce() -> Option<bool> + Send>;
/// What a save changed: `older` is the setup before it, `newer` the config after it.
pub fn change(older: &Earlier, newer: &mappings::Config) -> String {
    let renames = &older.renames;
    let renamed = (renames.prompts.iter().rev().map(|names| ("prompt", names)))
        .chain(
            renames
                .projects
                .iter()
                .rev()
                .map(|names| ("project", names)),
        )
        .map(|(kind, (new, old))| format!("{kind} {old} renamed to {new}"))
        .collect::<Vec<_>>();
    let summary = mappings::change_summary(&older.config, newer);
    match older.config.mappings == newer.mappings {
        _ if renamed.is_empty() => summary,
        true => renamed.join(", "),
        false => format!("{}; {summary}", renamed.join(", ")),
    }
}
/// v7.7 ticket 163: the newest history entry against `current`: `14:02 · <what changed>`.
pub fn last_change(path: &Path, current: &mappings::Config) -> Result<Option<(Earlier, String)>> {
    let Some((file, secs)) = mappings::history(path).into_iter().next() else {
        return Ok(None);
    };
    let older = before(&file, current).map_err(stage(Stage::FileIo))?;
    let change = format!("{} · {}", clock(secs), change(&older, current));
    Ok(Some((older, change)))
}
/// The saved prompts in `dir`, sorted, without the editor's hidden scratch files; none while it doesn't exist. A read: it creates nothing (v9
/// ticket 51: the status refresh reads it, so Dictation health once made `prompts/`).
pub fn prompt_files(dir: &Path) -> Result<Vec<String>> {
    let read = match std::fs::read_dir(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        read => read.map_err(stage(Stage::FileIo))?,
    };
    let mut files = read
        .filter_map(|e| e.ok())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| mappings::simple_name(name) && dir.join(name).is_file())
        .collect::<Vec<_>>();
    files.sort();
    Ok(files)
}
/// The prompts in Done; none (and no folder made) before the first single-use prompt is sent.
pub fn done_files(dir: &Path) -> Result<Vec<String>> {
    match dir.join(DONE).is_dir() {
        true => prompt_files(&dir.join(DONE)),
        false => Ok(Vec::new()),
    }
}
impl Pages {
    /// 8 System's row for the speakers' lights, as the last write left them.
    pub fn refresh_speaker_problem(&mut self, lights: &Lights) {
        let label = "Speakers RGB";
        let message = if lights.accessories_failed[0] {
            Some("Speakers RGB: a lighting effect could not be written")
        } else {
            lights.speakers_unavailable.as_deref()
        };
        let existing = self
            .problems
            .iter()
            .position(|problem| problem.stage == label);
        match (existing, message.filter(|_| lights.speakers_on())) {
            (Some(index), Some(message)) => {
                if self.problems[index].message != message {
                    self.problems[index].message = message.into();
                }
            }
            (Some(index), None) => {
                self.problems.remove(index);
            }
            (None, Some(message)) => {
                self.problems.push(light_problem(label, message.into()));
            }
            (None, None) => {}
        }
    }
    /// v7.7 ticket 157: doctor's problems, probed now (the extension through the runner).
    pub fn read_problems(&mut self, places: &Places, outside: &mut impl Outside) {
        let clashes = self
            .problems
            .extract_if(.., |p| p.stage == SHORTCUT_CLASH)
            .collect::<Vec<_>>();
        self.problems = system_problems(&places.path_var, places.other_desktop, |args| {
            outside.run(args)
        });
        // v7.7 ticket 192: a light switched on in Status light patterns that this run found
        // unavailable (no probe here: the mouse's would take half a second). The Xbox button
        // light and the M light keep no such record; doctor checks those.
        let lights = outside.lights();
        if let Some(devices) = &lights.devices {
            let mouse = lights.mouse.as_ref().is_some_and(|m| m.unavailable());
            let failed = [
                lights.button_light_failed,
                lights.lock_failed,
                lights.macro_missing,
                lights.rgb_failed,
                false, // The background speaker probe refreshes its own row.
                lights.accessories_failed[1],
                mouse,
            ];
            for ((label, on), failed) in light_switches(true, devices).into_iter().zip(failed) {
                if on && failed {
                    self.problems.push(light_problem(
                        label,
                        format!("{label}: unavailable when this run tried it; vibeconsole doctor says why"),
                    ));
                }
            }
        }
        self.problems
            .extend(older_extension(|args| outside.run(args)));
        // v7.7 ticket 250: this run's Xbox watcher couldn't start: presses show within 50 ms.
        if let Some(why) = crate::wake::watcher_error() {
            self.problems.push(Problem {
                stage: "Xbox wake",
                message: crate::wake::line(Err(why.to_owned())),
                fix: Fix::Show("vibeconsole doctor shows the Xbox controllers line and why".into()),
            });
        }
        // v7.7 ticket 242: the login service's note that Flow can't hear its keyboard, from
        // the file doctor reads; no file, nothing listed.
        // Another Dictation app selected: no repair to offer (wispr-flow ticket 11).
        let config = mappings::load_config(&places.config).ok();
        if let Some(note) = outside.dictation().note()
            && config.as_ref().is_none_or(|c| c.dictation.repairable())
        {
            self.problems.push(Problem {
                stage: "Wispr Flow",
                message: note,
                fix: Fix::Flow,
            });
        }
        // wispr-flow tickets 03, 08: a saved shortcut Flow can't bind here, or not the one the
        // desktop approved for it.
        let keys = config
            .filter(|c| c.dictation.repairable())
            .map_or_else(Vec::new, |c| c.flow_shortcut);
        if !keys.is_empty()
            && let crate::flow::Verdict::Bad(why, approved) =
                (outside.dictation().desktop_shortcuts()).verdict(&keys)
        {
            self.problems.push(Problem {
                stage: "Flow shortcut",
                message: why,
                fix: Fix::Show(format!(
                    "{}\nHold to talk keeps holding the saved one until you change it.",
                    flow_shortcut_advice(approved.as_deref())
                )),
            });
        }
        self.refresh_speaker_problem(outside.lights());
        if keys == self.clash_keys {
            self.problems.extend(clashes);
        } else {
            self.clash_keys = keys;
            self.clash_at = None;
        }
        // System refreshes every status interval while open. Keep GNOME reads off the loop.
        if !self.clash_keys.is_empty()
            && self.clash_probe.is_none()
            && self
                .clash_at
                .is_none_or(|at| at.elapsed() >= Duration::from_secs(5))
        {
            let keys = self.clash_keys.clone();
            let requested = keys.clone();
            let scan = outside.dictation().clashes;
            let (sender, receiver) = std::sync::mpsc::channel();
            std::thread::spawn(move || drop(sender.send(scan(&keys))));
            self.clash_at = Some(Instant::now());
            self.clash_probe = Some((requested, receiver));
        }
        self.problems_at = Some(Instant::now());
    }
    /// The shortcut clashes a scan of [`Self::read_problems`] found, once it is done.
    pub fn take_shortcut_clashes(&mut self, config: &Path) {
        use std::sync::mpsc::TryRecvError;
        let Some((requested, probe)) = &self.clash_probe else {
            return;
        };
        let lines = match probe.try_recv() {
            Ok(lines) => lines,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Vec::new(),
        };
        let current = *requested == self.clash_keys
            && mappings::load_config(config)
                .is_ok_and(|c| c.dictation.repairable() && c.flow_shortcut == *requested);
        self.clash_probe = None;
        if !current {
            return;
        }
        self.problems.retain(|p| p.stage != SHORTCUT_CLASH);
        self.problems.extend(lines.into_iter().filter_map(|line| {
            let shown = line.strip_prefix("Problem · ")?;
            let (message, fix) = shown.rsplit_once("; ")?;
            message.strip_prefix("Shortcut clash: ")?;
            Some(Problem {
                stage: SHORTCUT_CLASH,
                message: message.into(),
                fix: Fix::Show(fix.into()),
            })
        }));
    }
    /// What page `tab` lists, from `config` and what is on disk; a notice when something was
    /// left out. After a command and with the status refresh, never while drawing.
    pub fn gather<O: Outside>(
        &mut self,
        tab: usize,
        config: mappings::Config,
        places: &Places,
        outside: &mut O,
    ) -> Option<String> {
        let (path_var, home) = (&*places.path_var, places.home.as_deref());
        let mut notice = None;
        self.my_skills = crate::skills::mine(&places.config);
        self.deleted_skills = crate::skills::deleted(&places.config).len();
        if let Ok(dir) = crate::actions::prompts_dir_for(&places.config) {
            self.prompt_names = prompt_files(&dir).unwrap_or_default();
            self.done_names = done_files(&dir).unwrap_or_default();
        } else {
            self.prompt_names.clear();
            self.done_names.clear();
        }
        if tab == 6 {
            self.tuning_rows = tuning_rows(
                &config,
                outside.xbox_link(),
                &outside.mixed_drivers(),
                outside.light_rule(),
            );
        }
        if tab == 8
            && self
                .insights_at
                .is_none_or(|at| at.elapsed() >= Duration::from_secs(10))
        {
            notice = self.read_insights(places.usage.as_deref());
        }
        if tab == 1 {
            self.undo_row = match last_change(&places.config, &config) {
                Ok(Some((_, change))) => change,
                Ok(None) => "nothing to undo yet".into(),
                Err(error) => error.to_string(),
            };
        }
        if tab == 2 || tab == 9 {
            self.skills_installed = home.is_some_and(crate::skills::skills_installed);
            self.agents_found = mappings::AgentKind::ALL
                .iter()
                .map(|agent| agent_install_status(path_var, home, agent.binary()))
                .collect();
            let choice = config.look.agent_installer;
            self.install_plans = mappings::AgentKind::ALL
                .into_iter()
                .map(|agent| {
                    mappings::pick_installer(choice, agent, |m| {
                        installer_missing(path_var, home, m)
                    })
                })
                .collect();
            self.installer_tools = ["curl", "bun", "npm", "pnpm", "mise"]
                .into_iter()
                .filter(|tool| mappings::executable_on_path(path_var, tool))
                .collect();
            self.reporting = reporting_rows(places.reports.clone(), &self.agents_found, |tool| {
                outside.hooks_file(tool)
            });
        }
        if tab == 2 && self.needs.is_some() {
            // v9 ticket 188: "What needs me?" doesn't show the check, which can wait on Orca.
        } else if tab == 2 {
            let folders = orca_folders(&config);
            let checked = self.orca_check.as_ref();
            if checked.is_none_or(|check| check.folders != folders) {
                self.forget_orca_check();
                self.orca_check = Some(OrcaFolderCheck {
                    asking: !folders.is_empty(),
                    folders,
                    refused: BTreeSet::new(),
                    unchecked: None,
                });
                self.ask_orca_folders(outside);
            }
        } else {
            self.forget_orca_check();
        }
        if tab == 7 {
            // v7.7 ticket 179: asked each time, never a saved copy (ticket 21).
            self.login_on = outside.login_on();
        }
        self.agent_cards = config.look.agent_cards;
        if self.prompt_sequence_use_counts.get().is_some() && self.view.as_ref() != Some(&config) {
            self.prompt_sequence_use_counts = OnceCell::new();
        }
        self.view = Some(config);
        notice
    }
    /// The visit is over, or its folders changed: an answer still to come changes nothing.
    fn forget_orca_check(&mut self) {
        self.orca_check = None;
        if let Some((_, wanted)) = &mut self.orca_asked {
            *wanted = false;
        }
    }
    /// v9 ticket 200: asks Orca beside the session. While an earlier question is under way it
    /// waits for its end ([`Self::take_orca_folders`]).
    fn ask_orca_folders<O: Outside>(&mut self, outside: &mut O) {
        let check = self.orca_check.as_ref().filter(|check| check.asking);
        let (Some(check), None) = (check, &self.orca_asked) else {
            return;
        };
        let ask = check_orca_folders(check.folders.clone(), O::orca_program, |args| {
            outside.orca_workspace_probe(args)
        });
        let (sender, answer) = std::sync::mpsc::channel();
        // A thread that can't start drops the sender: heard as no answer.
        let _ = std::thread::Builder::new().spawn(move || {
            let _ = sender.send(ask());
            crate::system::wake::wake();
        });
        self.orca_asked = Some((answer, true));
    }
    /// What Orca answered, once it has.
    pub fn take_orca_folders<O: Outside>(&mut self, outside: &mut O) {
        use std::sync::mpsc::TryRecvError;
        let Some((answer, wanted)) = &self.orca_asked else {
            return;
        };
        let (refused, unchecked) = match answer.try_recv() {
            Ok(answer) => answer,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => (BTreeSet::new(), Some(ORCA_NO_ANSWER.into())),
        };
        let wanted = *wanted;
        self.orca_asked = None;
        match &mut self.orca_check {
            Some(check) if wanted => {
                (check.refused, check.unchecked, check.asking) = (refused, unchecked, false);
            }
            _ => self.ask_orca_folders(outside),
        }
    }
    /// Insights' panes from the last 40 weeks of day files, or more for its range.
    pub fn read_insights(&mut self, usage: Option<&Path>) -> Option<String> {
        self.insights_at = Some(Instant::now());
        let dir = usage?;
        let today = today();
        let range = match RANGES[self.insights_range].1 {
            0 => all_time(dir, today),
            days => days,
        };
        let (days, notices) = load(dir, today, range.max(280));
        (self.insights, self.fired, self.insights_projects) = insights(
            &days,
            today,
            range,
            self.insights_range,
            &self.insights_project,
        );
        notices.into_iter().next()
    }
}

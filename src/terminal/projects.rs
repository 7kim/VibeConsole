//! v9 ticket 17: projects on screen and in the session: the Projects list, where an Ask runs,
//! the actions that name a project or "the current project", and what makes one current.

use super::*;
use crate::actions::{Action, ProjectDo, Target};
use crate::projects::{Device, current, set_current};

/// A press for the current project with no idle agent: which one gets it is asked at the
/// command list's next turn, never while the press is handled.
pub(super) struct ProjectAsk {
    action: Action,
    project: String,
    agents: Vec<String>,
    /// The prompt sequences that move on once it is sent.
    places: Vec<(crate::actions::Place, Vec<Action>)>,
}

/// v9 ticket 158: how long an agent sent a prompt is waited for; without a newer report by
/// then it is asked about, never picked. Not measured as a longest time: the only recorded ones
/// are a real Codex's first report 40 ms after its prompt (app-server, 4 Dec 2026, v7.9 test
/// 142) and a T3 Code thread running 0.36 s after it was made (testdata/t3-threads.json).
/// Cautious, for other hooks that run first and a busy computer.
pub(super) const LONGEST_WAIT: Duration = Duration::from_secs(30);

const UNHEARD: &str = ": no report since its prompt ";

/// v9 ticket 158: the prompts sent "to the project", or to an agent picked for one by hand.
#[derive(Default)]
pub(super) struct ProjectSends {
    /// Each agent sent one: busy until its own newer report.
    pub(super) sent: BTreeMap<String, ProjectSent>,
    /// The agent of the project action about to be submitted.
    pick: Option<String>,
    /// v9 ticket 17: a press for the current project that waits for "which agent?".
    pub(super) ask: Option<ProjectAsk>,
}
/// v9 ticket 158: a prompt an agent of a project was sent.
#[derive(Default)]
pub(super) struct ProjectSent {
    /// Queued or going out.
    job: Option<u64>,
    /// The last one that went: when, as reports are timed, and when that was seen here.
    went: Option<(std::time::SystemTime, Instant)>,
}
impl ProjectSent {
    /// Tests: the worker hasn't said yet how it ended.
    #[cfg(test)]
    pub(super) fn under_way(&self) -> bool {
        self.job.is_some()
    }
    /// Whether its agent may still report; after that, it is asked about.
    fn waits(&self, now: Instant) -> bool {
        let lately = |(_, seen)| now.saturating_duration_since(seen) < LONGEST_WAIT;
        self.job.is_some() || self.went.is_some_and(lately)
    }
}

/// One of the projects, `none` (its row's words) or a folder typed now, which becomes a project
/// in `config` (not saved yet). The outer None: Esc.
fn pick_project(
    ui: &mut impl Ui,
    config: &mut mappings::Config,
    title: &str,
    none: &str,
    at: Option<&str>,
) -> Result<Option<Option<String>>> {
    let mut rows = vec![none.to_owned()];
    rows.extend((config.projects.iter()).map(|p| format!("{} · {}", p.name, p.folder)));
    rows.push("Another folder…".into());
    let at = at.and_then(|name| config.projects.iter().position(|p| p.name == name));
    let Some(row) = choose_at(ui, title, &rows, at.map_or(0, |i| i + 1))? else {
        return Ok(None);
    };
    if row == 0 {
        return Ok(Some(None));
    }
    if let Some(project) = config.projects.get(row - 1) {
        return Ok(Some(Some(project.name.clone())));
    }
    let folder = new_folder(ui, config)?;
    Ok(folder.map(|folder| Some(config.adopt_folder(&folder))))
}
/// A folder that is there, as typed.
fn new_folder(ui: &mut impl Ui, config: &mappings::Config) -> Result<Option<String>> {
    let title = "Project folder (absolute path or ${NAME})";
    let Some(folder) = text_entry(ui, title, "")? else {
        return Ok(None);
    };
    existing_directory(folder.trim(), config)?;
    Ok(Some(folder.trim().to_owned()))
}
/// The folder an agent works in, as typed or its project's; "" is the Settings default.
pub(super) fn agent_folder_entry(
    ui: &mut impl Ui,
    config: &mappings::Config,
    title: &str,
    agent: Option<&mappings::Agent>,
) -> Result<Option<String>> {
    let now = agent.and_then(|a| config.agent_folder(a)).unwrap_or("");
    if config.projects.is_empty() {
        return text_entry(ui, title, now);
    }
    let mut next = config.clone();
    let at = agent.and_then(|a| a.project.as_deref());
    let none = "No project (the Settings default folder)";
    let picked = pick_project(ui, &mut next, "Which project does it work in?", none, at)?;
    Ok(picked.map(|name| {
        name.and_then(|name| Some(next.project(&name)?.folder.clone()))
            .unwrap_or_default()
    }))
}

/// 3 Agents › Projects.
pub(super) fn projects_menu(ui: &mut impl Ui, path: &Path) -> Result<()> {
    loop {
        let config = mappings::load_config(path)?;
        let now = current(path, &config).map(|p| p.name.clone());
        let mut rows = (config.projects.iter())
            .map(|p| {
                let mut row = format!("{} · {}", p.name, p.folder);
                for device in Device::ALL {
                    if let Some(n) = config.program_of(device, &p.name) {
                        row += &format!(" · {} Prog {n}", device.name());
                    }
                }
                if now.as_ref() == Some(&p.name) {
                    row += " · current";
                }
                row
            })
            .collect::<Vec<_>>();
        rows.push("Add project".into());
        let title = "Projects: a folder, its agents, prompts, programs and light colour";
        let Some(row) = choose(ui, title, &rows)? else {
            return Ok(());
        };
        let result = match config.projects.get(row).map(|p| p.name.clone()) {
            Some(name) => project_menu(ui, path, name),
            None => new_folder(ui, &config).and_then(|folder| match folder {
                Some(folder) => {
                    // As saved now: a pad may have saved while this asked.
                    let mut now = mappings::load_config(path)?;
                    now.adopt_folder(&folder);
                    mappings::save_config(path, &now)
                }
                None => Ok(()),
            }),
        };
        if let Err(error) = result {
            not_saved(ui, &error)?;
        }
    }
}
fn project_menu(ui: &mut impl Ui, path: &Path, mut name: String) -> Result<()> {
    loop {
        let mut config = mappings::load_config(path)?;
        let is_current = current(path, &config).is_some_and(|p| p.name == name);
        let Some(at) = config.projects.iter().position(|p| p.name == name) else {
            return Err(format!("project {name} is gone; reopen Projects").into());
        };
        let project = config.projects[at].clone();
        let program = |device: Device| {
            let n = config.program_of(device, &name);
            let n = n.map_or("none".into(), |n| format!("Prog {n}"));
            format!("{} program · {n}", device.name())
        };
        let rows = vec![
            match is_current {
                true => "Current project · yes".to_owned(),
                false => "Make it the current project".to_owned(),
            },
            "Rename".into(),
            format!("Folder · {}", project.folder),
            format!(
                "Akai octave light, for sessions VibeConsole didn't start · {}",
                project.light.map_or("none".into(), |l| format!("{l:+}"))
            ),
            format!(
                "Colour lights show while its agent waits · {}",
                (project.colour).map_or("the state's own".into(), crate::status::colour_name)
            ),
            program(Device::Akai),
            program(Device::Xbox),
            "Add to Orca…".into(),
            "Delete".into(),
            "Back".into(),
        ];
        let Some(row) = choose(ui, &format!("Project {name}"), &rows)? else {
            return Ok(());
        };
        let mut renamed = None;
        let result = (|| -> Result<()> {
            match row {
                0 => return set_current(path, (!is_current).then_some(name.as_str())),
                1 => {
                    let Some(new) = text_entry(ui, "Project name", &name)? else {
                        return Ok(());
                    };
                    let new = new.trim().to_owned();
                    if new == name {
                        return Ok(());
                    }
                    if config.project(&new).is_some() {
                        return Err(format!("validation: a project is called {new} already").into());
                    }
                    renamed = Some(new);
                }
                2 => {
                    let title = "Project folder (absolute path or ${NAME})";
                    let Some(folder) = text_entry(ui, title, &project.folder)? else {
                        return Ok(());
                    };
                    existing_directory(folder.trim(), &config)?;
                    config.projects[at].folder = folder.trim().into();
                }
                3 => match choose(ui, &rows[3], &strings(&["None", "Choose an octave"]))? {
                    Some(0) => config.projects[at].light = None,
                    Some(_) => match edit_octave(ui, &name, project.light.unwrap_or(1))? {
                        Some(octave) => config.projects[at].light = Some(octave),
                        None => return Ok(()),
                    },
                    None => return Ok(()),
                },
                4 => {
                    let ways = strings(&["The state's own colour", "Choose a colour"]);
                    match choose(ui, &rows[4], &ways)? {
                        Some(0) => config.projects[at].colour = None,
                        Some(_) => {
                            let now = project.colour.unwrap_or([0, 0, 255]);
                            match pick_colour(ui, &name, now)? {
                                Some(colour) => config.projects[at].colour = Some(colour),
                                None => return Ok(()),
                            }
                        }
                        None => return Ok(()),
                    }
                }
                5 | 6 => {
                    let device = Device::ALL[row - 5];
                    let mut programs = strings(&["None"]);
                    programs.extend((0..8).map(|i| {
                        let of = config.program_projects[device as usize][i].as_deref();
                        let of = of.map_or(String::new(), |p| format!(" · project {p}"));
                        format!("Prog {}{of}", i + 1)
                    }));
                    let saved = config.program_of(device, &name).unwrap_or(0);
                    let title = format!("{} program of {name}", device.name());
                    let Some(pick) = choose_saved(ui, &title, programs, Some(saved.into()))? else {
                        return Ok(());
                    };
                    config = mappings::load_config(path)?; // another may have taken it meanwhile
                    let slots = &mut config.program_projects[device as usize];
                    for slot in slots.iter_mut() {
                        slot.take_if(|p| *p == name);
                    }
                    if pick > 0 {
                        let slot = &mut slots[pick - 1];
                        if let Some(other) = slot {
                            return Err(format!(
                                "validation: {} Prog {pick} belongs to project {other}; set that project's program to None first",
                                device.name()
                            )
                            .into());
                        }
                        *slot = Some(name.clone());
                    }
                }
                7 => return add_to_orca(ui, &config, &name),
                8 => {
                    if let Some(used) = used_by(&config, &name) {
                        return Err(format!("validation: project {name} is used by {used}").into());
                    }
                    let ask = format!("Delete project {name}? Its folder stays as it is.");
                    if question(ui, &ask, &strings(&["Cancel", "Delete"]))? != Some(1) {
                        return Ok(());
                    }
                }
                _ => return Ok(()),
            }
            // Into the config as saved now: a pad may have saved while this asked.
            let before = mappings::load_config(path)?;
            let mut now = before.clone();
            let own = (now.projects.iter_mut().find(|p| p.name == name))
                .ok_or_else(|| format!("project {name} is gone; reopen Projects"))?;
            if let Some(new) = &renamed {
                now.rename_project(&name, new);
                let unread = vibeconsole_core::config::save_project_rename(path, &now, &name, new)?;
                if !unread.is_empty() {
                    let kept = unread.join(", ");
                    let title =
                        format!("Renamed. These presets can't be changed and keep {name}: {kept}");
                    choose(ui, &title, &strings(&["Back"]))?;
                }
                return Ok(());
            }
            match row {
                2 => {
                    own.folder.clone_from(&config.projects[at].folder);
                    // Its Orca agents' folders are checked, and their chosen sessions forgotten.
                    return save_changed_agent_folders(ui, path, &before, now).map(drop);
                }
                3 => own.light = config.projects[at].light,
                4 => own.colour = config.projects[at].colour,
                8 => {
                    if let Some(used) = used_by(&now, &name) {
                        return Err(format!("validation: project {name} is used by {used}").into());
                    }
                    now.remove_project(&name);
                }
                _ => now.program_projects = config.program_projects,
            }
            mappings::save_config(path, &now)
        })();
        match (row, result) {
            (_, Err(error)) => not_saved(ui, &error)?,
            (8.., Ok(())) if mappings::load_config(path)?.project(&name).is_none() => return Ok(()),
            (9.., Ok(())) => return Ok(()),
            (_, Ok(())) => name = renamed.unwrap_or(name),
        }
    }
}
/// What stops project `name` from being deleted: the agents and controls that name it.
fn used_by(config: &mappings::Config, name: &str) -> Option<String> {
    let agents = (config.agents.iter())
        .filter(|a| a.project.as_deref() == Some(name))
        .map(|a| format!("agent {}", a.name));
    let names = |a: &Action| a.projects().contains(&name);
    let controls = mappings::uses_of(config, None, &names);
    let used = agents.chain(controls).collect::<Vec<_>>();
    (!used.is_empty()).then(|| used.join(", "))
}
/// Orca learns the folder only after a yes.
fn add_to_orca(ui: &mut impl Ui, config: &mappings::Config, name: &str) -> Result<()> {
    let folder = existing_directory(&config.project_folder(name)?, config)?;
    let git = Path::new(&folder).join(".git").exists();
    let kind = if git { "git" } else { "folder" };
    let ask = format!("Add {folder} to Orca as a project ({kind})?");
    if question(ui, &ask, &strings(&["Cancel", "Add to Orca"]))? != Some(1) {
        return Ok(());
    }
    #[cfg(test)]
    let orca = "orca".to_owned(); // scripted runners never start it
    #[cfg(not(test))]
    let orca = crate::actions::orca_program()?;
    let add = ["timeout", "30", &orca, "repo", "add", "--path", &folder];
    let reply = ui.run(&[&add[..], &["--kind", kind, "--json"]].concat());
    crate::actions::orca_reply(reply).map_err(|e| format!("Orca: {e}"))?;
    choose(ui, &format!("{folder} is in Orca."), &strings(&["Back"]))?;
    Ok(())
}

// Where an Ask runs.

/// Whether `agent`'s one-shot run reads files in its folder without asking. From each one's docs:
/// code.claude.com/docs/en/permissions, developers.openai.com/codex/noninteractive,
/// geminicli.com/docs, opencode.ai/docs/permissions, Qwen Code's approval-mode page and `pi --help`. Copilot's
/// don't say it; Ollama's and Oh My Pi's one-shot runs have no file tools here.
fn reads_files(agent: mappings::AgentKind) -> bool {
    use mappings::AgentKind::*;
    matches!(
        agent,
        ClaudeCode | Codex | GeminiCli | OpenCode | Pi | QwenCode
    )
}
/// The project an Ask runs in: the current one, for an agent that can read it.
/// "Where will this prompt be used?": the choice becomes the current project, so it is remembered.
/// Not asked without projects or with only one. Whether to go on (false: Esc).
pub(super) fn ask_where(ui: &mut impl Ui, path: &Path) -> Result<bool> {
    let mut config = mappings::load_config(path)?;
    let agent = config.look.default_agent;
    ui.set_asking(None);
    if config.projects.is_empty() {
        return Ok(true);
    }
    if !reads_files(agent) {
        let title = format!(
            "Projects are unavailable with {agent}: whether it reads a project's files without asking isn't known. Pick another default agent in 3 Agents to ask in a project."
        );
        return Ok(choose(ui, &title, &strings(&["Ask with no project", "Back"]))? == Some(0));
    }
    let now = current(path, &config);
    let at = now.map(|p| p.name.clone());
    // Skipped with one project (the last choice stands), unless its folder is gone.
    if config.projects.len() == 1
        && now.is_none_or(|p| existing_directory(&p.folder, &config).is_ok())
    {
        ui.set_asking(at);
        return Ok(true);
    }
    let known = config.projects.clone();
    let title = "Where will this prompt be used?";
    let Some(name) = pick_project(ui, &mut config, title, "No project", at.as_deref())? else {
        return Ok(false);
    };
    let mut now = mappings::load_config(path)?; // as saved now: a pad may have saved meanwhile
    let name = match name.as_deref().and_then(|name| config.project(name)) {
        Some(made) if config.projects != known => {
            let name = now.adopt_folder(&made.folder);
            mappings::save_config(path, &now)?;
            Some(name)
        }
        Some(gone) if now.project(&gone.name).is_none() => {
            return Err(format!("project {} is gone; ask again", gone.name).into());
        }
        _ => name,
    };
    set_current(path, name.as_deref())?;
    ui.set_asking(name);
    Ok(true)
}
/// What every Ask in a project opens with: the agent reads the files, VibeConsole never does.
const IN_PROJECT: &str = "You are in the folder of the project this is for. First read, if they exist: README.md, CLAUDE.md or AGENTS.md, and GLOSSARY.md. Use this project's own terms. If the user's words below include one that GLOSSARY.md says to avoid, use its preferred term instead";
/// `argv` (a one-shot command) and its request, run in the project the Ask is for. A draft's
/// first lines may then name the words the glossary avoids ([`avoided`]).
pub(super) fn in_project(
    asking: Option<&str>,
    config: &mappings::Config,
    kind: AskKind,
    request: &str,
) -> Result<Vec<String>> {
    let Some(project) = asking else {
        return mappings::one_shot(&config.look, request);
    };
    let folder = existing_directory(&config.project_folder(project)?, config)?;
    let flags = match kind {
        AskKind::Prompt | AskKind::Sequence => format!(
            " and put one line `{AVOID}<word> -> <preferred term>` before your reply for each."
        ),
        _ => ".".into(),
    };
    let request = format!("{IN_PROJECT}{flags}\n\n{request}");
    let mut argv = mappings::one_shot(&config.look, &request)?;
    // Both refuse a folder that isn't a Git repository or isn't trusted yet; they stay read-only.
    match config.look.default_agent {
        mappings::AgentKind::Codex => argv.insert(2, "--skip-git-repo-check".into()),
        mappings::AgentKind::GeminiCli => argv.insert(1, "--skip-trust".into()),
        _ => {}
    }
    // One call's working folder: each part is one argument, no shell.
    argv.splice(0..0, ["env".into(), "-C".into(), folder]);
    Ok(argv)
}
/// The agent a one-shot command runs, past the folder it runs in.
pub(super) fn one_shot_name(argv: &[String]) -> &str {
    match argv {
        [env, _, _, agent, ..] if env == "env" => agent,
        [agent, ..] => agent,
        [] => "",
    }
}
const AVOID: &str = "avoid: ";
/// A draft's reply without its `avoid:` lines, and what they say.
pub(super) fn avoided(reply: &str) -> (String, Vec<String>) {
    let (said, body): (Vec<_>, Vec<_>) =
        (reply.lines()).partition(|line| line.starts_with(AVOID) && line.contains(" -> "));
    let said = (said.iter()).map(|l| l[AVOID.len()..].trim().to_owned());
    (body.join("\n"), said.collect())
}
/// A prompt's menu › Project.
pub(super) fn prompt_project_menu(ui: &mut impl Ui, path: &Path, prompt: &str) -> Result<()> {
    let mut config = mappings::load_config(path).map_err(stage(Stage::FileIo))?;
    let known = config.projects.clone();
    let at = config.prompt_projects.get(prompt).cloned();
    let title = format!("Which project is prompt {prompt} for?");
    let Some(name) = pick_project(ui, &mut config, &title, "No project", at.as_deref())? else {
        return Ok(());
    };
    let picked = name.as_deref();
    let edit = match picked.and_then(|name| config.project(name)) {
        // The picker made it, or gave it the folder as typed.
        Some(project) if config.projects != known => PromptEdit::NewProject(&project.folder),
        _ => PromptEdit::Project(picked),
    };
    edit.save(path, prompt)
}
/// Where a prompt can go: the agents, those of `project` (else the current one) first, then "the
/// current project", then the focused window.
pub(super) fn prompt_targets(
    path: &Path,
    config: &mappings::Config,
    project: Option<&str>,
) -> Vec<Target> {
    let now = project.or(current(path, config).map(|p| p.name.as_str()));
    let sends = |a: &&mappings::Agent| a.host.cannot(mappings::Ability::Send).is_none();
    let mut agents = config.agents.iter().filter(sends).collect::<Vec<_>>();
    if let Some(now) = now {
        agents.sort_by_key(|a| config.project_of(a).is_none_or(|p| p.name != now));
    }
    let agents = agents.iter().map(|a| Target::Agent(a.name.clone()));
    let project = (!config.projects.is_empty()).then_some(Target::Project);
    let focused = [false, true].map(|shift| Target::Focused { shift });
    agents.chain(project).chain(focused).collect()
}

/// `/configure` › Agents and projects.
pub(super) fn agents_action(
    ui: &mut impl Ui,
    path: &Path,
    saved: Option<&Action>,
) -> Result<Option<Action>> {
    let config = mappings::load_config(path).map_err(stage(Stage::FileIo))?;
    let mut actions = vec![Action::Answer, Action::WhatNeedsMe]; // without projects too
    if !config.projects.is_empty() {
        actions.push(Action::Project(ProjectDo::NeedsMe));
    }
    for project in &config.projects {
        actions.push(Action::Project(ProjectDo::Start(project.name.clone())));
        actions.push(Action::Project(ProjectDo::Handoff(project.name.clone())));
    }
    let rows = actions.iter().map(|a| a.description()).collect();
    let at = saved.and_then(|saved| actions.iter().position(|a| a == saved));
    let picked = choose_saved(ui, "What should it do?", rows, at)?;
    Ok(picked.map(|i| actions.swap_remove(i)))
}

impl Terminal {
    /// The agents of project `name`, with what each is doing, in the Agents list's order.
    fn project_agents(&self, config: &mappings::Config, name: &str) -> Vec<(String, AgentState)> {
        (config.agents.iter())
            .filter(|a| config.project_of(a).is_some_and(|p| p.name == name))
            .map(|a| {
                let state = (self.agents.states.iter()).find(|(n, ..)| *n == a.name);
                (
                    a.name.clone(),
                    state.map_or(AgentState::StatusUnknown, |s| s.2),
                )
            })
            .collect()
    }
    /// v9 ticket 158: what became of the prompts sent to projects' agents: one that didn't go
    /// out frees its agent, and so does the agent's own report from after it went.
    /// ponytail: a dropped sequence says so only when the running action ends; have the
    /// Dispatcher name what it drops if that wait is ever felt.
    pub(super) fn follow_project_sends(&mut self) {
        for ended in self.actions.ended() {
            let of = (self.project_sends.sent.iter_mut()).find(|(_, s)| s.job == Some(ended.job));
            if let Some((agent, sent)) = of {
                sent.job = None;
                let went = ended.sent_to(agent).map(|at| (at, self.clock.now()));
                sent.went = went.or(sent.went);
            }
        }
        let times = &self.agents.report_times;
        self.project_sends
            .sent
            .retain(|agent, sent| match sent.went {
                _ if sent.job.is_some() => true,
                Some((at, _)) => times.get(agent).is_none_or(|said| *said <= at),
                None => false,
            });
    }
    /// Submits what [`Self::for_project`] returned; its agent is busy from here.
    pub(super) fn submit_picked(&mut self, action: Action) -> Result<()> {
        let agent = self.project_sends.pick.take();
        let job = self.actions.submit_job(action)?;
        if let (Some(agent), Some(job)) = (agent, job) {
            self.project_sends.sent.entry(agent).or_default().job = Some(job);
        }
        Ok(())
    }
    /// A press whose action is for a project: with the agent it goes to in it, ready to send. None:
    /// done or refused here, and said.
    pub(super) fn for_project(
        &mut self,
        action: Action,
        places: impl FnOnce() -> Vec<(crate::actions::Place, Vec<Action>)>,
    ) -> Result<Option<Action>> {
        self.project_sends.pick = None;
        let needs_me = action == Action::Project(ProjectDo::NeedsMe);
        if !needs_me && !action.to_project() {
            return Ok(Some(action));
        }
        let config = mappings::load_config(&self.path)?;
        let handoff = match &action {
            Action::Project(ProjectDo::Handoff(name)) => Some(name.clone()),
            _ => None,
        };
        let now = || current(&self.path, &config).map(|p| p.name.clone());
        let Some(name) = handoff.or_else(now) else {
            self.notice = "Nothing done: there is no current project; start one, or choose it in 3 Agents › Projects".into();
            return Ok(None);
        };
        let agents = self.project_agents(&config, &name);
        if needs_me {
            let names = agents
                .into_iter()
                .map(|(agent, _)| agent)
                .collect::<Vec<_>>();
            self.answer_among(Some((&name, &names)))?;
            return Ok(None);
        }
        self.follow_project_sends();
        let rests = |state| matches!(state, AgentState::Idle | AgentState::Finished);
        let idle = |(agent, state): &&(String, AgentState)| {
            rests(*state) && !self.project_sends.sent.contains_key(agent)
        };
        if let Some((agent, _)) = agents.iter().find(idle) {
            self.clear_finished(std::slice::from_ref(agent));
            self.project_sends.pick = Some(agent.clone());
            return Ok(Some(action.on_project(agent)));
        }
        let now = self.clock.now();
        // What each does; those that may still report their last prompt aren't offered.
        let (mut busy, mut offered) = (Vec::new(), Vec::new());
        for (agent, state) in &agents {
            let sent = self.project_sends.sent.get(agent);
            if sent.is_some_and(|sent| sent.waits(now)) {
                busy.push(format!("{agent}: just got a prompt"));
                continue;
            }
            busy.push(match sent.and_then(|sent| sent.went) {
                Some((_, seen)) if rests(*state) => {
                    let ago = age_text(now.saturating_duration_since(seen));
                    format!("{agent}{UNHEARD}{ago}")
                }
                _ => format!("{agent}: {state}"),
            });
            offered.extend(busy.last().cloned());
        }
        self.notice = match busy.is_empty() {
            true => format!("Nothing sent: project {name} has no agent"),
            false => format!(
                "Nothing sent: no agent of project {name} is idle ({})",
                busy.join(", ")
            ),
        };
        if self.service() && busy.iter().any(|b| b.contains(UNHEARD)) {
            self.notice += "; open VibeConsole in a terminal to send it one";
        }
        if !offered.is_empty() && self.at_menu && !self.service() {
            self.project_sends.ask = Some(ProjectAsk {
                action,
                project: name,
                agents: offered,
                places: places(),
            });
        }
        Ok(None)
    }
    /// The same for a choice knob or Find, which stand in no sequence.
    pub(super) fn for_project_or_say(&mut self, action: Action) -> Option<Action> {
        self.for_project(action, Vec::new).unwrap_or_else(|error| {
            self.error = error.to_string();
            None
        })
    }
    /// The command list's turn: which busy agent gets what a press couldn't send.
    pub(super) fn ask_project_agent(&mut self) -> Result<()> {
        let Some(ask) = self.project_sends.ask.take() else {
            return Ok(());
        };
        let title = format!(
            "No agent of project {} is idle: send it to which?",
            ask.project
        );
        let rows = [strings(&["Cancel"]), ask.agents.clone()].concat();
        let at_menu = std::mem::replace(&mut self.at_menu, false);
        let picked = self.menu_fires(Page::Agents, false, |ui| question(ui, &title, &rows));
        self.at_menu = at_menu;
        let Some(row @ 1..) = picked? else {
            return Ok(());
        };
        let agent = ask.agents[row - 1].split(": ").next().unwrap_or_default();
        let now = self.clock.now();
        if (self.project_sends.sent.get(agent)).is_some_and(|sent| sent.waits(now)) {
            // Another press sent it one while the question was open.
            self.notice = format!("Nothing sent: {agent} just got a prompt");
            return Ok(());
        }
        self.clear_finished(&[agent.to_owned()]);
        self.project_sends.pick = Some(agent.to_owned());
        self.submit_picked(ask.action.on_project(agent))?;
        for (place, steps) in ask.places {
            self.positions.sent(place, &steps);
        }
        self.notice = format!("Sending to {agent}");
        Ok(())
    }
    /// What the status line says past the controller used last: the other one's program, and
    /// the current project (story 63).
    pub(super) fn also_in_use(&self) -> String {
        let xbox = self.last_xbox && self.gamepad.is_some();
        let other = match (xbox, self.context.slot()) {
            (true, Some(slot)) if self.input.is_some() && self.modes.context_verified() => {
                format!(" | Akai Prog {}", slot + 1)
            }
            (false, _) if (self.gamepad.iter()).any(|p| !p.connected().is_empty()) => {
                let layer = match self.layer {
                    2.. => format!(" layer {}", self.layer),
                    _ => String::new(),
                };
                format!(" | Xbox Prog {}{layer}", self.xbox_program)
            }
            _ => String::new(),
        };
        let project = (self.project.iter()).map(|name| format!(" | Project {name}"));
        other + &project.collect::<String>()
    }
    /// A program that belongs to a project makes it current: the last change wins.
    pub(super) fn program_chosen(&mut self, device: Device, program: usize) {
        let made = mappings::load_config(&self.path).and_then(|config| {
            match (config.program_projects[device as usize].get(program)).and_then(Option::as_ref) {
                Some(name) => {
                    set_current(&self.path, Some(name))?;
                    self.project = Some(name.clone()); // now, not at the next refresh
                    Ok(())
                }
                None => Ok(()),
            }
        });
        if let Err(error) = made {
            self.error = error.to_string();
        }
    }
    /// Start my project, once the worker opened its workspace and agents: the project is current
    /// and its Xbox program is on. The Akai's own program is the user's to choose.
    pub(super) fn project_started(&mut self, name: &str) -> Result<()> {
        let stage = |what: &'static str| move |e| format!("start project: {what}: {e}");
        let mut said = self.notice.clone();
        let config = mappings::load_config(&self.path)?;
        set_current(&self.path, Some(name)).map_err(stage("current project"))?;
        if let Some(program) = config.program_of(Device::Xbox, name) {
            let unsaved = (self.remember_xbox_program(program)).map_err(stage("Xbox program"))?;
            said += &format!("; Xbox Prog {program}");
            said += &unsaved.map_or(String::new(), |unsaved| format!(" ({unsaved})"));
        }
        if let Some(program) = config.program_of(Device::Akai, name)
            && (self.device.is_some()
                || !self.modes.context_verified()
                || self.context != mappings::Context::akai(program - 1))
        {
            said += &format!("; Akai: choose Prog {program}");
        }
        if let Some(colour) = config.project(name).and_then(|p| p.colour) {
            let colour = crate::status::colour_name(colour);
            said += &format!("; lights turn {colour} when its agent needs you");
        }
        self.refresh_agent_states();
        self.notice = said;
        Ok(())
    }
}

/// Ticket 16: Settings -> Status light sources. Sessions VibeConsole did not start light the
/// controller through the most specific folder that contains their working directory, or
/// through Every other session when it is On.
pub(super) fn light_sources_menu(ui: &mut impl Ui, path: &Path) -> Result<()> {
    loop {
        let mut config = mappings::load_config(path)?;
        // Octaves already taken, to warn about sources that would look the same.
        let taken = config
            .agents
            .iter()
            .map(|a| (a.name.clone(), a.octave))
            .chain((config.projects.iter()).filter_map(|p| Some((p.name.clone(), p.light?))))
            .chain(
                config
                    .light_other_on
                    .then(|| ("every other session".to_owned(), config.light_other)),
            )
            .collect::<Vec<_>>();
        let look = |octave: &i8| format!("octave {octave:+}");
        let mut rows = vec![format!(
            "Every other session: {} ({})",
            if config.light_other_on { "On" } else { "Off" },
            look(&config.light_other)
        )];
        // v9 ticket 17: a light folder is a project with a light.
        let lit = (config.projects.iter().enumerate())
            .filter_map(|(i, p)| Some((i, p.light?)))
            .collect::<Vec<_>>();
        rows.extend(
            (lit.iter()).map(|(i, l)| format!("{} | {}", config.projects[*i].folder, look(l))),
        );
        rows.push("Add folder".into());
        let shared = taken
            .iter()
            .filter(|(_, o)| taken.iter().filter(|(_, p)| p == o).count() > 1)
            .map(|(n, o)| format!("{n} {o:+}"))
            .collect::<Vec<_>>();
        let title = if shared.is_empty() {
            "Status light sources (octave = which source, tempo = state)".to_owned()
        } else {
            format!(
                "Status light sources. Same octave, looks the same: {}",
                shared.join(", ")
            )
        };
        let Some(index) = choose(ui, &title, &rows)? else {
            return Ok(());
        };
        let result = (|| -> Result<()> {
            if index == 0 {
                match choose(
                    ui,
                    "Every other session (no folder matches it, including this editor's agents)",
                    &strings(&[
                        if config.light_other_on {
                            "Turn Off"
                        } else {
                            "Turn On"
                        },
                        "Edit octave",
                        "Back",
                    ]),
                )? {
                    Some(0) => config.light_other_on = !config.light_other_on,
                    Some(1) => match edit_octave(ui, "Every other session", config.light_other)? {
                        Some(octave) => config.light_other = octave,
                        None => return Ok(()),
                    },
                    _ => return Ok(()),
                }
            } else if index == rows.len() - 1 {
                let Some(folder) =
                    text_entry(ui, "Folder (absolute; sessions in it or below)", "")?
                else {
                    return Ok(());
                };
                let folder = folder.trim().trim_end_matches('/').to_owned();
                if !Path::new(&folder).is_dir() {
                    return Err(format!(
                        "validation: folder {folder:?} is missing or not absolute"
                    )
                    .into());
                }
                // First unused octave, so a new folder is told apart by default.
                let free = [1, -1, 2, -2, 3, -3, 4, -4]
                    .into_iter()
                    .find(|o| !taken.iter().any(|(_, t)| t == o))
                    .unwrap_or(1);
                let Some(octave) = edit_octave(ui, &folder, free)? else {
                    return Ok(());
                };
                let name = config.adopt_folder(&folder);
                if let Some(project) = config.projects.iter_mut().find(|p| p.name == name) {
                    project.light = Some(octave);
                }
            } else {
                let (at, octave) = lit[index - 1];
                let folder = config.projects[at].folder.clone();
                match choose(ui, &folder, &strings(&["Edit octave", "Remove", "Back"]))? {
                    Some(0) => match edit_octave(ui, &folder, octave)? {
                        Some(octave) => config.projects[at].light = Some(octave),
                        None => return Ok(()),
                    },
                    Some(1) => config.projects[at].light = None, // the project stays
                    _ => return Ok(()),
                }
            }
            mappings::save_config(path, &config)
        })();
        if let Err(error) = result {
            not_saved(ui, &error)?;
        }
    }
}

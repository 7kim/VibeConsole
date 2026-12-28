//! v9 ticket 17: projects. A project is a name, a folder and a colour; agents, prompts,
//! programs and lights name it. Older configs' agent folders and light folders become projects.
use crate::Result;
use crate::config::place::{at, clash};
use crate::mappings::{Agent, Config, absolute_directory, directory_syntax, simple_name};
use crate::status::Colour;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, serde::Deserialize, Eq, PartialEq, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Project {
    pub name: String,
    /// Absolute once its `${NAME}`s are filled in.
    pub folder: String,
    /// The Akai octave light (±1..±4) of sessions in the folder that VibeConsole didn't start;
    /// None: they light as every other session does.
    #[serde(deserialize_with = "crate::config::files::nullable")]
    pub light: Option<i8>,
    /// What colour lights show while its agent waits for you; None: the state's own colour.
    #[serde(with = "colour")]
    pub colour: Option<Colour>,
}
impl Project {
    pub fn new(name: &str, folder: &str) -> Self {
        Self {
            name: name.into(),
            folder: folder.into(),
            light: None,
            colour: None,
        }
    }
}
/// A colour in the file as the menus show it (`#rrggbb`, or null).
mod colour {
    use super::Colour;
    use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};
    pub fn serialize<S: Serializer>(colour: &Option<Colour>, s: S) -> Result<S::Ok, S::Error> {
        colour.map(crate::status::colour_word).serialize(s)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Colour>, D::Error> {
        (Option::<String>::deserialize(d)?)
            .map(|word| crate::status::parse_colour(&word).map_err(D::Error::custom))
            .transpose()
    }
}
/// At most this many: an older config's 64 agents and 64 light folders all fit.
const MOST: usize = 128;
pub const NAME_RULE: &str = "project names are letters, digits, -, _ and . (not first), 1 to 80";
/// v9 ticket 17: what `${PROJECT}` and `${PROJECT_DIR}` stand for: the current project's name and
/// folder. No variable of the user's may have either name.
pub const WORDS: [&str; 2] = ["PROJECT", "PROJECT_DIR"];

/// Folders as text, the last `/` aside.
pub(crate) fn same(a: &str, b: &str) -> bool {
    a.trim_end_matches('/') == b.trim_end_matches('/')
}
pub(crate) fn validate(projects: &[Project]) -> Result<()> {
    if projects.len() > MOST {
        return Err(format!("too many projects ({MOST} at most)").into());
    }
    for (i, project) in projects.iter().enumerate() {
        let field = |name: &str| format!("[{i}].{name}");
        if !simple_name(&project.name) {
            return Err(at(field("name"))(NAME_RULE));
        }
        directory_syntax(&project.folder).map_err(at(field("folder")))?;
        if let Some(octave) = project.light {
            crate::status::valid_octave(octave).map_err(at(field("light")))?;
        }
        let first = |p: &dyn Fn(&Project) -> bool| projects[..i].iter().position(p);
        if let Some(n) = first(&|p| p.name == project.name) {
            let what = format!("two projects are called {}", project.name);
            return Err(clash(format!("[{n}].name"), field("name"), what));
        }
        if let Some(n) = first(&|p| same(&p.folder, &project.folder)) {
            let what = format!("folder {} is in two projects", project.folder);
            return Err(clash(format!("[{n}].folder"), field("folder"), what));
        }
    }
    Ok(())
}

impl Config {
    pub fn project(&self, name: &str) -> Option<&Project> {
        self.projects.iter().find(|p| p.name == name)
    }
    /// Project `name`'s folder, filled in and absolute.
    pub fn project_folder(&self, name: &str) -> Result<String> {
        let project = self.project(name).ok_or_else(|| missing(name))?;
        absolute_directory(&project.folder, self)
    }
    /// The folder agent `agent` names itself (`${NAME}` as written); None: the default folder.
    pub fn agent_folder(&self, agent: &Agent) -> Option<&str> {
        let project = self.project(agent.project.as_deref()?)?;
        Some(&project.folder)
    }
    /// The folders that light sessions VibeConsole didn't start, with their octaves.
    pub fn light_folders(&self) -> Vec<(String, i8)> {
        (self.projects.iter())
            .filter_map(|p| Some((absolute_directory(&p.folder, self).ok()?, p.light?)))
            .collect()
    }
    /// Each light source's project colour: an agent's by its name, a light folder's by the folder.
    pub fn project_colours(&self) -> std::collections::BTreeMap<String, crate::status::Colour> {
        let agents = (self.agents.iter())
            .filter_map(|a| Some((a.name.clone(), self.project_of(a)?.colour?)));
        let lit = (self.projects.iter()).filter(|p| p.light.is_some());
        let folders =
            lit.filter_map(|p| Some((absolute_directory(&p.folder, self).ok()?, p.colour?)));
        folders.chain(agents).collect()
    }
    /// The project whose folder holds `folder`: the innermost one.
    pub fn project_at(&self, folder: &str) -> Option<&Project> {
        (self.projects.iter())
            .filter_map(|p| Some((absolute_directory(&p.folder, self).ok()?, p)))
            .filter(|(own, _)| Path::new(folder).starts_with(own))
            .max_by_key(|(own, _)| Path::new(own).components().count())
            .map(|(_, p)| p)
    }
    /// The project agent `agent` works in: its own, else the one holding its folder.
    pub fn project_of(&self, agent: &Agent) -> Option<&Project> {
        match &agent.project {
            Some(name) => self.project(name),
            None => self.project_at(&self.agent_directory(agent).ok()??),
        }
    }
    /// The name of the project with exactly this folder, made (named after the folder's last
    /// part, with a number when that name is taken) when there is none.
    pub fn adopt_folder(&mut self, folder: &str) -> String {
        let full = |folder: &str| {
            let full = absolute_directory(folder, self).unwrap_or_else(|_| folder.into());
            full.trim_end_matches('/').to_owned()
        };
        let wanted = full(folder);
        if let Some(i) = self.projects.iter().position(|p| full(&p.folder) == wanted) {
            // A light folder never had `${NAME}`s; an agent's stay as they were typed.
            if folder.contains("${") {
                self.projects[i].folder = folder.into();
            }
            return self.projects[i].name.clone();
        }
        let name = self.free_name(folder);
        self.projects.push(Project::new(&name, folder));
        name
    }
    fn free_name(&self, folder: &str) -> String {
        let last = folder.trim_end_matches('/').rsplit('/').next();
        let last = last.unwrap_or_default().chars();
        let plain = |c: char| match c.is_ascii_alphanumeric() || "-_.".contains(c) {
            true => c,
            false => '-',
        };
        let base = last.map(plain).take(70).collect::<String>();
        let base = match base.trim_matches(['.', '-']) {
            "" => "project",
            base => base,
        };
        let numbered = (2..).map(|n| format!("{base}-{n}"));
        (std::iter::once(base.to_owned()).chain(numbered))
            .find(|name| self.project(name).is_none())
            .unwrap_or_default()
    }
    /// Older files' light folders, as projects.
    pub fn adopt_lights(&mut self, folders: Vec<(String, i8)>) {
        for (folder, octave) in folders {
            let name = self.adopt_folder(&folder);
            if let Some(project) = self.projects.iter_mut().find(|p| p.name == name) {
                project.light = project.light.or(Some(octave));
            }
        }
    }
    /// Older files' agent folders, in the agents' order, as projects.
    pub fn adopt_agents(&mut self, folders: Vec<Option<String>>) {
        for (i, folder) in folders.into_iter().enumerate() {
            if let Some(folder) = folder {
                self.agents[i].project = Some(self.adopt_folder(&folder));
            }
        }
    }
    /// Project `from` is called `to` wherever the config names it.
    pub fn rename_project(&mut self, from: &str, to: &str) {
        let project = (self.projects.iter_mut()).map(|p| &mut p.name);
        let agents = (self.agents.iter_mut()).filter_map(|a| a.project.as_mut());
        let programs = (self.program_projects.iter_mut().flatten()).filter_map(Option::as_mut);
        let named =
            (project.chain(agents).chain(programs)).chain(self.prompt_projects.values_mut());
        let from = from.to_owned();
        for name in named.filter(|name| **name == from) {
            *name = to.into();
        }
        for name in self.actions_mut().flat_map(|a| a.projects_mut()) {
            if *name == from {
                *name = to.into();
            }
        }
    }
    /// v9 ticket 166: every button, step and star that opens the Rex agent `from` opens `to`;
    /// ticket 104: so does one that opens an Orca agent or bot by name.
    pub fn rename_jumps(&mut self, from: &str, to: &str) {
        let star = |name: &str| format!("action:rex:{name}");
        if from != to && self.favourites.contains(&star(from)) {
            // One left by a removed agent of that name: two alike can't be saved.
            self.favourites.retain(|key| *key != star(to));
            for key in self.favourites.iter_mut().filter(|key| **key == star(from)) {
                *key = star(to);
            }
        }
        for name in self.actions_mut().flat_map(|a| a.rex_jumps_mut()) {
            if name == from {
                *name = to.into();
            }
        }
        for name in self.actions_mut().flat_map(|a| a.orca_jumps_mut()) {
            if name.strip_prefix('@') == Some(from) {
                *name = format!("@{to}");
            }
        }
    }
    /// Project `name` goes, and with it what programs and prompts said of it. The caller has
    /// checked that no agent and no control uses it.
    pub fn remove_project(&mut self, name: &str) {
        self.projects.retain(|p| p.name != name);
        for program in self.program_projects.iter_mut().flatten() {
            program.take_if(|p| p == name);
        }
        self.prompt_projects.retain(|_, p| p != name);
    }
    /// The program (1–8) of `device` that belongs to project `name`.
    pub fn program_of(&self, device: Device, name: &str) -> Option<u8> {
        let of = &self.program_projects[device as usize];
        let at = of.iter().position(|p| p.as_deref() == Some(name))?;
        Some(at as u8 + 1)
    }
}
pub(crate) fn missing(name: &str) -> String {
    format!("project {name} isn't in the Projects list (3 Agents › Projects)")
}
/// The two devices whose programs may belong to a project, in [`Config::program_projects`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Device {
    Akai,
    Xbox,
}
impl Device {
    pub const ALL: [Device; 2] = [Self::Akai, Self::Xbox];
    pub fn name(self) -> &'static str {
        match self {
            Self::Akai => "Akai",
            Self::Xbox => "Xbox",
        }
    }
}
/// Programs' projects, by [`Device`] and slot.
pub type Programs = [[Option<String>; 8]; 2];
/// One program per device and project: "start my project" would not know which to use.
pub(crate) fn validate_programs(programs: &Programs) -> Result<()> {
    for device in Device::ALL {
        let of = &programs[device as usize];
        let place = |i: usize| format!("{}_projects[{i}]", device.name().to_lowercase());
        for (i, name) in of.iter().enumerate() {
            let Some(name) = name else { continue };
            if !simple_name(name) {
                return Err(at(place(i))(NAME_RULE));
            }
            if let Some(first) = of[..i].iter().position(|p| p.as_ref() == Some(name)) {
                let what = format!(
                    "{} Prog {} and Prog {} both belong to project {name}; a project has one program per device",
                    device.name(),
                    first + 1,
                    i + 1
                );
                return Err(clash(place(first), place(i), what));
            }
        }
    }
    Ok(())
}

/// The current project's file, beside the config: only its name, so it is no part of the
/// config, its history or a preset.
fn current_file(config: &Path) -> PathBuf {
    config.with_file_name("current-project")
}
/// Each program's row in `rows` with the project it belongs to.
pub fn name_projects(programs: &[Option<String>; 8], rows: &mut [String]) {
    for (row, project) in rows.iter_mut().zip(programs) {
        if let Some(project) = project {
            *row += &format!(" · project {project}");
        }
    }
}
/// The current project of the config at `path`: the last one chosen, or the only one there is.
pub fn current<'a>(path: &Path, config: &'a Config) -> Option<&'a Project> {
    let saved = std::fs::read_to_string(current_file(path)).ok();
    match (saved.as_deref().map(str::trim), config.projects.as_slice()) {
        (Some(""), _) => None, // "No project" was chosen
        (Some(name), projects) if projects.len() != 1 => config.project(name),
        (_, [only]) => Some(only), // also when the one chosen is gone
        _ => None,
    }
}
/// v9 ticket 155: the current project's file and its text after `renames`, when one renames it. A
/// save writes it with the config, all or none.
pub(crate) fn renamed_current(
    path: &Path,
    renames: &[crate::config::Rename],
) -> Option<(PathBuf, String)> {
    let file = current_file(path);
    let old = std::fs::read_to_string(&file).ok()?;
    let new = (renames.iter()).fold(old.trim(), |name, (from, to)| match name == from {
        true => to,
        false => name,
    });
    (new != old.trim()).then(|| (file, format!("{new}\n")))
}
/// The last change wins: a program switch, a project started or one picked for an ask.
pub fn set_current(path: &Path, name: Option<&str>) -> Result<()> {
    let file = current_file(path);
    if std::fs::read_to_string(&file).is_ok_and(|old| old.trim() == name.unwrap_or_default()) {
        return Ok(());
    }
    crate::actions::write_atomic(&file, &format!("{}\n", name.unwrap_or_default()))
        .map_err(|e| format!("file I/O: current project not saved: {e}").into())
}
/// v9 ticket 17: starts project `name`: its Orca workspace (only when one of its agents lives in
/// Orca), then its agents. Each stage that fails names itself and nothing after it runs. `orca`
/// runs Orca's CLI, `reach` makes sure one agent runs and says how; the session does the rest.
pub fn start(
    config: &Config,
    name: &str,
    orca: &mut dyn FnMut(&[String]) -> Result<String>,
    reach: &mut dyn FnMut(&str) -> Result<String>,
    cancelled: &dyn Fn() -> bool,
) -> Result<String> {
    let stage = |stage: &str, e: &dyn std::fmt::Display| format!("start {name}: {stage}: {e}");
    let folder = (config.project_folder(name)).map_err(|e| stage("project folder", &e))?;
    if !Path::new(&folder).is_dir() {
        return Err(stage("project folder", &format!("{folder} is not there")).into());
    }
    let agents = (config.agents.iter())
        .filter(|a| config.project_of(a).is_some_and(|p| p.name == name))
        .collect::<Vec<_>>();
    let mut done = Vec::new();
    if agents.iter().any(|a| a.host.backend().workspaces) {
        let mut run = |args: &[&str]| -> Result<serde_json::Value> {
            let args = args.iter().map(|a| a.to_string()).collect::<Vec<_>>();
            Ok(serde_json::from_str(&crate::actions::orca_reply(orca(
                &args,
            ))?)?)
        };
        let up =
            run(&["status", "--json"]).is_ok_and(|s| s["result"]["runtime"]["reachable"] == true);
        if !up {
            run(&["open", "--json"]).map_err(|e| stage("open Orca", &e))?;
        }
        if cancelled() {
            return Err(stage("open Orca", &"cancelled").into());
        }
        // Orca's CLI opens Git workspaces only (`orca worktree activate --help`, 1.4).
        if Path::new(&folder).join(".git").exists() {
            let worktree = crate::actions::orca_worktree(&folder);
            run(&["worktree", "activate", "--worktree", &worktree, "--json"]).map_err(|e| {
                match e.to_string().contains("selector_not_found") {
                    true => stage(
                        "Orca workspace",
                        &format!("{folder} isn't in Orca; add it in 3 Agents › Projects › {name} › Add to Orca"),
                    ),
                    false => stage("Orca workspace", &e),
                }
            })?;
            done.push("Orca workspace open".to_owned());
        } else {
            done.push("not a Git folder: open it in Orca's sidebar".to_owned());
        }
    } else {
        done.push("no Orca agent, so Orca was skipped".to_owned());
    }
    for agent in agents {
        if cancelled() {
            return Err(stage(&format!("agent {}", agent.name), &"cancelled").into());
        }
        done.push(match agent.host.cannot(crate::mappings::Ability::Start) {
            Some(why) => format!("{} not started: {why}", agent.name),
            None => reach(&agent.name).map_err(|e| stage(&format!("agent {}", agent.name), &e))?,
        });
    }
    Ok(format!("Project {name}: {}", done.join("; ")))
}
/// `text` with each word replaced by its value.
pub fn fill(text: &str, values: &[(&str, String)]) -> String {
    (values.iter()).fold(text.into(), |text, (word, value)| {
        text.replace(&format!("${{{word}}}"), value)
    })
}
/// The words in `text` that need a current project, in `${…}`.
pub fn word_in(text: &str) -> Option<&'static str> {
    WORDS
        .into_iter()
        .find(|w| text.contains(&format!("${{{w}}}")))
}
/// The word a command line needs, in any way a shell writes a variable (`$PROJECT_DIR`,
/// `${PROJECT_DIR%/}`): one left out would silently be empty. The user's own variable of that
/// name, from before v9 ticket 17, is theirs.
pub fn word_in_command(line: &str, config: &Config) -> Option<&'static str> {
    let own = |word: &str| (config.env.iter().chain(&config.vars)).any(|(name, _)| name == word);
    WORDS.into_iter().filter(|word| !own(word)).find(|word| {
        line.split('$').skip(1).any(|after| {
            let after = after.strip_prefix('{').unwrap_or(after);
            let after = after.strip_prefix(['#', '!']).unwrap_or(after);
            (after.strip_prefix(word)).is_some_and(|rest| {
                !rest.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
            })
        })
    })
}
/// Whether the user may call a variable `name`.
pub fn variable_free(name: &str) -> Result<()> {
    match WORDS.contains(&name) {
        true => Err(format!(
            "variable {name}: VibeConsole fills in ${{{name}}} with the current project; use another name"
        )
        .into()),
        false => Ok(()),
    }
}
/// The value of each of [`WORDS`] for the current project; an error names `word`.
pub fn values(path: &Path, config: &Config, word: &str) -> Result<[(&'static str, String); 2]> {
    let project = current(path, config).ok_or_else(|| {
        format!("${{{word}}} needs a current project, and there is none; nothing sent. Pick one in 3 Agents › Projects")
    })?;
    let folder = absolute_directory(&project.folder, config)?;
    Ok([(WORDS[0], project.name.clone()), (WORDS[1], folder)])
}

/// [`values`] without a word the user has a variable of: that one stays theirs.
pub fn values_beside_own(
    path: &Path,
    config: &Config,
    word: &str,
) -> Result<Vec<(&'static str, String)>> {
    let mut values = values(path, config, word)?.to_vec();
    values.retain(|(name, _)| !config.vars.iter().any(|(own, _)| own == name));
    Ok(values)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mappings::Host;

    /// Start my project: each step in order through a fake runner; a failing one is named and
    /// ends it; without an Orca agent its steps are skipped, and said.
    #[test]
    fn start_runs_its_steps_in_order_and_stops_at_the_one_that_fails() {
        let dir = std::env::temp_dir().join(format!("vibeconsole-start-{}", std::process::id()));
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        let folder = dir.display().to_string();
        let agent = |name: &str, host| {
            let mut agent = Agent::new(name, "claude", name).unwrap();
            (agent.host, agent.project) = (host, Some("site".into()));
            agent
        };
        let config = Config {
            projects: vec![Project::new("site", &folder)],
            agents: vec![agent("one", Host::Orca), agent("two", Host::Tmux)],
            ..Config::default()
        };
        // `up`: Orca runs already; `fails`: the first word of the step that fails.
        let run = |config: &Config, up: bool, fails: &str| {
            let ran = std::cell::RefCell::new(Vec::new());
            let done = start(
                config,
                "site",
                &mut |args| {
                    ran.borrow_mut().push(args.join(" "));
                    if args[0] == fails {
                        let refused = r#"{"ok":false,"error":{"code":"selector_not_found"}}"#;
                        return Err(refused.into());
                    }
                    Ok(format!(
                        r#"{{"ok":true,"result":{{"runtime":{{"reachable":{up}}}}}}}"#
                    ))
                },
                &mut |agent| {
                    ran.borrow_mut().push(format!("agent {agent}"));
                    match agent == fails {
                        true => Err("no window".into()),
                        false => Ok(format!("{agent} runs")),
                    }
                },
                &|| false,
            );
            (ran.into_inner(), done.map_err(|e| e.to_string()))
        };
        let activate = format!("worktree activate --worktree path:{folder} --json");
        let all = [
            "status --json",
            "open --json",
            &activate,
            "agent one",
            "agent two",
        ];
        let (ran, done) = run(&config, false, "");
        assert_eq!(ran, all);
        let said = "Project site: Orca workspace open; one runs; two runs";
        assert_eq!(done.unwrap(), said);
        let (ran, _) = run(&config, true, "");
        assert_eq!(ran, [all[0], all[2], all[3], all[4]], "Orca runs already");
        for (fails, steps, says) in [
            ("open", 2, "start site: open Orca: "),
            ("worktree", 3, "add it in 3 Agents"),
            ("one", 4, "start site: agent one: no window"),
        ] {
            let (ran, done) = run(&config, false, fails);
            assert_eq!(ran, all[..steps], "{fails}");
            let error = done.unwrap_err();
            assert!(error.contains(says), "{error}");
        }
        let mut tmux = config.clone();
        tmux.agents.remove(0);
        let (ran, done) = run(&tmux, false, "");
        assert_eq!(ran, ["agent two"]);
        assert!(done.unwrap().contains("Orca was skipped"));
        std::fs::remove_dir_all(dir).unwrap();
        let (ran, done) = run(&config, false, "");
        assert!(ran.is_empty() && done.unwrap_err().contains("project folder"));
    }

    /// `${PROJECT}` and `${PROJECT_DIR}` are the current project's; with none, what uses one is
    /// refused naming it. No variable of the user's may be called either.
    #[test]
    fn the_project_words_need_a_current_project() {
        let dir = std::env::temp_dir().join(format!("vibeconsole-words-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mappings.tsv");
        let mut config = Config {
            projects: vec![
                Project::new("site", "/work/site"),
                Project::new("api", "/work/api"),
            ],
            ..Config::default()
        };
        assert_eq!(word_in("cd ${HOME}"), None);
        let word = word_in("Look in ${PROJECT_DIR}").unwrap();
        let error = values(&path, &config, word).unwrap_err().to_string();
        assert!(
            error.contains("${PROJECT_DIR} needs a current project"),
            "{error}"
        );
        set_current(&path, Some("api")).unwrap();
        let filled = fill(
            "${PROJECT}: ${PROJECT_DIR}/x",
            &values(&path, &config, word).unwrap(),
        );
        assert_eq!(filled, "api: /work/api/x");
        for (line, needs) in [
            ("cd $PROJECT_DIR && ls", Some("PROJECT_DIR")),
            ("cd ${PROJECT_DIR%/}", Some("PROJECT_DIR")),
            ("echo $PROJECT.", Some("PROJECT")),
            ("echo $PROJECTS PROJECT $HOME", None),
        ] {
            assert_eq!(word_in_command(line, &config), needs, "{line}");
        }
        assert!(variable_free("PROJECT").is_err() && variable_free("PROJECTS").is_ok());
        // A config from before, with its own variable of that name, still loads and keeps it.
        config.vars = vec![("PROJECT_DIR".into(), "/mine".into())];
        crate::mappings::save_config(&path, &config).unwrap();
        assert_eq!(
            crate::mappings::load_config(&path).unwrap().vars,
            config.vars
        );
        assert_eq!(word_in_command("cd $PROJECT_DIR", &config), None);
        config.projects.pop();
        assert_eq!(
            current(&path, &config).unwrap().name,
            "site",
            "the only one left"
        );
        config.projects.clear();
        assert!(current(&path, &config).is_none(), "gone");
        std::fs::remove_dir_all(dir).unwrap();
    }
}

//! v9 ticket 11: `config check`: what the next save would change and what is probably a
//! mistake. Only reads.
use super::store::newest_copy;
use super::*;
use crate::actions::{Action, Step};
use crate::mappings::{Context, Mapping, learned_or_position, program_label};
use std::collections::{BTreeMap, BTreeSet};

/// `config check`'s lines, and whether every file could be read.
pub fn check(path: &Path) -> Result<(Vec<String>, bool)> {
    let dir = folder(path)?;
    let unfinished = Unfinished::read(dir)?;
    let texts = on_disk(dir)?;
    let mut lines = unfinished_line(unfinished.as_ref())
        .into_iter()
        .collect::<Vec<_>>();
    if texts.iter().all(Option::is_none) {
        if path.exists() {
            let config = exchange::load_tsv(path)?;
            let files = FILES.join(", ");
            lines.push(format!(
                "mappings.tsv: its settings move into {files} at the next start; it stays as the backup"
            ));
            lines.extend(warned(&config, path)?);
        } else {
            lines.push("No files yet; the shipped defaults are in use".into());
        }
        return Ok((lines, true));
    }
    lines.extend(half_moved(path, &texts));
    let mut config = Config::default();
    let (mut older, mut unread) = (false, false);
    for (file, text) in FILES.iter().zip(&texts) {
        let Some(old) = text else {
            lines.push(format!(
                "{file}: missing: its shipped defaults are in use; the next save writes it"
            ));
            continue;
        };
        if let Err(e) = read_file(dir, file, unfinished.as_ref(), &mut config) {
            lines.push(format!("{file}: can't be read: {e}"));
            unread = true;
            continue;
        }
        let value: Value = serde_json::from_str(old)?;
        let (version, newest) = (value["version"].as_u64().unwrap_or_default(), newest(file));
        lines.push(match version < newest {
            true => {
                older = true;
                format!("{file}: version {version}; the next save makes it version {newest}")
            }
            false => format!("{file}: version {version}, as this VibeConsole saves it"),
        });
        lines.extend(moves(file, version, &config));
    }
    if unread {
        lines.push("Nothing is saved over a file that can't be read; fix the first one first, another can fail only because of it".into());
        return Ok((lines, false));
    }
    if older && newest_copy(path).is_none_or(|copy| on_disk(&copy).ok().as_ref() != Some(&texts)) {
        lines.push(
            "Before that save these files are copied into the history folder; `vibeconsole config restore` puts them back"
                .into(),
        );
    }
    lines.extend(warned(&config, path)?);
    Ok((lines, true))
}
fn warned(config: &Config, path: &Path) -> Result<Vec<String>> {
    let warnings = config.warnings(&crate::actions::prompts_dir_for(path)?);
    Ok(match warnings.is_empty() {
        true => vec!["No warnings".into()],
        false => (warnings.iter().map(|w| format!("Warning: {w}"))).collect(),
    })
}
/// What an older file's upgrade moves, by program.
fn moves(file: &str, version: u64, config: &Config) -> Vec<String> {
    let mut lines = Vec::new();
    if file == "mappings.json" && version < 25 {
        let mut programs = BTreeMap::<Context, usize>::new();
        for mapping in &config.mappings {
            *programs.entry(mapping.context).or_default() += 1;
        }
        for (context, n) in programs {
            let what = if n == 1 {
                "assignment moves"
            } else {
                "assignments move"
            };
            lines.push(format!("  {n} {what} under {}", program_label(context)));
        }
    }
    if file == "agents.json" && version < 5 {
        lines.push("  each agent's own folder becomes a project (3 Agents › Projects)".into());
    }
    if file == "lights.json" && version < 6 {
        lines.push("  each light folder becomes a project with a light, in agents.json".into());
    }
    if file == "devices.json" && version < 15 {
        lines.push(
            "  each Akai program's idle octave, tempo and arpeggiator move to mappings.json".into(),
        );
        lines.push("  each Xbox program's name and mouse stick move to mappings.json".into());
    }
    lines
}
pub(super) fn unfinished_line(unfinished: Option<&Unfinished>) -> Option<String> {
    let unfinished = unfinished?;
    let files = unfinished.files().collect::<Vec<_>>().join(", ");
    let changed = match unfinished.changed_since.join(", ") {
        changed if changed.is_empty() => changed,
        changed => format!("; {changed} changed since and stays as it is"),
    };
    Some(format!(
        "A save stopped halfway ({files}): VibeConsole uses the files from before it, and puts them back at its next start{changed}"
    ))
}
/// v8 ticket 201: some files beside a `mappings.tsv` whose move never finished: the others are
/// shipped defaults, not the user's.
pub(super) fn half_moved(path: &Path, texts: &[Option<String>]) -> Option<String> {
    let (moved, missing): (Vec<_>, Vec<_>) =
        (FILES.iter().zip(texts)).partition(|(_, text)| text.is_some());
    if moved.is_empty() || missing.is_empty() || !path.exists() {
        return None;
    }
    let names = |files: Vec<(&&str, &Option<String>)>| {
        files
            .iter()
            .map(|(f, _)| **f)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let (moved, missing) = (names(moved), names(missing));
    Some(format!(
        "Config: only {moved} moved from mappings.tsv; missing, so its shipped defaults are in use: {missing}. Move the JSON files aside and start VibeConsole to move all five."
    ))
}

impl Config {
    /// v9 ticket 11 (enhancement 25): what saves but is probably a mistake. Never refuses a
    /// save. `prompts` is the folder of the saved prompts.
    pub fn warnings(&self, prompts: &Path) -> Vec<String> {
        let mut out = Vec::new();
        let lists = std::iter::once((String::new(), &self.mappings))
            .chain((self.profiles.iter()).map(|p| (format!("profile {}: ", p.name), &p.mappings)));
        for (owner, mappings) in lists.clone() {
            out.extend(same_shortcuts(&owner, mappings));
        }
        out.extend(self.prompt_warnings(prompts));
        for project in &self.projects {
            let name = &project.name;
            match self.project_folder(name) {
                Ok(folder) if Path::new(&folder).is_dir() => {}
                Ok(folder) => out.push(format!("project {name}: folder {folder} is gone")),
                Err(e) => out.push(format!("project {name}: {e}")),
            }
        }
        let mut named = Vec::new();
        named.extend(
            (self.agents.iter())
                .filter_map(|a| Some((format!("agent {}", a.name), a.project.as_deref()?))),
        );
        for device in crate::projects::Device::ALL {
            let programs = self.program_projects[device as usize].iter().enumerate();
            named.extend(programs.filter_map(|(i, project)| {
                let owner = format!("{} Prog {}", device.name(), i + 1);
                Some((owner, project.as_deref()?))
            }));
        }
        let prompts = self.prompt_projects.iter();
        named.extend(
            prompts.map(|(prompt, project)| (format!("prompt {prompt}"), project.as_str())),
        );
        for (owner, list) in lists.clone() {
            for m in list {
                let projects = m.action.projects().into_iter();
                named.extend(projects.map(|project| (format!("{owner}{}", place(m)), project)));
            }
        }
        for (owner, project) in named {
            if self.project(project).is_none() {
                out.push(format!("{owner}: {}", crate::projects::missing(project)));
            }
        }
        for (owner, agent) in self.missing_agents() {
            out.push(format!("{owner}: there is no agent {agent} in 3 Agents"));
        }
        // From before v9 ticket 17: it still works, and wins over the project's in commands.
        for (name, _) in self.env.iter().chain(&self.vars) {
            if let Err(e) = crate::projects::variable_free(name) {
                out.push(e.to_string());
            }
        }
        // Default's own folders are checked at every save.
        let folder = |owner: String, action: &Action| {
            (action.commands().into_iter())
                .filter_map(|(_, dir)| mappings::action_directory(dir, self).err())
                .map(|e| format!("{owner}: {e}"))
                .collect::<Vec<_>>()
        };
        for (owner, list) in lists.clone().skip(1) {
            for m in list {
                out.extend(folder(format!("{owner}{}", place(m)), &m.action));
            }
        }
        for (name, steps) in &self.step_sequences {
            for step in steps {
                if let Step::Do(action) = step {
                    out.extend(folder(format!("step sequence {name}"), action));
                }
            }
        }
        // An action that must be held is refused without its hold. A command as a step is the
        // user's choice (v7.9 ticket 79), as is an assignment that quits an app: the one named
        // here is the one its row doesn't say.
        for (owner, list) in lists {
            for m in list
                .iter()
                .filter(|m| !m.risky && self.runs_command(&m.action))
            {
                out.push(format!(
                    "{owner}{} runs a command as soon as it is pressed; hold it for 1 s instead if that is risky",
                    place(m)
                ));
            }
        }
        out
    }
    /// The saved prompts that have no file in `prompts`, each with everything that uses it.
    pub fn prompt_warnings(&self, prompts: &Path) -> Vec<String> {
        let mut out = Vec::new();
        let lists = std::iter::once((String::new(), &self.mappings))
            .chain((self.profiles.iter()).map(|p| (format!("profile {}: ", p.name), &p.mappings)));
        let mut used = BTreeMap::<&str, BTreeSet<String>>::new();
        let mut uses = |action, user: &dyn Fn() -> String| {
            for prompt in needed_prompts(action) {
                used.entry(prompt).or_default().insert(user());
            }
        };
        for (owner, list) in lists {
            for m in list {
                uses(&m.action, &|| format!("{owner}{}", place(m)));
            }
        }
        for (name, steps) in &self.sequences {
            for step in steps {
                uses(step, &|| format!("sequence {name}"));
            }
        }
        for (name, steps) in &self.step_sequences {
            for step in steps {
                if let Step::Do(action) = step {
                    uses(action, &|| format!("step sequence {name}"));
                }
            }
        }
        for (name, users) in used {
            if !prompts.join(name).is_file() {
                out.push(format!(
                    "prompt {name} has no file in {}; used by {}",
                    prompts.display(),
                    users.into_iter().collect::<Vec<_>>().join(", ")
                ));
            }
        }
        out
    }
    /// A sequence with a command in it, or in a saved sequence it runs.
    fn runs_command(&self, action: &Action) -> bool {
        let (Action::Sequence(steps) | Action::PressSequence(steps)) = action else {
            return false;
        };
        // Loading refuses a sequence that runs itself, so this ends.
        steps.iter().any(|step| match step {
            Step::Do(action) => matches!(action, Action::Command { .. }),
            Step::Run(name) => (self.step_sequences.iter())
                .find(|(n, _)| n == name)
                .is_some_and(|(_, steps)| self.runs_command(&Action::Sequence(steps.clone()))),
            _ => false,
        })
    }
}
fn place(m: &Mapping) -> String {
    format!("{} {}", program_label(m.context), learned_or_position(m))
}
/// Controls of one program that send the same keys, an Xbox program's layers together.
fn same_shortcuts(owner: &str, mappings: &[Mapping]) -> Vec<String> {
    let mut sent = BTreeMap::<_, Vec<&Mapping>>::new();
    for m in mappings.iter().filter(|m| m.action == Action::Shortcut) {
        let program = match m.context.xbox_program() {
            Some((program, _)) => Context::xbox(program, 1),
            None => m.context,
        };
        sent.entry((program, &m.keys)).or_default().push(m);
    }
    (sent.into_iter())
        .filter(|(_, controls)| controls.len() > 1)
        .map(|((context, keys), controls)| {
            let names = controls
                .into_iter()
                .map(|m| match m.context.xbox_program() {
                    Some((_, layer @ 2..)) => {
                        format!("{} on layer {layer}", learned_or_position(m))
                    }
                    _ => learned_or_position(m),
                });
            format!(
                "{owner}{}: {} send the same shortcut, {}",
                program_label(context),
                names.collect::<Vec<_>>().join(" and "),
                keys.join("+")
            )
        })
        .collect()
}
/// The prompt files `action` reads when it runs: a step with its own text needs none.
fn needed_prompts(action: &Action) -> Vec<&str> {
    match action {
        Action::PromptOwn { .. } => Vec::new(),
        Action::Sequence(steps) | Action::PressSequence(steps) => (steps.iter())
            .filter_map(|step| match step {
                Step::Do(action) => Some(needed_prompts(action)),
                _ => None,
            })
            .flatten()
            .collect(),
        action => action.prompt_files(),
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{before_v25, folder, two_setups, whole_folder};
    use super::*;
    use crate::Control;

    /// It names each file's version change and what moves, or the field that can't be read, and
    /// a save that stopped halfway; the folder stays byte for byte as it was.
    #[test]
    fn config_check_says_what_would_change_and_changes_nothing() {
        let dir = folder("check");
        let path = dir.join("mappings.tsv");
        let run = || {
            let before = whole_folder(&dir);
            let (lines, read) = check(&path).unwrap();
            assert_eq!(whole_folder(&dir), before);
            (lines.join("\n"), read)
        };
        assert!(run().0.contains("No files yet"));
        mappings::save_config(&path, &two_setups()[0]).unwrap();
        let (said, read) = run();
        assert!(read && said.contains("mappings.json: version 29, as this VibeConsole saves it"));
        assert!(
            !said.contains("next save") && !said.contains(" under "),
            "{said}"
        );
        before_v25(&dir);
        let (said, read) = run();
        assert!(read);
        for line in [
            "devices.json: version 14; the next save makes it version 15",
            "each Xbox program's name and mouse stick move to mappings.json",
            "mappings.json: version 24; the next save makes it version 29",
            "  1 assignment moves under Program 2",
            "  2 assignments move under Program 1",
            "  1 assignment moves under Xbox Program 2",
            "settings.json: version 12, as this VibeConsole saves it",
            "config restore",
        ] {
            assert!(said.contains(line), "{line}: {said}");
        }
        // A save stopped after its first file.
        let [old, agents] = ["settings.json", "agents.json"]
            .map(|file| fs::read_to_string(dir.join(file)).unwrap());
        let record = json!({"version": 1, "files": {
            "settings.json": {"old": old, "new": "half"}, "agents.json": {"old": agents, "new": "{}"}}});
        fs::write(dir.join(store::JOURNAL), record.to_string()).unwrap();
        fs::write(dir.join("settings.json"), "half").unwrap();
        let (said, read) = run();
        assert!(
            read && said.contains("A save stopped halfway (agents.json, settings.json)"),
            "{said}"
        );
        let doctor = report(&path).join("\n");
        assert!(doctor.contains("A save stopped halfway"), "{doctor}");
        fs::remove_file(dir.join(store::JOURNAL)).unwrap();
        fs::write(dir.join("settings.json"), old).unwrap();
        // A field that can't be read.
        let file = dir.join("devices.json");
        let text = fs::read_to_string(&file).unwrap();
        fs::write(&file, text.replace("\"dead_zone\"", "\"dead_zoom\"")).unwrap();
        let (said, read) = run();
        assert!(
            !read && said.contains("devices.json: can't be read"),
            "{said}"
        );
        assert!(said.contains("dead_zoom"), "{said}");
        // Every file is looked at, not only up to the first bad one.
        fs::write(dir.join("agents.json"), "{").unwrap();
        let (said, _) = run();
        for file in ["devices.json", "agents.json"] {
            assert!(said.contains(&format!("{file}: can't be read")), "{said}");
        }
        fs::remove_dir_all(dir).unwrap();
    }

    /// v8 ticket 201: only a move that left some files warns, naming both sides.
    #[test]
    fn a_half_moved_config_is_named_and_left_alone() {
        let dir = folder("half-moved");
        let path = dir.join("mappings.tsv");
        fs::write(&path, super::super::tests::OLDER).unwrap();
        let said = || {
            let before = whole_folder(&dir);
            let doctor = report(&path).join("\n");
            let (lines, _) = check(&path).unwrap();
            assert_eq!(whole_folder(&dir), before);
            let warned = doctor.contains("Config: only ");
            assert_eq!(warned, lines.join("\n").contains("Config: only "));
            warned.then_some(doctor)
        };
        assert_eq!(said(), None, "none moved yet");
        let (lines, read) = check(&path).unwrap();
        assert!(
            read && lines.last().unwrap().contains("arning"),
            "{lines:?}"
        );
        mappings::load_config(&path).unwrap();
        assert_eq!(said(), None, "all five moved");
        for file in FILES.iter().filter(|f| **f != "settings.json") {
            fs::remove_file(dir.join(file)).unwrap();
        }
        let warned = said().unwrap();
        assert!(
            warned.contains("only settings.json moved from mappings.tsv")
                && warned.contains("devices.json, lights.json, mappings.json, agents.json")
                && warned.contains("Move the JSON files aside"),
            "{warned}"
        );
        fs::remove_file(&path).unwrap();
        assert_eq!(
            said(),
            None,
            "no mappings.tsv: a missing file is only its defaults"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    /// Each kind of mistake is named with its control, a config without one has none, and every
    /// one of them still saves.
    #[test]
    fn warnings_name_the_controls_and_never_refuse_a_save() {
        let dir = folder("warnings");
        let path = dir.join("mappings.tsv");
        let prompts = dir.join("prompts");
        fs::create_dir_all(&prompts).unwrap();
        fs::write(prompts.join("plan"), "Plan it.").unwrap();
        let pad = |id| Control::from_note(10, id).unwrap();
        let keys = |id, keys: &str| Mapping::new(pad(id), keys, "tap").unwrap();
        let act = |id, action: &str| {
            let action = Action::parse(action).unwrap();
            Mapping::new_action(pad(id), mappings::Input::Pad, action).unwrap()
        };
        let mut config = Config {
            mappings: vec![
                keys(36, "F5"),
                keys(37, "F6"),
                act(38, "prompt:plan:@ctrl-v:enter"),
            ],
            ..Config::default()
        };
        let mut elsewhere = keys(39, "F5");
        elsewhere.context = Context::akai(1);
        config.mappings.push(elsewhere);
        assert_eq!(config.warnings(&prompts), Vec::<String>::new());

        config.mappings[1] = keys(37, "F5");
        config.mappings.push(act(40, "prompt:gone:@ctrl-v:enter"));
        let command = |dir: &str| Action::Command {
            window: "w".into(),
            dir: dir.into(),
            line: "make".into(),
        };
        config.step_sequences = vec![("build".into(), vec![Step::Do(command("${NOWHERE}/x"))])];
        let run = Action::Sequence(vec![Step::Run("build".into())]);
        let mut held = Mapping::new_action(pad(41), mappings::Input::Pad, run).unwrap();
        config.mappings.push(held.clone());
        held.control = pad(42);
        held.label = Mapping::new(pad(42), "F1", "tap").unwrap().label;
        held.risky = true;
        config.mappings.push(held);
        let warnings = config.warnings(&prompts);
        let has = |parts: &[&str]| {
            let found = (warnings.iter()).any(|w| parts.iter().all(|part| w.contains(part)));
            assert!(found, "{parts:?}: {warnings:#?}");
        };
        has(&["Program 1", "Bank A Pad 1 and Bank A Pad 2", "F5"]);
        has(&["prompt gone has no file", "Bank A Pad 5"]);
        has(&["step sequence build", "${NOWHERE}"]);
        has(&["Bank A Pad 6 runs a command as soon as it is pressed"]);
        assert_eq!(warnings.len(), 4, "{warnings:#?}");
        // v9 ticket 17: a project whose folder is gone, and a name no project has.
        let gone = crate::projects::Project::new("site", "/nowhere/site");
        config.projects.push(gone);
        config.agents[0].project = Some("shop".into());
        config.program_projects[1][2] = Some("shop".into());
        config.mappings.push(act(43, "project:shop"));
        config.vars.push(("PROJECT".into(), "mine".into()));
        let warnings = config.warnings(&prompts);
        for part in [
            "project site: folder /nowhere/site is gone",
            "agent claude: project shop isn't in",
            "Xbox Prog 3: project shop isn't in",
            "Bank A Pad 8: project shop isn't in",
            "variable PROJECT: ",
        ] {
            assert!(
                warnings.iter().any(|w| w.contains(part)),
                "{part}: {warnings:#?}"
            );
        }
        // One Xbox program's layers count together.
        let button = |id, layer| {
            let mut m = Mapping::new(Control::button(id), "F8", "tap").unwrap();
            m.context = Context::xbox(1, layer);
            m
        };
        config.mappings.extend([button(0, 1), button(1, 2)]);
        let warnings = config.warnings(&prompts);
        assert!(
            (warnings.iter()).any(|w| w.contains("on layer 2 send the same shortcut, F8")),
            "{warnings:#?}"
        );
        mappings::save_config(&path, &config).unwrap();
        fs::remove_dir_all(dir).unwrap();
    }
}

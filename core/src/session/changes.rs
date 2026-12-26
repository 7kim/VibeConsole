//! v9 ticket 147: what a page's row or key changes at once, with nothing more to ask, and
//! (ticket 179) what a prompt's menu saves once it has asked. Each is
//! one atomic save of the config as it is on disk; one that fails keeps the file, and its error
//! names its stage. The shell shows the result.
use super::families::migrated_stars;
use super::pages::{Open, Pages};
use crate::mappings::{self, Config};
use std::path::Path;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn change(path: &Path, edit: impl FnOnce(&mut Config)) -> Result<Config> {
    let mut config = mappings::load_config(path)?;
    edit(&mut config);
    mappings::save_config(path, &config)?;
    Ok(config)
}

/// A setting that a row turns on or off.
#[derive(Clone, Copy, Debug)]
pub enum Switch {
    /// v7.7 ticket 146: AI Recommendations may read the usage counts.
    ShareUsage,
    /// Start Wispr Flow with VibeConsole.
    StartFlow,
    StatusLights,
    /// The Xbox controller's rumble and its headset (v7 ticket 108).
    Rumble,
    Headset,
    /// Rumble in LT and RT too.
    RumbleTriggers,
}
impl Switch {
    pub const ALL: [Self; 6] = [
        Self::ShareUsage,
        Self::StartFlow,
        Self::StatusLights,
        Self::Rumble,
        Self::Headset,
        Self::RumbleTriggers,
    ];
}
/// The config as saved, `which` turned over.
pub fn switch(path: &Path, which: Switch) -> Result<Config> {
    change(path, |config| {
        let on = match which {
            Switch::ShareUsage => &mut config.look.share_usage,
            Switch::StartFlow => &mut config.start_flow,
            Switch::StatusLights => &mut config.status_lights,
            Switch::Rumble => &mut config.tuning.rumble,
            Switch::Headset => &mut config.tuning.headset,
            Switch::RumbleTriggers => &mut config.tuning.rumble_triggers,
        };
        *on = !*on;
    })
}
/// v7.7 ticket 154: theme `index`; it only changes the shell's colours, never the
/// controller's lights.
pub fn pick_theme(path: &Path, index: usize) -> Result<Config> {
    let name = *(mappings::THEMES.get(index)).ok_or("validation: no such theme")?;
    change(path, |config| config.look.theme = name.into())
}
/// v7.8 ticket 18: a favourite, starred or not; nothing saved when it already is.
pub fn set_star(path: &Path, key: &str, starred: bool) -> Result<()> {
    let mut config = mappings::load_config(path)?;
    if let Some(stars) = migrated_stars(&config) {
        config.favourites = stars;
    }
    match (config.favourites.iter().position(|k| k == key), starred) {
        (Some(at), false) => {
            config.favourites.remove(at);
        }
        (None, true) => config.favourites.push(key.to_owned()),
        _ => return Ok(()),
    }
    mappings::save_config(path, &config)
}

/// A prompt and its next category, as the page showed them.
pub struct PromptMove {
    name: String,
    from: Option<String>,
    to: Option<String>,
    single_use: bool,
}
impl Pages {
    /// v7.7 ticket 151: Table ↔ Gallery.
    pub fn switch_agents_view(&mut self, path: &Path) -> Result<()> {
        let cards = !self.agent_cards;
        change(path, |config| config.look.agent_cards = cards)?;
        self.agent_cards = cards;
        Ok(())
    }
    /// v7.8 ticket 66: star or unstar the profile `command` opens; false: it opens none.
    pub fn star_profile(&self, path: &Path, command: usize) -> Result<bool> {
        let (Some(config), Some(profile)) = (&self.view, self.profile_at(command)) else {
            return Ok(false);
        };
        let key = mappings::profile_favourite_key(&profile.name);
        set_star(path, &key, !config.favourites.contains(&key))?;
        Ok(true)
    }
    /// v9 ticket 49: where the prompt `target` opens would go next; None: it isn't one.
    pub fn prompt_move(&self, target: Option<Open>) -> Option<PromptMove> {
        let name = self.movable_prompt(target)?;
        let config = self.view.as_ref()?;
        let (from, to) = category_step(config, name);
        Some(PromptMove {
            name: name.clone(),
            from: from.map(str::to_owned),
            to: to.map(str::to_owned),
            single_use: config.single_use.contains(name),
        })
    }
}
impl PromptMove {
    pub fn name(&self) -> &str {
        &self.name
    }
    /// What to say, and the config when one was saved. Refused when the prompt or a category
    /// changed since the page showed them.
    pub fn save(&self, path: &Path) -> Result<(String, Option<Config>)> {
        let name = &self.name;
        let dir = crate::actions::prompts_dir_for(path)?;
        if !dir.join(name).is_file() {
            return Err(format!("file I/O: prompt {name} is gone").into());
        }
        let mut config = mappings::load_config(path)?;
        if self.single_use || config.single_use.contains(name) {
            return Ok((format!("{name} stays in Single use."), None));
        }
        let (from, to) = (self.from.as_deref(), self.to.as_deref());
        let known = |name: &str| config.prompt_categories.iter().any(|(c, _)| c == name);
        if ![from, to].into_iter().flatten().all(known) {
            return Err("file I/O: the prompt's previous or next category is gone".into());
        }
        if category_step(&config, name) != (from, to) {
            return Err("file I/O: prompt categories changed; press M again".into());
        }
        if from.is_none() && to.is_none() {
            return Ok(("There are no prompt categories to move into.".into(), None));
        }
        place_prompt(&mut config.prompt_categories, name, to)?;
        mappings::save_config(path, &config)?;
        let to = to.unwrap_or("Saved prompts");
        Ok((format!("Moved {name} to {to}."), Some(config)))
    }
}
/// v9 ticket 179: what a prompt's menu changes. Saved in one save of the config as it is on
/// disk; nothing is saved when it is so already.
#[derive(Clone, Copy, Debug)]
pub enum PromptEdit<'a> {
    /// v7.9 ticket 15: to Done once sent.
    SingleUse(bool),
    /// v9 ticket 26: None: Saved prompts.
    Category(Option<&'a str>),
    /// v9 ticket 17: None: no project.
    Project(Option<&'a str>),
    /// The project with this folder, made in the same save when there is none.
    NewProject(&'a str),
}
impl PromptEdit<'_> {
    /// From the menu of prompt `name`: refused when the prompt or the project is gone.
    pub fn save(self, path: &Path, name: &str) -> Result<()> {
        if !(crate::actions::prompts_dir_for(path)?.join(name)).is_file() {
            return Err("file I/O: that prompt is gone; reopen Prompts".into());
        }
        self.write(path, name, true)
    }
    /// While prompt `name` is being written: its file may come after this save.
    pub fn save_unwritten(self, path: &Path, name: &str) -> Result<()> {
        self.write(path, name, false)
    }
    fn write(self, path: &Path, name: &str, menu: bool) -> Result<()> {
        let mut config = mappings::load_config(path)?;
        let old = config.clone();
        let project = match self {
            Self::SingleUse(single) => {
                if config.single_use.iter().any(|n| n == name) != single {
                    config.single_use.retain(|n| n != name);
                    config.single_use.extend(single.then(|| name.to_owned()));
                }
                None
            }
            Self::Category(category) => {
                if category_step(&config, name).0 != category {
                    place_prompt(&mut config.prompt_categories, name, category)?;
                }
                None
            }
            Self::Project(Some(project)) if menu && config.project(project).is_none() => {
                return Err("file I/O: that project is gone; reopen Prompts".into());
            }
            Self::Project(project) => Some(project.map(str::to_owned)),
            Self::NewProject(folder) => Some(Some(config.adopt_folder(folder))),
        };
        match project {
            Some(Some(project)) => drop(config.prompt_projects.insert(name.into(), project)),
            Some(None) => drop(config.prompt_projects.remove(name)),
            None => {}
        }
        if config == old {
            return Ok(());
        }
        mappings::save_config(path, &config)
    }
}
/// The category `name` is in, and the one after it.
fn category_step<'a>(config: &'a Config, name: &str) -> (Option<&'a str>, Option<&'a str>) {
    let list = &config.prompt_categories;
    let from = (list.iter()).position(|(_, prompts)| prompts.iter().any(|p| p == name));
    let to = list.get(from.map_or(0, |i| i + 1));
    (
        from.map(|i| list[i].0.as_str()),
        to.map(|(name, _)| name.as_str()),
    )
}
/// v9 ticket 26: prompt `name` in `category` only, or (None) in none.
fn place_prompt(
    list: &mut [(String, Vec<String>)],
    name: &str,
    category: Option<&str>,
) -> Result<()> {
    let index = category
        .map(|category| {
            (list.iter().position(|(c, _)| c == category))
                .ok_or("file I/O: that category is gone; reopen Categories")
        })
        .transpose()?;
    for (_, prompts) in list.iter_mut() {
        prompts.retain(|p| p != name);
    }
    if let Some(index) = index {
        list[index].1.push(name.to_owned());
    }
    Ok(())
}

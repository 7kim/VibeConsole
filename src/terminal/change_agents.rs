//! v9 ticket 105: agents added, renamed or removed by asking, on the screens.

use super::*;
use vibeconsole_core::agent_change::{self as change, Plan, Uses, Wish};
use vibeconsole_core::config::saves;

/// Shows a change in words and saves it on a yes.
/// `seen`: the saves there were when its config was read; a pad may save while this waits.
fn preview(
    ui: &mut impl Ui,
    path: &Path,
    seen: u64,
    plan: &Plan,
    sent: &str,
    yes: &str,
) -> Result<()> {
    let title = format!("{}{sent}", plan.says);
    let every = plan.says.lines().map(str::to_owned).collect::<Vec<_>>();
    let rows = strings(&["Cancel", yes]);
    if question_listing(ui, &title, "See it all", &every, every.len(), &rows)? != Some(1) {
        return Ok(());
    }
    if saves(path) != seen {
        let why =
            "validation: the saved configuration changed meanwhile; nothing changed, ask again";
        return not_saved(ui, &why);
    }
    match plan.save(|next| mappings::save_config(path, next)) {
        Err(error) => not_saved(ui, &error),
        Ok(None) => Ok(()),
        Ok(Some(warned)) => choose(ui, &warned, &strings(&["Back"])).map(|_| ()),
    }
}
/// Retry the whole proposed save after each replacement. Back returns false without saving.
/// Refused when a pad saved while a replacement was asked: `next` would undo that save.
pub(super) fn save_changed_agent_folders(
    ui: &mut impl Ui,
    path: &Path,
    current: &mappings::Config,
    next: mappings::Config,
) -> Result<bool> {
    let seen = saves(path);
    let save = &mut |next: &_| match saves(path) == seen {
        true => mappings::save_config(path, next),
        false => Err("validation: the saved configuration changed meanwhile; try again".into()),
    };
    save_with_agent_folders(ui, current, next, save)
}
/// 3 Agents › Remove, and 0 AI's: what names the agent, then what becomes of that.
pub(super) fn remove(ui: &mut impl Ui, path: &Path, name: &str, sent: &str) -> Result<()> {
    let seen = saves(path);
    let config = mappings::load_config(path)?;
    let Some(agent) = config.agents.iter().find(|a| a.name == name) else {
        return not_saved(ui, &format!("validation: there is no agent {name}"));
    };
    let uses = change::uses(&config, agent, ui.program().as_ref());
    let mut with = None;
    if !uses.is_empty() {
        let title = format!(
            "Remove this agent? {name} is used here, so these change too:\n- {}",
            uses.join("\n- ")
        );
        let mut rows = strings(&["Cancel", "Clear them"]);
        let others = (config.agents.iter().map(|a| a.name.clone()))
            .filter(|other| other != name)
            .collect::<Vec<_>>();
        if !others.is_empty() {
            rows.push("Move them to another agent".into());
        }
        with = match question_listing(ui, &title, "See every use", &uses, uses.len(), &rows)? {
            Some(1) => Some(Uses::Clear),
            Some(2) => match choose(ui, "Move them to which agent?", &others)? {
                Some(to) => Some(Uses::MoveTo(others[to].clone())),
                None => return Ok(()),
            },
            _ => return Ok(()),
        };
    }
    match change::remove(path, &config, name, with.as_ref(), ui.program().as_ref()) {
        Ok(mut plan) => {
            if uses.is_empty() {
                plan.says = format!("Remove this agent?\n{}", plan.says);
            }
            preview(ui, path, seen, &plan, sent, "Remove")
        }
        Err(error) => not_saved(ui, &error),
    }
}
/// v9 ticket 105: agent `old` becomes `new`; whatever names it, or goes to its tmux window, follows
/// in the same save.
pub(super) fn follow(config: &mut mappings::Config, old: &mappings::Agent, new: &mappings::Agent) {
    if old.name != new.name {
        config.rename_agent(&old.name, &new.name);
    }
    if old.host.backend().windows && new.host.backend().windows {
        config.rename_window(&old.window, &new.window);
    }
}
/// Agent `old`, saved, now lives in `host`: if it left tmux, names what still goes to its window,
/// which no agent has now.
pub(super) fn left_in_tmux(
    ui: &mut impl Ui,
    path: &Path,
    old: &mappings::Agent,
    host: mappings::Host,
) -> Result<()> {
    use crate::actions::Action;
    if !old.host.backend().windows || host.backend().windows {
        return Ok(());
    }
    let window = &old.window;
    let config = mappings::load_config(path)?;
    let goes = |action: &Action| matches!(action, Action::TmuxJump(to) if to == window);
    let mut uses = mappings::uses_of(&config, ui.program().as_ref(), &goes);
    if config.favourites.contains(&format!("action:tmux:{window}")) {
        uses.push("Favourites: its star".into());
    }
    if uses.is_empty() {
        return Ok(());
    }
    let title = format!(
        "Saved, but no agent has the tmux window {window} now. These still go to it, so change or clear them:\n- {}",
        uses.join("\n- ")
    );
    let back = strings(&["Back"]);
    question_listing(ui, &title, "See every use", &uses, uses.len(), &back).map(|_| ())
}
/// 0 AI: one sentence, turned into one change by the default agent; VibeConsole checks and shows it.
pub(super) fn ask_agent_change(ui: &mut impl Ui, path: &Path) -> Result<()> {
    let title = "Add an Orca bot as an agent, or rename or remove an agent. Say what you want:";
    let Some(wish) = text_entry(ui, title, "")? else {
        return Ok(());
    };
    let wish = wish.trim().chars().take(500).collect::<String>();
    if wish.is_empty() {
        return Ok(());
    }
    let config = mappings::load_config(path)?;
    // Both replies are kept, so the change is checked against the list the agent was given. With
    // no answer from Orca a rename or a removal still works.
    let Some((list, ps)) = orca_bots::ask(ui)? else {
        return Ok(());
    };
    let bots = (list.as_deref()).and_then(|l| vibeconsole_core::bots::read(l, ps.as_deref()));
    let names = bots.iter().flat_map(|bots| &bots.all);
    let names = names.filter(|bot| bot.home.is_some());
    let names = names
        .map(|bot| crate::status::one_line(&bot.name))
        .collect::<Vec<_>>();
    ui.draw("Asking your agent… this can take a minute.")?;
    let request = change::request(&wish, &config, &names);
    let reply = ask(ui, path, AskKind::AgentChange, &request)?;
    let sent = format!(
        "\n\nSent: your sentence, the names of your {} agents and {} Orca bots. {}",
        config.agents.len(),
        names.len(),
        sent_skill(AskKind::AgentChange)
    );
    // A pad may have saved while the agent answered.
    let seen = saves(path);
    let config = mappings::load_config(path)?;
    let plan = match change::from_reply(&reply)? {
        Wish::Cannot(why) => {
            let title = format!("VibeConsole can't do this: {why}\nNothing was saved.");
            choose(ui, &title, &strings(&["Back"]))?;
            return Ok(());
        }
        Wish::Remove(name) => return remove(ui, path, &name, &sent),
        Wish::Rename(from, to) => change::rename(path, &config, &from, &to, ui.program().as_ref()),
        Wish::AddBot(bot) => change::add_bot(&config, &bot, None, &|args| match args {
            ["bot", ..] => list.clone(),
            _ => ps.clone(),
        }),
    };
    match plan {
        Ok(plan) => preview(ui, path, seen, &plan, &sent, "Save"),
        Err(error) => not_saved(ui, &error),
    }
}
/// What a loaded preset names that isn't there; "" when all is.
pub(super) fn missing_in(config: &mappings::Config) -> String {
    let missing = config.missing_agents();
    let lines = missing
        .iter()
        .map(|(owner, agent)| format!("\n- {owner}: {agent}"));
    match missing.is_empty() {
        true => String::new(),
        false => format!(
            "\nThese name an agent that isn't in 3 Agents, so they do nothing:{}",
            lines.collect::<String>()
        ),
    }
}
impl Terminal {
    /// `vibeconsole agent-add` or its kin saved beside this session, and nothing else did.
    pub(super) fn agents_changed(&self) -> bool {
        self.answer.is_none()
            && !self.dictation.pending()
            && !self.actions.busy()
            && !(self.output.as_ref()).is_some_and(|output| output.keyboard.held() > 0)
            && vibeconsole_core::config::only_agents_changed(&self.path)
    }
    /// Takes that in at the command list and in the login service, with nothing held or under
    /// way. A transition like a used-up prompt's: it asks nothing and stays running or paused.
    pub(super) fn take_in_agents(&mut self) {
        if !self.at_menu || !self.agents_changed() {
            return;
        }
        // Another change landed just now: the next look takes both in.
        let Ok(config) = vibeconsole_core::config::reload(&self.path) else {
            return;
        };
        // Review of ticket 205: a reassigned pad must not keep its old action's status.
        self.phases.clear();
        self.probed.clear();
        self.seen_saves = u64::MAX; // the hints name agents
        if let Err(error) = self.take_saved_mappings() {
            self.error = stage(Stage::KeyboardOutput)(error).to_string();
        }
        let names = config.agents.iter().map(|a| a.name.as_str());
        let names = names.collect::<Vec<_>>().join(", ");
        self.notice = match names.is_empty() {
            true => "Took in a change to your agents. None are left.".into(),
            false => format!("Took in a change to your agents: {names}."),
        };
    }
}

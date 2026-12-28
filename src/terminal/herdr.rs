//! v9 ticket 20: herdr on the screens: going to its agents, and what a button can do with it.

use super::*;
use crate::actions::Action;
use vibeconsole_core::herdr;

impl Terminal {
    pub(super) fn go_to_herdr(&mut self, row: &AgentRow) -> Result<()> {
        self.actions
            .submit(Action::HerdrFocus(row.name.clone()), None)?;
        self.clear_finished(std::slice::from_ref(&row.name));
        // v9 ticket 182: the worker starts one that isn't running, then shows it.
        self.notice = match self.herdr_core() && row.state == AgentState::NotRunning {
            true => format!("Starting {} in herdr.", row.name),
            false => format!("Opening {} in herdr.", row.name),
        };
        Ok(())
    }
}
/// What herdr itself lists.
pub(super) fn agents() -> Result<Vec<String>> {
    if herdr::core() {
        return herdr::named();
    }
    let output = vibeconsole_core::program("herdr")
        .args(["agent", "list"])
        .output()
        .map_err(|e| format!("herdr isn't available: {e}"))?;
    let listed = crate::status::herdr_agents(&String::from_utf8_lossy(&output.stdout));
    Ok(listed.into_iter().map(|(name, ..)| name).collect())
}
/// The agents a button can go to and, with the desktop app's herdr-core, its window's commands.
pub(super) fn rows(ui: &mut impl Ui, path: &Path) -> Result<Vec<(String, Action)>> {
    if !ui.herdr_core() {
        let names = ui.herdr_agents()?.into_iter();
        return Ok(names.map(|n| (n.clone(), Action::HerdrFocus(n))).collect());
    }
    let mut names = (mappings::load_config(path)
        .map_err(stage(Stage::FileIo))?
        .agents)
        .into_iter()
        .filter(|a| a.host.backend().named)
        .map(|a| a.name)
        .collect::<Vec<_>>();
    // 3 Agents' own are there even while herdr can't be asked.
    for name in ui.herdr_agents().unwrap_or_default() {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    let window = (herdr::WINDOW.iter())
        .map(|(word, name, _)| ((*name).to_owned(), Action::HerdrWindow((*word).into())));
    Ok((names.into_iter())
        .map(|n| (n.clone(), Action::HerdrFocus(n)))
        .chain(window)
        .collect())
}
pub(super) fn action(ui: &mut impl Ui, path: &Path, starred: bool) -> Result<Option<Action>> {
    let rows = rows(ui, path)?;
    if starred && rows.is_empty() && JUMP.with(|jump| jump.borrow().is_none()) {
        return Err("validation: herdr has no agents running; start one first".into());
    }
    let title = match ui.herdr_core() {
        true => "Focus which herdr agent, or do what in herdr's open window?",
        false => "Focus which herdr agent?",
    };
    let (names, mut actions): (Vec<_>, Vec<_>) = rows.into_iter().unzip();
    let picked = family_list(ui, starred.then_some(path), 10, title, names, None)?;
    Ok(picked.map(|i| actions.swap_remove(i)))
}

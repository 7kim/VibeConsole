//! v9 ticket 103: Orca's bots on the screens: picking one for an agent.

use super::*;
use crate::actions::Action;
use vibeconsole_core::session::agents::ORCA_ASKED;

/// What Orca said to `bot list` and to `worktree ps`; None: no answer.
type Said = (Option<String>, Option<String>);
/// Asks Orca for its bots and what they do. That may take seconds, as while a paired computer is
/// off (v9 ticket 190), so the session goes on meanwhile; None: stopped here.
pub(super) fn ask(ui: &mut impl Ui) -> Result<Option<Said>> {
    let Ok(program) = orca_ui_program() else {
        return Ok(Some((None, None)));
    };
    let mut said = [None, None];
    for (what, said) in [["bot", "list"], ["worktree", "ps"]].iter().zip(&mut said) {
        let start = ["timeout", "--kill-after=1", ORCA_ASKED, &program];
        let call = [&start[..], what, &["--json"]].concat();
        *said = match ui.run_tool("Asking Orca for its bots…", &call) {
            Ok(None) => return Ok(None),
            Ok(Some(ran)) if ran.code == Some(0) => Some(ran.out),
            Ok(Some(_)) => None,
            // It couldn't be started. An error of the session's own comes back at the next key.
            Err(_) => None,
        };
    }
    Ok(Some(said.into()))
}
/// v9 ticket 103: one of Orca's bots by name, for the agent being added or edited (`old`): its ID
/// and the program it runs. None: nothing picked, or why there was nothing to pick is on screen.
pub(super) fn choose(
    ui: &mut impl Ui,
    config: &mappings::Config,
    old: Option<&mappings::Agent>,
) -> Result<Option<(String, String)>> {
    let Some((list, ps)) = ask(ui)? else {
        return Ok(None);
    };
    let bots = match (list, ps) {
        (Some(list), Some(ps)) => vibeconsole_core::bots::read(&list, Some(&ps)),
        _ => None,
    };
    let Some(mut bots) = bots.map(|bots| bots.all) else {
        not_saved(ui, &format!("process: {ORCA_NO_ANSWER}"))?;
        return Ok(None);
    };
    // Orca lists paired computers' bots too, but not what they do, and leaves them out while that
    // computer is off: one of those would look deleted.
    let all = bots.len();
    bots.retain(|bot| bot.home.is_some());
    let left_out = match all - bots.len() {
        0 => String::new(),
        n => {
            format!("\nNot listed: {n} on another computer, or with the same name as another bot.")
        }
    };
    if bots.is_empty() {
        let none = &format!(
            "Orca has no bots on this computer; make one in Orca first. Nothing changed.{left_out}"
        );
        super::choose(ui, none, &strings(&["Back"]))?;
        return Ok(None);
    }
    let old = old.filter(|old| old.host.backend().bots);
    let user = |id: &str| {
        (config.agents.iter())
            .filter(|a| a.host.backend().bots && old.is_none_or(|old| old.name != a.name))
            .find(|a| a.session.as_deref() == Some(id))
            .map(|a| a.name.as_str())
    };
    let rows = bots.iter().map(|bot| {
        let used = user(&bot.id).map_or(String::new(), |name| format!(" · already agent {name}"));
        format!(
            "{} · {} · {}{used}",
            bot.name,
            bot.kind,
            bot.report.state.label()
        )
    });
    let rows = rows.collect::<Vec<_>>();
    let saved = old.and_then(|old| {
        bots.iter()
            .position(|b| Some(&b.id) == old.session.as_ref())
    });
    let title = format!(
        "Which Orca bot?\nIt is saved by its Orca ID, so a new name in Orca changes nothing.{left_out}"
    );
    let Some(picked) = choose_saved(ui, &title, rows, saved)? else {
        return Ok(None);
    };
    let bot = &bots[picked];
    if let Some(name) = user(&bot.id) {
        not_saved(
            ui,
            &format!("validation: {} is already agent {name}", bot.name),
        )?;
        return Ok(None);
    }
    Ok(Some((bot.id.clone(), bot.kind.clone())))
}
pub(super) const ANSWER: &str = "answer in its chat in Orca";
/// An effort or model line would only be a message in its chat.
pub(super) const NO_KNOB: &str = "is a bot; set its model and effort in Orca";
impl Terminal {
    /// v9 ticket 104: a bot's chat, in Orca's window.
    pub(super) fn go_to_bot(&mut self, row: &AgentRow) -> Result<()> {
        self.actions.submit(jump(&row.name), None)?;
        self.notice = format!("Opening {}'s chat in Orca.", row.name);
        Ok(())
    }
    /// A bot whose chat `action` opened has been attended to; one that didn't open stays finished.
    pub(super) fn went_to_bot(&mut self, action: &Action, ok: bool) {
        let mut bots = if ok { action.orca_jumps() } else { Vec::new() };
        bots.retain(|name| self.agents.is_bot(name));
        self.clear_finished(&bots);
    }
}
/// v9 ticket 104: opens the chat of the bot that agent `name` is.
pub(super) fn jump(name: &str) -> Action {
    Action::OrcaJump {
        agent: format!("@{name}"),
        folder: "/".into(),
        pane: None,
    }
}
/// Whether the agent is jumped to by its own name.
pub(super) fn named_jump(agent: &mappings::Agent) -> bool {
    let host = agent.host.backend();
    agent.session.is_some() && (host.workspaces || host.bots)
}
pub(super) fn jump_row(config: &mappings::Config, name: &str) -> String {
    match is(config, name) {
        true => format!("{name} (bot: its chat)"),
        false => format!("{name} (its chosen session)"),
    }
}
pub(super) fn is(config: &mappings::Config, name: &str) -> bool {
    (config.agents.iter()).any(|a| a.name == name && a.host.backend().bots)
}
/// `before`, with the bots Orca told of for the first time just now as they are: their state is no
/// news, so nothing is said and nothing rumbles for it.
pub(super) fn without_first(
    mut before: Vec<(String, AgentState)>,
    agents: &Agents,
) -> Vec<(String, AgentState)> {
    for (name, was) in &mut before {
        if agents.bots_first.contains(name)
            && let Some((.., now)) = agents.states.iter().find(|a| a.0 == *name)
        {
            *was = *now;
        }
    }
    before
}

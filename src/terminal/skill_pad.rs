//! v9 ticket 99: the pad or button a new skill's prompt goes on, picked in the skill's preview
//! and saved with it.

use super::*;
use crate::actions::Action;
use mappings::{Context, Input};

pub(super) struct SkillPad {
    mapping: Mapping,
    /// The control's saved assignment, which the user agreed to replace.
    replaces: Option<Mapping>,
    name: String,
}
impl SkillPad {
    /// What the preview says of it.
    pub(super) fn words(&self) -> String {
        let action = self.mapping.action_label();
        let replaces = (self.replaces.as_ref())
            .map(|old| format!(" It replaces {}.", old.action_label()))
            .unwrap_or_default();
        let held = match self.mapping.risky {
            true => ", after a one-second hold",
            false => "",
        };
        format!("{}: {action}{held}.{replaces}", self.name)
    }
    /// The assignment into the saved config; refused when the control changed since the yes.
    pub(super) fn save(&self, path: &Path) -> Result<()> {
        let mut current = mappings::load(path).map_err(stage(Stage::FileIo))?;
        let (control, context) = (self.mapping.control, self.mapping.context);
        if assigned(&current, control, context) != self.replaces.as_ref() {
            return Err(format!(
                "validation: {} was changed meanwhile; pick it again",
                self.name
            )
            .into());
        }
        let mapping = Some(self.mapping.clone());
        commit(path, &mut current, control, context, mapping, None)
            .map_err(stage(Stage::ConfigSave))
    }
}
fn assigned(current: &[Mapping], control: Control, context: Context) -> Option<&Mapping> {
    (current.iter()).find(|m| m.context == context && m.control == control)
}

/// The skill and its prompt to read, with the pad it goes on; Save writes them together. A failed
/// save is told and leaves the preview as it was.
pub(super) fn preview_and_save(
    ui: &mut impl Ui,
    path: &Path,
    home: &Path,
    programs: &OsString,
    skill: &crate::skills::Skill,
) -> Result<()> {
    let agent = mappings::load_config(path)?.look.default_agent;
    let commands = skill.commands(programs);
    let mut pad = None::<SkillPad>;
    let saved = loop {
        // The pad first: a long skill cuts the end of the preview.
        let on = (pad.as_ref()).map_or_else(String::new, |pad| format!("{}\n\n", pad.words()));
        let title = format!(
            "{on}{agent} wrote this. {}\n\n{}",
            sent_skill(AskKind::CreateSkill),
            skill.review()
        );
        let every = title.lines().map(str::to_owned).collect::<Vec<_>>();
        let what = if pad.is_some() { "Save both" } else { "Save" };
        let save = match commands.len() {
            0 => what.to_owned(),
            n => format!("{what} (asks about its {n} shell commands first)"),
        };
        let mut rows = vec!["Cancel".to_owned(), save];
        rows.extend(match pad {
            Some(_) => strings(&["Pick another pad or button", "Leave it off the pad"]),
            None => strings(&["Put it on a pad or button too"]),
        });
        match question_listing(
            ui,
            &title,
            "See the whole skill",
            &every,
            every.len(),
            &rows,
        )? {
            Some(1) => {
                if !keep_commands(ui, &commands)? {
                    return Ok(());
                }
                let with = || pad.as_ref().map_or(Ok(()), |pad| pad.save(path));
                match skill.save(path, home, with) {
                    Ok(saved) => break saved,
                    Err(error) => not_saved(ui, &error)?, // the skill stays in the preview
                }
            }
            // Refused or backed out: the skill stays in the preview, on the pad it had.
            Some(2) => match pick_skill_pad(ui, path, &skill.name) {
                Ok(picked) => pad = picked.or(pad),
                Err(error) => not_saved(ui, &error)?,
            },
            Some(3) => pad = None,
            _ => return Ok(()),
        }
    };
    match pad {
        Some(pad) => {
            let applied = ui.applied();
            let saved = format!("{saved}\n{}", pad.words());
            choose(ui, &saved, &strings(&["Back"]))?;
            applied.map_err(stage(Stage::ControllerIo))
        }
        None => choose(ui, &saved, &strings(&["Back"])).map(drop),
    }
}
/// Learns a pad, key or button, shows what it does now and asks before it is replaced, then
/// asks where prompt `file` goes. Nothing is saved here. None: backed out.
pub(super) fn pick_skill_pad(
    ui: &mut impl Ui,
    path: &Path,
    file: &str,
) -> Result<Option<SkillPad>> {
    let current = mappings::load(path).map_err(stage(Stage::FileIo))?;
    let Some(target) = learn_target(ui, 0, &current, None)? else {
        return Ok(None);
    };
    let (control, context) = (target.control, target.context);
    let input = match &target.motion {
        Some((_, input, _)) => *input,
        None if target.page == 1 => Input::Piano,
        None => Input::Pad,
    };
    let replaces = assigned(&current, control, context).cloned();
    let program = ui.program();
    let name = match &replaces {
        Some(old) => old.name(program.as_ref()),
        None => mappings::control_name(control, None, context, program.as_ref()),
    };
    if !input.press() {
        return Err(format!(
            "validation: {name} can't send a prompt; pick a pad, a key or a button"
        )
        .into());
    }
    if replaces.as_ref().is_some_and(|old| old.input != input) {
        return Err(format!(
            "validation: {name} is saved as another kind of control (pad or piano key); remove that assignment first, or select its program on the Akai"
        )
        .into());
    }
    if input == Input::Piano
        && let Some(refused) = piano_refusal(path, &current, context)?
    {
        return Err(refused.into());
    }
    let layers = ui.layer_buttons();
    let built_in = || match context {
        Context::Answer => (crate::gamepad::answer_defaults().into_iter())
            .find(|d| d.control == control)
            .map(|d| d.action_label()),
        _ => builtin_default(None, context, control, &layers)
            .map(|d| d.action_label())
            .or_else(|| {
                guide_restore(path, None, context, control)
                    .map(|_| "D-pad cycles profiles, hold locks".into())
            }),
    };
    let now = match &replaces {
        Some(old) => Some(old.action_label()),
        None => built_in().map(|what| format!("{what} (default)")),
    };
    if let Some(now) = now {
        let title = format!(
            "{name} does {now} now.\nReplace it? Nothing changes until you save the skill."
        );
        if question(ui, &title, &strings(&["Cancel", "Replace"]))? != Some(1) {
            return Ok(None);
        }
    }
    let label = match (&target.motion, &replaces) {
        (Some((_, _, label)), _) => label.clone(),
        (None, Some(old)) => old.label.clone(),
        (None, None) if input == Input::Piano => {
            format!("Piano channel {} note {}", control.channel, control.id)
        }
        (None, None) => match ui.label(control, &current)? {
            Some(label) => label,
            None => return Ok(None),
        },
    };
    let Some((target, enter)) = prompt_target(ui, path, None, ui.asking().as_deref())? else {
        return Ok(None);
    };
    let action = Action::Prompt {
        file: file.into(),
        target,
        enter,
    };
    let mut mapping =
        Mapping::new_action(control, input, action).map_err(stage(Stage::Validation))?;
    (mapping.context, mapping.label) = (context, label);
    // A control that waits for a one-second hold keeps waiting.
    mapping.risky |= replaces.as_ref().is_some_and(|old| old.risky);
    (mapping.validate())
        .and_then(|()| mappings::check_layer_tap(&mapping, &layers))
        .map_err(stage(Stage::Validation))?;
    // What the whole config refuses is said now, not at the save.
    let mut config = mappings::load_config(path).map_err(stage(Stage::FileIo))?;
    (config.mappings).retain(|m| m.context != context || m.control != control);
    config.mappings.push(mapping.clone());
    config.validate().map_err(stage(Stage::Validation))?;
    Ok(Some(SkillPad {
        mapping,
        replaces,
        name,
    }))
}

//! Edit › Change mapped input: an assignment moves to another control of any kind.

use super::*;
use mappings::{Behavior, Context, Input};

/// How an assignment fires on its new control: the action stays, and a shortcut fires the way
/// that kind of control does (a knob pulses, a joystick holds, a layer button taps).
fn fitted(mut mapping: Mapping, control: Control, input: Input, layers: &[u8]) -> Mapping {
    mapping.input = match (mapping.input, input) {
        // A knob assignment keeps its step on another knob of the same kind.
        (previous @ Input::Knob { .. }, Input::Knob { .. })
        | (previous @ Input::RelativeKnob { .. }, Input::RelativeKnob { .. }) => previous,
        (_, input) => input,
    };
    if mapping.action == crate::actions::Action::Shortcut {
        mapping.behavior = match (input, mapping.behavior) {
            _ if crate::gamepad::is_layer_key(control, layers) => Behavior::Tap,
            (Input::Knob { .. } | Input::RelativeKnob { .. }, _) => Behavior::Pulse,
            (Input::Joystick { .. }, _) => Behavior::Hold,
            (_, Behavior::Pulse) => Behavior::Tap,
            (_, behavior) => behavior,
        };
    }
    mapping.control = control;
    mapping
}

/// A move or swap saves both controls together, then releases held keys and reloads the
/// assignments before the next press. An action the new control can't do is changed here
/// (v9 ticket 10). True: the user chose Save and finish.
pub(super) fn change_input(
    ui: &mut impl Ui,
    path: &Path,
    current: &mut Vec<Mapping>,
    profile: Option<&str>,
    from: Control,
    from_context: Context,
) -> Result<bool> {
    let layer_buttons = ui.layer_buttons();
    let saved = |control, context| {
        current
            .iter()
            .find(|m| m.context == context && m.control == control)
    };
    let from_default = builtin_default(profile, from_context, from, &layer_buttons);
    let Some(original) = saved(from, from_context)
        .cloned()
        .or_else(|| from_default.clone())
    else {
        return Err("validation: that assignment is gone; reopen Edit saved assignment".into());
    };
    let page = match original.input {
        Input::Piano => 1,
        Input::Knob { .. } | Input::RelativeKnob { .. } | Input::Pedal => 2,
        Input::Joystick { .. } => 3,
        Input::Pad if from.message == crate::Message::Button => 4,
        Input::Pad => 0,
    };
    let Some(target) = learn_target(ui, page, current, profile)? else {
        return Ok(false);
    };
    let (to, to_context) = (target.control, target.context);
    let program = ui.program();
    let name = |control, context| {
        saved(control, context)
            .map(|m| m.name(program.as_ref()))
            .unwrap_or_else(|| mappings::control_name(control, None, context, program.as_ref()))
    };
    let (from_name, to_name) = (name(from, from_context), name(to, to_context));
    if (to, to_context) == (from, from_context) {
        return Err(format!("validation: the assignment is on {to_name} already").into());
    }
    let input = match &target.motion {
        Some((_, input, _)) => *input,
        None if target.page == 1 => Input::Piano,
        None => Input::Pad,
    };
    // Its program's feedback refuses piano keys whatever the action, so no Change action.
    let piano = |context, input, what: &str, name: &str| -> Result<()> {
        if input == Input::Piano
            && let Some(refused) = piano_refusal(path, current, context)?
        {
            return Err(format!("{refused} Cannot move {what} to {name}.").into());
        }
        Ok(())
    };

    let move_to = |mapping: Mapping,
                   (control, context, input): (Control, Context, Input),
                   name: &str,
                   label: String|
     -> Result<Mapping> {
        let what = mapping.action_label();
        if !families(input).contains(&action_family(&mapping)) {
            return Err(format!(
                "validation: {what} can't go on {name}: that kind of control takes other actions"
            )
            .into());
        }
        if mapping.risky && !input.press() {
            return Err(format!("validation: {what} fires after a one-second hold; only a pad, key or button can be held, not {name}").into());
        }
        let mut mapping = fitted(mapping, control, input, &layer_buttons);
        mapping.context = context;
        mapping.label = label;
        // Pad lights only where a shortcut pad can show them (as a new assignment).
        if mapping.action != crate::actions::Action::Shortcut
            || input != Input::Pad
            || context.slot().is_none()
            || profile.is_some()
        {
            mapping.feedback = crate::feedback::Feedback::default();
        }
        name_windows(&mut mapping, program.as_ref());
        mapping
            .validate()
            .and_then(|()| mappings::check_layer_tap(&mapping, &layer_buttons))
            .map_err(|error| format!("validation: {what} can't go on {name}: {error}"))?;
        Ok(mapping)
    };

    let occupied = saved(to, to_context)
        .cloned()
        .map(|m| (m, false))
        .or_else(|| builtin_default(profile, to_context, to, &layer_buttons).map(|m| (m, true)));
    let now = occupied.as_ref().map(|(other, default)| {
        let suffix = if *default { " (default)" } else { "" };
        format!("{to_name} does {}{suffix} now.", other.action_label())
    });
    // A move off a built-in default must leave silence in its old slot.
    let emptied = || -> Result<Option<Mapping>> {
        (from_default.is_some())
            .then(|| {
                Mapping::new_action(from, Input::Pad, crate::actions::Action::Nothing)
                    .map(|mut silent| {
                        silent.context = from_context;
                        silent
                    })
                    .map_err(stage(Stage::Validation))
            })
            .transpose()
    };
    let what = original.action_label();
    piano(to_context, input, &what, &to_name)?;
    // Before a label is asked for: the control's own stands in.
    if let Err(refused) = move_to(
        original.clone(),
        (to, to_context, input),
        &to_name,
        to.label(),
    ) {
        let takes = families(input)
            .into_iter()
            .map(|f| FAMILIES[f].split(" (").next().unwrap_or_default())
            .collect::<Vec<_>>()
            .join(", ");
        let now = now.map_or_else(String::new, |now| format!("\n{now} A save replaces it."));
        let title = format!(
            "{refused}\n{to_name} takes: {takes}.{now}\nChange action picks one for it, and saving empties {from_name}."
        );
        if question(ui, &title, &strings(&["Cancel", "Change action"]))? != Some(1) {
            return Ok(false);
        }
        let motion = target.motion.as_ref().map(|(_, _, label)| label.as_str());
        let at = (to, to_context, input);
        let Some((mapping, finish)) =
            another_action(ui, path, current, profile, at, &to_name, motion)?
        else {
            return Ok(false);
        };
        let changes = vec![
            (from, from_context, emptied()?),
            (to, to_context, Some(mapping)),
        ];
        let actions = changes
            .iter()
            .filter_map(|(_, _, m)| Some(&m.as_ref()?.action));
        let written = match t3::write_keys(ui, actions) {
            Ok(written) => written,
            Err(error) => {
                not_saved(ui, &error)?;
                return Ok(false);
            }
        };
        commit_all(path, current, changes, profile)
            .map_err(stage(Stage::FileIo))
            .map_err(|e| t3::put_back(ui, written, e))?;
        ui.applied().map_err(stage(Stage::ControllerIo))?;
        return Ok(finish);
    }

    let to_label = match (&target.motion, &occupied) {
        (Some((_, _, label)), _) => label.clone(),
        (None, Some((old, _))) => old.label.clone(),
        (None, None) if input == Input::Piano => {
            format!("Piano channel {} note {}", to.channel, to.id)
        }
        (None, None) => match ui.label(to, current)? {
            Some(label) => label,
            None => return Ok(false),
        },
    };
    let (from_input, from_label) = (original.input, original.label.clone());
    let held = original.behavior.clone();
    let moved = move_to(original, (to, to_context, input), &to_name, to_label)?;
    let fires = match &moved.behavior {
        behavior if *behavior == held => "",
        Behavior::Pulse => " (one pulse per step there)",
        Behavior::Tap => " (one tap per press there)",
        _ => " (held while it is held there)",
    };
    let summary = format!("{from_name} → {to_name}: {what}{fires}");
    // v7.8 ticket 56: the reverse move is checked before asking; when it can't be made the
    // question says why and offers no Swap.
    let reverse = occupied.map(|(other, _)| {
        piano(from_context, from_input, &other.action_label(), &from_name)?;
        move_to(
            other,
            (from, from_context, from_input),
            &from_name,
            from_label,
        )
    });
    let choice = match (&now, &reverse) {
        (Some(now), Some(reverse)) => {
            let (swap, options) = match reverse {
                Ok(_) => (
                    format!("Swap moves it to {from_name}."),
                    strings(&["Cancel", "Replace", "Swap"]),
                ),
                Err(error) => (
                    format!("Swap isn't available: {error}"),
                    strings(&["Cancel", "Replace"]),
                ),
            };
            question(ui, &format!("{summary}\n{now} {swap}"), &options)?
        }
        _ => question(ui, &summary, &strings(&["Cancel", "Move"]))?,
    };
    let left = match (choice, reverse) {
        (Some(2), Some(reverse)) => Some(reverse?),
        (Some(1), _) => emptied()?,
        _ => return Ok(false),
    };
    commit_all(
        path,
        current,
        vec![(from, from_context, left), (to, to_context, Some(moved))],
        profile,
    )
    .map_err(stage(Stage::FileIo))?;
    ui.applied().map_err(stage(Stage::ControllerIo))?;
    Ok(false)
}

/// The new control's own action, picked and reviewed as in Configure. None: backed out.
fn another_action(
    ui: &mut impl Ui,
    path: &Path,
    current: &[Mapping],
    profile: Option<&str>,
    (to, context, input): (Control, Context, Input),
    name: &str,
    motion: Option<&str>,
) -> Result<Option<(Mapping, bool)>> {
    let offered = families(input);
    let rows = offered
        .iter()
        .map(|f| (FAMILIES[*f].to_string(), family_star(*f)))
        .collect::<Vec<_>>();
    let mut at = None;
    loop {
        JUMP.with(|j| j.borrow_mut().take()); // a jump never outlives its choice
        t3::forget_accepted();
        let title = format!("Action family for {name}");
        at = choose_starred(ui, path, &title, &rows, at, None)?;
        let Some(family) = at.map(|row| offered[row]) else {
            return Ok(None);
        };
        let mut mapping = match assignment_action(ui, path, to, input, family, None) {
            Ok(Some(mapping)) => mapping,
            Ok(None) => continue,
            Err(error) if error.to_string().starts_with("validation: ") => {
                not_saved(ui, &error)?;
                continue;
            }
            Err(error) => return Err(error),
        };
        (mapping.context, mapping.input) = (context, input);
        let reviewed =
            review_assignment(ui, path, current, mapping, None, motion, family, profile)?;
        let Some((mapping, _)) = &reviewed else {
            continue;
        };
        match mappings::check_layer_tap(mapping, &ui.layer_buttons()) {
            Ok(()) => return Ok(reviewed),
            Err(error) => not_saved(ui, &error)?,
        }
    }
}

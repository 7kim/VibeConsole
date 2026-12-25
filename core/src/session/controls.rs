//! The controls as 1 Live shows them: the status pads, the toggles and the controller map.

use super::pages::{ControllerMap, Live, Pages, layer_label};
use crate::Control;
use crate::keyboard::Keyboard;
use crate::mappings::{self, Mapping};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// What a status pad's last press did: sent until the worker answers, then done or failed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Phase {
    Sent,
    Done,
    Failed,
}
/// v9 ticket 05: whether a status pad's action runs: `Ok(None)` can't be known, `Err` the
/// probe failed, and why.
pub type Sample = std::result::Result<Option<bool>, String>;
/// A failed press stays failed until the next press; otherwise the derived state wins, so a
/// stopped process or killed server never shows a stale "running".
/// v9 ticket 05: `sample` None is no sample yet (checking), never unavailable.
pub fn status_word(phase: Option<Phase>, sample: Option<&Sample>) -> String {
    match (phase, sample) {
        (Some(Phase::Failed), _) => "failed".into(),
        (_, Some(Ok(Some(true)))) => "running".into(),
        (Some(Phase::Sent), _) => "sent".into(),
        (_, None) => "checking".into(),
        (_, Some(Err(why))) => format!("check failed: {why}"),
        (_, Some(Ok(None))) => "unavailable".into(),
        _ => "stopped".into(),
    }
}

/// What a session's controls do now, borrowed from it.
pub struct Controls<'a> {
    /// The mappings that run, the Xbox controller's left out.
    pub akai: &'a [Mapping],
    /// The Xbox layout's status buttons on the current layer and profile.
    pub xbox_status: &'a [Mapping],
    pub phases: &'a BTreeMap<Control, Phase>,
    /// Each status control's last sample, with the action it was taken for.
    pub probed: &'a BTreeMap<Control, (crate::actions::Action, Sample)>,
    /// The control pressed last, and when.
    pub pressed: Option<(Control, Instant)>,
    /// None while nothing can be sent.
    pub keyboard: Option<&'a Keyboard>,
    /// The Akai's verified program.
    pub program: Option<(mappings::Context, crate::feedback::Payload)>,
    pub context: mappings::Context,
    /// The profile in use; None is Default.
    pub profile: Option<&'a str>,
    pub xbox_program: u8,
    pub layer: u8,
    /// The layer button held, if one is.
    pub held_layer: Option<Control>,
    pub last_xbox: bool,
    pub now: Instant,
}
impl Controls<'_> {
    pub fn name(&self, control: Control) -> String {
        let program = self.program.as_ref();
        match self.akai.iter().find(|m| m.control == control) {
            Some(mapping) => mapping.name(program),
            None => mappings::control_name(control, None, self.context, program),
        }
    }
    /// Status pads: the open program's, then the Xbox buttons' on the current layer (v7
    /// ticket 54). A command an Xbox button started keeps its line if the controller goes.
    pub fn status_mappings(&self) -> impl Iterator<Item = &Mapping> {
        (self.akai.iter())
            .chain(self.xbox_status)
            .filter(|m| m.status)
    }
    /// Whether toggle `m` is on.
    fn on(&self, m: &Mapping) -> bool {
        self.keyboard.is_some_and(|k| k.active(m.control))
    }
    /// v9 ticket 05: the last sample of `m`'s own action; None until one lands.
    fn sample(&self, m: &Mapping) -> Option<&Sample> {
        (self.probed.get(&m.control))
            .filter(|(action, _)| *action == m.action)
            .map(|(_, sample)| sample)
    }
    /// v7.7 ticket 151: `<control> · <what it does> · <state>` per status pad, in plain
    /// words; the one pressed in the last second starts `◆ ` and ends `← pressed`.
    pub fn status_lines(&self) -> Vec<String> {
        self.status_mappings()
            .map(|m| {
                let word = status_word(self.phases.get(&m.control).copied(), self.sample(m));
                let line = format!("{} · {} · {word}", self.name(m.control), m.action_label());
                let lit = self.pressed.is_some_and(|(control, at)| {
                    control == m.control && self.now.duration_since(at) < Duration::from_secs(1)
                });
                if lit {
                    format!("◆ {line}  ← pressed")
                } else {
                    format!("  {line}")
                }
            })
            .collect()
    }
    /// Xbox layer `layer_n`: saved buttons over the defaults, the profile in use on top.
    pub fn xbox_layer_in(&self, config: &mappings::Config, layer_n: u8) -> Vec<Mapping> {
        let mut layer = crate::gamepad::layer_in(&config.mappings, self.xbox_program, layer_n);
        // Layer keys only tap when explicitly assigned, including if their button
        // normally ships with a default action.
        layer.retain(|m| {
            !crate::gamepad::is_layer_key(m.control, &config.tuning.layers)
                || mappings::default_on(config, m.context, m.control).is_some()
        });
        let profile = self.profile.and_then(|name| config.profile(name));
        let context = mappings::Context::xbox(self.xbox_program, layer_n);
        mappings::overlay(&layer, profile, context)
    }
    /// The controller map's rows, as pressed, running and switched on now.
    pub fn map_rows(&self, config: &mappings::Config, pages: &Pages, width: usize) -> Vec<String> {
        let mark = |m: &Mapping| {
            if self.pressed.is_some_and(|(control, at)| {
                control == m.control && self.now.duration_since(at) < Duration::from_secs(1)
            }) {
                '◆'
            } else if matches!(self.sample(m), Some(Ok(Some(true)))) {
                '▶'
            } else if m.behavior == mappings::Behavior::Toggle && self.on(m) {
                '●'
            } else {
                ' '
            }
        };
        ControllerMap {
            akai: self.akai,
            pads: (self.program.as_ref())
                .filter(|(slot, _)| *slot == self.context)
                .map(|(_, payload)| mappings::pad_controls(payload)),
            xbox: &self.xbox_layer_in(config, pages.map_layer),
            bank_b: pages.map_bank_b,
            shown_layer: pages.map_layer,
            held_layer: self.held_layer,
            last_xbox: self.last_xbox,
            mark: &mark,
        }
        .rows(config, width)
    }
    /// What 1 Live shows of them. `focus_unknown`: only a terminal can tell.
    pub fn live(&self, pages: &Pages, width: usize, focus_unknown: bool) -> Live {
        let toggles = (self.akai.iter())
            .filter(|m| m.behavior == mappings::Behavior::Toggle)
            .map(|m| {
                let on = self.on(m);
                (self.name(m.control), m.action_label(), on)
            });
        Live {
            pads: self.status_lines(),
            toggles: toggles.collect(),
            map: (pages.view.as_ref())
                .map(|config| self.map_rows(config, pages, width))
                .unwrap_or_default(),
            // v7.9 ticket 60: the layer in use, from the session's own held layer button.
            layer: match self.held_layer {
                Some(key) => format!("Layer {} ({} held)", self.layer, layer_label(key.id)),
                None => "Layer 1".into(),
            },
            focus_unknown,
        }
    }
}

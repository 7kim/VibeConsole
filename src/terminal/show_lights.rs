//! The lights beside the Akai's (`session::lights`), shown for this session's moment.

use super::*;
use vibeconsole_core::session::lights::Scene;

/// The moment as the lights need it. A macro, not a method: the lights are borrowed too.
macro_rules! scene {
    ($ui:ident) => {
        Scene {
            running: $ui.output.is_some() && !$ui.modes.suspended(),
            agents: &$ui.agents.states,
            now: $ui.clock.now(),
        }
    };
}

/// v9 ticket 206: the row in Status light patterns that turns held keys on the lights on or off.
pub(super) fn held_row(on: bool) -> String {
    let on = if on { "On" } else { "Off" };
    format!("Show held keys on the lights: {on}")
}

/// Tests never start the real logirgb (they put a fake one in `lights.mouse`) or look at the
/// keyboards connected here.
#[cfg(test)]
pub(super) fn for_tests() -> Lights {
    let mut lights = Lights::new(|| Box::new(|_: &[&str]| Err("logirgb: not run in tests".into())));
    lights.razer = PathBuf::new();
    lights
}

impl Terminal {
    /// Every light but the Akai's, as of now.
    pub(super) fn show_lights(&mut self) {
        let down = (self.output.as_ref())
            .map(|output| output.keyboard.held_keys().collect::<Vec<_>>())
            .unwrap_or_default();
        self.lights.note_held(down, self.clock.now());
        self.show_button_light();
        self.show_lock_light();
        self.show_rgb();
    }
    pub(super) fn show_button_light(&mut self) {
        let ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        self.show_button_light_at(ms);
    }
    pub(super) fn show_button_light_at(&mut self, ms: u64) {
        (self.lights).show_button_at(ms, &scene!(self), &mut self.notice);
    }
    pub(super) fn show_lock_light(&mut self) {
        self.lights.show_lock(&scene!(self), &mut self.notice);
    }
    pub(super) fn show_rgb(&mut self) {
        self.show_rgb_at(Instant::now());
    }
    pub(super) fn show_rgb_at(&mut self, now: Instant) {
        if (self.lights).show_rgb_at(now, &scene!(self), &mut self.notice) {
            self.pages.refresh_speaker_problem(&self.lights);
        }
    }
}

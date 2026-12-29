//! v9 ticket 12 (refactor step 7): the one way to change what the session is doing
//! ([`RunMode`]), [`Terminal::transition`]: held keys released, risky holds cancelled, queued
//! MIDI dropped, owned feedback restored, then the new mode. What to resume to and why it's
//! paused stay on [`Modes`]: a pause inside Configure leaves its menu open.

use super::{
    AnswerTarget, Event, Key, ModeCause, Page, PauseCause, Released, RunMode, Screen, Terminal,
    configure, mappings,
};
use crate::{Result, mappings::Mapping, runtime::MODE_LINE};
use std::path::Path;

impl Terminal {
    /// What the session is doing now.
    pub(super) fn mode(&self) -> RunMode {
        self.modes.mode(self.speed.is_some())
    }
    /// The one gate every change of mode goes through. Every step runs even after one fails, so held keys are
    /// always let go and owned feedback restored; the first error is returned. Output stays
    /// suspended until the new mode resumes it.
    pub(super) fn transition(&mut self, to: RunMode, why: ModeCause) -> Result<()> {
        let was = self.mode();
        let waiting = self.modes.because(why);
        let held = |ui: &Self| ui.output.as_ref().map_or(0, |o| o.keyboard.held());
        let before = held(self);
        let same = to == was;
        let (gone, result) = self.halt();
        self.journal_waiting(was, waiting); // only once the held keys are up
        self.modes.released += before.saturating_sub(held(self));
        self.drain_midi();
        if same {
            return result; // the tick journals what it let go
        }
        if self.modes.enter(&to, gone, result.is_ok()) {
            self.journal_mode();
        }
        result
    }
    /// The gate alone: the mode stays.
    pub(super) fn suspend(&mut self, why: ModeCause) -> Result<()> {
        self.transition(self.mode(), why)
    }
    /// v9 ticket 125: `why` is the next line's cause.
    pub(super) fn because(&mut self, why: ModeCause) {
        let waiting = self.modes.because(why);
        self.journal_waiting(self.mode(), waiting);
    }
    /// A program or device change replaced before its line is written gets it now.
    fn journal_waiting(&mut self, mode: RunMode, waiting: Option<ModeCause>) {
        if waiting.is_some() {
            self.journal_change(mode, waiting);
        }
    }
    /// The run is wanted from here on.
    pub(super) fn wants_run(&mut self, why: ModeCause) {
        self.because(why);
        self.modes.want_run();
    }
    /// v7.7 ticket 204: every pause names its cause, kept for the screen, the journal line
    /// (ticket 203) and the run state (ticket 224).
    pub(super) fn pause(&mut self, cause: PauseCause) -> Result<()> {
        self.transition(RunMode::Paused { cause: Some(cause) }, ModeCause::Paused)
    }
    /// One turn of a Learn page while the Akai's program changed: a control learned now could
    /// be saved for the old one, so it's dropped. False: Esc.
    pub(super) fn program_wait(&mut self) -> Result<bool> {
        self.draw("The Akai's program changed; detecting it. Esc cancels.")?;
        self.last_press = None;
        if self.capture.is_some() {
            self.capture = Some(Vec::new());
        }
        Ok(self.key()? != Some(Key::Escape))
    }
    /// wispr-flow ticket 11: the keyboard still has the Dictation app's keys from before
    /// another process changed it. A transition: this press drives neither app, the next
    /// one the app selected now. Queued MIDI behind that press is dropped too.
    pub(super) fn stale_hold_to_talk(&mut self, event: &Event) -> Result<bool> {
        let Event::Press(pad) = event else {
            return Ok(false);
        };
        if self.output.is_none()
            || !self.modes.wanted_run()
            || self.modes.suspended()
            || !(self.fired(*pad)?).is_some_and(|m| m.action == crate::actions::Action::HoldToTalk)
            || !self.talk_keys_stale(*pad)
        {
            return Ok(false);
        }
        self.reload_keyboard()?;
        self.notice = format!(
            "{}: Hold to talk: the Dictation app changed; press again",
            self.name(*pad)
        );
        Ok(true)
    }
    /// Queued MIDI and unread Xbox presses are dropped: nothing queued before this fires.
    pub(super) fn drop_queued_input(&mut self) {
        self.drain_midi();
        if let Some(pad) = &mut self.gamepad {
            pad.drop_queued();
        }
    }
    /// Queued MIDI is read and dropped: held pads stay tracked, nothing fires or replays.
    pub(super) fn drain_midi(&mut self) {
        for _ in 0..1024 {
            let message = match self.next_midi() {
                Ok(None) => return,
                Ok(Some(message)) if message[0] & 0xf0 != 0xc0 => message,
                kept => {
                    self.kept_midi = Some(kept.map(Option::unwrap_or_default));
                    return;
                }
            };
            self.modes.drained += 1;
            if let Some(event) = self.note_event(message)
                && let Some(output) = &mut self.output
            {
                // Paused, it only tracks what is down. Running, a dropped press is never
                // seen, but a queued note-off still clears `down` so the next press fires.
                let release = matches!(
                    event,
                    crate::Event::Release(..) | crate::Event::UnmatchedRelease(_)
                );
                if self.modes.suspended() || release {
                    let _ = output.observe(event);
                }
            }
        }
    }
    /// Detection's drain: queued MIDI is dropped, and a note-off is still observed so a pad
    /// let go after a kept Program Change is not left down. Uses `next_midi` so that kept
    /// Program Change is read too, then the messages that followed it.
    pub(super) fn discard_detection_midi(&mut self) -> Result<()> {
        if self.input.is_none() {
            return Ok(());
        }
        for _ in 0..1024 {
            let Some(message) = self.next_midi()? else {
                return Ok(());
            };
            if let Some(event) = self.note_event(message)
                && let Some(output) = &mut self.output
            {
                let _ = output.observe(event);
            }
        }
        if self.next_midi()?.is_some() {
            return Err(
                "validation: continuous MIDI input during detection; stop controls and retry"
                    .into(),
            );
        }
        Ok(())
    }
    /// Load stored program `slot` into RAM. Tests may stub this so `/prog-select` never writes.
    pub(super) fn load_selected_program(&mut self, slot: u8) -> Result<crate::feedback::Payload> {
        #[cfg(test)]
        if let Some(snapshot) = self.script.as_ref().and_then(|play| play.select_snapshot) {
            if let Some(play) = &self.script
                && let Some(midi) = &play.select_midi
            {
                for &message in &play.select_during {
                    midi.send(message);
                }
            }
            return Ok(snapshot);
        }
        let input = self
            .input
            .as_mut()
            .ok_or("MIDI input: disconnected during program selection")?;
        crate::feedback::select(input, slot)
    }
    /// `/prog-select`'s drain: queued MIDI is dropped, and a note-off is still observed so a pad
    /// let go while the stored program was loaded is not left down. A Program Change is kept
    /// for the next tick. A MIDI read error still fails the select.
    pub(super) fn discard_select_midi(&mut self) -> Result<()> {
        if self.input.is_none() {
            return Err("MIDI input: disconnected during program selection".into());
        }
        for _ in 0..1024 {
            let Some(message) = self.next_midi()? else {
                return Ok(());
            };
            if message[0] & 0xf0 == 0xc0 {
                self.kept_midi = Some(Ok(message));
                return Ok(());
            }
            if let Some(event) = self.note_event(message)
                && let Some(output) = &mut self.output
            {
                let release = matches!(
                    event,
                    crate::Event::Release(..) | crate::Event::UnmatchedRelease(_)
                );
                if release {
                    let _ = output.observe(event);
                }
            }
        }
        if self.next_midi()?.is_some() {
            return Err(
                "validation: continuous MIDI input during selection; stop input and select again"
                    .into(),
            );
        }
        Ok(())
    }
    /// The next MIDI message, one a transition kept first.
    pub(super) fn next_midi(&mut self) -> Result<Option<[u8; 3]>> {
        match (&self.input, self.kept_midi.take()) {
            (None, _) => Ok(None),
            (_, Some(kept)) => kept.map(Some),
            (Some(input), None) => input.next(),
        }
    }
    /// v9 ticket 12 (v7.10 enhancement 24): one journal line for each change of mode, and for
    /// a gate that let something go in the same one, with why (ticket 125: also for a program
    /// or device change that did neither). `doctor` shows the last 20.
    pub(super) fn journal_mode(&mut self) {
        let why = self.modes.take_why();
        self.journal_change(self.mode(), why);
    }
    fn journal_change(&mut self, to: RunMode, why: Option<ModeCause>) {
        if let Some(change) = self.modes.change(to, why) {
            self.journal_always(&format!("{MODE_LINE}{change}"));
        }
    }
    /// To the journal from the login service too, which logs its status on its own.
    pub(super) fn journal_always(&mut self, line: &str) {
        #[cfg(test)]
        if let Some(play) = &mut self.script {
            play.modes.push(line.into());
        }
        #[cfg(not(test))]
        crate::runtime::journal(line);
    }

    /// Everything a transition lets go or puts back.
    fn halt(&mut self) -> (Released, Result<()>) {
        self.enter_hold.cancel(); // v9 ticket 24
        self.password_cancelled();
        self.passwords.close(); // v9 ticket 01: the next one asks for the PIN again
        self.answer = None; // v7.9 ticket 36: a pause or any suspend leaves answer mode
        self.refuse_control_socket("session paused");
        // v7.7 ticket 211: a transition ends Test the lights; the lights rest below.
        self.lights.stop_test();
        self.guide.cancel();
        self.taps.cancel();
        self.button_combos.cancel_at(self.clock.now());
        self.layer_tap_press = None;
        self.program_keys.cancel();
        self.lights.rest();
        self.holds.clear();
        if let Some(pad) = &mut self.gamepad {
            pad.stop_rumble();
            pad.drop_queued();
        }
        self.motion.pause(); // v7.9 ticket 329: Resume keeps each knob's sent level
        // Every step runs even after one fails, so owned feedback is always restored; the
        // first error is returned.
        let (gone, mut first) = self.modes.let_go(&mut self.output);
        self.cancel_dictation(); // v7.9 ticket 106: after the held keys are let go
        self.button_devices.clear();
        self.button_scan_at = None;
        self.picked.borrow_mut().let_go(); // the desktop gets the picked keys back
        self.catch_at = None;
        self.cancel_actions();
        let settings = match self.resolver.as_mut().map(|r| r.clear()) {
            Some(Ok(settings)) => settings,
            Some(Err(error)) => {
                first = first.and(Err(error));
                None
            }
            None => None,
        };
        if let (Some(controller), Some(settings)) = (&mut self.controller, settings) {
            first = first.and(controller.set(settings));
        }
        // Status lights end with the output: the program's feedback goes back on the controller.
        if let Some(controller) = &mut self.controller {
            first = first.and(controller.unlight());
        }
        #[cfg(test)]
        if self
            .script
            .as_mut()
            .is_some_and(|play| std::mem::take(&mut play.release_fails))
        {
            first = first.and(Err(
                "keyboard output: test device disconnected during release".into(),
            ));
        }
        (gone, first)
    }
    /// `/configure` from the command list. Entering and leaving are transitions: held keys
    /// are released and the keyboard takes the saved mappings afresh.
    pub(super) fn configure(&mut self, path: &Path, current: &mut Vec<Mapping>) -> Result<()> {
        self.transition(RunMode::Configuring, ModeCause::Opened(Page::Configure))?;
        let result = configure(self, path, current);
        let left = self.transition(RunMode::Running, ModeCause::Closed(Page::Configure)); // its menus ran mappings (v7 ticket 112)
        // v7.9 ticket 97: every save Configure made (a pad, or pads held for a saved step
        // sequence) is the session's list now; a change by another process still isn't.
        let followed = self.follow_own_saves(path, current);
        result?;
        left?;
        followed?;
        // A reassigned pad must not keep its old action's status.
        self.phases.clear();
        self.probed.clear();
        self.run_mappings = self.context_mappings(current);
        let all = self.with_gamepad(&self.run_mappings)?;
        if let Some(output) = &mut self.output {
            output.keyboard.replace(&all)?;
        }
        Ok(())
    }
    /// v7 ticket 144: a command's menus with mapped controls firing, as in `/configure`
    /// (ticket 112). Entering and leaving are transitions (held keys released, queued presses
    /// dropped). `akai_owned` is for screens that hold the Akai's own port: there the Akai's
    /// pads stay silent and only the Xbox fires, and the screen itself suspends output
    /// before every controller write.
    pub(super) fn menu_fires<T>(
        &mut self,
        page: Page,
        akai_owned: bool,
        menu: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        self.transition(RunMode::Configuring, ModeCause::Opened(page))?;
        self.modes.own_akai(akai_owned);
        let result = menu(self);
        let left = self.transition(RunMode::Running, ModeCause::Closed(page));
        let result = result?;
        left?;
        Ok(result)
    }
    /// A screen that waits for a press to detect (v7 ticket 112): the press is captured and
    /// fires nothing. Going in is a transition (held keys released); coming out, the next
    /// menu key read resumes output (`resume_configure`).
    pub(super) fn detecting<T>(
        &mut self,
        page: Page,
        screen: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        self.transition(RunMode::Detecting, ModeCause::Opened(page))?;
        let result = screen(self);
        let left = self.detected(page);
        let result = result?;
        left?;
        Ok(result)
    }
    /// Detection is over.
    pub(super) fn detected(&mut self, page: Page) -> Result<()> {
        self.close_screen(page, self.modes.detecting())
    }
    /// A screen that captured presses closes (if it is `open`): back to the menu it opened
    /// from, or the run.
    pub(super) fn close_screen(&mut self, page: Page, open: bool) -> Result<()> {
        match (open, self.modes.in_menu()) {
            (false, _) => Ok(()),
            (true, true) => self.transition(RunMode::Configuring, ModeCause::Closed(page)),
            (true, false) => self.transition(RunMode::Running, ModeCause::Closed(page)),
        }
    }
    /// v7 ticket 112: a `/configure` menu is about to read a key and output is suspended
    /// (configure was just opened, a Learn step ended, or an assignment was saved): the
    /// keyboard takes the saved mappings afresh and runs again, as after any transition.
    pub(super) fn resume_configure(&mut self) -> Result<()> {
        if !(self.modes.configuring()
            && !self.modes.detecting()
            && !self.modes.practicing()
            && self.modes.suspended())
            || !self.modes.wanted_run()
            || self.dictation.pending()
        {
            return Ok(());
        }
        // Still suspended: presses queued meanwhile (a Learn screen, the editor) are read
        // and dropped here, so none fires once output runs. No replay.
        self.tick()?;
        if !(self.modes.suspended() && self.modes.wanted_run()) {
            return Ok(()); // the tick paused
        }
        let config = mappings::load_config(&self.path)?;
        let mappings = self.context_mappings(&config.mappings);
        if mappings.iter().any(|m| m.input == mappings::Input::Piano) {
            // ponytail: piano mappings need Run's confirmation dialog, so with one saved
            // configure stays silent as before; ask once per visit if that is ever wanted.
            self.modes.stay_silent();
            return Ok(());
        }
        // A reassigned pad must not keep its old action's status.
        self.phases.clear();
        self.probed.clear();
        self.run_mappings = mappings;
        if self.output.is_none() {
            // Run had nothing to fire yet (as `run_mode`): the first saved mapping needs
            // the keyboard.
            let all = self.with_gamepad(&self.run_mappings)?;
            if all.is_empty() {
                return Ok(());
            }
            self.output = Some(crate::keyboard::Output::new(&all)?);
        }
        self.modes.fire();
        if self.modes.context_verified() && !self.modes.akai_owned() {
            self.connecting = true; // `tick` rebuilds feedback and resumes the keyboard
            Ok(())
        } else {
            self.reload_keyboard() // unverified: the Xbox layout alone (ticket 40)
        }
    }
    /// v7.7 ticket 265: the Akai's program watch failed. Held keys are released (a
    /// transition), but the run the user wanted stays: the Xbox runs on its own (v7 ticket
    /// 40) and the pads wait until their program is detected again. A chosen pause stays.
    pub(super) fn program_lost(&mut self) -> Result<()> {
        self.suspend(ModeCause::ProgramWatchFailed)?;
        if self.modes.wanted_run() {
            self.notice =
                "Akai program lost: pads wait until it is detected again; the Xbox keeps running."
                    .into();
        }
        Ok(())
    }
    /// v7.9 ticket 211: the MIDI input was lost and a reconnect is still pending (the run's
    /// retry, or the program watch), so Learn can say it waits for the device.
    pub(super) fn reconnecting(&self) -> bool {
        self.modes.midi_lost && !self.midi_open() && (self.retry.is_some() || self.follow_programs)
    }
    /// A transition that keeps the mode.
    pub(super) fn release_all(&mut self, why: ModeCause) -> Result<()> {
        let result = match why {
            ModeCause::MenuButtons => self.release_for_focus(),
            _ => self.release(true),
        };
        match why.always() {
            true => self.because(why),
            false => self.modes.else_because(why),
        }
        result
    }
    /// v9 ticket 125: an app profile's transition stays out of the journal, as a layer's does,
    /// so `doctor`'s last 20 stay real changes.
    pub(super) fn unjournaled(
        &mut self,
        change: impl FnOnce(&mut Self) -> Result<()>,
    ) -> Result<()> {
        let counted = (self.modes.released, self.modes.drained);
        let result = change(self);
        (self.modes.released, self.modes.drained) = counted;
        result
    }
    /// A transition: held keys released, gestures and queued input dropped. `cancel`: queued
    /// and running actions too (every transition but a layer change, which drops only the
    /// queued ones).
    pub(super) fn release(&mut self, cancel: bool) -> Result<()> {
        // v7.7 ticket 214: running Flow work isn't cancelled by a release (letting go of LB
        // after its 1 s hold changed the layer and cancelled the repair it had started);
        // pause and Esc still cancel it. Output is paused meanwhile, so nothing else is queued.
        if self.dictation.pending() {
        } else if cancel {
            self.cancel_actions();
        } else {
            self.actions.drop_queued(); // presses queued behind the running one never run
            // v7.9 ticket 320: only the running one still answers (a late success counts).
            self.unsend_knob_lines();
            self.closes_dropped();
            self.settles_dropped();
        }
        self.let_go(cancel)
    }
    fn release_for_focus(&mut self) -> Result<()> {
        if !self.dictation.pending() {
            self.actions.cancel_for_focus();
            self.actions_cancelled();
        }
        self.let_go(true)
    }
    /// v9 ticket 135: Answer mode's focused agent changed, but its dictation still goes out.
    pub(super) fn release_but_dictated(&mut self) -> Result<()> {
        let result = self.release_for_focus();
        self.modes.else_because(ModeCause::AnswerMode);
        result
    }
    /// v9 ticket 181: a job is about to bring an app forward: held keys released and queued
    /// input dropped, as on a focus change, but the job itself goes on.
    pub(super) fn release_for_front(&mut self) -> Result<()> {
        if !self.dictation.pending() {
            self.actions.drop_queued_here();
        }
        self.unjournaled(|ui| ui.let_go(true))
    }
    /// v9 ticket 182: this terminal gained or lost the focus; when a running job moves it, the
    /// job goes on.
    pub(super) fn release_for_own_focus(&mut self) -> Result<()> {
        match vibeconsole_core::front::claimed() {
            Some(_) => self.release_for_front(),
            None => self.release_all(ModeCause::MenuButtons),
        }
    }
    /// v9 ticket 181: the focus change a running job made: its profile applies, nothing of
    /// the job is cancelled (held keys were let go before it).
    pub(super) fn change_profile_brought(&mut self, profile: Option<String>) -> Result<()> {
        if self.profile == profile {
            return Ok(());
        }
        self.unjournaled(|ui| {
            ui.release_for_front()?;
            ui.profile = profile;
            ui.take_saved_mappings()
        })?;
        self.error.clear();
        self.notice = format!("Profile: {}", self.profile.as_deref().unwrap_or("Default"));
        Ok(())
    }
    pub(super) fn set_profile(&mut self, profile: Option<String>) -> Result<()> {
        self.change_profile(profile, false)
    }
    pub(super) fn change_profile(&mut self, profile: Option<String>, focused: bool) -> Result<()> {
        if self.profile == profile {
            return Ok(());
        }
        self.unjournaled(|ui| {
            if focused {
                ui.release_for_focus()?;
            } else {
                ui.release(true)?;
            }
            ui.profile = profile;
            ui.take_saved_mappings()
        })?;
        self.error.clear(); // v7 ticket 103: a switch replaces an old error
        self.notice = format!("Profile: {}", self.profile.as_deref().unwrap_or("Default"));
        Ok(())
    }
    /// [`Self::release`] without its actions.
    fn let_go(&mut self, cancel: bool) -> Result<()> {
        if cancel {
            self.password_cancelled(); // v9 ticket 01: not on a layer change, which a PIN outlives
        }
        self.refuse_control_socket("session is transitioning");
        if let Some(AnswerTarget::Command(_, to)) = self.answer.as_ref().map(|a| &a.target) {
            to.drop_waiting(); // v9 ticket 164: an answer key not sent yet never is
        }
        self.holds.clear();
        self.enter_hold.cancel(); // v9 ticket 24
        self.guide.cancel();
        self.taps.cancel();
        self.button_combos.cancel_at(self.clock.now());
        self.discard_keys(); // v7.9 ticket 41: keys queued before this never fire
        self.layer_tap_press = None;
        if let Some(pad) = &mut self.gamepad {
            match cancel {
                true => pad.drop_queued(), // as `drain_midi` below
                // v9 ticket 128: a button pressed right after LB, read in one go, still fires.
                false => pad.cancel_pulls_and_gestures(),
            }
        }
        let held = |ui: &Self| ui.output.as_ref().map_or(0, |o| o.keyboard.held());
        let before = held(self);
        let released = self
            .output
            .as_mut()
            .map(|output| output.clear())
            .transpose();
        // Queued MIDI is drained on every transition, including a layer change.
        if cancel {
            // A program or profile change: the mode stays, the rest is the gate's.
            self.modes.released += before.saturating_sub(held(self));
        }
        self.drain_midi();
        self.cancel_dictation();
        released?;
        #[cfg(test)]
        if self.output.is_some()
            && self
                .script
                .as_mut()
                .is_some_and(|play| std::mem::take(&mut play.release_fails))
        {
            return Err("keyboard output: test device disconnected during release".into());
        }
        self.motion.renew(&self.run_mappings)?;
        if let Some(resolver) = &mut self.resolver
            && let Some(settings) = resolver.clear()?
            && let Some(controller) = &mut self.controller
        {
            controller.set(settings)?;
        }
        Ok(())
    }
}

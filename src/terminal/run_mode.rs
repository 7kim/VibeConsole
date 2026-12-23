//! v9 ticket 12 (refactor step 7): what the session is doing ([`RunMode`]) and the one way to
//! change it, [`Terminal::transition`]: held keys released, risky holds cancelled, queued MIDI
//! dropped, owned feedback restored, then the new mode. What to resume to (`wanted_run`) and
//! why it's paused (`pause_cause`) stay on the session: a pause inside Configure leaves its
//! menu open.

use super::{Key, PauseCause, Screen, Terminal, configure, mappings};
use crate::{Result, mappings::Mapping, runtime::MODE_LINE};
use std::fmt;
use std::path::Path;

/// What the session is doing, as the journal and `doctor` name it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum RunMode {
    /// Waiting for the Akai's program; nothing runs yet.
    #[default]
    Starting,
    Running,
    /// `cause`: None before the first Run.
    Paused {
        cause: Option<PauseCause>,
    },
    /// `/configure` or a command's menus: mapped controls still fire (v7 ticket 112).
    Configuring,
    /// A screen that captures each press; nothing fires.
    Detecting,
    /// Presses are only listed: no key is sent and nothing starts.
    Practicing,
    /// The MIDI device was lost and is waited for.
    Reconnecting,
    Quitting,
}
impl fmt::Display for RunMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Paused { cause: None } => "paused",
            Self::Paused { cause: Some(cause) } => return write!(f, "paused ({cause})"),
            Self::Configuring => "configuring",
            Self::Detecting => "detecting",
            Self::Practicing => "practicing",
            Self::Reconnecting => "reconnecting",
            Self::Quitting => "quitting",
        })
    }
}

/// v9 ticket 125: the screens a cause names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Page {
    Configure,
    Detect,
    Practice,
    Learn,
    Recording,
    Text,
    HardPress,
    Pin,
    ButtonDevice,
    ProgSelect,
    XboxProgSelect,
    ProgramName,
    XboxProgramName,
    FeedbackIdle,
    FeedbackCheck,
    Agents,
    History,
    DonePrompt,
    Skill,
    Settings,
}
impl fmt::Display for Page {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Configure => "/configure",
            Self::Detect => "/detect",
            Self::Practice => "/practice",
            Self::Learn => "Learn",
            Self::Recording => "shortcut recording",
            Self::Text => "a text page",
            Self::HardPress => "Hard-press level",
            Self::Pin => "the PIN page",
            Self::ButtonDevice => "Add a button device",
            Self::ProgSelect => "/prog-select",
            Self::XboxProgSelect => "/prog-select (Xbox)",
            Self::ProgramName => "/program-name",
            Self::XboxProgramName => "/program-name (Xbox)",
            Self::FeedbackIdle => "/feedback-idle",
            Self::FeedbackCheck => "/feedback-check",
            Self::Agents => "Agents",
            Self::History => "undo or history",
            Self::DonePrompt => "a done prompt",
            Self::Skill => "a skill",
            Self::Settings => "a settings row",
        })
    }
}

/// v9 ticket 125: why the mode changed, or why a gate let go in the same one. Like
/// [`PauseCause`], a closed list: no text from a config, a prompt or a window title.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ModeCause {
    Started,
    Resumed,
    ComboResumed,
    FlowReady,
    Unlocked,
    /// The pause names its own cause ([`PauseCause`]).
    Paused,
    /// None: no single stored program matches.
    ProgramDetected(Option<mappings::Context>),
    ProgramChosen(mappings::Context),
    ProgramChanged,
    XboxProgram(u8),
    ProgramWatchFailed,
    WithoutProgram,
    DeviceLost,
    DeviceBack,
    Opened(Page),
    Closed(Page),
    Quit,
    Crashed,
    // These let keys go and keep the mode.
    ReleaseAll,
    MenuButtons,
    ButtonDevices,
    XboxController,
    XboxDriver,
    TellAgent,
    AnswerMode,
    Saved,
    Reloaded,
    Editor,
}
impl ModeCause {
    /// A program or device change gets its line even when the mode stays and nothing was let go.
    fn always(self) -> bool {
        matches!(
            self,
            Self::ProgramDetected(_)
                | Self::ProgramChosen(_)
                | Self::ProgramChanged
                | Self::XboxProgram(_)
                | Self::DeviceLost
                | Self::DeviceBack
        )
    }
}
impl fmt::Display for ModeCause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Started => "VibeConsole started",
            Self::Resumed => "Resume",
            Self::ComboResumed => "View + Menu",
            Self::FlowReady => "Flow is ready",
            Self::Unlocked => "the screen was unlocked",
            Self::Paused => "paused",
            Self::ProgramDetected(None) => "no single stored program matches the Akai",
            Self::ProgramDetected(Some(context)) => {
                return write!(f, "{} detected", mappings::program_label(*context));
            }
            Self::ProgramChosen(context) => {
                return write!(f, "{} chosen", mappings::program_label(*context));
            }
            Self::ProgramChanged => "the Akai's program changed",
            Self::XboxProgram(program) => return write!(f, "Xbox program {program} chosen"),
            Self::ProgramWatchFailed => "the Akai's program can't be read",
            Self::WithoutProgram => "Xbox, keys and button devices run without a verified program",
            Self::DeviceLost => "the MIDI device was lost",
            Self::DeviceBack => "the MIDI device is back",
            Self::Opened(page) => return write!(f, "{page} opened"),
            Self::Closed(page) => return write!(f, "{page} closed"),
            Self::Quit => "quit",
            Self::Crashed => "crash",
            Self::ReleaseAll => "Release all",
            Self::MenuButtons => "VibeConsole's window came to the front or left it",
            Self::ButtonDevices => "a button device or picked key was taken or given back",
            Self::XboxController => "the Xbox controller connected or disconnected",
            Self::XboxDriver => "the Xbox driver was switched",
            Self::TellAgent => "Tell an agent",
            Self::AnswerMode => "answer mode",
            Self::Saved => "assignments saved",
            Self::Reloaded => "Reload from disk",
            Self::Editor => "the editor opened",
        })
    }
}

/// The screens open over the run. Its fields are private, so only [`Terminal::transition`]
/// and the screens below change them.
#[derive(Default)]
pub(super) struct Modes {
    configuring: bool,
    /// Over `configuring` when Learn opens from Configure.
    detecting: bool,
    practicing: bool,
    quitting: bool,
    /// v7 ticket 144: a screen that holds the Akai's own port (a program query, a rename, a
    /// hardware check) is open: only the Xbox controller fires there.
    akai_owned: bool,
    /// Configure stays silent: piano mappings need Run's confirmation.
    silent: bool,
    /// The Akai's program changed in a menu and isn't detected again yet.
    pending: bool,
    /// A Program Change or an input error met while draining: the next tick handles it.
    kept: Option<Result<[u8; 3]>>,
    /// The mode last written to the journal, and what the gates since then let go.
    journaled: RunMode,
    /// Why the next line is written; kept till then, as the mode may settle later in the tick.
    why: Option<ModeCause>,
    released: usize,
    drained: usize,
}
impl Modes {
    /// Mapped controls fire in a menu.
    pub(super) fn configuring(&self) -> bool {
        self.configuring && !self.silent
    }
    pub(super) fn detecting(&self) -> bool {
        self.detecting
    }
    pub(super) fn practicing(&self) -> bool {
        self.practicing
    }
    pub(super) fn akai_owned(&self) -> bool {
        self.akai_owned
    }
    /// The Akai's program may change here without closing the screen.
    pub(super) fn follows_programs(&self) -> bool {
        (self.configuring || self.practicing) && !self.akai_owned
    }
    pub(super) fn program_changing(&mut self) {
        self.pending = self.follows_programs();
    }
    pub(super) fn program_detected(&mut self) {
        (self.pending, self.silent) = (false, false);
    }
    pub(super) fn program_pending(&self) -> bool {
        self.pending && self.follows_programs()
    }
    /// Run after a menu goes on for that menu's reason; else the user chose Resume.
    pub(super) fn why_or_resumed(&self) -> ModeCause {
        self.why.unwrap_or(ModeCause::Resumed)
    }
    /// A session that just started.
    pub(super) fn started() -> Self {
        Self {
            why: Some(ModeCause::Started),
            ..Self::default()
        }
    }
    /// The MIDI input is another one now.
    pub(super) fn input_changed(&mut self) {
        self.kept = None;
    }
    #[cfg(test)]
    pub(super) fn set_configuring(&mut self, on: bool) {
        self.configuring = on;
    }
    #[cfg(test)]
    pub(super) fn set_detecting(&mut self, on: bool) {
        self.detecting = on;
    }
}

impl Terminal {
    /// What the session is doing now.
    pub(super) fn mode(&self) -> RunMode {
        if self.modes.quitting {
            RunMode::Quitting
        } else if self.modes.detecting || self.speed.is_some() {
            RunMode::Detecting
        } else if !self.wanted_run {
            RunMode::Paused {
                cause: self.pause_cause.clone(),
            }
        } else if self.modes.practicing {
            RunMode::Practicing
        } else if self.modes.configuring {
            RunMode::Configuring
        } else if self.midi_lost {
            RunMode::Reconnecting
        } else if self.suspended && !self.context_verified {
            RunMode::Starting
        } else {
            RunMode::Running
        }
    }
    /// The one gate every change of mode goes through. Every step runs even after one fails, so held keys are
    /// always let go and owned feedback restored; the first error is returned. Output stays
    /// suspended until the new mode resumes it.
    pub(super) fn transition(&mut self, to: RunMode, why: ModeCause) -> Result<()> {
        let was = self.mode();
        let waiting = self.modes.why.replace(why);
        let held = |ui: &Self| ui.output.as_ref().map_or(0, |o| o.keyboard.held());
        let before = held(self);
        let same = to == was;
        if let RunMode::Paused { cause } = &to {
            self.pause_cause.clone_from(cause);
            self.wanted_run = false;
        }
        let result = self.halt();
        self.journal_waiting(was, waiting, why); // only once the held keys are up
        self.modes.released += before.saturating_sub(held(self));
        self.drain_midi();
        match to {
            _ if same => return result, // the tick journals what it let go
            RunMode::Paused { .. } => {}
            RunMode::Quitting => self.modes.quitting = true,
            // A screen opens only once everything was let go.
            RunMode::Configuring | RunMode::Detecting | RunMode::Practicing if result.is_err() => {}
            RunMode::Configuring => {
                self.modes.configuring = true;
                self.modes.practicing = false;
                self.modes.silent = false;
                self.modes.detecting = false;
            }
            RunMode::Detecting => self.modes.detecting = true,
            RunMode::Practicing => {
                self.modes.practicing = true;
                self.wanted_run = true;
            }
            // The screens over the run close; whether it runs is `wanted_run`'s.
            RunMode::Starting | RunMode::Running | RunMode::Reconnecting => {
                self.modes.configuring = false;
                self.modes.detecting = false;
                self.modes.practicing = false;
                self.modes.akai_owned = false;
                return result; // journaled by the tick, once it's known what runs
            }
        }
        self.journal_mode();
        result
    }
    /// The gate alone: the mode stays.
    pub(super) fn suspend(&mut self, why: ModeCause) -> Result<()> {
        self.transition(self.mode(), why)
    }
    /// v9 ticket 125: `why` is the next line's cause.
    pub(super) fn because(&mut self, why: ModeCause) {
        let waiting = self.modes.why.replace(why);
        self.journal_waiting(self.mode(), waiting, why);
    }
    /// As [`Self::because`], unless a cause already waits for its line: what follows from it
    /// never hides it.
    pub(super) fn else_because(&mut self, why: ModeCause) {
        self.modes.why.get_or_insert(why);
    }
    /// A program or device change that `why` replaces before its line is written gets it now.
    fn journal_waiting(&mut self, mode: RunMode, waiting: Option<ModeCause>, why: ModeCause) {
        if let Some(waiting) = waiting.filter(|w| w.always() && *w != why) {
            self.journal_change(mode, Some(waiting));
        }
    }
    /// The run is wanted from here on.
    pub(super) fn wants_run(&mut self, why: ModeCause) {
        self.because(why);
        self.wanted_run = true;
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
    /// Queued MIDI is read and dropped: held pads stay tracked, nothing fires or replays.
    pub(super) fn drain_midi(&mut self) {
        for _ in 0..1024 {
            let message = match self.next_midi() {
                Ok(None) => return,
                Ok(Some(message)) if message[0] & 0xf0 != 0xc0 => message,
                kept => {
                    self.modes.kept = Some(kept.map(Option::unwrap_or_default));
                    return;
                }
            };
            self.modes.drained += 1;
            if let Some(event) = self.note_event(message)
                && let Some(output) = &mut self.output
            {
                // Paused, it only tracks what is down; running, a dropped press is never seen.
                if self.suspended {
                    let _ = output.observe(event);
                }
            }
        }
    }
    /// The next MIDI message, one a transition kept first.
    pub(super) fn next_midi(&mut self) -> Result<Option<[u8; 3]>> {
        match (&self.input, self.modes.kept.take()) {
            (None, _) => Ok(None),
            (_, Some(kept)) => kept.map(Some),
            (Some(input), None) => input.next(),
        }
    }
    /// v9 ticket 12 (v7.10 enhancement 24): one journal line for each change of mode, and for
    /// a gate that let something go in the same one, with why (ticket 125: also for a program
    /// or device change that did neither). `doctor` shows the last 20.
    pub(super) fn journal_mode(&mut self) {
        let why = self.modes.why.take();
        self.journal_change(self.mode(), why);
    }
    fn journal_change(&mut self, to: RunMode, why: Option<ModeCause>) {
        let modes = &mut self.modes;
        let same = to == modes.journaled;
        if same && modes.released + modes.drained == 0 && !why.is_some_and(ModeCause::always) {
            return;
        }
        let why = match (&to, why) {
            (RunMode::Paused { .. }, Some(ModeCause::Paused)) => String::new(), // it says why
            (_, why) => why.map(|why| format!(" ({why})")).unwrap_or_default(),
        };
        let from = std::mem::replace(&mut modes.journaled, to.clone());
        let (released, drained) = (
            std::mem::take(&mut modes.released),
            std::mem::take(&mut modes.drained),
        );
        let line = format!(
            "{MODE_LINE}{from} → {to}{why} | keys released: {released} | MIDI messages dropped: {drained}"
        );
        self.journal_always(&line);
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
    fn halt(&mut self) -> Result<()> {
        self.suspended = true;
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
        if let Some(lights) = &mut self.lock_lights {
            lights.restore(); // v7 ticket 113: paused, the keyboard LED shows its own state
        }
        // v7 ticket 128, v7.7 ticket 189: paused, the resting effects.
        for rgb in std::iter::once(&mut self.rgb)
            .chain(&mut self.accessories)
            .flatten()
        {
            rgb.restore();
        }
        if let Some(mouse) = &mut self.mouse {
            // v7.7 ticket 190: paused, the mouse's own stored lighting.
            mouse.want(crate::keyboard::MouseWant::Rest);
        }
        self.holds.clear();
        if let Some(pad) = &mut self.gamepad {
            pad.stop_rumble();
            pad.cancel_pulls_and_gestures();
        }
        self.motion.pause(); // v7.9 ticket 329: Resume keeps each knob's sent level
        // Every step runs even after one fails, so owned feedback is always restored; the
        // first error is returned.
        let mut first: Result<()> = Ok(());
        if let Some(output) = &mut self.output
            && let Err(error) = output.pause()
        {
            self.output = None;
            first = Err(error);
        }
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
            first = first.and(controller.light(None));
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
        first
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
        self.modes.akai_owned = akai_owned;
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
        self.close_screen(page, self.modes.detecting)
    }
    /// A screen that captured presses closes (if it is `open`): back to the menu it opened
    /// from, or the run.
    pub(super) fn close_screen(&mut self, page: Page, open: bool) -> Result<()> {
        match (open, self.modes.configuring) {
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
            && !self.modes.detecting
            && !self.modes.practicing
            && self.suspended)
            || !self.wanted_run
            || self.dictation.pending()
        {
            return Ok(());
        }
        // Still suspended: presses queued meanwhile (a Learn screen, the editor) are read
        // and dropped here, so none fires once output runs. No replay.
        self.tick()?;
        if !(self.suspended && self.wanted_run) {
            return Ok(()); // the tick paused
        }
        let config = mappings::load_config(&self.path)?;
        let mappings = self.context_mappings(&config.mappings);
        if mappings.iter().any(|m| m.input == mappings::Input::Piano) {
            // ponytail: piano mappings need Run's confirmation dialog, so with one saved
            // configure stays silent as before; ask once per visit if that is ever wanted.
            self.modes.silent = true;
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
        self.suspended = false;
        if self.context_verified && !self.modes.akai_owned {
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
        if self.wanted_run {
            self.notice =
                "Akai program lost: pads wait until it is detected again; the Xbox keeps running."
                    .into();
        }
        Ok(())
    }
    /// v7.9 ticket 211: the MIDI input was lost and a reconnect is still pending (the run's
    /// retry, or the program watch), so Learn can say it waits for the device.
    pub(super) fn reconnecting(&self) -> bool {
        self.midi_lost && !self.midi_open() && (self.retry.is_some() || self.follow_programs)
    }
    /// A transition that keeps the mode.
    pub(super) fn release_all(&mut self, why: ModeCause) -> Result<()> {
        let result = self.release(true);
        match why.always() {
            true => self.because(why),
            false => self.else_because(why),
        }
        result
    }
    /// v9 ticket 125: an app profile's transition stays out of the journal, as a layer's does,
    /// so `doctor`'s last 20 stay real changes.
    pub(super) fn release_unjournaled(&mut self) -> Result<()> {
        let counted = (self.modes.released, self.modes.drained);
        let result = self.release(true);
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
        }
        self.let_go(cancel)
    }
    /// v9 ticket 135: Answer mode's agent came in front or left: a transition, but the text a
    /// dictation sends still goes out.
    pub(super) fn release_but_dictated(&mut self) -> Result<()> {
        if !self.dictation.pending() {
            self.actions.cancel_but_dictated();
            self.actions_cancelled();
        }
        let result = self.let_go(true);
        self.else_because(ModeCause::AnswerMode);
        result
    }
    /// [`Self::release`] without its actions.
    fn let_go(&mut self, cancel: bool) -> Result<()> {
        if cancel {
            self.password_cancelled(); // v9 ticket 01: not on a layer change, which a PIN outlives
        }
        self.refuse_control_socket("session is transitioning");
        self.holds.clear();
        self.guide.cancel();
        self.taps.cancel();
        self.button_combos.cancel_at(self.clock.now());
        self.discard_keys(); // v7.9 ticket 41: keys queued before this never fire
        self.layer_tap_press = None;
        if let Some(pad) = &mut self.gamepad {
            match cancel {
                true => pad.drop_queued(), // as `drain_midi` below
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
        if cancel {
            // A program or profile change: the mode stays, the rest is the gate's.
            self.modes.released += before.saturating_sub(held(self));
            self.drain_midi();
        }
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

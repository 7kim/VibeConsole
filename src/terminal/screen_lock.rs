//! v9 ticket 39: a locked screen pauses the run, in the terminal and the login service alike,
//! so a mapped control never types behind the lock. Held keys are released (a transition);
//! the unlock resumes only a pause the lock made. The desktop is asked every [`STATUS_EVERY`]
//! beside the session, so a slow bus never holds up input; a desktop that doesn't say pauses
//! nothing, and `doctor` names it unavailable.

use super::*;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

// ponytail: asked every STATUS_EVERY (a gdbus call), so a press up to that long after the lock
// still fires; subscribe to org.gnome.ScreenSaver's ActiveChanged if that is ever seen.
#[derive(Default)]
pub(super) struct ScreenLock {
    /// The desktop's answer on its way.
    answer: Option<Receiver<std::result::Result<bool, String>>>,
    asked_at: Option<Instant>,
    /// The last answer: None until one came, or when the desktop doesn't say.
    pub(super) locked: Option<bool>,
    /// The unlock resumes on the main screen, as View + Menu does.
    resume: bool,
}

const LOCKED: &str =
    "Paused: the screen is locked; held keys released. It resumes when you unlock.";

impl Terminal {
    fn ask_screen_lock(&mut self) -> Receiver<std::result::Result<bool, String>> {
        let (send, answer) = channel();
        // Scripted: the answer Host::run would give, kept out of `ran` (a background poll,
        // not a command the session runs for the user).
        #[cfg(test)]
        let _ = send.send(match &self.script {
            Some(play) => play.locked.ok_or_else(|| "no lock scripted".to_owned()),
            None => Err("gdbus: not started in tests".to_owned()),
        });
        #[cfg(not(test))]
        std::thread::spawn(move || {
            let reply = (crate::gamepad::run_program())(&passwords::SCREEN_LOCK);
            let _ = send.send(passwords::screen_lock_answer(reply).map_err(|e| e.to_string()));
            crate::wake::wake();
        });
        answer
    }
    /// Each tick: the next question once the last is old, then its answer if it came.
    pub(super) fn screen_lock_tick(&mut self) -> Result<()> {
        let now = self.clock.now();
        if self.screen_lock.answer.is_none()
            && (self.screen_lock.asked_at).is_none_or(|at| now >= at + STATUS_EVERY)
        {
            self.screen_lock.asked_at = Some(now);
            self.screen_lock.answer = Some(self.ask_screen_lock());
        }
        if let Some(answer) = &self.screen_lock.answer {
            match answer.try_recv() {
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.screen_lock.answer = None,
                Ok(locked) => {
                    self.screen_lock.answer = None;
                    self.screen_lock_seen(locked.ok())?;
                }
            }
        }
        let lock = &mut self.screen_lock;
        if lock.resume
            && lock.locked == Some(false)
            && !self.dictation.pending()
            && self.at_menu
            && !self.actions.busy()
        {
            lock.resume = false;
            if self.pause_cause != Some(PauseCause::ScreenLocked) || self.wanted_run {
                return Ok(()); // paused again since, or resumed some other way
            }
            // Review: a resume that didn't happen names its own cause, not the lock.
            match self.resume_from_tick(PauseCause::UnlockResumeFailed)? {
                Ok(()) => self.notice = "Running again: the screen is unlocked".into(),
                Err(Resume::Refused(why)) => {
                    self.pause_cause = Some(PauseCause::PianoNeedsRun);
                    self.notice = format!("Still paused: {why}.");
                }
                Err(Resume::Failed(error)) => {
                    self.pause_cause = Some(PauseCause::UnlockResumeFailed);
                    self.error = format!("Unlocked: {error}; still paused");
                }
            }
        }
        Ok(())
    }
    /// Review: a resume (Run, a menu closing, Flow's, View + Menu's) while the screen is locked
    /// waits for the unlock instead. Whether it was held.
    pub(super) fn held_by_lock(&mut self) -> Result<bool> {
        if self.screen_lock.locked != Some(true) {
            return Ok(false);
        }
        self.pause(PauseCause::ScreenLocked)?;
        self.screen_lock.resume = true;
        self.notice = LOCKED.into();
        Ok(true)
    }
    fn screen_lock_seen(&mut self, locked: Option<bool>) -> Result<()> {
        let was = std::mem::replace(&mut self.screen_lock.locked, locked);
        match locked {
            // Every answer while locked: a run resumed behind the lock (View + Menu) pauses again.
            // Every answer while locked: a run resumed behind it pauses again. Detect and the
            // speed test capture every press and send nothing: the answer after them pauses.
            Some(true) if self.wanted_run && !self.detecting && self.speed.is_none() => {
                self.pause(PauseCause::ScreenLocked)?;
                self.screen_lock.resume = true;
                self.notice = LOCKED.into();
            }
            Some(false)
                if was == Some(true) && self.pause_cause == Some(PauseCause::ScreenLocked) =>
            {
                self.screen_lock.resume = true;
            }
            _ => {}
        }
        Ok(())
    }
}

/// v9 ticket 39: doctor's line: whether the desktop says when the screen locks.
pub(crate) fn screen_lock_now() -> Result<bool> {
    passwords::screen_lock_answer((crate::gamepad::run_program())(&passwords::SCREEN_LOCK))
}
pub(crate) fn screen_lock_line(answer: Result<bool>) -> String {
    match answer {
        Ok(_) => "Screen lock: available (the desktop says when it locks; VibeConsole pauses while it is locked)".into(),
        Err(error) => format!(
            "Screen lock: unavailable: the desktop doesn't say whether the screen is locked ({error}), so mapped controls still fire behind the lock"
        ),
    }
}

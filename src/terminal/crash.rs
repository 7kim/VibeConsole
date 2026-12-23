//! v9 ticket 12 (v7.10 enhancement 19): a crash lets go of what the session holds. The
//! session's own panic is caught here; a worker thread's is noted by the panic hook and met by
//! the next tick. Both run the one transition, say in the journal where it crashed, in which
//! mode and on which event, and end the session with an error. Nothing restarts it.

use super::{ModeCause, RunMode, Terminal};
use crate::Result;
use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use vibeconsole_core::{Stage, feedback, staged};

/// The first panic of any thread, with where it was.
pub(super) type Crash = Arc<Mutex<Option<String>>>;

pub(super) fn note(crash: &Crash, what: String) {
    let mut first = crash.lock().unwrap_or_else(PoisonError::into_inner);
    first.get_or_insert(what);
}
fn text(payload: &(dyn Any + Send)) -> String {
    (payload.downcast_ref::<&str>().map(ToString::to_string))
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "no message".into())
}
/// Every thread's panic goes to `crash`, not onto the full-screen session.
#[cfg(not(test))]
fn watch(crash: &Crash) {
    let crash = Arc::clone(crash);
    std::panic::set_hook(Box::new(move |info| {
        if vibeconsole_core::caught() {
            return; // an action's panic is that action's error; the worker goes on
        }
        let thread = std::thread::current();
        let at = (info.location()).map_or_else(|| "an unknown place".into(), ToString::to_string);
        note(
            &crash,
            format!(
                "{} at {at} (thread {})",
                text(info.payload()),
                thread.name().unwrap_or("unnamed")
            ),
        );
        crate::wake::wake();
    }));
}
/// v9 ticket 123: the crash an emulated run is asked for, once: what its folder's `crash` file
/// holds (`scripts/emulate/check-crash.py`). Any other run has no such folder and asks nothing.
pub(super) fn take_asked(emulated: Option<&Path>) -> Option<String> {
    let file = emulated?.join("crash");
    let word = std::fs::read_to_string(&file).ok()?;
    std::fs::remove_file(file).ok()?;
    Some(word)
}
/// Runs the session. However it ends, held keys are let go and owned feedback restored.
pub(super) fn guarded(
    ui: &mut Terminal,
    run: impl FnOnce(&mut Terminal) -> Result<()>,
) -> Result<()> {
    #[cfg(not(test))]
    watch(&ui.crash);
    let result = catch_unwind(AssertUnwindSafe(|| run(ui))).unwrap_or_else(|payload| {
        note(&ui.crash, text(&*payload)); // the hook's, with its place, came first
        Ok(())
    });
    let crashed = ui.crashed();
    #[cfg(not(test))]
    drop(std::panic::take_hook());
    match crashed {
        Some(what) => Err(ui.clean_up_after(&what)),
        None => result.and(ui.transition(RunMode::Quitting, ModeCause::Quit)),
    }
}

impl Terminal {
    /// A worker's crash ends the session here; its mode is kept, since the way out of the open
    /// screens changes it. Here an emulated run also makes the crash it is asked for.
    pub(super) fn stop_if_crashed(&mut self) -> Result<()> {
        match take_asked(vibeconsole_core::emulated()).as_deref() {
            Some("session") => panic!("the emulated run was asked to"),
            Some("worker") => drop(std::thread::spawn(|| panic!("a worker was asked to"))),
            Some("lights") => {
                if let Some(akai) = &mut self.controller {
                    akai.ask_crash();
                }
            }
            _ => {}
        }
        let Some(what) = self.crashed() else {
            return Ok(());
        };
        if self.crashed_in.is_none() {
            self.crashed_in = Some(self.mode());
        }
        Err(staged(Stage::Crash)(what))
    }
    fn crashed(&self) -> Option<String> {
        (self.crash.lock().unwrap_or_else(PoisonError::into_inner)).clone()
    }
    fn clean_up_after(&mut self, what: &str) -> Box<dyn std::error::Error> {
        let mode = self.crashed_in.take().unwrap_or_else(|| self.mode());
        let event = self.last_event.clone();
        // What crashed may crash again here: then the output closes, which lets its keys go.
        let cleaned = catch_unwind(AssertUnwindSafe(|| {
            self.transition(RunMode::Quitting, ModeCause::Crashed)
        }));
        let cleaned = match cleaned {
            // The keys are up by now, so the Akai may take its time.
            Ok(ended) => {
                let keys = match ended {
                    Ok(()) => "held keys released".into(),
                    Err(error) => format!("cleanup failed: {error}"),
                };
                let lights = catch_unwind(AssertUnwindSafe(|| match &mut self.controller {
                    Some(controller) => controller.finish_after_crash(),
                    // Its worker crashed and was closed before the crash was met here.
                    None if what.contains(feedback::WORKER) => {
                        "the Akai's lights aren't confirmed: their worker crashed".into()
                    }
                    None => feedback::NO_LIGHTS.into(),
                }));
                let lights = lights.unwrap_or("the Akai's lights aren't confirmed".into());
                format!("{keys}, {lights}")
            }
            Err(_) => {
                self.output = None;
                "cleanup crashed too; the keyboard was closed, the Akai's lights aren't confirmed"
                    .into()
            }
        };
        let event = match event.is_empty() {
            true => "none yet",
            false => &event,
        };
        let line = format!("Crash: {what} | mode: {mode} | last event: {event} | {cleaned}");
        self.journal_always(&line);
        staged(Stage::Crash)(format!(
            "{what}; {cleaned}; the journal has the rest: journalctl --user -t vibeconsole"
        ))
    }
}

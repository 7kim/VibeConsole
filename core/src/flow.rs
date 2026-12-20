//! Wispr Flow: starting it, or repairing it with one graceful quit and reopen.
//!
//! This file is the order, waits, cancellation and messages, the same on any platform. How
//! Flow is found, identified, asked to quit and checked is [`linux`]'s alone.
use crate::Result;
use std::time::{Duration, Instant};

mod linux;
pub(crate) use linux::start_or_repair;
pub use linux::{
    READY_AS_IS, check_quit, doctor, hears, installed, ready_as_is, running, shortcuts,
};

/// How long Flow may take to stop, and then to be ready.
const WAIT_LIMIT: Duration = Duration::from_secs(8);
/// Flow's quit request boots a second Electron; given up on too soon, Flow may close unreopened.
pub(crate) const QUIT_LIMIT: Duration = Duration::from_secs(20);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    /// Ask the running Flow to quit, once.
    Quit,
    /// Whether it has stopped; asked again until it has.
    Stopped,
    /// Open Flow, once.
    Launch,
    /// Whether the opened Flow is ready; asked again until it is.
    Ready,
}

/// Not running: launch, then wait until ready. Running: one graceful quit and reopen first.
/// No retry loop. `running` is an error when Flow must be left alone. `step` does or asks one
/// [`Step`]; its answer counts only for the two that are waited for, each up to `limit`.
pub fn repair(
    running: Result<bool>,
    limit: Duration,
    cancelled: &impl Fn() -> bool,
    check_quit: impl FnOnce() -> Result<()>,
    mut step: impl FnMut(Step) -> Result<bool>,
) -> Result<()> {
    let result = (|| -> Result<()> {
        if running? {
            check_quit()?;
            step(Step::Quit).map_err(|e| format!("Flow graceful quit request: {e}"))?;
            wait_until(limit, cancelled, || step(Step::Stopped))
                .map_err(|e| format!("Flow wait for app/helper exit: {e}"))?;
        }
        step(Step::Launch).map_err(|e| format!("Flow launch request: {e}"))?;
        wait_until(limit, cancelled, || step(Step::Ready))
            .map_err(|e| format!("Flow helper readiness: {e}"))?;
        Ok(())
    })();
    result.map_err(|e| {
        let e = e.to_string();
        if e.contains(DEFERRED) {
            return e.into();
        }
        format!("{e}. Manual recovery: fully Quit Wispr Flow from its tray; keep VibeConsole's keyboard ready; reopen Wispr Flow; test your Flow push-to-talk key; then select Run. No forced stop or settings reset was attempted.").into()
    })
}
fn wait_until(
    limit: Duration,
    cancelled: &impl Fn() -> bool,
    mut ready: impl FnMut() -> Result<bool>,
) -> Result<()> {
    let started = Instant::now();
    loop {
        if cancelled() {
            return Err("Flow operation cancelled; output remains paused".into());
        }
        if ready()? {
            return Ok(());
        }
        if started.elapsed() >= limit {
            return Err("Flow stage timed out; output remains paused".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// wispr-flow ticket 03: which push-to-talk shortcuts Flow can bind here, beyond Flow's own
/// rules (`mappings::flow_rules`).
#[derive(Clone, Debug, PartialEq)]
pub enum Shortcuts {
    /// Through a desktop that approves each shortcut: modifiers only with a regular key, or
    /// Caps Lock alone (docs.wisprflow.ai "Install Wispr Flow on Linux", 20 Dec 2026).
    Portal,
    /// No limit known.
    Any,
    /// Not established, and why.
    Unknown(String),
}
/// Finds [`Shortcuts`], given what runs a program. Tests swap it.
pub type ShortcutProbe = fn(&mut dyn FnMut(&[&str]) -> Result<String>) -> Shortcuts;
/// Shortcuts every [`Shortcuts`] takes, offered for one it doesn't.
pub const COMPATIBLE: [&[&str]; 2] = [&["Ctrl", "Space"], &["CapsLock"]];
impl Shortcuts {
    /// Whether Flow can bind `keys` here; only a known limit refuses.
    pub fn check(&self, keys: &[String]) -> Result<()> {
        if *self == Self::Portal && only_modifiers(keys) {
            return Err(format!(
                "Wispr Flow push-to-talk shortcut {:?}: this desktop's shortcut portal can't bind modifiers alone; it needs a regular key with them, or Caps Lock alone",
                keys.join("+")
            )
            .into());
        }
        Ok(())
    }
}
/// Whether `keys` are modifiers and nothing else: the only shortcuts a desktop may refuse.
pub fn only_modifiers(keys: &[String]) -> bool {
    let modifiers = &crate::mappings::key_groups()[0].1;
    !keys.is_empty() && keys.iter().all(|k| modifiers.contains(k))
}

pub const DEFERRED: &str = "Flow repair deferred";
/// Whether a running Flow may be quit. `recording` proves activity; its absence can't rule
/// out pending transcription, so the user must have `confirmed` too.
fn guard_quit(recording: bool, confirmed: bool) -> Result<()> {
    if recording {
        return Err(format!("{DEFERRED}: Flow is recording; finish dictating first").into());
    }
    if !confirmed {
        return Err(format!("{DEFERRED}: dictation activity is unknown; finish dictating and confirm repair in System").into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Step::*, *};

    const LIMIT: Duration = Duration::from_millis(1);

    #[test]
    fn a_flow_that_may_be_dictating_is_never_quit_or_given_recovery_steps() {
        for (recording, confirmed, allowed) in [
            (false, false, false),
            (false, true, true),
            (true, true, false),
        ] {
            let mut steps = Vec::new();
            let guard = || guard_quit(recording, confirmed);
            let result = repair(Ok(true), LIMIT, &|| false, guard, |s| {
                steps.push(s);
                Ok(true)
            });
            assert_eq!(result.is_ok(), allowed);
            assert_eq!(steps.is_empty(), !allowed, "{steps:?}");
            if let Err(e) = result {
                let e = e.to_string();
                assert!(e.starts_with(DEFERRED) && !e.contains("recovery"), "{e}");
            }
        }
    }

    /// One command: start when Flow isn't running, exactly one repair when it is. A step that
    /// fails, never finishes or is cancelled ends it there, named, with what to do by hand.
    #[test]
    fn each_step_runs_once_in_order_and_a_failure_is_named_with_what_to_do() {
        // `bad` fails, or with no text is never done; `cancel`: cancelled once that step is asked.
        let run = |running: Result<bool>, bad: Option<(Step, &str)>, cancel: Option<Step>| {
            let steps = std::cell::RefCell::new(Vec::new());
            let cancelled = || cancel.is_some_and(|c| steps.borrow().contains(&c));
            // A cancel must end the wait itself, not race a short limit.
            let limit = if cancel.is_some() { WAIT_LIMIT } else { LIMIT };
            let result = repair(
                running,
                limit,
                &cancelled,
                || Ok(()),
                |s| {
                    let mut steps = steps.borrow_mut();
                    if steps.last() != Some(&s) {
                        steps.push(s); // a wait asks again
                    }
                    match bad {
                        Some((step, "")) if step == s => Ok(false),
                        Some((step, why)) if step == s => Err(why.into()),
                        _ => Ok(cancel != Some(s)),
                    }
                },
            );
            (result.map_err(|e| e.to_string()), steps.into_inner())
        };
        assert_eq!(run(Ok(false), None, None), (Ok(()), vec![Launch, Ready]));
        let all = [Quit, Stopped, Launch, Ready];
        assert_eq!(run(Ok(true), None, None), (Ok(()), all.to_vec()));
        for (bad, cancel, starts, done) in [
            (
                Some((Quit, "refused")),
                None,
                "Flow graceful quit request: refused.",
                1,
            ),
            (
                Some((Stopped, "gone")),
                None,
                "Flow wait for app/helper exit: gone.",
                2,
            ),
            (
                Some((Stopped, "")),
                None,
                "Flow wait for app/helper exit: Flow stage timed out; output remains paused.",
                2, // never reopened beside a Flow still there
            ),
            (
                None,
                Some(Stopped),
                "Flow wait for app/helper exit: Flow operation cancelled; output remains paused.",
                2,
            ),
            (
                Some((Launch, "no gio")),
                None,
                "Flow launch request: no gio.",
                3,
            ),
            (
                Some((Ready, "")),
                None,
                "Flow helper readiness: Flow stage timed out; output remains paused.",
                4,
            ),
            (
                None,
                Some(Ready),
                "Flow helper readiness: Flow operation cancelled; output remains paused.",
                4,
            ),
        ] {
            let (result, steps) = run(Ok(true), bad, cancel);
            let error = result.unwrap_err();
            assert!(error.starts_with(starts), "{error}");
            assert!(error.contains(" Manual recovery: fully Quit"), "{error}");
            assert_eq!(steps, all[..done], "{error}");
            // The same when Flow wasn't running: only the launch and its wait.
            if done > 2 {
                let (result, steps) = run(Ok(false), bad, cancel);
                assert_eq!(result.unwrap_err(), error);
                assert_eq!(steps, all[2..done], "{error}");
            }
        }
        let (result, steps) = run(Err("not installed".into()), None, None);
        assert!(result.unwrap_err().starts_with("not installed. Manual"));
        assert!(steps.is_empty());
    }
}

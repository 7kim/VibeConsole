//! Wispr Flow: starting it, or repairing it with one graceful quit and reopen.
//!
//! This file is the order, waits, cancellation and messages, the same on any platform. How
//! Flow is found, identified, asked to quit and checked is `system::flow`'s alone.
use crate::Result;
use std::time::{Duration, Instant};

pub(crate) use crate::system::flow::start_or_repair;
pub use crate::system::flow::{
    READY_AS_IS, blocks, check_quit, check_quit_unasked, health, hears, installed, opens_at_login,
    ready_as_is, running, shortcut_clash_lines, shortcuts,
};

/// How long Flow may take to stop, and then to be ready.
pub(crate) const WAIT_LIMIT: Duration = Duration::from_secs(8);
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
/// v9 ticket 92: once Flow was asked to quit, a cancel still opens it again when it has closed.
pub fn repair(
    running: Result<bool>,
    limit: Duration,
    cancelled: &impl Fn() -> bool,
    check_quit: impl FnOnce() -> Result<()>,
    mut step: impl FnMut(Step) -> Result<bool>,
) -> Result<()> {
    let mut stage = Stage::Discovery;
    let result = (|| -> Result<()> {
        if running? {
            check_quit()?;
            stage = Stage::Shutdown;
            step(Step::Quit).map_err(|e| format!("Flow graceful quit request: {e}"))?;
            wait_until(limit, &|| false, || step(Step::Stopped))
                .map_err(|e| format!("Flow wait for app/helper exit: {e}"))?;
        }
        stage = Stage::Launch;
        step(Step::Launch).map_err(|e| format!("Flow launch request: {e}"))?;
        stage = Stage::Helper;
        wait_until(limit, cancelled, || step(Step::Ready))
            .map_err(|e| format!("Flow helper readiness: {e}"))?;
        Ok(())
    })();
    result.map_err(|e| {
        let e = e.to_string();
        if e.contains(DEFERRED) {
            return e.into();
        }
        let (name, recovery) = stage.said();
        format!("{e}. Stage: {name}. Recovery: {recovery} No forced stop or settings reset was attempted.").into()
    })
}
/// v9 ticket 05: where a repair stopped. Whether Flow registered its shortcut can't be seen, so
/// a repair that ends ready still says dictation is unverified.
#[derive(Clone, Copy)]
enum Stage {
    /// Which Flow is installed and runs.
    Discovery,
    /// The running Flow's quit and exit.
    Shutdown,
    Launch,
    /// The opened Flow's helper.
    Helper,
}
impl Stage {
    /// Its name, and the one thing to do about it.
    fn said(self) -> (&'static str, &'static str) {
        match self {
            Self::Discovery => (
                "discovery",
                "open 8 System › Dictation health to see which Wispr Flow was found, then retry; nothing was quit.",
            ),
            Self::Shutdown => (
                "shutdown",
                "quit Wispr Flow from its tray icon, wait until it has closed, then select Start or repair Wispr Flow.",
            ),
            Self::Launch => (
                "launch",
                "open Wispr Flow from the app grid, then select Run.",
            ),
            Self::Helper => (
                "helper startup",
                "wait a few seconds; if 8 System › Dictation health still finds no Flow helper, quit Flow from its tray, reopen it, then select Run.",
            ),
        }
    }
}
fn wait_until(
    limit: Duration,
    cancelled: &impl Fn() -> bool,
    mut ready: impl FnMut() -> Result<bool>,
) -> Result<()> {
    let started = Instant::now();
    loop {
        if cancelled() {
            return Err(CANCELLED.into());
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
    /// With what it approved for Flow's push-to-talk, or why that isn't known.
    Portal(std::result::Result<Approved, String>),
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
        if matches!(self, Self::Portal(_)) && only_modifiers(keys) {
            return Err(format!(
                "Wispr Flow push-to-talk shortcut {:?}: this desktop's shortcut portal can't bind modifiers alone; it needs a regular key with them, or Caps Lock alone",
                keys.join("+")
            )
            .into());
        }
        Ok(())
    }
    /// What can be said of `keys`, the shortcut saved in VibeConsole (wispr-flow ticket 08).
    pub fn verdict(&self, keys: &[String]) -> Verdict {
        let approved = match self {
            Self::Portal(Ok(approved)) => Some(approved),
            _ => None,
        };
        if let Err(why) = self.check(keys) {
            return Verdict::Bad(why.to_string(), approved.and_then(Approved::named));
        }
        match self {
            Self::Any => Verdict::Fine,
            Self::Portal(_) if keys.is_empty() => Verdict::Fine,
            Self::Unknown(why) => Verdict::Unverified(format!(
                "whether this desktop lets Flow use a shortcut ({why})"
            )),
            Self::Portal(Err(why)) => Verdict::Unverified(format!(
                "whether the desktop approved the same shortcut for Flow ({why})"
            )),
            Self::Portal(Ok(approved)) => approved.compare(keys),
        }
    }
}
/// doctor's line for the saved push-to-talk shortcut `keys`, as the desktop takes it: a
/// `Problem · ` when Flow can't hear it, None when nothing need be said.
pub fn shortcut_line(desktop: &Shortcuts, keys: &[String]) -> Option<String> {
    let keys_shown = keys.join("+");
    match desktop.verdict(keys) {
        Verdict::Bad(why, _) => Some(format!("Problem · Flow shortcut: {why}")),
        Verdict::Unverified(why) => {
            Some(format!("Flow shortcut {keys_shown}: not verified: {why}"))
        }
        Verdict::Fine if matches!(desktop, Shortcuts::Portal(_)) => Some(format!(
            "Flow shortcut {keys_shown}: the desktop approved it for Flow's push-to-talk"
        )),
        Verdict::Fine => None,
    }
}
/// See [`Shortcuts::verdict`].
#[derive(Debug, PartialEq)]
pub enum Verdict {
    /// Nothing against it.
    Fine,
    /// What isn't known, and why.
    Unverified(String),
    /// Flow can't hear it: why, and the shortcut the desktop approved, when known.
    Bad(String, Option<String>),
}
/// wispr-flow ticket 08: the push-to-talk shortcuts the desktop approved for Flow. They, not
/// the keys set in Flow, are what starts dictation: the desktop's dialog lets the user change
/// what Flow asked for.
#[derive(Clone, Debug, PartialEq)]
pub struct Approved {
    /// In VibeConsole's key names.
    pub bindings: Vec<Vec<String>>,
    /// Those with a key VibeConsole has no name for, as the desktop spells them.
    pub unread: Vec<String>,
    /// Whether a letter or sign is surely on the key VibeConsole names after it: only the US
    /// layout is set up.
    pub us_layout: bool,
    /// Whether keyboard options may move keys (Alt and Super swapped, say).
    pub remapped: bool,
}
impl Approved {
    /// `Ctrl+Space or F9`.
    pub fn shown(&self) -> String {
        let unread = self.unread.iter().cloned();
        (self.named().into_iter().chain(unread).collect::<Vec<_>>()).join(" or ")
    }
    /// Those VibeConsole can record.
    fn named(&self) -> Option<String> {
        let named: Vec<_> = self.bindings.iter().map(|keys| keys.join("+")).collect();
        (!named.is_empty()).then(|| named.join(" or "))
    }
    /// Fine or bad only when that is certain of the keys themselves, not just their names.
    fn compare(&self, keys: &[String]) -> Verdict {
        // A letter or sign moves with the layout; Space, F9 or Caps Lock don't.
        let moves = |keys: &[&str]| {
            let groups = crate::mappings::key_groups();
            let of = |name| {
                groups
                    .iter()
                    .any(|(g, all)| *g == name && all.iter().any(|k| keys.contains(&k.as_str())))
            };
            of("Letters") || of("Numbers") || of("Punctuation")
        };
        let saved = normalized(keys);
        // The right Alt is AltGr on many layouts.
        let saved_moves = moves(&saved.1) || keys.iter().any(|k| k == "RightAlt");
        let mut unsure = (self.unread.first())
            .map(|other| format!("VibeConsole has no name for a key in {other}"));
        for binding in self.bindings.iter().map(|keys| normalized(keys)) {
            let same = binding == saved;
            if same && (self.us_layout || !saved_moves) && !self.remapped {
                return Verdict::Fine;
            }
            if !self.us_layout
                && (same || binding.0 == saved.0 && moves(&binding.1) && moves(&saved.1))
            {
                unsure = Some("other keyboard layouts may have these keys elsewhere".into());
            }
        }
        if self.remapped {
            unsure = Some("GNOME's keyboard options may move keys".into());
        }
        match unsure {
            Some(why) => Verdict::Unverified(format!(
                "whether {} is the shortcut the desktop approved for Flow, {} ({why})",
                keys.join("+"),
                self.shown()
            )),
            None => Verdict::Bad(
                format!(
                    "Hold to talk holds {}, but the desktop approved {} for Flow's push-to-talk",
                    keys.join("+"),
                    self.shown()
                ),
                Some(self.shown()),
            ),
        }
    }
}
/// The modifiers, sorted, and the other keys. The desktop doesn't tell a left modifier from a
/// right one.
pub(crate) fn normalized(keys: &[String]) -> (Vec<&str>, Vec<&str>) {
    let (mut modifiers, rest): (Vec<_>, Vec<_>) = (keys.iter())
        .map(|k| (k.strip_prefix("Right").filter(|m| is_modifier(m))).unwrap_or(k))
        .partition(|k| is_modifier(k));
    modifiers.sort_unstable();
    (modifiers, rest)
}
fn is_modifier(key: &str) -> bool {
    crate::mappings::NAMED_KEYS[..8].contains(&key)
}
/// Whether `keys` are modifiers and nothing else: the only shortcuts a desktop may refuse.
pub fn only_modifiers(keys: &[String]) -> bool {
    !keys.is_empty() && keys.iter().all(|k| is_modifier(k))
}

pub(crate) const CANCELLED: &str = "Flow operation cancelled; output remains paused";
pub const DEFERRED: &str = "Flow repair deferred";
/// Whether a running Flow may be quit. `recording` proves activity; its absence can't rule
/// out pending transcription, so the user must have `confirmed` too.
pub(crate) fn guard_quit(recording: bool, confirmed: bool) -> Result<()> {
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

    /// wispr-flow ticket 08: only a shortcut that can't be any approved one is bad, and both are
    /// named. Left and right modifiers are one to the desktop; on another layout a letter may
    /// be the same key by another name; a key VibeConsole has no name for can't be told.
    #[test]
    fn a_shortcut_is_bad_only_when_the_desktop_approved_others() {
        let keys = |s: &str| crate::mappings::parse_shortcut(s).unwrap();
        let with = |saved: &str, approved: &[&str], unread: &[&str], us_layout, remapped| {
            let approved = Approved {
                bindings: approved.iter().map(|s| keys(s)).collect(),
                unread: unread.iter().map(|s| s.to_string()).collect(),
                us_layout,
                remapped,
            };
            Shortcuts::Portal(Ok(approved)).verdict(&keys(saved))
        };
        let said = |saved: &str, approved: &[&str], unread: &[&str], us_layout| {
            with(saved, approved, unread, us_layout, false)
        };
        for (saved, approved) in [
            ("Ctrl+Space", &["Ctrl+Space"][..]),
            ("RightCtrl+Space", &["Ctrl+Space"]),
            ("CapsLock", &["Ctrl+Space", "CapsLock"]),
        ] {
            assert_eq!(said(saved, approved, &[], true), Verdict::Fine, "{saved}");
            let unread = said(saved, approved, &["<Hyper>x"], false);
            assert_eq!(unread, Verdict::Fine, "{saved}: one match is enough");
        }
        for saved in ["Shift+Ctrl+D", "RightAlt+Space"] {
            let approved = ["Ctrl+Shift+D", "Alt+Space"];
            assert_eq!(said(saved, &approved, &[], true), Verdict::Fine, "{saved}");
        }
        for (saved, us) in [
            ("Alt+Space", true),
            ("Alt+Space", false),
            ("Ctrl+Shift+Space", true),
            ("CapsLock", false),
            ("Ctrl+D", false),
        ] {
            let Verdict::Bad(why, Some(fix)) = said(saved, &["Ctrl+Space"], &[], us) else {
                panic!("{saved}: not bad")
            };
            assert!(
                why.contains(&keys(saved).join("+")) && why.contains("Ctrl+Space"),
                "{why}"
            );
            assert_eq!(fix, "Ctrl+Space");
        }
        assert!(matches!(
            said("Ctrl+A", &["Ctrl+Q"], &[], true),
            Verdict::Bad(..)
        ));
        for (found, why) in [
            (said("Ctrl+A", &["Ctrl+Q"], &[], false), "layout"),
            // The same name isn't the same key there: Z and Y swap on a German layout, and the
            // right Alt is AltGr.
            (said("Ctrl+Z", &["Ctrl+Z"], &[], false), "layout"),
            (said("RightAlt+Space", &["Alt+Space"], &[], false), "layout"),
            // Alt and Super may be swapped: neither a match nor a difference is certain.
            (
                with("Alt+Space", &["Meta+Space"], &[], true, true),
                "keyboard options",
            ),
            (
                with("Alt+Space", &["Alt+Space"], &[], true, true),
                "keyboard options",
            ),
            (
                said("Alt+Space", &["Ctrl+Space"], &["<Hyper>x"], true),
                "<Hyper>x",
            ),
            (
                Shortcuts::Portal(Err("denied".into())).verdict(&keys("Alt+Space")),
                "denied",
            ),
            (
                Shortcuts::Unknown("no portal".into()).verdict(&keys("Alt+Space")),
                "no portal",
            ),
        ] {
            let Verdict::Unverified(said) = found else {
                panic!("{why}: {found:?}")
            };
            assert!(said.contains(why), "{said}");
        }
        assert_eq!(Shortcuts::Any.verdict(&keys("Alt+Space")), Verdict::Fine);
        // Modifiers alone are refused as before, and the approved one is the way out.
        let shift = Shortcuts::Portal(Ok(Approved {
            bindings: vec![keys("Ctrl+Space")],
            unread: Vec::new(),
            us_layout: true,
            remapped: false,
        }));
        let Verdict::Bad(why, fix) = shift.verdict(&keys("Shift")) else {
            panic!("Shift")
        };
        assert!(why.contains("modifiers alone"), "{why}");
        assert_eq!(fix.as_deref(), Some("Ctrl+Space"));
        // One VibeConsole can't record isn't offered.
        let Verdict::Bad(_, fix) = said("Shift", &[], &["<Hyper>x"], true) else {
            panic!("Shift")
        };
        assert_eq!(fix, None);
        // Nothing recorded: nothing to compare.
        let unread = Shortcuts::Portal(Err("denied".into()));
        assert_eq!(unread.verdict(&[]), Verdict::Fine);
    }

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
            // v9 ticket 05: the stage by name, and its one recovery, which closes no other app.
            let (stage, recovery) = match done {
                1 | 2 => ("shutdown", "quit Wispr Flow from its tray icon"),
                3 => ("launch", "open Wispr Flow from the app grid"),
                _ => (
                    "helper startup",
                    "wait a few seconds; if 8 System › Dictation health",
                ),
            };
            let said = format!("Stage: {stage}. Recovery: {recovery}");
            assert!(error.contains(&said), "{error}");
            assert_eq!(error.matches("Recovery:").count(), 1, "{error}");
            assert_eq!(steps, all[..done], "{error}");
            // The same when Flow wasn't running: only the launch and its wait.
            if done > 2 {
                let (result, steps) = run(Ok(false), bad, cancel);
                assert_eq!(result.unwrap_err(), error);
                assert_eq!(steps, all[2..done], "{error}");
            }
        }
        // v9 ticket 92: a cancel once Flow was asked to quit still reopens it, waits for no
        // helper, and is reported; a Flow that never closes is never opened a second time.
        let (result, steps) = run(Ok(true), None, Some(Quit));
        let error = result.unwrap_err();
        assert!(error.contains("Flow operation cancelled"), "{error}");
        assert_eq!(steps, [Quit, Stopped, Launch]);
        let cancelled = std::cell::Cell::new(false);
        let mut steps = Vec::new();
        let result = repair(
            Ok(true),
            LIMIT,
            &|| cancelled.get(),
            || Ok(()),
            |s| {
                cancelled.set(true);
                steps.push(s);
                Ok(false)
            },
        );
        assert!(result.is_err() && !steps.contains(&Launch), "{steps:?}");
        let (result, steps) = run(Err("not installed".into()), None, None);
        let error = result.unwrap_err();
        let said = "not installed. Stage: discovery. Recovery: open 8 System › Dictation health";
        assert!(error.starts_with(said), "{error}");
        assert!(steps.is_empty());
    }
}

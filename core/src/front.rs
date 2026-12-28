//! v9 ticket 181: a Go to, Jump, Next, Previous or New action brings its app to the front first.
//!
//! ```text
//! press ─▶ release held keys, drain queued input (the session, on an empty tap request)
//!       ─▶ claim the app's desktop ID (the session's own focus change then cancels nothing)
//!       ─▶ window extension: State, then Apply count when focused, Apply restore otherwise
//!       ─▶ Focused, until it names that desktop ID ─▶ act (keys: Focused once more first)
//! ```
//!
//! Keys go only to a window seen in front. A desktop ID with no window, two apps' windows, two
//! windows of the app or a focus that isn't confirmed: why, and no keys. Without the window
//! extension, non-key actions and links still run, with a notice. An app with no window is
//! started first (v9 ticket 182, `open_forward` in `actions.rs`).

use crate::Result;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

/// How long the app gets to take focus once restored.
const CONFIRM: Duration = Duration::from_millis(1500);
/// How often Focused is asked meanwhile.
const EVERY: Duration = Duration::from_millis(50);

/// In every notice of an action whose app isn't in front.
pub(crate) const NOT_FORWARD: &str = "could not be brought forward";
/// The notice an action's result `said` ends with, if its app isn't in front.
pub(crate) fn notice_in(said: &str) -> Option<&str> {
    let at = said.rfind(NOT_FORWARD)?;
    Some(&said[said[..at].rfind("; ").map_or(0, |i| i + 2)..])
}

/// What bringing an app forward came to.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Front {
    /// It is the focused app now, by this desktop ID.
    Ready(String),
    /// It has no open window (none of its desktop IDs has one).
    Closed,
    /// No desktop entry of it is installed (a terminal-only herdr): nothing to bring forward.
    NoEntry,
    /// Why it isn't in front, in a few words.
    Not(String),
    /// The window extension couldn't be asked (or gave no answer it can be read by).
    Unavailable(String),
}
impl Front {
    /// Why keys for `app` aren't sent; None: they may be.
    pub fn withheld(&self, app: &str) -> Option<String> {
        let why = match self {
            Self::Ready(_) => return None,
            Self::Closed => format!("{app} has no open window"),
            Self::NoEntry => format!("no desktop entry for {app} was found"),
            Self::Not(why) | Self::Unavailable(why) => why.clone(),
        };
        Some(format!(
            "{app} wasn't brought to the front ({why}); nothing sent"
        ))
    }
    /// The notice a non-key action or a link adds; None: it was brought forward, or it was
    /// closed or has no desktop entry (the action itself shows it, as before).
    pub fn notice(&self, app: &str) -> Option<String> {
        match self {
            Self::Ready(_) | Self::Closed | Self::NoEntry => None,
            Self::Not(why) | Self::Unavailable(why) => Some(format!("{app} {NOT_FORWARD}: {why}")),
        }
    }
}

/// The desktop ID a running job brings forward: its own focus change cancels nothing.
static CLAIM: Mutex<Option<String>> = Mutex::new(None);
fn claim_lock() -> std::sync::MutexGuard<'static, Option<String>> {
    CLAIM.lock().unwrap_or_else(PoisonError::into_inner)
}
/// The desktop ID the running job brings forward, if one does.
pub fn claimed() -> Option<String> {
    claim_lock().clone()
}
/// The worker, before it moves focus: [`claimed`] names `id` until the job ends.
pub fn claim(id: &str) {
    *claim_lock() = Some(id.to_owned());
}
/// At the end of each job: a later focus change is the user's again.
pub fn unclaim() {
    *claim_lock() = None;
}

fn extension_missing(error: &str) -> bool {
    [
        "ServiceUnknown",
        "not provided",
        "NameHasNoOwner",
        "UnknownMethod",
    ]
    .iter()
    .any(|s| error.contains(s))
}
/// gdbus prints `('focused',)`.
fn state(reply: &str) -> &str {
    reply
        .trim()
        .trim_start_matches("('")
        .trim_end_matches("',)")
}
/// gdbus prints `(uint32 2,)`.
fn windows(reply: &str) -> Option<u32> {
    let reply = reply.trim().strip_prefix('(')?.strip_suffix(",)")?;
    reply.strip_prefix("uint32 ").unwrap_or(reply).parse().ok()
}

/// Brings `app`, known by its desktop `ids`, to the front through the window extension
/// (`gdbus` is one `gdbus` call), and confirms it: `wait` sleeps between Focused asks and fails
/// once the job is cancelled. `claim` is told the desktop ID before anything moves.
pub fn bring(
    app: &str,
    ids: &[String],
    gdbus: &mut dyn FnMut(&[String]) -> Result<String>,
    wait: &mut dyn FnMut(Duration) -> Result<()>,
    claim: &mut dyn FnMut(&str),
) -> Result<Front> {
    if ids.is_empty() {
        return Ok(Front::NoEntry);
    }
    let mut open = Vec::new();
    for id in ids {
        let reply = match gdbus(&crate::actions::windows_call("State", &[id])) {
            Ok(reply) => reply,
            Err(e) if e.to_string().contains("unknown application") => continue,
            Err(e) if extension_missing(&e.to_string()) => {
                return Ok(Front::Unavailable(
                    "the VibeConsole window extension isn't running".into(),
                ));
            }
            Err(e) => return Ok(Front::Unavailable(format!("window extension: {e}"))),
        };
        match state(&reply) {
            "none" => {}
            state @ ("minimized" | "background" | "focused") => {
                open.push((id.as_str(), state == "focused"))
            }
            other => {
                return Ok(Front::Unavailable(format!(
                    "window extension: unexpected window state {other:?}"
                )));
            }
        }
    }
    let (id, focused) = match open.as_slice() {
        [] => return Ok(Front::Closed),
        [one] => *one,
        _ => {
            return Ok(Front::Not(format!(
                "{} desktop entries of {app} have windows, so which one is meant can't be told",
                open.len()
            )));
        }
    };
    claim(id);
    // State names focused when any of the app's windows has focus, and does not say how many
    // windows there are. Count without restore when it is already in front: restore would
    // unminimize siblings and activate windows[0]. Restore when it isn't focused; its reply
    // is the same count. An older extension has no count action: then focus is confirmed as
    // before, and the two-window check waits until that copy is loaded (log out and in).
    let reply = if focused {
        match gdbus(&crate::actions::windows_call("Apply", &[id, "count"])) {
            Ok(reply) => Some(reply),
            Err(e) if e.to_string().contains("unknown action") => None,
            Err(e) => return Ok(Front::Unavailable(format!("window extension: {e}"))),
        }
    } else {
        match gdbus(&crate::actions::windows_call("Apply", &[id, "restore"])) {
            Ok(reply) => Some(reply),
            Err(e) => return Ok(Front::Unavailable(format!("window extension: {e}"))),
        }
    };
    if let Some(reply) = reply {
        match windows(&reply) {
            Some(1) => {}
            Some(0) => return Ok(Front::Closed),
            Some(n) => {
                return Ok(Front::Not(format!(
                    "it has {n} windows, so which one is meant can't be told"
                )));
            }
            None => {
                return Ok(Front::Unavailable(format!(
                    "window extension: unexpected window-count reply {:?}",
                    reply.trim()
                )));
            }
        }
    }
    let mut waited = Duration::ZERO;
    loop {
        match crate::actions::focused_app(&mut *gdbus) {
            Ok(Some(now)) if now == id => return Ok(Front::Ready(id.to_owned())),
            Ok(_) => {}
            Err(e) => return Ok(Front::Unavailable(e.to_string())),
        }
        if waited >= CONFIRM {
            return Ok(Front::Not("its window didn't take focus".into()));
        }
        wait(EVERY)?;
        waited += EVERY;
    }
}

/// v9 ticket 182: whether any of `ids` has a window, asked without moving one.
pub(crate) fn is_open(ids: &[String], gdbus: &mut dyn FnMut(&[String]) -> Result<String>) -> bool {
    ids.iter().any(|id| {
        gdbus(&crate::actions::windows_call("State", &[id]))
            .is_ok_and(|said| matches!(state(&said), "minimized" | "background" | "focused"))
    })
}

/// The installed desktop IDs of `app`, one of [`crate::actions::AGENT_APPS`], by desktop ID.
pub fn installed_ids(app: &str) -> Vec<String> {
    let listed = crate::system::desktop::listed().unwrap_or_default();
    ids_of(app, listed.iter().map(|(_, path)| path.as_str()))
}
/// v9 ticket 182: the desktop ID and path of the entry that starts the app known by `ids`.
/// None: only hidden ones, such as a link handler, which can't be launched.
/// ponytail: of several (a stable and a beta) the first; ask which if that is ever the wrong one.
pub(crate) fn entry(ids: &[String]) -> Option<(String, String)> {
    let listed = crate::system::desktop::listed().unwrap_or_default();
    (listed.into_iter())
        .filter_map(|(_, path)| Some((crate::actions::desktop_id(&path)?, path)))
        .find(|(id, _)| ids.contains(id))
}
fn ids_of<'a>(app: &str, paths: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut ids = paths
        .filter_map(crate::actions::desktop_id)
        .filter(|id| crate::actions::agent_app_id(id) == Some(app))
        .collect::<Vec<_>>();
    ids.dedup();
    ids
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    const T3: &str = "com.t3tools.T3Code.desktop";

    /// A window extension stand-in: `states` per desktop ID, the windows a restore or count
    /// reports, and the Focused answers in turn (the last one repeats).
    struct Desktop {
        states: Vec<(&'static str, &'static str)>,
        restored: u32,
        focused: Vec<&'static str>,
        calls: Vec<String>,
        /// An older copy without Apply count.
        no_count: bool,
    }
    impl Desktop {
        fn new(states: &[(&'static str, &'static str)], focused: &[&'static str]) -> Self {
            Self {
                states: states.to_vec(),
                restored: 1,
                focused: focused.to_vec(),
                calls: Vec::new(),
                no_count: false,
            }
        }
        fn call(&mut self, argv: &[String]) -> Result<String> {
            let at = argv.iter().position(|a| a == "--method").unwrap() + 1;
            let method = argv[at..].to_vec();
            let name = method[0].trim_start_matches("org.vibeconsole.Windows.");
            self.calls
                .push(method.join(" ").replace("org.vibeconsole.Windows.", ""));
            match name {
                "State" => {
                    let state = self.states.iter().find(|(id, _)| *id == method[1]);
                    match state {
                        Some((_, "no extension")) => {
                            Err("GDBus.Error:org.freedesktop.DBus.Error.ServiceUnknown".into())
                        }
                        Some((_, state)) => Ok(format!("('{state}',)\n")),
                        None => {
                            Err(format!("GDBus.Error: unknown application {}", method[1]).into())
                        }
                    }
                }
                "Apply" => {
                    if method.get(2).map(String::as_str) == Some("count") && self.no_count {
                        Err("GDBus.Error:unknown action count".into())
                    } else {
                        Ok(format!("(uint32 {},)\n", self.restored))
                    }
                }
                "Focused" => {
                    let now = match self.focused.len() {
                        0 => "",
                        1 => self.focused[0],
                        _ => self.focused.remove(0),
                    };
                    Ok(format!("('{now}',)\n"))
                }
                other => panic!("unexpected method {other}"),
            }
        }
    }
    fn bring_with(desktop: &RefCell<Desktop>, ids: &[&str]) -> (Front, Vec<String>, u32) {
        let ids = ids.iter().map(|id| id.to_string()).collect::<Vec<_>>();
        let waits = RefCell::new(0);
        let claimed = RefCell::new(Vec::new());
        let front = bring(
            "T3 Code",
            &ids,
            &mut |argv| desktop.borrow_mut().call(argv),
            &mut |_| {
                *waits.borrow_mut() += 1;
                Ok(())
            },
            &mut |id| claimed.borrow_mut().push(id.to_owned()),
        )
        .unwrap();
        let calls = desktop.borrow().calls.clone();
        let _ = claimed;
        (front, calls, waits.into_inner())
    }

    /// A minimized app is restored, then confirmed in front before anything acts.
    #[test]
    fn a_minimized_app_is_restored_and_confirmed_before_it_is_ready() {
        let desktop = RefCell::new(Desktop::new(
            &[(T3, "minimized")],
            &["org.gnome.Ptyxis.desktop", T3],
        ));
        let (front, calls, waits) = bring_with(&desktop, &[T3]);
        assert_eq!(front, Front::Ready(T3.into()));
        assert_eq!(
            calls,
            [
                format!("State {T3}"),
                format!("Apply {T3} restore"),
                "Focused".into(),
                "Focused".into()
            ]
        );
        assert_eq!(waits, 1);
        assert_eq!(front.withheld("T3 Code"), None);
        assert_eq!(front.notice("T3 Code"), None);
    }

    /// Already focused with one window: count without restore, then Focused confirms.
    #[test]
    fn a_focused_app_is_only_confirmed() {
        let desktop = RefCell::new(Desktop::new(&[(T3, "focused")], &[T3]));
        let (front, calls, _) = bring_with(&desktop, &[T3]);
        assert_eq!(front, Front::Ready(T3.into()));
        assert_eq!(
            calls,
            [
                format!("State {T3}"),
                format!("Apply {T3} count"),
                "Focused".into()
            ]
        );
        assert_eq!(front.withheld("T3 Code"), None);
    }

    /// Already focused with two windows: which one is meant can't be told, so keys are withheld.
    /// Count does not restore, so focus is not moved to windows[0].
    #[test]
    fn an_already_focused_app_with_two_windows_is_ambiguous() {
        let desktop = RefCell::new(Desktop::new(&[(T3, "focused")], &[T3]));
        desktop.borrow_mut().restored = 2;
        let (front, calls, _) = bring_with(&desktop, &[T3]);
        assert_eq!(
            front,
            Front::Not("it has 2 windows, so which one is meant can't be told".into())
        );
        assert_eq!(calls, [format!("State {T3}"), format!("Apply {T3} count")]);
        assert!(!calls.iter().any(|c| c.contains("restore")), "{calls:?}");
        assert!(!calls.contains(&"Focused".to_string()), "{calls:?}");
        assert_eq!(
            front.withheld("T3 Code").unwrap(),
            "T3 Code wasn't brought to the front (it has 2 windows, so which one is meant can't be told); nothing sent"
        );
    }

    /// An older extension has no count action: a focused app is still confirmed, unrestored.
    #[test]
    fn an_older_extension_still_confirms_a_focused_app() {
        let desktop = RefCell::new(Desktop::new(&[(T3, "focused")], &[T3]));
        desktop.borrow_mut().no_count = true;
        let (front, calls, _) = bring_with(&desktop, &[T3]);
        assert_eq!(front, Front::Ready(T3.into()));
        assert_eq!(
            calls,
            [
                format!("State {T3}"),
                format!("Apply {T3} count"),
                "Focused".into()
            ]
        );
        assert!(!calls.iter().any(|c| c.contains("restore")), "{calls:?}");
    }

    /// Focus that never comes, two windows, two apps' windows, no window and no extension: each
    /// says why, and keys are withheld.
    #[test]
    fn unconfirmed_or_ambiguous_focus_withholds_keys_and_says_why() {
        let never = RefCell::new(Desktop::new(
            &[(T3, "background")],
            &["org.gnome.Ptyxis.desktop"],
        ));
        let (front, _, waits) = bring_with(&never, &[T3]);
        assert_eq!(front, Front::Not("its window didn't take focus".into()));
        assert_eq!(waits, 30);
        assert_eq!(
            front.withheld("T3 Code").unwrap(),
            "T3 Code wasn't brought to the front (its window didn't take focus); nothing sent"
        );

        let two = RefCell::new(Desktop::new(&[(T3, "minimized")], &[T3]));
        two.borrow_mut().restored = 2;
        let (front, calls, _) = bring_with(&two, &[T3]);
        assert_eq!(
            front,
            Front::Not("it has 2 windows, so which one is meant can't be told".into())
        );
        assert!(!calls.contains(&"Focused".to_string()), "{calls:?}");

        let nightly = "appimagekit_99c9-T3_Code__Nightly_.desktop";
        let both = RefCell::new(Desktop::new(
            &[(T3, "background"), (nightly, "minimized")],
            &[T3],
        ));
        let (front, calls, _) = bring_with(&both, &[T3, nightly]);
        assert!(
            matches!(&front, Front::Not(why) if why.contains("2 desktop entries")),
            "{front:?}"
        );
        assert!(!calls.iter().any(|c| c.starts_with("Apply")), "{calls:?}");

        // An unknown ID is skipped; the other one is used.
        let one = RefCell::new(Desktop::new(&[(nightly, "minimized")], &[nightly]));
        let (front, _, _) = bring_with(&one, &[T3, nightly]);
        assert_eq!(front, Front::Ready(nightly.into()));

        let closed = RefCell::new(Desktop::new(&[(T3, "none")], &[]));
        let (front, calls, _) = bring_with(&closed, &[T3]);
        assert_eq!(front, Front::Closed);
        assert_eq!(calls, [format!("State {T3}")]);
        assert_eq!(front.notice("T3 Code"), None); // the action opens it, as before
        assert!(front.withheld("T3 Code").is_some());

        let missing = RefCell::new(Desktop::new(&[(T3, "no extension")], &[]));
        let (front, _, _) = bring_with(&missing, &[T3]);
        assert_eq!(
            front.notice("Orca").unwrap(),
            "Orca could not be brought forward: the VibeConsole window extension isn't running"
        );
        assert!(front.withheld("Orca").unwrap().ends_with("; nothing sent"));

        let (front, calls, _) = bring_with(&RefCell::new(Desktop::new(&[], &[])), &[]);
        assert_eq!((front.clone(), calls), (Front::NoEntry, vec![]));
        assert_eq!(front.notice("herdr"), None);
        assert_eq!(
            front.withheld("T3 Code").unwrap(),
            "T3 Code wasn't brought to the front (no desktop entry for T3 Code was found); nothing sent"
        );
    }

    /// The window came forward but the focused app can't be read: never taken as in front.
    #[test]
    fn a_focused_app_that_cant_be_read_withholds_keys_and_says_so() {
        let desktop = RefCell::new(Desktop::new(&[(T3, "minimized")], &["../x; rm"]));
        let (front, _, _) = bring_with(&desktop, &[T3]);
        assert!(matches!(front, Front::Unavailable(_)), "{front:?}");
        let why = front.withheld("T3 Code").unwrap();
        assert!(why.contains("focused app unavailable"), "{why}");
        assert!(why.ends_with("nothing sent"), "{why}");
    }

    /// The claim names the desktop ID being brought forward, before it moves.
    #[test]
    fn the_desktop_id_is_claimed_before_the_restore() {
        let desktop = RefCell::new(Desktop::new(&[(T3, "minimized")], &[T3]));
        let order = RefCell::new(Vec::new());
        bring(
            "T3 Code",
            &[T3.into()],
            &mut |argv| {
                let said = desktop.borrow_mut().call(argv);
                order
                    .borrow_mut()
                    .push(desktop.borrow().calls.last().unwrap().clone());
                said
            },
            &mut |_| Ok(()),
            &mut |id| order.borrow_mut().push(format!("claim {id}")),
        )
        .unwrap();
        let order = order.into_inner();
        assert_eq!(order[1], format!("claim {T3}"));
        assert!(order[2].starts_with("Apply"));
        claim(T3);
        assert_eq!(claimed().as_deref(), Some(T3));
        unclaim();
        assert_eq!(claimed(), None);
    }

    /// A cancelled job stops waiting for focus.
    #[test]
    fn a_cancel_stops_the_wait() {
        let desktop = RefCell::new(Desktop::new(&[(T3, "background")], &[""]));
        let result = bring(
            "T3 Code",
            &[T3.into()],
            &mut |argv| desktop.borrow_mut().call(argv),
            &mut |_| Err("cancelled".into()),
            &mut |_| {},
        );
        assert_eq!(result.unwrap_err().to_string(), "cancelled");
    }

    #[test]
    fn installed_ids_are_matched_by_desktop_id_never_by_name() {
        let paths = [
            "/usr/share/applications/orca.desktop", // GNOME's screen reader
            "/opt/apps/applications/orca-ide.desktop",
            "/home/u/.local/share/applications/appimagekit_99c9-T3_Code__Nightly_.desktop",
            "/usr/share/applications/com.t3tools.T3Code.desktop",
        ];
        assert_eq!(ids_of("Orca", paths.into_iter()), ["orca-ide.desktop"]);
        assert_eq!(
            ids_of("T3 Code", paths.into_iter()),
            [
                "appimagekit_99c9-T3_Code__Nightly_.desktop",
                "com.t3tools.T3Code.desktop"
            ]
        );
    }
}

//! Wispr Flow dictation: starting or repairing Flow against VibeConsole's keyboard, the
//! login service's rescue when Flow work ends without it (v7.7 tickets 214, 241, 242), and
//! the Start Wispr Flow setting.
//!
//! The fields are private, so the rules live here: one Flow job at a time, at most one
//! automatic repair until Flow is started by hand, and the `doctor` note kept in step with
//! what was last learned. `Terminal` does the pausing, resuming and showing.

use super::FLOW_DEAF;
use crate::Result;
use std::{
    path::{Path, PathBuf},
    sync::mpsc,
    time::{Duration, Instant},
};

#[cfg(test)]
type HealthReader = dyn FnMut(&crate::mappings::Config) -> mpsc::Receiver<Vec<String>>;

pub(super) struct Dictation {
    /// A Flow request is running; output stays paused until it ends.
    pending: bool,
    /// Return to running once it ends (the session was running when it began).
    resume: bool,
    /// The last Flow request failed.
    failed: bool,
    /// v7.7 ticket 214: the login service resumes without Flow having the keyboard: why.
    rescue: Option<String>,
    /// v7.7 ticket 241: one automatic repair is due; `auto_repaired` stops a second one until
    /// Flow is started by hand.
    repair_due: bool,
    auto_repaired: bool,
    /// v9 ticket 92: a cancelled repair may have just opened Flow: when to ask again whether
    /// it hears, before the due repair.
    recheck_at: Option<Instant>,
    /// The Start Wispr Flow with VibeConsole setting, from the config.
    start_enabled: bool,
    /// Startup found Wispr Flow isn't installed.
    missing: bool,
    /// How Flow is asked about. Tests swap these through `cfg(test)` setters below.
    hears: fn(&Path) -> Result<bool>,
    installed: fn() -> Result<bool>,
    running: fn() -> Result<bool>,
    pub(super) check_quit: fn() -> Result<()>,
    /// v9 ticket 63: the same with nobody asked: not knowing is a no.
    pub(super) check_quit_unasked: fn() -> Result<()>,
    ready_as_is: fn() -> Result<Option<bool>>,
    /// v9 ticket 95: whether the desktop opens the same Flow at login.
    opens_at_login: fn() -> bool,
    /// This run has asked that: only its first try waits for that Flow. The next comes 5 s
    /// later, as long as the wait itself.
    login_asked: bool,
    pub(super) shortcuts: crate::flow::ShortcutProbe,
    #[cfg(test)]
    pub(super) health: Box<HealthReader>,
    pub(super) clashes: fn(&[String]) -> Vec<String>,
    /// How the last Flow request of this session ended, in its own words.
    last: Option<String>,
    /// What `shortcuts` last answered, and the question in flight (wispr-flow ticket 03).
    desktop: crate::flow::Shortcuts,
    asked: Option<std::sync::mpsc::Receiver<crate::flow::Shortcuts>>,
    asked_at: Option<Instant>,
    /// Where the service notes for `doctor` that Flow can't hear the keyboard (tests: a
    /// temporary folder, or None).
    marker: Option<PathBuf>,
}

/// Why output resumes after a cancelled Flow request.
pub(super) const WORK_CANCELLED: &str = "Flow work cancelled";

/// What a cancel found.
pub(super) enum Cancelled {
    /// No Flow request was running.
    Nothing,
    /// The login service resumes once the work has stopped (no one is there to select Run).
    Resumes,
    /// Output stays paused until Run.
    Paused,
}

impl Default for Dictation {
    fn default() -> Self {
        Self {
            #[cfg(not(test))]
            check_quit: || crate::flow::check_quit(true, &|| false),
            #[cfg(test)]
            check_quit: || Ok(()),
            #[cfg(not(test))]
            check_quit_unasked: crate::flow::check_quit_unasked,
            #[cfg(test)]
            check_quit_unasked: || Ok(()),
            pending: false,
            resume: false,
            failed: false,
            rescue: None,
            repair_due: false,
            recheck_at: None,
            auto_repaired: false,
            start_enabled: true,
            missing: false,
            #[cfg(not(test))]
            hears: crate::flow::hears,
            #[cfg(test)]
            hears: |_| Err("not checked in tests".into()),
            #[cfg(not(test))]
            installed: crate::flow::installed,
            #[cfg(test)]
            installed: || Ok(false),
            #[cfg(not(test))]
            running: crate::flow::running,
            #[cfg(test)]
            running: || Ok(false),
            #[cfg(not(test))]
            ready_as_is: crate::flow::ready_as_is,
            #[cfg(test)]
            ready_as_is: || Ok(None),
            #[cfg(not(test))]
            opens_at_login: crate::flow::opens_at_login,
            #[cfg(test)]
            opens_at_login: || false,
            login_asked: false,
            #[cfg(not(test))]
            shortcuts: crate::flow::shortcuts,
            #[cfg(test)]
            shortcuts: |_| crate::flow::Shortcuts::Unknown("not checked in tests".into()),
            #[cfg(test)]
            health: Box::new(|_| {
                Self::health_reply(vec!["Dictation health: not checked in tests".into()])
            }),
            #[cfg(not(test))]
            clashes: |keys| {
                crate::flow::shortcut_clash_lines(
                    &std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default(),
                    keys,
                    &mut *crate::gamepad::run_program(),
                )
            },
            #[cfg(test)]
            clashes: |_| Vec::new(),
            last: None,
            desktop: crate::flow::Shortcuts::Unknown("not asked yet".into()),
            asked: None,
            asked_at: None,
            #[cfg(not(test))]
            marker: crate::status::state_dir()
                .ok()
                .map(|d| d.join(super::FLOW_MARKER)),
            #[cfg(test)]
            marker: None,
        }
    }
}

impl Dictation {
    /// Read off the session loop so input and releases continue during GNOME queries.
    pub(super) fn health_probe(
        &mut self,
        config: &crate::mappings::Config,
    ) -> std::io::Result<mpsc::Receiver<Vec<String>>> {
        #[cfg(not(test))]
        {
            let config = config.clone();
            let (sender, receiver) = mpsc::channel();
            std::thread::Builder::new().spawn(move || {
                let _ = sender.send(crate::runtime::dictation_health(&config));
            })?;
            Ok(receiver)
        }
        #[cfg(test)]
        {
            Ok((self.health)(config))
        }
    }
    /// What the desktop lets Flow bind, as last answered, and asks again: on a thread, one at
    /// a time and at most every 5 s, so a hung portal never blocks the session loop.
    pub fn desktop_shortcuts(&mut self) -> &crate::flow::Shortcuts {
        use std::sync::mpsc::TryRecvError;
        match self.asked.as_ref().map(|asked| asked.try_recv()) {
            Some(Err(TryRecvError::Empty)) => return &self.desktop,
            Some(Ok(found)) => self.desktop = found,
            Some(Err(TryRecvError::Disconnected)) | None => {}
        }
        self.asked = None;
        if (self.asked_at).is_some_and(|at| at.elapsed() < Duration::from_secs(5)) {
            return &self.desktop;
        }
        self.asked_at = Some(Instant::now());
        let (sender, receiver) = std::sync::mpsc::channel();
        let shortcuts = self.shortcuts;
        std::thread::spawn(move || {
            let _ = sender.send(shortcuts(&mut *crate::gamepad::run_program()));
        });
        self.asked = Some(receiver);
        &self.desktop
    }
    pub fn pending(&self) -> bool {
        self.pending
    }
    pub fn failed(&self) -> bool {
        self.failed
    }
    pub fn start_enabled(&self) -> bool {
        self.start_enabled
    }
    pub fn set_start_enabled(&mut self, on: bool) {
        self.start_enabled = on;
    }
    pub fn missing(&self) -> bool {
        self.missing
    }
    pub fn set_missing(&mut self) {
        self.missing = true;
    }
    /// v7.9 ticket 33: whether Wispr Flow is running.
    pub fn running(&self) -> Result<bool> {
        self.running_probe()()
    }
    /// The same question, to ask on another thread (v9 ticket 05: status rows).
    pub fn running_probe(&self) -> impl Fn() -> Result<bool> + Send + 'static {
        let running = self.running;
        move || {
            running().map_err(|e| {
                format!("Flow process probe: {e}; check the running Flow app and retry").into()
            })
        }
    }
    pub fn installed(&self) -> Result<bool> {
        (self.installed)()
    }
    /// Whether a running Flow can stay as it is (`flow::ready_as_is`): `None` no, or not
    /// running; `Some(false)` still starting.
    pub fn ready_as_is(&self) -> Result<Option<bool>> {
        (self.ready_as_is)()
    }
    /// v9 ticket 95: whether to wait for the Flow the desktop opens at login; true at most
    /// once a run.
    pub fn login_flow_due(&mut self) -> bool {
        !std::mem::replace(&mut self.login_asked, true) && (self.opens_at_login)()
    }

    /// v7.7 ticket 241: a repair started by hand allows one automatic repair again.
    pub fn allow_auto_repair(&mut self) {
        self.auto_repaired = false;
    }
    /// A Flow request was submitted; `resume` when the session was running.
    pub fn started(&mut self, resume: bool) {
        self.pending = true;
        self.resume = resume;
        self.failed = false;
    }
    /// The Flow request ended, saying `said`. When it failed under the login service, output
    /// resumes anyway and the failure is kept as the error.
    pub fn finished(&mut self, ok: bool, service: bool, said: &str) {
        self.last = Some(format!("{}: {said}", if ok { "done" } else { "failed" }));
        self.pending = false;
        self.failed = !ok;
        if ok {
            self.mark(None); // ticket 214: Flow hears the keyboard again
        }
        if !ok && self.resume && service {
            self.rescue = Some("Flow repair failed".into());
        } else {
            self.resume &= ok;
        }
    }
    /// The running Flow request was cancelled (pause or Esc).
    pub fn cancel(&mut self, service: bool) -> Cancelled {
        let rescue = self.pending && self.resume && service;
        let found = if rescue {
            self.rescue = Some(WORK_CANCELLED.into());
            Cancelled::Resumes
        } else if self.pending {
            Cancelled::Paused
        } else {
            Cancelled::Nothing
        };
        self.pending = false;
        self.resume &= rescue;
        found
    }

    /// Output should return to running now: the request ended and the session was running.
    pub fn resume_due(&self) -> bool {
        self.resume && !self.pending
    }
    /// Ends the wait to resume. Returns why Flow work ended without the keyboard, if it did.
    pub fn take_resume(&mut self) -> Option<String> {
        self.resume = false;
        self.rescue.take()
    }

    /// See `recheck_at`.
    pub fn recheck_at(&mut self, at: Option<Instant>) {
        self.recheck_at = at;
    }
    /// Whether the due repair may start at `now`; a Flow that hears by then drops it.
    pub fn repair_ready(&mut self, now: Instant, node: Option<&Path>) -> bool {
        if self.recheck_at.is_some_and(|at| now < at) {
            return false;
        }
        if self.recheck_at.take().is_some() {
            self.repair_due = false;
            self.check_after_rescue(node, WORK_CANCELLED);
        }
        self.repair_due
    }
    /// v7.7 ticket 241: one automatic repair is waiting for output to resume.
    pub fn repair_due(&self) -> bool {
        self.repair_due
    }
    /// The automatic repair is starting: it isn't due any more.
    pub fn repair_starting(&mut self) {
        self.repair_due = false;
    }
    /// Whether the one automatic repair was already tried.
    pub fn auto_repaired(&self) -> bool {
        self.auto_repaired
    }
    /// The automatic repair was tried; no other until Flow is started by hand.
    pub fn repaired_automatically(&mut self) {
        self.auto_repaired = true;
    }

    /// v7.7 ticket 214: after a service resume, whether Flow's helper has `node` open, as
    /// the sentence the resume line ends with (asked, never assumed). A "can't hear" is kept
    /// for `doctor` and, when Flow is installed, makes the one automatic repair due.
    pub fn check_after_rescue(&mut self, node: Option<&Path>, why: &str) -> String {
        let hears = node.map_or(Err("no keyboard yet".into()), |n| (self.hears)(n));
        let flow = match &hears {
            Ok(true) => "Flow has VibeConsole's keyboard".to_owned(),
            Ok(false) => FLOW_DEAF.to_owned(),
            Err(e) => format!("Whether Flow hears VibeConsole's keyboard is unknown: {e}"),
        };
        // v7.7 ticket 241: one automatic repair, only when Flow is installed and the check
        // said it can't hear (never when the check failed), and not after an automatic one.
        if matches!(hears, Ok(false)) && !self.auto_repaired && (self.installed)().unwrap_or(false)
        {
            self.repair_due = true;
        }
        match hears {
            Ok(false) => self.mark(Some(&format!(
                "{FLOW_DEAF} (the login service, after: {why}); select Start or repair Wispr Flow"
            ))),
            Ok(true) => self.mark(None),
            Err(_) => {}
        }
        flow
    }

    /// Keep (Some) or clear the note `doctor` shows about Flow.
    pub fn mark(&self, text: Option<&str>) {
        if let Some(marker) = &self.marker {
            let _ = match text {
                Some(text) => crate::actions::write_atomic(marker, &format!("{text}\n")),
                None => std::fs::remove_file(marker).or(Ok(())),
            };
        }
    }
    /// v9 ticket 05: Dictation health's last line: this session's last Flow request, else
    /// the note doctor keeps.
    pub fn last_repair(&self) -> String {
        match (&self.last, self.note()) {
            (Some(last), _) => format!("Last repair (this session): {last}"),
            (None, Some(note)) => {
                format!("Last repair: none in this session; doctor's note: {note}")
            }
            (None, None) => "Last repair: none in this session".into(),
        }
    }
    /// v7.7 ticket 242: the note `doctor` lists, if one is kept.
    pub fn note(&self) -> Option<String> {
        let note = std::fs::read_to_string(self.marker.as_ref()?).ok()?;
        Some(note.trim().to_owned()).filter(|n| !n.is_empty())
    }
}

/// Tests: fake what the real system would answer, and set up states directly.
#[cfg(test)]
impl Dictation {
    pub fn fake_hears(&mut self, hears: fn(&Path) -> Result<bool>) {
        self.hears = hears;
    }
    pub fn fake_installed(&mut self, installed: fn() -> Result<bool>) {
        self.installed = installed;
    }
    pub fn fake_running(&mut self, running: fn() -> Result<bool>) {
        self.running = running;
    }
    pub fn fake_ready_as_is(&mut self, ready: fn() -> Result<Option<bool>>) {
        self.ready_as_is = ready;
    }
    pub fn fake_opens_at_login(&mut self, opens: fn() -> bool) {
        self.opens_at_login = opens;
    }
    pub fn fake_health(&mut self, health: fn(&crate::mappings::Config) -> Vec<String>) {
        self.health = Box::new(move |config| Self::health_reply(health(config)));
    }
    fn health_reply(lines: Vec<String>) -> mpsc::Receiver<Vec<String>> {
        let (sender, receiver) = mpsc::channel();
        sender.send(lines).unwrap();
        receiver
    }
    pub fn fake_shortcuts(&mut self, shortcuts: crate::flow::ShortcutProbe) {
        self.shortcuts = shortcuts;
        self.asked = None;
        self.asked_at = None;
        self.desktop = crate::flow::Shortcuts::Unknown("not asked yet".into());
    }
    pub fn wait_shortcuts(&mut self) {
        if let Some(asked) = self.asked.take() {
            self.desktop = asked.recv().unwrap();
        }
    }
    pub fn set_marker(&mut self, marker: PathBuf) {
        self.marker = Some(marker);
    }
    pub fn set_pending(&mut self, pending: bool) {
        self.pending = pending;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// v7.7 ticket 214: a cancel under the login service still resumes, with why; at a
    /// terminal, output stays paused until Run.
    #[test]
    fn a_cancel_resumes_only_under_the_service() {
        let mut flow = Dictation::default();
        flow.started(true);
        assert!(matches!(flow.cancel(true), Cancelled::Resumes));
        assert!(flow.resume_due());
        assert_eq!(flow.take_resume().as_deref(), Some("Flow work cancelled"));
        flow.started(true);
        assert!(matches!(flow.cancel(false), Cancelled::Paused));
        assert!(!flow.resume_due());
        assert!(matches!(flow.cancel(false), Cancelled::Nothing));
    }

    /// v7.7 ticket 241: Flow can't hear and is installed: one automatic repair, and no
    /// second until a repair is started by hand.
    #[test]
    fn one_automatic_repair_until_started_by_hand() {
        let mut flow = Dictation::default();
        flow.fake_hears(|_| Ok(false));
        flow.fake_installed(|| Ok(true));
        let node = Path::new("/dev/input/event9");
        assert_eq!(flow.check_after_rescue(Some(node), "test"), FLOW_DEAF);
        assert!(flow.repair_due());
        flow.repair_starting();
        flow.repaired_automatically();
        flow.check_after_rescue(Some(node), "test");
        assert!(!flow.repair_due(), "not a second time");
        flow.allow_auto_repair();
        flow.check_after_rescue(Some(node), "test");
        assert!(flow.repair_due());
    }
}

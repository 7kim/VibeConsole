//! Wispr Flow dictation: starting or repairing Flow against VibeConsole's keyboard, the
//! login service's rescue when Flow work ends without it (v7.7 tickets 214, 241, 242), and
//! the Start Wispr Flow setting.
//!
//! The fields are private, so the rules live here: one Flow job at a time, at most one
//! automatic repair until Flow is started by hand, and the `doctor` note kept in step with
//! what was last learned. The shell does the pausing, resuming and showing.

use crate::Result;
use std::{
    path::{Path, PathBuf},
    sync::mpsc,
    time::{Duration, Instant},
};

/// v7.7 ticket 214: the note `doctor` reads from the service, in `status::state_dir()`.
pub const FLOW_MARKER: &str = "flow-deaf";
const FLOW_DEAF: &str = "Flow can't hear VibeConsole's keyboard";

#[cfg(any(test, feature = "fakes"))]
pub type HealthReader = dyn FnMut(&crate::mappings::Config) -> mpsc::Receiver<Vec<String>>;

pub struct Dictation {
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
    /// How Flow is asked about. Tests swap these through setters below.
    hears: fn(&Path) -> Result<bool>,
    installed: fn() -> Result<bool>,
    running: fn() -> Result<bool>,
    pub check_quit: fn() -> Result<()>,
    /// v9 ticket 63: the same with nobody asked: not knowing is a no.
    pub check_quit_unasked: fn() -> Result<()>,
    ready_as_is: fn() -> Result<Option<bool>>,
    /// v9 ticket 95: whether the desktop opens the same Flow at login.
    opens_at_login: fn() -> bool,
    /// This run has asked that: only its first try waits for that Flow. The next comes 5 s
    /// later, as long as the wait itself.
    login_asked: bool,
    pub shortcuts: crate::flow::ShortcutProbe,
    #[cfg(any(test, feature = "fakes"))]
    pub health: Box<HealthReader>,
    pub clashes: fn(&[String]) -> Vec<String>,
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
pub const WORK_CANCELLED: &str = "Flow work cancelled";

/// What a cancel found.
pub enum Cancelled {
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
            #[cfg(not(any(test, feature = "fakes")))]
            check_quit: || crate::flow::check_quit(true, &|| false),
            #[cfg(any(test, feature = "fakes"))]
            check_quit: || Ok(()),
            #[cfg(not(any(test, feature = "fakes")))]
            check_quit_unasked: crate::flow::check_quit_unasked,
            #[cfg(any(test, feature = "fakes"))]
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
            #[cfg(not(any(test, feature = "fakes")))]
            hears: crate::flow::hears,
            #[cfg(any(test, feature = "fakes"))]
            hears: |_| Err("not checked in tests".into()),
            #[cfg(not(any(test, feature = "fakes")))]
            installed: crate::flow::installed,
            #[cfg(any(test, feature = "fakes"))]
            installed: || Ok(false),
            #[cfg(not(any(test, feature = "fakes")))]
            running: crate::flow::running,
            #[cfg(any(test, feature = "fakes"))]
            running: || Ok(false),
            #[cfg(not(any(test, feature = "fakes")))]
            ready_as_is: crate::flow::ready_as_is,
            #[cfg(any(test, feature = "fakes"))]
            ready_as_is: || Ok(None),
            #[cfg(not(any(test, feature = "fakes")))]
            opens_at_login: crate::flow::opens_at_login,
            #[cfg(any(test, feature = "fakes"))]
            opens_at_login: || false,
            login_asked: false,
            #[cfg(not(any(test, feature = "fakes")))]
            shortcuts: crate::flow::shortcuts,
            #[cfg(any(test, feature = "fakes"))]
            shortcuts: |_| crate::flow::Shortcuts::Unknown("not checked in tests".into()),
            #[cfg(any(test, feature = "fakes"))]
            health: Box::new(|_| {
                Self::health_reply(vec!["Dictation health: not checked in tests".into()])
            }),
            #[cfg(not(any(test, feature = "fakes")))]
            clashes: |keys| {
                crate::flow::shortcut_clash_lines(
                    &std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default(),
                    keys,
                    &mut *crate::gamepad::run_program(),
                )
            },
            #[cfg(any(test, feature = "fakes"))]
            clashes: |_| Vec::new(),
            last: None,
            desktop: crate::flow::Shortcuts::Unknown("not asked yet".into()),
            asked: None,
            asked_at: None,
            #[cfg(not(any(test, feature = "fakes")))]
            marker: crate::status::state_dir().ok().map(|d| d.join(FLOW_MARKER)),
            #[cfg(any(test, feature = "fakes"))]
            marker: None,
        }
    }
}

impl Dictation {
    /// Read off the session loop so input and releases continue during GNOME queries.
    pub fn health_probe(
        &mut self,
        config: &crate::mappings::Config,
    ) -> std::io::Result<mpsc::Receiver<Vec<String>>> {
        #[cfg(not(any(test, feature = "fakes")))]
        {
            let config = config.clone();
            let (sender, receiver) = mpsc::channel();
            std::thread::Builder::new().spawn(move || {
                let _ = sender.send(dictation_health(&config));
            })?;
            Ok(receiver)
        }
        #[cfg(any(test, feature = "fakes"))]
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
#[cfg(any(test, feature = "fakes"))]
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

/// Whether VibeConsole may create its keyboard (opened only, none created).
pub fn uinput_line() -> String {
    match crate::uinput::check(Path::new("/")) {
        None => "uinput read/write: ready (no keyboard created)".to_string(),
        Some(access) => format!(
            "uinput permission/device failure: {}; fix it in 8 System › Problems",
            access.explain()
        ),
    }
}
/// v7.9 ticket 106: the app Hold to talk drives, and whether it runs; for Wispr Flow, what
/// `flow::health` finds (wispr-flow tickets 03, 08; v9 ticket 05). Read only. Each line
/// comes with whether it stops dictation working as it is.
pub fn dictation_lines(config: &crate::mappings::Config) -> Vec<(String, bool)> {
    // v7.9 ticket 109: a D-Bus app runs (and listens) when it owns its bus name.
    let running = match config.dictation.bus() {
        Some(app) => {
            crate::actions::bus_owner(app.bus, crate::gamepad::run_program()).map(|o| o.is_some())
        }
        None if config.dictation == crate::mappings::Dictation::Handy => {
            crate::actions::handy_running()
        }
        None => crate::flow::running(),
    };
    let keys = config.talk_shortcut();
    // Not running stops Hold to talk; unknown is said as unknown, not as stopped.
    let stops = matches!(running, Ok(false));
    let mut out = vec![(dictation_line(config.dictation, running), stops)];
    if !config.dictation.repairable() && !keys.is_empty() {
        let name = config.dictation.name();
        let line = format!("Push-to-talk shortcut: {} ({name}'s own)", keys.join("+"));
        out.push((line, false));
    }
    if config.dictation.repairable() {
        let run = &mut *crate::gamepad::run_program();
        let health = crate::flow::health(&config.flow_shortcut, run);
        out.extend(
            health
                .into_iter()
                .map(|line| (line.clone(), crate::flow::blocks(&line))),
        );
    }
    out
}
/// v9 ticket 05: 8 System › Hold to talk › Dictation health's lines: doctor's own words, with
/// whether VibeConsole's keyboard can be made; each that stops dictation is a `Problem · `.
pub fn dictation_health(config: &crate::mappings::Config) -> Vec<String> {
    let uinput = crate::uinput::check(Path::new("/")).is_some();
    let lines = [vec![(uinput_line(), uinput)], dictation_lines(config)].concat();
    (lines.into_iter())
        .map(
            |(line, stops)| match stops && !line.starts_with("Problem · ") {
                true => format!("Problem · {line}"),
                false => line,
            },
        )
        .collect()
}
/// v7.9 ticket 106: doctor's line for the app Hold to talk drives.
fn dictation_line(app: crate::mappings::Dictation, running: Result<bool>) -> String {
    let name = app.name();
    match running {
        Ok(true) => format!("Dictation app: {name} (running)"),
        Ok(false) if let Some(bus) = app.bus() => {
            format!("Dictation app: {name} · process: {}", bus.off)
        }
        Ok(false) => {
            format!("Dictation app: {name} isn't running; Hold to talk is refused until it is")
        }
        Err(error) => format!(
            "Dictation app: {name}: process: whether it's running is unknown: {}",
            crate::unstaged(&error)
        ),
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

    /// v7.9 ticket 106: doctor names the dictation app and whether it's running.
    #[test]
    fn doctor_names_the_dictation_app_and_whether_it_runs() {
        use crate::mappings::Dictation::{Flow, Handy};
        assert_eq!(
            dictation_line(Handy, Ok(true)),
            "Dictation app: Handy (running)"
        );
        assert!(
            dictation_line(Flow, Ok(false)).starts_with("Dictation app: Wispr Flow isn't running")
        );
        assert!(dictation_line(Handy, Err("no /proc".into())).contains("process: "));
        let unowned = crate::actions::bus_owner(crate::actions::OPENWHISPR_BUS, |args| {
            assert_eq!(args.last(), Some(&"com.openwhispr.App"));
            Err("gdbus: Error: GDBus.Error:org.freedesktop.DBus.Error.NameHasNoOwner: The name does not have an owner".into())
        }).map(|owner| owner.is_some());
        assert_eq!(
            dictation_line(crate::mappings::Dictation::OpenWhispr, unowned),
            "Dictation app: OpenWhispr · process: unavailable: OpenWhispr isn't running"
        );
        // v7.9 ticket 109: Vocalinux's bus name unowned: External Activation is off.
        assert_eq!(
            dictation_line(crate::mappings::Dictation::Vocalinux, Ok(false)),
            "Dictation app: Vocalinux · process: unavailable: turn on External Activation in Vocalinux (Settings → Shortcuts)"
        );
    }
}

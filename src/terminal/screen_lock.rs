//! v9 ticket 39: a locked screen pauses the run, in the terminal and the login service alike,
//! so a mapped control never types behind the lock. Held keys are released (a transition);
//! the unlock resumes only a pause the lock made. v9 ticket 47: GNOME's `ActiveChanged` signal
//! is heard as it comes (`gdbus monitor` beside the session, so a slow bus never holds up
//! input); the first state is asked once, and a watcher that ends or says something unknown
//! falls back to asking every [`STATUS_EVERY`], as doctor says. A desktop that doesn't say
//! pauses nothing, and `doctor` names it unavailable. v9 ticket 48: logind's `LockedHint`
//! for the user's display session is asked beside GNOME's, so other desktops pause too;
//! either saying locked pauses. With no GNOME answer no signal comes, so both are asked
//! every [`STATUS_EVERY`].

use super::*;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

/// v9 ticket 47: the note `doctor` reads while the session asks instead of listening, in
/// `status::state_dir()`.
pub const SCREEN_LOCK_MARKER: &str = "screen-lock-asking";

/// v9 ticket 47: `gdbus monitor` on GNOME's screensaver, its lines read beside the session.
struct Watcher {
    #[cfg(not(test))]
    child: std::process::Child,
    lines: Receiver<String>,
}
impl Drop for Watcher {
    fn drop(&mut self) {
        #[cfg(not(test))]
        {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// v9 ticket 48: what each lock source said; an error says why it didn't answer.
#[derive(Debug)]
pub(crate) struct LockSources {
    pub(crate) gnome: std::result::Result<bool, String>,
    pub(crate) logind: std::result::Result<bool, String>,
}
impl LockSources {
    /// Only GNOME's answer (logind not asked): scripted sessions.
    #[cfg(test)]
    pub(crate) fn gnome(answer: Result<bool>) -> Self {
        Self {
            gnome: answer.map_err(|e| e.to_string()),
            logind: Err("not asked".into()),
        }
    }
    /// Locked when either says so; unlocked when one that answers says so and none says
    /// locked; neither answering is an error naming both.
    pub(crate) fn locked(&self) -> std::result::Result<bool, String> {
        match (&self.gnome, &self.logind) {
            (Ok(true), _) | (_, Ok(true)) => Ok(true),
            (Ok(false), _) | (_, Ok(false)) => Ok(false),
            (Err(_), Err(_)) => Err(self.answering()),
        }
    }
    /// Doctor's words for which sources answer.
    fn answering(&self) -> String {
        match (&self.gnome, &self.logind) {
            (Ok(_), Ok(_)) => "GNOME and logind answer".into(),
            (Ok(_), Err(l)) => format!("GNOME answers; logind doesn't ({l})"),
            (Err(g), Ok(_)) => format!("logind answers; GNOME doesn't ({g})"),
            (Err(g), Err(l)) => format!("GNOME doesn't ({g}); logind doesn't ({l})"),
        }
    }
}

/// v9 ticket 48: `user/self`'s display session, from the system bus (the login service has
/// no session of its own, so `session/auto` would name none).
const LOGIND_DISPLAY: [&str; 13] = [
    "gdbus",
    "call",
    "--system",
    "--timeout",
    "2",
    "--dest",
    "org.freedesktop.login1",
    "--object-path",
    "/org/freedesktop/login1/user/self",
    "--method",
    "org.freedesktop.DBus.Properties.Get",
    "org.freedesktop.login1.User",
    "Display",
];
const LOGIND_SESSIONS: &str = "/org/freedesktop/login1/session/";

/// The session path in Display's reply, `(<('2', objectpath '/org/…/session/_32')>,)`, used
/// only when it is one plain name under [`LOGIND_SESSIONS`].
fn display_session(reply: &str) -> std::result::Result<&str, String> {
    let path = (reply.trim().strip_prefix("(<('"))
        .and_then(|rest| rest.split_once("', objectpath '"))
        .and_then(|(_, rest)| rest.strip_suffix("')>,)"))
        .ok_or("unknown Display answer")?;
    let name = path
        .strip_prefix(LOGIND_SESSIONS)
        .ok_or("no display session")?;
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err("no display session".into());
    }
    Ok(path)
}

/// logind's LockedHint for the user's display session; an error says why there is none.
/// Review: a display session that isn't the active one on its seat (another user switched
/// to, a greeter) counts as locked: keys would land in a session the user isn't in.
/// v9 ticket 59: `session` remembers the path between asks (with how many asks it answered),
/// so an ask runs `busctl` alone. It is trusted only while it says active and unlocked; any
/// other answer (gone, unknown, locked, inactive) forgets it and Display is read again in the
/// same ask. Review: and only for [`REMEMBERED_ASKS`], so a Display that moved to another
/// session while the old one stays active (another seat, a remote login) is read within 5 s.
pub(super) fn logind_locked(
    run: &mut dyn FnMut(&[&str]) -> Result<String>,
    session: &mut Option<(String, u8)>,
) -> std::result::Result<bool, String> {
    if let Some((path, asks)) = session.take()
        && asks < REMEMBERED_ASKS
        && session_locked(run, &path) == Ok(false)
    {
        *session = Some((path, asks + 1));
        return Ok(false);
    }
    let reply = run(&LOGIND_DISPLAY).map_err(|e| e.to_string())?;
    let path = display_session(&reply)?;
    let locked = session_locked(run, path)?;
    if !locked {
        *session = Some((path.to_owned(), 1));
    }
    Ok(locked)
}

/// v9 ticket 59 review: the asks one Display reading answers (10 × STATUS_EVERY: 5 s).
const REMEMBERED_ASKS: u8 = 10;

/// Active and LockedHint of one display session (a path [`display_session`] passed).
fn session_locked(
    run: &mut dyn FnMut(&[&str]) -> Result<String>,
    session: &str,
) -> std::result::Result<bool, String> {
    // Review: busctl prints one typed value a line, so no string property can pass for one.
    let both = [
        "busctl",
        "--system",
        "--timeout=2",
        "get-property",
        "org.freedesktop.login1",
        session,
        "org.freedesktop.login1.Session",
        "Active",
        "LockedHint",
    ];
    let reply = run(&both).map_err(|e| e.to_string())?;
    match reply.lines().map(str::trim).collect::<Vec<_>>()[..] {
        ["b false", "b true" | "b false"] => Ok(true),
        ["b true", "b true"] => Ok(true),
        ["b true", "b false"] => Ok(false),
        _ => Err("unknown session answer".into()),
    }
}

/// v9 ticket 48: GNOME's and logind's answers, each through `run`.
/// v9 ticket 59: `session`, logind's display session remembered between asks (None: read).
pub(crate) fn ask_lock_sources(
    run: &mut dyn FnMut(&[&str]) -> Result<String>,
    session: &mut Option<(String, u8)>,
) -> LockSources {
    LockSources {
        gnome: passwords::screen_lock_answer(run(&passwords::SCREEN_LOCK))
            .map_err(|e| e.to_string()),
        logind: logind_locked(run, session),
    }
}

#[derive(Default)]
pub(super) struct ScreenLock {
    /// The desktop's answer on its way.
    answer: Option<Receiver<LockSources>>,
    /// v9 ticket 48: GNOME answered or signalled, so its watcher is trusted and asking stops;
    /// till then (logind alone, or a shell not up yet) both are asked every STATUS_EVERY.
    gnome: bool,
    /// Review: logind said locked at the last answer; a GNOME signal doesn't end that lock.
    logind_locked: bool,
    /// v9 ticket 59: logind's display session path, remembered between asks (each ask runs
    /// beside the session, one at a time).
    logind_session: std::sync::Arc<std::sync::Mutex<Option<(String, u8)>>>,
    asked_at: Option<Instant>,
    /// v9 ticket 47: GNOME's ActiveChanged signal, heard as it comes; None: asked every
    /// STATUS_EVERY instead (`asking` says why), or not started yet.
    watcher: Option<Watcher>,
    asking: Option<String>,
    /// Doctor's note while asking (tests set their own; none by default).
    #[cfg(test)]
    marker: Option<std::path::PathBuf>,
    /// Review: this session wrote the note, so only it removes it.
    marked: bool,
    /// The last answer: None until one came, or when the desktop doesn't say.
    pub(super) locked: Option<bool>,
    /// The unlock resumes on the main screen, as View + Menu does.
    resume: bool,
}
impl Drop for ScreenLock {
    /// Quitting stops the watcher (its own Drop) and clears doctor's note.
    fn drop(&mut self) {
        self.mark(None);
    }
}
impl ScreenLock {
    #[cfg(test)]
    pub(super) fn set_marker(&mut self, marker: std::path::PathBuf) {
        self.marker = Some(marker);
    }
    fn mark(&mut self, why: Option<&str>) {
        if why.is_none() && !std::mem::take(&mut self.marked) {
            return; // not this session's note
        }
        #[cfg(not(test))]
        let marker = crate::status::state_dir().map(|d| d.join(SCREEN_LOCK_MARKER));
        #[cfg(test)]
        let marker = self.marker.as_ref().ok_or(());
        if let Ok(marker) = &marker {
            self.marked = why.is_some();
            let _ = match why {
                Some(why) => crate::actions::write_atomic(marker, &format!("{why}\n")),
                None => std::fs::remove_file(marker).or(Ok(())),
            };
        }
    }
    /// Back to asking, at once (the state may have changed while nothing was heard).
    fn fall_back(&mut self, why: String) {
        self.watcher = None;
        self.asked_at = None;
        self.mark(Some(&why));
        self.asking = Some(why);
    }
}

/// What a `gdbus monitor` line says: Some(locked) for `ActiveChanged`, None for any other
/// line (headers, other signals), Err for an `ActiveChanged` it can't read.
fn heard(line: &str) -> std::result::Result<Option<bool>, ()> {
    const SIGNAL: &str = "/org/gnome/ScreenSaver: org.gnome.ScreenSaver.ActiveChanged";
    match line.trim().strip_prefix(SIGNAL) {
        Some(" (true,)") => Ok(Some(true)),
        Some(" (false,)") => Ok(Some(false)),
        Some(_) => Err(()),
        None => Ok(None),
    }
}

const LOCKED: &str =
    "Paused: the screen is locked; held keys released. It resumes when you unlock.";

impl Terminal {
    fn ask_screen_lock(&mut self) -> Receiver<LockSources> {
        let (send, answer) = channel();
        // Scripted: the answer Host::run would give, kept out of `ran` (a background poll,
        // not a command the session runs for the user).
        #[cfg(test)]
        let _ = send.send(match &mut self.script {
            Some(play) => {
                play.lock_asked += 1;
                match &mut play.lock_runner {
                    Some(run) => ask_lock_sources(
                        &mut **run,
                        &mut self.screen_lock.logind_session.lock().unwrap(),
                    ),
                    None => {
                        LockSources::gnome(play.locked.ok_or_else(|| "no lock scripted".into()))
                    }
                }
            }
            None => LockSources::gnome(Err("gdbus: not started in tests".into())),
        });
        #[cfg(not(test))]
        let session = self.screen_lock.logind_session.clone();
        #[cfg(not(test))]
        std::thread::spawn(move || {
            let mut session = session.lock().unwrap_or_else(|e| e.into_inner());
            let _ = send.send(ask_lock_sources(
                &mut *crate::gamepad::run_program(),
                &mut session,
            ));
            crate::wake::wake();
        });
        answer
    }
    /// v9 ticket 47: `gdbus monitor` on the screensaver, beside the session: it never blocks
    /// input, and dies with the session.
    fn watch_screen_lock(&mut self) -> std::result::Result<Watcher, String> {
        #[cfg(test)]
        {
            let play = (self.script.as_mut()).filter(|play| play.lock_watch);
            let play = play.ok_or("gdbus monitor: not started in tests")?;
            let (send, lines) = channel();
            play.lock_lines = Some(send);
            Ok(Watcher { lines })
        }
        #[cfg(not(test))]
        {
            use std::io::BufRead;
            use std::os::unix::process::CommandExt;
            use std::process::Stdio;
            let mut command = vibeconsole_core::program("gdbus");
            command
                .args(["monitor", "--session", "--dest", "org.gnome.ScreenSaver"])
                .args(["--object-path", "/org/gnome/ScreenSaver"])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            // SAFETY: prctl is async-signal-safe. A session that dies without dropping the
            // watcher (a crash, a signal) takes it along.
            unsafe {
                command.pre_exec(|| {
                    libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                    Ok(())
                });
            }
            let mut child = command.spawn().map_err(|e| format!("gdbus monitor: {e}"))?;
            let out = child.stdout.take().ok_or("gdbus monitor: no output")?;
            let (send, lines) = channel();
            std::thread::spawn(move || {
                for line in std::io::BufReader::new(out).lines() {
                    let Ok(line) = line else { break };
                    if send.send(line).is_err() {
                        return;
                    }
                    crate::wake::wake();
                }
                drop(send); // the session sees it ended
                crate::wake::wake();
            });
            Ok(Watcher { child, lines })
        }
    }
    /// Each tick: what the watcher heard; while asking, the next question once the last is
    /// old (watching, only the first state is asked); then its answer if it came.
    pub(super) fn screen_lock_tick(&mut self) -> Result<()> {
        let now = self.clock.now();
        if self.screen_lock.watcher.is_none() && self.screen_lock.asking.is_none() {
            match self.watch_screen_lock() {
                Ok(watcher) => {
                    self.screen_lock.watcher = Some(watcher);
                    self.screen_lock.mark(None);
                }
                Err(error) => self
                    .screen_lock
                    .fall_back(format!("the lock watcher didn't start: {error}")),
            }
        }
        while let Some(watcher) = &self.screen_lock.watcher {
            let line = match watcher.lines.try_recv() {
                Ok(line) => line,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.screen_lock.fall_back("the lock watcher ended".into());
                    break;
                }
            };
            match heard(&line) {
                Ok(None) => {}
                // A signal is newer than a first answer still on its way.
                Ok(Some(locked)) => {
                    self.screen_lock.answer = None;
                    // Review: while logind says locked, it is still asked and still pauses.
                    let logind = self.screen_lock.logind_locked;
                    self.screen_lock.gnome = !logind;
                    self.screen_lock_seen(Some(locked || logind))?;
                }
                Err(()) => {
                    let line: String = line.chars().filter(|c| !c.is_control()).take(80).collect();
                    (self.screen_lock)
                        .fall_back(format!("the lock watcher printed an unknown line: {line}"));
                }
            }
        }
        // Review: a lock heard while Detect or the speed test ran (or a run resumed behind it)
        // pauses once they end, with no new answer: watching, none may come.
        if self.screen_lock.locked == Some(true) {
            self.screen_lock_seen(Some(true))?;
        }
        // Watching, only until the first state is known (review: a shell not up yet).
        let lock = &self.screen_lock;
        let due = match (&lock.watcher, lock.asked_at) {
            (_, None) => true,
            (Some(_), Some(_)) if lock.gnome => false,
            (_, Some(at)) => now >= at + STATUS_EVERY,
        };
        if lock.answer.is_none() && due {
            self.screen_lock.asked_at = Some(now);
            self.screen_lock.answer = Some(self.ask_screen_lock());
        }
        if let Some(answer) = &self.screen_lock.answer {
            match answer.try_recv() {
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.screen_lock.answer = None,
                Ok(sources) => {
                    self.screen_lock.answer = None;
                    // Review: a lock only logind reports gets no GNOME signal when it ends,
                    // so it is asked again until it does.
                    self.screen_lock.logind_locked = sources.logind == Ok(true);
                    self.screen_lock.gnome = sources.gnome.is_ok() && sources.logind != Ok(true);
                    self.screen_lock_seen(sources.locked().ok())?;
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
            match self.resume_from_tick(ModeCause::Unlocked, PauseCause::UnlockResumeFailed)? {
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
    pub(super) fn screen_lock_seen(&mut self, locked: Option<bool>) -> Result<()> {
        let was = std::mem::replace(&mut self.screen_lock.locked, locked);
        match locked {
            // Every answer while locked: a run resumed behind the lock (View + Menu) pauses again.
            // Every answer while locked: a run resumed behind it pauses again. Detect and the
            // speed test capture every press and send nothing: the answer after them pauses.
            Some(true) if self.wanted_run && !self.modes.detecting() && self.speed.is_none() => {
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

/// v9 ticket 39: doctor's line: whether the desktop says when the screen locks (ticket 48:
/// GNOME and logind).
pub(crate) fn screen_lock_now() -> LockSources {
    ask_lock_sources(&mut *crate::gamepad::run_program(), &mut None)
}
/// v9 ticket 47: the session's note that it asks instead of listening, if one is kept.
pub(crate) fn screen_lock_asking() -> Option<String> {
    let dir = crate::status::state_dir().ok()?;
    let note = std::fs::read_to_string(dir.join(SCREEN_LOCK_MARKER)).ok()?;
    let note: String = note.trim().chars().filter(|c| !c.is_control()).collect();
    Some(note).filter(|n| !n.is_empty())
}
/// v9 ticket 47: `asking` is the session's note ([`screen_lock_asking`]): heard by asking.
/// v9 ticket 48: logind alone is always asked (no signal), and the line names who answers.
pub(crate) fn screen_lock_line(sources: &LockSources, asking: Option<String>) -> String {
    let answering = sources.answering();
    let asked = |why: &str| {
        format!(
            "Screen lock: asked every 0.5 s ({why}); {answering}; VibeConsole pauses while it is locked, but a press just after the lock can still fire"
        )
    };
    match (&sources.gnome, sources.locked(), asking) {
        (_, Err(_), _) => format!(
            "Screen lock: unavailable: the desktop doesn't say whether the screen is locked ({answering}), so mapped controls still fire behind the lock"
        ),
        // Review: a desktop that never sets LockedHint answers false too; doctor can't tell.
        (Err(_), Ok(_), _) => format!(
            "Screen lock: asked every 0.5 s (only logind says, and it sends no signal); {answering}; VibeConsole pauses only if this desktop sets logind's LockedHint, which doctor can't check: lock the screen once and see the run pause"
        ),
        (Ok(_), Ok(_), Some(why)) => asked(&why),
        (Ok(_), Ok(_), None) => format!(
            "Screen lock: available ({answering}; heard the moment the desktop locks; VibeConsole pauses while it is locked)"
        ),
    }
}

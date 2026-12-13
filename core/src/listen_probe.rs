//! v7.9 ticket 24: throwaway prototype. Does a small window VibeConsole opens take focus, get
//! Wispr Flow's text and give focus back? `vibeconsole listen-probe` notes the focused window
//! (window extension), opens the installed terminal running `listen-probe-window`, and reports
//! what it saw. The dictated words are shown only in that window; only their count comes back,
//! or with `--expect "<phrase>"` (ticket 250) only whether they matched it.
use std::path::Path;
use std::time::Duration;

/// The listener's wait for the first text, then the quiet that ends it (the spec's 10 s, 800 ms).
pub const FIRST: Duration = Duration::from_secs(10);
pub const QUIET: Duration = Duration::from_millis(800);
const STEP: Duration = Duration::from_millis(100);

/// The listener: reads until `QUIET` passes with no new text, or `FIRST` with none at all
/// (`None`: nothing heard). `read(limit)` gives the next bytes or `None` when `limit` passed;
/// `show` gets each piece as it arrives.
pub fn listen(
    mut read: impl FnMut(Duration) -> std::io::Result<Option<Vec<u8>>>,
    mut show: impl FnMut(&str),
) -> std::io::Result<Option<String>> {
    let mut text = Vec::new();
    while let Some(bytes) = read(if text.is_empty() { FIRST } else { QUIET })? {
        show(&String::from_utf8_lossy(&bytes));
        text.extend(bytes);
    }
    Ok((!text.is_empty()).then(|| String::from_utf8_lossy(&text).into_owned()))
}

/// v7.9 ticket 250: the phrase `--expect` checks against: 1 to 200 characters on one line,
/// with at least one word. Refused with the reason otherwise.
pub fn expected(phrase: &str) -> crate::Result<&str> {
    let why = if phrase.is_empty() {
        "is empty"
    } else if phrase.chars().count() > 200 {
        "is over 200 characters"
    } else if phrase.chars().any(char::is_control) {
        "isn't one line of text"
    } else if words(phrase).is_empty() {
        "has no words"
    } else {
        return Ok(phrase);
    };
    Err(format!("listen-probe: the expected phrase {why}").into())
}

/// The words alone: lower case, apostrophes dropped, other punctuation a word break, one space
/// between words (Flow adds capitals and full stops; "well-known" is "well known").
fn words(text: &str) -> String {
    let kept: String = text
        .to_lowercase()
        .chars()
        .filter(|c| !matches!(c, '\'' | '’'))
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect();
    kept.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// What the window tells the opener: `nothing heard`, `heard <n>` characters, or with an
/// expected phrase only `matched` or `didn't match`. The heard text itself never.
pub fn answer(heard: Option<&str>, expect: Option<&str>) -> String {
    match (heard, expect) {
        (None, _) => "nothing heard".into(),
        (Some(text), None) => format!("heard {}", text.chars().count()),
        (Some(text), Some(phrase)) if words(text) == words(phrase) => "matched".into(),
        (Some(_), Some(_)) => "didn't match".into(),
    }
}

/// v7.9 ticket 249: the window extension's announcements (version 4 on): the next focused
/// title (as `FocusedTitle` prints it) within the limit, or None when none came.
pub type Announcements = Box<dyn FnMut(Duration) -> crate::Result<Option<String>>>;
/// The extension version that announces focus changes (`FocusChanged`).
const ANNOUNCES: u32 = 4;
/// How long focus may take to move, either way.
const FOCUS_WAIT: Duration = Duration::from_secs(3);

/// The opener. `open(title, result, expect)` opens the window; the listener writes `answer`'s
/// reply to `result`. `expect` is checked first: a bad phrase opens and asks nothing. `pause` waits one step (100 ms). `listen` starts hearing the
/// extension's announcements; it is used only when the running extension makes them, else
/// focus is asked every 100 ms. Errors name their stage.
pub fn run(
    open: impl FnOnce(&str, &Path, Option<&str>) -> crate::Result<()>,
    mut gdbus: impl FnMut(&[String]) -> crate::Result<String>,
    result: &Path,
    mut pause: impl FnMut(Duration),
    listen: impl FnOnce() -> crate::Result<Announcements>,
    expect: Option<&str>,
) -> crate::Result<String> {
    let expect = expect.map(expected).transpose()?;
    let focused = |gdbus: &mut dyn FnMut(&[String]) -> crate::Result<String>| {
        crate::actions::focused_title(gdbus)
            .map_err(|e| format!("listen-probe: window extension: {e}"))
    };
    let before = focused(&mut gdbus)?;
    // The app to give focus back to, when GNOME hands it to another window on close.
    let before_app = crate::actions::focused_app(&mut gdbus).ok().flatten();
    // v7.9 ticket 249: heard before the window opens, so no change is missed.
    let version = crate::actions::running_extension_version(&mut gdbus)
        .ok()
        .flatten();
    let (mut announced, checks) = match version {
        Some(v) if v >= ANNOUNCES => match listen() {
            Ok(heard) => (Some(heard), "announced by the window extension".to_owned()),
            Err(e) => (
                None,
                format!("every 100 ms (announcements unavailable: {e})"),
            ),
        },
        _ => (
            None,
            "every 100 ms (the running window extension is older: no FocusChanged; log out \
             and in to load the installed one)"
                .to_owned(),
        ),
    };
    // Waits up to FOCUS_WAIT for a focused title `wanted` accepts: (how long it took, if it
    // came; the focused title at the end). Announced titles are heard as they come; with no
    // announcements, or once they stop, the title is asked.
    let mut wait = |gdbus: &mut dyn FnMut(&[String]) -> crate::Result<String>,
                    pause: &mut dyn FnMut(Duration),
                    wanted: &dyn Fn(&str) -> bool|
     -> crate::Result<(Option<u128>, String)> {
        if let Some(heard) = &mut announced {
            let start = std::time::Instant::now();
            while let Some(left) = FOCUS_WAIT.checked_sub(start.elapsed()) {
                // A bad announcement ends the listening; the ask below still settles it.
                let Ok(Some(mut now)) = heard(left) else {
                    break;
                };
                // Only the latest counts: announcements queue up during the answer's wait.
                while let Ok(Some(later)) = heard(Duration::ZERO) {
                    now = later;
                }
                if wanted(&now) {
                    return Ok((Some(start.elapsed().as_millis()), now));
                }
            }
            // A missed announcement: one ask settles it.
            let now = focused(gdbus)?;
            let took = wanted(&now).then(|| start.elapsed().as_millis());
            return Ok((took, now));
        }
        for step in 0..30 {
            let now = focused(gdbus)?;
            if wanted(&now) {
                return Ok((Some(step * STEP.as_millis()), now));
            }
            pause(STEP);
        }
        Ok((None, focused(gdbus)?))
    };
    let title = format!("VibeConsole listening {}", std::process::id());
    let _ = std::fs::remove_file(result);
    open(&title, result, expect).map_err(|e| format!("listen-probe: opening the window: {e}"))?;
    let mut report = vec![
        format!("Before: {before:?}"),
        format!("Focus checks: {checks}"),
    ];
    // ponytail: the 2 min answer is still a 100 ms poll of the result file.
    let (taken, now) = match wait(&mut gdbus, &mut pause, &|now| now == title) {
        Ok(seen) => seen,
        Err(e) => return Err(stopped(result, &mut pause, e)),
    };
    report.push(match taken {
        Some(ms) => format!("Focus taken: yes, after about {ms} ms"),
        None => format!("Focus taken: no, still {now:?} after 3 s"),
    });
    let mut answer = None;
    // Long enough for any dictation: the listener ends only after 800 ms of quiet.
    for _ in 0..1200 {
        if let Ok(text) = std::fs::read_to_string(result) {
            answer = Some(text);
            break;
        }
        pause(STEP);
    }
    let _ = std::fs::remove_file(result);
    report.push(match answer.as_deref().map(str::trim) {
        Some("nothing heard") => "Heard: nothing within 10 s".into(),
        Some(a @ ("matched" | "didn't match")) => {
            format!("Heard: {a} the expected phrase (the words shown only in the window)")
        }
        Some(a) => match a
            .strip_prefix("heard ")
            .and_then(|n| n.parse::<usize>().ok())
        {
            Some(n) => format!("Heard: {n} characters (shown only in the window)"),
            None => format!("Heard: unexpected answer {a:?}"),
        },
        None => "Heard: no answer from the window within 2 min".into(),
    });
    if taken.is_none() {
        report.push("Focus returned: not checked, the window never had it".into());
        return Ok(report.join("\n"));
    }
    let (_, now) = wait(&mut gdbus, &mut pause, &|now| now != title)?;
    if now == before {
        report.push("Focus returned: yes".into());
    } else if now == title {
        report.push("Focus returned: no, the window is still open after 3 s".into());
    } else {
        report.push(format!("GNOME gave focus to {now:?}"));
        // v7.9 ticket 248: the exact window, by its title; only an older extension falls back
        // to the app's first window.
        let exact = unescaped(&before);
        let called = gdbus(&crate::actions::windows_call(
            "ActivateTitle",
            &[&gvariant_string(&exact)],
        ));
        let titled = match called {
            Err(e) if e.to_string().contains("UnknownMethod") => None,
            Err(e) => return Err(format!("listen-probe: bringing back {exact:?}: {e}").into()),
            Ok(reply) => Some(
                (reply.trim().strip_prefix("(uint32 "))
                    .and_then(|r| r.strip_suffix(",)"))
                    .and_then(|n| n.parse::<u32>().ok())
                    .ok_or_else(|| {
                        format!("listen-probe: bringing back {exact:?}: unexpected reply {reply:?}")
                    })?,
            ),
        };
        let how = match titled {
            Some(1) => format!("bringing back {exact:?} by its title"),
            Some(0) => {
                report.push(format!(
                    "Focus returned: no, no window is titled {exact:?} now; nothing was activated"
                ));
                return Ok(report.join("\n"));
            }
            Some(n) => {
                report.push(format!(
                    "Focus returned: no, {n} windows are titled {exact:?}; nothing was activated"
                ));
                return Ok(report.join("\n"));
            }
            None => {
                let Some(app) = before_app else {
                    report.push("Focus returned: no, the earlier window's app is unknown".into());
                    return Ok(report.join("\n"));
                };
                gdbus(&crate::actions::windows_call("Apply", &[&app, "restore"]))
                    .map_err(|e| format!("listen-probe: restoring {app}: {e}"))?;
                format!(
                    "restoring {app} (the running window extension is older: no ActivateTitle; \
                     log out and in to load the installed one)"
                )
            }
        };
        pause(STEP);
        let now = focused(&mut gdbus)?;
        report.push(if now == before {
            format!("Focus returned: yes, after {how}")
        } else {
            format!("Focus returned: no, {now:?} is in front after {how}")
        });
    }
    Ok(report.join("\n"))
}

/// v7.9 ticket 251: an error while the window listens: the window is told to stop (it removes
/// the `.stop` file and closes without answering), waited for up to 1 s, and the answer and
/// stop files are removed. Returns the error, saying so when the window didn't confirm.
fn stopped(
    result: &Path,
    pause: &mut dyn FnMut(Duration),
    error: Box<dyn std::error::Error>,
) -> Box<dyn std::error::Error> {
    let stop = result.with_extension("stop");
    let told = std::fs::write(&stop, "");
    let confirmed = told.is_ok()
        && (0..10).any(|_| {
            pause(STEP);
            !stop.exists()
        });
    let _ = std::fs::remove_file(&stop);
    let _ = std::fs::remove_file(result);
    if confirmed {
        error
    } else {
        format!("{error} (the window didn't confirm it stopped; it closes after 10 s of quiet)")
            .into()
    }
}

/// v7.9 ticket 248: `text` as one GVariant string literal: gdbus parses each argument as
/// GVariant text, so a bare `'a'` would lose its quotes and a `\` vanish (seen 11 Dec 2026).
fn gvariant_string(text: &str) -> String {
    format!("'{}'", text.replace('\\', "\\\\").replace('\'', "\\'"))
}
/// A title as the window extension's reply printed it, with GVariant's escapes undone.
// ponytail: `\x` → `x` only; a title holding a tab or newline won't match and is reported so.
fn unescaped(printed: &str) -> String {
    let mut out = String::new();
    let mut chars = printed.chars();
    while let Some(c) = chars.next() {
        out.push(match c {
            '\\' => chars.next().unwrap_or('\\'),
            c => c,
        });
    }
    out
}

/// Activate one unambiguous title as reported by FocusedTitle.
pub fn activate_title(
    title: &str,
    mut gdbus: impl FnMut(&[String]) -> crate::Result<String>,
) -> crate::Result<bool> {
    let title = gvariant_string(&unescaped(title));
    let reply = gdbus(&crate::actions::windows_call("ActivateTitle", &[&title]))?;
    match reply.trim() {
        "(uint32 1,)" => Ok(true),
        "(uint32 0,)" => Ok(false),
        _ => Err("window title is ambiguous or the extension returned an invalid reply".into()),
    }
}

/// `vibeconsole listen-probe [--expect "<phrase>"]`: the opener on the real desktop.
pub fn probe(expect: Option<&str>) -> crate::Result<String> {
    let exe = std::env::current_exe()?;
    let exe = exe
        .to_str()
        .ok_or("listen-probe: VibeConsole's path is not text")?;
    let dir =
        std::env::var_os("XDG_RUNTIME_DIR").ok_or("listen-probe: XDG_RUNTIME_DIR is not set")?;
    let result = Path::new(&dir).join(format!("vibeconsole-listen-probe-{}", std::process::id()));
    run(
        |title, result, expect| {
            let result = result.to_str().ok_or("the result path is not text")?;
            let mut argv = vec![exe, "listen-probe-window", title, result];
            argv.extend(expect);
            crate::actions::open_terminal_running(&argv)
        },
        crate::actions::gdbus_output,
        &result,
        std::thread::sleep,
        announcements,
        expect,
    )
}

/// v7.9 ticket 249: the window extension's FocusChanged signals through `gdbus monitor`
/// (lines `/org/vibeconsole/Windows: org.vibeconsole.Windows.FocusChanged ('title',)`, as
/// seen on 11 Dec 2026). Ready once the monitor names the service's owner; the monitor stops
/// when the returned reader is dropped.
fn announcements() -> crate::Result<Announcements> {
    struct Monitor(std::process::Child);
    impl Drop for Monitor {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let mut child = crate::program("gdbus")
        .args([
            "monitor",
            "--session",
            "--dest",
            "org.vibeconsole.Windows",
            "--object-path",
            "/org/vibeconsole/Windows",
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("gdbus monitor: {e}"))?;
    let stdout = child.stdout.take().ok_or("gdbus monitor: no output")?;
    let monitor = Monitor(child);
    let (send, lines) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        use std::io::BufRead;
        for line in std::io::BufReader::new(stdout)
            .lines()
            .map_while(Result::ok)
        {
            if send.send(line).is_err() {
                break;
            }
        }
    });
    let ready = std::time::Instant::now() + Duration::from_secs(2);
    loop {
        let left = ready.saturating_duration_since(std::time::Instant::now());
        let line = lines
            .recv_timeout(left)
            .map_err(|_| "gdbus monitor: not ready within 2 s")?;
        if line.starts_with("The name org.vibeconsole.Windows is owned by") {
            break;
        }
    }
    Ok(Box::new(move |limit| {
        let _keep = &monitor;
        let until = std::time::Instant::now() + limit;
        loop {
            let left = until.saturating_duration_since(std::time::Instant::now());
            let Ok(line) = lines.recv_timeout(left) else {
                return Ok(None);
            };
            if let Some((_, tuple)) = line.split_once(": org.vibeconsole.Windows.FocusChanged ") {
                // The same GVariant text `FocusedTitle` replies with.
                return crate::actions::focused_title(|_| Ok(tuple.to_owned()))
                    .map(Some)
                    .map_err(|e| format!("FocusChanged: {e}").into());
            }
        }
    }))
}

/// `vibeconsole listen-probe-window <title> <result> [<phrase>]`: the listener inside the
/// opened terminal. Only what `probe` passes is accepted.
pub fn window(title: &str, result: &str, expect: Option<&str>) -> crate::Result<()> {
    let expect = expect.map(expected).transpose()?;
    let ours = |name: &str, prefix: &str| {
        name.strip_prefix(prefix)
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    };
    let path = Path::new(result);
    if !ours(title, "VibeConsole listening ")
        || !path.is_absolute()
        || !path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| ours(n, "vibeconsole-listen-probe-"))
    {
        return Err("listen-probe-window: only `vibeconsole listen-probe` opens this".into());
    }
    use std::io::Write;
    let mut out = std::io::stdout();
    write!(
        out,
        "\x1b]2;{title}\x07VibeConsole listening (prototype, ticket 24)\r\n\
         Hold Flow's shortcut and speak. Nothing for 10 s closes this.\r\n\r\n"
    )?;
    out.flush()?;
    // Raw input: each piece Flow types arrives at once, and nothing is echoed twice.
    // SAFETY: plain termios calls on stdin with a zeroed, then filled, struct.
    let saved = unsafe {
        let mut t: libc::termios = std::mem::zeroed();
        (libc::tcgetattr(0, &mut t) == 0).then(|| {
            let saved = t;
            t.c_lflag &= !(libc::ICANON | libc::ECHO);
            libc::tcsetattr(0, libc::TCSANOW, &t);
            saved
        })
    };
    // v7.9 ticket 251: the opener's stop file, checked every 100 ms while listening.
    let stop = path.with_extension("stop");
    let mut told = false;
    let heard = listen(
        |limit| {
            let mut fd = libc::pollfd {
                fd: 0,
                events: libc::POLLIN,
                revents: 0,
            };
            let until = std::time::Instant::now() + limit;
            loop {
                if std::fs::remove_file(&stop).is_ok() {
                    told = true;
                    return Ok(None);
                }
                let left = until.saturating_duration_since(std::time::Instant::now());
                if left.is_zero() {
                    return Ok(None);
                }
                // SAFETY: one pollfd on stdin.
                if unsafe { libc::poll(&mut fd, 1, left.min(STEP).as_millis() as i32) } > 0 {
                    break;
                }
            }
            // SAFETY: a buffer we own for read.
            let mut buf = [0u8; 4096];
            let n = unsafe { libc::read(0, buf.as_mut_ptr().cast(), buf.len()) };
            Ok((n > 0).then(|| buf[..n as usize].to_vec()))
        },
        |piece| {
            let _ = write!(out, "{}", piece.replace('\n', "\r\n"));
            let _ = out.flush();
        },
    );
    if let Some(t) = saved {
        unsafe { libc::tcsetattr(0, libc::TCSANOW, &t) };
    }
    let heard = heard?;
    if told {
        // The opener stopped with an error: nothing answered, nothing kept.
        return Ok(());
    }
    let answer = answer(heard.as_deref(), expect);
    // Written whole, then renamed in: the opener never reads a half-written answer.
    let partial = path.with_extension("partial");
    std::fs::write(&partial, &answer)?;
    std::fs::rename(&partial, path)?;
    write!(out, "\r\n\r\n{answer}; closing.\r\n")?;
    out.flush()?;
    std::thread::sleep(Duration::from_millis(1500));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    fn reader(
        chunks: &[Option<&str>],
        limits: Rc<RefCell<Vec<Duration>>>,
    ) -> impl FnMut(Duration) -> std::io::Result<Option<Vec<u8>>> {
        let mut chunks = chunks.iter().map(|c| c.map(|s| s.as_bytes().to_vec()));
        move |limit| {
            limits.borrow_mut().push(limit);
            Ok(chunks.next().expect("read after the end"))
        }
    }

    #[test]
    fn the_listener_keeps_text_until_it_goes_quiet() {
        let limits = Rc::new(RefCell::new(vec![]));
        let mut shown = String::new();
        let heard = listen(
            reader(&[Some("hello "), Some("world"), None], limits.clone()),
            |s| shown.push_str(s),
        )
        .unwrap();
        assert_eq!(heard.as_deref(), Some("hello world"));
        assert_eq!(shown, "hello world");
        assert_eq!(*limits.borrow(), [FIRST, QUIET, QUIET]);
    }

    #[test]
    fn the_listener_hears_nothing_when_no_text_comes() {
        let limits = Rc::new(RefCell::new(vec![]));
        assert_eq!(listen(reader(&[None], limits), |_| {}).unwrap(), None);
    }

    /// A title as gdbus prints it: GVariant text, double-quoted when it holds a `'`.
    fn printed(title: &str) -> String {
        let escaped = title.replace('\\', "\\\\");
        if title.contains('\'') && !title.contains('"') {
            format!("(\"{escaped}\",)\n")
        } else {
            format!("('{}',)\n", escaped.replace('\'', "\\'"))
        }
    }

    /// The window extension's answers: `before` until the window opens, then the window's own
    /// title from the `taken`th ask on (never, when None), then `after` once it closed, or
    /// `before` again once the earlier window was brought back (by `activate`'s answer to
    /// ActivateTitle: how many windows have the title, or an error such as an older
    /// extension's UnknownMethod) or its app (editor.desktop) restored. Counts the restores and
    /// records ActivateTitle's argument.
    // The returned closure is an `impl FnMut`, which a `type` alias can't name.
    #[allow(clippy::type_complexity)]
    fn desktop(
        before: &'static str,
        taken: Option<usize>,
        after: &'static str,
    ) -> (
        Rc<RefCell<String>>,
        Rc<RefCell<usize>>,
        impl FnMut(&[String]) -> crate::Result<String>,
    ) {
        let (opened, restores, _, gdbus) = desktop_with(before, taken, after, Err(OLD));
        (opened, restores, gdbus)
    }
    const OLD: &str =
        "Error: GDBus.Error:org.freedesktop.DBus.Error.UnknownMethod: Unknown method ActivateTitle";
    // The returned closure is an `impl FnMut`, which a `type` alias can't name.
    #[allow(clippy::type_complexity)]
    fn desktop_with(
        before: &'static str,
        taken: Option<usize>,
        after: &'static str,
        activate: Result<u32, &'static str>,
    ) -> (
        Rc<RefCell<String>>,
        Rc<RefCell<usize>>,
        Rc<RefCell<Vec<String>>>,
        impl FnMut(&[String]) -> crate::Result<String>,
    ) {
        let opened = Rc::new(RefCell::new(String::new()));
        let restores = Rc::new(RefCell::new(0));
        let asked = Rc::new(RefCell::new(Vec::new()));
        let (title, restored, titles) = (opened.clone(), restores.clone(), asked.clone());
        let mut asks = 0;
        let gdbus = move |argv: &[String]| -> crate::Result<String> {
            let method = argv
                .iter()
                .find(|a| a.starts_with("org.vibeconsole.Windows."));
            match method.unwrap().as_str() {
                "org.vibeconsole.Windows.Focused" => return Ok("('editor.desktop',)\n".into()),
                "org.vibeconsole.Windows.Apply" => {
                    assert!(argv.ends_with(&["editor.desktop".into(), "restore".into()]));
                    *restored.borrow_mut() += 1;
                    return Ok("(uint32 1,)\n".into());
                }
                "org.vibeconsole.Windows.ActivateTitle" => {
                    titles.borrow_mut().push(argv.last().unwrap().clone());
                    let count = activate.map_err(|e| e.to_string())?;
                    if count == 1 {
                        *restored.borrow_mut() += 1;
                    }
                    return Ok(format!("(uint32 {count},)\n"));
                }
                "org.vibeconsole.Windows.Version" => return Ok("(uint32 3,)\n".into()),
                "org.vibeconsole.Windows.FocusedTitle" => {}
                other => panic!("unexpected call {other}"),
            }
            let window = title.borrow().clone();
            let now = if window.is_empty() {
                before
            } else if window == "done" {
                if *restored.borrow() > 0 {
                    before
                } else {
                    after
                }
            } else {
                asks += 1;
                if taken.is_some_and(|n| asks >= n) {
                    return Ok(printed(&window));
                }
                before
            };
            Ok(printed(now))
        };
        (opened, restores, asked, gdbus)
    }

    /// Runs the probe on `gdbus`: the window opens, answers `answer`, and closes itself
    /// on the fifth wait. The extension (version 3) announces nothing: focus is asked.
    fn probe_with(
        name: &str,
        opened: Rc<RefCell<String>>,
        gdbus: impl FnMut(&[String]) -> crate::Result<String>,
        answer: &'static str,
    ) -> String {
        probe_listening(name, opened, gdbus, answer, || {
            panic!("an older extension is never listened to")
        })
    }
    fn probe_listening(
        name: &str,
        opened: Rc<RefCell<String>>,
        gdbus: impl FnMut(&[String]) -> crate::Result<String>,
        answer: &'static str,
        listen: impl FnOnce() -> crate::Result<Announcements>,
    ) -> String {
        probe_expecting(name, opened, gdbus, answer, listen, None)
    }
    fn probe_expecting(
        name: &str,
        opened: Rc<RefCell<String>>,
        gdbus: impl FnMut(&[String]) -> crate::Result<String>,
        answer: &'static str,
        listen: impl FnOnce() -> crate::Result<Announcements>,
        expect: Option<&str>,
    ) -> String {
        let dir = std::env::temp_dir().join(format!("{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let result = dir.join("vibeconsole-listen-probe-1");
        let mut polls = 0;
        let report = run(
            |title, path, phrase| {
                assert!(title.starts_with("VibeConsole listening"));
                assert_eq!(
                    phrase, expect,
                    "the phrase reaches the window as it was given"
                );
                *opened.borrow_mut() = title.into();
                std::fs::write(path, answer).unwrap();
                Ok(())
            },
            gdbus,
            &result,
            {
                let opened = opened.clone();
                move |_| {
                    polls += 1;
                    if polls == 5 {
                        *opened.borrow_mut() = "done".into();
                    }
                }
            },
            listen,
            expect,
        )
        .unwrap();
        assert!(!result.exists(), "the result file is removed");
        std::fs::remove_dir_all(dir).unwrap();
        report
    }

    #[test]
    fn the_report_says_focus_was_taken_text_heard_and_focus_returned() {
        let (opened, restores, gdbus) = desktop(
            "notes.txt - Text Editor",
            Some(3),
            "notes.txt - Text Editor",
        );
        let report = probe_with("listen-probe-yes", opened, gdbus, "heard 11");
        // v7.9 ticket 249: version 3 has no FocusChanged: asked every 100 ms, and said so.
        assert!(
            report.contains("Focus checks: every 100 ms (the running window extension is older"),
            "{report}"
        );
        assert!(
            report.contains("Before: \"notes.txt - Text Editor\""),
            "{report}"
        );
        assert!(report.contains("Focus taken: yes"), "{report}");
        assert!(report.contains("Heard: 11 characters"), "{report}");
        assert!(
            report.contains("Focus returned: yes\n") || report.ends_with("Focus returned: yes"),
            "{report}"
        );
        assert_eq!(
            *restores.borrow(),
            0,
            "nothing restored when focus came back by itself"
        );
    }

    /// v7.9 ticket 248: an older running extension (no ActivateTitle) falls back to restoring
    /// the earlier app, and the report says which was used.
    #[test]
    fn focus_landing_elsewhere_is_given_back_to_the_earlier_app() {
        let (opened, restores, gdbus) = desktop("Editor", Some(1), "Status");
        let report = probe_with("listen-probe-back", opened, gdbus, "heard 3");
        assert!(
            report.contains("GNOME gave focus to \"Status\""),
            "{report}"
        );
        assert!(
            report.contains("Focus returned: yes, after restoring editor.desktop (the running window extension is older"),
            "{report}"
        );
        assert_eq!(*restores.borrow(), 1);
    }

    /// v7.9 ticket 248: focus lands elsewhere; the exact earlier window is brought back by its
    /// title, passed as one quoted GVariant string, so a ' or \ in it arrives as it is.
    #[test]
    fn focus_landing_elsewhere_brings_back_the_exact_window_by_its_title() {
        let before = "it's C:\\notes - Editor";
        let (opened, restores, asked, gdbus) = desktop_with(before, Some(1), "Status", Ok(1));
        let report = probe_with("listen-probe-title", opened, gdbus, "heard 3");
        assert_eq!(*asked.borrow(), ["'it\\'s C:\\\\notes - Editor'"]);
        assert!(
            report.contains(&format!(
                "Focus returned: yes, after bringing back {before:?} by its title"
            )),
            "{report}"
        );
        assert_eq!(*restores.borrow(), 1, "no app restore as well");

        // No window with that title, or two: nothing is activated, no app restore as a guess.
        for (count, says) in [
            (0, "no window is titled \"Editor\" now"),
            (2, "2 windows are titled \"Editor\""),
        ] {
            let (opened, restores, asked, gdbus) =
                desktop_with("Editor", Some(1), "Status", Ok(count));
            let report = probe_with("listen-probe-titles", opened, gdbus, "heard 3");
            assert_eq!(asked.borrow().len(), 1);
            assert!(
                report.contains(&format!(
                    "Focus returned: no, {says}; nothing was activated"
                )),
                "{report}"
            );
            assert_eq!(
                *restores.borrow(),
                0,
                "the app restore isn't used as a guess"
            );
        }
    }

    /// v7.9 ticket 249: from version 4 the extension announces each focus (and focused title)
    /// change; focus taken and focus returned come from the announcements, and the focused
    /// title is asked once, before the window opens.
    #[test]
    fn focus_is_followed_from_the_extensions_announcements() {
        let (opened, _, _, mut desktop) = desktop_with("Editor", None, "Status", Ok(1));
        let asks = Rc::new(RefCell::new(0));
        let counted = asks.clone();
        let gdbus = move |argv: &[String]| -> crate::Result<String> {
            if argv.iter().any(|a| a == "org.vibeconsole.Windows.Version") {
                return Ok("(uint32 4,)\n".into());
            }
            if argv
                .iter()
                .any(|a| a == "org.vibeconsole.Windows.FocusedTitle")
            {
                *counted.borrow_mut() += 1;
            }
            desktop(argv)
        };
        let window = opened.clone();
        let listen = move || -> crate::Result<Announcements> {
            let mut said = 0;
            Ok(Box::new(move |limit| {
                assert!(limit <= Duration::from_secs(3), "{limit:?}");
                if limit.is_zero() {
                    return Ok(None); // nothing queued: each comes on its own wait
                }
                said += 1;
                // The terminal takes focus under its own title, then sets ours; after the
                // answer it closes and the editor is in front again.
                Ok(match said {
                    1 => Some("Terminal".into()),
                    2 => Some(window.borrow().clone()),
                    3 => Some("Editor".into()),
                    _ => None,
                })
            }))
        };
        let report = probe_listening("listen-probe-signal", opened, gdbus, "heard 3", listen);
        assert!(
            report.contains("Focus checks: announced by the window extension"),
            "{report}"
        );
        assert!(report.contains("Focus taken: yes"), "{report}");
        assert!(report.ends_with("Focus returned: yes"), "{report}");
        assert_eq!(*asks.borrow(), 1, "asked once, before opening");
    }

    /// v7.9 ticket 249: announcements queued while the answer was awaited count only by the
    /// latest: a window that was in front for a moment during dictation isn't taken as where
    /// focus went.
    #[test]
    fn queued_announcements_count_only_by_the_latest() {
        let (opened, _, _, mut desktop) = desktop_with("Editor", None, "Status", Ok(1));
        let gdbus = move |argv: &[String]| -> crate::Result<String> {
            if argv.iter().any(|a| a == "org.vibeconsole.Windows.Version") {
                return Ok("(uint32 4,)\n".into());
            }
            desktop(argv)
        };
        let window = opened.clone();
        let listen = move || -> crate::Result<Announcements> {
            let mut queue = std::collections::VecDeque::new();
            let mut waits = 0;
            Ok(Box::new(move |limit| {
                if limit.is_zero() {
                    return Ok(queue.pop_front()); // what already arrived
                }
                waits += 1;
                let title = window.borrow().clone();
                Ok(match waits {
                    1 => Some(title), // focus taken
                    2 => {
                        // Arrived while the answer was awaited: Other for a moment and back,
                        // then the window closed and Editor is in front.
                        queue.extend([title, "Editor".into()]);
                        Some("Other".into())
                    }
                    _ => None,
                })
            }))
        };
        let report = probe_listening("listen-probe-queue", opened, gdbus, "heard 3", listen);
        assert!(report.ends_with("Focus returned: yes"), "{report}");
        assert!(!report.contains("Other"), "{report}");
    }

    #[test]
    fn a_window_shown_without_focus_is_reported_not_guessed() {
        let (opened, _, gdbus) = desktop("Editor", None, "Editor");
        let report = probe_with("listen-probe-no", opened, gdbus, "nothing heard");
        assert!(report.contains("Focus taken: no"), "{report}");
        assert!(report.contains("Heard: nothing"), "{report}");
    }

    #[test]
    fn no_window_extension_stops_before_opening_anything() {
        let error = run(
            |_, _, _| panic!("opened a window"),
            |_| Err("no such name".into()),
            Path::new("/nonexistent/vibeconsole-listen-probe-3"),
            |_| {},
            || panic!("listened"),
            None,
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.starts_with("listen-probe: window extension:"),
            "{error}"
        );
    }

    /// v7.9 ticket 250: with `--expect`, the window answers only whether Flow's text matched
    /// the phrase (case, punctuation and spacing aside); the heard words never leave it.
    #[test]
    fn an_expected_phrase_reports_only_whether_it_matched() {
        let expect = Some("the quick brown fox");
        let heard = "The  quick, brown fox.\n";
        assert_eq!(answer(Some(heard), expect), "matched");
        assert_eq!(answer(Some("The quick red fox."), expect), "didn't match");
        assert_eq!(answer(None, expect), "nothing heard");
        let flow = Some("Well known, don’t-stop.");
        assert_eq!(answer(flow, Some("well-known dont stop")), "matched");
        assert_eq!(
            answer(Some(heard), None),
            "heard 23",
            "without --expect: the count"
        );

        for (said, says) in [
            ("matched", "Heard: matched"),
            ("didn't match", "Heard: didn't match"),
        ] {
            let (opened, _, gdbus) = desktop("Editor", Some(1), "Editor");
            let report = probe_expecting(
                "listen-probe-expect",
                opened,
                gdbus,
                said,
                || panic!("an older extension is never listened to"),
                expect,
            );
            assert!(report.contains(says), "{report}");
            for word in ["quick", "brown", "fox", "red"] {
                assert!(!report.to_lowercase().contains(word), "{report}");
            }
        }
    }

    /// v7.9 ticket 250: an empty, over-200-character or not-text phrase is refused, with the
    /// reason, before the desktop is asked anything or a window opens.
    #[test]
    fn a_bad_expected_phrase_is_refused_before_anything_opens() {
        let long = "a".repeat(201);
        for (phrase, why) in [
            ("", "is empty"),
            (long.as_str(), "is over 200 characters"),
            ("two\nlines", "isn't one line of text"),
            ("...", "has no words"),
        ] {
            let error = run(
                |_, _, _| panic!("opened a window"),
                |_| panic!("asked the desktop"),
                Path::new("/nonexistent/vibeconsole-listen-probe-4"),
                |_| {},
                || panic!("listened"),
                Some(phrase),
            )
            .unwrap_err()
            .to_string();
            assert!(
                error.starts_with("listen-probe: the expected phrase") && error.contains(why),
                "{error}"
            );
        }
        assert_eq!(
            expected(&"é".repeat(200)).unwrap(),
            "é".repeat(200),
            "200 characters, not bytes"
        );
    }

    /// v7.9 ticket 251: the extension stops answering after the window opened: the window is
    /// told to stop (a `.stop` file it removes within a second), the error names its stage,
    /// and neither the answer file nor the stop file is left behind.
    #[test]
    fn an_error_after_opening_tells_the_window_to_stop() {
        for window_listens in [true, false] {
            let dir = std::env::temp_dir().join(format!(
                "listen-probe-stop-{window_listens}-{}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            let result = dir.join("vibeconsole-listen-probe-5");
            let stop = dir.join("vibeconsole-listen-probe-5.stop");
            let (opened, _, mut desktop) = desktop("Editor", None, "Editor");
            let window = opened.clone();
            let gdbus = move |argv: &[String]| -> crate::Result<String> {
                if !window.borrow().is_empty() {
                    return Err(
                        "Error: GDBus.Error:org.freedesktop.DBus.Error.ServiceUnknown".into(),
                    );
                }
                desktop(argv)
            };
            let told = Rc::new(RefCell::new(false));
            let heard = told.clone();
            let error = run(
                |title, path, _| {
                    *opened.borrow_mut() = title.into();
                    std::fs::write(path, "heard 3").unwrap(); // left by the window
                    Ok(())
                },
                gdbus,
                &result,
                // The stand-in window checks for the stop file between steps.
                |_| {
                    if window_listens && std::fs::remove_file(&stop).is_ok() {
                        *heard.borrow_mut() = true;
                    }
                },
                || panic!("an older extension is never listened to"),
                None,
            )
            .unwrap_err()
            .to_string();
            assert!(
                error.starts_with("listen-probe: window extension:"),
                "{error}"
            );
            assert_eq!(*told.borrow(), window_listens);
            assert_eq!(
                error.contains("the window didn't confirm it stopped"),
                !window_listens,
                "{error}"
            );
            assert!(!result.exists(), "no answer file remains");
            assert!(!stop.exists(), "no stop file remains");
            std::fs::remove_dir_all(dir).unwrap();
        }
    }
}

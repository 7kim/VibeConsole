//! v7.9 ticket 24: throwaway prototype. Does a small window VibeConsole opens take focus, get
//! Wispr Flow's text and give focus back? `vibeconsole listen-probe` notes the focused window
//! (window extension), opens the installed terminal running `listen-probe-window`, and reports
//! what it saw. The dictated words are shown only in that window; only their count comes back.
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

/// The opener. `open(title, result)` opens the window; the listener writes `heard <n>` or
/// `nothing heard` to `result`. `pause` waits one step (100 ms). Errors name their stage.
pub fn run(
    open: impl FnOnce(&str, &Path) -> crate::Result<()>,
    mut gdbus: impl FnMut(&[String]) -> crate::Result<String>,
    result: &Path,
    mut pause: impl FnMut(Duration),
) -> crate::Result<String> {
    let focused = |gdbus: &mut dyn FnMut(&[String]) -> crate::Result<String>| {
        crate::actions::focused_title(gdbus)
            .map_err(|e| format!("listen-probe: window extension: {e}"))
    };
    let before = focused(&mut gdbus)?;
    // The app to give focus back to, when GNOME hands it to another window on close.
    let before_app = crate::actions::focused_app(&mut gdbus).ok().flatten();
    let title = format!("VibeConsole listening {}", std::process::id());
    let _ = std::fs::remove_file(result);
    open(&title, result).map_err(|e| format!("listen-probe: opening the window: {e}"))?;
    let mut report = vec![format!("Before: {before:?}")];
    // ponytail: fixed polls (3 s focus, 2 min answer, 3 s return); a focus signal if they lag.
    let mut taken = None;
    for step in 0..30 {
        if focused(&mut gdbus)? == title {
            taken = Some(step * STEP.as_millis());
            break;
        }
        pause(STEP);
    }
    report.push(match taken {
        Some(ms) => format!("Focus taken: yes, after about {ms} ms"),
        None => format!(
            "Focus taken: no, still {:?} after 3 s",
            focused(&mut gdbus)?
        ),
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
    let mut now = focused(&mut gdbus)?;
    for _ in 0..30 {
        if now != title {
            break;
        }
        pause(STEP);
        now = focused(&mut gdbus)?;
    }
    if now == before {
        report.push("Focus returned: yes".into());
    } else if now == title {
        report.push("Focus returned: no, the window is still open after 3 s".into());
    } else {
        report.push(format!("GNOME gave focus to {now:?}"));
        let Some(app) = before_app else {
            report.push("Focus returned: no, the earlier window's app is unknown".into());
            return Ok(report.join("\n"));
        };
        gdbus(&crate::actions::windows_call("Apply", &[&app, "restore"]))
            .map_err(|e| format!("listen-probe: restoring {app}: {e}"))?;
        pause(STEP);
        let now = focused(&mut gdbus)?;
        report.push(if now == before {
            format!("Focus returned: yes, after restoring {app}")
        } else {
            format!("Focus returned: no, {now:?} is in front after restoring {app}")
        });
    }
    Ok(report.join("\n"))
}

/// `vibeconsole listen-probe`: the opener on the real desktop.
pub fn probe() -> crate::Result<String> {
    let exe = std::env::current_exe()?;
    let exe = exe
        .to_str()
        .ok_or("listen-probe: VibeConsole's path is not text")?;
    let dir =
        std::env::var_os("XDG_RUNTIME_DIR").ok_or("listen-probe: XDG_RUNTIME_DIR is not set")?;
    let result = Path::new(&dir).join(format!("vibeconsole-listen-probe-{}", std::process::id()));
    run(
        |title, result| {
            let result = result.to_str().ok_or("the result path is not text")?;
            crate::actions::open_terminal_running(&[exe, "listen-probe-window", title, result])
        },
        crate::actions::gdbus_output,
        &result,
        std::thread::sleep,
    )
}

/// `vibeconsole listen-probe-window <title> <result>`: the listener inside the opened terminal.
/// Only what `probe` passes is accepted.
pub fn window(title: &str, result: &str) -> crate::Result<()> {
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
    let heard = listen(
        |limit| {
            let mut fd = libc::pollfd {
                fd: 0,
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: one pollfd on stdin; a buffer we own for read.
            if unsafe { libc::poll(&mut fd, 1, limit.as_millis() as i32) } <= 0 {
                return Ok(None);
            }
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
    let answer = match heard? {
        Some(text) => format!("heard {}", text.chars().count()),
        None => "nothing heard".into(),
    };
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

    /// The window extension's answers: `before` until the window opens, then the window's own
    /// title from the `taken`th ask on (never, when None), then `after` once it closed, or
    /// `before` again once the earlier app (editor.desktop) was restored. Counts the restores.
    fn desktop(
        before: &'static str,
        taken: Option<usize>,
        after: &'static str,
    ) -> (
        Rc<RefCell<String>>,
        Rc<RefCell<usize>>,
        impl FnMut(&[String]) -> crate::Result<String>,
    ) {
        let opened = Rc::new(RefCell::new(String::new()));
        let restores = Rc::new(RefCell::new(0));
        let (title, restored) = (opened.clone(), restores.clone());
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
                    return Ok(format!("('{window}',)\n"));
                }
                before
            };
            Ok(format!("('{now}',)\n"))
        };
        (opened, restores, gdbus)
    }

    /// Runs the probe on `gdbus`: the window opens, answers `answer`, and closes itself
    /// on the fifth wait.
    fn probe_with(
        name: &str,
        opened: Rc<RefCell<String>>,
        gdbus: impl FnMut(&[String]) -> crate::Result<String>,
        answer: &'static str,
    ) -> String {
        let dir = std::env::temp_dir().join(format!("{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let result = dir.join("vibeconsole-listen-probe-1");
        let mut polls = 0;
        let report = run(
            |title, path| {
                assert!(title.starts_with("VibeConsole listening"));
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

    #[test]
    fn focus_landing_elsewhere_is_given_back_to_the_earlier_app() {
        let (opened, restores, gdbus) = desktop("Editor", Some(1), "Status");
        let report = probe_with("listen-probe-back", opened, gdbus, "heard 3");
        assert!(
            report.contains("GNOME gave focus to \"Status\""),
            "{report}"
        );
        assert!(
            report.contains("Focus returned: yes, after restoring editor.desktop"),
            "{report}"
        );
        assert_eq!(*restores.borrow(), 1);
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
            |_, _| panic!("opened a window"),
            |_| Err("no such name".into()),
            Path::new("/nonexistent/vibeconsole-listen-probe-3"),
            |_| {},
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.starts_with("listen-probe: window extension:"),
            "{error}"
        );
    }
}

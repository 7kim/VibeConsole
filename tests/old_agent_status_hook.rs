//! Old `agent-status - <state>` hooks (installed before v7.9 ticket 03, still accepted)
//! take the same hook JSON as `agent-event`. A PostToolUse body over 1 MiB still sets the
//! session's state, and a read or parse failure names its stage.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn scratch() -> (PathBuf, PathBuf) {
    let root = std::env::temp_dir().join(format!(
        "vibeconsole-old-hook-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let home = root.join("home");
    let runtime = root.join("run");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&runtime).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    (home, runtime)
}

fn run_status(home: &Path, runtime: &Path, stdin: &str) -> (u32, std::process::Output) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_vibeconsole"))
        .args(["agent-status", "-", "thinking"])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", home)
        .env("XDG_RUNTIME_DIR", runtime)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let pid = child.id();
    let mut pipe = child.stdin.take().unwrap();
    let payload = stdin.as_bytes().to_vec();
    // A refused read may close the pipe before the whole body is written.
    let writer = std::thread::spawn(move || {
        let _ = pipe.write_all(&payload);
    });
    let done = child.wait_with_output().unwrap();
    let _ = writer.join();
    (pid, done)
}

/// `cargo test` builds the binary with core's `fakes` feature, which writes state under
/// `/tmp/vibeconsole-state-<pid>` instead of `$XDG_RUNTIME_DIR/vibeconsole`.
fn session_file(runtime: &Path, pid: u32, id: &str) -> PathBuf {
    let fake = std::env::temp_dir().join(format!("vibeconsole-state-{pid}"));
    let fake_file = fake.join(format!("session-{id}"));
    if fake_file.exists() {
        fake_file
    } else {
        runtime.join("vibeconsole").join(format!("session-{id}"))
    }
}

#[test]
fn old_agent_status_hooks_accept_large_bodies_and_name_their_stage() {
    let (home, runtime) = scratch();

    const PAD: &str = "SECRET-TOOL-OUTPUT ";
    let pad = PAD.repeat((2 << 20) / PAD.len());
    let large = format!(
        r#"{{"session_id":"old-big","cwd":"/work/old-big","hook_event_name":"PostToolUse","tool_response":{{"stdout":"{pad}"}}}}"#
    );
    assert!(
        large.len() > 1 << 20,
        "payload must exceed the old 1 MiB cap"
    );

    let (pid, done) = run_status(&home, &runtime, &large);
    assert_eq!(
        done.status.code(),
        Some(0),
        "large hook body: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    assert!(done.stdout.is_empty());
    let saved = std::fs::read_to_string(session_file(&runtime, pid, "old-big")).unwrap();
    assert!(
        saved.starts_with("thinking\t") && saved.contains("/work/old-big"),
        "{saved}"
    );
    assert!(!saved.contains("SECRET"), "{saved}");

    let (bad_pid, bad) = run_status(&home, &runtime, "{not json");
    let err = String::from_utf8(bad.stderr).unwrap();
    assert_eq!(bad.status.code(), Some(1), "{err}");
    assert!(
        err.starts_with("Error: agent-status: reading the hook input:"),
        "{err}"
    );
    assert!(!err.contains("SECRET") && !err.contains("{not"), "{err}");

    let (empty_pid, empty) = run_status(&home, &runtime, "");
    assert_eq!(
        empty.status.code(),
        Some(0),
        "empty stdin: {}",
        String::from_utf8_lossy(&empty.stderr)
    );

    let _ = std::fs::remove_dir_all(home.parent().unwrap());
    for pid in [pid, bad_pid, empty_pid] {
        let _ =
            std::fs::remove_dir_all(std::env::temp_dir().join(format!("vibeconsole-state-{pid}")));
    }
}

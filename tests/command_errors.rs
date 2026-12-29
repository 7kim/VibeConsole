//! Bug hunt, 29 Dec 2026: what a refused command prints, from the built program. No session, no
//! controller; everything it reads is in a made-up home.

use std::process::{Command, Stdio};

#[test]
fn a_refused_removal_lists_the_uses_one_per_line() {
    let home = std::env::temp_dir().join(format!("vibeconsole-errors-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let config = home.join(".config/vibeconsole");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("agents.json"),
        r#"{"version": 3, "default_agent": "Claude Code", "agent_model": "",
            "agent_installer": "auto", "agent_dir": null, "agents": [{"name": "own",
            "launch": "claude", "window": "own", "dir": null, "octave": 1, "host": "tmux"}]}"#,
    )
    .unwrap();
    std::fs::write(
        config.join("mappings.json"),
        r#"{"version": 22, "vars": [], "mappings": [], "profiles": [], "lock": null, "favourites": [],
            "single_use": [], "step_sequences": [], "sequences": [
            {"name": "seq1", "sequence": "prompts:prompt:go:own:enter"}]}"#,
    )
    .unwrap();
    let done = Command::new(env!("CARGO_BIN_EXE_vibeconsole"))
        .args(["agent-remove", "own"])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &home)
        .env("XDG_RUNTIME_DIR", home.join("run"))
        .stdin(Stdio::null())
        .output()
        .unwrap();
    std::fs::remove_dir_all(&home).unwrap();
    assert_eq!(
        String::from_utf8(done.stderr).unwrap(),
        "Error: validation: agent own is used, so choose what these become; nothing changed:\n\
         - sequence seq1 step 1\n"
    );
    assert_eq!(done.status.code(), Some(1));
    assert!(done.stdout.is_empty());
}

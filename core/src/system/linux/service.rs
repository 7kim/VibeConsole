//! The login service (a systemd user unit) and the journal.
use crate::{Result, program};
use std::path::Path;
use std::process::Command;

/// The program that starts, stops and asks after the login service.
pub const SERVICES: &str = "systemctl";
/// v7.7 ticket 203: journald's native socket. A terminal run's status lines go there, under
/// the login service's name, so `journalctl --user -t vibeconsole` shows both.
const JOURNAL: &str = "/run/systemd/journal/socket";
/// Whether there is a journal to write to.
pub fn has_journal() -> bool {
    Path::new(JOURNAL).exists()
}
/// One line to the journal; with no journal it is dropped and the run goes on.
pub fn journal(line: &str) {
    let message = format!("SYSLOG_IDENTIFIER=vibeconsole\nPRIORITY=6\nMESSAGE={line}\n");
    if let Ok(socket) = super::sockets::UnixDatagram::unbound() {
        let _ = socket.send_to(message.as_bytes(), JOURNAL);
    }
}
/// Returns once every line sent is stored; 2 s at most, and a failure changes nothing.
pub fn store_journal() {
    let _ = crate::gamepad::run_program()(&["timeout", "2", "journalctl", "--sync"]);
}
/// What `journalctl` prints; its exit 1 with nothing said means no line matched.
pub fn journalctl(args: &[&str]) -> Result<String> {
    let output = program("journalctl").args(args).output()?;
    let said = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() && !said.trim().is_empty() {
        return Err(format!("journalctl: {}", said.trim()).into());
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}
/// The user's service manager with `args`.
pub fn services(args: &[&str]) -> Command {
    let mut command = program(SERVICES);
    command.arg("--user").args(args);
    command
}
/// The login service's environment as `NAME=value` lines; empty when it can't be asked.
pub fn login_environment() -> String {
    Command::new(SERVICES)
        .args(["--user", "show-environment"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}
/// The login service's file, under the user's config folder.
pub const UNIT_FILE: &str = "systemd/user/vibeconsole.service";
/// The login service, which gets `stop` to end before it is killed.
pub fn unit(stop: std::time::Duration) -> String {
    format!(
        "# Managed by VibeConsole\n[Unit]\nDescription=VibeConsole controller shortcuts\nAfter=graphical-session.target pipewire.service wireplumber.service\nPartOf=graphical-session.target\n\n[Service]\nType=simple\nExecStart=\"%h/.local/bin/vibeconsole\" daemon\nRestart=no\n# SIGTERM goes to the main process only, so its handled shutdown restores controller feedback\nKillMode=mixed\nTimeoutStopSec={}\n\n[Install]\nWantedBy=graphical-session.target\n",
        stop.as_secs()
    )
}

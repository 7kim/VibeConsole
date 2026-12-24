use crate::Result;
use crate::gamepad::ControllerConnection;
use std::{
    fs::{self, File, OpenOptions},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
use vibeconsole_core::{Stage, staged as stage, uinput::Access};

pub use vibeconsole_core::owner::Owner;

const UNIT: &str = "vibeconsole.service";
const NO_XBOX_CONTROLLER: &str = "none connected (USB or Bluetooth)";
/// Start the login service when this session closes: set by a handover (ticket 20) or by
/// Settings -> Login service (ticket 21).
pub static RUN_ON_QUIT: AtomicBool = AtomicBool::new(false);

/// The session's owner lock. Dropping it releases the lock first, then starts the login
/// service if `restart` asks for it, so the service can take the lock.
pub struct Session<O, F: FnMut(&[&str]) -> Result<()>> {
    owner: Option<O>,
    restart: &'static AtomicBool,
    systemctl: F,
}
impl<O, F: FnMut(&[&str]) -> Result<()>> Drop for Session<O, F> {
    fn drop(&mut self) {
        self.owner.take();
        if self.restart.swap(false, Ordering::SeqCst) {
            // v7.7 ticket 255: what systemctl said, on the terminal and in the journal.
            let line = match (self.systemctl)(&["start", UNIT]) {
                Ok(()) => "Login service: started again".to_owned(),
                Err(e) => format!("Login service: not started: {e}; run vibeconsole startup-start"),
            };
            vibeconsole_core::note(&line); // v8 ticket 203: never panics on a closed terminal
            #[cfg(not(test))]
            journal(&line);
        }
    }
}
/// Take the owner lock. If the login service holds it, stop the service for this session
/// and start it again on quit (ticket 20); any other lock holder is still refused.
fn take_over<O, F: FnMut(&[&str]) -> Result<()>>(
    acquire: impl Fn() -> Result<O>,
    mut systemctl: F,
    restart: &'static AtomicBool,
) -> Result<Session<O, F>> {
    let locked = match acquire() {
        Ok(owner) => {
            return Ok(Session {
                owner: Some(owner),
                restart,
                systemctl,
            });
        }
        Err(error) => error,
    };
    if systemctl(&["is-active", "--quiet", UNIT]).is_err() {
        return Err(locked);
    }
    systemctl(&["stop", UNIT])
        .map_err(|e| format!("could not pause the login service ({e}); no session opened"))?;
    println!("Login service paused for this session; it starts again when you quit.");
    restart.store(true, Ordering::SeqCst);
    let mut session = Session {
        owner: None,
        restart,
        systemctl,
    };
    session.owner = Some(acquire()?);
    Ok(session)
}
pub fn session() -> Result<Session<Owner, fn(&[&str]) -> Result<()>>> {
    take_over(
        || Owner::acquire("terminal session"),
        systemctl,
        &RUN_ON_QUIT,
    )
}

pub fn home() -> Result<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or_else(|| "HOME must be absolute".into())
}
fn unit() -> Result<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or(home()?.join(".config"));
    if !base.is_absolute() {
        return Err("XDG_CONFIG_HOME must be absolute".into());
    }
    Ok(base.join("systemd/user/vibeconsole.service"))
}
const EXTENSION_UUID: &str = "vibeconsole@vibeconsole.local";
const EXTENSION_FILES: [(&str, &str); 2] = [
    ("metadata.json", include_str!("../extension/metadata.json")),
    ("extension.js", include_str!("../extension/extension.js")),
];
/// v7.7 ticket 230: the window extension's version installed on disk (its metadata.json);
/// None when it isn't installed or has no version.
pub fn installed_extension_version() -> Option<u32> {
    let text = fs::read_to_string(extension_dir().ok()?.join("metadata.json")).ok()?;
    let json: serde_json::Value = serde_json::from_str(&text).ok()?;
    u32::try_from(json.get("version")?.as_u64()?).ok()
}
/// v7.7 ticket 230: doctor's line and System's problem when GNOME Shell runs an older copy
/// of the window extension than the one installed (it loads the new one only at login).
/// Equal, or not installed: nothing beyond today's lines. Not answering: unavailable.
pub fn extension_age(
    installed: Option<u32>,
    running: Result<Option<u32>>,
) -> Option<(String, Option<Problem>)> {
    let installed = installed?;
    let running = match running {
        Ok(running) => running,
        Err(e) => {
            return Some((format!("Window extension version: unavailable ({e})"), None));
        }
    };
    if running.is_some_and(|r| r >= installed) {
        return None;
    }
    let which = running.map_or("an older copy without a version".to_owned(), |r| {
        format!("version {r}")
    });
    let line = format!(
        "Window extension: GNOME Shell runs {which}, older than the installed version {installed}; log out and log in once to load it"
    );
    let problem = Problem {
        stage: "window extension",
        message: format!(
            "Window extension: the running copy is older than the installed version {installed}"
        ),
        fix: Fix::Show("Log out and log in once to load it.".into()),
    };
    Some((line, Some(problem)))
}
/// The window-control Shell extension that launcher pads use for minimize/close/restore.
fn extension_dir() -> Result<PathBuf> {
    let base = std::env::var_os("XDG_DATA_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or(home()?.join(".local/share"));
    if !base.is_absolute() {
        return Err("XDG_DATA_HOME must be absolute".into());
    }
    Ok(base.join("gnome-shell/extensions").join(EXTENSION_UUID))
}
/// v7.9 ticket 240: how long past quit's app-server stop at its longest the login service gets
/// before systemd kills it (37 s + 16 s = `TimeoutStopSec=53`). v9 ticket 92: up to 8 s of it
/// may go to reopening a Flow that a repair quit.
const UNIT_STOP_MARGIN: std::time::Duration = std::time::Duration::from_secs(16);
fn service() -> String {
    service_for(crate::app_server::STOP_WORST_CASE)
}
fn service_for(stop_worst_case: std::time::Duration) -> String {
    format!(
        "# Managed by VibeConsole\n[Unit]\nDescription=VibeConsole controller shortcuts\nAfter=graphical-session.target pipewire.service wireplumber.service\nPartOf=graphical-session.target\n\n[Service]\nType=simple\nExecStart=\"%h/.local/bin/vibeconsole\" daemon\nRestart=no\n# SIGTERM goes to the main process only, so its handled shutdown restores controller feedback\nKillMode=mixed\nTimeoutStopSec={}\n\n[Install]\nWantedBy=graphical-session.target\n",
        (stop_worst_case + UNIT_STOP_MARGIN).as_secs()
    )
}
fn managed(path: &Path) -> Result<()> {
    if path.exists() && !fs::read_to_string(path)?.starts_with("# Managed by VibeConsole\n") {
        return Err(format!("refusing to replace/remove unmanaged {}", path.display()).into());
    }
    Ok(())
}
/// How the journal line of a mode change starts (v9 ticket 12).
pub const MODE_LINE: &str = "Mode: ";
/// v7.7 ticket 203: journald's native socket. A terminal run's status lines go there, under
/// the login service's name, so `journalctl --user -t vibeconsole` shows both.
pub const JOURNAL: &str = "/run/systemd/journal/socket";
/// One line to the journal; with no journal it is dropped and the run goes on. An emulated run
/// also keeps it in its folder's `journal.log` (v9 ticket 123). Tests never call it (they keep
/// the lines in their script).
#[cfg_attr(test, allow(dead_code))]
pub fn journal(line: &str) {
    let line = line.replace('\n', " | ");
    vibeconsole_core::emulated_log("journal.log", &line);
    let message = format!("SYSLOG_IDENTIFIER=vibeconsole\nPRIORITY=6\nMESSAGE={line}\n");
    if let Ok(socket) = std::os::unix::net::UnixDatagram::unbound() {
        let _ = socket.send_to(message.as_bytes(), JOURNAL);
    }
}
/// Output is captured: Settings calls this inside the full-screen session.
fn systemctl(args: &[&str]) -> Result<()> {
    let output = vibeconsole_core::program("systemctl")
        .arg("--user")
        .args(args)
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "systemctl --user {} failed ({}): {}",
            args.join(" "),
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )
        .into());
    }
    Ok(())
}
pub(crate) fn binary() -> Result<PathBuf> {
    Ok(home()?.join(".local/bin/vibeconsole"))
}
/// Write (or refresh) the managed user unit; it needs the installed binary.
fn write_unit() -> Result<()> {
    if !binary()?.is_file() {
        return Err("run vibeconsole install first".into());
    }
    write_unit_at(&unit()?, systemctl)
}
fn write_unit_at(path: &Path, mut systemctl: impl FnMut(&[&str]) -> Result<()>) -> Result<()> {
    managed(path)?;
    fs::create_dir_all(path.parent().unwrap())?;
    fs::write(path, service())?;
    systemctl(&["daemon-reload"])
}
/// v8 ticket 117: `install` brings an installed managed unit up to date. It never enables or
/// disables it, and leaves a missing or hand-written unit alone. True when it rewrote one.
fn refresh_installed_unit(
    path: &Path,
    systemctl: impl FnMut(&[&str]) -> Result<()>,
) -> Result<bool> {
    if !path.is_file() || managed(path).is_err() {
        return Ok(false);
    }
    write_unit_at(path, systemctl)
        .map_err(|e| format!("install: updating the login service unit failed: {e}"))?;
    Ok(true)
}

fn install_extension_and_unit(
    extension: &Path,
    unit: &Path,
    systemctl: impl FnMut(&[&str]) -> Result<()>,
) -> Result<bool> {
    fs::create_dir_all(extension).map_err(stage(Stage::InstallWindowExtension))?;
    for (name, text) in EXTENSION_FILES {
        fs::write(extension.join(name), text).map_err(stage(Stage::InstallWindowExtension))?;
    }
    refresh_installed_unit(unit, systemctl)
}

fn install_driver_helper(
    binary: &Path,
    dir: &Path,
    policy: &Path,
    confirm: impl FnOnce() -> Result<bool>,
    run: impl FnOnce(&[&str]) -> Result<String>,
) -> Result<Option<String>> {
    let installed = policy.is_file() && dir.join("xbox-driver").is_file();
    if installed {
        if !crate::gamepad::driver_helper_stale(binary, dir).map_err(
            vibeconsole_core::stage::staged_at(Stage::FileIo, "Xbox driver helper"),
        )? {
            return Ok(None);
        }
    } else if !confirm()? {
        return Ok(None);
    }
    let binary = binary
        .to_str()
        .ok_or("validation: installed VibeConsole path is not UTF-8")?;
    run(&["pkexec", binary, "xbox-driver-helper", "install"])
        .map(Some)
        .map_err(stage(Stage::InstallXboxDriver))
}

fn confirm_driver_helper() -> Result<bool> {
    use std::io::{IsTerminal, Write};
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return Ok(false);
    }
    print!(
        "Set up password-free Xbox driver switching for active local sessions? An administrator approves the setup. The helper can switch between xpad and xone only. [y/N] "
    );
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    Ok(matches!(
        answer.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}
/// Settings -> Login service (ticket 21).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Login {
    Enabled,
    Enable,
    Disable,
    RunOnQuit,
    SetRunOnQuit(bool),
}
pub fn login(request: Login) -> Result<bool> {
    match request {
        Login::Enabled => Ok(systemctl(&["is-enabled", "--quiet", UNIT]).is_ok()),
        Login::Enable => {
            write_unit()?;
            systemctl(&["enable", UNIT])?;
            Ok(true)
        }
        Login::Disable => systemctl(&["disable", UNIT]).map(|()| false),
        Login::RunOnQuit => Ok(RUN_ON_QUIT.load(Ordering::SeqCst)),
        Login::SetRunOnQuit(on) => {
            if on {
                write_unit()?;
            }
            RUN_ON_QUIT.store(on, Ordering::SeqCst);
            Ok(on)
        }
    }
}
/// v7.7 ticket 187: one environment VibeConsole runs in: its PATH and the variables it
/// relies on, as `NAME=value` pairs (a terminal: this process; the service: the user
/// manager's `systemctl --user show-environment`).
#[derive(Clone, Debug, Default)]
pub struct ModeEnv {
    pub path: String,
    pub vars: Vec<(String, String)>,
}
impl ModeEnv {
    /// `systemctl --user show-environment`'s `NAME=value` lines.
    pub fn parse(text: &str) -> Self {
        let vars = text
            .lines()
            .filter_map(|l| l.split_once('='))
            .map(|(n, v)| (n.to_owned(), v.to_owned()))
            .collect::<Vec<_>>();
        let path = vars
            .iter()
            .find(|(n, _)| n == "PATH")
            .map(|(_, v)| v.clone())
            .unwrap_or_default();
        Self { path, vars }
    }
    pub fn here() -> Self {
        let vars = std::env::vars().collect::<Vec<_>>();
        Self {
            path: std::env::var("PATH").unwrap_or_default(),
            vars,
        }
    }
    fn has(&self, name: &str) -> bool {
        self.vars.iter().any(|(n, v)| n == name && !v.is_empty())
    }
}
/// v7.7 ticket 187: one feature as each mode has it, why they differ, and how it should be.
#[derive(Clone, Debug, PartialEq)]
pub struct ModeRow {
    pub feature: String,
    pub terminal: String,
    pub service: String,
    pub why: String,
    pub should: String,
}
impl ModeRow {
    pub fn differs(&self) -> bool {
        self.terminal != self.service
    }
}
/// v7.7 ticket 187: the variables VibeConsole needs, and what each serves.
const MODE_VARS: [(&str, &str); 4] = [
    ("HOME", "config, Orca's CLI and status file, skills"),
    ("XDG_RUNTIME_DIR", "agent status hooks"),
    ("WAYLAND_DISPLAY", "the focused app and window control"),
    (
        "DBUS_SESSION_BUS_ADDRESS",
        "the window extension and app launchers",
    ),
];
/// v7.7 ticket 187: the programs VibeConsole runs by name, and what each serves.
const MODE_TOOLS: [(&str, &str); 9] = [
    ("tmux", "tmux agents, terminal commands, tmux jumps"),
    ("herdr", "herdr agents and their lights"),
    ("gio", "app launchers"),
    ("gdbus", "the window extension (focus, minimize)"),
    ("wpctl", "volume and mute"),
    ("pw-dump", "the Xbox headset"),
    ("timeout", "Ask <agent> (3 minutes at most)"),
    ("git", "Ask how to improve VibeConsole"),
    (
        "varlock",
        "passwords and prompt words from varlock; its own bin folder works too",
    ),
];
/// v7.7 ticket 187: the same probe list for the terminal and the service: what differs by
/// design, then every variable and program VibeConsole relies on, found or not in each
/// environment. Read-only: nothing is written, started or sent.
pub fn compare_modes(terminal: &ModeEnv, service: &ModeEnv, agent: (&str, &str)) -> Vec<ModeRow> {
    let row = |feature: String, terminal: &str, service: &str, why: &str, should: &str| ModeRow {
        feature,
        terminal: terminal.into(),
        service: service.into(),
        why: why.into(),
        should: should.into(),
    };
    let mut rows = vec![
        row(
            "Screen: tabs, menus, Find, AI asks, $EDITOR".into(),
            "works",
            "no screen",
            "the service has no terminal",
            "by design: run `vibeconsole` in a terminal; the service pauses for that session",
        ),
        row(
            "Piano mappings".into(),
            "after Run is confirmed",
            "inactive",
            "their safety confirmation needs someone at a terminal",
            "by design: confirm Run in a terminal session",
        ),
        row(
            "Akai agent status lights".into(),
            "works",
            "works",
            "",
            "the same in both (ticket 186)",
        ),
        row(
            "Xbox button light and rumble for agents".into(),
            "works",
            "works",
            "",
            "the same in both: they follow running output, not the terminal",
        ),
        row(
            "Keyboard lights for agents (lock LED, Razer RGB)".into(),
            "works",
            "works",
            "",
            "the same in both: they follow running output, not the terminal",
        ),
        row(
            "App profiles follow the focused app".into(),
            "works",
            "works",
            "",
            "the same in both, when WAYLAND_DISPLAY and DBUS_SESSION_BUS_ADDRESS are set (below)",
        ),
    ];
    let found = |env: &ModeEnv, tool: &str| {
        if crate::mappings::executable_on_path(&env.path, tool) {
            "found"
        } else {
            "not on PATH"
        }
    };
    let set = |env: &ModeEnv, var: &str| if env.has(var) { "set" } else { "not set" };
    for (var, serves) in MODE_VARS {
        let (t, s) = (set(terminal, var), set(service, var));
        rows.push(row(
            format!("{var} ({serves})"),
            t,
            s,
            if t == s { "" } else { "the service's environment differs from the terminal's" },
            if t == s {
                "the same in both"
            } else {
                "the same in both: set it for the user manager (`systemctl --user import-environment`, or `~/.config/environment.d/`), then restart the service"
            },
        ));
    }
    let tools = MODE_TOOLS
        .iter()
        .map(|(tool, serves)| (tool.to_string(), serves.to_string()))
        .chain([(
            agent.1.to_string(),
            format!("the AI tab's default agent, {}", agent.0),
        )]);
    for (tool, serves) in tools {
        let (t, s) = (found(terminal, &tool), found(service, &tool));
        rows.push(row(
            format!("{tool} ({serves})"),
            t,
            s,
            &if t == s {
                String::new()
            } else {
                format!("{tool} isn't on the PATH of the mode that lacks it")
            },
            &if t == s {
                "the same in both".to_string()
            } else {
                format!("the same in both: put {tool}'s folder on the service's PATH (`~/.config/environment.d/`), then restart the service")
            },
        ));
    }
    rows
}
/// v7.7 ticket 187: the comparison as `vibeconsole compare-modes` prints it; `≠` marks a
/// row that differs.
pub fn compare_text(rows: &[ModeRow]) -> String {
    let mut text = String::from(
        "Terminal session vs login service (read-only; nothing was started or written)\n\n",
    );
    for r in rows {
        text += &format!(
            "{} {}\n    terminal: {} · service: {}\n",
            if r.differs() { "≠" } else { " " },
            r.feature,
            r.terminal,
            r.service
        );
        if r.differs() {
            text += &format!("    why: {}\n    should: {}\n", r.why, r.should);
        }
    }
    let n = rows.iter().filter(|r| r.differs()).count();
    text += &format!("\n{n} differences.\n");
    text
}
/// v7.7 ticket 158: the VibeConsole skills (the hub, the focused ones, one per Ask), embedded at build time: (path under
/// `~/.claude/skills`, text). A test keeps this list equal to the repo's `.claude/skills`.
pub const SKILLS: [(&str, &str); 31] = [
    // v7.8 ticket 31: adding a new MIDI device or gamepad.
    (
        "vibeconsole-add-controller/SKILL.md",
        include_str!("../.claude/skills/vibeconsole-add-controller/SKILL.md"),
    ),
    (
        "vibeconsole-agents/SKILL.md",
        include_str!("../.claude/skills/vibeconsole-agents/SKILL.md"),
    ),
    (
        "vibeconsole-doctor/SKILL.md",
        include_str!("../.claude/skills/vibeconsole-doctor/SKILL.md"),
    ),
    (
        "vibeconsole-hardware-test/SKILL.md",
        include_str!("../.claude/skills/vibeconsole-hardware-test/SKILL.md"),
    ),
    (
        "vibeconsole-lights/SKILL.md",
        include_str!("../.claude/skills/vibeconsole-lights/SKILL.md"),
    ),
    (
        "vibeconsole-profiles/SKILL.md",
        include_str!("../.claude/skills/vibeconsole-profiles/SKILL.md"),
    ),
    (
        "vibeconsole-recipes/SKILL.md",
        include_str!("../.claude/skills/vibeconsole-recipes/SKILL.md"),
    ),
    (
        "vibeconsole-release/SKILL.md",
        include_str!("../.claude/skills/vibeconsole-release/SKILL.md"),
    ),
    (
        "vibeconsole-safety-review/SKILL.md",
        include_str!("../.claude/skills/vibeconsole-safety-review/SKILL.md"),
    ),
    (
        "vibeconsole-why-silent/SKILL.md",
        include_str!("../.claude/skills/vibeconsole-why-silent/SKILL.md"),
    ),
    (
        "vibeconsole/SKILL.md",
        include_str!("../.claude/skills/vibeconsole/SKILL.md"),
    ),
    (
        "vibeconsole/examples/browser-tabs.profile",
        include_str!("../.claude/skills/vibeconsole/examples/browser-tabs.profile"),
    ),
    (
        "vibeconsole/examples/editor.profile",
        include_str!("../.claude/skills/vibeconsole/examples/editor.profile"),
    ),
    (
        "vibeconsole/examples/orca.profile",
        include_str!("../.claude/skills/vibeconsole/examples/orca.profile"),
    ),
    (
        "vibeconsole/reference/actions.md",
        include_str!("../.claude/skills/vibeconsole/reference/actions.md"),
    ),
    (
        "vibeconsole/reference/controls.md",
        include_str!("../.claude/skills/vibeconsole/reference/controls.md"),
    ),
    (
        "vibeconsole/reference/formats.md",
        include_str!("../.claude/skills/vibeconsole/reference/formats.md"),
    ),
    (
        "vibeconsole/reference/safety-rules.md",
        include_str!("../.claude/skills/vibeconsole/reference/safety-rules.md"),
    ), // v7.7 ticket 184: one skill for each Ask.
    (
        "vibeconsole-ask-about/SKILL.md",
        include_str!("../.claude/skills/vibeconsole-ask-about/SKILL.md"),
    ),
    (
        "vibeconsole-ask-family/SKILL.md",
        include_str!("../.claude/skills/vibeconsole-ask-family/SKILL.md"),
    ),
    (
        "vibeconsole-ask-improve/SKILL.md",
        include_str!("../.claude/skills/vibeconsole-ask-improve/SKILL.md"),
    ),
    (
        "vibeconsole-ask-map-agents/SKILL.md",
        include_str!("../.claude/skills/vibeconsole-ask-map-agents/SKILL.md"),
    ),
    (
        "vibeconsole-ask-mappings/SKILL.md",
        include_str!("../.claude/skills/vibeconsole-ask-mappings/SKILL.md"),
    ),
    (
        "vibeconsole-ask-preset/SKILL.md",
        include_str!("../.claude/skills/vibeconsole-ask-preset/SKILL.md"),
    ),
    (
        "vibeconsole-ask-profile/SKILL.md",
        include_str!("../.claude/skills/vibeconsole-ask-profile/SKILL.md"),
    ),
    (
        "vibeconsole-ask-prompt/SKILL.md",
        include_str!("../.claude/skills/vibeconsole-ask-prompt/SKILL.md"),
    ),
    (
        "vibeconsole-ask-recommendations/SKILL.md",
        include_str!("../.claude/skills/vibeconsole-ask-recommendations/SKILL.md"),
    ),
    (
        "vibeconsole-ask-sequence/SKILL.md",
        include_str!("../.claude/skills/vibeconsole-ask-sequence/SKILL.md"),
    ),
    (
        "vibeconsole-ask-setup/SKILL.md",
        include_str!("../.claude/skills/vibeconsole-ask-setup/SKILL.md"),
    ),
    (
        "vibeconsole-ask-setup-agents/SKILL.md",
        include_str!("../.claude/skills/vibeconsole-ask-setup-agents/SKILL.md"),
    ),
    (
        "vibeconsole-create-skill/SKILL.md",
        include_str!("../.claude/skills/vibeconsole-create-skill/SKILL.md"),
    ),
];
/// v7.7 ticket 158: Install /skills into `home`'s `.claude/skills`: missing files are
/// written, a file that differs is backed up first (`<file>.bak-vibeconsole-<time>`) and
/// replaced, an equal one is left; nothing is ever deleted. Each write is atomic. Returns
/// what was done. v7.9 ticket 85: and into `.agents/skills` (Codex, Oh My Pi). A link there
/// to the `.claude/skills` copy already reads equal, so it is neither backed up nor written
/// twice; a linked file is written through its link, which stays a link.
pub fn install_skills(home: &Path) -> Result<String> {
    let roots = skill_roots(home);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| format!("install skills: clock: {e}"))?
        .as_secs();
    let (mut written, mut backups, mut refused) = (0, Vec::new(), Vec::<String>::new());
    for (root, path, text) in roots
        .iter()
        .flat_map(|root| SKILLS.map(|(p, t)| (root, root.join(p), t)))
    {
        // v7.9 ticket 165: a broken link (the skill file, its folder or the skills folder) is
        // the user's; it stays as it is, named, and nothing is written through it.
        if let Some(link) = path
            .ancestors()
            .take_while(|p| p.starts_with(root))
            .find(|p| fs::symlink_metadata(p).is_ok_and(|m| m.is_symlink()) && !p.exists())
        {
            let to = fs::read_link(link).unwrap_or_default();
            let line = format!(
                "install skills: {}: broken link to {}",
                link.display(),
                to.display()
            );
            if !refused.contains(&line) {
                refused.push(line);
            }
            continue;
        }
        let stage = |e: &dyn std::fmt::Display| format!("install skills: {}: {e}", path.display());
        let target = match fs::read(&path) {
            Ok(old) if old == text.as_bytes() => continue,
            Ok(_) => {
                let target = fs::canonicalize(&path).map_err(|e| stage(&e))?;
                let backup = PathBuf::from(format!("{}.bak-vibeconsole-{stamp}", target.display()));
                fs::copy(&target, &backup).map_err(|e| stage(&e))?;
                backups.push(backup.display().to_string());
                target
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => path.clone(),
            Err(e) => return Err(stage(&e).into()),
        };
        let folder = target.parent().ok_or("install skills: no folder")?;
        fs::create_dir_all(folder).map_err(|e| stage(&e))?;
        crate::actions::write_atomic(&target, text).map_err(|e| stage(&e))?;
        written += 1;
    }
    let into = roots
        .iter()
        .map(|r| r.display().to_string())
        .collect::<Vec<_>>()
        .join(" and ");
    let note = match (written, backups.is_empty()) {
        (0, _) if !refused.is_empty() => "Install /skills: nothing written.".into(),
        (0, _) => "Install /skills: already installed; nothing changed.".into(),
        (n, true) => format!("Install /skills: {n} files written into {into}."),
        (n, false) => format!(
            "Install /skills: {n} files written into {into}; backed up first: {}",
            backups.join(", ")
        ),
    };
    Ok(match refused.is_empty() {
        true => note,
        false => format!("{note} Left as they are: {}", refused.join("; ")),
    })
}
/// v7.9 ticket 85: Claude Code's skills folder, then the one Codex and Oh My Pi read.
pub fn skill_roots(home: &Path) -> [PathBuf; 2] {
    [home.join(".claude/skills"), home.join(".agents/skills")]
}
/// v7.7 ticket 158: installed means every skill file is there and equal, in both folders.
pub fn skills_installed(home: &Path) -> bool {
    skill_roots(home).iter().all(|root| {
        SKILLS
            .iter()
            .all(|(path, text)| fs::read(root.join(path)).is_ok_and(|old| old == text.as_bytes()))
    })
}

/// v7.7 ticket 162: where the user's own status line command is kept once VibeConsole's
/// wrapper takes `statusLine` over.
pub fn statusline_saved() -> Result<PathBuf> {
    Ok(crate::mappings::config_path()?.with_file_name("statusline-command"))
}
/// v7.7 ticket 162: `vibeconsole statusline`, Claude Code's `statusLine` command: the JSON on
/// stdin becomes the context file of the agent in `$VIBECONSOLE_AGENT` (outside VibeConsole's
/// agents nothing is written), then the user's own status line command, if they had one,
/// runs with the same input and its output is the status line. Never fails the line.
pub fn statusline() -> Result<()> {
    use std::io::{Read, Write};
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input)?;
    if let (Ok(agent), Ok(dir)) = (
        std::env::var(crate::status::AGENT_ENV),
        crate::status::state_dir(),
    ) {
        let _ = crate::status::write_context(&input, &agent, &dir);
    }
    // v9 ticket 03: every session's numbers by its session ID (Orca panes have no agent
    // variable); its account is the Claude config folder it runs under.
    if let (Ok(dir), Ok(settings)) = (
        crate::status::state_dir(),
        crate::status::TOOLS[0].hooks_file(),
    ) && let Some(account) = settings.parent().and_then(Path::to_str)
    {
        let _ = vibeconsole_core::numbers::write_claude(&input, account, &dir);
    }
    let Ok(theirs) = fs::read_to_string(statusline_saved()?) else {
        return Ok(());
    };
    if crate::status::is_statusline(&theirs) {
        return Ok(()); // saved by an older install: running it would call this again
    }
    // Their command is the one Claude Code ran as a shell line before; it runs the same way.
    let mut child = vibeconsole_core::program("sh")
        .arg("-c")
        .arg(theirs.trim())
        .stdin(std::process::Stdio::piped())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(input.as_bytes());
    }
    child.wait()?;
    Ok(())
}

/// v7.7 ticket 157: a problem `doctor` reports, with its fix.
#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    /// What it is about (`uinput`, `prerequisite`, `window extension`).
    pub stage: &'static str,
    pub message: String,
    pub fix: Fix,
}
#[derive(Clone, Debug, PartialEq)]
pub enum Fix {
    /// A fixed program with fixed arguments (never a shell line), run after `ask` is
    /// answered yes.
    Run { args: Vec<String>, ask: String },
    /// What to run yourself.
    Show(String),
    /// v7.7 ticket 242: VibeConsole's own Start or repair Wispr Flow (a transition: held keys
    /// released, output paused while it runs), after asking.
    Flow,
}
/// What a missing prerequisite's Fedora package is called.
const PACKAGES: [(&str, &str); 5] = [
    ("gio", "glib2"),
    ("wpctl", "wireplumber"),
    ("systemctl", "systemd"),
    ("tmux", "tmux"),
    ("wl-copy", "wl-clipboard"),
];
/// v7.7 ticket 157: doctor's problems that have a fix, from what was probed: `/dev/uinput`
/// (`None` when it opens), the prerequisites on PATH and the window extension answering.
/// `exe`: this program, which the uinput repair runs as root.
pub fn problems(
    uinput: Option<Access>,
    on_path: impl Fn(&str) -> bool,
    extension: bool,
    exe: Option<&str>,
) -> Vec<Problem> {
    let mut found = Vec::new();
    if let Some(access) = uinput {
        found.push(Problem {
            stage: "uinput",
            message: format!("VibeConsole can't send keys: {}", access.explain()),
            fix: uinput_fix(&access, exe),
        });
    }
    for (program, package) in PACKAGES {
        if !on_path(program) {
            found.push(Problem {
                stage: "prerequisite",
                message: format!("{program} missing"),
                fix: Fix::Show(format!("Install it: sudo dnf install {package}")),
            });
        }
    }
    if !extension {
        found.push(Problem {
            stage: "window extension",
            message: "Window extension off: launcher pads can't minimize or close windows".into(),
            fix: Fix::Run {
                args: ["gnome-extensions", "enable", EXTENSION_UUID]
                    .map(String::from)
                    .to_vec(),
                ask: format!(
                    "Turn on the window extension? (gnome-extensions enable {EXTENSION_UUID}; after vibeconsole install it needs one logout and login first)"
                ),
            },
        });
    }
    found
}
/// wispr-flow ticket 01: the repair that lasts across reboots, saying what it writes; none
/// where an administrator's setting decides.
fn uinput_fix(access: &Access, exe: Option<&str>) -> Fix {
    if let Some(file) = &access.kept {
        return Fix::Show(format!(
            "Ask whoever set {} to let the signed-in user open /dev/uinput (TAG+=\"uaccess\" in a udev rule named before 73-seat-late.rules) and to load the uinput module at boot.",
            file.display()
        ));
    }
    let Some(exe) = exe else {
        return Fix::Show("Run sudo vibeconsole uinput-access install.".into());
    };
    let files = (access.missing().iter())
        .map(|(file, _)| format!("/{file}"))
        .collect::<Vec<_>>();
    let writes = match files.is_empty() {
        true => "It writes no files".into(),
        false => format!("It writes {}", files.join(" and ")),
    };
    Fix::Run {
        args: ["pkexec", exe, "uinput-access", "install"]
            .map(String::from)
            .to_vec(),
        ask: format!(
            "Repair keyboard access, now and after each reboot? It asks for your password. {writes}, loads the uinput module if needed and gives only the user signed in at this computer access. No groups or other files change; a failed repair is undone."
        ),
    }
}
/// v7.7 ticket 192: the status lights doctor checks, by their doctor label, each with
/// whether Status light patterns has it on (the master Status lights switch included).
pub fn light_switches(
    status_lights: bool,
    p: &crate::status::DevicePatterns,
) -> [(&'static str, bool); 7] {
    [
        ("Xbox button light", p.on[1]),
        ("Keyboard light", p.keyboard_on),
        ("Keyboard M light", p.keyboard_on && p.keyboard_leds[3]),
        ("RGB keyboard", p.rgb_devices[0].on),
        ("Speakers RGB", p.rgb_devices[1].on),
        ("Mousepad RGB", p.rgb_devices[2].on),
        ("Mouse light (Logitech G502)", p.rgb_devices[3].on),
    ]
    .map(|(label, on)| (label, on && status_lights))
}
/// A light's doctor line (what its probe found) with its switch; switched on but
/// unavailable is also a problem.
pub fn light_check(
    label: &'static str,
    on: Option<bool>,
    found: std::result::Result<String, String>,
) -> (String, Option<Problem>) {
    let switch = match on {
        Some(true) => "on in Status light patterns",
        Some(false) => "off in Status light patterns",
        None => "switch unknown: the config didn't load",
    };
    let line = |text: &str| format!("{text} · {switch}");
    match found {
        Ok(text) => (line(&text), None),
        Err(text) => (
            line(&text),
            // v7.8 ticket 63: the probe's text starts with the label the stage already names.
            (on == Some(true)).then(|| {
                let rest = text.strip_prefix(label).and_then(|t| t.strip_prefix(": "));
                light_problem(label, rest.map_or(text.clone(), str::to_owned))
            }),
        ),
    }
}
/// v7.8 ticket 63: the Xbox button light's probe; with no Xbox controller connected there is
/// no light to report (an error controller list still probes, so a light problem shows).
/// `sys` is `/sys`: its `class/leds`, and the controller's link when there is no light.
pub fn xbox_light_found(connected: bool, sys: &Path) -> std::result::Result<String, String> {
    if !connected {
        return Ok("Xbox button light: no Xbox controller connected".into());
    }
    crate::gamepad::ButtonLight::open(&sys.join("class/leds"))
        .map(|light| light.describe())
        .map_err(|error| {
            // v7.9 ticket 69: on Bluetooth the reason is the link, not xpad.
            match crate::gamepad::xbox_link(sys) {
                (Some(crate::gamepad::Link::Bluetooth), driver) if error.contains("no xone controller light") => {
                    format!(
                        "Xbox button light: unavailable: the controller is on Bluetooth with {}; \
                         its Xbox button light works only with xone over USB (cable or xone dongle)",
                        driver.as_deref().unwrap_or("an unknown driver")
                    )
                }
                _ => error,
            }
        })
}
/// v7.7 ticket 192: a light switched on in Status light patterns that isn't available.
pub fn light_problem(label: &'static str, message: String) -> Problem {
    Problem {
        stage: label,
        message,
        fix: Fix::Show(format!(
            "{label} is switched on in Status light patterns but isn't available. Fix the cause above, or switch it off there."
        )),
    }
}
/// Whether `program` is a file in a PATH folder (looked up, never run).
pub fn on_path(program: &str) -> bool {
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .any(|p| p.join(program).is_file())
}
/// The gdbus call that asks whether the window extension answers (run through a runner).
pub const EXTENSION_PROBE: [&str; 10] = [
    "gdbus",
    "call",
    "--session",
    "--dest",
    "org.freedesktop.DBus",
    "--object-path",
    "/org/freedesktop/DBus",
    "--method",
    "org.freedesktop.DBus.NameHasOwner",
    "org.vibeconsole.Windows",
];

/// `doctor`'s login-service line (v7 ticket 01). Nothing in VibeConsole disables the unit
/// on its own; `startup-disable` (e.g. a test guide's cleanup) does, so doctor says so.
fn login_doctor(installed: bool, mut systemctl: impl FnMut(&[&str]) -> Result<()>) -> String {
    if !installed {
        "Login service: not installed (vibeconsole startup-enable starts VibeConsole at login)"
            .into()
    } else if systemctl(&["is-enabled", "--quiet", UNIT]).is_ok() {
        "Login service: enabled (starts at login)".into()
    } else {
        "Login service: WARNING installed but disabled, so VibeConsole won't start at login; turn it on with: vibeconsole startup-enable".into()
    }
}
/// v7.7 ticket 247: doctor's run-state line: the service's own run state while it is active
/// (as `startup-status` shows it), else that it isn't running. Read only.
fn run_doctor(
    mut systemctl: impl FnMut(&[&str]) -> Result<()>,
    file: std::result::Result<&Path, String>,
) -> String {
    if systemctl(&["is-active", "--quiet", UNIT]).is_ok() {
        run_state_line(file)
    } else {
        "Run state: the login service isn't running".into()
    }
}
/// v9 ticket 12: doctor's last 20 mode changes, newest first, from the journal (`journalctl`'s
/// answer to these arguments). Read only.
fn mode_changes(mut journalctl: impl FnMut(&[&str]) -> Result<String>) -> Vec<String> {
    let found = journalctl(&[
        "--user",
        "-t",
        "vibeconsole",
        "-g",
        MODE_LINE,
        "-n",
        "20",
        "-o",
        "short-iso",
        "-q",
        "--no-pager",
    ]);
    let lines = match found {
        Err(error) => return vec![format!("Mode changes: unavailable: {error}")],
        Ok(text) => text,
    };
    let lines = (lines.lines())
        .filter(|line| !line.chars().any(char::is_control))
        .filter_map(|line| {
            let (head, change) = line.split_once(MODE_LINE)?;
            Some(format!("  {}  {change}", head.split(' ').next()?))
        })
        .take(20)
        .collect::<Vec<_>>();
    if lines.is_empty() {
        return vec!["Mode changes: none in the journal yet".into()];
    }
    let title = format!("Last {} mode changes, newest first:", lines.len());
    std::iter::once(title).chain(lines).collect()
}
/// What `journalctl` prints; its exit 1 with nothing said means no line matched.
fn journalctl(args: &[&str]) -> Result<String> {
    let output = vibeconsole_core::program("journalctl")
        .args(args)
        .output()?;
    let said = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() && !said.trim().is_empty() {
        return Err(format!("journalctl: {}", said.trim()).into());
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}
/// v7.7 ticket 215: `startup-status`'s run-state line from systemctl's answer (0 running,
/// 3 not running; other codes already failed in `status_outcome`).
fn startup_run_line(code: Option<i32>, file: std::result::Result<&Path, String>) -> String {
    match code {
        Some(0) => run_state_line(file),
        _ => "Run state: the login service isn't running".into(),
    }
}
/// v7.7 ticket 224: the service's run state from the file it writes on each change; read
/// only. A file that can't be read says why, never guessed.
pub(crate) fn run_state_line(file: std::result::Result<&Path, String>) -> String {
    // v7.7 ticket 248: the service rewrites the file only on a change (v9 ticket 93: or a new
    // Flow try, keeping the first one's time), so its age is how long this state has lasted; an unreadable time means no duration, never a guess.
    let since = file
        .as_ref()
        .ok()
        .and_then(|f| fs::metadata(f).ok()?.modified().ok())
        .and_then(|at| std::time::SystemTime::now().duration_since(at).ok());
    let read =
        file.and_then(|f| fs::read_to_string(f).map_err(|e| format!("{}: {e}", f.display())));
    // v7.7 ticket 246 (215's rule): only a state the service writes is shown; anything else
    // (another format, control characters that could reach the terminal) is refused.
    let parsed = |state: &str| {
        (state.starts_with("running (") || state.starts_with("paused: "))
            && !state.chars().any(char::is_control)
    };
    match read.as_deref().map(str::trim) {
        Ok(state) if !state.is_empty() && !parsed(state) => {
            "Run state: run state unavailable: the state file isn't one the service writes".into()
        }
        Ok(state) if !state.is_empty() => match (state.strip_prefix("paused:"), since) {
            (Some(why), Some(since)) => format!("Run state: paused for {}:{why}", how_long(since)),
            _ => format!("Run state: {state}"),
        },
        Ok(_) => "Run state: run state unavailable: the service wrote an empty state".into(),
        Err(why) => format!("Run state: run state unavailable: {why}"),
    }
}
/// v7.7 ticket 248: `40 s`, `3 min`, `2 h 5 min`.
fn how_long(time: std::time::Duration) -> String {
    let secs = time.as_secs();
    match secs {
        0..60 => format!("{secs} s"),
        60..3600 => format!("{} min", secs / 60),
        _ => format!("{} h {} min", secs / 3600, secs % 3600 / 60),
    }
}
/// v7 ticket 95: what `systemctl --user status`'s exit code means. 0 (running) and 3 (not
/// running) are answers, already printed by systemctl; anything else (4: no such unit) or a
/// kill by a signal is an error naming its stage.
fn status_outcome(code: Option<i32>) -> Result<()> {
    match code {
        Some(0 | 3) => Ok(()),
        Some(code) => Err(format!(
            "startup-status: systemctl --user status {UNIT} failed (exit status {code})"
        )
        .into()),
        None => Err("startup-status: systemctl was stopped by a signal".into()),
    }
}
/// v7.8 ticket 08: the source tree's commit when `doctor` runs inside VibeConsole's repo, to
/// say whether the running build matches it; None anywhere else.
fn here_commit() -> Option<String> {
    let cargo = std::fs::read_to_string("Cargo.toml").ok()?;
    if !cargo.contains("name = \"vibeconsole\"") {
        return None;
    }
    let out = vibeconsole_core::program("git")
        .args(["rev-parse", "--short=7", "HEAD"])
        .output()
        .ok()?;
    let commit = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (out.status.success() && !commit.is_empty()).then_some(commit)
}

const CLI_NOT_FOUND: &str = "CLI not found · ";
/// v7.9 ticket 86: a tool's hooks line (`Name status hooks: <state>`) with "CLI not found"
/// when its program isn't on `path_var` (looked up, never run).
fn with_cli(line: String, program: &str, path_var: &str) -> String {
    if crate::mappings::executable_on_path(path_var, program) {
        return line;
    }
    line.replacen(": ", &format!(": {CLI_NOT_FOUND}"), 1)
}
/// v7.8 ticket 08: `doctor`'s checklist, one line per area, built only from the lines of the
/// checks just made (`doctor --all` prints those lines): 🟢 works, 🟡 works with limits,
/// 🔴 missing, with the check's own reason or fix. An area with nothing to say is left out.
fn checklist(
    lines: &[String],
    here: &Option<String>,
    controllers: std::result::Result<&[ControllerConnection], &str>,
) -> Vec<String> {
    // What a check said after `prefix: `, for every line that starts with `prefix`.
    let said = |prefix: &str| -> Vec<&str> {
        lines
            .iter()
            .filter_map(|l| l.strip_prefix(prefix))
            .map(|rest| {
                rest.trim_start_matches(|c| c != ':')
                    .trim_start_matches(':')
                    .trim()
            })
            .collect()
    };
    let first = |prefix: &str| said(prefix).first().copied().unwrap_or("");
    let ok = |text: &str| {
        [
            "available",
            "ready",
            "installed",
            "answering",
            "running",
            "enabled",
        ]
        .iter()
        .any(|w| text.starts_with(w))
    };
    let row = |mark: &str, label: &str, detail: String| format!("{mark} {label:<21} {detail}");
    let mut out = Vec::new();
    // Build and service.
    let version = lines.first().map_or("", String::as_str);
    let built = version
        .rsplit_once("commit ")
        .map(|(_, c)| c.trim_end_matches(')'));
    let matches = match (built, here) {
        (Some(b), Some(h)) if h.starts_with(b) || b.starts_with(h.as_str()) => {
            Some("installed build matches")
        }
        (Some(_), Some(_)) => Some("installed build differs from this source (mise run install)"),
        (None, Some(_)) => Some("a local build (no commit recorded)"),
        _ => None,
    };
    let state = first("Run state");
    // v7.9 ticket 167: the Run state line is the state file's only while systemd says the
    // service is active, so paused or unreadable means active, in the state's own words.
    let service = match (first("Login service"), state) {
        (_, s) if s.starts_with("running") => "login service running".to_owned(),
        (_, s) if s.starts_with("paused") || s.starts_with("run state unavailable") => {
            format!("login service active, {s}")
        }
        (l, _) if l.starts_with("enabled") => "login service enabled, not running".to_owned(),
        _ => "login service off (vibeconsole startup-enable)".to_owned(),
    };
    let build_mark = match (state.starts_with("running"), matches) {
        (true, None | Some("installed build matches" | "a local build (no commit recorded)")) => {
            "🟢"
        }
        _ => "🟡",
    };
    let mut build = vec![version.trim_start_matches("vibeconsole ").to_owned()];
    build.extend(matches.map(str::to_owned));
    build.push(service);
    out.push(row(build_mark, "VibeConsole", build.join(" · ")));
    // Akai.
    match (
        said("MIDI identity").first(),
        said("MIDI unavailable").first(),
    ) {
        (Some(_), _) => {
            let program = state
                .split_once('(')
                .map(|(_, p)| p.trim_end_matches(')'))
                .filter(|p| p.starts_with("Program"))
                .map(|p| format!(" · {}", p.to_lowercase()))
                .unwrap_or_default();
            out.push(row("🟢", "Akai MPK mini 3", format!("connected{program}")));
        }
        (None, Some(e)) => out.push(row("🔴", "Akai MPK mini 3", e.to_string())),
        _ => {}
    }
    // Each Xbox controller.
    match controllers {
        Ok([]) => out.push(row("🔴", "Xbox controller", NO_XBOX_CONTROLLER.into())),
        Err(error) => out.push(row("🔴", "Xbox controller", error.into())),
        Ok(pads) => {
            for pad in pads {
                let mut detail = format!("{} · {}", pad.name, pad.details);
                let mark = if let Some(warning) = pad.mapping_warning() {
                    detail.push_str(&format!(" · {warning}"));
                    "🟡"
                } else {
                    "🟢"
                };
                out.push(row(mark, "Xbox controller", detail));
            }
        }
    }
    // v7.9 ticket 41: each added button device.
    for text in said("Keyboard keys") {
        let mark = match text.starts_with("ready") {
            true => "🟢",
            false => "🔴",
        };
        out.push(row(mark, "Keyboard keys", text.into()));
    }
    for text in said("Button device") {
        let mark = match text {
            t if t.starts_with("connected") => "🟢",
            t if t.starts_with("not connected") => "🟡",
            _ => "🔴",
        };
        out.push(row(mark, "Button device", text.into()));
    }
    // Xbox headset, uinput, window extension, sound: one check each.
    for (prefix, label, missing) in [
        ("Xbox headset audio", "Xbox headset audio", "🟡"),
        ("Xbox rumble", "Xbox rumble", "🟡"),
        ("uinput", "uinput (keys)", "🔴"),
        ("Window control extension", "Window extension", "🟡"),
        ("wpctl", "Sound (wpctl)", "🔴"),
    ] {
        if let Some(text) = said(prefix).first() {
            let mark = if ok(text) { "🟢" } else { missing };
            out.push(row(mark, label, text.to_string()));
        }
    }
    // v7.9 ticket 278: the password-free driver switch, once set up: 🟡 when its copy of
    // VibeConsole isn't this one (or couldn't be compared).
    let helper = first("Password-free Xbox driver switch");
    if !helper.is_empty() && !helper.starts_with("not set up") {
        let mark = if helper.starts_with("on ") {
            "🟢"
        } else {
            "🟡"
        };
        out.push(row(mark, "Password-free switch", helper.into()));
    }
    let dictation = first("Dictation app");
    if crate::mappings::Dictation::ALL
        .iter()
        .any(|app| app.bus().is_some() && dictation.starts_with(app.name()))
    {
        let mark = if dictation.ends_with("(running)") {
            "🟢"
        } else if dictation.contains("unavailable:") {
            "🔴"
        } else {
            "🟡"
        };
        out.push(row(mark, "Dictation app", dictation.into()));
    }
    // v9 ticket 39: green when the desktop says when it locks, red when it doesn't.
    // v9 ticket 47: yellow when the session asks instead of listening.
    let lock = first("Screen lock");
    if !lock.is_empty() {
        let mark = match lock {
            l if ok(l) => "🟢",
            l if l.starts_with("asked") => "🟡",
            _ => "🔴",
        };
        out.push(row(mark, "Screen lock", lock.into()));
    }
    // v7.9 ticket 45: red not ready, yellow almost, green ready.
    let free = first("Keyboard-free");
    if !free.is_empty() {
        let mark = match free {
            f if f.starts_with("ready") => "🟢",
            f if f.starts_with("almost") => "🟡",
            _ => "🔴",
        };
        out.push(row(mark, "Keyboard-free", free.into()));
    }
    // Keyboard lights and RGB: what is available, by name.
    let group = |prefixes: &[&str]| -> Vec<(String, bool, String)> {
        lines
            .iter()
            .filter(|l| prefixes.iter().any(|p| l.starts_with(p)))
            .filter_map(|l| {
                let (name, text) = l.split_once(": ")?;
                Some((
                    name.to_owned(),
                    text.starts_with("available"),
                    text.to_owned(),
                ))
            })
            .collect()
    };
    for (label, prefixes) in [
        // The G light is never offered (it turns on Razer game mode): not a limit to report.
        (
            "Keyboard lights",
            &["Keyboard light", "Keyboard M light"][..],
        ),
        (
            "RGB",
            &[
                "RGB keyboard",
                "Speakers RGB",
                "Mousepad RGB",
                "Mouse light",
            ][..],
        ),
    ] {
        let found = group(prefixes);
        if found.is_empty() {
            continue;
        }
        // A keyboard light's name is the LED its check found: "available (<board>: Scroll Lock)".
        let led = |name: &String, text: &String| match label {
            "Keyboard lights" => text
                .split_once('(')
                .and_then(|(_, t)| t.split_once(')'))
                .and_then(|(t, _)| t.rsplit_once(": "))
                .map_or(name.clone(), |(_, led)| led.to_owned()),
            _ => name.clone(),
        };
        let on = found
            .iter()
            .filter(|(_, a, _)| *a)
            .map(|(n, _, t)| led(n, t))
            .collect::<Vec<_>>();
        let off = found.iter().filter(|(_, a, _)| !*a).collect::<Vec<_>>();
        let (mark, detail) = match (on.is_empty(), off.first()) {
            (false, None) => ("🟢", on.join(", ")),
            (false, Some((name, _, _))) => {
                ("🟡", format!("{} · {name} unavailable", on.join(", ")))
            }
            (true, Some((name, _, text))) => ("🔴", format!("{name}: {text}")),
            (true, None) => continue,
        };
        out.push(row(mark, label, detail));
    }
    // Agents and hooks.
    // v7.8 ticket 74: each agent tool's line (`status::Tool::hooks_status`).
    let labels = crate::status::TOOLS.map(|tool| format!("{} status hooks", tool.name));
    let hooks = group(&labels.each_ref().map(String::as_str));
    if !hooks.is_empty() {
        // v7.9 ticket 86: only tools whose CLI is on PATH count (`with_cli`).
        let name = |n: &String| n.replace(" status hooks", "");
        let (found, absent): (Vec<_>, Vec<_>) = hooks
            .iter()
            .partition(|(_, _, t)| !t.starts_with(CLI_NOT_FOUND));
        let missing = found
            .iter()
            .find(|(_, _, t)| !t.starts_with("installed"))
            .map(|(n, _, t)| format!("{n}: {t}"));
        let names = |tools: &[&(String, bool, String)]| {
            tools
                .iter()
                .map(|(n, _, _)| name(n))
                .collect::<Vec<_>>()
                .join(", ")
        };
        out.push(match missing {
            _ if found.is_empty() => row(
                "🟡",
                "Agent hooks",
                format!("no agent CLI found: {}", names(&absent)),
            ),
            None => row("🟢", "Agent hooks", format!("installed: {}", names(&found))),
            Some(first) => row("🟡", "Agent hooks", first),
        });
    }
    // Problems the checks found (config, lights) stay visible.
    for problem in lines.iter().filter(|l| l.starts_with("Problem · ")) {
        out.push(row(
            "🔴",
            "Problem",
            problem.trim_start_matches("Problem · ").to_owned(),
        ));
    }
    out.push("More: vibeconsole doctor --all".into());
    out
}

/// Setup and login-service commands `main` hands to `command`.
pub const COMMANDS: [&str; 9] = [
    "install",
    "install-skills",
    "uninstall",
    "doctor",
    "startup-enable",
    "startup-start",
    "startup-stop",
    "startup-status",
    "startup-disable",
];
pub fn command(command: &str, flags: &[String]) -> Result<()> {
    let doctor_all = command == "doctor" && flags == ["--all"]; // v7.8 ticket 08
    if !doctor_all
        && (flags
            .iter()
            .any(|s| s != "--feedback" && s != "--start-flow")
            || (!flags.is_empty() && command != "startup-enable"))
    {
        return Err("flags: doctor --all; startup-enable --feedback, --start-flow".into());
    }
    let binary = binary()?;
    match command {
        // mise ticket 10: what System → Install /skills does, for `scripts/install.sh`.
        "install-skills" => {
            let done = install_skills(&home()?).map_err(|e| match e.to_string() {
                text if text.starts_with("install skills") => text,
                text => format!("install skills: {text}"),
            })?;
            println!("{done}");
        }
        "install" => {
            let _owner = Owner::acquire("installer")?;
            fs::create_dir_all(binary.parent().unwrap())?;
            let source = std::env::current_exe()?;
            if source != binary {
                let temp = binary.with_extension("new");
                let mut output = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o755)
                    .open(&temp)?;
                let result = (|| -> Result<()> {
                    std::io::copy(&mut File::open(source)?, &mut output)?;
                    output.sync_all()?;
                    fs::set_permissions(&temp, fs::Permissions::from_mode(0o755))?;
                    fs::rename(&temp, &binary)?;
                    Ok(())
                })();
                if result.is_err() {
                    let _ = fs::remove_file(&temp);
                }
                result?;
            }
            println!(
                "Installed {}. Installation does not enable/start login startup. Add ~/.local/bin to PATH if needed.",
                binary.display()
            );
            let extension = extension_dir()?;
            if install_extension_and_unit(&extension, &unit()?, systemctl)? {
                println!("Login service unit updated; enabled/disabled is unchanged.");
            }
            println!("{}", login_doctor(unit()?.is_file(), systemctl));
            println!(
                "Window control extension installed in {}. Launcher pads minimize/close only once it is enabled: log out and in once (GNOME Wayland loads new extensions at login), then run: gnome-extensions enable {EXTENSION_UUID}",
                extension.display()
            );
            match install_driver_helper(
                &binary,
                Path::new(crate::gamepad::HELPER_DIR),
                Path::new(crate::gamepad::HELPER_POLICY),
                confirm_driver_helper,
                |args| crate::gamepad::run_program()(args),
            ) {
                Ok(Some(message)) => println!("{}", message.trim()),
                Ok(None) => {}
                Err(error) => eprintln!("install: Xbox driver helper: {error}"),
            }
        }
        "startup-enable" => {
            login(Login::Enable)?;
            println!(
                "Login startup enabled. Start explicitly with vibeconsole startup-start; journalctl --user -u vibeconsole.service shows program, Flow, and output status."
            );
            if !flags.is_empty() {
                println!(
                    "Legacy startup-enable flags ignored; saved Flow setting and verified program now control startup."
                );
            }
        }
        "startup-start" => systemctl(&["start", "vibeconsole.service"])?,
        "startup-stop" => systemctl(&["stop", "vibeconsole.service"])?,
        "startup-status" => {
            let status = vibeconsole_core::program("systemctl")
                .args(["--user", "status", UNIT, "--no-pager"])
                .status()
                .map_err(|e| format!("startup-status: systemctl unavailable: {e}"))?;
            status_outcome(status.code())?;
            // v7.7 ticket 224: whether output runs or is paused, as the service reports it;
            // ticket 215: and when it isn't running, that it isn't (doctor's words).
            let file = crate::status::state_dir().map(|d| d.join(crate::terminal::RUN_STATE));
            println!(
                "{}",
                startup_run_line(status.code(), file.as_deref().map_err(|e| e.to_string()))
            );
        }
        "startup-disable" => {
            systemctl(&["disable", "--now", "vibeconsole.service"])?;
            println!(
                "Login startup disabled: VibeConsole won't start at login. Turn it back on with: vibeconsole startup-enable"
            );
        }
        "uninstall" => {
            if unit()?.exists() {
                managed(&unit()?)?;
                systemctl(&["disable", "--now", "vibeconsole.service"])?;
                fs::remove_file(unit()?)?;
                systemctl(&["daemon-reload"])?;
            }
            let _owner = Owner::acquire("installer")?;
            if binary.exists() {
                fs::remove_file(&binary)?;
            }
            let extension = extension_dir()?;
            if extension.exists() {
                fs::remove_dir_all(&extension)?;
            }
            println!(
                "Removed VibeConsole executable/service and window extension; saved mappings preserved."
            );
        }
        "doctor" => {
            let mut out: Vec<String> = Vec::new();
            out.push(crate::version().to_string());
            out.push(format!(
                "Session: {} / {}",
                std::env::var("XDG_SESSION_TYPE").unwrap_or_default(),
                std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default()
            ));
            out.push(uinput_line());
            let akai_port = crate::input_port();
            let akai = akai_port.is_ok();
            out.push(midi_line(akai_port));
            // v7.7 ticket 250: the same open says whether a terminal run's Xbox wake works.
            let controllers = crate::gamepad::Pad::open()
                .map(|pad| pad.connection_info())
                .map_err(|error| error.to_string());
            out.push(controllers_line(controllers.as_deref()));
            out.extend(battery_lines(controllers.as_deref().unwrap_or_default()));
            out.push(crate::wake::line(
                controllers.as_ref().map(|_| ()).map_err(Clone::clone),
            ));
            out.push(crate::gamepad::headset().to_string());
            out.push(crate::gamepad::rumble_status(Path::new("/sys"))); // v9 ticket 54
            // v7.9 tickets 278, 290: whether the password-free switch runs the installed
            // VibeConsole, whichever build asks.
            out.push(crate::gamepad::driver_helper_line(
                crate::gamepad::driver_helper_installed(),
                || {
                    crate::gamepad::driver_helper_stale(
                        &binary,
                        std::path::Path::new(crate::gamepad::HELPER_DIR),
                    )
                },
            ));
            let config = crate::mappings::load_config(&crate::mappings::config_path()?);
            // v7.7 ticket 214: the login service's note that Flow can't hear its keyboard.
            let flow = crate::status::state_dir().and_then(|d| {
                Ok(std::fs::read_to_string(
                    d.join(crate::terminal::FLOW_MARKER),
                )?)
            });
            // wispr-flow ticket 11: not while another Dictation app is selected.
            if let Ok(text) = flow
                && (config.as_ref()).map_or(true, |c| c.dictation.repairable())
            {
                out.push(format!("Flow: {}", text.trim()));
            }
            if let Ok(config) = config {
                out.extend(dictation_lines(&config).into_iter().map(|(line, _)| line));
            }
            // v7.7 ticket 192: each light's probe, then its switch in Status light patterns.
            let mut found: Vec<std::result::Result<String, String>> = Vec::new();
            found.push(xbox_light_found(
                !matches!(controllers.as_deref(), Ok([])),
                Path::new("/sys"),
            ));
            // v7 ticket 113: the keyboard's lock-key LED (opened only, nothing sent) and RGB.
            // v9 ticket 67: the keyboards named here also get USB lines.
            let mut usb = vibeconsole_core::usb::Known::default();
            found.push(match crate::keyboard::LockLights::open() {
                Ok(lights) => {
                    let names = lights.names();
                    usb.boards.extend(names.iter().map(ToString::to_string));
                    Ok(format!("Keyboard light: available ({})", names.join(", ")))
                }
                Err(e) => Err(format!("Keyboard light: {e}")),
            });
            // v7 ticket 128: a Razer keyboard's M and G lights, and RGB.
            let razer = std::path::Path::new(crate::keyboard::RAZER);
            found.push(match crate::keyboard::macro_leds(razer).as_slice() {
                [] => Err(
                    "Keyboard M light: unavailable: OpenRazer's razerkbd driver isn't loaded, or its macro_led_state isn't writable (VibeConsole never installs it)".into()
                ),
                leds => {
                    let names = leds.iter().map(|l| l.name.clone()).collect::<Vec<_>>();
                    let line = format!("Keyboard M light: available ({})", names.join(", "));
                    usb.boards.extend(names);
                    Ok(line)
                }
            });
            // v7 ticket 128: opened only (brightness read), nothing sent.
            found.push(
                crate::keyboard::RgbKeyboards::open(razer, crate::status::Rgb::SPECTRUM)
                    .map(|rgb| {
                        let names = rgb.names();
                        usb.boards.extend(names.iter().map(ToString::to_string));
                        format!(
                            "RGB keyboard: available ({}; on pause and quit it goes back to the resting effect you pick in Status light patterns)",
                            names.join(", ")
                        )
                    })
                    .map_err(|e| e.to_string()),
            );
            // v7.7 ticket 189: the Razer speakers and mousepad, opened only, nothing sent: each
            // device and the effects it can show.
            let accessory = std::path::Path::new(crate::keyboard::RAZER_ACCESSORY);
            for (_, label, model) in crate::status::ACCESSORIES {
                found.push(
                    crate::keyboard::RgbKeyboards::open_accessory(
                        accessory,
                        crate::status::Rgb::SPECTRUM,
                        label,
                        model,
                    )
                    .map(|rgb| {
                        format!(
                            "{label}: available ({}; its brightness is left as it is)",
                            rgb.abilities().join("; ")
                        )
                    })
                    .map_err(|e| e.to_string()),
                );
            }
            // v7.7 ticket 190: the G502 logo through logirgb; only `logirgb profiles` runs.
            found.push(
                crate::keyboard::MouseLight::open(crate::keyboard::logirgb_runner())
                    .map(|_| "Mouse light (Logitech G502): available (logo: off, static, breathe, spectrum as cycle; a state is a logirgb preview, never stored in the mouse)".into())
                    .map_err(|e| e.to_string()),
            );
            let lights = crate::mappings::load_config(&crate::mappings::config_path()?)
                .ok()
                .map(|c| light_switches(c.status_lights, &c.device_lights));
            let mut light_problems = Vec::new();
            for (index, found) in found.into_iter().enumerate() {
                let (label, on) = match &lights {
                    Some(switches) => (switches[index].0, Some(switches[index].1)),
                    None => (light_switches(false, &Default::default())[index].0, None),
                };
                let (line, problem) = light_check(label, on, found);
                out.push(line.to_string());
                light_problems.extend(problem);
                if label == "Keyboard M light" {
                    out.push("Keyboard G light: unavailable: lighting it turns on Razer game mode, which turns off the Super key".to_string());
                }
            }
            for problem in &light_problems {
                out.push(format!("Problem · {}: {}", problem.stage, problem.message));
            }
            match crate::recording::permissions() {
                Ok(n) => out.push(format!(
                    "Physical-key recording: {n} readable keyboard(s); no events captured"
                )),
                Err(e) => out.push(format!(
                    "Recording unavailable: {e}; Select keys remains available"
                )),
            }
            for program in ["gio", "wpctl", "systemctl", "tmux", "wl-copy"] {
                let present = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
                    .any(|p| p.join(program).is_file());
                out.push(format!(
                    "{program}: {}",
                    if present {
                        "available"
                    } else {
                        "missing prerequisite"
                    }
                ));
            }
            out.push(format!(
                "Applications: {} visible installed entries (none launched)",
                crate::actions::catalog()?.len()
            ));
            // v7.7 ticket 197: each config file and whether it loaded (reads only).
            for line in vibeconsole_core::config::report(&crate::mappings::config_path()?) {
                out.push(line.to_string());
            }
            out.push(login_doctor(unit()?.is_file(), systemctl).to_string());
            // v7.7 ticket 247: running or paused, and why, as the service reports it.
            let file = crate::status::state_dir().map(|d| d.join(crate::terminal::RUN_STATE));
            out.push(run_doctor(systemctl, file.as_deref().map_err(|e| e.to_string())).to_string());
            // v7.7 ticket 203: where status lines go (checked, nothing written).
            out.push((if Path::new(JOURNAL).exists() {
                    "Status log: the login service and a terminal run write their status changes to the journal: journalctl --user -t vibeconsole"
                } else {
                    "Status log: unavailable: no journal (no /run/systemd/journal/socket); a terminal run shows its status on screen only"
                }).to_string());
            // v7.7 ticket 208: whether a terminal run can tell its own terminal is focused.
            out.push((match crate::actions::focused_title(crate::actions::gdbus_output) {
                    Ok(_) => "Own terminal focus: available (window extension); Shift, Ctrl, Alt or Super alone are held back while VibeConsole's terminal is focused".to_owned(),
                    Err(e) => format!("{e}; Shift, Ctrl, Alt or Super alone stay silent in menus. After vibeconsole install, log out and in once"),
                }).to_string());
            out.push("Agent terminals: tmux attach -t vibe".to_string());
            // v9 ticket 39: a desktop that doesn't say is unavailable, never guessed.
            // v9 ticket 47: and whether the session hears it at once or asks.
            out.push(crate::terminal::screen_lock_line(
                &crate::terminal::screen_lock_now(),
                crate::terminal::screen_lock_asking(),
            ));
            // v7.8 ticket 71: Orca is asked only when an agent is hosted there.
            if let Ok(config) = crate::mappings::load_config(&crate::mappings::config_path()?)
                && config.agents.iter().any(|a| a.host.backend().workspaces)
            {
                out.extend(orca_doctor(
                    &config,
                    crate::terminal::orca_live().as_deref(),
                ));
            }
            let path = std::env::var("PATH").unwrap_or_default();
            for tool in crate::status::TOOLS {
                out.push(with_cli(tool.hooks_status(), tool.program, &path));
            }
            let answering = vibeconsole_core::program("gdbus")
                .args([
                    "call",
                    "--session",
                    "--dest",
                    "org.freedesktop.DBus",
                    "--object-path",
                    "/org/freedesktop/DBus",
                    "--method",
                    "org.freedesktop.DBus.NameHasOwner",
                    "org.vibeconsole.Windows",
                ])
                .output()
                .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("true"));
            // v7.7 ticket 230: an older copy still running after an install.
            if let Some((line, _)) = extension_age(
                installed_extension_version(),
                crate::actions::running_extension_version(crate::actions::gdbus_output),
            ) {
                out.push(line.to_string());
            }
            out.push(format!(
                "Window control extension: {}",
                if answering {
                    "answering (launcher minimize/close available)".to_string()
                } else {
                    format!(
                        "not answering; after vibeconsole install, log out/in and run gnome-extensions enable {EXTENSION_UUID}"
                    )
                }
            ));
            // v7.9 ticket 45: working without a keyboard, from the saved config and the pads.
            match crate::mappings::load_config(&crate::mappings::config_path()?) {
                Ok(config) => {
                    usb.ids.extend(
                        (config.button_devices.iter())
                            .filter(|id| id.bus == 3)
                            .map(|id| (id.vendor, id.product)),
                    );
                    // Scanned only (read from /sys, never grabbed).
                    let devices = vibeconsole_core::button_devices::scan();
                    // v7.9 ticket 41: each added button device and whether it is connected.
                    let scanned = devices.as_deref().map_err(ToString::to_string);
                    out.extend(button_device_lines(&config.button_devices, scanned));
                    out.extend(keyboard_keys_line(&config, || {
                        crate::actions::running_extension_version(crate::actions::gdbus_output)
                    }));
                    // Listed only, never opened.
                    let midi = crate::midi::other_devices().unwrap_or_default();
                    let here = KeyboardFree {
                        gamepad: controllers.as_deref().is_ok_and(|p| !p.is_empty()),
                        // Connected as its "Button device:" line says: the session takes
                        // it over (not an identical twin, not the only letter keyboard).
                        button_devices: std::array::from_fn(|slot| {
                            (config.button_devices.get(slot)).is_some_and(|id| {
                                devices.as_deref().is_ok_and(|scanned| {
                                    vibeconsole_core::button_devices::connection(
                                        scanned,
                                        id,
                                        &config.button_devices,
                                    ) == Ok(true)
                                })
                            })
                        }),
                        akai,
                        midi: &midi,
                        dictation: out
                            .iter()
                            .any(|l| l.starts_with("Dictation app") && l.ends_with("(running)")),
                        speech: crate::mappings::executable_on_path(&path, "spd-say"),
                    };
                    out.push(keyboard_free_line(&config, here));
                }
                Err(e) => out.push(format!("Keyboard-free: unavailable: config: {e}")),
            }
            // v9 ticket 67: each device's USB descriptors, in both; serials in full (the user's
            // choice, 22 Dec 2026).
            for pad in controllers.iter().flatten() {
                match pad.bus_ids() {
                    (3, vendor, product) => usb.ids.push((vendor, product)),
                    (5, ..) => usb.bluetooth.push(pad.name.clone()),
                    _ => {}
                }
            }
            let usb = vibeconsole_core::usb::report(Path::new("/sys/bus/usb/devices"), &usb);
            // v7.8 ticket 08: a checklist by default; every line with --all.
            if flags.is_empty() {
                out = checklist(
                    &out,
                    &here_commit(),
                    controllers.as_deref().map_err(String::as_str),
                );
                let more = out.pop(); // the "More:" line stays last
                out.extend(usb);
                out.extend(mode_changes(journalctl));
                out.extend(more);
            } else {
                out.extend(usb);
                out.extend(mode_changes(journalctl));
            }
            println!("{}", out.join("\n"));
        }
        _ => return Err("unknown setup command".into()),
    }
    Ok(())
}

/// v7.9 ticket 41: one `doctor` line per added button device: connected (taken over while
/// running), not connected, or unavailable (the scan failed, or why it is never taken over).
fn button_device_lines(
    saved: &[vibeconsole_core::button_devices::Identity],
    scanned: std::result::Result<&[vibeconsole_core::button_devices::Device], String>,
) -> Vec<String> {
    (saved.iter())
        .map(|id| {
            let state = match &scanned {
                Err(e) => format!("unavailable: {e}"),
                Ok(devices) => {
                    match vibeconsole_core::button_devices::connection(devices, id, saved) {
                        Ok(false) => "not connected".into(),
                        Ok(true) => {
                            "connected (its keys are controls while VibeConsole runs)".into()
                        }
                        Err(why) => format!("unavailable: {why}"),
                    }
                }
            };
            format!("Button device: {state} · {}", id.label())
        })
        .collect()
}

/// v7.9 ticket 333: the `doctor` line for keys picked on the user's own keyboard, if any.
fn keyboard_keys_line(
    config: &crate::mappings::Config,
    version: impl FnOnce() -> crate::Result<Option<u32>>,
) -> Option<String> {
    let names = (crate::mappings::picked_keys(config).iter())
        .map(|&key| vibeconsole_core::button_devices::key_name(key))
        .collect::<Vec<_>>();
    if names.is_empty() {
        return None;
    }
    let state = match version() {
        Ok(Some(5..)) => "ready (caught while VibeConsole runs)".into(),
        Ok(_) => "unavailable: the running window extension is older; log out and in once".into(),
        Err(_) => "unavailable: the window extension isn't running".to_string(),
    };
    Some(format!("Keyboard keys: {state} · {}", names.join(", ")))
}

/// v7.8 ticket 71: one line per Orca agent: the live pane it matched, or why none did,
/// from the Agents pane's own matching. Workspace paths only.
fn orca_doctor(
    config: &crate::mappings::Config,
    live: Option<&[crate::status::OrcaSession]>,
) -> Vec<String> {
    use crate::terminal::OrcaPlace;
    let places = crate::terminal::orca_places(config, live, &[]);
    config
        .agents
        .iter()
        .filter(|a| a.host.backend().workspaces)
        .map(|agent| {
            let kind = &agent.launch;
            let why = match places.get(&agent.name) {
                _ if live.is_none() => {
                    "Orca unavailable: no answer from `orca worktree ps --json`".to_owned()
                }
                Some(OrcaPlace::Live(pane, _)) => {
                    format!("live in {} ({})", pane.workspace, pane.state.label())
                }
                Some(OrcaPlace::NotRunning) => format!("not running (no live {kind} pane in Orca)"),
                Some(OrcaPlace::OtherFolder(workspaces)) => format!(
                    "running only in another folder: {} (its folder is {})",
                    workspaces.join(", "),
                    config
                        .agent_directory(agent)
                        .ok()
                        .flatten()
                        .unwrap_or_default()
                ),
                Some(OrcaPlace::Several(workspaces)) => format!(
                    "status unknown: more than one live {kind} pane ({}); {} its folder or choose its session in 3 Agents",
                    workspaces.join(", "),
                    if agent.dir.is_some() { "narrow" } else { "set" }
                ),
                Some(OrcaPlace::Ended) => {
                    "the session chosen for it has ended; choose another in 3 Agents".to_owned()
                }
                Some(OrcaPlace::Unknown) | None => match config.agent_directory(agent) {
                    Err(error) => format!("status unknown: its folder: {error}"),
                    Ok(_) => "status unknown".to_owned(),
                },
            };
            format!("Orca agent {}: {why}", agent.name)
        })
        .collect()
}

/// v7.8 ticket 82: doctor --all's battery line for each controller: where its level comes
/// from, or why there is none.
fn battery_lines(controllers: &[ControllerConnection]) -> Vec<String> {
    (controllers.iter())
        .map(|pad| format!("Xbox battery: {}: {}", pad.name, pad.battery_source))
        .collect()
}

/// doctor's MIDI line: the Akai's port, or (v7.9 ticket 208) "MIDI unavailable" and the
/// cause without its stage, so the prefix never doubles.
fn midi_line(port: crate::Result<String>) -> String {
    match port {
        Ok(p) => format!("MIDI identity: {p} (no input opened)"),
        Err(e) => format!("MIDI unavailable: {}", vibeconsole_core::unstaged(&e)),
    }
}

/// doctor --all's controller line: each controller with its details, then its mapping:
/// the fallback warning, or (v7.8 ticket 59) an SDL mapping's name and IDs.
fn controllers_line(controllers: std::result::Result<&[ControllerConnection], &String>) -> String {
    let report = match controllers {
        Ok([]) => NO_XBOX_CONTROLLER.to_owned(),
        Err(error) => error.clone(),
        Ok(pads) => pads
            .iter()
            .map(
                |pad| match pad.mapping_warning().or_else(|| pad.mapping_details()) {
                    Some(mapping) => format!("{} ({} · {mapping})", pad.name, pad.details),
                    None => format!("{} ({})", pad.name, pad.details),
                },
            )
            .collect::<Vec<_>>()
            .join(", "),
    };
    format!("Xbox controllers: {report}")
}

/// v7.9 ticket 45: what the Keyboard-free line reads from this machine now.
#[derive(Clone, Copy, Default)]
struct KeyboardFree<'a> {
    gamepad: bool,
    /// Each saved button device, in `config.button_devices` order (its slot): connected now
    /// and taken over by the session.
    button_devices: [bool; vibeconsole_core::button_devices::LIMIT],
    /// The Akai's MIDI port is here.
    akai: bool,
    /// The other MIDI devices connected now, by name.
    midi: &'a [String],
    /// The dictation app Hold to talk drives is running.
    dictation: bool,
    /// `spd-say` is on PATH.
    speech: bool,
}

impl KeyboardFree<'_> {
    /// Some saved button device is connected and taken over.
    fn any_button_device(&self) -> bool {
        self.button_devices.contains(&true)
    }
}

/// v7.9 ticket 45: whether the user can work without a keyboard, from the saved config and
/// what is here now (nothing else is guessed). Not ready when a basic is missing, almost when
/// an extra is, ready otherwise; always the login-screen note. Only Default's assignments
/// count: a profile's work only while its app is in front. Only a gamepad confirms, cancels
/// and pauses. An assignment counts only when it can be pressed now: an Xbox one with a
/// gamepad here, a button device's (ticket 41) only while its own device (its slot in
/// `config.button_devices`) is connected, never a key picked on the user's own keyboard, and a
/// MIDI one when its device is the one the session uses and is connected.
fn keyboard_free_line(config: &crate::mappings::Config, here: KeyboardFree) -> String {
    use crate::actions::Action;
    use crate::mappings::Context;
    let pressable = |m: &crate::mappings::Mapping| {
        let context = m.context;
        if context.xbox_program().is_some() || context == Context::Answer {
            here.gamepad
        } else if context == Context::Buttons {
            // `Control::key(slot, _)` stores channel = slot + 1, and the slot is the device's
            // place in `config.button_devices`; slot KEYBOARD is the user's own keyboard, which
            // never counts. The key counts only while its own device is plugged in. Slot
            // KEYBOARD has no flag in `button_devices` either; the channel check keeps it out
            // even if that array grows.
            m.control.channel <= vibeconsole_core::button_devices::KEYBOARD
                && (m.control.channel.checked_sub(1))
                    .and_then(|slot| here.button_devices.get(usize::from(slot)))
                    .is_some_and(|plugged| *plugged)
        } else if let Some(device) = context.device() {
            (config.midi_devices.get(device)).is_some_and(|name| {
                config.midi_active.as_ref() == Some(name) && here.midi.contains(name)
            })
        } else if context.slot().is_some() {
            // The Akai's Programs 1–8, while the session uses the Akai and it is here.
            config.midi_active.is_none() && here.akai
        } else {
            // Legacy contexts 8–16 still load (mapping validation rejects only 17 up to
            // Context::Buttons), but a session never runs one, so they never count.
            false
        }
    };
    let mapped =
        |action: Action| (config.mappings.iter()).any(|m| m.action == action && pressable(m));
    let gamepad = here.gamepad;
    // A stick moves the pointer in an Xbox program, and a button in that same program clicks.
    let click = |program: u8| {
        config.mappings.iter().any(|m| {
            m.action == Action::Shortcut
                && m.context.xbox_program().is_some_and(|(p, _)| p == program)
                && m.keys.iter().any(|k| k == "MouseLeft")
        })
    };
    let basics = [
        (
            gamepad || here.any_button_device(),
            "a gamepad or button device",
            "a gamepad or button device",
        ),
        (gamepad, "confirm and cancel (A, B)", "confirm and cancel"),
        (
            gamepad,
            "pause and panic (View + Menu)",
            "pause and panic (View + Menu)",
        ),
    ];
    let talk = match (mapped(Action::HoldToTalk), here.dictation) {
        (true, true) => Ok("Hold to talk"),
        (true, false) => Err("Hold to talk (the dictation app isn't running)"),
        (false, _) => Err("Hold to talk"),
    };
    let spoken = match (config.look.spoken.is_empty(), here.speech) {
        (false, true) => Ok("spoken feedback"),
        (false, false) => Err("spoken feedback (spd-say not found)"),
        (true, _) => Err("spoken feedback"),
    };
    let pointer = gamepad
        && (1..)
            .zip(&config.xbox_mouse)
            .any(|(program, stick)| stick.side().is_some() && click(program));
    let extras = [
        talk,
        if pointer {
            Ok("pointer and click")
        } else {
            Err("pointer and click")
        },
        if mapped(Action::Answer) {
            Ok("answer agents")
        } else {
            Err("answer agents")
        },
        spoken,
    ];
    let mut ready = Vec::new();
    let mut missing = Vec::new();
    for (ok, yes, no) in basics {
        if ok {
            ready.push(yes)
        } else {
            missing.push(no)
        }
    }
    let basic_missing = !missing.is_empty();
    for extra in extras {
        match extra {
            Ok(name) => ready.push(name),
            Err(name) => missing.push(name),
        }
    }
    let state = match (basic_missing, missing.is_empty()) {
        (true, _) => "not ready",
        (false, false) => "almost",
        (false, true) => "ready",
    };
    let mut parts = Vec::new();
    if !missing.is_empty() {
        parts.push(format!("missing: {}", missing.join(" · ")));
    }
    if !ready.is_empty() {
        let list = ready.join(" · ");
        parts.push(if missing.is_empty() {
            list
        } else {
            format!("ready: {list}")
        });
    }
    parts.push("note: the login screen after a reboot still needs a keyboard or auto-login".into());
    format!("Keyboard-free: {state}: {}", parts.join(" · "))
}

/// wispr-flow tickets 03, 08: what `doctor` says of the saved push-to-talk shortcut.
/// Whether VibeConsole may create its keyboard (opened only, none created).
fn uinput_line() -> String {
    match vibeconsole_core::uinput::check(Path::new("/")) {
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
fn dictation_lines(config: &crate::mappings::Config) -> Vec<(String, bool)> {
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
    // Not running stops Hold to talk; unknown is said as unknown, not as stopped.
    let stops = matches!(running, Ok(false));
    let mut out = vec![(dictation_line(config.dictation, running), stops)];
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
#[cfg_attr(test, allow(dead_code))] // tests fake it (`Dictation::fake_health`)
pub fn dictation_health(config: &crate::mappings::Config) -> Vec<String> {
    let uinput = vibeconsole_core::uinput::check(Path::new("/")).is_some();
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
            vibeconsole_core::unstaged(&error)
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// wispr-flow ticket 03: a saved Shift the desktop can't bind is a problem in `doctor`,
    /// the short one too; an unknown desktop is said to be unverified; no limit, no line.
    #[test]
    fn doctor_lists_a_flow_shortcut_the_desktop_cant_bind() {
        use crate::flow::Shortcuts;
        let keys = ["Shift".to_owned()];
        let portal = |bindings: &[&str]| {
            Shortcuts::Portal(Ok(crate::flow::Approved {
                bindings: vec![bindings.iter().map(|k| k.to_string()).collect()],
                unread: Vec::new(),
                us_layout: true,
                remapped: false,
            }))
        };
        let line = crate::flow::shortcut_line(&portal(&["Ctrl", "Space"]), &keys).unwrap();
        let short = checklist(&[line], &None, Ok(&[])).join("\n");
        assert!(
            short.contains("Flow shortcut") && short.contains("regular key"),
            "{short}"
        );
        let unknown =
            crate::flow::shortcut_line(&Shortcuts::Unknown("no portal".into()), &keys).unwrap();
        assert!(unknown.contains("not verified") && unknown.contains("no portal"));
        assert_eq!(crate::flow::shortcut_line(&Shortcuts::Any, &keys), None);
        // wispr-flow ticket 08: a valid one the desktop didn't approve, and one it did.
        let keys = ["Alt".to_owned(), "Space".into()];
        let line = crate::flow::shortcut_line(&portal(&["Ctrl", "Space"]), &keys).unwrap();
        let short = checklist(&[line], &None, Ok(&[])).join("\n");
        assert!(
            short.contains("holds Alt+Space") && short.contains("approved Ctrl+Space"),
            "{short}"
        );
        let same = crate::flow::shortcut_line(&portal(&["Alt", "Space"]), &keys).unwrap();
        assert!(
            same.contains("Alt+Space: the desktop approved it"),
            "{same}"
        );
    }

    /// v7.8 ticket 71: `doctor --all` says which live Orca pane each Orca agent matched, or
    /// why none did, from the same matching as the Agents pane.
    #[test]
    fn doctor_names_each_orca_agents_pane_or_why_none_matched() {
        let config = crate::mappings::Config {
            agents: [
                ("orca-claude", "claude", Some("/x/Documents")),
                ("orca-codex", "codex", None),
                ("orca-omp", "omp", Some("/x/Elsewhere")),
                ("orca-opencode", "opencode", None),
                ("orca-ended", "opencode", None),
            ]
            .map(|(name, kind, dir)| {
                let mut agent = crate::mappings::Agent::new(name, kind, name).unwrap();
                agent.host = crate::mappings::Host::Orca;
                agent.dir = dir.map(Into::into);
                agent.session = (name == "orca-ended").then(|| "gone".into());
                agent
            })
            .to_vec(),
            ..crate::mappings::Config::default()
        };
        let reply = r#"{"result":{"hostScope":{"hostIds":["local"]},"worktrees":[
            {"hostId":"local","path":"/x/Documents/VibeConsole","repo":"VibeConsole","agents":[
                {"agentType":"claude","paneKey":"a:claude","state":"working","hasLivePty":true},
                {"agentType":"omp","paneKey":"a:omp","state":"idle","hasLivePty":true},
                {"agentType":"opencode","orcaSessionId":"id-a","paneKey":"a:opencode","state":"idle","hasLivePty":true}]},
            {"hostId":"local","path":"/x/Trading","repo":"Trading","agents":[
                {"agentType":"opencode","orcaSessionId":"id-b","paneKey":"b:opencode","state":"idle","hasLivePty":true}]}
        ]}}"#;
        let live = crate::status::orca_live_sessions(reply).unwrap();
        assert_eq!(
            orca_doctor(&config, Some(&live)),
            [
                "Orca agent orca-claude: live in /x/Documents/VibeConsole (WORKING)",
                "Orca agent orca-codex: not running (no live codex pane in Orca)",
                "Orca agent orca-omp: running only in another folder: /x/Documents/VibeConsole (its folder is /x/Elsewhere)",
                "Orca agent orca-opencode: status unknown: more than one live opencode pane (/x/Documents/VibeConsole, /x/Trading); set its folder or choose its session in 3 Agents",
                "Orca agent orca-ended: the session chosen for it has ended; choose another in 3 Agents",
            ]
        );
        assert_eq!(
            orca_doctor(&config, None)[0],
            "Orca agent orca-claude: Orca unavailable: no answer from `orca worktree ps --json`"
        );
    }

    /// v9 ticket 12: the last 20 mode changes, or why there are none.
    #[test]
    fn doctor_shows_the_last_20_mode_changes() {
        let line = |n: usize| {
            format!(
                "2026-12-23T04:52:{n:02}+04:00 host vibeconsole[9]: {MODE_LINE}running → paused ({n})\n"
            )
        };
        let shown = mode_changes(|args| {
            assert!(args.windows(2).any(|a| a == ["-n", "20"]) && args.contains(&"vibeconsole"));
            Ok((0..25).map(line).collect::<String>() + "2026 x: Mode: \u{1b}[2J\n")
        });
        assert_eq!(shown.len(), 21);
        assert_eq!(shown[0], "Last 20 mode changes, newest first:");
        assert_eq!(
            shown[1],
            "  2026-12-23T04:52:00+04:00  running → paused (0)"
        );
        // v9 ticket 125: with its cause, and an older line without one.
        let line = |change: &str| format!("2026 host vibeconsole[9]: {MODE_LINE}{change}\n");
        let (new, old) = (
            "starting → running (Program 1 detected) | keys released: 0",
            "starting → running | keys released: 0",
        );
        assert_eq!(
            mode_changes(|_| Ok(line(new) + &line(old)))[1..],
            [format!("  2026  {new}"), format!("  2026  {old}")]
        );
        assert_eq!(
            mode_changes(|_| Ok(String::new())),
            ["Mode changes: none in the journal yet"]
        );
        assert_eq!(
            mode_changes(|_| Err("no journalctl".into())),
            ["Mode changes: unavailable: no journalctl"]
        );
    }

    /// v7.8 ticket 08: doctor's checklist from fixture checks:
    /// each area's 🟢/🟡/🔴 with its own reason or fix, and only what the checks said.
    #[test]
    fn doctor_checklist_marks_each_area_from_its_check() {
        let today = [
            "vibeconsole 0.7.8 (v7.8 08, commit abc1234)",
            "Session: wayland / GNOME",
            "uinput read/write: ready (no keyboard created)",
            "MIDI identity: MPK mini 3:MPK mini 3 MIDI 1 32:0 (no input opened)",
            "Xbox headset audio: unavailable over Bluetooth · use the USB cable with xone",
            "Keyboard light: available (Razer BlackWidow: Scroll Lock) · on in Status light patterns",
            "Keyboard G light: unavailable: lighting it turns on Razer game mode, which turns off the Super key",
            "RGB keyboard: unavailable: OpenRazer's razerkbd driver isn't loaded · install it yourself",
            "wpctl: available",
            "Login service: enabled (starts at login)",
            "Run state: running (Program 1 verified)",
            "Claude Code status hooks: installed (/h/.claude/settings.json)",
            "Codex status hooks: installed (/h/.codex/hooks.json)",
            "Oh My Pi status hooks: CLI not found · missing (no /h/.omp/agent/extensions/vibeconsole.ts)",
            "Window control extension: answering (launcher minimize/close available)",
        ]
        .map(String::from);
        let pads = [ControllerConnection {
            name: "Xbox Wireless Controller".into(),
            details: "Bluetooth · xpadneo · battery 62% charging · profile 1 · mapped as Microsoft Xbox One".into(),
            mapping_source: crate::gamepad::MappingSource::SdlMappings,
            mapping_name: Some("Microsoft Xbox One".into()),
            uuid: [0; 16],
            battery_source: String::new(),
        }];
        let list = checklist(&today, &Some("abc1234".into()), Ok(&pads)).join("\n");
        for line in [
            "🟢 VibeConsole           0.7.8 (v7.8 08, commit abc1234) · installed build matches · login service running",
            "🟢 Akai MPK mini 3       connected · program 1 verified",
            "🟢 Xbox controller       Xbox Wireless Controller · Bluetooth · xpadneo · battery 62% charging · profile 1 · mapped as Microsoft Xbox One",
            "🟡 Xbox headset audio    unavailable over Bluetooth · use the USB cable with xone",
            "🟢 uinput (keys)         ready (no keyboard created)",
            "🟢 Sound (wpctl)         available",
            "🟢 Keyboard lights       Scroll Lock",
            "🔴 RGB                   RGB keyboard: unavailable: OpenRazer's razerkbd driver isn't loaded · install it yourself",
            "🟢 Agent hooks           installed: Claude Code, Codex",
            "🟢 Window extension      answering (launcher minimize/close available)",
            "More: vibeconsole doctor --all",
        ] {
            assert!(list.contains(line), "{line}\n{list}");
        }
        assert!(list.lines().count() <= 15, "{list}");
        // Missing pieces say why, in the check's own words; a stale build is named.
        let broken = [
            "vibeconsole 0.7.7 (v7.7 271, commit 0000000)",
            "uinput permission/device failure: the uinput kernel module isn't loaded, and nothing loads it at boot; fix it in 8 System › Problems",
            "MIDI unavailable: AKAI MPK mini 3 (USB 09e8:1049) is not connected",
            "Login service: disabled",
            "Run state: the login service isn't running",
            "Codex status hooks: not installed; Agents → Status hooks installs them",
            "Window control extension: not answering; after vibeconsole install, log out/in",
            "Problem · file I/O: lights.json unreadable",
        ]
        .map(String::from);
        let list = checklist(&broken, &Some("abc1234".into()), Ok(&[])).join("\n");
        for line in [
            "🟡 VibeConsole           0.7.7 (v7.7 271, commit 0000000) · installed build differs from this source (mise run install) · login service off (vibeconsole startup-enable)",
            "🔴 Akai MPK mini 3       AKAI MPK mini 3 (USB 09e8:1049) is not connected",
            "🔴 Xbox controller       none connected (USB or Bluetooth)",
            "🔴 uinput (keys)         the uinput kernel module isn't loaded, and nothing loads it at boot; fix it in 8 System › Problems",
            "🟡 Agent hooks           Codex status hooks: not installed; Agents → Status hooks installs them",
            "🟡 Window extension      not answering; after vibeconsole install, log out/in",
            "🔴 Problem               file I/O: lights.json unreadable",
        ] {
            assert!(list.contains(line), "{line}\n{list}");
        }
        // v7.9 ticket 167: "not running" only when systemd says so; an active service that is
        // paused or has no readable state yet says so in the state's own words.
        let service = |state: &str, login: &str| {
            let lines = [
                "vibeconsole 0.7.9 (v7.9 167, commit abc1234)".to_owned(),
                format!("Login service: {login}"),
                format!("Run state: {state}"),
            ];
            checklist(&lines, &None, Ok(&pads))[0].clone()
        };
        assert!(
            service("paused for 3 s: no Akai", "enabled (starts at login)")
                .ends_with("🟡 VibeConsole           0.7.9 (v7.9 167, commit abc1234) · login service active, paused for 3 s: no Akai"),
            "{}", service("paused for 3 s: no Akai", "enabled (starts at login)")
        );
        assert!(
            service(
                "run state unavailable: no file",
                "enabled (starts at login)"
            )
            .ends_with("· login service active, run state unavailable: no file")
        );
        assert!(
            service(
                "the login service isn't running",
                "enabled (starts at login)"
            )
            .ends_with("· login service enabled, not running")
        );
        assert!(
            service("the login service isn't running", "disabled")
                .ends_with("· login service off (vibeconsole startup-enable)")
        );
        // v7.9 ticket 86: a tool whose CLI isn't on PATH doesn't turn the row yellow; one that
        // is, with its hooks missing, does; none found says so.
        let hooks = |lines: &[&str]| {
            let lines = lines.iter().map(|l| l.to_string()).collect::<Vec<_>>();
            checklist(&lines, &None, Ok(&pads))
                .into_iter()
                .find(|l| l.contains("Agent hooks"))
                .unwrap()
        };
        assert_eq!(
            hooks(&[
                "Claude Code status hooks: installed (/h/.claude/settings.json)",
                "Codex status hooks: installed (/h/.codex/hooks.json)",
                "Oh My Pi status hooks: missing (no /h/.omp/agent/extensions/vibeconsole.ts)",
            ]),
            "🟡 Agent hooks           Oh My Pi status hooks: missing (no /h/.omp/agent/extensions/vibeconsole.ts)"
        );
        assert_eq!(
            hooks(&[
                "Claude Code status hooks: CLI not found · installed (/h/.claude/settings.json)",
                "Codex status hooks: CLI not found · missing (no /h/.codex/hooks.json)",
                "Oh My Pi status hooks: CLI not found · missing (no /h/.omp/agent/extensions/vibeconsole.ts)",
            ]),
            "🟡 Agent hooks           no agent CLI found: Claude Code, Codex, Oh My Pi"
        );
        // Outside the repo the build line doesn't compare.
        assert!(
            !checklist(&today, &None, Ok(&pads))
                .join("\n")
                .contains("installed build")
        );
    }

    /// v7.9 ticket 278: doctor says when the password-free switch's copy of VibeConsole differs
    /// from the installed build (contents, temp folders); an identical one is on; not set up
    /// says nothing in the checklist.
    /// v9 ticket 39: doctor names a desktop that doesn't say when the screen locks
    /// unavailable, in red, and one that does available.
    /// v9 ticket 47: a session that asks instead of listening is yellow and says why.
    #[test]
    fn doctor_names_a_screen_lock_the_desktop_does_not_report() {
        let asked = |answer, why: &str| {
            let lines = [
                "vibeconsole 0.7.1".into(),
                crate::terminal::screen_lock_line(
                    &crate::terminal::LockSources::gnome(answer),
                    Some(why.into()),
                ),
            ];
            checklist(&lines, &None, Ok(&[]))
                .into_iter()
                .find(|r| r.contains("Screen lock"))
                .unwrap()
        };
        let asking = asked(Ok(false), "the lock watcher ended");
        assert!(
            asking.starts_with("🟡 Screen lock")
                && asking.contains("asked every 0.5 s (the lock watcher ended)"),
            "{asking}"
        );
        assert!(asked(Err("no bus".into()), "ended").starts_with("🔴 Screen lock"));
        let row = |answer| {
            let lines = [
                "vibeconsole 0.7.1".into(),
                crate::terminal::screen_lock_line(
                    &crate::terminal::LockSources::gnome(answer),
                    None,
                ),
            ];
            checklist(&lines, &None, Ok(&[]))
                .into_iter()
                .find(|r| r.contains("Screen lock"))
                .unwrap()
        };
        let found = row(Ok(false));
        assert!(
            found.starts_with("🟢 Screen lock") && found.contains(" available ("),
            "{found}"
        );
        let missing = row(Err(
            "gdbus: Error: The name org.gnome.ScreenSaver was not provided".into(),
        ));
        assert!(
            missing.starts_with("🔴 Screen lock")
                && missing.contains(" unavailable: the desktop doesn't say")
                && missing.contains("org.gnome.ScreenSaver was not provided")
                && missing.ends_with("mapped controls still fire behind the lock"),
            "{missing}"
        );
        // v9 ticket 48: doctor names which lock sources answer.
        let doctor = |sources| {
            let lines = [
                "vibeconsole 0.7.1".into(),
                crate::terminal::screen_lock_line(&sources, None),
            ];
            checklist(&lines, &None, Ok(&[]))
                .into_iter()
                .find(|r| r.contains("Screen lock"))
                .unwrap()
        };
        let both = doctor(crate::terminal::LockSources {
            gnome: Ok(false),
            logind: Ok(false),
        });
        assert!(
            both.starts_with("🟢 Screen lock") && both.contains("GNOME and logind answer"),
            "{both}"
        );
        let logind = doctor(crate::terminal::LockSources {
            gnome: Err("gdbus: The name org.gnome.ScreenSaver was not provided".into()),
            logind: Ok(false),
        });
        assert!(
            logind.starts_with("🟡 Screen lock")
                && logind.contains("asked every 0.5 s")
                && logind.contains("logind answers")
                && logind.contains(
                    "GNOME doesn't (gdbus: The name org.gnome.ScreenSaver was not provided)"
                )
                && logind.contains(
                    "pauses only if this desktop sets logind's LockedHint, which doctor can't check"
                ),
            "{logind}"
        );
        let gnome = doctor(crate::terminal::LockSources {
            gnome: Ok(true),
            logind: Err("no display session".into()),
        });
        assert!(
            gnome.starts_with("🟢 Screen lock")
                && gnome.contains("GNOME answers; logind doesn't (no display session)"),
            "{gnome}"
        );
        let neither = doctor(crate::terminal::LockSources {
            gnome: Err("no bus".into()),
            logind: Err("no display session".into()),
        });
        assert!(
            neither.starts_with("🔴 Screen lock")
                && neither.contains("GNOME doesn't (no bus); logind doesn't (no display session)"),
            "{neither}"
        );
    }

    #[test]
    fn doctor_names_an_out_of_date_driver_helper_copy() {
        let root = std::env::temp_dir().join(format!("vibeconsole-278-doc-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let dir = root.join("libexec");
        fs::create_dir_all(&dir).unwrap();
        let exe = root.join("vibeconsole");
        fs::write(&exe, "build 1").unwrap();
        fs::write(dir.join("vibeconsole"), "build 1").unwrap();
        let rows = |installed| {
            let line = crate::gamepad::driver_helper_line(installed, || {
                crate::gamepad::driver_helper_stale(&exe, &dir)
            });
            checklist(&[line], &None, Ok(&[]))
                .into_iter()
                .filter(|r| r.contains("Password-free switch"))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            rows(true),
            ["🟢 Password-free switch  on (its copy matches this VibeConsole)"]
        );
        fs::write(&exe, "build 2").unwrap();
        let [row] = &rows(true)[..] else {
            panic!("{:?}", rows(true))
        };
        assert!(
            row.starts_with("🟡 Password-free switch  out of date:")
                && row.ends_with("refresh it in 7 Xbox › Xbox driver"),
            "{row}"
        );
        assert!(rows(false).is_empty());
        fs::remove_dir_all(&root).unwrap();
    }

    /// v7.9 ticket 45: the Keyboard-free line, from the saved config and connected gamepads,
    /// in `doctor --all` and as a checklist row: not ready, almost or ready, with the login note.
    #[test]
    fn doctor_keyboard_free_line_says_not_ready_almost_or_ready() {
        use crate::actions::Action;
        use crate::mappings::{Config, Mapping, MouseStick};
        use vibeconsole_core::Control;
        let note = "note: the login screen after a reboot still needs a keyboard or auto-login";
        let row = |line: String| {
            (checklist(&[line], &None, Ok(&[])).into_iter())
                .find(|r| r.split_whitespace().nth(1) == Some("Keyboard-free"))
                .unwrap()
        };
        let nothing = KeyboardFree::default();
        let pad = KeyboardFree {
            gamepad: true,
            ..nothing
        };
        // Nothing to press: not ready, with every basic and extra named.
        let empty = keyboard_free_line(&Config::default(), nothing);
        assert_eq!(
            empty,
            format!(
                "Keyboard-free: not ready: missing: a gamepad or button device · confirm and cancel · pause and panic (View + Menu) · Hold to talk · pointer and click · answer agents · spoken feedback · {note}"
            )
        );
        assert!(
            row(empty).starts_with("🔴 Keyboard-free"),
            "red when not ready"
        );
        // A gamepad gives the basics; the extras are still missing: almost.
        let almost = keyboard_free_line(&Config::default(), pad);
        assert_eq!(
            almost,
            format!(
                "Keyboard-free: almost: missing: Hold to talk · pointer and click · answer agents · spoken feedback · ready: a gamepad or button device · confirm and cancel (A, B) · pause and panic (View + Menu) · {note}"
            )
        );
        assert!(
            row(almost).starts_with("🟡 Keyboard-free"),
            "yellow when almost"
        );
        // Everything set in Default, the dictation app running and spd-say found: ready.
        let mut config = Config::default();
        let map = |action| {
            let mut m = Mapping::new(Control::button(0), "F12", "tap").unwrap();
            m.action = action;
            m
        };
        config.mappings.push(map(Action::HoldToTalk));
        config.mappings.push(map(Action::Answer));
        let mut click = Mapping::new(Control::button(1), "MouseLeft", "tap").unwrap();
        click.context = crate::mappings::Context::xbox(1, 1);
        config.mappings.push(click.clone());
        config.xbox_mouse[0] = MouseStick::Left;
        config.look.spoken = vec![crate::status::Spoken::Input];
        let all = KeyboardFree {
            gamepad: true,
            dictation: true,
            speech: true,
            ..nothing
        };
        let ready = keyboard_free_line(&config, all);
        assert_eq!(
            ready,
            format!(
                "Keyboard-free: ready: a gamepad or button device · confirm and cancel (A, B) · pause and panic (View + Menu) · Hold to talk · pointer and click · answer agents · spoken feedback · {note}"
            )
        );
        assert!(
            row(ready).starts_with("🟢 Keyboard-free"),
            "green when ready"
        );
        // Set up but not usable now: the dictation app closed, no spd-say.
        let line = keyboard_free_line(&config, pad);
        assert!(
            line.starts_with("Keyboard-free: almost: missing: Hold to talk (the dictation app isn't running) · spoken feedback (spd-say not found) · ready:"),
            "{line}"
        );
        // No pointer without a gamepad, a click only in a profile, or a silenced click.
        let line = keyboard_free_line(
            &config,
            KeyboardFree {
                gamepad: false,
                ..all
            },
        );
        assert!(line.contains("missing: a gamepad or button device · confirm and cancel · pause and panic (View + Menu) · Hold to talk · pointer and click · answer agents ·"), "{line}");
        // Hold to talk and Answer on a MIDI device count only while that device is the one in
        // use and connected: a Launchkey not plugged in, or the Akai unplugged, presses nothing.
        let mut midi = config.clone();
        midi.midi_devices = vec!["Launchkey".into()];
        midi.midi_active = Some("Launchkey".into());
        for m in &mut midi.mappings {
            if matches!(m.action, Action::HoldToTalk | Action::Answer) {
                m.context = crate::mappings::Context::midi(0);
            }
        }
        let missing = "missing: Hold to talk · answer agents · ready:";
        assert!(
            keyboard_free_line(&midi, all).contains(missing),
            "not connected"
        );
        let launchkey = ["Launchkey".to_owned()];
        let plugged = KeyboardFree {
            midi: &launchkey,
            ..all
        };
        assert!(keyboard_free_line(&midi, plugged).starts_with("Keyboard-free: ready:"));
        let mut other = midi.clone();
        other.midi_active = None;
        assert!(
            keyboard_free_line(&other, plugged).contains(missing),
            "connected, but the session uses the Akai"
        );
        for m in &mut other.mappings {
            if matches!(m.action, Action::HoldToTalk | Action::Answer) {
                m.context = Context::akai(0);
            }
        }
        assert!(keyboard_free_line(&other, all).contains(missing), "no Akai");
        let akai = KeyboardFree { akai: true, ..all };
        assert!(keyboard_free_line(&other, akai).starts_with("Keyboard-free: ready:"));
        // On a button device they count while that device is plugged in; a key picked on the
        // user's own keyboard isn't keyboard-free.
        let mut buttons = config.clone();
        for m in &mut buttons.mappings {
            if matches!(m.action, Action::HoldToTalk | Action::Answer) {
                m.context = crate::mappings::Context::Buttons;
                m.control = vibeconsole_core::Control::key(3, 30); // the fourth device
            }
        }
        assert!(
            keyboard_free_line(&buttons, all).contains(missing),
            "button device unplugged"
        );
        let numpad = KeyboardFree {
            button_devices: [false, false, false, true], // the fourth device's key
            ..all
        };
        assert!(keyboard_free_line(&buttons, numpad).starts_with("Keyboard-free: ready:"));
        for m in &mut buttons.mappings {
            if m.context == crate::mappings::Context::Buttons {
                m.control =
                    vibeconsole_core::Control::key(vibeconsole_core::button_devices::KEYBOARD, 30);
            }
        }
        assert!(
            keyboard_free_line(&buttons, numpad).contains(missing),
            "own keyboard"
        );
        let mut profiled = config.clone();
        profiled.mappings.retain(|m| m != &click);
        profiled.profiles.push(crate::mappings::Profile {
            name: "Editor".into(),
            apps: vec![],
            mappings: vec![click.clone()],
        });
        assert!(keyboard_free_line(&profiled, all).contains("missing: pointer and click"));
        let mut silenced = config.clone();
        for m in &mut silenced.mappings {
            if m == &click {
                m.action = Action::Nothing;
            }
        }
        assert!(keyboard_free_line(&silenced, all).contains("missing: pointer and click"));
        // The stick and the click must be in the same Xbox program: a stick in Program 2 and a
        // click in Program 1 never work together.
        let mut split = config.clone();
        split.xbox_mouse[0] = MouseStick::Off;
        split.xbox_mouse[1] = MouseStick::Right;
        assert!(keyboard_free_line(&split, all).contains("missing: pointer and click"));
        for m in &mut split.mappings {
            if m == &click {
                m.context = crate::mappings::Context::xbox(2, 3);
            }
        }
        assert!(keyboard_free_line(&split, all).starts_with("Keyboard-free: ready:"));
        // A plugged-in button device counts as a device but can't confirm, cancel or pause.
        let line = keyboard_free_line(
            &Config::default(),
            KeyboardFree {
                button_devices: [true, false, false, false],
                ..nothing
            },
        );
        assert!(
            line.starts_with("Keyboard-free: not ready: missing: confirm and cancel · pause and panic (View + Menu) ·")
                && line.contains("ready: a gamepad or button device ·"),
            "{line}"
        );

        // Hold to talk and Answer in every kind of context: each counts only when it can be
        // pressed now. Contexts from core/src/mappings.rs: the Akai's Programs 1–8 (0–7), legacy
        // 8–16, Context::Buttons, Context::Answer, the Xbox programs and layers, and one per other
        // MIDI device.
        use crate::mappings::Context;
        use vibeconsole_core::button_devices::KEYBOARD;
        let synths: Vec<String> = (1..=16).map(|n| format!("Synth {n}")).collect();
        let (first, last) = (&synths[..1], &synths[15..]);
        let akai = KeyboardFree { akai: true, ..all };
        let no_pad = KeyboardFree {
            gamepad: false,
            ..all
        };
        let plugged = |slots: [bool; vibeconsole_core::button_devices::LIMIT]| KeyboardFree {
            button_devices: slots,
            ..all
        };
        let pad = Control::button(0);
        let note = Control::note(1, 36).unwrap();
        let rows = [
            (
                "Akai Program 1, Akai here",
                Context::akai(0),
                note,
                None,
                akai,
                true,
            ),
            (
                "Akai Program 1, no Akai",
                Context::akai(0),
                note,
                None,
                all,
                false,
            ),
            (
                "Akai Program 8, Akai here",
                Context::akai(7),
                note,
                None,
                akai,
                true,
            ),
            (
                "Akai Program 8, no Akai",
                Context::akai(7),
                note,
                None,
                all,
                false,
            ),
            (
                "Akai Program 1, another MIDI device in use",
                Context::akai(0),
                note,
                Some("Synth 1"),
                KeyboardFree {
                    midi: first,
                    ..akai
                },
                false,
            ),
            (
                "Akai Program 8, another MIDI device in use",
                Context::akai(7),
                note,
                Some("Synth 1"),
                KeyboardFree {
                    midi: first,
                    ..akai
                },
                false,
            ),
            (
                "legacy context 8, Akai here",
                Context::try_from(8).unwrap(),
                note,
                None,
                akai,
                false,
            ),
            (
                "legacy context 16, Akai here",
                Context::try_from(16).unwrap(),
                note,
                None,
                akai,
                false,
            ),
            (
                "first MIDI device, in use and connected",
                Context::midi(0),
                note,
                Some("Synth 1"),
                KeyboardFree { midi: first, ..all },
                true,
            ),
            (
                "first MIDI device, in use, not connected",
                Context::midi(0),
                note,
                Some("Synth 1"),
                all,
                false,
            ),
            (
                "first MIDI device, connected, the Akai in use",
                Context::midi(0),
                note,
                None,
                KeyboardFree {
                    midi: first,
                    ..akai
                },
                false,
            ),
            (
                "last MIDI device, in use and connected",
                Context::midi(15),
                note,
                Some("Synth 16"),
                KeyboardFree { midi: last, ..all },
                true,
            ),
            (
                "last MIDI device, in use, not connected",
                Context::midi(15),
                note,
                Some("Synth 16"),
                all,
                false,
            ),
            (
                "last MIDI device, connected, another in use",
                Context::midi(15),
                note,
                Some("Synth 1"),
                KeyboardFree { midi: last, ..all },
                false,
            ),
            (
                "Xbox Program 1 layer 1, gamepad here",
                Context::xbox(1, 1),
                pad,
                None,
                all,
                true,
            ),
            (
                "Xbox Program 1 layer 1, no gamepad",
                Context::xbox(1, 1),
                pad,
                None,
                no_pad,
                false,
            ),
            (
                "Xbox Program 8 layer 8, gamepad here",
                Context::xbox(8, 8),
                pad,
                None,
                all,
                true,
            ),
            (
                "Xbox Program 8 layer 8, no gamepad",
                Context::xbox(8, 8),
                pad,
                None,
                no_pad,
                false,
            ),
            (
                "answer layer, gamepad here",
                Context::Answer,
                pad,
                None,
                all,
                true,
            ),
            (
                "answer layer, no gamepad",
                Context::Answer,
                pad,
                None,
                no_pad,
                false,
            ),
            (
                "button device 1, plugged in",
                Context::Buttons,
                Control::key(0, 30),
                None,
                plugged([true, false, false, false]),
                true,
            ),
            (
                "button device 1, unplugged",
                Context::Buttons,
                Control::key(0, 30),
                None,
                all,
                false,
            ),
            (
                "button device 1, only device 2 plugged in",
                Context::Buttons,
                Control::key(0, 30),
                None,
                plugged([false, true, false, false]),
                false,
            ),
            (
                "button device 4, plugged in",
                Context::Buttons,
                Control::key(3, 30),
                None,
                plugged([false, false, false, true]),
                true,
            ),
            (
                "button device 4, unplugged",
                Context::Buttons,
                Control::key(3, 30),
                None,
                all,
                false,
            ),
            (
                "button device 4, only device 1 plugged in",
                Context::Buttons,
                Control::key(3, 30),
                None,
                plugged([true, false, false, false]),
                false,
            ),
            (
                "button device 2, only device 1 plugged in",
                Context::Buttons,
                Control::key(1, 30),
                None,
                plugged([true, false, false, false]),
                false,
            ),
            (
                "button device 2, only devices 1, 3 and 4 plugged in",
                Context::Buttons,
                Control::key(1, 30),
                None,
                plugged([true, false, true, true]),
                false,
            ),
            (
                "button device 2, plugged in",
                Context::Buttons,
                Control::key(1, 30),
                None,
                plugged([false, true, false, false]),
                true,
            ),
            (
                "button device 3, plugged in",
                Context::Buttons,
                Control::key(2, 30),
                None,
                plugged([false, false, true, false]),
                true,
            ),
            (
                "button device 3, only device 4 plugged in",
                Context::Buttons,
                Control::key(2, 30),
                None,
                plugged([false, false, false, true]),
                false,
            ),
            (
                "own keyboard, every device plugged in",
                Context::Buttons,
                Control::key(KEYBOARD, 30),
                None,
                plugged([true; 4]),
                false,
            ),
            (
                "own keyboard, nothing plugged in",
                Context::Buttons,
                Control::key(KEYBOARD, 30),
                None,
                all,
                false,
            ),
            (
                "Xbox Program 2 layer 3, gamepad here",
                Context::xbox(2, 3),
                pad,
                None,
                all,
                true,
            ),
        ];
        let missing_items = |line: &str| -> Vec<String> {
            line.split_once("missing: ")
                .map(|(_, rest)| rest.split(" · ready: ").next().unwrap_or_default())
                .map(|list| list.split(" · ").map(str::to_owned).collect())
                .unwrap_or_default()
        };
        let mut wrong = Vec::new();
        for (name, context, control, active, here, counts) in rows {
            let mut table = config.clone();
            table.midi_devices = synths.clone();
            table.midi_active = active.map(str::to_owned);
            for m in &mut table.mappings {
                if matches!(m.action, Action::HoldToTalk | Action::Answer) {
                    m.context = context;
                    m.control = control;
                }
            }
            let line = keyboard_free_line(&table, here);
            let missing = missing_items(&line);
            for item in ["Hold to talk", "answer agents"] {
                // "Hold to talk (the dictation app isn't running)" is missing too.
                if missing.iter().any(|m| m.starts_with(item)) == counts {
                    let should = if counts { "count" } else { "not count" };
                    wrong.push(format!("{name}: {item} should {should}"));
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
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
    /// v7.9 ticket 86: `doctor --all` keeps every tool's hooks line and says when its program
    /// isn't on PATH (looked up, never run).
    #[test]
    fn doctor_hooks_line_names_a_cli_not_on_path() {
        let dir = std::env::temp_dir().join(format!("vibeconsole-path-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let codex = dir.join("codex");
        fs::write(&codex, "").unwrap();
        fs::set_permissions(&codex, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let path = dir.display().to_string();
        let line = "Codex status hooks: installed (/h/.codex/hooks.json)".to_owned();
        assert_eq!(with_cli(line.clone(), "codex", &path), line);
        assert_eq!(
            with_cli("Oh My Pi status hooks: missing (no x)".into(), "omp", &path),
            "Oh My Pi status hooks: CLI not found · missing (no x)"
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn doctor_midi_checks_report_the_cause_once() {
        use std::os::unix::process::ExitStatusExt;
        use std::process::{ExitStatus, Output};

        let usb = |code: i32, stdout: &[u8]| {
            Ok(Output {
                status: ExitStatus::from_raw(code << 8),
                stdout: stdout.to_vec(),
                stderr: Vec::new(),
            })
        };
        let connected = || usb(0, b"ID 09e8:1049 AKAI MPK mini 3");
        for (output, probe_error, cause) in [
            (
                usb(0, b""),
                None,
                "AKAI MPK mini 3 (USB 09e8:1049) is not connected",
            ),
            (
                usb(1, b""),
                None,
                "AKAI MPK mini 3 (USB 09e8:1049) is unavailable; check lsusb",
            ),
            (
                Err(std::io::Error::from_raw_os_error(libc::EACCES)),
                None,
                "AKAI MPK mini 3 (USB 09e8:1049) can't be checked: lsusb could not run (Permission denied (os error 13)); is usbutils installed?",
            ),
            (
                usb(0, &[0xff]),
                None,
                "AKAI MPK mini 3 (USB 09e8:1049) can't be checked: lsusb output is not UTF-8 (invalid utf-8 sequence of 1 bytes from index 0)",
            ),
            (
                connected(),
                Some("MIDI support could not be initialized"),
                "MIDI support could not be initialized",
            ),
            (
                connected(),
                Some("MPK mini 3 is connected, but no matching MIDI port is available"),
                "MPK mini 3 is connected, but no matching MIDI port is available",
            ),
            (
                connected(),
                Some("multiple MPK mini 3 MIDI ports found; refusing ambiguous selection"),
                "multiple MPK mini 3 MIDI ports found; refusing ambiguous selection",
            ),
        ] {
            let port = vibeconsole_core::input_port_with(
                |args| {
                    assert_eq!(args, ["-d", "09e8:1049"]);
                    output
                },
                || {
                    Err(probe_error
                        .expect("USB failure must skip the MIDI probe")
                        .into())
                },
            );
            assert_eq!(
                port.as_ref().unwrap_err().to_string(),
                format!("MIDI input: {cause}")
            );
            let line = midi_line(port);
            assert_eq!(line, format!("MIDI unavailable: {cause}"));
            let rows = checklist(&[line], &None, Ok(&[]));
            assert!(rows.contains(&format!("🔴 {:<21} {cause}", "Akai MPK mini 3")));
        }

        let port =
            vibeconsole_core::input_port_with(|_| connected(), || Ok("MPK mini 3 20:0".into()));
        let line = midi_line(port);
        assert_eq!(line, "MIDI identity: MPK mini 3 20:0 (no input opened)");
        let rows = checklist(&[line], &None, Ok(&[]));
        assert!(rows.contains(&format!("🟢 {:<21} connected", "Akai MPK mini 3")));
    }

    #[test]
    fn doctor_says_whether_picked_keyboard_keys_can_be_caught() {
        use vibeconsole_core::{Control, button_devices::KEYBOARD, mappings::Mapping};
        let mut config = crate::mappings::Config::default();
        assert!(keyboard_keys_line(&config, || unreachable!()).is_none());
        let key = Control::key(KEYBOARD, 71);
        (config.mappings).push(Mapping::new(key, "Ctrl+V", "tap").unwrap());
        for (version, shown) in [
            (
                Ok(Some(5)),
                "Keyboard keys: ready (caught while VibeConsole runs) · Numpad 7",
            ),
            (Ok(Some(4)), "log out and in once · Numpad 7"),
            (
                Err("no".into()),
                "unavailable: the window extension isn't running",
            ),
        ] {
            let line = keyboard_keys_line(&config, || version).unwrap();
            assert!(line.contains(shown), "{line}");
        }
    }

    #[test]
    fn doctor_lists_each_button_device_and_its_connection() {
        use vibeconsole_core::button_devices::stand_in::Fixture;
        let pad = Fixture::new("Numpad", "usb1", "event1", false);
        let pedal = Fixture::new("Pedal", "usb2", "event2", false);
        let saved = [pad.identity.clone(), pedal.identity.clone()];
        let lines = button_device_lines(&saved, Ok(&[pad.open()]));
        let rows = checklist(&lines, &None, Ok(&[]));
        let row = |mark: &str, text: &str| format!("{mark} {:<21} {text}", "Button device");
        assert!(rows.contains(&row(
            "🟢",
            "connected (its keys are controls while VibeConsole runs) · Numpad · USB 0001:0002"
        )));
        assert!(rows.contains(&row("🟡", "not connected · Pedal · USB 0001:0002")));
        let twins = button_device_lines(&saved[..1], Ok(&[pad.open(), pad.open()]));
        let failed = button_device_lines(&saved[..1], Err("permission denied".into()));
        for (lines, why) in [
            (twins, "can't tell it from an identical device"),
            (failed, "permission denied"),
        ] {
            let rows = checklist(&lines, &None, Ok(&[]));
            let text = format!("unavailable: {why} · Numpad · USB 0001:0002");
            assert!(rows.contains(&row("🔴", &text)), "{rows:?}");
        }
    }

    #[test]
    fn doctor_all_names_each_controllers_battery_source() {
        let pad = |name: &str, source: &str| ControllerConnection {
            name: name.into(),
            details: "Bluetooth · xpadneo".into(),
            mapping_source: crate::gamepad::MappingSource::SdlMappings,
            mapping_name: None,
            uuid: [0; 16],
            battery_source: source.into(),
        };
        let pads = [
            pad(
                "Xbox Wireless Controller",
                "the driver publishes none; BlueZ reports 67%",
            ),
            pad("Xbox Controller", "wired (no battery reported)"),
        ];
        assert_eq!(
            battery_lines(&pads),
            [
                "Xbox battery: Xbox Wireless Controller: the driver publishes none; BlueZ reports 67%",
                "Xbox battery: Xbox Controller: wired (no battery reported)",
            ]
        );
        assert!(battery_lines(&[]).is_empty()); // none connected: the controller line says so
    }

    #[test]
    fn doctor_warns_for_default_and_unknown_xbox_mappings() {
        use crate::gamepad::MappingSource;
        let pad = |name: &str, mapping_source| ControllerConnection {
            name: name.into(),
            details: "Bluetooth · xpadneo".into(),
            mapping_source,
            mapping_name: Some(name.into()),
            uuid: [5, 0, 0, 0, 0x5e, 4, 0, 0, 0x8e, 2, 0, 0, 0x30, 0x11, 0, 0],
            battery_source: String::new(),
        };
        let pads = [
            pad("Xbox, rev B", MappingSource::Driver),
            pad("Xbox with SDL mapping", MappingSource::SdlMappings),
            pad("Xbox with unknown mapping", MappingSource::None),
        ];
        let list = checklist(&[], &None, Ok(&pads));
        let xbox = list
            .iter()
            .filter(|line| line.contains(" Xbox controller "))
            .map(String::as_str)
            .collect::<Vec<_>>();
        assert_eq!(
            xbox,
            [
                "🟡 Xbox controller       Xbox, rev B · Bluetooth · xpadneo · gilrs default mapping · LT and RT may not register · bus 0005 · vendor 045e · product 028e · version 1130",
                "🟢 Xbox controller       Xbox with SDL mapping · Bluetooth · xpadneo",
                "🟡 Xbox controller       Xbox with unknown mapping · Bluetooth · xpadneo · gilrs mapping source unknown · LT and RT unverified · bus 0005 · vendor 045e · product 028e · version 1130",
            ]
        );
        // v7.8 ticket 59: doctor --all names an SDL mapping's source, its name (here the same
        // as the OS name) and its four IDs; unknown IDs say so; the warnings stay as they were.
        assert_eq!(
            controllers_line(Ok(&pads[1..2])),
            "Xbox controllers: Xbox with SDL mapping (Bluetooth · xpadneo · SDL mapping \"Xbox with SDL mapping\" · bus 0005 · vendor 045e · product 028e · version 1130)"
        );
        let unknown = ControllerConnection {
            mapping_name: None,
            uuid: [0; 16],
            ..pad("Xbox", MappingSource::SdlMappings)
        };
        assert!(
            controllers_line(Ok(&[unknown])).ends_with(
                "SDL mapping \"name unknown\" · bus, vendor, product and version unknown)"
            )
        );
        assert!(
            controllers_line(Ok(&pads[..1]))
                .contains("gilrs default mapping · LT and RT may not register · bus 0005")
        );
        // A mapping name unlike the OS name shows once, as the details' "mapped as".
        let renamed = ControllerConnection {
            details: "USB · xone · mapped as Microsoft Xbox One".into(),
            mapping_name: Some("Microsoft Xbox One".into()),
            ..pad("Microsoft Xbox Controller", MappingSource::SdlMappings)
        };
        assert_eq!(
            controllers_line(Ok(&[renamed])),
            "Xbox controllers: Microsoft Xbox Controller (USB · xone · mapped as Microsoft Xbox One · SDL mapping · bus 0005 · vendor 045e · product 028e · version 1130)"
        );
        let unavailable = checklist(
            &[],
            &None,
            Err("Xbox controllers unavailable: access denied"),
        );
        assert!(unavailable.iter().any(|line| {
            line == "🔴 Xbox controller       Xbox controllers unavailable: access denied"
        }));
    }
    /// v7.7 ticket 187: the same probes for both modes; a program missing from the
    /// service's PATH is a differing row with its cause and how it should be; the by-design
    /// rows are there; reading the service's environment parses `show-environment`.
    #[test]
    fn compare_modes_names_each_difference_and_its_cause() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("vibeconsole-modes-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let (both, extra) = (dir.join("both"), dir.join("extra"));
        for (d, names) in [
            (&both, &["tmux", "gio", "claude"][..]),
            (&extra, &["herdr"][..]),
        ] {
            fs::create_dir_all(d).unwrap();
            for n in names {
                fs::write(d.join(n), "").unwrap();
                fs::set_permissions(d.join(n), fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        let terminal = ModeEnv {
            path: format!("{}:{}", both.display(), extra.display()),
            vars: vec![
                ("HOME".into(), "/h".into()),
                ("WAYLAND_DISPLAY".into(), "wayland-0".into()),
            ],
        };
        let service = ModeEnv::parse(&format!("HOME=/h\nPATH={}\n", both.display()));
        assert_eq!(service.path, both.display().to_string());
        let rows = compare_modes(&terminal, &service, ("Claude Code", "claude"));
        let row = |f: &str| {
            rows.iter()
                .find(|r| r.feature.starts_with(f))
                .unwrap_or_else(|| panic!("{f}"))
        };
        let herdr = row("herdr ");
        assert_eq!(
            (herdr.terminal.as_str(), herdr.service.as_str()),
            ("found", "not on PATH")
        );
        assert!(herdr.why.contains("PATH") && herdr.should.contains("environment.d"));
        assert!(!row("tmux ").differs() && !row("claude ").differs());
        assert!(row("WAYLAND_DISPLAY").differs());
        assert!(row("Screen").differs() && row("Piano").differs());
        assert!(!row("Akai agent status lights").differs());
        let text = compare_text(&rows);
        assert!(text.contains("≠ herdr (herdr agents and their lights)\n    terminal: found · service: not on PATH\n    why: "));
        fs::remove_dir_all(dir).unwrap();
    }

    /// v7.9 ticket 165: a broken link, to a skill file or a skill folder, in either folder,
    /// stays a link; the note names it and its target; every other skill file is written.
    #[test]
    fn install_skills_leaves_broken_links_and_names_them() {
        use std::os::unix::fs::symlink;
        let home = std::env::temp_dir().join(format!(
            "vibeconsole-skills-dangling-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&home);
        let (skills, agents) = (home.join(".claude/skills"), home.join(".agents/skills"));
        let gone = home.join("gone");
        fs::create_dir_all(skills.join("vibeconsole")).unwrap();
        fs::create_dir_all(&agents).unwrap();
        let file_link = skills.join("vibeconsole/SKILL.md");
        let folder_link = agents.join("vibeconsole-release");
        symlink(gone.join("SKILL.md"), &file_link).unwrap();
        symlink(gone.join("release"), &folder_link).unwrap();
        let note = install_skills(&home).unwrap();
        for (link, target) in [
            (&file_link, gone.join("SKILL.md")),
            (&folder_link, gone.join("release")),
        ] {
            assert_eq!(fs::read_link(link).unwrap(), target, "still the same link");
            let named = format!(
                "install skills: {}: broken link to {}",
                link.display(),
                target.display()
            );
            assert!(note.contains(&named), "{note}");
        }
        assert!(!gone.exists(), "nothing written through the links");
        let mut written = 0;
        for root in [&skills, &agents] {
            for (path, text) in SKILLS {
                let path = root.join(path);
                if path == file_link || path.starts_with(&folder_link) {
                    continue;
                }
                assert_eq!(
                    fs::read_to_string(&path).unwrap(),
                    text,
                    "{}",
                    path.display()
                );
                written += 1;
            }
        }
        assert!(note.contains(&format!("{written} files written")), "{note}");
        fs::remove_dir_all(&home).unwrap();
    }

    /// v7.7 ticket 158: Install /skills writes the missing files into a home, backs up a
    /// differing one before replacing it, deletes nothing, and reports installed only when
    /// every file is there and equal; the embedded list is the repo's `.claude/skills`.
    #[test]
    fn install_skills_writes_missing_backs_up_differing_and_deletes_nothing() {
        let home = std::env::temp_dir().join(format!("vibeconsole-skills-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        let skills = home.join(".claude/skills");
        fs::create_dir_all(skills.join("vibeconsole")).unwrap();
        fs::write(skills.join("vibeconsole/SKILL.md"), "my own edit").unwrap();
        fs::create_dir_all(skills.join("mine")).unwrap();
        fs::write(skills.join("mine/SKILL.md"), "someone else's skill").unwrap();
        assert!(!skills_installed(&home));
        let note = install_skills(&home).unwrap();
        assert!(
            note.contains(&format!("{} files written", 2 * SKILLS.len()))
                && note.contains("backed up first"),
            "{note}"
        );
        assert!(skills_installed(&home));
        let backups = fs::read_dir(skills.join("vibeconsole"))
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .contains(".bak-vibeconsole-")
            })
            .collect::<Vec<_>>();
        assert_eq!(backups.len(), 1);
        assert_eq!(
            fs::read_to_string(backups[0].path()).unwrap(),
            "my own edit"
        );
        assert_eq!(
            fs::read_to_string(skills.join("mine/SKILL.md")).unwrap(),
            "someone else's skill",
            "nothing else touched"
        );
        assert!(install_skills(&home).unwrap().contains("already installed"));
        fs::remove_dir_all(&home).unwrap();

        // v7.9 ticket 85: ~/.agents/skills too (Codex, Oh My Pi). A folder there linked to
        // the ~/.claude/skills copy stays a link and gets no second backup.
        let agents = home.join(".agents/skills");
        fs::create_dir_all(skills.join("vibeconsole")).unwrap();
        fs::write(skills.join("vibeconsole/SKILL.md"), "my own edit").unwrap();
        fs::create_dir_all(agents.join("vibeconsole-release")).unwrap();
        fs::write(agents.join("vibeconsole-release/SKILL.md"), "agents edit").unwrap();
        fs::create_dir_all(agents.join("theirs")).unwrap();
        fs::write(agents.join("theirs/SKILL.md"), "someone else's skill").unwrap();
        std::os::unix::fs::symlink(skills.join("vibeconsole"), agents.join("vibeconsole")).unwrap();
        let note = install_skills(&home).unwrap();
        for folder in [&skills, &agents] {
            assert!(note.contains(&folder.display().to_string()), "{note}");
            for (path, text) in SKILLS {
                assert_eq!(
                    fs::read_to_string(folder.join(path)).unwrap(),
                    text,
                    "{path}"
                );
            }
        }
        assert!(
            fs::symlink_metadata(agents.join("vibeconsole"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        let backups = |folder: &Path| {
            fs::read_dir(folder)
                .unwrap()
                .filter_map(|e| e.ok())
                .filter(|e| {
                    e.file_name()
                        .to_string_lossy()
                        .contains(".bak-vibeconsole-")
                })
                .map(|e| fs::read_to_string(e.path()).unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(backups(&skills.join("vibeconsole")), ["my own edit"]);
        assert_eq!(
            backups(&agents.join("vibeconsole-release")),
            ["agents edit"]
        );
        assert_eq!(
            fs::read_to_string(agents.join("theirs/SKILL.md")).unwrap(),
            "someone else's skill"
        );
        assert!(skills_installed(&home));
        fs::remove_file(agents.join("vibeconsole-release/SKILL.md")).unwrap();
        assert!(
            !skills_installed(&home),
            "both folders must hold every file"
        );
        fs::remove_dir_all(&home).unwrap();

        // The embedded list is every vibeconsole* file in the repo's .claude/skills.
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join(".claude/skills");
        let mut on_disk = Vec::new();
        let mut folders = vec![root.clone()];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).unwrap().filter_map(|e| e.ok()) {
                let path = entry.path();
                let rel = path
                    .strip_prefix(&root)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                if !rel.starts_with("vibeconsole") {
                    continue;
                }
                if path.is_dir() {
                    folders.push(path);
                } else {
                    on_disk.push(rel);
                }
            }
        }
        on_disk.sort();
        let mut embedded = SKILLS
            .iter()
            .map(|(p, _)| p.to_string())
            .collect::<Vec<_>>();
        embedded.sort();
        assert_eq!(embedded, on_disk);
    }
    /// Ticket 20: a running service is paused for the session and started again on quit.
    #[test]
    fn session_takes_over_a_running_service_and_restarts_it() {
        use std::{cell::RefCell, rc::Rc};
        fn run(
            free: bool,
            active: bool,
            stop_ok: bool,
            flag: &'static AtomicBool,
        ) -> (Result<()>, Vec<String>) {
            let calls = Rc::new(RefCell::new(Vec::new()));
            let log = calls.clone();
            let tries = RefCell::new(0);
            let acquire = || {
                *tries.borrow_mut() += 1;
                if free || *tries.borrow() > 1 {
                    Ok(())
                } else {
                    Err("locked".into())
                }
            };
            let systemctl = move |args: &[&str]| -> Result<()> {
                log.borrow_mut().push(args[0].to_string());
                match args[0] {
                    "is-active" if !active => Err("inactive".into()),
                    "stop" if !stop_ok => Err("stop failed".into()),
                    _ => Ok(()),
                }
            };
            let result = take_over(acquire, systemctl, flag).map(drop);
            let calls = calls.borrow().clone();
            (result, calls)
        }
        static A: AtomicBool = AtomicBool::new(false);
        let (result, calls) = run(false, true, true, &A);
        assert!(result.is_ok());
        assert_eq!(calls, ["is-active", "stop", "start"]);
        static B: AtomicBool = AtomicBool::new(false);
        let (result, calls) = run(false, false, true, &B);
        assert_eq!(result.unwrap_err().to_string(), "locked");
        assert_eq!(calls, ["is-active"]);
        static C: AtomicBool = AtomicBool::new(false);
        let (result, calls) = run(false, true, false, &C);
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("no session opened")
        );
        assert_eq!(calls, ["is-active", "stop"]);
        static D: AtomicBool = AtomicBool::new(false);
        let (result, calls) = run(true, true, true, &D);
        assert!(result.is_ok() && calls.is_empty());
        // Ticket 21: Settings asked for the service on quit, with no handover.
        static E: AtomicBool = AtomicBool::new(true);
        let (_, calls) = run(true, false, true, &E);
        assert_eq!(calls, ["start"]);
    }

    /// v7.7 ticket 192: doctor's light lines say whether each light is on or off as saved
    /// in Status light patterns (the master switch off turns every one off); a light switched
    /// on that its probe found unavailable is a problem named by its stage, one switched off
    /// is not.
    #[test]
    fn doctor_light_lines_say_on_or_off_as_saved() {
        use crate::mappings;
        let dir =
            std::env::temp_dir().join(format!("vibeconsole-doctor-lights-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mappings.tsv");
        mappings::save(&path, &[]).unwrap();
        let mut config = mappings::load_config(&path).unwrap();
        config.status_lights = true;
        config.device_lights.on[1] = true; // Xbox
        config.device_lights.keyboard_on = false;
        config.device_lights.rgb_devices[0].on = true; // RGB keyboard
        config.device_lights.rgb_devices[1].on = false; // speakers
        config.device_lights.rgb_devices[3].on = true; // mouse
        mappings::save_config(&path, &config).unwrap();
        let saved = mappings::load_config(&path).unwrap();
        let switches = light_switches(saved.status_lights, &saved.device_lights);
        let on = switches
            .iter()
            .filter(|(_, on)| *on)
            .map(|(l, _)| *l)
            .collect::<Vec<_>>();
        assert_eq!(
            on,
            [
                "Xbox button light",
                "RGB keyboard",
                "Mouse light (Logitech G502)"
            ]
        );
        let lines = switches.map(|(label, on)| {
            let found = if label.starts_with("Mouse") || label.starts_with("Speakers") {
                Err(format!("{label}: unavailable: logirgb missing"))
            } else {
                Ok(format!("{label}: available"))
            };
            light_check(label, Some(on), found)
        });
        assert_eq!(
            lines[0].0,
            "Xbox button light: available · on in Status light patterns"
        );
        assert_eq!(
            lines[1].0,
            "Keyboard light: available · off in Status light patterns"
        );
        assert_eq!(
            lines[4].0,
            "Speakers RGB: unavailable: logirgb missing · off in Status light patterns"
        );
        let problems = lines
            .iter()
            .filter_map(|(_, p)| p.as_ref())
            .collect::<Vec<_>>();
        assert_eq!(problems.len(), 1, "only the switched-on one: {problems:?}");
        assert_eq!(problems[0].stage, "Mouse light (Logitech G502)");
        assert!(matches!(&problems[0].fix, Fix::Show(t) if t.contains("switch it off")));
        // The master Status lights switch off: every light is off.
        let off = light_switches(false, &saved.device_lights);
        assert!(off.iter().all(|(_, on)| !on));
        // No config: the line says so, and nothing is a problem.
        let (line, problem) = light_check("RGB keyboard", None, Err("RGB keyboard: x".into()));
        assert!(line.ends_with("switch unknown: the config didn't load") && problem.is_none());
        fs::remove_dir_all(dir).unwrap();
    }
    /// v7.8 ticket 63: with no Xbox controller connected the light isn't a problem; with one
    /// on xpad (no xone light folder), the Problem line names the light once.
    #[test]
    fn doctor_reports_the_xbox_light_only_with_a_controller_and_names_it_once() {
        let leds =
            std::env::temp_dir().join(format!("vibeconsole-doctor-leds-{}", std::process::id()));
        fs::create_dir_all(leds.join("class/leds")).unwrap();
        let (line, problem) = light_check(
            "Xbox button light",
            Some(true),
            xbox_light_found(false, &leds),
        );
        assert_eq!(
            line,
            "Xbox button light: no Xbox controller connected · on in Status light patterns"
        );
        assert!(problem.is_none(), "{problem:?}");
        let (_, problem) = light_check(
            "Xbox button light",
            Some(true),
            xbox_light_found(true, &leds),
        );
        let problem = problem.expect("a connected controller with no light is a problem");
        let shown = format!("Problem · {}: {}", problem.stage, problem.message);
        assert_eq!(shown.matches("Xbox button light").count(), 1, "{shown}");
        assert!(
            shown.starts_with("Problem · Xbox button light: unavailable: no xone"),
            "{shown}"
        );
        fs::remove_dir_all(leds).unwrap();
    }
    /// v7.9 ticket 69: with no xone light, a controller on Bluetooth (stand-in /sys: xpadneo
    /// on the HID side, bus 0005) is named as such, not blamed on xpad; on USB with xpad the
    /// line reads as before.
    #[test]
    fn doctor_names_bluetooth_and_xpadneo_when_the_xbox_light_is_missing() {
        let sys = |name: &str, bus: &str, device: &str, driver: &str| {
            let root = std::env::temp_dir().join(format!(
                "vibeconsole-doctor-link-{name}-{}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&root);
            let input = root.join("devices").join(device).join("input/input3");
            fs::create_dir_all(input.join("id")).unwrap();
            fs::write(input.join("name"), "Xbox Wireless Controller\n").unwrap();
            fs::write(input.join("id/bustype"), bus).unwrap();
            fs::write(input.join("id/vendor"), "045e").unwrap();
            fs::write(input.join("id/product"), "0b13").unwrap();
            let target = root.join("bus/drivers").join(driver);
            fs::create_dir_all(&target).unwrap();
            std::os::unix::fs::symlink(target, root.join("devices").join(device).join("driver"))
                .unwrap();
            fs::create_dir_all(root.join("class/input")).unwrap();
            fs::create_dir_all(root.join("class/leds")).unwrap();
            std::os::unix::fs::symlink(&input, root.join("class/input/input3")).unwrap();
            root
        };
        let bluetooth = sys("bt", "0005", "hci0/0005:045E:0B13.0001", "xpadneo");
        let error = xbox_light_found(true, &bluetooth).unwrap_err();
        assert_eq!(
            error,
            "Xbox button light: unavailable: the controller is on Bluetooth with xpadneo; its \
             Xbox button light works only with xone over USB (cable or xone dongle)"
        );
        let usb = sys("usb", "0003", "usb2/2-1:1.0", "xpad");
        let error = xbox_light_found(true, &usb).unwrap_err();
        assert!(
            error.contains("xpad has none") && error.contains("switch to xone"),
            "{error}"
        );
        // v9 ticket 54: rumble, from each one's force-feedback bits as read on 22 Dec 2026:
        // xpadneo on Bluetooth lists FF_RUMBLE alone (v9 ticket 85: enough); xone on USB more.
        let ff = |root: &Path, bits: &str| {
            let caps = root.join("class/input/input3/capabilities");
            fs::create_dir_all(&caps).unwrap();
            fs::write(caps.join("ff"), bits).unwrap();
        };
        ff(&bluetooth, "10000 0\n");
        assert_eq!(
            crate::gamepad::rumble_status(&bluetooth),
            "Xbox rumble: available"
        );
        ff(&usb, "107030000 0\n");
        assert_eq!(
            crate::gamepad::rumble_status(&usb),
            "Xbox rumble: available"
        );
        ff(&usb, "0\n");
        assert_eq!(
            crate::gamepad::rumble_status(&usb),
            "Xbox rumble: unavailable: the controller (xpad) has no force feedback"
        );
        // Review: a second controller that rumbles is enough, whichever sorts first (input3
        // before input10), and xpad's "X-Box" names count too.
        let both = sys("both", "0005", "hci0/0005:045E:0B13.0002", "xpadneo");
        ff(&both, "0\n");
        let other = both.join("devices/usb2/2-2:1.0/input/input10");
        fs::create_dir_all(other.join("capabilities")).unwrap();
        fs::write(other.join("name"), "Microsoft X-Box One S pad\n").unwrap();
        fs::write(other.join("capabilities/ff"), "107030000 0\n").unwrap();
        std::os::unix::fs::symlink(&other, both.join("class/input/input10")).unwrap();
        assert_eq!(
            crate::gamepad::rumble_status(&both),
            "Xbox rumble: available"
        );
        fs::remove_dir_all(both).unwrap();
        let none =
            std::env::temp_dir().join(format!("vibeconsole-doctor-none-{}", std::process::id()));
        assert_eq!(
            crate::gamepad::rumble_status(&none),
            "Xbox rumble: no Xbox controller connected"
        );
        fs::remove_dir_all(bluetooth).unwrap();
        fs::remove_dir_all(usb).unwrap();
    }
    /// v7.7 ticket 224: startup-status shows the run state the service wrote, and says why
    /// when it can't be read; it only reads.
    #[test]
    fn startup_status_reads_the_run_state_or_says_why_not() {
        let dir =
            std::env::temp_dir().join(format!("vibeconsole-startup-status-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join(crate::terminal::RUN_STATE);
        fs::write(&file, "running (Program 1 verified)\n").unwrap();
        assert_eq!(
            run_state_line(Ok(&file)),
            "Run state: running (Program 1 verified)"
        );
        fs::write(
            &file,
            "paused: Flow work cancelled; output resumes once it has stopped\n",
        )
        .unwrap();
        assert_eq!(
            run_state_line(Ok(&file)),
            "Run state: paused for 0 s: Flow work cancelled; output resumes once it has stopped"
        );
        // v7.7 ticket 248: paused 3 minutes ago (the file's time set by the test); running
        // shows no time.
        let three = std::time::SystemTime::now() - std::time::Duration::from_secs(185);
        let age = |path: &Path| {
            let file = fs::File::options().write(true).open(path).unwrap();
            file.set_modified(three).unwrap();
        };
        age(&file);
        assert_eq!(
            run_state_line(Ok(&file)),
            "Run state: paused for 3 min: Flow work cancelled; output resumes once it has stopped"
        );
        fs::write(&file, "running (Program 1 verified)\n").unwrap();
        age(&file);
        assert_eq!(
            run_state_line(Ok(&file)),
            "Run state: running (Program 1 verified)"
        );
        assert_eq!(
            [40, 185, 7500].map(|s| how_long(std::time::Duration::from_secs(s))),
            ["40 s", "3 min", "2 h 5 min"]
        );
        fs::write(&file, "").unwrap();
        assert!(run_state_line(Ok(&file)).ends_with("the service wrote an empty state"));
        // v7.7 ticket 246: a file the service didn't write is refused, never echoed.
        for bad in ["rm -rf ~", "running (x)\u{1b}[2J", "paused: a\u{7}b"] {
            fs::write(&file, bad).unwrap();
            assert_eq!(
                run_state_line(Ok(&file)),
                "Run state: run state unavailable: the state file isn't one the service writes",
                "{bad:?}"
            );
        }
        fs::remove_file(&file).unwrap();
        let missing = run_state_line(Ok(&file));
        assert!(
            missing.starts_with("Run state: run state unavailable: ")
                && missing.contains("run-state"),
            "{missing}"
        );
        assert_eq!(
            run_state_line(Err("XDG_RUNTIME_DIR is not set".into())),
            "Run state: run state unavailable: XDG_RUNTIME_DIR is not set"
        );
        fs::remove_dir_all(dir).unwrap();
    }
    /// v7 ticket 01: doctor warns when the unit is installed but won't start at login.
    #[test]
    fn doctor_warns_when_login_service_is_installed_but_disabled() {
        let line = |installed, enabled: bool| {
            login_doctor(installed, |args: &[&str]| {
                assert_eq!(args, ["is-enabled", "--quiet", UNIT]);
                if enabled {
                    Ok(())
                } else {
                    Err("disabled".into())
                }
            })
        };
        let off = line(true, false);
        assert!(off.starts_with("Login service: WARNING"), "{off}");
        assert!(off.contains("vibeconsole startup-enable"), "{off}");
        assert_eq!(line(true, true), "Login service: enabled (starts at login)");
        let missing = line(false, false);
        assert!(!missing.contains("WARNING"), "{missing}");
    }

    /// v7.7 ticket 230: with a fake gdbus, installed 2 against a running 1, or a running
    /// copy without `Version`, is older (a line and a problem with its fix); a running
    /// extension that doesn't answer is unavailable, not older; equal says nothing more.
    #[test]
    fn doctor_says_when_the_running_window_extension_is_older() {
        let running = |reply: std::result::Result<&str, &str>| {
            crate::actions::running_extension_version(|args: &[String]| {
                assert!(args.iter().any(|a| a == "org.vibeconsole.Windows.Version"));
                reply.map(str::to_owned).map_err(Into::into)
            })
        };
        assert_eq!(running(Ok("(uint32 2,)\n")).unwrap(), Some(2));
        let unknown =
            "GDBus.Error:org.freedesktop.DBus.Error.UnknownMethod: No such method “Version”";
        assert_eq!(running(Err(unknown)).unwrap(), None);
        let (line, problem) = extension_age(Some(2), running(Ok("(uint32 1,)"))).unwrap();
        assert!(
            line.contains(
                "runs version 1, older than the installed version 2; log out and log in once"
            ),
            "{line}"
        );
        let problem = problem.unwrap();
        assert_eq!(
            problem.fix,
            Fix::Show("Log out and log in once to load it.".into())
        );
        let (line, problem) = extension_age(Some(2), running(Err(unknown))).unwrap();
        assert!(
            line.contains("an older copy without a version") && problem.is_some(),
            "{line}"
        );
        let off = "Error: GDBus.Error:org.freedesktop.DBus.Error.ServiceUnknown: The name is not activatable";
        let (line, problem) = extension_age(Some(2), running(Err(off))).unwrap();
        assert!(
            line.starts_with("Window extension version: unavailable") && problem.is_none(),
            "{line}"
        );
        assert!(
            extension_age(Some(2), running(Ok("(uint32 2,)"))).is_none(),
            "equal: nothing"
        );
        assert!(
            extension_age(None, running(Ok("(uint32 1,)"))).is_none(),
            "not installed: nothing"
        );
        // What install writes carries the version and the methods (v7.9 ticket 248: 3, with
        // ActivateTitle; ticket 249: 4, with the FocusChanged signal).
        // Ticket 333: 5, with CatchKeys.
        assert!(EXTENSION_FILES[0].1.contains("\"version\": 5"));
        assert!(EXTENSION_FILES[1].1.contains("<method name=\"CatchKeys\">"));
        let never =
            (1..=247).filter(|k| vibeconsole_core::button_devices::unpickable(*k).is_some());
        let never = format!("const NEVER = {:?};", never.collect::<Vec<u16>>());
        assert!(EXTENSION_FILES[1].1.contains(&never), "{never}");
        assert!(
            EXTENSION_FILES[1]
                .1
                .contains("<signal name=\"FocusChanged\">")
        );
        assert!(EXTENSION_FILES[1].1.contains("<method name=\"Version\">"));
        assert!(
            EXTENSION_FILES[1]
                .1
                .contains("<method name=\"ActivateTitle\">")
        );
    }

    /// v7.7 ticket 215: `startup-status` shows the service's run state while it runs, and says
    /// it isn't running when systemctl says so.
    #[test]
    fn startup_status_says_the_run_state_or_that_the_service_is_not_running() {
        // v7.7 ticket 215: running → the service's own state; not running → said, never guessed
        // from a file a stopped service left behind.
        let dir = std::env::temp_dir().join(format!("vibeconsole-215-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join(crate::terminal::RUN_STATE);
        fs::write(&file, "paused: Enter on Live ❚❚ Pause\n").unwrap();
        assert!(
            startup_run_line(Some(0), Ok(&file)).starts_with("Run state: paused for "),
            "{}",
            startup_run_line(Some(0), Ok(&file))
        );
        assert!(startup_run_line(Some(0), Ok(&file)).ends_with(": Enter on Live ❚❚ Pause"));
        assert_eq!(
            startup_run_line(Some(3), Ok(&file)),
            "Run state: the login service isn't running"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    /// v7.7 ticket 247: doctor shows the run state while the service is active (from its
    /// file, or unavailable with why), and says so when it isn't running; it only asks
    /// `is-active` through the runner.
    #[test]
    fn doctor_shows_the_run_state_or_that_the_service_is_not_running() {
        let dir =
            std::env::temp_dir().join(format!("vibeconsole-doctor-state-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join(crate::terminal::RUN_STATE);
        fs::write(
            &file,
            "paused: Flow work cancelled; output resumes once it has stopped\n",
        )
        .unwrap();
        let line = |active: bool, file| {
            run_doctor(
                |args: &[&str]| {
                    assert_eq!(args, ["is-active", "--quiet", UNIT]);
                    if active {
                        Ok(())
                    } else {
                        Err("inactive".into())
                    }
                },
                file,
            )
        };
        assert_eq!(
            line(true, Ok(&file)),
            "Run state: paused for 0 s: Flow work cancelled; output resumes once it has stopped"
        );
        assert_eq!(
            line(false, Ok(&file)),
            "Run state: the login service isn't running"
        );
        fs::remove_file(&file).unwrap();
        assert!(line(true, Ok(&file)).starts_with("Run state: run state unavailable: "));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn one_owner_and_opt_in_unit_do_not_mutate_desktop() {
        let path = std::env::temp_dir().join(format!("vibeconsole-owner-{}", std::process::id()));
        // v7.7 ticket 252: a test name, never the real per-user lock.
        let name = format!("vibeconsole-test-runtime-{}", std::process::id());
        let owner = Owner::at_named(&path, &name, "test").unwrap();
        assert!(Owner::at_named(&path, &name, "test").is_err());
        drop(owner);
        drop(Owner::at_named(&path, &name, "test").unwrap());
        fs::remove_file(path).unwrap();
        assert!(service().contains("\" daemon\n"));
        assert!(!service().contains("--feedback") && !service().contains("--start-flow"));
        assert!(service().contains("Restart=no"));
        assert!(service().contains("KillMode=mixed"));
        // The installed extension's directory name must match its metadata uuid.
        assert!(
            EXTENSION_FILES[0]
                .1
                .contains(&format!("\"uuid\": \"{EXTENSION_UUID}\""))
        );
        assert!(EXTENSION_FILES[1].1.contains("org.vibeconsole.Windows"));
    }

    /// v7.9 ticket 200: the written unit gives quit's app-server stop (5 s interrupt, SIGKILL
    /// 30 s after SIGTERM, then a 2 s reader wait: 37 s, `STOP_WORST_CASE`) 53 s; every other
    /// line stays word for word.
    #[test]
    fn written_unit_gives_the_app_server_stop_53_seconds() {
        let dir = std::env::temp_dir().join(format!("vibeconsole-unit45-{}", std::process::id()));
        let path = dir.join("systemd/user/vibeconsole.service");
        write_unit_at(&path, |_| Ok(())).unwrap();
        let written = fs::read_to_string(&path).unwrap();
        fs::remove_dir_all(dir).unwrap();
        assert_eq!(
            written.replace("\nTimeoutStopSec=53\n", "\nTimeoutStopSec=15\n"),
            "# Managed by VibeConsole\n[Unit]\nDescription=VibeConsole controller shortcuts\nAfter=graphical-session.target pipewire.service wireplumber.service\nPartOf=graphical-session.target\n\n[Service]\nType=simple\nExecStart=\"%h/.local/bin/vibeconsole\" daemon\nRestart=no\n# SIGTERM goes to the main process only, so its handled shutdown restores controller feedback\nKillMode=mixed\nTimeoutStopSec=15\n\n[Install]\nWantedBy=graphical-session.target\n"
        );
        assert!(written.contains("\nTimeoutStopSec=53\n"));
    }

    /// v7.9 ticket 240: the unit's stop timeout follows the stop's worst case: 10 s more of
    /// SIGKILL wait (or any stop limit) gives the unit 10 s more, and nothing else changes.
    #[test]
    fn a_longer_app_server_stop_raises_the_unit_stop_timeout() {
        let worst = crate::app_server::STOP_WORST_CASE;
        let longer = service_for(worst + std::time::Duration::from_secs(10));
        assert!(service().contains("\nTimeoutStopSec=53\n"));
        assert_eq!(
            longer,
            service().replace("\nTimeoutStopSec=53\n", "\nTimeoutStopSec=63\n")
        );
    }

    /// v7.9 ticket 218: the unit's stop timeout stays above the app-server stop's worst case,
    /// read from the unit text itself, so raising a stop limit can't outrun systemd.
    #[test]
    fn unit_stop_timeout_outlasts_the_app_server_stop() {
        let timeout: u64 = (service().lines())
            .find_map(|line| line.strip_prefix("TimeoutStopSec="))
            .expect("TimeoutStopSec in the unit")
            .parse()
            .unwrap();
        let worst = crate::app_server::STOP_WORST_CASE;
        assert!(
            std::time::Duration::from_secs(timeout) > worst,
            "{timeout} s vs {worst:?}"
        );
    }

    /// v8 ticket 117: the unit starts after the desktop session is up, and reinstalling
    /// rewrites an old managed unit without enabling or disabling it.
    #[test]
    fn reinstall_updates_the_unit_to_wait_for_the_desktop_and_keeps_enabled_state() {
        use std::cell::RefCell;
        assert!(service().contains("\nAfter=graphical-session.target "));
        assert!(!service().contains("graphical-session-pre"));
        assert!(service().contains("\nPartOf=graphical-session.target\n"));
        assert!(service().contains("\nWantedBy=graphical-session.target\n"));
        let dir = std::env::temp_dir().join(format!("vibeconsole-unit-{}", std::process::id()));
        let path = dir.join("systemd/user/vibeconsole.service");
        let calls = RefCell::new(Vec::<String>::new());
        let runner = |args: &[&str]| -> Result<()> {
            calls.borrow_mut().push(args.join(" "));
            Ok(())
        };
        // Not installed: nothing is written.
        assert!(!refresh_installed_unit(&path, runner).unwrap());
        assert!(!path.exists());
        // An old managed unit is rewritten; only daemon-reload runs.
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let old = service().replace(
            "After=graphical-session.target",
            "After=graphical-session-pre.target",
        );
        fs::write(&path, &old).unwrap();
        assert!(refresh_installed_unit(&path, runner).unwrap());
        assert_eq!(fs::read_to_string(&path).unwrap(), service());
        assert_eq!(*calls.borrow(), ["daemon-reload"]);
        // A hand-written unit is left alone.
        fs::write(&path, "[Unit]\n").unwrap();
        assert!(!refresh_installed_unit(&path, runner).unwrap());
        assert_eq!(fs::read_to_string(&path).unwrap(), "[Unit]\n");
        assert_eq!(calls.borrow().len(), 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn installing_writes_the_extension_even_when_reloading_the_managed_unit_fails() {
        let dir =
            std::env::temp_dir().join(format!("vibeconsole-install-stages-{}", std::process::id()));
        let extension = dir.join("extension");
        let unit = dir.join("unit");
        fs::create_dir_all(&dir).unwrap();
        fs::write(&unit, service()).unwrap();
        let error = install_extension_and_unit(&extension, &unit, |args| {
            assert_eq!(args, ["daemon-reload"]);
            for (name, text) in EXTENSION_FILES {
                assert_eq!(fs::read_to_string(extension.join(name)).unwrap(), *text);
            }
            Err("systemctl: failed to reload".into())
        })
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("install: updating the login service unit failed"),
            "{error}"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn installing_offers_the_driver_helper_once_and_refreshes_its_copy_on_reinstall() {
        let dir =
            std::env::temp_dir().join(format!("vibeconsole-install-helper-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let binary = dir.join("installed");
        let helper = dir.join("libexec");
        let policy = dir.join("driver.policy");
        fs::write(&binary, b"old build").unwrap();
        let run = |args: &[&str]| {
            assert_eq!(
                args,
                [
                    "pkexec",
                    binary.to_str().unwrap(),
                    "xbox-driver-helper",
                    "install"
                ]
            );
            crate::gamepad::driver_helper("install", &binary, &helper, &policy)
        };
        assert!(
            install_driver_helper(
                &binary,
                &helper,
                &policy,
                || Ok(false),
                |_| panic!("declined")
            )
            .unwrap()
            .is_none()
        );
        assert!(!helper.exists() && !policy.exists());
        assert!(
            install_driver_helper(&binary, &helper, &policy, || Ok(true), run)
                .unwrap()
                .is_some()
        );
        fs::write(&binary, b"new build").unwrap();
        let confirmed = || panic!("only ask before the first setup");
        assert!(
            install_driver_helper(&binary, &helper, &policy, confirmed, run)
                .unwrap()
                .is_some()
        );
        assert!(!crate::gamepad::driver_helper_stale(&binary, &helper).unwrap());
        assert!(
            install_driver_helper(&binary, &helper, &policy, confirmed, |_| panic!(
                "already current"
            ))
            .unwrap()
            .is_none()
        );
        fs::remove_dir_all(dir).unwrap();
    }

    /// v7 ticket 95: a stopped service is an answer, not an error; a missing unit or a
    /// killed systemctl is an error naming its stage.
    #[test]
    fn startup_status_reports_a_stopped_service_without_an_error() {
        assert!(status_outcome(Some(0)).is_ok(), "running");
        assert!(status_outcome(Some(3)).is_ok(), "installed but not running");
        let missing = status_outcome(Some(4)).unwrap_err().to_string();
        assert!(
            missing.starts_with("startup-status: ") && missing.contains("exit status 4"),
            "{missing}"
        );
        assert!(
            status_outcome(None)
                .unwrap_err()
                .to_string()
                .starts_with("startup-status: ")
        );
    }
}

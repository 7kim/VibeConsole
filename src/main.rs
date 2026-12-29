mod agent_change;
mod cli;
mod config_command;
mod control_socket;
mod keyboard_keys;
mod listening;
mod runtime;
mod skills;
mod terminal;
use cli::{Cli, Command, Refused, Word, Words};
use mappings::{config_path, load};
use vibeconsole_core::{
    Control, Detector, Event, Message, ReleaseType, actions, app_server, feedback, flow, gamepad,
    input_port, keyboard, mappings, midi, motion, projects, recording, replay, screen, speed,
    status, usage, wake,
};

pub use vibeconsole_core::{Result, note};
/// Commands that only print die quietly on a closed pipe (`vibeconsole doctor | head`)
/// instead of panicking. Not for the session or daemon: they must outlive a dead child's
/// pipe so held keys are always released.
fn plain_output() {
    vibeconsole_core::system::process::end_with_the_pipe();
}

/// `vibeconsole <version>` from Cargo.toml (ticket 23), plus the spec version, last ticket
/// and commit that `scripts/install.sh` built (`VIBECONSOLE_BUILD`), when it did.
fn version() -> String {
    match option_env!("VIBECONSOLE_BUILD").filter(|b| !b.is_empty()) {
        Some(build) => format!("vibeconsole {} ({build})", env!("CARGO_PKG_VERSION")),
        None => format!("vibeconsole {}", env!("CARGO_PKG_VERSION")),
    }
}

/// Colors only on a terminal, and never with NO_COLOR set (https://no-color.org).
fn color() -> bool {
    use std::io::IsTerminal;
    std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty())
}

/// Grouped help in the style of gh/mise (ticket 22).
fn help(color: bool) -> String {
    let paint = |code: &str, text: &str| {
        if color {
            format!("\x1b[{code}m{text}\x1b[0m")
        } else {
            text.to_string()
        }
    };
    let states = status::STATES.map(status::AgentState::as_str).join("|");
    let sections: [(&str, Vec<(&str, String)>); 7] = [
        (
            "SESSION",
            vec![
                (
                    "(none)",
                    "Open the session; it detects the controller program and runs it".into(),
                ),
                ("--paused", "Open the session paused".into()),
                (
                    "--needs-me",
                    "Open the session on 3 Agents' page What needs me?".into(),
                ),
                (
                    "configure",
                    "Learn a pad, knob or joystick and assign it".into(),
                ),
                ("list", "Show saved assignments (no MIDI needed)".into()),
                ("detect", "Show live controls and MIDI events".into()),
                ("get", "Inspect one pad in its original program".into()),
                (
                    "run",
                    "Run mappings in this terminal; Ctrl+C releases keys and exits".into(),
                ),
                (
                    "feedback-read",
                    "Read the controller's octave, tempo and arpeggiator".into(),
                ),
                (
                    "--emulated <dir>",
                    "Before a session command or daemon: test against the emulators in scripts/emulate (config in <dir>, output to <dir>/output.log, nothing reaches the desktop)".into(),
                ),
            ],
        ),
        (
            "LOGIN SERVICE",
            vec![
                ("startup-enable", "Start VibeConsole at every login".into()),
                ("startup-start", "Start it now".into()),
                (
                    "startup-stop",
                    "Stop it now (keys released, lights restored)".into(),
                ),
                ("startup-status", "Show whether it runs, and whether output is running or paused".into()),
                ("startup-disable", "Stop starting at login".into()),
                ("daemon", "Run as the service (the unit calls this)".into()),
            ],
        ),
        (
            "SETUP",
            vec![
                (
                    "install",
                    "Copy to ~/.local/bin and install the window extension".into(),
                ),
                (
                    "install-skills",
                    "Copy VibeConsole's skills to ~/.claude/skills and ~/.agents/skills (changed ones backed up)".into(),
                ),
                (
                    "skill-add",
                    "[--save] <file>  Check a skill an agent wrote for you and show it; --save saves it (each shell command needs your yes)".into(),
                ),
                (
                    "agent-add",
                    "[--save] --bot <name> | --self  Add an Orca bot, or the agent session it runs in, as an agent: shows the change, saves on a yes or with --save (--name <agent> names it)".into(),
                ),
                (
                    "agent-rename",
                    "[--save] <agent> <new name>  Rename an agent everywhere it is used, in one save".into(),
                ),
                (
                    "agent-remove",
                    "[--save] <agent> [--clear | --move-to <agent>]  Remove an agent; lists what uses it, then clears or moves that".into(),
                ),
                (
                    "uninstall",
                    "Remove the program, service and extension (mappings kept)".into(),
                ),
                (
                    "doctor",
                    "Check MIDI, uinput, tools, hooks and the window extension".into(),
                ),
                (
                    "config",
                    "check  Say what an upgrade would change in your config files and what looks like a mistake (read-only); restore  Put back the files from before the last upgrade (asks first)".into(),
                ),
                (
                    "uinput-access",
                    "install  Let you send keys, after reboots too: load uinput and add its udev rule (as root; 8 System › Problems runs it through pkexec)".into(),
                ),
                (
                    "what-works",
                    "List every feature: what works here, what needs which step and why the rest doesn't (read-only; plain text to paste)".into(),
                ),
                (
                    "describe",
                    "List each device's controls by name and every action (read-only)".into(),
                ),
                (
                    "compare-modes",
                    "What works in a terminal session vs the login service, and why (read-only)"
                        .into(),
                ),
            ],
        ),
        (
            "AGENTS",
            vec![
                (
                    "needs-me",
                    "What waits on you, then what finished, is paused, unknown or working, for every agent and bot in 3 Agents (read-only)".into(),
                ),
                (
                    "catch-up",
                    "[--today]  What finished, failed and waits on you since the last catch-up, or today, with each agent's last reply (none is saved)".into(),
                ),
            ],
        ),
        (
            "AGENT HOOKS",
            vec![
                (
                    "agent-event",
                    "<claude|codex|omp|pi|opencode>  Report a hook's event from its JSON on stdin (for hooks)".into(),
                ),
                (
                    "agent-status",
                    "<agent|-> <state>  Report an agent's state (old hooks, tests)".into(),
                ),
                (
                    "statusline",
                    "Claude Code's status line: report context, then run your own line".into(),
                ),
                (
                    "codex-probe",
                    "[--limit <seconds>] <prompt>  Prototype: one Codex turn through codex app-server, here, read-only".into(),
                ),
                ("", format!("state: {states}")),
            ],
        ),
        (
            "XBOX DRIVER",
            vec![
                (
                    "xbox-driver",
                    "<xpad|xone>  Switch the Xbox controller's driver (as root; Settings runs it through pkexec)".into(),
                ),
                (
                    "xbox-driver-switch",
                    "<xpad|xone>  Switch the Xbox driver here, after a yes, as 7 Xbox does; says which driver holds it".into(),
                ),
                (
                    "xbox-light-rule",
                    "<install|remove>  The udev rule that lets you write xone's Xbox button light (as root)".into(),
                ),
                (
                    "xbox-driver-helper",
                    "<install|remove>  Let your session switch the driver without a password (as root)".into(),
                ),
            ],
        ),
        (
            "FLAGS",
            vec![
                ("-h, --help", "Show this help".into()),
                (
                    "-V, -v, --version",
                    "Show the version, spec version, last ticket and commit".into(),
                ),
            ],
        ),
    ];
    let width = sections
        .iter()
        .flat_map(|(_, rows)| rows.iter().map(|(name, _)| name.len()))
        .max()
        .unwrap_or(0)
        + 2;
    let mut out = format!(
        "Shortcuts, prompts and agent controls for the Akai MPK Mini MK3.\n\n{}\n  vibeconsole [command] [flags]\n",
        paint("1", "USAGE")
    );
    for (title, rows) in &sections {
        out += &format!("\n{}\n", paint("1", title));
        for (name, text) in rows {
            let padded = format!("{name:width$}");
            out += &format!("  {}{text}\n", paint("36", &padded));
        }
    }
    out += &format!(
        "\n{}\n  $ vibeconsole                  # open the session\n  $ vibeconsole configure        # assign a pad\n  $ vibeconsole startup-enable   # run at every login\n\n{}\n  vibeconsole doctor checks your setup; README-DEVELOPER.md has the full guide.\n",
        paint("1", "EXAMPLES"),
        paint("1", "LEARN MORE")
    );
    out
}

/// v7.8 ticket 01: `--emulated <dir>`. Every config, state and runtime path moves into
/// `<dir>` (HOME and XDG_RUNTIME_DIR are set before anything reads them), so the run takes
/// no owner lock and never touches the login service, the real config or a real device.
/// `service`: it stands for the login service, so programs start as from its systemd unit.
fn emulate(dir: &str, service: bool) -> Result<()> {
    if dir.is_empty() || dir.starts_with('-') {
        return Err("Startup: --emulated needs a folder: vibeconsole --emulated <dir>".into());
    }
    let run = std::path::Path::new(dir).join("run");
    vibeconsole_core::system::files::owner_only_dir(&mut std::fs::DirBuilder::new())
        .recursive(true)
        .create(&run)
        .map_err(|e| format!("Startup: emulated folder {dir}: {e}"))?;
    let dir = std::fs::canonicalize(dir)?;
    // SAFETY: called first thing in main, before any thread exists.
    unsafe {
        std::env::set_var("HOME", &dir);
        std::env::set_var("XDG_RUNTIME_DIR", dir.join("run"));
        for name in [
            "XDG_CONFIG_HOME",
            "XDG_STATE_HOME",
            "XDG_DATA_HOME",
            "XDG_CACHE_HOME",
            "CODEX_HOME",
            "CLAUDE_CONFIG_DIR",
            "PI_CODING_AGENT_DIR",
            "OPENCODE_CONFIG_DIR",
            "INVOCATION_ID",
        ] {
            std::env::remove_var(name);
        }
        if service {
            std::env::set_var("INVOCATION_ID", "emulated"); // as systemd does
        }
    }
    vibeconsole_core::set_emulated(dir);
    Ok(())
}

/// An error is shown as its text: returned from here, Rust would print it in its debug form,
/// with quotes and `\n` for each line break.
fn main() -> std::process::ExitCode {
    match command() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            note(format_args!("Error: {error}"));
            std::process::ExitCode::FAILURE
        }
    }
}

fn command() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let cli = match Cli::read(&args) {
        Ok(cli) => cli,
        Err(Refused::Own(line)) => return Err(line.into()),
        Err(Refused::Unknown(typed)) => unknown(&typed),
    };
    // v7.8 ticket 01: an emulated run's stand-in for every external program, before anything
    // else is read or made.
    if let Some(Command::EmulatedTool(Words { words })) = &cli.command {
        return emulated_tool(words);
    }
    if let Some(file) = &cli.record {
        if file.is_empty() {
            return Err("--record FILE: name the new file".into());
        }
        replay::start(std::path::Path::new(file))?;
    }
    if let Some(dir) = &cli.emulated {
        emulate(dir, matches!(cli.command, Some(Command::Daemon(_))))?;
        if !cli.may_be_emulated() {
            return Err(cli::not_emulated(&args).into());
        }
    }
    if cli.version {
        return show_version();
    }
    if cli.help {
        return show_help();
    }
    if let Some(word) = cli.session() {
        return session(word, cli.emulated.is_some());
    }
    match cli.command.expect("no command is the session") {
        Command::Version => show_version(),
        Command::Help => show_help(),
        // v7.7 ticket 187: read-only; the service's environment through systemctl, nothing else.
        Command::CompareModes => {
            plain_output();
            let service = vibeconsole_core::system::service::login_environment();
            let look = mappings::config_path()
                .and_then(|path| mappings::read_config(&path))
                .unwrap_or_default()
                .look;
            let binary = mappings::one_shot(&look, "")
                .ok()
                .and_then(|argv| argv.first().cloned())
                .unwrap_or_else(|| "claude".into());
            print!(
                "{}",
                runtime::compare_text(&runtime::compare_modes(
                    &runtime::ModeEnv::here(),
                    &runtime::ModeEnv::parse(&service),
                    (&look.agent_label(), &binary),
                ))
            );
            Ok(())
        }
        // v9 ticket 175: read-only, no session, no owner lock.
        Command::WhatWorks => {
            plain_output();
            print!("{}", terminal::what_works_command()?);
            Ok(())
        }
        // v9 ticket 107: the same; a catch-up keeps when it was, and nothing it read.
        Command::NeedsMe => {
            plain_output();
            print!("{}", vibeconsole_core::needs::needs_me()?);
            Ok(())
        }
        Command::CatchUp { today } => {
            plain_output();
            vibeconsole_core::needs::catch_up(today, |text| {
                use std::io::Write;
                let mut out = std::io::stdout();
                Ok(out.write_all(text.as_bytes()).and_then(|()| out.flush())?)
            })
        }
        // v7 ticket 141: read-only, no session, no owner lock, nothing opened for writing.
        Command::Describe => {
            plain_output();
            let config = mappings::config_path()
                .and_then(|path| mappings::read_config(&path))
                .unwrap_or_default();
            let xbox = vibeconsole_core::gamepad::Pad::open()
                .map(|pad| pad.connections())
                .unwrap_or_default();
            print!(
                "{}",
                mappings::describe_text(&config, input_port().ok().as_deref(), &xbox)
            );
            Ok(())
        }
        // Called from agent hooks while the session or service runs: no MIDI, keyboard, or owner
        // lock.
        Command::AgentStatus(Words { words }) => status::command(&words),
        Command::AgentEvent(Words { words }) => status::event_command(&words),
        // v9 ticket 97: the vibeconsole-create-skill skill runs it; no session, no owner lock.
        Command::SkillAdd(Words { words }) => {
            plain_output();
            skills::command(&words)
        }
        // v9 ticket 105: the vibeconsole-add-agent skill runs these; the same.
        Command::AgentAdd(Words { words }) => {
            plain_output();
            agent_change::command("agent-add", &words)
        }
        Command::AgentRename(Words { words }) => {
            plain_output();
            agent_change::command("agent-rename", &words)
        }
        Command::AgentRemove(Words { words }) => {
            plain_output();
            agent_change::command("agent-remove", &words)
        }
        // v7.7 ticket 162: Claude Code runs it for its status line; nothing else is opened.
        Command::Statusline(_) => runtime::statusline(),
        // v7.9 ticket 20: throwaway prototype, one Codex turn through `codex app-server`.
        // v7.9 tickets 135, 136: `--limit` is checked first; a timeout also goes to the journal.
        Command::CodexProbe(Words { words }) => {
            let (limit, prompt) = vibeconsole_core::codex_probe::options(&words)?;
            plain_output();
            let cwd = std::env::current_dir()?;
            let cwd = cwd.to_str().ok_or("this folder's path isn't text")?;
            let mut journal = |line: &str| {
                runtime::journal(line);
                Ok(())
            };
            println!(
                "{}",
                vibeconsole_core::codex_probe::run(prompt, cwd, limit, &mut journal)?
            );
            Ok(())
        }
        // v7.9 ticket 24: throwaway prototype, the listening window's focus.
        // v7.9 ticket 250: `--expect "<phrase>"` reports only whether the words matched it.
        Command::ListenProbe(Words { words }) => {
            let expect = match &words[..] {
                [] => None,
                [flag, phrase] if flag == "--expect" => Some(phrase.as_str()),
                _ => return Err("listen-probe: usage: listen-probe [--expect \"<phrase>\"]".into()),
            };
            plain_output();
            println!("{}", vibeconsole_core::listen_probe::probe(expect)?);
            Ok(())
        }
        Command::ListenProbeWindow(Words { words }) => match &words[..] {
            [title, result] => vibeconsole_core::listen_probe::window(title, result, None),
            [title, result, expect] => {
                vibeconsole_core::listen_probe::window(title, result, Some(expect))
            }
            _ => unknown(&args.join(" ")),
        },
        Command::Listen(Words { words }) => match &words[..] {
            [title, socket, agent, previous, mode] => {
                listening::window(title, socket, agent, previous, mode)
            }
            _ => unknown(&args.join(" ")),
        },
        // v7 ticket 129: run as root by Settings -> Xbox tuning through pkexec.
        Command::XboxDriver(Word { word: driver }) => {
            plain_output();
            // v7.9 ticket 279: each stage is on disk before it runs.
            let done = vibeconsole_core::gamepad::switch_driver_here(&driver, &mut |line| {
                runtime::journal(line);
                vibeconsole_core::system::service::store_journal();
            })?;
            println!("{done}");
            Ok(())
        }
        Command::Config(Word { word }) => {
            plain_output();
            config_command::command(&word)
        }
        // v7.9 ticket 245: the 7 Xbox page's switch from the command line, after a terminal yes.
        Command::XboxDriverSwitch(Word { word: driver }) => {
            plain_output();
            println!("{}", terminal::driver_switch_command(&driver)?);
            Ok(())
        }
        // v7 ticket 130: run as root by Settings -> Xbox tuning through pkexec.
        Command::XboxLightRule(Word { word: action }) => {
            plain_output();
            let done = vibeconsole_core::gamepad::light_rule(
                &action,
                std::path::Path::new(vibeconsole_core::gamepad::RULES),
                &mut vibeconsole_core::gamepad::run_program(),
            )?;
            println!("{done}");
            Ok(())
        }
        // wispr-flow ticket 01: run as root by 8 System › Problems through pkexec.
        Command::UinputAccess(Word { word: action }) => {
            plain_output();
            if action != "install" {
                return Err("uinput-access: choose install".into());
            }
            // Readable by every account's check, whatever umask sudo kept.
            vibeconsole_core::system::files::new_files_are_readable();
            // Who asked: the account the repair checks, never root's own access.
            let user = ["PKEXEC_UID", "SUDO_UID"]
                .iter()
                .find_map(|name| std::env::var(name).ok()?.parse().ok())
                .filter(|uid| *uid != 0)
                .ok_or("uinput-access: run it from your own account with pkexec or sudo")?;
            let done = vibeconsole_core::uinput::repair(
                std::path::Path::new("/"),
                user,
                &mut vibeconsole_core::gamepad::run_program(),
            )?;
            println!("{done}");
            Ok(())
        }
        // v7.9 ticket 244: run as root by 7 Xbox › Xbox driver through pkexec.
        Command::XboxDriverHelper(Word { word: action }) => {
            plain_output();
            let done = vibeconsole_core::gamepad::driver_helper(
                &action,
                &std::env::current_exe()?,
                std::path::Path::new(vibeconsole_core::gamepad::HELPER_DIR),
                std::path::Path::new(vibeconsole_core::gamepad::HELPER_POLICY),
            )?;
            println!("{done}");
            Ok(())
        }
        Command::Setup(setup) => {
            plain_output();
            runtime::command(setup)
        }
        Command::Daemon(legacy) => {
            if legacy.any() {
                eprintln!(
                    "Legacy daemon flags ignored; saved Flow setting and verified program now control startup."
                );
            }
            // v9 ticket 195: an emulated run leaves the real login service alone.
            let _owner = match cli.emulated {
                Some(_) => None,
                None => Some(runtime::Owner::acquire("login service")?),
            };
            let path = config_path()?;
            recover(&path)?;
            terminal::daemon(&path, load(&path)?)
        }
        Command::EmulatedTool(_)
        | Command::Configure
        | Command::List
        | Command::Detect
        | Command::Get
        | Command::Run
        | Command::FeedbackRead => unreachable!("handled above"),
    }
}

fn show_version() -> Result<()> {
    plain_output();
    println!("{}", version());
    Ok(())
}
fn show_help() -> Result<()> {
    plain_output();
    print!("{}", help(color()));
    Ok(())
}
fn unknown(typed: &str) -> ! {
    eprintln!(
        "unknown command '{typed}'\n\nUsage: vibeconsole [command] [flags]\nRun vibeconsole --help for the commands."
    );
    std::process::exit(2)
}

/// Records the call in <dir>/tools.log and runs nothing. v7.8 ticket 95: a call listed in
/// <dir>/answers.tsv (`<the tools.log line>\t<output>`, written by a check) prints that fixed
/// output, e.g. a tmux agent's pane as alive; nothing else answers. v9 ticket 99: `file:<name>`
/// prints that file of <dir>, for an answer of several lines.
fn emulated_tool(words: &[String]) -> Result<()> {
    let [dir, call @ ..] = words else {
        return Err("emulated-tool <dir> <program> [args]".into());
    };
    if !std::path::Path::new(dir).is_absolute() {
        return Err("emulated-tool: the folder must be absolute".into());
    }
    vibeconsole_core::set_emulated(dir.into());
    let line = format!("{call:?}");
    vibeconsole_core::emulated_log("tools.log", &line);
    let answers = std::fs::read_to_string(std::path::Path::new(dir).join("answers.tsv"));
    if let Some(answer) = (answers.unwrap_or_default().lines())
        .find_map(|l| l.split_once('\t').filter(|(call, _)| *call == line))
    {
        match answer.1.strip_prefix("file:") {
            Some(name) => print!(
                "{}",
                std::fs::read_to_string(std::path::Path::new(dir).join(name))?
            ),
            None => println!("{}", answer.1),
        }
    }
    Ok(())
}

/// The commands that open the session or read the controller (`Cli::session`'s word).
fn session(word: &str, emulated: bool) -> Result<()> {
    let path = config_path()?;
    // Only read here: moving an old `mappings.tsv` waits for the owner lock.
    let mappings = mappings::read_config(&path)?.mappings;
    // A running login service is paused for the session and started on quit (ticket 20).
    let _owner = if word == "list" || emulated {
        if word == "list" {
            plain_output();
        }
        if emulated {
            recover(&path)?;
        }
        None // v7.8 ticket 01: an emulated run leaves the login service alone
    } else {
        let owner = runtime::session()?;
        recover(&path)?;
        Some(owner)
    };
    if matches!(
        word,
        "session" | "configure" | "--paused" | actions::NEEDS_ME_PAGE | "detect"
    ) {
        return terminal::start(&path, mappings, word);
    }
    println!("Configuration: {}", path.display());
    if mappings.is_empty() {
        println!("No saved assignments.");
    } else {
        for mapping in &mappings {
            println!("{mapping}");
        }
    }
    // v7 ticket 111: the built-in Xbox defaults still in force are VibeConsole's own; listed
    // so you can see them (change or silence one in /configure to save it).
    let defaults = crate::gamepad::default_layout()
        .into_iter()
        .filter(|d| {
            !mappings
                .iter()
                .any(|m| m.context == d.context && m.control == d.control)
        })
        .collect::<Vec<_>>();
    if !defaults.is_empty() {
        println!(
            "Built-in Xbox defaults (VibeConsole's own; change or silence one in /configure):"
        );
        for default in &defaults {
            println!("{default} | default");
        }
    }
    match word {
        "list" => Ok(()),
        "feedback-read" => feedback::read_only(),
        "detect" => unreachable!("handled by terminal session"),
        "run" => terminal::start(&path, mappings, "run"),
        "get" => {
            let pad = learn_pad()?;
            match mappings.iter().find(|mapping| {
                mapping.context == mappings::Context::FIRST && mapping.control == pad
            }) {
                Some(mapping) => println!("Current assignment: {mapping}"),
                None => println!(
                    "{} has no assignment.",
                    mappings::control_name(pad, None, mappings::Context::FIRST, None)
                ),
            }
            Ok(())
        }
        _ => unreachable!("validated command"),
    }
}

/// v9 ticket 11: a save that stopped halfway is put back before this session, which holds the
/// owner lock, uses the config.
fn recover(path: &std::path::Path) -> Result<()> {
    let dir = path.parent().ok_or("configuration path has no parent")?;
    vibeconsole_core::config::recover(dir)
}

fn learn_pad() -> Result<Control> {
    let input = midi::Input::open()?;
    println!("Press a pad in either bank to learn it. No shortcuts are generated; Ctrl+C cancels.");
    // The input closes when `input` drops, before terminal editing, including on failures.
    let mut detector = Detector::default();
    loop {
        match input.next()? {
            Some(message) => {
                if let Some(Event::Press(pad)) = detector.observe(message) {
                    println!(
                        "Learned: {}",
                        describe_event(&Event::Press(pad), |c| mappings::control_name(
                            c,
                            None,
                            mappings::Context::FIRST,
                            None
                        ))
                    );
                    return Ok(pad);
                }
            }
            None => std::thread::sleep(std::time::Duration::from_millis(5)),
        }
    }
}

fn describe_event(event: &Event, name: impl Fn(Control) -> String) -> String {
    let (pad, action) = match event {
        Event::Press(pad) => (pad, "PRESS: Note On"),
        Event::Release(pad, ReleaseType::NoteOff) => (pad, "RELEASE: Note Off"),
        Event::Release(pad, ReleaseType::NoteOnVelocityZero) => {
            (pad, "RELEASE: Note On velocity 0")
        }
        Event::Release(pad, ReleaseType::Neutral) => {
            (pad, "RELEASE: joystick neutral region / prior direction")
        }
        Event::Release(pad, ReleaseType::PulseComplete) => {
            (pad, "RELEASE: shortcut pulse complete")
        }
        Event::Release(pad, ReleaseType::ButtonUp) => (pad, "RELEASE: button up"),
        Event::DuplicatePress(pad) => (pad, "REPEAT IGNORED: pad already down"),
        Event::UnmatchedRelease(pad) => (pad, "RELEASE IGNORED: pad was not down"),
        Event::Pulse(pad) => (pad, "PULSE: movement step"),
        Event::Pressure(pad) => (pad, "PRESSURE IGNORED: does not change pad state"),
    };
    format!(
        "{action} | {} | MIDI {} channel {} | id {} (0x{:02X})",
        name(*pad),
        pad.message.text(),
        pad.channel,
        pad.id,
        pad.id
    )
}

#[cfg(test)]
mod tests {
    use super::{Detector, Event};

    #[test]
    fn press_pressure_duplicate_and_velocity_zero_release() {
        let mut detector = Detector::default();
        let press = detector.observe([0x99, 0x24, 0x20]).unwrap();
        assert!(matches!(press, Event::Press(_)));
        assert!(matches!(
            detector.observe([0x99, 0x24, 0x30]),
            Some(Event::DuplicatePress(_))
        ));
        assert!(matches!(
            detector.observe([0xA9, 0x24, 0x40]),
            Some(Event::Pressure(_))
        ));
        assert!(detector.observe([0xA9, 0x24, 0x50]).is_none());
        assert!(matches!(
            detector.observe([0x99, 0x24, 0]),
            Some(Event::Release(_, super::ReleaseType::NoteOnVelocityZero))
        ));
        assert!(detector.down.is_empty());

        match detector.observe([0x99, 0x2C, 0x20]) {
            Some(Event::Press(pad)) => {
                assert_eq!(pad.label(), "Bank B Pad 1");
            }
            event => panic!("expected Bank B Pad 1 press, got {event:?}"),
        }
    }

    /// Ticket 22/23: help lists every accepted command; piped help is plain; version has no I/O.
    #[test]
    fn help_lists_every_command_and_pipes_plain() {
        let plain = super::help(false);
        let cli = <super::Cli as clap::CommandFactory>::command();
        let commands = cli.get_subcommands().filter(|c| !c.is_hide_set());
        let flags = [
            "--paused",
            "--needs-me",
            "--emulated",
            "--help",
            "--version",
        ];
        for command in commands.map(|c| c.get_name()).chain(flags) {
            assert!(plain.contains(command), "{command} missing from help");
        }
        for state in crate::status::STATES {
            assert!(plain.contains(state.as_str()), "{state} missing from help");
        }
        assert!(!plain.contains('\x1b'));
        assert!(super::help(true).contains("\x1b[1mUSAGE\x1b[0m"));
        assert!(
            super::version().starts_with(&format!("vibeconsole {}", env!("CARGO_PKG_VERSION")))
        );
    }

    /// v7 ticket 141: the VibeConsole skills stay true to the code. `reference/actions.md` and
    /// `reference/controls.md` are generated (run with `UPDATE_SKILLS=1` to rewrite them);
    /// every link must resolve; the example profiles must import; every `vibeconsole <command>`
    /// named must exist; and nothing may point at the private docs folder or hold a path or secret.
    /// v7.7 ticket 184: each Ask's own skill is at most 8 KB, says which ask it is for, and its
    /// `reply` example passes the checker that kind's replies go through.
    #[test]
    fn ask_skills_examples_pass_their_checkers() {
        use vibeconsole_core::mappings;
        let skill = |name: &str| {
            crate::runtime::SKILLS
                .iter()
                .find(|(p, _)| *p == format!("{name}/SKILL.md"))
                .unwrap_or_else(|| panic!("{name}"))
                .1
        };
        let reply = |name: &str| {
            let text = skill(&format!("vibeconsole-ask-{name}"));
            let start = text.find("```reply\n").unwrap_or_else(|| panic!("{name}")) + 9;
            let end = start + text[start..].find("\n```").unwrap();
            text[start..=end].to_string()
        };
        let config = mappings::Config::default();
        let devices = mappings::profile_devices(&config, mappings::Context::akai(0), None);
        for name in ["mappings", "preset", "setup"] {
            mappings::mappings_from_reply(&reply(name), &config, &devices)
                .unwrap_or_else(|e| panic!("{name}: {e}"));
        }
        for name in ["profile", "about", "family"] {
            let text = vibeconsole_core::exchange::profile_text_from_reply(&reply(name)).unwrap();
            let mut profile = vibeconsole_core::exchange::import_profile(&text, &config)
                .unwrap_or_else(|e| panic!("{name}: {e}"));
            mappings::refuse_risky(&profile.mappings).unwrap();
            if name != "family" {
                mappings::check_profile_controls(&mut profile, &devices).unwrap();
            }
        }
        let map = reply("map-agents");
        let jumps = mappings::mappings_from_reply(&map, &config, &devices).unwrap();
        assert_eq!(
            mappings::check_agent_mappings(&map, &jumps, &config)
                .unwrap()
                .len(),
            2
        );
        mappings::agent_setup_from_reply(
            &reply("setup-agents"),
            &["claude".into()],
            &["/srv/code/api".into()],
            &config,
        )
        .unwrap();
        assert_eq!(mappings::questions_from_reply(&reply("prompt")).len(), 2);
        mappings::sequence_from_reply(&reply("sequence"), &["review".into()]).unwrap();
        let recommendations = mappings::recommendations_from_reply(&reply("recommendations"));
        assert_eq!(recommendations.len(), 1);
        mappings::mappings_from_reply(&recommendations[0].text, &config, &devices).unwrap();
        vibeconsole_core::report::findings(&reply("report")).unwrap();
        let asks = crate::runtime::SKILLS
            .iter()
            .filter(|(p, _)| p.starts_with("vibeconsole-ask-"))
            .collect::<Vec<_>>();
        assert_eq!(asks.len(), 13);
        for (path, text) in asks {
            assert!(text.len() <= 8192, "{path}");
            assert!(
                text.contains("\ndescription: Use when VibeConsole's 0 AI"),
                "{path}"
            );
        }
    }
    #[test]
    fn vibeconsole_skills_match_the_code() {
        use std::path::{Path, PathBuf};
        use vibeconsole_core::{actions, mappings};
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join(".claude/skills");
        let hub = root.join("vibeconsole/reference");
        let actions_md = format!(
            "# Every action\n\nGenerated from the code (`UPDATE_SKILLS=1 cargo test vibeconsole_skills`). `<US>` joins steps. A pad's default is `shortcut`.\n\n{}",
            actions::ACTION_FORMS
                .iter()
                .map(|(example, what)| format!("- `{example}`: {what}\n"))
                .collect::<String>()
        );
        let controls_md = format!(
            "# Controls per device\n\nGenerated from the code (`UPDATE_SKILLS=1 cargo test vibeconsole_skills`). Profiles may set only these. The Akai's pad names come from the program in use.\n\n{}",
            mappings::profile_devices(
                &mappings::Config::default(),
                mappings::Context::akai(0),
                None
            )
            .iter()
            .map(|d| format!(
                "## {}\n\n{}\n\n",
                d.name,
                d.controls
                    .iter()
                    .map(|(_, name)| format!("- {name}\n"))
                    .collect::<String>()
            ))
            .collect::<String>()
        );
        for (file, text) in [("actions.md", &actions_md), ("controls.md", &controls_md)] {
            if std::env::var_os("UPDATE_SKILLS").is_some() {
                std::fs::write(hub.join(file), text).unwrap();
            }
            assert_eq!(
                &std::fs::read_to_string(hub.join(file)).unwrap_or_default(),
                text,
                "{file} is out of date: run UPDATE_SKILLS=1 cargo test vibeconsole_skills"
            );
        }
        // The skills (the hub, the focused ones, one per Ask since ticket 184), each a name, a "Use when" description, and links that resolve.
        let want = [
            "vibeconsole",
            "vibeconsole-add-agent",
            "vibeconsole-add-controller",
            "vibeconsole-agents",
            "vibeconsole-ask-about",
            "vibeconsole-ask-family",
            "vibeconsole-ask-improve",
            "vibeconsole-ask-map-agents",
            "vibeconsole-ask-mappings",
            "vibeconsole-ask-preset",
            "vibeconsole-ask-profile",
            "vibeconsole-ask-prompt",
            "vibeconsole-ask-recommendations",
            "vibeconsole-ask-report",
            "vibeconsole-ask-sequence",
            "vibeconsole-ask-setup",
            "vibeconsole-ask-setup-agents",
            "vibeconsole-catch-me-up",
            "vibeconsole-create-skill",
            "vibeconsole-doctor",
            "vibeconsole-hardware-test",
            "vibeconsole-lights",
            "vibeconsole-profiles",
            "vibeconsole-recipes",
            "vibeconsole-release",
            "vibeconsole-safety-review",
            "vibeconsole-what-needs-me",
            "vibeconsole-why-silent",
        ];
        let mut found = std::fs::read_dir(&root)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("vibeconsole"))
            .collect::<Vec<_>>();
        found.sort();
        assert_eq!(found, want);
        let commands = super::help(false);
        let mut files: Vec<PathBuf> = Vec::new();
        let mut walk = vec![root.clone()];
        while let Some(dir) = walk.pop() {
            for entry in std::fs::read_dir(&dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    if !path.starts_with(root.join("to-spec"))
                        && !path.starts_with(root.join("to-tickets"))
                    {
                        walk.push(path);
                    }
                } else {
                    files.push(path);
                }
            }
        }
        for file in files.iter().filter(|f| {
            f.strip_prefix(&root)
                .is_ok_and(|rest| rest.to_string_lossy().starts_with("vibeconsole"))
        }) {
            let text = std::fs::read_to_string(file).unwrap();
            let name = file.strip_prefix(&root).unwrap().display().to_string();
            assert!(
                !text.contains("docs/")
                    && !text.contains("/home/")
                    && !text.contains("ROOT_PASSWORD"),
                "{name}: no private folder, path or secret"
            );
            if file.file_name().is_some_and(|n| n == "SKILL.md") {
                let dir = file
                    .parent()
                    .unwrap()
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                assert!(text.contains(&format!("\nname: {dir}\n")), "{name}: name");
                assert!(
                    text.contains("\ndescription: Use when")
                        || text.contains("\ndescription: \"Use when"), // the creator quotes it
                    "{name}: description"
                );
            }
            // Relative markdown links resolve.
            for part in text.split("](").skip(1) {
                let link = part.split(')').next().unwrap();
                if link.starts_with("http") {
                    continue;
                }
                assert!(
                    file.parent().unwrap().join(link).exists(),
                    "{name}: broken link {link}"
                );
            }
            // Every `vibeconsole <command>` is a command this build has.
            for part in text.split("`vibeconsole ").skip(1) {
                let word = part.split(['`', ' ']).next().unwrap();
                if !word.is_empty() && !word.starts_with(['<', '-']) {
                    assert!(
                        commands
                            .lines()
                            .any(|l| l.split_whitespace().next() == Some(word)),
                        "{name}: unknown command `vibeconsole {word}`"
                    );
                }
            }
        }
        // Every example profile imports and uses only controls a device has.
        let config = mappings::Config::default();
        let devices = mappings::profile_devices(&config, mappings::Context::akai(0), None);
        for file in files
            .iter()
            .filter(|f| f.extension().is_some_and(|e| e == "profile"))
        {
            let mut profile = vibeconsole_core::exchange::import_profile(
                &std::fs::read_to_string(file).unwrap(),
                &config,
            )
            .unwrap_or_else(|e| panic!("{}: {e}", file.display()));
            mappings::check_profile_controls(&mut profile, &devices)
                .unwrap_or_else(|e| panic!("{}: {e}", file.display()));
        }
    }
    #[test]
    fn agents_md_links_to_shared_guidance() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let guide = std::fs::read_to_string(root.join("AGENTS.md")).unwrap();
        for (file, heading) in [
            ("CLAUDE.md", "Research first"),
            ("CLAUDE.md", "Reply format"),
            ("docs/agents/codex-setup.md", "Client conventions"),
        ] {
            let anchor = heading.to_ascii_lowercase().replace(' ', "-");
            assert!(
                guide.contains(&format!("]({file}#{anchor})")),
                "missing link to {file}#{anchor}"
            );
            let target = std::fs::read_to_string(root.join(file)).unwrap();
            assert!(
                target.lines().any(|line| line == format!("## {heading}")),
                "missing heading in {file}: {heading}"
            );
        }
    }
}

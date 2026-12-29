//! v9 ticket 15: VibeConsole's commands and flags, read by clap. A command given wrongly answers
//! with its own line, as it always has; `help` in main.rs is the page of all of them.
use crate::config_command;
use clap::{Args, Parser, Subcommand};

#[derive(Parser, Debug)]
#[command(
    name = "vibeconsole",
    disable_help_flag = true,
    disable_help_subcommand = true,
    disable_version_flag = true,
    args_override_self = true
)]
pub struct Cli {
    /// v7.10 enhancement 18: writes the session's control events to a new file for the replay
    /// test (testdata/replay/). Empty: no file was named.
    #[arg(long, global = true, hide = true, num_args = 0..=1, default_missing_value = "")]
    pub record: Option<String>,
    /// v7.8 ticket 01: the emulated run's folder. Empty: none was named.
    #[arg(long, num_args = 0..=1, default_missing_value = "", allow_hyphen_values = true)]
    pub emulated: Option<String>,
    #[arg(long)]
    paused: bool,
    /// v9 ticket 188: opens the session on "What needs me?"; the login service's press runs it.
    #[arg(long)]
    needs_me: bool,
    #[arg(short, long)]
    pub help: bool,
    #[arg(short = 'V', short_alias = 'v', long, alias = "v")]
    pub version: bool,
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    Configure,
    List,
    Detect,
    Get,
    Run,
    FeedbackRead,
    Daemon(LegacyFlags),
    #[command(flatten)]
    Setup(Setup),
    SkillAdd(Words),
    AgentAdd(Words),
    AgentRename(Words),
    AgentRemove(Words),
    Config(Word),
    UinputAccess(Word),
    Describe,
    CompareModes,
    WhatWorks,
    NeedsMe,
    CatchUp {
        #[arg(long)]
        today: bool,
    },
    AgentEvent(Words),
    AgentStatus(Words),
    Statusline(Words),
    CodexProbe(Words),
    XboxDriver(Word),
    XboxDriverSwitch(Word),
    XboxLightRule(Word),
    XboxDriverHelper(Word),
    #[command(hide = true)]
    Help,
    #[command(hide = true)]
    Version,
    /// What VibeConsole starts itself, or a check does.
    #[command(hide = true)]
    EmulatedTool(Words),
    #[command(hide = true)]
    ListenProbe(Words),
    #[command(hide = true)]
    ListenProbeWindow(Words),
    #[command(hide = true)]
    Listen(Words),
}

/// The setup and login-service commands `runtime::command` runs.
#[derive(Subcommand, Debug)]
pub enum Setup {
    Install,
    InstallSkills,
    Uninstall,
    /// v7.8 ticket 08: `all`, its optional rows too.
    Doctor {
        #[arg(long)]
        all: bool,
    },
    StartupEnable(LegacyFlags),
    StartupStart,
    StartupStop,
    StartupStatus,
    StartupDisable,
}

/// Still accepted, and ignored with a line that says so.
#[derive(Args, Debug)]
pub struct LegacyFlags {
    #[arg(long)]
    feedback: bool,
    #[arg(long)]
    start_flow: bool,
}
impl LegacyFlags {
    pub fn any(&self) -> bool {
        self.feedback || self.start_flow
    }
}

/// Exactly one word; the command itself checks which.
#[derive(Args, Debug)]
pub struct Word {
    #[arg(allow_hyphen_values = true)]
    pub word: String,
}

/// The rest of the line as it was typed; the command reads it itself.
#[derive(Args, Debug)]
pub struct Words {
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    pub words: Vec<String>,
}

/// The first words an emulated run takes.
const EMULATED: [&str; 10] = [
    "--paused",
    "--needs-me",
    "configure",
    "list",
    "detect",
    "get",
    "run",
    "feedback-read",
    "what-works",
    "daemon",
];

/// Why nothing ran.
#[derive(Debug, PartialEq)]
pub enum Refused {
    /// The command's own line.
    Own(String),
    /// No such command: what was typed.
    Unknown(String),
}

impl Cli {
    pub fn read(args: &[String]) -> Result<Self, Refused> {
        let words = std::iter::once("vibeconsole").chain(args.iter().map(String::as_str));
        match Self::try_parse_from(words) {
            // These stand alone; only an emulated run may be paused.
            Ok(cli)
                if [
                    cli.command.is_some(),
                    cli.paused,
                    cli.needs_me,
                    cli.help,
                    cli.version,
                ]
                .iter()
                .filter(|given| **given)
                .count()
                    > 1
                    || (cli.help || cli.version) && cli.emulated.is_some() =>
            {
                Err(refused(args))
            }
            Ok(cli) => Ok(cli),
            Err(_) => Err(refused(args)),
        }
    }
    /// The word of a command that opens the session or reads the controller; None for the rest.
    pub fn session(&self) -> Option<&'static str> {
        Some(match self.command {
            None if self.paused => "--paused",
            None if self.needs_me => vibeconsole_core::actions::NEEDS_ME_PAGE,
            None => "session",
            Some(Command::Configure) => "configure",
            Some(Command::List) => "list",
            Some(Command::Detect) => "detect",
            Some(Command::Get) => "get",
            Some(Command::Run) => "run",
            Some(Command::FeedbackRead) => "feedback-read",
            Some(_) => return None,
        })
    }
    /// v9 ticket 195: the login service's own loop too. Nothing that sets up or changes the system.
    pub fn may_be_emulated(&self) -> bool {
        self.session().is_some()
            || matches!(self.command, Some(Command::WhatWorks | Command::Daemon(_)))
    }
}

/// What was typed, without the flags that may stand before a command.
pub fn after_flags(mut args: &[String]) -> &[String] {
    while let [flag, _, rest @ ..] = args
        && (flag == "--record" || flag == "--emulated")
    {
        args = rest;
    }
    args
}

/// An emulated run given `args` after its folder, which it doesn't take.
pub fn not_emulated(args: &[String]) -> String {
    format!(
        "Startup: --emulated runs only a session command, daemon or what-works, not '{}'",
        after_flags(args).join(" ")
    )
}

pub fn refused(args: &[String]) -> Refused {
    let emulated = args.iter().any(|a| a == "--emulated");
    let typed = args;
    let args = after_flags(args);
    let command = args.first().map_or("", String::as_str);
    if emulated && args.len() < typed.len() && !EMULATED.contains(&command) {
        return Refused::Own(not_emulated(typed));
    }
    // v7.9 ticket 280: no word, or more than one, gets the "choose …" the command's own check
    // gives a wrong word.
    let choose = |words: &str| Refused::Own(format!("{command}: choose {words}"));
    match command {
        "xbox-driver" => choose("xpad or xone"),
        "xbox-driver-switch" => choose("xpad or xone; nothing changed"),
        "xbox-light-rule" | "xbox-driver-helper" => choose("install or remove"),
        "uinput-access" => choose("install"),
        "config" => Refused::Own(format!("config: {}", config_command::CHOOSE)),
        "needs-me" => Refused::Own("needs-me takes no words".into()),
        "catch-up" => Refused::Own("catch-up flags: --today".into()),
        "daemon" => Refused::Own("daemon flags: --feedback, --start-flow".into()),
        name if <Setup as Subcommand>::has_subcommand(name) => {
            Refused::Own("flags: doctor --all; startup-enable --feedback, --start-flow".into())
        }
        _ => Refused::Unknown(args.join(" ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(line: &str) -> Result<Cli, Refused> {
        let args = line.split_whitespace().map(str::to_owned);
        Cli::read(&args.collect::<Vec<_>>())
    }

    /// v7.9 ticket 280 and v9 ticket 15: a command given wrongly says its own line and nothing
    /// runs; a word of the right number goes on to the command's own check.
    #[test]
    fn a_command_given_wrongly_says_its_own_line() {
        const FLAGS: &str = "flags: doctor --all; startup-enable --feedback, --start-flow";
        const DAEMON: &str = "daemon flags: --feedback, --start-flow";
        for (line, says) in [
            ("xbox-driver", "xbox-driver: choose xpad or xone"),
            ("xbox-driver xone now", "xbox-driver: choose xpad or xone"),
            (
                "xbox-driver-switch",
                "xbox-driver-switch: choose xpad or xone; nothing changed",
            ),
            (
                "xbox-light-rule a b",
                "xbox-light-rule: choose install or remove",
            ),
            (
                "xbox-driver-helper",
                "xbox-driver-helper: choose install or remove",
            ),
            ("uinput-access", "uinput-access: choose install"),
            ("config", "config: choose check or restore"),
            ("config check now", "config: choose check or restore"),
            ("--record f config", "config: choose check or restore"),
            ("daemon x", DAEMON),
            ("daemon --feedback --x", DAEMON),
            ("doctor --feedback", FLAGS),
            ("install x", FLAGS),
            ("startup-stop --feedback", FLAGS),
            (
                "--emulated d nope",
                "Startup: --emulated runs only a session command, daemon or what-works, not 'nope'",
            ),
            (
                "--emulated d doctor x",
                "Startup: --emulated runs only a session command, daemon or what-works, not 'doctor x'",
            ),
            (
                "--emulated d --help",
                "Startup: --emulated runs only a session command, daemon or what-works, not '--help'",
            ),
        ] {
            assert_eq!(read(line).unwrap_err(), Refused::Own(says.into()), "{line}");
        }
        for line in [
            "nope",
            "--nope",
            "list a",
            "--paused configure",
            "configure --paused",
            "--version x",
            "--version list",
            "--help doctor",
            "help me",
            "--paused --help",
            "--paused --needs-me",
            "-h -V",
        ] {
            assert_eq!(read(line).unwrap_err(), Refused::Unknown(line.into()));
        }
        let unknown = Refused::Unknown("configure x".into());
        assert_eq!(read("--emulated d configure x").unwrap_err(), unknown);
        for line in ["xbox-driver-switch xone", "xbox-driver --x", "config x"] {
            read(line).unwrap();
        }
    }

    #[test]
    fn flags_and_session_commands_are_read() {
        for (line, session) in [
            ("", Some("session")),
            ("--paused", Some("--paused")),
            (vibeconsole_core::actions::NEEDS_ME_PAGE, Some("--needs-me")),
            ("needs-me", None),
            ("configure", Some("configure")),
            ("feedback-read", Some("feedback-read")),
            ("--emulated d --paused", Some("--paused")),
            ("doctor --all", None),
            ("what-works", None),
            ("--emulated d what-works", None),
            ("daemon --feedback --feedback --start-flow", None),
        ] {
            assert_eq!(read(line).unwrap().session(), session, "{line}");
        }
        // v9 ticket 195: what an emulated run takes besides: the login service itself, no setup.
        for (word, takes) in [
            ("", true),
            ("list", true),
            ("what-works", true),
            ("daemon", true),
            ("install", false),
            ("uninstall", false),
            ("doctor", false),
            ("startup-enable", false),
            ("startup-start", false),
            ("startup-stop", false),
            ("startup-disable", false),
            ("needs-me", false),
            ("xbox-driver xone", false),
        ] {
            let cli = read(&format!("--emulated d {word}")).unwrap();
            assert_eq!(cli.may_be_emulated(), takes, "{word}");
        }
        for line in ["--record f list", "list --record f"] {
            let cli = read(line).unwrap();
            assert_eq!(cli.record.as_deref(), Some("f"));
            assert_eq!(cli.session(), Some("list"));
        }
        // No folder or file: refused by name later, never taken for a session.
        assert_eq!(read("--emulated").unwrap().emulated.as_deref(), Some(""));
        assert_eq!(
            read("--emulated -x").unwrap().emulated.as_deref(),
            Some("-x")
        );
        assert_eq!(read("--record").unwrap().record.as_deref(), Some(""));
        for line in ["-V", "-v", "--v", "--version"] {
            assert!(read(line).unwrap().version, "{line}");
        }
        assert!(read("-h").unwrap().help && read("--help").unwrap().help);
    }

    /// A stand-in program's own flags, VibeConsole's included, reach it as they were.
    #[test]
    fn the_rest_of_a_line_stays_as_typed() {
        let line = "emulated-tool /d prog --a -- -h --record b --version help";
        let Some(Command::EmulatedTool(Words { words })) = read(line).unwrap().command else {
            panic!("not the stand-in");
        };
        assert_eq!(words.join(" "), line.split_once(' ').unwrap().1);
        let Some(Command::AgentStatus(Words { words })) =
            read("agent-status - finished").unwrap().command
        else {
            panic!("not agent-status");
        };
        assert_eq!(words, ["-", "finished"]);
    }
}

//! v9 ticket 105: `vibeconsole agent-add`, `agent-rename` and `agent-remove`, for you and for an
//! agent you ask. They show the change; it is saved on a yes in a terminal, or with `--save`.

use crate::Result;
use std::path::Path;
use vibeconsole_core::agent_change::{self as change, Orca, Plan, Uses};
use vibeconsole_core::mappings::{self, Config};
use vibeconsole_core::status::{Me, OrcaSession};

const ADD: &str = "agent-add [--save] --bot <name> | --self [--name <agent>]";
const RENAME: &str = "agent-rename [--save] <agent> <new name>";
const REMOVE: &str = "agent-remove [--save] <agent> [--clear | --move-to <agent>]";

/// What a command reads outside the config, so that a test can say it.
struct Outside<'a> {
    orca: Orca<'a>,
    me: &'a dyn Fn(&Config) -> Me,
    live: &'a dyn Fn() -> Option<Vec<OrcaSession>>,
}
/// The change the words ask for, and whether they say to save it.
fn plan(
    command: &str,
    words: &[String],
    path: &Path,
    config: &Config,
    outside: &Outside,
) -> Result<(Plan, bool)> {
    let mut words = words.iter().map(String::as_str).collect::<Vec<_>>();
    let save = words.iter().position(|w| *w == "--save");
    if let Some(at) = save {
        words.remove(at);
    }
    let plan = match (command, &words[..]) {
        ("agent-add", ["--bot", bot]) => change::add_bot(config, bot, None, outside.orca),
        ("agent-add", ["--bot", bot, "--name", name] | ["--name", name, "--bot", bot]) => {
            change::add_bot(config, bot, Some(name), outside.orca)
        }
        ("agent-add", ["--self"]) => {
            change::add_self(config, &(outside.me)(config), None, outside.live)
        }
        ("agent-add", ["--self", "--name", name] | ["--name", name, "--self"]) => {
            change::add_self(config, &(outside.me)(config), Some(name), outside.live)
        }
        ("agent-rename", [from, to]) if !from.starts_with("--") => {
            change::rename(path, config, from, to, None)
        }
        ("agent-remove", [name]) if !name.starts_with("--") => {
            change::remove(path, config, name, None, None)
        }
        ("agent-remove", [name, "--clear"] | ["--clear", name]) => {
            change::remove(path, config, name, Some(&Uses::Clear), None)
        }
        ("agent-remove", [name, "--move-to", to] | ["--move-to", to, name]) => {
            change::remove(path, config, name, Some(&Uses::MoveTo((*to).into())), None)
        }
        ("agent-add", _) => Err(format!("validation: vibeconsole {ADD}").into()),
        ("agent-rename", _) => Err(format!("validation: vibeconsole {RENAME}").into()),
        _ => Err(format!("validation: vibeconsole {REMOVE}").into()),
    }?;
    Ok((plan, save.is_some()))
}
/// `yes` asks the user in their terminal; None: there is none.
fn run(
    command: &str,
    words: &[String],
    path: &Path,
    outside: &Outside,
    yes: impl FnOnce(&str) -> Result<Option<bool>>,
) -> Result<String> {
    let config = mappings::load_config(path)?;
    let (plan, save) = plan(command, words, path, &config, outside)?;
    if !save {
        match yes(&plan.says)? {
            Some(true) => {}
            Some(false) => return Ok("Nothing saved.".into()),
            None => {
                return Ok(format!(
                    "{}\n\nNothing saved yet. To save it, run the same command with --save.",
                    plan.says
                ));
            }
        }
    }
    let warned = plan.save(|next| vibeconsole_core::config::save_beside_a_session(path, next))?;
    let warned = warned.map_or(String::new(), |warned| format!("\n{warned}"));
    Ok(format!(
        "{}\n\nSaved. A running VibeConsole takes it in by itself, once no menu is open and no key is held.{warned}",
        plan.says
    ))
}
pub fn command(command: &str, words: &[String]) -> Result<()> {
    use std::io::{IsTerminal, Write};
    use vibeconsole_core::session::agents::{ORCA_ASKED, orca_json_within, orca_live};
    let outside = Outside {
        orca: &|args| orca_json_within(ORCA_ASKED, args),
        me: &Me::find,
        live: &orca_live,
    };
    let done = run(
        command,
        words,
        &mappings::config_path()?,
        &outside,
        |says| {
            if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
                return Ok(None);
            }
            print!("{says}\n\nSave it? [y/N] ");
            std::io::stdout().flush()?;
            let mut answer = String::new();
            std::io::stdin().read_line(&mut answer)?;
            let answer = answer.trim().to_ascii_lowercase();
            Ok(Some(matches!(answer.as_str(), "y" | "yes")))
        },
    )?;
    println!("{done}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use vibeconsole_core::config::{only_agents_changed, reload};

    /// Runs a command against a temp config and Orca's recorded replies.
    fn ask(path: &Path, line: &[&str], me: &Me, yes: Option<bool>) -> Result<String> {
        let text = include_str!("../testdata/orca-bots.json");
        let said: serde_json::Value = serde_json::from_str(text).unwrap();
        let outside = Outside {
            orca: &|args| Some(said[if args[0] == "bot" { "list" } else { "ps" }].to_string()),
            me: &|_| me.clone(),
            live: &|| vibeconsole_core::status::orca_live_sessions(&said["ps"].to_string()),
        };
        let words = line[1..].iter().map(|w| (*w).to_owned());
        let words = words.collect::<Vec<_>>();
        run(line[0], &words, path, &outside, |_| Ok(yes))
    }
    fn folder(name: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("vibeconsole-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mappings.tsv");
        let config = Config {
            agents: vec![],
            ..Config::default()
        };
        mappings::save_config(&path, &config).unwrap();
        (dir, path)
    }
    /// Box 1.
    #[test]
    fn each_addition_gives_its_own_result() {
        let (dir, path) = folder("agent-add");
        let nobody = Me::default();
        let agents = || mappings::load_config(&path).unwrap().agents;
        let bug = ["agent-add", "--bot", "bug investigation"];
        let shown = ask(&path, &bug, &nobody, None).unwrap();
        assert!(shown.contains("Add agent Bug-investigation: Orca's bot Bug investigation"));
        assert!(
            shown.contains("octave light is +1") && shown.contains("Nothing saved yet"),
            "{shown}"
        );
        assert_eq!(
            ask(&path, &bug, &nobody, Some(false)).unwrap(),
            "Nothing saved."
        );
        assert!(agents().is_empty());
        let saved = ask(&path, &[&bug[..], &["--save"]].concat(), &nobody, None).unwrap();
        assert!(saved.contains("\nSaved."), "{saved}");
        assert_eq!(agents()[0].session.as_deref(), Some("b-working"));

        let me = Me {
            agent: None,
            kind: "claude",
            pane: Some("tab:leaf".into()),
        };
        let orca = std::fs::read_to_string("testdata/orca-bots.json").unwrap();
        assert!(orca.contains("tab:leaf") && !orca.contains(r#""orcaSessionId": "0""#));
        for (line, me, says) in [
            (&bug[..], &nobody, "already agent Bug-investigation"),
            (
                &["agent-add", "--bot", "Nobody"],
                &nobody,
                "Orca has no bot Nobody; it has: Quiet one",
            ),
            (
                &["agent-add", "--self"],
                &nobody,
                "can't be told for certain",
            ),
            (
                &["agent-add", "--self"],
                &me,
                "Orca gives this session no ID",
            ),
            (&["agent-add"], &nobody, "vibeconsole agent-add [--save]"),
            (
                &["agent-rename", "a"],
                &nobody,
                "vibeconsole agent-rename [--save]",
            ),
            (
                &["agent-remove", "--clear"],
                &nobody,
                "vibeconsole agent-remove [--save]",
            ),
        ] {
            let error = ask(&path, line, me, Some(true)).unwrap_err().to_string();
            assert!(error.contains(says), "{says}: {error}");
        }
        assert_eq!(agents().len(), 1);

        // Every light taken: it says which it shares.
        let mut config = mappings::load_config(&path).unwrap();
        for (i, octave) in [-1, 2, -2, 3, -3, 4, -4].into_iter().enumerate() {
            let name = format!("a{i}");
            let mut agent = mappings::Agent::new(&name, "claude", &name).unwrap();
            agent.octave = octave;
            config.agents.push(agent);
        }
        mappings::save_config(&path, &config).unwrap();
        let line = ["agent-add", "--bot", "Quiet one", "--name", "quiet"];
        let said = ask(&path, &line, &nobody, Some(true)).unwrap();
        assert!(
            said.contains("No octave light is free: it shares +1 with Bug-investigation."),
            "{said}"
        );
        assert_eq!(agents().last().unwrap().name, "quiet");
        std::fs::remove_dir_all(dir).unwrap();
    }
    /// Box 2's rule: a session takes in these changes only, never another one beside them.
    #[test]
    fn a_session_takes_in_only_what_the_commands_changed() {
        let (dir, path) = folder("agent-beside");
        let read = || {
            let files = ["mappings.json", "agents.json"];
            files.map(|f| (dir.join(f), std::fs::read(dir.join(f)).unwrap()))
        };
        let write = |files: &[(std::path::PathBuf, Vec<u8>)]| {
            (files.iter()).for_each(|(file, text)| std::fs::write(file, text).unwrap());
        };
        let before = read();
        let bot = |name| {
            ask(
                &path,
                &["agent-add", "--save", "--bot", name],
                &Me::default(),
                None,
            )
        };
        bot("Quiet one").unwrap();
        bot("Night watch").unwrap();
        assert!(!only_agents_changed(&path), "who saved it knows it");
        let after = read();
        // As the session, which knows the files from before both.
        write(&before);
        reload(&path).unwrap();
        assert!(!only_agents_changed(&path), "nothing changed on disk");
        write(&after);
        assert!(only_agents_changed(&path));
        // Someone else's change on top waits for Reload.
        let mut theirs = after.clone();
        theirs[0].1.push(b'\n');
        write(&theirs);
        assert!(!only_agents_changed(&path));
        // And so does one the session never saw before the command's.
        write(&after);
        let mut other = before.clone();
        other[0].1.push(b'\n');
        write(&other);
        reload(&path).unwrap();
        write(&after);
        assert!(!only_agents_changed(&path));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

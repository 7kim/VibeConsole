//! v9 ticket 11: `vibeconsole config check` (only reads) and `config restore`.
use crate::Result;
use std::path::Path;
use vibeconsole_core::{config, mappings};

pub const CHOOSE: &str = "choose check or restore";

pub fn command(word: &str) -> Result<()> {
    match word {
        "check" => {
            let path = &mappings::config_file()?;
            let (lines, read) = config::check(path)?;
            println!("Configuration: {}", path.with_file_name("").display());
            for line in lines {
                println!("{line}");
            }
            println!("Nothing was changed.");
            match read {
                true => Ok(()),
                false => Err("validation: config check found a file it can't read".into()),
            }
        }
        "restore" => {
            // Refused while VibeConsole runs: it holds this lock.
            let _owner = crate::runtime::Owner::acquire("config restore")?;
            println!("{}", restore(&mappings::config_path()?, &mut ask)?);
            Ok(())
        }
        _ => Err(format!("config: {CHOOSE}").into()),
    }
}
/// What a session says once, as it starts, when the config has warnings (enhancement 25).
pub fn start_notice(config: &mappings::Config, path: &Path) -> Option<String> {
    let prompts = vibeconsole_core::actions::prompts_dir_for(path).ok()?;
    let warnings = config.warnings(&prompts);
    let (first, rest) = warnings.split_first()?;
    Some(match rest.len() {
        0 => format!("Config: {first}"),
        n => format!("Config: {first} (+{n} more: vibeconsole config check)"),
    })
}
fn ask(question: &str) -> Result<String> {
    use std::io::{IsTerminal, Write};
    if !std::io::stdin().is_terminal() {
        return Err("config restore: run it in a terminal; it asks first. Nothing changed".into());
    }
    print!("{question}");
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    Ok(answer)
}
fn restore(path: &Path, ask: &mut dyn FnMut(&str) -> Result<String>) -> Result<String> {
    let copy = config::upgrade_copy(path)?;
    let answer = ask(&format!(
        "Put back the config files from before the last upgrade ({})?\nWhat you changed since then goes too; today's files are copied into the history folder first.\nType yes to go on: ",
        copy.display()
    ))?;
    if answer.trim() != "yes" {
        return Ok("Nothing changed.".into());
    }
    let aside = config::restore_copy(path)?;
    let missing = vibeconsole_core::actions::prompts_dir_for(path)
        .and_then(|prompts| Ok(mappings::read_config(path)?.prompt_warnings(&prompts)));
    Ok(format!(
        "Restored. The files it replaced are in {}.\nThis VibeConsole upgrades the restored files again at its next save; to stay on them, install the earlier version first.{}",
        aside.display(),
        missing_prompts(missing)
    ))
}
/// v9 ticket 138: a prompt renamed since the upgrade keeps its new file name, so what the
/// restored files assign can have none. Only said; the files are back either way.
fn missing_prompts(warnings: Result<Vec<String>>) -> String {
    match warnings {
        Ok(warnings) => (warnings.iter())
            .map(|w| format!("\nWarning: {w}"))
            .collect(),
        Err(e) => format!("\nWhich prompts have no file couldn't be checked: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vibeconsole_core::mappings::Config;

    /// It asks first, any answer but yes changes nothing, and yes brings the old files back.
    #[test]
    fn config_restore_asks_and_brings_the_old_files_back() {
        let dir = std::env::temp_dir().join(format!("vibeconsole-restore-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mappings.tsv");
        let error = restore(&path, &mut |_| panic!("no copy: nothing to ask")).unwrap_err();
        assert!(error.to_string().contains("no copy"), "{error}");
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/config");
        for (file, version) in [("mappings", 24), ("devices", 14)] {
            let from = fixtures.join(format!("{file}-v{version}.json"));
            std::fs::copy(from, dir.join(format!("{file}.json"))).unwrap();
        }
        let read = |file: &str| std::fs::read_to_string(dir.join(file)).unwrap();
        let old = [read("mappings.json"), read("devices.json")];
        let mut config: Config = mappings::load_config(&path).unwrap();
        config.xbox_names[0] = "Changed".into();
        mappings::save_config(&path, &config).unwrap();
        let new = read("mappings.json");
        assert_ne!(new, old[0]);
        for answer in ["", "y\n", "no\n"] {
            let said = restore(&path, &mut |_| Ok(answer.into())).unwrap();
            assert_eq!(said, "Nothing changed.");
            assert_eq!(read("mappings.json"), new);
        }
        let mut asked = String::new();
        let said = restore(&path, &mut |question| {
            asked = question.into();
            Ok("yes\n".into())
        });
        assert!(asked.contains("before-upgrade-"), "{asked}");
        assert!(said.unwrap().contains("before-restore-"));
        assert_eq!([read("mappings.json"), read("devices.json")], old);
        assert!(!dir.join("agents.json").exists(), "it wasn't there then");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// v9 ticket 138: a restored control, profile or sequence whose prompt was renamed since is
    /// named, in `config check`'s words, and the prompts folder stays as it is.
    #[test]
    fn config_restore_names_what_uses_a_prompt_with_no_file() {
        let dir = std::env::temp_dir().join(format!("vibeconsole-gone-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("prompts")).unwrap();
        let path = dir.join("mappings.tsv");
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/config");
        let old = std::fs::read_to_string(fixture.join("mappings-v24.json")).unwrap();
        let action = "password:login:enter";
        assert!(old.contains(action));
        let old = old.replace(action, "prompt:review:claude:paste");
        std::fs::write(dir.join("mappings.json"), old).unwrap();
        let prompt = |name: &str| dir.join("prompts").join(name);
        std::fs::write(prompt("review"), "Review it.").unwrap();
        let config: Config = mappings::load_config(&path).unwrap();
        mappings::save_config(&path, &config).unwrap();

        let restored = || restore(&path, &mut |_| Ok("yes\n".into())).unwrap();
        let said = restored();
        assert!(
            said.ends_with("install the earlier version first."),
            "{said}"
        );

        std::fs::rename(prompt("review"), prompt("review2")).unwrap();
        let said = restored();
        let warnings: Vec<_> = said.lines().skip(2).collect();
        let (checked, _) = config::check(&path).unwrap();
        assert_eq!(warnings.len(), 1, "{said}");
        assert!(warnings[0].contains("prompt review has no file"), "{said}");
        assert!(
            warnings[0].ends_with("used by Program 1 Bank A Pad 8"),
            "{said}"
        );
        assert!(
            checked.iter().any(|line| line == warnings[0]),
            "{checked:?}"
        );
        let kept: Vec<_> = (std::fs::read_dir(dir.join("prompts")).unwrap())
            .map(|f| f.unwrap().file_name())
            .collect();
        assert_eq!(kept, ["review2"]);
        assert_eq!(
            std::fs::read_to_string(prompt("review2")).unwrap(),
            "Review it."
        );
        std::fs::remove_dir_all(dir).unwrap();

        let said = missing_prompts(Err("loading: no".into()));
        assert!(said.contains("couldn't be checked: loading: no"), "{said}");
    }

    /// A session says the first warning as it starts, with how many more there are; a config
    /// without one says nothing.
    #[test]
    fn a_start_says_the_configs_warnings_once_in_one_line() {
        use vibeconsole_core::{Control, mappings::Mapping};
        let path = std::env::temp_dir().join("vibeconsole-no-such-folder/mappings.tsv");
        let pad = |id, keys| Mapping::new(Control::from_note(10, id).unwrap(), keys, "tap");
        let mut config = Config {
            mappings: vec![pad(36, "F5").unwrap(), pad(37, "F6").unwrap()],
            ..Config::default()
        };
        assert_eq!(start_notice(&config, &path), None);
        config.mappings.push(pad(38, "F5").unwrap());
        let said = start_notice(&config, &path).unwrap();
        assert!(
            said.starts_with("Config: Program 1: Bank A Pad 1 and Bank A Pad 3"),
            "{said}"
        );
        assert!(!said.contains("more"), "{said}");
        config.mappings.push(pad(39, "F6").unwrap());
        let said = start_notice(&config, &path).unwrap();
        assert!(
            said.ends_with("(+1 more: vibeconsole config check)"),
            "{said}"
        );
    }
}

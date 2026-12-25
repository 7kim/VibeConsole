//! v9 ticket 27: a value from varlock (https://varlock.dev, checked against 1.26.0), which reads
//! encrypted `.env` files, Vault, Proton Pass and Bitwarden. It is asked for at the press and
//! comes back on varlock's output: never an argument, a file or a log line. Nothing varlock
//! prints is repeated in an error, since its messages can quote a value.
use crate::passwords::Secret;
use crate::{Result, Stage};
use serde_json::Value as Json;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

const STAGE: Stage = Stage::Varlock;
/// Shorter than the 20 s a press waits for its password, so the reason given is this one.
const LIMIT: Duration = Duration::from_secs(15);
/// What varlock's Linux helper calls a key that the TPM or the desktop's keyring guards. Any
/// other word, or none, counts as unprotected.
const PROTECTED: [&str; 3] = ["tpm2", "secret-service", "secret-service-tpm2"];

type Run = dyn Fn(&[String], &dyn Fn() -> bool) -> Result<Vec<u8>> + Send + Sync;
/// How varlock is reached: its own folder (where its key files are) and its command.
#[derive(Clone)]
pub struct Varlock {
    own: Option<PathBuf>,
    run: Arc<Run>,
}

/// An item's name: a variable's, so never one of varlock's filter patterns.
pub fn valid_item(name: &str) -> bool {
    let first = |c: char| c.is_ascii_alphabetic() || c == '_';
    name.len() <= 128
        && name.starts_with(first)
        && name.chars().all(|c| first(c) || c.is_ascii_digit())
}
pub fn valid_folder(folder: &str) -> bool {
    Path::new(folder).is_absolute() && !folder.contains(char::is_control)
}

/// varlock's own folder, found as it finds it (`getUserVarlockDir`).
fn own_folder() -> Option<PathBuf> {
    let set = |name| std::env::var_os(name).filter(|v| !v.is_empty());
    if let Some(config) = set("XDG_CONFIG_HOME") {
        return Some(PathBuf::from(config).join("varlock"));
    }
    let home = PathBuf::from(set("HOME")?);
    let legacy = home.join(".varlock");
    Some(match legacy.exists() {
        true => legacy,
        false => home.join(".config/varlock"),
    })
}
/// Whether varlock is on PATH or in its own folder.
pub fn installed() -> bool {
    crate::installed("varlock").is_some()
        || own_folder().is_some_and(|own| own.join("bin/varlock").is_file())
}
fn call(own: Option<&Path>, args: &[String], cancelled: &dyn Fn() -> bool) -> Result<Vec<u8>> {
    // Its own installer puts it in a folder that isn't on PATH, least of all the login service's.
    let on_path =
        crate::mappings::executable_on_path(&std::env::var("PATH").unwrap_or_default(), "varlock");
    let installed = own.map(|own| own.join("bin/varlock"));
    let mut command = match installed {
        Some(file) if !on_path && file.is_file() => crate::program(file),
        _ => crate::program("varlock"),
    };
    command.env("VARLOCK_TELEMETRY_DISABLED", "1");
    crate::actions::dispatch_bytes(command, args, &cancelled, 1 << 20, LIMIT)
}

impl Varlock {
    pub fn new(
        own: Option<PathBuf>,
        run: impl Fn(&[String], &dyn Fn() -> bool) -> Result<Vec<u8>> + Send + Sync + 'static,
    ) -> Self {
        let run = Arc::new(run);
        Self { own, run }
    }
    /// The user's own; the tests never reach it.
    pub fn system() -> Self {
        if cfg!(any(test, feature = "fakes")) {
            return Self::new(None, |_, _| {
                Err(std::io::Error::from(std::io::ErrorKind::NotFound).into())
            });
        }
        let own = own_folder();
        Self::new(own.clone(), move |args, cancelled| {
            call(own.as_deref(), args, cancelled)
        })
    }
    /// Refuses while a key of varlock's lies on the disk unprotected: any program that reads
    /// the user's files could then open everything it encrypts.
    fn keys_protected(&self) -> Result<()> {
        let own = (self.own.as_ref()).ok_or_else(|| refused("HOME isn't set"))?;
        let folder = own.join("local-encrypt/keys");
        let unread = |e| format!("{STAGE}: {} can't be checked: {e}", folder.display());
        let files = match std::fs::read_dir(&folder) {
            Ok(files) => files,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(unread(e).into()),
        };
        for file in files {
            let file = file.map_err(unread)?.path();
            if file.extension().is_none_or(|e| e != "json") {
                continue;
            }
            let text = std::fs::read(&file).map_err(unread)?;
            let key = serde_json::from_slice::<Json>(&text).unwrap_or_default();
            let word = key["protection"].as_str().unwrap_or_default();
            if key.get("privateKey").is_some() || !PROTECTED.contains(&word) {
                return Err(format!(
                    "{STAGE}: refused: its key {} isn't protected by a TPM or your desktop's keyring, so any program can read it; see varlock's guide, Local encryption",
                    file.display()
                )
                .into());
            }
        }
        Ok(())
    }
    /// The item's text, and whether varlock calls it a secret (also when it doesn't say).
    fn value(
        &self,
        folder: Option<&str>,
        item: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<(String, bool)> {
        let folder = folder
            .ok_or_else(|| refused("no folder is set; set it in 8 System › Saved passwords"))?;
        if !valid_item(item) {
            return Err(refused("an item's name is letters, digits and _"));
        }
        if !Path::new(folder).is_dir() {
            return Err(refused(&format!("its folder {folder} is missing")));
        }
        self.keys_protected()?;
        let end = if folder.ends_with('/') { "" } else { "/" }; // a folder, for varlock
        let args = ["load", "--format", "json-full", "--compact", "--filter"];
        let mut args = crate::actions::strings(&args);
        args.extend([item.into(), "--path".into(), format!("{folder}{end}")]);
        let answer = (self.run)(&args, cancelled);
        // Without its helper varlock makes an unprotected key itself, on first use.
        self.keys_protected()?;
        let answer = answer.map_err(|e| failed(&*e, folder, item))?;
        let answer = serde_json::from_slice::<Json>(&answer)
            .map_err(|_| refused("its answer can't be read; VibeConsole knows varlock 1.26"))?;
        let entry = (answer["config"].get(item))
            .ok_or_else(|| refused(&format!("{item} isn't in {folder}")))?;
        let text = match &entry["value"] {
            Json::String(text) => text.clone(),
            Json::Null => String::new(),
            other => other.to_string(),
        };
        if text.is_empty() {
            return Err(refused(&format!("{item} is empty")));
        }
        Ok((text, entry["isSensitive"] != Json::Bool(false)))
    }
    /// A password, for typing only.
    pub fn password(&self, folder: Option<&str>, item: &str) -> Result<Secret> {
        self.value(folder, item, &|| false)
            .map(|(text, _)| Secret::new(text))
    }
    /// Text for a prompt. Prompts reach agents, so a secret is refused: what varlock calls one,
    /// and every item that is one of the saved passwords.
    pub fn prompt_text(
        &self,
        config: &crate::mappings::Config,
        item: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<String> {
        if (config.passwords.iter()).any(|p| p.varlock.as_deref() == Some(item)) {
            return Err(refused(&format!(
                "{item} is a saved password, and a secret is never put in a prompt"
            )));
        }
        match self.value(config.varlock_dir.as_deref(), item, cancelled)? {
            (_, true) => Err(refused(&format!(
                "{item} is a secret, and a secret is never put in a prompt (varlock says so unless it is marked @sensitive=false)"
            ))),
            (text, false) => Ok(text),
        }
    }
}
/// Every error here: the stage, then VibeConsole's own words.
fn refused(why: &str) -> Box<dyn std::error::Error> {
    format!("{STAGE}: {why}").into()
}
/// Why varlock gave nothing, in VibeConsole's words only.
fn failed(
    error: &(dyn std::error::Error + 'static),
    folder: &str,
    item: &str,
) -> Box<dyn std::error::Error> {
    if (error.downcast_ref::<std::io::Error>())
        .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    {
        return refused(
            "it isn't installed, or not where VibeConsole (or its login service) looks: PATH",
        );
    }
    // The item's and the folder's own names say nothing about why (`LOGIN_PW`).
    let said = (error.to_string().replace(item, "").replace(folder, ""))
        .to_lowercase()
        .replace("varlock", "");
    if said.ends_with("dispatch timed out") {
        let s = LIMIT.as_secs();
        return refused(&format!(
            "no answer in {s} s; its source may be locked or slow"
        ));
    }
    let locked = [
        "locked",
        "unlock",
        "log in",
        "logged in",
        "authenti",
        "dismissed",
        "cancelled",
        "expired",
    ];
    if locked.iter().any(|word| said.contains(word)) {
        return refused(&format!(
            "{item}'s source is locked or needs a login; run `varlock load --path {folder}/` in a terminal once, then press again"
        ));
    }
    refused(&format!(
        "it couldn't give {item}; `varlock load --path {folder}/` in a terminal says why"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    const SECRET: &str = "Test7pass!";
    fn folder(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("vibeconsole-varlock-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("local-encrypt/keys")).unwrap();
        dir
    }
    /// As varlock 1.26.0 printed it (the parts that aren't read cut out).
    fn answer(value: &str) -> Vec<u8> {
        format!(r#"{{"blobFormatVersion":1,"varlockVersion":"1.26.0","config":{value},"overrideKeys":[]}}"#).into()
    }
    fn prompt(varlock: &Varlock, folder: Option<&str>, item: &str) -> Result<String> {
        let config = crate::mappings::Config {
            varlock_dir: folder.map(str::to_owned),
            ..Default::default()
        };
        varlock.prompt_text(&config, item, &|| false)
    }
    fn says(dir: &Path, run: impl Fn() -> Result<Vec<u8>> + Send + Sync + 'static) -> String {
        let varlock = Varlock::new(Some(dir.into()), move |_, _| run());
        let folder = dir.to_str();
        let password = varlock
            .password(folder, "LOGIN_PW")
            .unwrap_err()
            .to_string();
        assert_eq!(
            prompt(&varlock, folder, "LOGIN_PW")
                .unwrap_err()
                .to_string(),
            password
        );
        assert!(password.starts_with("varlock: "), "{password}");
        assert!(!password.contains(SECRET), "{password}");
        password
    }

    #[test]
    fn an_item_is_asked_for_by_name_and_only_a_public_one_goes_into_a_prompt() {
        let dir = folder("item");
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = asked.clone();
        let varlock = Varlock::new(Some(dir.clone()), move |args, _| {
            log.lock().unwrap().push(args.join(" "));
            Ok(answer(match args[5].as_str() {
                "LOGIN_PW" => r#"{"LOGIN_PW":{"value":"Test7pass!","isSensitive":true}}"#,
                "TEAM" => r#"{"TEAM":{"value":"Blue \"team\"","isSensitive":false}}"#,
                "PORT" => r#"{"PORT":{"value":42,"isSensitive":false}}"#,
                "UNSAID" => r#"{"UNSAID":{"value":"Test7pass!"}}"#,
                "EMPTY" => r#"{"EMPTY":{"isSensitive":false}}"#,
                _ => "{}",
            }))
        });
        let at = dir.to_str();
        assert!(varlock.password(at, "LOGIN_PW").unwrap() == Secret::new(SECRET.into()));
        assert_eq!(prompt(&varlock, at, "TEAM").unwrap(), "Blue \"team\"");
        assert_eq!(prompt(&varlock, at, "PORT").unwrap(), "42");
        for (item, why) in [
            ("LOGIN_PW", "never put in a prompt"),
            ("UNSAID", "never put in a prompt"),
            ("EMPTY", "EMPTY is empty"),
            ("GONE", "GONE isn't in"),
        ] {
            let error = prompt(&varlock, at, item).unwrap_err().to_string();
            assert!(error.contains(why) && !error.contains(SECRET), "{error}");
        }
        let calls = asked.lock().unwrap().len();
        // A saved password stays out of prompts whatever its mark.
        let config = crate::mappings::Config {
            varlock_dir: at.map(str::to_owned),
            passwords: vec![crate::passwords::SavedPassword {
                name: "login".into(),
                apps: vec!["a.desktop".into()],
                varlock: Some("TEAM".into()),
            }],
            ..Default::default()
        };
        let error = varlock.prompt_text(&config, "TEAM", &|| false).unwrap_err();
        assert!(error.to_string().contains("is a saved password"), "{error}");
        for item in ["", "*", "@sensitive", "A,B", "!A", "1A", "--help"] {
            assert!(varlock.password(at, item).is_err(), "{item}");
        }
        assert!(varlock.password(None, "TEAM").is_err());
        assert!(varlock.password(Some("/nonexistent/x"), "TEAM").is_err());
        let asked = asked.lock().unwrap();
        assert_eq!(asked.len(), calls, "refused before varlock is started");
        assert_eq!(
            asked[0],
            format!(
                "load --format json-full --compact --filter LOGIN_PW --path {}/",
                dir.display()
            )
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn locked_missing_and_slow_say_so_without_varlocks_own_words() {
        let dir = folder("fails");
        let not_found = || Err(std::io::Error::from(std::io::ErrorKind::NotFound).into());
        assert!(says(&dir, not_found).contains("isn't installed"));
        assert!(
            says(&dir, || Err("varlock dispatch timed out".into())).contains("no answer in 15 s")
        );
        // The words of its Linux helper, its Bitwarden plugin's guide and `bw`.
        for locked in [
            "SS Error: object locked",
            "Cannot unlock without an interactive terminal",
            "You are not logged in.",
        ] {
            let said = says(&dir, move || {
                Err(format!("varlock: exit status: 1: ⛔ LOGIN_PW* 🚨 {locked} {SECRET}").into())
            });
            assert!(said.contains("is locked or needs a login"), "{said}");
        }
        let said = says(&dir, || {
            Err(format!("varlock: exit status: 1: ⛔ LOGIN_PW* 🔐 🚨 {SECRET} is no number").into())
        });
        assert!(said.contains("couldn't give LOGIN_PW"), "{said}");
        assert!(says(&dir, || Ok(SECRET.into())).contains("can't be read"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Key files as varlock 1.26.0 writes them (`file-backend.ts`) and as its helper does.
    #[test]
    fn an_unprotected_key_is_refused_before_and_after_varlock_runs() {
        let dir = folder("keys");
        let key = dir.join("local-encrypt/keys/varlock-default.json");
        let good = || {
            Ok(answer(
                r#"{"LOGIN_PW":{"value":"Test7pass!","isSensitive":true}}"#,
            ))
        };
        let ran = Arc::new(Mutex::new(0));
        let count = ran.clone();
        let varlock = Varlock::new(Some(dir.clone()), move |_, _| {
            *count.lock().unwrap() += 1;
            good()
        });
        for open in [
            r#"{"keyId":"varlock-default","publicKey":"a","privateKey":"b","createdAt":"c"}"#,
            r#"{"keyId":"k","protectedPrivateKey":"b","protection":"none"}"#,
            r#"{"keyId":"k","protectedPrivateKey":"b"}"#,
            r#"{"keyId":"k","privateKey":"b","protection":"tpm2"}"#,
            "not json",
        ] {
            std::fs::write(&key, open).unwrap();
            let error = varlock.password(dir.to_str(), "LOGIN_PW").unwrap_err();
            assert!(
                error.to_string().contains("isn't protected"),
                "{open}: {error}"
            );
        }
        assert_eq!(*ran.lock().unwrap(), 0, "varlock was never started");
        for word in PROTECTED {
            let text =
                format!(r#"{{"keyId":"k","protectedPrivateKey":"b","protection":"{word}"}}"#);
            std::fs::write(&key, text).unwrap();
            varlock.password(dir.to_str(), "LOGIN_PW").unwrap();
        }
        std::fs::remove_file(&key).unwrap();
        let made = key.clone();
        let said = says(&dir, move || {
            std::fs::write(&made, r#"{"privateKey":"b"}"#).unwrap();
            good()
        });
        assert!(said.contains("isn't protected"), "{said}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The real varlock, for whoever changes this module: a plain, a wrong and an encrypted item.
    /// Run it with a HOME of its own (varlock writes a key there) and varlock on PATH:
    /// `HOME=<empty folder> cargo test -p vibeconsole-core real_varlock -- --ignored`
    #[test]
    #[ignore = "needs varlock, and a HOME of its own"]
    fn real_varlock_gives_and_refuses_as_the_tests_above_say() {
        let own = own_folder().unwrap();
        assert!(!own.join("local-encrypt").exists(), "a HOME of its own");
        let dir = folder("real");
        let schema = "# @defaultSensitive=true\n# ---\nLOGIN_PW=Test7pass!\n# @sensitive=false\nTEAM=\"Blue team\"\n# @type=url\nBAD=Test7pass!\nENC=varlock(\"local:abcd\")\n";
        std::fs::write(dir.join(".env.schema"), schema).unwrap();
        let at = own.clone();
        let varlock = Varlock::new(Some(own), move |args, no| call(Some(&at), args, no));
        let at = dir.to_str();
        assert!(varlock.password(at, "LOGIN_PW").unwrap() == Secret::new(SECRET.into()));
        assert_eq!(prompt(&varlock, at, "TEAM").unwrap(), "Blue team");
        for (item, why) in [
            ("GONE", "GONE isn't in"),
            ("BAD", "couldn't give BAD"),
            ("ENC", "isn't protected"), // it had just made that key
            ("LOGIN_PW", "isn't protected"),
        ] {
            let error = varlock.password(at, item).unwrap_err().to_string();
            assert!(
                error.contains(why) && !error.contains(SECRET),
                "{item}: {error}"
            );
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}

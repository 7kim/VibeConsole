//! wispr-flow ticket 01: why `/dev/uinput`, which VibeConsole's keyboard needs, can't be
//! opened, and the repair that lasts across reboots. Two things can be missing, and are told
//! apart: the kernel module, and the signed-in user's access to its device.
//!
//! The repair writes at most two files, the same two VibeConsole's packages ship, and only
//! what no other file already does. An administrator's setting is named and kept.

use crate::Result;
use std::path::{Path, PathBuf};

const DEVICE: &str = "dev/uinput";
/// The module's device, there once it is loaded (or built in).
const CLASS: &str = "sys/class/misc/uinput";
const BOOT_FILE: &str = "etc/modules-load.d/vibeconsole-uinput.conf";
const BOOT: &str = include_str!("../../../../packaging/debian/vibeconsole-uinput.conf");
const RULE_FILE: &str = "etc/udev/rules.d/70-vibeconsole-uinput.rules";
const RULE: &str = include_str!("../../../../packaging/debian/70-vibeconsole-uinput.rules");

/// What was found when `/dev/uinput` doesn't open for this account.
#[derive(Clone, Debug, PartialEq)]
pub struct Access {
    loaded: bool,
    /// Part of the kernel: there is no module to load.
    builtin: bool,
    /// The file that already loads the module at boot.
    boot: Option<PathBuf>,
    /// The udev rule that already decides who has access: the signed-in user, or, while the
    /// module isn't loaded and so can't be tried, whoever an administrator's rule says.
    rule: Option<PathBuf>,
    /// An administrator's file that decides this; the repair won't change or override it.
    pub kept: Option<PathBuf>,
}

/// `None` when this account can read and write `root`'s `/dev/uinput`, else why not.
pub fn check(root: &Path) -> Option<Access> {
    use std::os::unix::fs::OpenOptionsExt;
    // Before the open: opening the device can itself load the module.
    let found = diagnose(root);
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(root.join(DEVICE))
        .is_err()
        .then_some(found)
}

/// The `.extension` files systemd, udev and modprobe read from `folder`, by name: one in
/// /etc replaces its namesake in /run, /usr/local/lib and /usr/lib (modules-load.d(5), udev(7)).
fn config(root: &Path, folder: &str, extension: &str) -> Vec<(PathBuf, String)> {
    let mut found = std::collections::BTreeMap::new();
    for base in ["etc", "run", "usr/local/lib", "usr/lib"] {
        let entries = std::fs::read_dir(root.join(base).join(folder));
        for entry in entries.into_iter().flatten().flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|e| e == extension) {
                (found.entry(entry.file_name()))
                    .or_insert_with(|| (path.clone(), std::fs::read_to_string(&path)));
            }
        }
    }
    (found.into_values())
        .map(|(path, text)| (path, text.unwrap_or_default()))
        .collect()
}

fn diagnose(root: &Path) -> Access {
    let read = |path: &str| std::fs::read_to_string(root.join(path)).unwrap_or_default();
    let release = read("proc/sys/kernel/osrelease");
    let builtin = read(&format!("lib/modules/{}/modules.builtin", release.trim()))
        .lines()
        .any(|line| line.ends_with("/uinput.ko"));
    let loaded = root.join(CLASS).exists();
    let has = |text: &str, wanted: &dyn Fn(&[&str]) -> bool| {
        (text.lines()).any(|line| wanted(&line.split_whitespace().collect::<Vec<_>>()))
    };
    let boot_files = config(root, "modules-load.d", "conf");
    let mut boot = (boot_files.into_iter())
        .find(|(_, text)| has(text, &|words| words == ["uinput"]))
        .map(|(path, _)| path);

    let (mut rule, mut own_rule) = (None, None);
    for (path, text) in config(root, "udev/rules.d", "rules") {
        let text = text.replace("\\\n", "");
        // ponytail: one line must name uinput and its tag; a rule split by LABEL/GOTO isn't
        // followed. The check as the user after the repair still tells the truth.
        for line in text.lines().filter(|l| !l.trim_start().starts_with('#')) {
            let line = line.split_whitespace().collect::<String>();
            if !line.contains("KERNEL==\"uinput\"") {
                continue;
            }
            // systemd's 73-seat-late.rules acts on the tag, so a later file's does nothing.
            let in_time = path.file_name().is_some_and(|n| n < "73-seat-late.rules");
            if line.contains("TAG+=\"uaccess\"") && in_time {
                // A static node loads the module when it is first opened.
                if line.contains("static_node=uinput") && boot.is_none() {
                    boot = Some(path.clone());
                }
                rule.get_or_insert_with(|| path.clone());
            } else if path.starts_with(root.join("etc")) {
                own_rule.get_or_insert_with(|| path.clone());
            }
        }
    }

    let refused = (config(root, "modprobe.d", "conf").into_iter())
        .filter(|_| !builtin)
        .find(|(_, text)| {
            has(text, &|words| {
                matches!(words, ["blacklist" | "install", "uinput", ..])
            })
        })
        .map(|(path, _)| path);
    // A file already under the name the repair would use says something else.
    let taken = |file: &str| Some(root.join(file)).filter(|f| f.symlink_metadata().is_ok());
    let mut kept = refused;
    if !loaded && !builtin {
        rule = rule.or(own_rule.take());
    }
    if rule.is_none() {
        kept = kept.or(own_rule).or_else(|| taken(RULE_FILE));
    }
    if boot.is_none() && !builtin {
        kept = kept.or_else(|| taken(BOOT_FILE));
    }
    Access {
        loaded,
        builtin,
        boot,
        rule,
        kept,
    }
}

impl Access {
    /// Why keys can't be sent, in one sentence.
    pub fn explain(&self) -> String {
        let why = match (self.loaded || self.builtin, &self.boot, &self.rule) {
            (false, None, _) => {
                "the uinput kernel module isn't loaded, and nothing loads it at boot".into()
            }
            (false, Some(file), _) => format!(
                "the uinput kernel module isn't loaded, although {} asks for it",
                file.display()
            ),
            (true, _, rule) => format!(
                "{}, but your account can't open /dev/uinput: {}",
                match self.builtin {
                    true => "uinput is built into the kernel",
                    false => "the uinput kernel module is loaded",
                },
                match rule {
                    None => "no udev rule gives the signed-in user access".into(),
                    Some(file) => format!("{} gives it, but it isn't applied", file.display()),
                }
            ),
        };
        match &self.kept {
            None => why,
            Some(file) => format!(
                "{why}; {} is your administrator's setting, so VibeConsole keeps it",
                file.display()
            ),
        }
    }
    /// The files a repair adds, each with its text: only what no file does already.
    pub fn missing(&self) -> Vec<(&'static str, &'static str)> {
        let boot = (self.boot.is_none() && !self.builtin).then_some((BOOT_FILE, BOOT));
        let rule = self.rule.is_none().then_some((RULE_FILE, RULE));
        boot.into_iter().chain(rule).collect()
    }
}

/// Run as root (`pkexec vibeconsole uinput-access install`): adds what is missing, loads the
/// module, applies the rule to the device and checks, as `user`, that it now opens. A failure
/// names its stage and undoes what this run did, nothing else, saying what couldn't be.
pub fn repair(
    root: &Path,
    user: u32,
    run: &mut dyn FnMut(&[&str]) -> Result<String>,
) -> Result<String> {
    let found = diagnose(root);
    if found.kept.is_some() {
        let why = found.explain();
        return Err(format!("uinput-access: diagnose: {why}; nothing was changed").into());
    }
    let device = format!("/{CLASS}");
    let apply = ["udevadm", "trigger", "--action=add", "--settle", &device];
    let mut written = Vec::new();
    let mut loaded = false;
    let done = (|| -> std::result::Result<(), (&str, Box<dyn std::error::Error>)> {
        for (file, text) in found.missing() {
            let path = root.join(file);
            (path.parent().map_or(Ok(()), std::fs::create_dir_all))
                .map_err(|e| ("save", e.into()))?;
            crate::actions::write_atomic(&path, text).map_err(|e| ("save", e))?;
            written.push(path);
        }
        run(&["udevadm", "control", "--reload"]).map_err(|e| ("reload", e))?;
        if !found.loaded {
            run(&["modprobe", "uinput"]).map_err(|e| ("load", e))?;
            loaded = true;
        }
        run(&apply).map_err(|e| ("apply", e))?;
        let uid = user.to_string();
        let gid = run(&["id", "-g", &uid]).map_err(|e| ("verify", e))?;
        let (uid, gid) = (format!("--reuid={uid}"), format!("--regid={}", gid.trim()));
        // Opened for real, as the user: some `test -w` builds (uutils) look at the mode only,
        // never at the access list udev gives. The words are fixed; nothing is put in them.
        let open = ": <>/dev/uinput";
        run(&["setpriv", &uid, &gid, "--init-groups", "sh", "-c", open]).map_err(|e| {
            let rule = found.rule.as_ref().map_or(String::new(), |file| {
                format!("; {} decides who may", file.display())
            });
            let why = format!(
                "your account still can't open /dev/uinput (sign in at this computer itself, not remotely{rule})"
            );
            ("verify", format!("{why}: {e}").into())
        })?;
        Ok(())
    })();
    let Err((stage, error)) = done else {
        return Ok("keyboard access repaired and checked; set up for each reboot too".into());
    };
    let mut left = Vec::new();
    for path in &written {
        if let Err(e) = std::fs::remove_file(path) {
            left.push(format!("{}: {e}", path.display()));
        }
    }
    if !written.is_empty()
        && let Err(e) = run(&["udevadm", "control", "--reload"])
    {
        left.push(format!("reload: {e}"));
    }
    if loaded {
        // The device goes with its module, and any access given to it.
        if let Err(e) = run(&["modprobe", "-r", "uinput"]) {
            left.push(format!("unload: {e}"));
        }
    } else if matches!(stage, "apply" | "verify") && found.rule.is_none() {
        // Without the rule's tag udev no longer manages the device's access, but it doesn't
        // take back what it gave either (systemd's udev-builtin-uaccess.c).
        if let Err(e) = run(&apply) {
            left.push(format!("apply: {e}"));
        }
        left.push(
            "access the rule already gave the user signed in here, until the next restart".into(),
        );
    }
    let undone = match left.is_empty() {
        true => "its changes were undone".into(),
        false => format!("not undone: {}", left.join(", ")),
    };
    Err(format!("uinput-access: {stage}: {error}; {undone}").into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A stand-in for `/`: `files` as (path, text), the device closed to this account.
    fn system(name: &str, files: &[(&str, &str)]) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("vibeconsole-uinput-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let kernel = [("proc/sys/kernel/osrelease", "7.0-test\n"), (DEVICE, "")];
        for (path, text) in kernel.iter().chain(files) {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        open_to_all(&root, false);
        root
    }
    fn open_to_all(root: &Path, open: bool) {
        let mode = std::fs::Permissions::from_mode(if open { 0o600 } else { 0 });
        std::fs::set_permissions(root.join(DEVICE), mode).unwrap();
    }
    /// Every file under `root`'s /etc, to see what a repair left.
    fn etc(root: &Path) -> Vec<String> {
        let mut found = Vec::new();
        for folder in ["etc/modules-load.d", "etc/udev/rules.d"] {
            for entry in std::fs::read_dir(root.join(folder)).into_iter().flatten() {
                found.push(format!(
                    "{folder}/{}",
                    entry.unwrap().file_name().to_string_lossy()
                ));
            }
        }
        found.sort();
        found
    }
    const LOADED: (&str, &str) = ("sys/class/misc/uinput/dev", "10:223\n");
    const PACKAGED_BOOT: (&str, &str) = ("usr/lib/modules-load.d/vibeconsole-uinput.conf", BOOT);
    const PACKAGED_RULE: (&str, &str) = (
        "usr/lib/udev/rules.d/60-other.rules",
        "KERNEL==\"uinput\", \\\n  TAG+=\"uaccess\"\n",
    );

    /// Each cause is named apart, with what a repair would write for it.
    #[test]
    fn each_cause_is_told_apart() {
        let builtin = (
            "lib/modules/7.0-test/modules.builtin",
            "kernel/drivers/input/misc/uinput.ko\n",
        );
        for (name, files, says, writes) in [
            (
                "unloaded",
                vec![],
                "module isn't loaded, and nothing loads it at boot",
                vec![BOOT_FILE, RULE_FILE],
            ),
            (
                "commented",
                vec![("etc/modules-load.d/mine.conf", "# uinput\n;uinput\nloop\n")],
                "nothing loads it at boot",
                vec![BOOT_FILE, RULE_FILE],
            ),
            (
                "closed",
                vec![LOADED, PACKAGED_BOOT],
                "module is loaded, but your account can't open /dev/uinput: no udev rule",
                vec![RULE_FILE],
            ),
            (
                "builtin",
                vec![LOADED, builtin],
                "built into the kernel, but your account can't open /dev/uinput: no udev rule",
                vec![RULE_FILE],
            ),
            (
                "packaged",
                vec![PACKAGED_BOOT, PACKAGED_RULE],
                "usr/lib/modules-load.d/vibeconsole-uinput.conf asks for it",
                vec![],
            ),
            (
                "static-node",
                vec![(
                    "usr/lib/udev/rules.d/60-flow.rules",
                    "KERNEL==\"uinput\", TAG+=\"uaccess\", OPTIONS+=\"static_node=uinput\"\n",
                )],
                "60-flow.rules asks for it",
                vec![],
            ),
            (
                "not-applied",
                vec![LOADED, PACKAGED_BOOT, PACKAGED_RULE],
                "60-other.rules gives it, but it isn't applied",
                vec![],
            ),
            (
                // Read after 73-seat-late.rules, so its tag does nothing.
                "late",
                vec![
                    LOADED,
                    PACKAGED_BOOT,
                    (
                        "usr/lib/udev/rules.d/99-late.rules",
                        "KERNEL==\"uinput\", TAG+=\"uaccess\"\n",
                    ),
                ],
                "no udev rule",
                vec![RULE_FILE],
            ),
        ] {
            let root = system(name, &files);
            let found = diagnose(&root);
            assert!(
                found.explain().contains(says),
                "{name}: {}",
                found.explain()
            );
            assert_eq!(found.kept, None, "{name}");
            let missing = found
                .missing()
                .iter()
                .map(|(file, _)| *file)
                .collect::<Vec<_>>();
            assert_eq!(missing, writes, "{name}");
            open_to_all(&root, true);
            assert_eq!(check(&root), None, "{name}: healthy once it opens");
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    /// What an administrator set is named and kept: the repair changes nothing.
    #[test]
    fn an_administrators_setting_is_kept() {
        let cases = [
            (
                "group",
                vec![LOADED],
                "etc/udev/rules.d/50-mine.rules",
                "KERNEL==\"uinput\", MODE=\"0600\"\n",
            ),
            ("ours-edited", vec![LOADED], RULE_FILE, "# off\n"),
            ("boot-off", vec![LOADED], BOOT_FILE, "#uinput\n"),
            (
                "blacklist",
                vec![],
                "etc/modprobe.d/mine.conf",
                "blacklist uinput\n",
            ),
            (
                "blacklist-loaded",
                vec![LOADED],
                "etc/modprobe.d/mine.conf",
                "blacklist uinput\n",
            ),
            (
                "install",
                vec![],
                "etc/modprobe.d/mine.conf",
                "install uinput /bin/false\n",
            ),
        ];
        for (name, mut files, path, text) in cases {
            files.push((path, text));
            let root = system(name, &files);
            let found = diagnose(&root);
            assert_eq!(found.kept, Some(root.join(path)), "{name}");
            let before = etc(&root);
            let error = repair(&root, 1000, &mut |args| panic!("{name}: ran {args:?}"))
                .unwrap_err()
                .to_string();
            assert!(error.starts_with("uinput-access: diagnose: "), "{error}");
            assert!(
                error.contains(path) && error.contains("nothing was changed"),
                "{error}"
            );
            assert_eq!(etc(&root), before, "{name}");
            assert_eq!(std::fs::read_to_string(root.join(path)).unwrap(), text);
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    /// An administrator's group rule with the module unloaded: only the boot file is missing,
    /// and their rule stays the only one.
    #[test]
    fn an_administrators_group_rule_still_gets_the_module_at_boot() {
        let rule = (
            "etc/udev/rules.d/99-uinput.rules",
            "KERNEL==\"uinput\", GROUP=\"input\", MODE=\"0660\"\n",
        );
        let root = system("group-unloaded", &[rule]);
        assert_eq!(diagnose(&root).kept, None);
        let mut ran = Vec::new();
        repair(&root, 1000, &mut kernel(&root, &mut ran, "")).unwrap();
        assert_eq!(etc(&root), [BOOT_FILE, rule.0]);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// The module's device appears when `modprobe` runs, as on a real system.
    fn kernel<'a>(
        root: &'a Path,
        ran: &'a mut Vec<String>,
        fails: &'a str,
    ) -> impl FnMut(&[&str]) -> Result<String> + 'a {
        move |args| {
            let line = args.join(" ");
            ran.push(line.clone());
            if !fails.is_empty() && line.starts_with(fails) {
                return Err("refused".into());
            }
            match args {
                ["modprobe", "uinput"] => std::fs::create_dir_all(root.join(CLASS))?,
                ["modprobe", "-r", "uinput"] => std::fs::remove_dir_all(root.join(CLASS))?,
                ["id", ..] => return Ok("1001\n".into()),
                _ => {}
            }
            Ok(String::new())
        }
    }
    const CHECKED: [&str; 2] = [
        "id -g 1000",
        // Opened for real: some `test -w` builds look at the mode only, never the ACL.
        "setpriv --reuid=1000 --regid=1001 --init-groups sh -c : <>/dev/uinput",
    ];

    /// The repair loads the module, gives access, checks it as the user, and run again
    /// writes nothing more.
    #[test]
    fn a_repair_is_checked_as_the_user_and_repeats_without_new_files() {
        let root = system("repair", &[("etc/udev/rules.d/60-other.rules", "other\n")]);
        let mut ran = Vec::new();
        repair(&root, 1000, &mut kernel(&root, &mut ran, "")).unwrap();
        let start = ["udevadm control --reload", "modprobe uinput"];
        let apply = "udevadm trigger --action=add --settle /sys/class/misc/uinput";
        assert_eq!(ran[..3], [start[0], start[1], apply]);
        assert_eq!(ran[3..], CHECKED);
        let files = etc(&root);
        assert_eq!(
            files,
            [BOOT_FILE, "etc/udev/rules.d/60-other.rules", RULE_FILE]
        );
        assert_eq!(
            std::fs::read_to_string(root.join(BOOT_FILE)).unwrap(),
            "uinput\n"
        );
        let rule = std::fs::read_to_string(root.join(RULE_FILE)).unwrap();
        assert!(rule.contains("TAG+=\"uaccess\""), "{rule}");
        for open in ["MODE", "GROUP", "RUN"] {
            assert!(!rule.contains(open), "only the signed-in user: {rule}");
        }
        ran.clear();
        repair(&root, 1000, &mut kernel(&root, &mut ran, "")).unwrap();
        assert_eq!(ran[..2], [start[0], apply], "already loaded");
        assert_eq!(etc(&root), files, "no second copy");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Each stage that fails is named, and only what this repair did is undone.
    #[test]
    fn a_failed_repair_names_its_stage_and_undoes_only_its_own_changes() {
        for (fails, stage, unloads) in [
            ("udevadm control", "reload", false),
            ("modprobe uinput", "load", false),
            ("udevadm trigger", "apply", true),
            ("setpriv", "verify", true),
        ] {
            let root = system("fails", &[("etc/modules-load.d/mine.conf", "loop\n")]);
            let mut ran = Vec::new();
            let error = repair(&root, 1000, &mut kernel(&root, &mut ran, fails))
                .unwrap_err()
                .to_string();
            assert!(
                error.starts_with(&format!("uinput-access: {stage}: ")),
                "{error}"
            );
            assert!(
                error.contains("refused") && error.contains("undone"),
                "{error}"
            );
            assert_eq!(etc(&root), ["etc/modules-load.d/mine.conf"], "{stage}");
            assert_eq!(
                ran.contains(&"modprobe -r uinput".into()),
                unloads,
                "{stage}"
            );
            std::fs::remove_dir_all(root).unwrap();
        }
        // A module already loaded and a packaged rule aren't this repair's: both stay.
        let root = system("fails-packaged", &[LOADED, PACKAGED_BOOT, PACKAGED_RULE]);
        let mut ran = Vec::new();
        assert!(repair(&root, 1000, &mut kernel(&root, &mut ran, "setpriv")).is_err());
        assert!(
            !ran.iter().any(|line| line.starts_with("modprobe")),
            "{ran:?}"
        );
        assert!(root.join(PACKAGED_RULE.0).exists() && root.join(PACKAGED_BOOT.0).exists());
        std::fs::remove_dir_all(root).unwrap();
        // The module was loaded before: the device is asked again without the rule, and what
        // can't be taken back is said.
        let root = system("fails-loaded", &[LOADED]);
        let mut ran = Vec::new();
        let error = repair(&root, 1000, &mut kernel(&root, &mut ran, "setpriv"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("until the next restart"), "{error}");
        assert!(ran[ran.len() - 1].starts_with("udevadm trigger"), "{ran:?}");
        assert_eq!(etc(&root), Vec::<String>::new());
        std::fs::remove_dir_all(root).unwrap();
        // A folder that can't be written: the save stage, nothing left or run.
        let root = system(
            "fails-save",
            &[("etc/udev/rules.d", "a file, not a folder")],
        );
        let error = repair(&root, 1000, &mut |args| match args {
            ["udevadm", "control", "--reload"] => Ok(String::new()),
            _ => panic!("ran {args:?}"),
        })
        .unwrap_err()
        .to_string();
        assert!(error.starts_with("uinput-access: save: "), "{error}");
        assert_eq!(etc(&root), Vec::<String>::new());
        std::fs::remove_dir_all(root).unwrap();
    }
}

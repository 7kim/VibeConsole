//! v9 ticket 70: the driver as a system service, set up by `vibeconsole-xbox install` and removed
//! by `uninstall`, both run with sudo. udev starts one instance for each controller on the cable.
//! It writes four files and touches no kernel driver: an installed xone or xpad stays.
use std::path::Path;
use std::{fs, io};

type Result<T> = std::result::Result<T, String>;
/// Runs a command; the error is what it said.
pub type Run<'a> = &'a mut dyn FnMut(&[&str]) -> Result<()>;

/// The model the udev rule starts the service for.
pub const MODEL: (u16, u16) = (0x045E, 0x0B12);
const PROGRAM: &str = "usr/local/bin/vibeconsole-xbox";
const UNITS: &str = "vibeconsole-xbox@*.service";
/// Each file with its text. The rule is last: it is what starts the service.
const FILES: [(&str, &str); 3] = [
    (
        "etc/sysusers.d/vibeconsole-xbox.conf",
        include_str!("../service/vibeconsole-xbox.conf"),
    ),
    (
        "etc/systemd/system/vibeconsole-xbox@.service",
        include_str!("../service/vibeconsole-xbox@.service"),
    ),
    (
        "etc/udev/rules.d/70-vibeconsole-xbox-driver.rules",
        include_str!("../service/70-vibeconsole-xbox-driver.rules"),
    ),
];

/// Installs `exe` and its service under `root` (`/`), or brings an installed one up to date, and
/// starts it for the controllers plugged in now. A failed first install leaves nothing behind.
pub fn install(root: &Path, exe: &Path, run: Run) -> Result<()> {
    let first = !root.join(PROGRAM).exists();
    let done = set_up(root, exe, run);
    done.map_err(|e| match first.then(|| uninstall(root, run)) {
        Some(Ok(())) => format!("install: {e}; its files were removed again"),
        Some(Err(left)) => format!("install: {e}; and removing its files failed: {left}"),
        None => format!("install: {e}; run it again to finish the update"),
    })
}

fn set_up(root: &Path, exe: &Path, run: Run) -> Result<()> {
    run(&["setfacl", "--version"]).map_err(|e| format!("setfacl (package acl): {e}"))?;
    let program = fs::read(exe).map_err(|e| format!("read {}: {e}", exe.display()))?;
    write(root, PROGRAM, &program, 0o755)?;
    for (file, text) in FILES {
        write(root, file, text.as_bytes(), 0o644)?;
    }
    // The account before the rule that names its group.
    run(&["systemd-sysusers", "vibeconsole-xbox.conf"]).map_err(|e| format!("account: {e}"))?;
    run(&["systemctl", "daemon-reload"]).map_err(|e| format!("service: {e}"))?;
    // One that crashed too often starts again with the new program.
    run(&["systemctl", "reset-failed", UNITS]).map_err(|e| format!("service: {e}"))?;
    reload(run)?;
    apply(run)?;
    // Instances already running (an update) still run the old program.
    run(&["systemctl", "try-restart", UNITS]).map_err(|e| format!("restart: {e}"))
}

/// Removes the rule, so nothing starts it again, stops the service, which hands the controllers
/// back, and removes its other files. Each step is tried; the first error is the one named. The account stays, as distributions advise.
pub fn uninstall(root: &Path, run: Run) -> Result<()> {
    let remove = |file: &str| match fs::remove_file(root.join(file)) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(format!("remove /{file}: {e}")),
        _ => Ok(()),
    };
    let [account, unit, rule] = FILES.map(|(file, _)| file);
    let mut first = remove(rule);
    first = first.and(reload(run));
    first = first.and(run(&["systemctl", "stop", UNITS]).map_err(|e| format!("stop: {e}")));
    for file in [unit, account, PROGRAM] {
        first = first.and(remove(file));
    }
    first = first.and(run(&["systemctl", "daemon-reload"]).map_err(|e| format!("service: {e}")));
    first.and(apply(run)).map_err(|e| format!("uninstall: {e}"))
}

fn reload(run: Run) -> Result<()> {
    run(&["udevadm", "control", "--reload"]).map_err(|e| format!("udev rules: {e}"))
}

/// udev applies its rules to the controllers plugged in now.
fn apply(run: Run) -> Result<()> {
    run(&[
        "udevadm",
        "trigger",
        "--settle",
        "--action=change",
        "--subsystem-match=usb",
        "--attr-match=idVendor=045e",
    ])
    .map_err(|e| format!("udev rules: {e}"))
}

/// Replaced whole, so a running program and a half-written file are never a problem.
fn write(root: &Path, file: &str, text: &[u8], mode: u32) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let path = root.join(file);
    let new = path.with_extension("vibeconsole-new");
    let written = (|| {
        fs::create_dir_all(path.parent().unwrap_or(root))?;
        fs::write(&new, text)?;
        fs::set_permissions(&new, fs::Permissions::from_mode(mode))?;
        fs::rename(&new, &path)
    })();
    written.map_err(|e| {
        let _ = fs::remove_file(&new);
        let sudo = match e.kind() {
            io::ErrorKind::PermissionDenied => " (run it with sudo)",
            _ => "",
        };
        format!("write /{file}: {e}{sudo}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn root(name: &str) -> PathBuf {
        let name = format!("vibeconsole-xbox-{name}-{}", std::process::id());
        let root = std::env::temp_dir().join(name);
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("new-build"), "program").unwrap();
        root
    }
    fn installed(root: &Path) -> Vec<&'static str> {
        let all = FILES.iter().map(|(f, _)| *f).chain([PROGRAM]);
        all.filter(|f| root.join(f).exists()).collect()
    }

    #[test]
    fn install_writes_its_files_and_uninstall_removes_them() {
        use std::os::unix::fs::PermissionsExt;
        let root = root("install");
        let mut ran = Vec::new();
        let mut run = |args: &[&str]| {
            ran.push(args.join(" "));
            Ok(())
        };
        install(&root, &root.join("new-build"), &mut run).unwrap();
        assert_eq!(installed(&root).len(), 4);
        let mode = fs::metadata(root.join(PROGRAM)).unwrap().permissions();
        assert_eq!(mode.mode() & 0o777, 0o755);
        let at = |step: &str| ran.iter().position(|r| r.contains(step)).expect(step);
        assert!(at("sysusers") < at("control --reload"), "{ran:?}");
        assert!(at("daemon-reload") < at("trigger"), "{ran:?}");
        ran.clear();
        let mut run = |args: &[&str]| {
            ran.push(args.join(" "));
            Ok(())
        };
        uninstall(&root, &mut run).unwrap();
        assert_eq!(installed(&root), [""; 0]);
        // A controller plugged in meanwhile must not start it again.
        assert!(ran[0].ends_with("control --reload"), "{ran:?}");
        assert!(ran[1].starts_with("systemctl stop"), "{ran:?}");
        uninstall(&root, &mut |_| Ok(())).unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_rule_is_for_the_model_named_here() {
        let (vendor, product) = MODEL;
        let ids = format!("{{idVendor}}==\"{vendor:04x}\", ATTR{{idProduct}}==\"{product:04x}\"");
        assert!(FILES[2].1.contains(&ids), "{ids}");
    }

    #[test]
    fn a_failed_first_install_leaves_nothing_and_a_failed_update_keeps_the_service() {
        let root = root("failed");
        let exe = root.join("new-build");
        for step in ["setfacl", "systemd-sysusers", "daemon-reload", "trigger"] {
            let mut run = |args: &[&str]| match args.contains(&step) {
                true => Err("refused".to_owned()),
                false => Ok(()),
            };
            let error = install(&root, &exe, &mut run).unwrap_err();
            assert!(error.starts_with("install: "), "{error}");
            assert!(error.contains("refused; "), "{error}");
            assert_eq!(installed(&root), [""; 0], "{step}");
        }
        install(&root, &exe, &mut |_| Ok(())).unwrap();
        let error = install(&root, &exe, &mut |_| Err("refused".into())).unwrap_err();
        assert!(error.contains("run it again"), "{error}");
        assert_eq!(installed(&root).len(), 4);
        fs::remove_dir_all(root).unwrap();
    }
}

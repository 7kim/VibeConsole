//! v9 ticket 14: what differs by system stays in `core/src/system/`. The `xbox` crate, a Linux
//! driver's own program, isn't covered.
use std::path::{Path, PathBuf};

/// Linux's own crates and Rust's Linux-only parts.
const APIS: [&str; 8] = [
    "libc::",
    "evdev::",
    "os::unix",
    "os::linux",
    "os::fd",
    "os::{",
    // The same inside `use std::{…}`.
    "unix::fs::",
    "fd::AsRawFd",
];
/// A text that starts so is a Linux path (or the rest of one) or a name on the desktop's bus. (Messages may name a
/// path in passing.)
const STARTS: [&str; 12] = [
    "/proc",
    "/sys",
    "/dev",
    "/run",
    "/etc",
    "/usr",
    "class/",
    "bus/",
    "systemd/",
    "gnome-shell/",
    "org.gnome.",
    "org.freedesktop.",
];
/// Programs only a Linux desktop has.
const PROGRAMS: [&str; 32] = [
    "aplay",
    "arecord",
    "bluetoothctl",
    "busctl",
    "flatpak",
    "gdbus",
    "gio",
    "gnome-control-center",
    "gnome-extensions",
    "gnome-session-quit",
    "gsettings",
    "journalctl",
    "loginctl",
    "lsusb",
    "modinfo",
    "modprobe",
    "nmcli",
    "notify-send",
    "pactl",
    "pkexec",
    "playerctl",
    "pw-dump",
    "setpriv",
    "speaker-test",
    "spd-say",
    "systemctl",
    "systemd-run",
    "udevadm",
    "wl-copy",
    "wl-paste",
    "wpctl",
    "xdg-open",
];
/// Lines that only name a program: the stage an error is shown under, and doctor's row.
const NAMES_ONLY: [&str; 2] = [
    "Pkexec \"pkexec\",",
    "(\"wpctl\", \"Sound (wpctl)\", \"🔴\"),",
];

/// The lines of `source` that use Linux directly, tests and comments left out.
fn linux_lines(source: &str) -> Vec<(usize, &str)> {
    let mut found = Vec::new();
    let mut lines = source.lines().enumerate().peekable();
    while let Some((number, line)) = lines.next() {
        let code = line.trim_start();
        if code.starts_with("#[cfg(test") || code.starts_with("#[cfg(all(test") {
            // The item it is on: to its end on one line, or its closing bracket.
            let indent = &line[..line.len() - code.len()];
            while (lines.next_if(|(_, l)| l.trim_start().starts_with("#["))).is_some() {}
            let one_line = |l: &str| l.ends_with(';') || l.ends_with(',') || l.ends_with('}');
            if lines.next().is_some_and(|(_, first)| !one_line(first)) {
                let ends = |l: &str| {
                    (l.strip_prefix(indent)).is_some_and(|l| l.starts_with(['}', ']', ')']))
                        && !l.ends_with('{')
                };
                lines.by_ref().find(|(_, l)| ends(l));
            }
            continue;
        }
        if code.starts_with("//") || NAMES_ONLY.contains(&code) {
            continue;
        }
        let texts = || code.split('"').skip(1).step_by(2);
        if APIS.iter().any(|api| code.contains(api))
            || texts().any(|text| {
                PROGRAMS.contains(&text) || STARTS.iter().any(|start| text.starts_with(start))
            })
        {
            found.push((number + 1, line));
        }
    }
    found
}

fn sources(folder: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.ends_with("tests") || path.ends_with("tests.rs") || path.ends_with("src/system") {
            continue;
        }
        if path.is_dir() {
            sources(&path, found);
        } else if path.extension().is_some_and(|e| e == "rs") {
            found.push(path);
        }
    }
}

#[test]
fn only_the_system_module_uses_linux_directly() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut files = Vec::new();
    for folder in ["src", "core/src"] {
        sources(&root.join(folder), &mut files);
    }
    assert!(files.len() > 30, "found only {} sources", files.len());
    let mut outside = String::new();
    for path in files {
        let source = std::fs::read_to_string(&path).unwrap();
        for (number, line) in linux_lines(&source) {
            let file = path.strip_prefix(root).unwrap().display();
            outside += &format!("\n{file}:{number}: {}", line.trim());
        }
    }
    assert!(
        outside.is_empty(),
        "move these into core/src/system/linux/:{outside}"
    );
}

/// The guard itself: it sees each kind of use, and passes over tests, comments and messages.
#[test]
fn the_guard_sees_linux_uses() {
    let source = r#"
use std::os::unix::fs::PermissionsExt;
fn a() {
    unsafe { libc::getuid() };
    program("systemctl");
    read("/proc/self/stat");
    // read("/proc/self/stat")
    say("see /etc/hosts and systemctl");
}
#[cfg(test)]
use std::os::unix::net::UnixStream;
#[cfg(test)]
mod tests {
    fn b() {
        read("/proc/1");
    }
}
fn c() {
    call("org.gnome.Shell");
    read(sys.join("class/leds"));
    use std::{
        os::{fd::AsRawFd, unix::fs::MetadataExt},
    };
}
"#;
    let lines = linux_lines(source).into_iter().map(|(n, _)| n);
    assert_eq!(lines.collect::<Vec<_>>(), [2, 4, 5, 6, 19, 20, 22]);
}

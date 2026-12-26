//! 8 System's problems that have a fix, from what was probed.

use super::pages::{Fix, Problem};
use crate::Result;
use crate::system::desktop;
use crate::uinput::Access;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

pub const EXTENSION_UUID: &str = "vibeconsole@vibeconsole.local";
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
pub fn extension_dir() -> Result<PathBuf> {
    let base = std::env::var_os("XDG_DATA_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or(
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .ok_or("HOME must be absolute")?
                .join(".local/share"),
        );
    if !base.is_absolute() {
        return Err("XDG_DATA_HOME must be absolute".into());
    }
    Ok(base.join(desktop::EXTENSIONS).join(EXTENSION_UUID))
}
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
    for (program, package) in desktop::PACKAGES {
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
                args: desktop::enable_extension(EXTENSION_UUID),
                ask: format!(
                    "Turn on the window extension? (gnome-extensions enable {EXTENSION_UUID}; after vibeconsole install it needs one logout and login first)"
                ),
            },
        });
    }
    found
}
/// v9 ticket 175: [`problems`], probed now; `run` asks the window extension.
pub fn system_problems(
    path_var: &OsStr,
    other_desktop: bool,
    mut run: impl FnMut(&[&str]) -> Result<String>,
) -> Vec<Problem> {
    let extension = run(&desktop::EXTENSION_PROBE).is_ok_and(|out| out.contains("true"));
    let exe = std::env::current_exe().ok();
    problems(
        crate::uinput::check(Path::new("/")),
        |program| crate::mappings::executable_on_path(path_var, program),
        extension || other_desktop,
        exe.as_deref().and_then(Path::to_str),
    )
}
/// v7.7 ticket 230: GNOME Shell still runs an older window extension than installed.
pub fn older_extension(mut run: impl FnMut(&[&str]) -> Result<String>) -> Option<Problem> {
    let running = crate::actions::running_extension_version(|args| {
        let mut argv = vec![desktop::BUS];
        argv.extend(args.iter().map(String::as_str));
        run(&argv)
    });
    extension_age(installed_extension_version(), running)?.1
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
        args: [desktop::AS_ADMIN, exe, "uinput-access", "install"]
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
/// wispr-flow tickets 03, 08: what to do about a saved shortcut Flow can't hear here:
/// `approved` is the one the desktop gave it, when known.
pub fn flow_shortcut_advice(approved: Option<&str>) -> String {
    if let Some(approved) = approved {
        return format!(
            "Record {approved} in 8 System › Hold to talk › Push-to-talk shortcut, or change it in Flow (Flow › Settings › Shortcuts) and approve it in the desktop's dialog."
        );
    }
    let [a, b] = crate::flow::COMPATIBLE.map(|keys| keys.join("+"));
    format!(
        "Set {a} or {b} in Flow (Flow › Settings › Shortcuts), then record the same one in 8 System › Hold to talk › Push-to-talk shortcut."
    )
}

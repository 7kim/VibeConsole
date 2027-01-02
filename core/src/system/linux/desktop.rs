//! What the Linux desktop is asked for: apps and their launchers, the window in front, the
//! session bus, the clipboard, the default sound, and starting programs that outlive this one.
use crate::Result;
use crate::actions::*;
use crate::system::{files, process};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;
use std::{fs, io, thread};

/// The program that calls the session's and the system's bus.
pub const BUS: &str = "gdbus";
/// The program that reads and sets GNOME's settings.
pub const SETTINGS: &str = "gsettings";
/// GNOME's window-shortcut settings.
pub const WINDOW_SHORTCUTS: &str = "org.gnome.desktop.wm.keybindings";
pub const TILE_SHORTCUTS: &str = "org.gnome.mutter.keybindings";
pub const OVERVIEW_SETTINGS: &str = "org.gnome.mutter";
/// Runs a program as the administrator, after asking for the password.
pub const AS_ADMIN: &str = "pkexec";
/// Changes the default speaker's and microphone's volume.
pub(crate) const MIXER: &str = "wpctl";
/// Speaks a text through the desktop's own voice.
pub const SPEAK: &str = "spd-say";
/// v9 ticket 28: opens apps and links; keeps a text copied; prints the sound devices.
pub const LAUNCHER: &str = "gio";
pub const WRITE_CLIPBOARD: &str = "wl-copy";
pub const SOUND_GRAPH: &str = "pw-dump";
/// v9 ticket 28: any of these may start a browser ([`browser`]); which apps Flatpak has isn't
/// known from here.
pub const BROWSERS: [&str; 3] = ["firefox", "google-chrome", "flatpak"];
/// Who shows notifications and who keeps passwords, on the session bus.
pub const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
pub const PASSWORD_STORE: &str = "org.freedesktop.secrets";
/// Prints what was last copied (or highlighted).
pub const READ_CLIPBOARD: &str = "wl-paste";
/// What GNOME is asked for the keyboard layout.
pub const LAYOUT: [&str; 4] = [
    SETTINGS,
    "get",
    "org.gnome.desktop.input-sources",
    "sources",
];
/// What GNOME is asked for the keyboard's options, such as what Caps Lock does.
pub const XKB_OPTIONS: [&str; 4] = [LAYOUT[0], LAYOUT[1], LAYOUT[2], "xkb-options"];
/// What a missing program VibeConsole needs is called as a Fedora package.
pub const PACKAGES: [(&str, &str); 5] = [
    ("gio", "glib2"),
    ("wpctl", "wireplumber"),
    ("systemctl", "systemd"),
    ("tmux", "tmux"),
    ("wl-copy", "wl-clipboard"),
];
/// v7.7 ticket 187: the desktop's programs VibeConsole runs by name, and what each serves.
pub const PROGRAMS: [(&str, &str); 4] = [
    ("gio", "app launchers"),
    (BUS, "the window extension (focus, minimize)"),
    ("wpctl", "volume and mute"),
    ("pw-dump", "the Xbox headset"),
];
/// v9 ticket 28: the programs that ask GNOME or change its settings: installed on another
/// desktop, they do nothing there.
pub const GNOME_PROGRAMS: [&str; 3] = [SETTINGS, "gnome-session-quit", "gnome-control-center"];
/// v9 ticket 28: the names that answer on the session bus, or are started when asked. Read only.
pub fn bus_names(run: &mut dyn FnMut(&[&str]) -> Result<String>) -> Result<String> {
    let mut names = String::new();
    for list in ["ListNames", "ListActivatableNames"] {
        let method = format!("org.freedesktop.DBus.{list}");
        let mut call = EXTENSION_PROBE;
        call[8] = &method;
        names += &run(&call[..9])?;
    }
    Ok(names)
}
/// The call that asks whether the window extension answers (run through a runner).
pub const EXTENSION_PROBE: [&str; 10] = [
    BUS,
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
/// The window extension's parent folder, under the user's data folder.
pub const EXTENSIONS: &str = "gnome-shell/extensions";
/// Records 5 seconds of a sound card's microphone into `file`.
pub fn record_mic<'a>(card: &'a str, file: &'a str) -> [&'a str; 12] {
    [
        "arecord", "-D", card, "-f", "S16_LE", "-r", "48000", "-c", "1", "-d", "5", file,
    ]
}
/// Plays a sound file.
pub fn play_file(file: &str) -> [&str; 2] {
    ["aplay", file]
}
/// Plays a test sound on a sound card.
pub fn test_speaker(card: &str) -> [&str; 9] {
    [
        "speaker-test",
        "-D",
        card,
        "-c",
        "2",
        "-t",
        "wav",
        "-l",
        "1",
    ]
}
/// Turns on the window extension `id`.
pub fn enable_extension(id: &str) -> Vec<String> {
    strings(&["gnome-extensions", "enable", id])
}
/// A notification that isn't kept, as one call of the session bus.
pub fn notification(text: &str) -> Vec<String> {
    let body = format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""));
    strings(&[
        BUS,
        "call",
        "--session",
        "--timeout",
        "2",
        "--dest",
        "org.freedesktop.Notifications",
        "--object-path",
        "/org/freedesktop/Notifications",
        "--method",
        "org.freedesktop.Notifications.Notify",
        "VibeConsole",
        "0",
        "",
        "VibeConsole",
        &body,
        "[]",
        "{'transient': <true>}",
        "5000",
    ])
}
/// `run` with [`BUS`] before each call's arguments.
pub fn on_bus<'a>(
    mut run: impl FnMut(&[&str]) -> Result<String> + 'a,
) -> impl FnMut(&[String]) -> Result<String> + 'a {
    move |argv| {
        let args = std::iter::once(BUS).chain(argv.iter().map(String::as_str));
        run(&args.collect::<Vec<_>>())
    }
}
/// Prints each signal of `name`'s object at `path` on the session bus, one a line.
pub fn bus_monitor(name: &str, path: &str) -> Command {
    let mut command = crate::program(BUS);
    command
        .args([
            "monitor",
            "--session",
            "--dest",
            name,
            "--object-path",
            path,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    command
}
/// The USB devices as `lsusb` lists them.
pub fn usb_list(args: &[&str]) -> io::Result<std::process::Output> {
    crate::program("lsusb").args(args).output()
}
/// The paired Bluetooth devices as `bluetoothctl` lists them.
pub fn paired_bluetooth() -> io::Result<std::process::Output> {
    crate::program("bluetoothctl")
        .args(["devices", "Paired"])
        .output()
}
/// The program (and its first arguments) that runs a browser: its own when `installed`, else
/// its Flatpak; None when neither is there.
pub(crate) fn browser(
    binary: &'static str,
    flatpak: &str,
    installed: &dyn Fn(&str) -> bool,
) -> Option<(&'static str, Vec<String>)> {
    if installed(binary) {
        Some((binary, Vec::new()))
    } else if installed("flatpak") {
        Some(("flatpak", strings(&["run", flatpak])))
    } else {
        None
    }
}
/// The program and its single arguments; None for the screenshot (a key, not a program).
pub(crate) fn system_command(action: &System) -> Option<(&'static str, Vec<String>)> {
    let set =
        |schema: &str, key: &str, value: &str| ("gsettings", strings(&["set", schema, key, value]));
    let tf = |b: bool| if b { "true" } else { "false" };
    Some(match action {
        // Its calls are `lock::lock_screen`'s.
        System::Lock => (BUS, Vec::new()),
        System::Suspend => ("systemctl", strings(&["suspend"])),
        // v7.9 ticket 241: GNOME asks the user and honours inhibitors and authorization;
        // never --force or --no-prompt, and no fallback to systemctl.
        System::ShutDown => ("gnome-session-quit", strings(&["--power-off"])),
        System::Restart => ("gnome-session-quit", strings(&["--reboot"])),
        System::LogOut => ("gnome-session-quit", strings(&["--logout"])),
        System::Screenshot => return None,
        // Banners off is Do Not Disturb on.
        System::DoNotDisturb(on) => set("org.gnome.desktop.notifications", "show-banners", tf(!on)),
        System::NightLight(on) => set(
            "org.gnome.settings-daemon.plugins.color",
            "night-light-enabled",
            tf(*on),
        ),
        System::DarkStyle(on) => set(
            "org.gnome.desktop.interface",
            "color-scheme",
            if *on { "prefer-dark" } else { "default" },
        ),
        System::WiFi(on) => ("nmcli", strings(&["radio", "wifi", System::on(*on)])),
        System::Bluetooth(on) => ("bluetoothctl", strings(&["power", System::on(*on)])),
        System::EmptyTrash => ("gio", strings(&["trash", "--empty"])),
        System::Settings(panel) => ("gnome-control-center", vec![panel.clone()]),
        System::BluetoothDevice { address, connect } => (
            "bluetoothctl",
            vec![
                (if *connect { "connect" } else { "disconnect" }).into(),
                address.clone(),
            ],
        ),
        // The address is looked up when pressed (`system`).
        System::ControllerOff => ("bluetoothctl", strings(&["disconnect"])),
    })
}
/// v7.8 ticket 13: the connected Xbox controller's Bluetooth address, from sysfs: an input
/// device on the Bluetooth bus (5) named like an Xbox controller, its `uniq` an address.
/// Err says why not (over USB, or none connected).
pub fn controller_address(sys: &Path) -> Result<String> {
    let read =
        |dir: &Path, f: &str| std::fs::read_to_string(dir.join(f)).map(|s| s.trim().to_owned());
    let mut usb = false;
    for input in std::fs::read_dir(sys.join("class/input"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let dir = input.path();
        let name = read(&dir, "name").unwrap_or_default().to_lowercase();
        if !name.contains("xbox") || crate::is_emulator(&name) {
            continue;
        }
        let uniq = read(&dir, "uniq").unwrap_or_default().to_uppercase();
        match read(&dir, "id/bustype").as_deref() {
            Ok("0005") if bluetooth_address(&uniq) => return Ok(uniq),
            _ => usb = true,
        }
    }
    Err(match usb {
        true => "Turn off Xbox controller: unavailable over USB (it turns off with the cable out, or by holding its Xbox button)".into(),
        false => "Turn off Xbox controller: no Xbox controller is connected over Bluetooth".into(),
    })
}
pub(crate) fn data_roots() -> Vec<PathBuf> {
    let home = std::env::var_os("XDG_DATA_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".local/share")));
    let dirs = std::env::var_os("XDG_DATA_DIRS")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    home.into_iter()
        .chain(std::env::split_paths(&dirs))
        .filter(|p| p.is_absolute())
        .collect()
}
pub(crate) fn desktop(text: &str, desktops: &[&str]) -> Option<String> {
    let values = entry_fields(text);
    let get = |key| values.get(key).copied().unwrap_or("");
    let matches = |value: &str| {
        value
            .split(';')
            .any(|s| !s.is_empty() && desktops.contains(&s))
    };
    if get("Type") != "Application"
        || get("Hidden") == "true"
        || get("NoDisplay") == "true"
        || (!get("OnlyShowIn").is_empty() && !matches(get("OnlyShowIn")))
        || matches(get("NotShowIn"))
        || (get("Exec").is_empty() && get("DBusActivatable") != "true")
    {
        return None;
    }
    let try_exec = get("TryExec");
    let runs = match Path::new(try_exec).is_absolute() {
        true => files::is_program(Path::new(try_exec)),
        false => try_exec.is_empty() || crate::actions::on_path(try_exec),
    };
    if !runs {
        return None;
    }
    let name = get("Name")
        .chars()
        .filter(|c| !c.is_control())
        .take(120)
        .collect::<String>();
    (!name.is_empty()).then_some(name)
}
/// The visible installed apps (name, launcher path) below `roots`, and what was skipped: one
/// launcher or folder that can't be read never hides the rest.
pub(crate) fn catalog_at(
    roots: &[PathBuf],
    desktops: &[&str],
) -> (Vec<(String, String)>, Vec<String>) {
    fn files(dir: &Path, found: &mut Vec<PathBuf>, skipped: &mut Vec<String>) {
        let items = match fs::read_dir(dir) {
            Ok(items) => items.collect::<Vec<_>>(),
            Err(e) => return skipped.push(format!("{}: {e}", dir.display())),
        };
        for item in items {
            match item.and_then(|item| Ok((item.path(), item.file_type()?.is_dir()))) {
                Ok((path, true)) => files(&path, found, skipped),
                Ok((path, _)) if path.extension().is_some_and(|s| s == "desktop") => {
                    found.push(path);
                }
                Ok(_) => {}
                Err(e) => skipped.push(format!("{}: {e}", dir.display())),
            }
        }
    }
    let read = |path: &Path| -> Result<Option<(String, String)>> {
        let Some(name) = desktop(&fs::read_to_string(path)?, desktops) else {
            return Ok(None);
        };
        let path = path.to_str().ok_or("non-UTF8 desktop entry path")?;
        Action::Application(path.to_owned()).validate()?;
        Ok(Some((name, path.to_owned())))
    };
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    let mut skipped = Vec::new();
    for root in roots.iter().filter(|root| root.exists()) {
        let mut paths = Vec::new();
        files(root, &mut paths, &mut skipped);
        paths.sort();
        for path in paths {
            let below = path.strip_prefix(root).unwrap_or(&path);
            if !seen.insert(below.to_string_lossy().replace('/', "-")) {
                continue;
            }
            match read(&path) {
                Ok(app) => result.extend(app),
                Err(e) => skipped.push(format!("{}: {e}", path.display())),
            }
        }
    }
    result.sort_by(|a, b| {
        a.0.to_lowercase()
            .cmp(&b.0.to_lowercase())
            .then(a.1.cmp(&b.1))
    });
    (result, skipped)
}
pub fn catalog() -> Result<Vec<(String, String)>> {
    Ok(catalog_and_skipped().0)
}
/// [`catalog`], with the launchers it skipped and why, for doctor.
pub fn catalog_and_skipped() -> (Vec<(String, String)>, Vec<String>) {
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    let roots = data_roots()
        .iter()
        .map(|p| p.join("applications"))
        .collect::<Vec<_>>();
    catalog_at(&roots, &desktop.split(':').collect::<Vec<_>>())
}
/// v7.9 ticket 267: this user's processes, as their folders in `proc` (`/proc`; tests: a made-up
/// one). A process may exit while it's looked at; that is not an error, it's just not listed.
pub(crate) fn my_processes(proc: &Path) -> Result<Vec<PathBuf>> {
    let mut mine = Vec::new();
    for entry in fs::read_dir(proc)? {
        let p = entry?.path();
        let pid = p.file_name().unwrap().to_string_lossy();
        if pid.chars().all(|c| c.is_ascii_digit())
            && fs::metadata(&p).is_ok_and(|m| files::is_mine(&m))
        {
            mine.push(p);
        }
    }
    Ok(mine)
}
/// v7.9 ticket 106: whether Handy runs as this user (a process named `handy`).
pub fn handy_running() -> Result<bool> {
    Ok(my_processes(Path::new("/proc"))?
        .iter()
        .any(|p| fs::read_to_string(p.join("comm")).is_ok_and(|c| c.trim_end() == "handy")))
}
/// The unique name owning a well-known session-bus name when it was checked.
pub struct BusOwner(String);
/// Who owns a well-known name (OpenWhispr's, Vocalinux's), checked without starting the app.
pub fn bus_owner(
    name: &str,
    mut run: impl FnMut(&[&str]) -> Result<String>,
) -> Result<Option<BusOwner>> {
    let reply = match run(&[
        "gdbus",
        "call",
        "--session",
        "--timeout",
        "2",
        "--dest",
        "org.freedesktop.DBus",
        "--object-path",
        "/org/freedesktop/DBus",
        "--method",
        "org.freedesktop.DBus.GetNameOwner",
        name,
    ]) {
        Ok(reply) => reply,
        Err(error)
            if error
                .to_string()
                .contains("org.freedesktop.DBus.Error.NameHasNoOwner:") =>
        {
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    let owner = reply
        .trim()
        .strip_prefix("('")
        .and_then(|reply| reply.strip_suffix("',)"))
        .filter(|owner| {
            owner.strip_prefix(':').is_some_and(|name| {
                name.contains('.')
                    && name.split('.').all(|part| {
                        !part.is_empty()
                            && part
                                .bytes()
                                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
                    })
            })
        })
        .ok_or("unexpected D-Bus GetNameOwner reply")?;
    Ok(Some(BusOwner(owner.into())))
}
/// v7.9 ticket 277: a D-Bus dictation app, defined once: its well-known name, object path,
/// the press's and release's methods (a cancel is a release), its words when the name is
/// unowned, and when a call fails (`start_failed` with `{error}` in it).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BusApp {
    pub name: &'static str,
    pub bus: &'static str,
    pub path: &'static str,
    pub start: &'static str,
    pub stop: &'static str,
    pub off: &'static str,
    pub start_failed: &'static str,
    pub stop_failed: &'static str,
}
pub const OPENWHISPR_BUS: &str = "com.openwhispr.App";
pub const VOCALINUX_BUS: &str = "com.vocalinux.Vocalinux";
pub const OPENWHISPR: BusApp = BusApp {
    name: "OpenWhispr",
    bus: OPENWHISPR_BUS,
    path: "/com/openwhispr/App",
    start: "com.openwhispr.App.Toggle",
    stop: "com.openwhispr.App.Toggle",
    off: "unavailable: OpenWhispr isn't running",
    start_failed: "didn't confirm the toggle ({error}); check its recording indicator",
    stop_failed: "didn't confirm the stop toggle",
};
/// Tell an agent: OpenWhispr's Voice Assistant, toggled the same way.
pub const OPENWHISPR_ASSISTANT: BusApp = BusApp {
    start: "com.openwhispr.App.ToggleVoiceAgent",
    stop: "com.openwhispr.App.ToggleVoiceAgent",
    ..OPENWHISPR
};
/// v7.9 ticket 109: its bus name is owned only with External Activation on.
pub const VOCALINUX: BusApp = BusApp {
    name: "Vocalinux",
    bus: VOCALINUX_BUS,
    path: "/com/vocalinux/Vocalinux",
    start: "com.vocalinux.Vocalinux.Start",
    stop: "com.vocalinux.Vocalinux.Stop",
    off: "unavailable: turn on External Activation in Vocalinux (Settings → Shortcuts)",
    start_failed: "didn't answer Start: {error}",
    stop_failed: "didn't answer Stop",
};
/// One of a [`BusApp`]'s methods, sent to the owner seen at the press, so a release cannot
/// start the app or reach a replacement process after it restarts.
pub fn bus_call(
    owner: &BusOwner,
    app: &BusApp,
    method: &str,
    mut run: impl FnMut(&[&str]) -> Result<String>,
) -> Result<()> {
    run(&[
        "gdbus",
        "call",
        "--session",
        "--timeout",
        "2",
        "--dest",
        &owner.0,
        "--object-path",
        app.path,
        "--method",
        method,
    ])
    .map(drop)
}
pub(crate) fn audio(
    action: &Action,
    mut run: impl FnMut(&[String]) -> Result<String>,
) -> Result<String> {
    let default = if *action == Action::MicrophoneMute {
        "@DEFAULT_AUDIO_SOURCE@"
    } else {
        "@DEFAULT_AUDIO_SINK@"
    };
    // Resolve anew for each activation, then read back the exact object we changed.
    let info = run(&strings(&["inspect", default]))?;
    let id = info
        .split_whitespace()
        .skip_while(|s| *s != "id")
        .nth(1)
        .ok_or("wpctl did not resolve a default audio target")?
        .trim_end_matches(',')
        .parse::<u32>()?
        .to_string();
    let request = match action {
        Action::Volume { up, step } => vec![
            "set-volume".into(),
            id.clone(),
            format!("{step}%{}", if *up { "+" } else { "-" }),
            "--limit".into(),
            "1.0".into(),
        ],
        Action::OutputMute | Action::MicrophoneMute => {
            vec!["set-mute".into(), id.clone(), "toggle".into()]
        }
        _ => return Err("not an audio action".into()),
    };
    run(&request)?;
    let state = run(&["get-volume".into(), id])?;
    let volume = state
        .strip_prefix("Volume: ")
        .and_then(|s| s.split_whitespace().next())
        .and_then(|s| s.parse::<f64>().ok());
    if !volume.is_some_and(|v| v.is_finite() && v >= 0.0) {
        return Err("audio request sent but read-back was invalid".into());
    }
    Ok(format!("{}: {state}", action.description()))
}
pub(crate) fn launch_request(
    path: &str,
    apps: &[(String, String)],
    session: bool,
    mut run: impl FnMut(&[String]) -> Result<String>,
) -> Result<String> {
    if !apps.iter().any(|(_, p)| p == path) {
        return Err(if Path::new(path).exists() {
            format!("launcher rejected: {path} is hidden, NoDisplay, not for this desktop, or its TryExec program is missing")
        } else {
            format!("launcher missing: {path} no longer exists; reselect the application in configuration")
        }
        .into());
    }
    if !session {
        return Err("launcher failed to start: desktop session unavailable".into());
    }
    // The desktop entry path is an identifier for gio, never a shell command.
    run(&strings(&["launch", path])).map_err(|e| format!("launcher failed to start: {e}"))?;
    Ok("Native launch request accepted; window/readiness not verified".into())
}
/// [`catalog`], or a test's stand-in one.
pub(crate) fn listed() -> Result<Vec<(String, String)>> {
    #[cfg(test)]
    if let Some(root) = crate::stand_in() {
        return Ok(catalog_at(&[root.join("applications")], &[]).0);
    }
    catalog()
}
pub(crate) fn launch(path: &str, cancelled: &impl Fn() -> bool) -> Result<String> {
    let session = std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some()
        && (std::env::var_os("WAYLAND_DISPLAY").is_some() || std::env::var_os("DISPLAY").is_some());
    let session = session || crate::emulated().is_some(); // recorded, not run
    #[cfg(test)]
    let session = session || crate::stand_in().is_some();
    launch_request(path, &listed()?, session, |args| {
        dispatch_unpiped(launcher(in_unit()), args, cancelled).map(|()| String::new())
    })
}
/// v9 ticket 21: opens `link` with the app that registered its scheme, as one argument.
pub(crate) fn open_link(link: &str, cancelled: &impl Fn() -> bool) -> Result<()> {
    dispatch_unpiped(launcher(in_unit()), &strings(&["open", link]), cancelled)
}
/// v9 ticket 23: whether an app opens `scheme` links. gio's sentence is in the user's language,
/// but an app is always named by its desktop file.
pub fn opens_links(scheme: &str, cancelled: &impl Fn() -> bool) -> Result<bool> {
    let args = strings(&["mime", &format!("x-scheme-handler/{scheme}")]);
    dispatch(crate::program("gio"), &args, cancelled)
        .map(|said| said.contains(".desktop"))
        .map_err(|e| format!("ask which app opens {scheme} links: {e}").into())
}
/// v9 ticket 181: the desktop IDs of the apps that open `scheme` links, the default first.
pub fn link_apps(scheme: &str, cancelled: &impl Fn() -> bool) -> Result<Vec<String>> {
    let args = strings(&["mime", &format!("x-scheme-handler/{scheme}")]);
    let said = dispatch(crate::program("gio"), &args, cancelled)
        .map_err(|e| format!("ask which app opens {scheme} links: {e}"))?;
    Ok(desktop_ids_in(&said))
}
/// The desktop IDs gio names, in order, once each; its sentences are in the user's language.
fn desktop_ids_in(said: &str) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    let words = said.split(|c: char| c.is_whitespace() || "“”\"'‘’:,;".contains(c));
    for word in words.filter(|w| w.ends_with(".desktop")) {
        if crate::mappings::valid_app_id(word) && !ids.iter().any(|id| id == word) {
            ids.push(word.to_owned());
        }
    }
    ids
}
/// `gio`, scoped inside the login service: stopping it must not half-kill Flow or apps (ticket 18).
/// Its own process group: Ctrl+C in VibeConsole's terminal must not reach the launched app.
pub(crate) fn launcher(in_unit: bool) -> Command {
    let mut command = scoped("gio", in_unit);
    process::on_its_own(&mut command);
    command
}
/// `wl-copy` forks a clipboard owner that must outlive a service stop (ticket 19) and Ctrl+C.
pub(crate) fn wl_copy(in_unit: bool) -> Command {
    let mut command = scoped("wl-copy", in_unit);
    process::on_its_own(&mut command);
    command
}
/// `gdbus call` argv for the window extension's `method` (2 s timeout: never hang a caller).
pub fn windows_call(method: &str, args: &[&str]) -> Vec<String> {
    let mut argv = strings(&[
        "call",
        "--session",
        "--timeout",
        "2",
        "--dest",
        "org.vibeconsole.Windows",
        "--object-path",
        "/org/vibeconsole/Windows",
        "--method",
    ]);
    argv.push(format!("org.vibeconsole.Windows.{method}"));
    argv.extend(args.iter().map(|a| a.to_string()));
    argv
}
/// The focused app's desktop ID from the window extension (v7 ticket 12): `Ok(None)` when
/// no app has focus, `Err` when the desktop can't tell (no extension) — never a guess.
/// ponytail: asked once per status refresh; add a focus-changed signal if that lags.
pub fn focused_app(mut gdbus: impl FnMut(&[String]) -> Result<String>) -> Result<Option<String>> {
    let reply = gdbus(&windows_call("Focused", &[]))
        .map_err(|e| format!("focused app unavailable: {e}"))?;
    // gdbus prints `('firefox.desktop',)`.
    let id = reply
        .trim()
        .strip_prefix("('")
        .and_then(|r| r.strip_suffix("',)"))
        .ok_or("focused app unavailable: unexpected reply")?;
    if id.is_empty() {
        return Ok(None);
    }
    if !crate::mappings::valid_app_id(id) {
        return Err(format!("focused app unavailable: invalid ID {id:?}").into());
    }
    Ok(Some(id.to_owned()))
}
/// The session's lock state from GNOME Shell, independent of keyboard LEDs.
pub fn caps_lock_state(mut gdbus: impl FnMut(&[String]) -> Result<String>) -> Option<bool> {
    match gdbus(&windows_call("CapsLock", &[])).ok()?.trim() {
        "(true,)" => Some(true),
        "(false,)" => Some(false),
        _ => None,
    }
}
/// v7.7 ticket 208: the focused window's title through the window extension (an older
/// extension without `FocusedTitle` answers with an error: unavailable).
pub fn focused_title(mut gdbus: impl FnMut(&[String]) -> Result<String>) -> Result<String> {
    let reply = gdbus(&windows_call("FocusedTitle", &[]))
        .map_err(|e| format!("own terminal focus unavailable: {e}"))?;
    // GVariant prints a title holding ' in double quotes; escapes stay (only equality with
    // our own plain title matters).
    let reply = reply.trim();
    reply
        .strip_prefix("('")
        .and_then(|r| r.strip_suffix("',)"))
        .or_else(|| reply.strip_prefix("(\"")?.strip_suffix("\",)"))
        .map(str::to_owned)
        .ok_or_else(|| "own terminal focus unavailable: unexpected reply".into())
}
/// v7.7 ticket 230: the running window extension's version. `Ok(None)`: it runs but is too
/// old to have `Version` (an older copy); `Err`: it doesn't answer (off, no session bus),
/// so unknown, never "older".
pub fn running_extension_version(
    mut gdbus: impl FnMut(&[String]) -> Result<String>,
) -> Result<Option<u32>> {
    match gdbus(&windows_call("Version", &[])) {
        Ok(reply) => (reply.trim().strip_prefix("(uint32 "))
            .and_then(|r| r.strip_suffix(",)"))
            .and_then(|n| n.parse().ok())
            .map(Some)
            .ok_or_else(|| format!("unexpected reply {:?}", reply.trim()).into()),
        Err(e) if e.to_string().contains("UnknownMethod") => Ok(None),
        Err(e) => Err(e),
    }
}
pub fn gdbus_output(argv: &[String]) -> Result<String> {
    let output = crate::program("gdbus").args(argv).output()?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr)
            .trim()
            .to_owned()
            .into());
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}
/// `program`, in its own transient scope when `in_unit` (VibeConsole runs as a systemd
/// service): stopping the service kills its whole group, which must not take the tmux
/// server, agents or opened terminals with it.
pub(crate) fn scoped(program: &str, in_unit: bool) -> Command {
    if !in_unit {
        return crate::program(program);
    }
    let mut command = crate::program("systemd-run");
    command.args(["--user", "--scope", "--quiet", "--collect", "--", program]);
    command
}
/// systemd sets INVOCATION_ID for every unit it starts.
pub(crate) fn in_unit() -> bool {
    std::env::var_os("INVOCATION_ID").is_some()
}
/// Key/value pairs of a desktop entry's [Desktop Entry] group.
pub(crate) fn entry_fields(text: &str) -> std::collections::HashMap<&str, &str> {
    let mut entry = false;
    let mut values = std::collections::HashMap::new();
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            entry = line == "[Desktop Entry]";
        } else if entry
            && !line.starts_with('#')
            && let Some((k, v)) = line.split_once('=')
        {
            values.insert(k.trim(), v.trim());
        }
    }
    values
}
/// argv running `tail` in the first terminal entry of `texts`: the entry's Exec program run
/// directly (no shell), then its X-ExecArg (default `-e`), then `tail` (e.g. `ATTACH`).
pub(crate) fn terminal_argv(texts: &[&str], tail: &[&str]) -> Option<Vec<String>> {
    texts.iter().find_map(|text| {
        let fields = entry_fields(text);
        if !fields
            .get("Categories")
            .is_some_and(|c| c.split(';').any(|c| c == "TerminalEmulator"))
        {
            return None;
        }
        let program = fields.get("Exec")?.split_whitespace().next()?;
        // Wrapped or quoted launchers (flatpak, env, "…") cannot reach the host tmux reliably.
        if program.contains(['=', '"', '\''])
            || program.starts_with('%')
            || ["env", "flatpak"].contains(&program.rsplit('/').next()?)
        {
            return None;
        }
        let mut argv = vec![program.to_string()];
        match fields.get("X-ExecArg") {
            Some(&"") => {}
            Some(arg) => argv.push(arg.to_string()),
            None => argv.push("-e".into()),
        }
        argv.extend(strings(tail));
        Some(argv)
    })
}
/// The installed terminal (Ptyxis first) running `tail`, detached from us.
pub fn open_terminal_running(tail: &[&str]) -> Result<()> {
    open_terminal_running_unless(tail, &|| false)
}

pub(crate) fn open_terminal_running_unless(
    tail: &[&str],
    cancelled: &dyn Fn() -> bool,
) -> Result<()> {
    let mut paths = listed()?.into_iter().map(|(_, p)| p).collect::<Vec<_>>();
    paths.sort_by_key(|p| !p.ends_with("/org.gnome.Ptyxis.desktop"));
    let texts = paths
        .iter()
        .filter_map(|p| fs::read_to_string(p).ok())
        .collect::<Vec<_>>();
    let argv = terminal_argv(&texts.iter().map(String::as_str).collect::<Vec<_>>(), tail)
        .ok_or("no terminal emulator desktop entry installed")?;
    if cancelled() {
        return Err("terminal open cancelled".into());
    }
    let mut child = process::on_its_own(&mut scoped(&argv[0], in_unit()))
        .args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("{}: {e}", argv[0]))?;
    // A terminal that fails at once is reported; one that stays open is reaped when it exits.
    thread::sleep(Duration::from_millis(300));
    if let Some(status) = child.try_wait()? {
        if !status.success() {
            return Err(format!("{} exited: {status}", argv[0]).into());
        }
    } else {
        thread::spawn(move || child.wait());
    }
    Ok(())
}
/// `wl-paste` reads the primary selection or the clipboard as text (`--type text`: an image
/// alone fails), with room for 20,000 characters of up to 4 bytes and no more.
pub(crate) fn wl_paste(primary: bool, cancelled: &dyn Fn() -> bool) -> Result<Vec<u8>> {
    let mut args = strings(&["--no-newline", "--type", "text"]);
    if primary {
        args.push("--primary".into());
    }
    let limit = MAX_PASTED_CHARS * 4;
    dispatch_bytes(
        crate::program("wl-paste"),
        &args,
        &cancelled,
        limit,
        DISPATCH_LIMIT,
    )
}

#[cfg(test)]
mod front_tests {
    /// v9 ticket 181: gio's sentences are in the user's language; only desktop IDs are taken.
    #[test]
    fn the_apps_that_open_a_scheme_are_read_from_gio_by_desktop_id() {
        let said = "Standardanwendung für „x-scheme-handler/codex“: chatgpt.desktop\n\
                    Registrierte Anwendungen:\n\tchatgpt.desktop\n\t'com.openai.Codex.desktop'\n\
                    Empfohlene Anwendungen:\n\tchatgpt.desktop\n";
        assert_eq!(
            super::desktop_ids_in(said),
            ["chatgpt.desktop", "com.openai.Codex.desktop"]
        );
        assert!(super::desktop_ids_in("No default applications for x").is_empty());
        assert!(super::desktop_ids_in("Default: a;b.desktop").contains(&"b.desktop".into()));
    }
}

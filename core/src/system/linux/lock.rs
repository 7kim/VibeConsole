//! Whether the screen is locked, and locking it. logind is every desktop's; the screensaver
//! names are GNOME's own.
use super::desktop::{BUS, bus_monitor};
use crate::Result;
use crate::actions::strings;

/// Whether GNOME's screen is locked (v9 ticket 39 asks it too).
pub const SCREEN_LOCK: [&str; 11] = [
    BUS,
    "call",
    "--session",
    "--timeout",
    "2",
    "--dest",
    "org.gnome.ScreenSaver",
    "--object-path",
    "/org/gnome/ScreenSaver",
    "--method",
    "org.gnome.ScreenSaver.GetActive",
];
/// v9 ticket 47: GNOME's lock signals, one a line; it ends with this process, however that ends.
pub fn watch() -> std::process::Command {
    let mut command = bus_monitor("org.gnome.ScreenSaver", "/org/gnome/ScreenSaver");
    super::process::ends_with_us(&mut command);
    command
}
/// v9 ticket 14: locks the screen: logind asks whatever desktop runs, then GNOME is asked
/// itself, as before. Both work from the login service, which has no session of its own for
/// `loginctl lock-session` to lock. Only GNOME's answer proves the lock; logind's says it was asked.
pub(crate) fn lock_screen(
    run: &mut dyn FnMut(&str, &[String]) -> Result<String>,
) -> Result<String> {
    let asked = run(BUS, &strings(&LOGIND_DISPLAY[1..]))
        .map_err(|e| e.to_string())
        .and_then(|reply| display_session(&reply).map(str::to_owned))
        .and_then(|session| {
            let call = strings(&[
                "call",
                "--system",
                "--timeout",
                "2",
                "--dest",
                "org.freedesktop.login1",
                "--object-path",
                &session,
                "--method",
                "org.freedesktop.login1.Session.Lock",
            ]);
            run(BUS, &call).map_err(|e| e.to_string())
        });
    let gnome = strings(&[
        "call",
        "--session",
        "--dest",
        "org.gnome.ScreenSaver",
        "--object-path",
        "/org/gnome/ScreenSaver",
        "--method",
        "org.gnome.ScreenSaver.Lock",
    ]);
    match (run(BUS, &gnome), asked) {
        (Ok(_), _) => Ok("done".into()),
        (Err(e), Ok(_)) => Ok(format!(
            "asked through logind, but the desktop didn't confirm it locked: {e}"
        )),
        (Err(e), Err(logind)) => Err(format!("{e}; logind: {logind}").into()),
    }
}
/// v9 ticket 48: `user/self`'s display session, from the system bus (the login service has
/// no session of its own, so `session/auto` would name none).
pub(crate) const LOGIND_DISPLAY: [&str; 13] = [
    BUS,
    "call",
    "--system",
    "--timeout",
    "2",
    "--dest",
    "org.freedesktop.login1",
    "--object-path",
    "/org/freedesktop/login1/user/self",
    "--method",
    "org.freedesktop.DBus.Properties.Get",
    "org.freedesktop.login1.User",
    "Display",
];
pub(crate) const LOGIND_SESSIONS: &str = "/org/freedesktop/login1/session/";
/// The session path in Display's reply, `(<('2', objectpath '/org/…/session/_32')>,)`, used
/// only when it is one plain name under [`LOGIND_SESSIONS`].
pub(crate) fn display_session(reply: &str) -> std::result::Result<&str, String> {
    let path = (reply.trim().strip_prefix("(<('"))
        .and_then(|rest| rest.split_once("', objectpath '"))
        .and_then(|(_, rest)| rest.strip_suffix("')>,)"))
        .ok_or("unknown Display answer")?;
    let name = path
        .strip_prefix(LOGIND_SESSIONS)
        .ok_or("no display session")?;
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err("no display session".into());
    }
    Ok(path)
}
/// logind's LockedHint for the user's display session; an error says why there is none.
/// Review: a display session that isn't the active one on its seat (another user switched
/// to, a greeter) counts as locked: keys would land in a session the user isn't in.
/// v9 ticket 59: `session` remembers the path between asks (with how many asks it answered),
/// so an ask runs `busctl` alone. It is trusted only while it says active and unlocked; any
/// other answer (gone, unknown, locked, inactive) forgets it and Display is read again in the
/// same ask. Review: and only for [`REMEMBERED_ASKS`], so a Display that moved to another
/// session while the old one stays active (another seat, a remote login) is read within 5 s.
pub fn logind_locked(
    run: &mut dyn FnMut(&[&str]) -> Result<String>,
    session: &mut Option<(String, u8)>,
) -> std::result::Result<bool, String> {
    if let Some((path, asks)) = session.take()
        && asks < REMEMBERED_ASKS
        && session_locked(run, &path) == Ok(false)
    {
        *session = Some((path, asks + 1));
        return Ok(false);
    }
    let reply = run(&LOGIND_DISPLAY).map_err(|e| e.to_string())?;
    let path = display_session(&reply)?;
    let locked = session_locked(run, path)?;
    if !locked {
        *session = Some((path.to_owned(), 1));
    }
    Ok(locked)
}
/// v9 ticket 59 review: the asks one Display reading answers (10 × STATUS_EVERY: 5 s).
pub(crate) const REMEMBERED_ASKS: u8 = 10;
/// Active and LockedHint of one display session (a path [`display_session`] passed).
pub(crate) fn session_locked(
    run: &mut dyn FnMut(&[&str]) -> Result<String>,
    session: &str,
) -> std::result::Result<bool, String> {
    // Review: busctl prints one typed value a line, so no string property can pass for one.
    let both = [
        "busctl",
        "--system",
        "--timeout=2",
        "get-property",
        "org.freedesktop.login1",
        session,
        "org.freedesktop.login1.Session",
        "Active",
        "LockedHint",
    ];
    let reply = run(&both).map_err(|e| e.to_string())?;
    match reply.lines().map(str::trim).collect::<Vec<_>>()[..] {
        ["b false", "b true" | "b false"] => Ok(true),
        ["b true", "b true"] => Ok(true),
        ["b true", "b false"] => Ok(false),
        _ => Err("unknown session answer".into()),
    }
}

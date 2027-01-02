//! v7.9 ticket 333: keys picked on the user's own keyboard. The window extension catches only
//! those keys and sends each press over a socket of this session's, so the keyboard is never taken
//! over. The release is read from the keyboard itself: GNOME doesn't report it when Ctrl or
//! Shift is down by then, and a held key would stick. The extension lets go when the socket closes: on pause, quit
//! and error, and also when VibeConsole crashes.
use crate::Result;
use std::collections::HashMap;
use std::io::{ErrorKind, Read};
use std::time::{Duration, Instant};
use vibeconsole_core::button_devices::{IsDown, on_device};
use vibeconsole_core::key::Key;
use vibeconsole_core::system::sockets::UnixStream;

/// The picked keys being caught. Dropping it gives them back.
pub struct Caught {
    /// The keys asked for, and those another shortcut already has.
    pub asked: Vec<u16>,
    pub refused: Vec<u16>,
    stream: UnixStream,
    pending: Vec<u8>,
    /// The presses read and not yet drained, each with its input device.
    pressed: Vec<(u16, String)>,
    /// The keys down, with the input device each was pressed on.
    down: HashMap<u16, String>,
    /// Whether a key is down on an input device now; a device that can't be read has none
    /// down, so its presses are taps.
    is_down: IsDown,
}

pub type Catch = Box<dyn FnMut(&[u16]) -> Result<Caught>>;

impl Caught {
    pub fn new(asked: &[u16], caught: &[u16], stream: UnixStream, is_down: IsDown) -> Result<Self> {
        stream.set_nonblocking(true)?;
        Ok(Self {
            asked: asked.to_vec(),
            refused: (asked.iter().copied())
                .filter(|key| !caught.contains(key))
                .collect(),
            stream,
            pending: Vec::new(),
            pressed: Vec::new(),
            down: HashMap::new(),
            is_down,
        })
    }

    /// Reads what the extension sent; false: it let go.
    fn read(&mut self) -> Result<bool> {
        let mut buffer = [0; 4096];
        let mut open = true;
        // Bounded, so a flood can't hold the session's loop.
        for _ in 0..16 {
            match self.stream.read(&mut buffer) {
                Ok(0) => {
                    open = false;
                    break;
                }
                Ok(n) => self.pending.extend(&buffer[..n]),
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) if e.kind() == ErrorKind::ConnectionReset => {
                    open = false;
                    break;
                }
                Err(e) => return Err(e.into()),
            }
        }
        let whole = (self.pending.iter().rposition(|b| *b == b'\n')).map_or(0, |i| i + 1);
        for line in String::from_utf8(self.pending.drain(..whole).collect())?.lines() {
            let (key, node) = event(line)
                .filter(|(key, _)| self.asked.contains(key))
                .ok_or_else(|| format!("unexpected line from the window extension: {line:?}"))?;
            // A key VibeConsole sends itself never fires a picked key.
            if !vibeconsole_core::button_devices::own_output(node) {
                self.pressed.push((key, node.into()));
            }
        }
        if self.pending.len() > 4096 {
            return Err("unexpected data from the window extension".into());
        }
        Ok(open)
    }

    /// The presses and releases since the last call, as (key code, down). None: the extension
    /// let go (the screen locked, it was turned off, or GNOME Shell stopped).
    pub fn drain(&mut self) -> Result<Option<Vec<(u16, bool)>>> {
        if !self.read()? {
            return Ok(None);
        }
        let mut keys = Vec::new();
        for (key, node) in self.pressed.drain(..) {
            if self.down.insert(key, node).is_some() {
                keys.push((key, false)); // let go and pressed again since the last call
            }
            keys.push((key, true));
        }
        self.down.retain(|key, node| {
            let down = (self.is_down)(node, *key);
            if !down {
                keys.push((*key, false));
            }
            down
        });
        Ok(Some(keys))
    }

    /// The extension let go of this catch and made `new`: goes on with it. Presses it sent
    /// before that and the keys still down are kept, so none is lost or sticks.
    fn take_over(&mut self, new: Self) -> Result<()> {
        self.read()?;
        self.asked = new.asked;
        self.refused = new.refused;
        self.stream = new.stream;
        self.pending.clear();
        Ok(())
    }
}

/// How long after VibeConsole pressed a picked key itself that key is caught again: GNOME must
/// have handled the press by then.
const CATCH_AGAIN: Duration = Duration::from_millis(250);

/// The catch, shared by the session and its keyboard output (v9 ticket 117): the desktop
/// catches a picked key whichever keyboard sends it, VibeConsole's own too. So VibeConsole takes
/// a key out of the catch before pressing it itself, and catches it again after.
pub struct Picked {
    pub catch: Catch,
    pub caught: Option<Caught>,
    /// The keys taken out of the catch, each with when VibeConsole last pressed it.
    pub freed: Vec<(u16, Instant)>,
    /// A catch VibeConsole let go because the desktop didn't answer.
    lost: Option<Lost>,
}

/// The keys that were down, for the session to release, and how long until the next try.
pub struct Lost {
    pub down: Vec<u16>,
    pub wait: Duration,
}

/// The slower GNOME Shell answers, the longer until it is asked again.
pub fn next_try(asked: Instant) -> Duration {
    Duration::from_secs(2).max(asked.elapsed() * 10)
}

impl Picked {
    pub fn new(catch: Catch) -> Self {
        Self {
            catch,
            caught: None,
            freed: Vec::new(),
            lost: None,
        }
    }

    /// The desktop gets every key back. Whether any was caught.
    pub fn let_go(&mut self) -> bool {
        self.freed.clear();
        let lost = self.lost.take().is_some();
        self.caught.take().is_some() || lost
    }

    pub fn take_lost(&mut self) -> Option<Lost> {
        self.lost.take()
    }

    /// Whether a picked key is down on the user's own keyboard.
    pub fn any_down(&self) -> bool {
        (self.caught.as_ref()).is_some_and(|c| !c.down.is_empty() || !c.pressed.is_empty())
    }

    /// Whether the catch, with the keys taken out of it for now, is for exactly `keys` (sorted).
    pub fn is_for(&self, keys: &[u16]) -> bool {
        self.caught.as_ref().is_some_and(|caught| {
            let freed = self.freed.iter().map(|(key, _)| *key);
            let mut all: Vec<_> = caught.asked.iter().copied().chain(freed).collect();
            all.sort_unstable();
            all == keys
        })
    }

    /// Before VibeConsole presses `keys`: when it returns, the desktop catches none of them.
    pub fn give_back(&mut self, keys: &[Key]) -> Result<()> {
        let Some(caught) = &self.caught else {
            return Ok(());
        };
        let own = |key: &u16| keys.contains(&Key(*key));
        let (out, rest): (Vec<u16>, Vec<u16>) = caught.asked.iter().partition(|key| own(key));
        if !out.is_empty() {
            self.ask(&rest)?;
        }
        let now = Instant::now();
        self.freed.extend(out.into_iter().map(|key| (key, now)));
        for (_, at) in self.freed.iter_mut().filter(|(key, _)| own(key)) {
            *at = now;
        }
        Ok(())
    }

    /// Catches each key given back again, once VibeConsole doesn't hold it (`held`) and GNOME
    /// has seen its last press.
    pub fn catch_again(&mut self, held: impl Fn(Key) -> bool) -> Result<()> {
        let due = |(key, at): &(u16, Instant)| at.elapsed() >= CATCH_AGAIN && !held(Key(*key));
        let (again, freed): (Vec<_>, Vec<_>) = self.freed.iter().copied().partition(due);
        if again.is_empty() {
            return Ok(());
        }
        let mut keys: Vec<_> = again.iter().map(|(key, _)| *key).collect();
        keys.extend(self.caught.iter().flat_map(|caught| &caught.asked));
        keys.sort_unstable();
        self.freed = freed;
        self.ask(&keys)
    }

    /// Asks for `keys` in place of the catch there is: the extension lets go of that one
    /// before it answers. On an error the whole catch is let go (its socket closes), and the
    /// session makes it again later.
    fn ask(&mut self, keys: &[u16]) -> Result<()> {
        let Some(caught) = &mut self.caught else {
            return Ok(());
        };
        let started = Instant::now();
        let asked = (self.catch)(keys).and_then(|new| caught.take_over(new));
        if asked.is_err() {
            self.lost = Some(Lost {
                down: caught.down.keys().copied().collect(),
                wait: next_try(started),
            });
            self.caught = None;
            self.freed.clear();
        }
        asked
    }
}

/// A press: `<key code> <input device node, or - when GNOME names none>`
fn event(line: &str) -> Option<(u16, &str)> {
    let (key, node) = line.split_once(' ')?;
    Some((key.parse().ok()?, node))
}

/// Asks the running window extension to catch `keys`, and nothing else.
#[cfg_attr(test, allow(dead_code))] // tests pass a folder to `catch_in`
pub fn catch(keys: &[u16]) -> Result<Caught> {
    if vibeconsole_core::emulated().is_some() {
        return Err("not in an emulated run".into());
    }
    catch_in(&crate::status::state_dir()?, keys)
}

fn catch_in(dir: &std::path::Path, keys: &[u16]) -> Result<Caught> {
    catch_with(dir, keys, crate::actions::gdbus_output)
}

fn catch_with(
    dir: &std::path::Path,
    keys: &[u16],
    gdbus: impl FnMut(&[String]) -> Result<String>,
) -> Result<Caught> {
    crate::control_socket::private_dir(dir)?;
    let path = dir.join(format!("keys-{}.sock", std::process::id()));
    let pending = dir.join(format!(".keys-{}.sock", std::process::id()));
    for leftover in [&path, &pending] {
        match std::fs::remove_file(leftover) {
            Err(e) if e.kind() != ErrorKind::NotFound => {
                return Err(format!("keyboard keys socket: {e}").into());
            }
            _ => {}
        }
    }
    // Bind under a private name, chmod, then rename so `keys-<pid>.sock` never appears
    // with the umask-dependent mode `bind` gives a new Unix socket.
    let listener = crate::control_socket::bind_published(&path, "keyboard keys socket")?;
    let asked = (|| {
        listener.set_nonblocking(true)?;
        let text = path.to_str().ok_or("the runtime folder isn't valid text")?;
        ask(keys, text, gdbus)
    })();
    // The extension has connected by the time it replies; the path is needed no more.
    let removed = std::fs::remove_file(&path);
    let caught = asked?;
    removed?;
    let (stream, _) = listener
        .accept()
        .map_err(|e| format!("the window extension didn't connect: {e}"))?;
    Caught::new(keys, &caught, stream, on_device())
}

fn ask(
    keys: &[u16],
    socket: &str,
    mut gdbus: impl FnMut(&[String]) -> Result<String>,
) -> Result<Vec<u16>> {
    let list = keys.iter().map(u16::to_string).collect::<Vec<_>>();
    let call =
        crate::actions::windows_call("CatchKeys", &[&format!("[{}]", list.join(", ")), socket]);
    let reply = gdbus(&call).map_err(|e| {
        let said = e.to_string();
        if said.contains("UnknownMethod") {
            "the running window extension is older; log out and in once".into()
        } else if said.contains("ServiceUnknown") || said.contains("NameHasNoOwner") {
            "the window extension isn't running".into()
        } else {
            e
        }
    })?;
    // `([uint32 71, 72],)`, or `(@au [],)` when none could be caught.
    let inside = (reply.trim().strip_suffix("],)"))
        .and_then(|r| r.split_once('['))
        .map(|(_, inside)| inside.trim_start_matches("uint32 "))
        .ok_or_else(|| format!("unexpected reply {:?}", reply.trim()))?;
    (inside.split(", ").filter(|k| !k.is_empty()))
        .map(|k| {
            k.parse()
                .map_err(|_| format!("unexpected reply {:?}", reply.trim()).into())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;
    use std::fs::{self, DirBuilder};
    use std::io::Write;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn scratch() -> PathBuf {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "vibeconsole-keys-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        DirBuilder::new().mode(0o700).create(&dir).unwrap();
        dir
    }

    fn mode(path: &Path) -> u32 {
        fs::symlink_metadata(path).unwrap().permissions().mode() & 0o777
    }

    /// Directory events, so the test can see whether `keys-….sock` was created in place.
    struct Watch {
        fd: i32,
    }

    impl Watch {
        fn new(dir: &Path) -> Self {
            let fd = unsafe { libc::inotify_init1(libc::IN_CLOEXEC | libc::IN_NONBLOCK) };
            assert!(fd >= 0, "inotify: {}", std::io::Error::last_os_error());
            let path = CString::new(dir.as_os_str().as_bytes()).unwrap();
            let wd = unsafe {
                libc::inotify_add_watch(
                    fd,
                    path.as_ptr(),
                    libc::IN_CREATE | libc::IN_MOVED_TO | libc::IN_ATTRIB | libc::IN_DELETE,
                )
            };
            assert!(
                wd >= 0,
                "inotify watch: {}",
                std::io::Error::last_os_error()
            );
            Self { fd }
        }

        fn events(&self) -> Vec<(u32, String)> {
            let mut buf = [0u8; 4096];
            let mut found = Vec::new();
            loop {
                let n = unsafe { libc::read(self.fd, buf.as_mut_ptr().cast(), buf.len()) };
                if n <= 0 {
                    break;
                }
                let mut at = 0;
                while at + 16 <= n as usize {
                    let event_mask = u32::from_ne_bytes(buf[at + 4..at + 8].try_into().unwrap());
                    let len =
                        u32::from_ne_bytes(buf[at + 12..at + 16].try_into().unwrap()) as usize;
                    let name_at = at + 16;
                    let name_end = name_at + len;
                    if name_end > n as usize {
                        break;
                    }
                    let raw = &buf[name_at..name_end];
                    let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
                    found.push((
                        event_mask,
                        String::from_utf8_lossy(&raw[..end]).into_owned(),
                    ));
                    at = name_end;
                }
            }
            found
        }
    }

    impl Drop for Watch {
        fn drop(&mut self) {
            unsafe { libc::close(self.fd) };
        }
    }

    /// The extension is given `keys-<pid>.sock`, and that name is never created with the
    /// umask-dependent bind mode: it appears only after the socket is owner-only.
    #[test]
    fn catch_keeps_the_keys_socket_private_until_the_extension_connects() {
        let runtime = scratch();
        let dir = runtime.join("vibeconsole");
        DirBuilder::new().mode(0o700).create(&dir).unwrap();
        let watch = Watch::new(&dir);
        let public = format!("keys-{}.sock", std::process::id());
        let mut client = None;
        let caught = catch_with(&dir, &[67], |call| {
            let socket = call.last().expect("CatchKeys names a socket").clone();
            assert_eq!(
                Path::new(&socket).file_name().and_then(|n| n.to_str()),
                Some(public.as_str()),
                "the extension is given the final socket name"
            );
            assert_eq!(mode(Path::new(&socket)), 0o600, "keys socket");
            client = Some(UnixStream::connect(&socket).expect("connect to keys socket"));
            Ok("([uint32 67],)\n".into())
        })
        .expect("catch keys");
        assert_eq!(caught.asked, [67]);
        let events = watch.events();
        assert!(
            !events
                .iter()
                .any(|(mask, name)| mask & libc::IN_CREATE != 0 && name == &public),
            "keys socket was created at its public name: {events:?}"
        );
        assert!(
            events
                .iter()
                .any(|(mask, name)| mask & libc::IN_MOVED_TO != 0 && name == &public),
            "keys socket never appeared under its public name: {events:?}"
        );
        assert!(!dir.join(&public).exists());
        assert!(!dir.join(format!(".{public}")).exists());
        drop(client);
        drop(caught);
        fs::remove_dir_all(&runtime).unwrap();
    }

    #[test]
    fn the_extension_is_asked_for_only_the_picked_keys_and_its_refusals_are_named() {
        let mut seen = Vec::new();
        let caught = ask(&[67, 71], "/run/user/1/vibeconsole/keys-1.sock", |call| {
            seen = call[call.len() - 3..].to_vec();
            Ok("([uint32 71],)\n".into())
        })
        .unwrap();
        assert_eq!(
            seen,
            [
                "org.vibeconsole.Windows.CatchKeys",
                "[67, 71]",
                "/run/user/1/vibeconsole/keys-1.sock"
            ]
        );
        let (ours, _theirs) = UnixStream::pair().unwrap();
        let ours = Caught::new(&[67, 71], &caught, ours, on_device()).unwrap();
        assert_eq!(ours.refused, [67]);
        assert!(
            ask(&[67], "/x", |_| Ok("(@au [],)".into()))
                .unwrap()
                .is_empty()
        );
        for (said, shown) in [
            (
                "GDBus.Error:org.freedesktop.DBus.Error.UnknownMethod: no",
                "log out and in once",
            ),
            (
                "GDBus.Error:org.freedesktop.DBus.Error.ServiceUnknown: no",
                "isn't running",
            ),
        ] {
            let error = ask(&[67], "/x", |_| Err(said.into())).unwrap_err();
            assert!(error.to_string().contains(shown), "{error}");
        }
        assert!(ask(&[67], "/x", |_| Ok("()".into())).is_err());
    }

    /// The VibeConsole end of `scripts/emulate/check-keyboard-keys.py`, which runs it in an
    /// isolated GNOME: catches 1, F9 and Numpad 7 for real and prints what arrives, until killed.
    #[test]
    #[ignore = "run by scripts/emulate/check-keyboard-keys.py in an isolated GNOME"]
    fn catches_in_an_isolated_gnome() {
        assert!(std::env::var_os("VIBECONSOLE_ISOLATED_GNOME").is_some());
        let runtime = std::env::var_os("XDG_RUNTIME_DIR").unwrap();
        let dir = std::path::Path::new(&runtime).join("vibeconsole");
        let mut caught = catch_in(&dir, &[2, 67, 71]).unwrap();
        println!("CATCHING refused={:?}", caught.refused);
        let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
        // The check asks for a key back, as before VibeConsole presses it itself.
        let asked = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::stdin().lines() {
                let _ = asked.0.send(line.unwrap());
            }
        });
        while std::time::Instant::now() < until {
            if let Ok(line) = asked.1.try_recv() {
                let keys: Vec<u16> = line.split(' ').map(|k| k.parse().unwrap()).collect();
                caught.take_over(catch_in(&dir, &keys).unwrap()).unwrap();
                println!("ASKED {line}");
            }
            match caught.drain().unwrap() {
                Some(keys) => {
                    for (key, down) in keys {
                        println!("KEY {key} {}", if down { "down" } else { "up" });
                    }
                }
                None => return println!("LET GO"),
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    fn half_a_line_waits_a_wrong_line_is_refused_and_a_closed_socket_is_seen() {
        let (ours, mut theirs) = UnixStream::pair().unwrap();
        let held = std::rc::Rc::new(std::cell::Cell::new(true));
        let is_down = std::rc::Rc::clone(&held);
        let state = Box::new(move |node: &str, _| node == "/dev/input/event-a" && is_down.get());
        let mut caught = Caught::new(&[67, 71], &[67, 71], ours, state).unwrap();
        theirs.write_all(b"71 /dev/input/event-a\n67 ").unwrap();
        assert_eq!(caught.drain().unwrap().unwrap(), [(71, true)]);
        assert_eq!(caught.drain().unwrap().unwrap(), [], "still held");
        // Let go and pressed again between two calls.
        theirs.write_all(b"-\n71 /dev/input/event-a\n").unwrap();
        let keys = caught.drain().unwrap().unwrap();
        let tapped = [(67, true), (71, false), (71, true), (67, false)];
        assert_eq!(
            keys, tapped,
            "a device that can't be read: a tap, never stuck"
        );
        // The keyboard says it's up, whatever GNOME makes of Ctrl or Shift being down.
        held.set(false);
        assert_eq!(caught.drain().unwrap().unwrap(), [(71, false)]);
        assert_eq!(caught.drain().unwrap().unwrap(), []);
        theirs.write_all(b"30 -\n").unwrap();
        assert!(caught.drain().is_err(), "a key that wasn't picked");
        drop(theirs);
        assert!(caught.drain().unwrap().is_none());
    }
}

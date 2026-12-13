use crate::Result;
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
#[cfg(not(test))]
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use vibeconsole_core::{
    actions,
    listen_probe::{FIRST, QUIET},
};

const MAX_BYTES: usize = 80_000;
const REVIEW_LIMIT: Duration = Duration::from_secs(120);
const FOCUS_WAIT: Duration = Duration::from_secs(3);

pub struct Listener {
    socket: UnixListener,
    path: PathBuf,
    pub title: String,
    pub previous: String,
    pub stream: Option<UnixStream>,
    pub deadline: Instant,
    pub next_focus_check: Instant,
    pub review_ready: bool,
    bytes: Vec<u8>,
}

fn runtime() -> Result<PathBuf> {
    let path = vibeconsole_core::status::state_dir()?;
    let dir = path
        .parent()
        .filter(|p| p.is_absolute())
        .ok_or("invalid runtime directory")?;
    let meta = std::fs::symlink_metadata(dir)?;
    // SAFETY: geteuid has no preconditions.
    if !meta.is_dir() || meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
        return Err("the runtime directory must be private and owned by this user".into());
    }
    Ok(dir.to_owned())
}

impl Listener {
    #[cfg(not(test))]
    pub fn open(previous: String, agent: &str, review: bool) -> Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = format!(
            "{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let path = runtime()?.join(format!("vibeconsole-listen-{id}"));
        let now = Instant::now();
        let listener = Self {
            socket: UnixListener::bind(&path)?,
            path,
            title: format!("VibeConsole listening {id}"),
            previous,
            stream: None,
            bytes: Vec::new(),
            deadline: now + FOCUS_WAIT,
            next_focus_check: now,
            review_ready: false,
        };
        listener.socket.set_nonblocking(true)?;
        let exe = std::env::current_exe()?;
        actions::open_terminal_running(&[
            exe.to_str().ok_or("executable path is not text")?,
            "listen",
            &listener.title,
            listener.path.to_str().ok_or("socket path is not text")?,
            agent,
            &listener.previous,
            if review { "review" } else { "send" },
        ])?;
        Ok(listener)
    }

    #[cfg(test)]
    pub fn fixture(dir: &Path, title: &str, previous: &str) -> (Self, UnixStream) {
        let path = dir.join("listener.sock");
        let socket = UnixListener::bind(&path).unwrap();
        socket.set_nonblocking(true).unwrap();
        let peer = UnixStream::connect(&path).unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        let now = Instant::now();
        (
            Self {
                socket,
                path,
                title: title.into(),
                previous: previous.into(),
                stream: None,
                deadline: now + FOCUS_WAIT,
                next_focus_check: now,
                review_ready: false,
                bytes: Vec::new(),
            },
            peer,
        )
    }

    pub fn connect(&mut self) -> Result<bool> {
        if self.stream.is_none() {
            match self.socket.accept() {
                Ok((stream, _)) => {
                    stream.set_nonblocking(true)?;
                    self.stream = Some(stream);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(false),
                Err(e) => return Err(e.into()),
            }
        }
        Ok(true)
    }

    pub fn command(&mut self, byte: u8) -> Result<()> {
        self.stream
            .as_mut()
            .ok_or("listening window is unavailable")?
            .write_all(&[byte])?;
        Ok(())
    }

    pub fn result(&mut self) -> Result<Option<Outcome>> {
        let mut chunk = [0; 4096];
        let Some(stream) = &mut self.stream else {
            return Ok(None);
        };
        loop {
            match stream.read(&mut chunk) {
                Ok(0) => {
                    return Ok(Some(match self.bytes.split_first() {
                        Some((b's', text)) if !text.is_empty() => {
                            Outcome::Send(actions::dictated_text(text.to_vec())?)
                        }
                        Some((b'n', [])) => Outcome::Empty,
                        Some((b'b', [])) => Outcome::Cancelled,
                        Some((b'e', [])) => {
                            return Err("listening window rejected the dictated text".into());
                        }
                        _ => return Err("listening window closed without a result".into()),
                    }));
                }
                Ok(n) if self.bytes.len() + n <= MAX_BYTES + 2 => {
                    let ready = self.bytes.is_empty() && !self.review_ready && chunk[0] == b'v';
                    self.review_ready |= ready;
                    self.bytes.extend(&chunk[usize::from(ready)..n]);
                    if self.bytes.len() > MAX_BYTES + 1 {
                        return Err("dictated text is too long".into());
                    }
                }
                Ok(_) => return Err("dictated text is too long".into()),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(None),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.into()),
            }
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

pub enum Outcome {
    Send(String),
    Cancelled,
    Empty,
}

struct Capture {
    released: Option<Instant>,
    last_text: Option<Instant>,
    bytes: Vec<u8>,
    review: bool,
}

impl Capture {
    fn ready(&self, now: Instant) -> Option<Outcome> {
        let released = self.released?;
        let Some(last_text) = self.last_text else {
            return (now >= released + FIRST).then_some(Outcome::Empty);
        };
        if now >= released + REVIEW_LIMIT {
            return Some(Outcome::Cancelled);
        }
        if !self.review && now >= released.max(last_text) + QUIET {
            return Some(self.send());
        }
        None
    }

    fn send(&self) -> Outcome {
        if self.bytes.iter().all(u8::is_ascii_whitespace) {
            return Outcome::Empty;
        }
        match actions::dictated_text(self.bytes.clone()) {
            Ok(text) => Outcome::Send(text),
            Err(_) => Outcome::Cancelled,
        }
    }

    fn review_ready(&self, now: Instant) -> bool {
        self.review
            && self
                .released
                .zip(self.last_text)
                .is_some_and(|(release, text)| now >= release.max(text) + QUIET)
    }
}

fn finish(mut stream: UnixStream, outcome: Outcome) -> Result<()> {
    match outcome {
        Outcome::Send(text) => {
            stream.write_all(b"s")?;
            stream.write_all(text.as_bytes())?;
        }
        Outcome::Cancelled => stream.write_all(b"b")?,
        Outcome::Empty => stream.write_all(b"n")?,
    }
    Ok(())
}

pub fn window(title: &str, path: &str, agent: &str, previous: &str, mode: &str) -> Result<()> {
    let path = Path::new(path);
    let id = title
        .strip_prefix("VibeConsole listening ")
        .ok_or("invalid listening title")?;
    if id.is_empty()
        || !id.bytes().all(|b| b.is_ascii_digit() || b == b'-')
        || path != runtime()?.join(format!("vibeconsole-listen-{id}"))
        || !vibeconsole_core::mappings::simple_name(agent)
        || !matches!(mode, "review" | "send")
    {
        return Err("invalid listening window arguments".into());
    }
    let mut out = io::stdout().lock();
    // SAFETY: tcgetattr initializes the termios structure for stdin on success.
    let mut original: libc::termios = unsafe { std::mem::zeroed() };
    if unsafe { libc::tcgetattr(0, &mut original) } != 0 {
        return Err("listening window requires a terminal".into());
    }
    let mut raw = original;
    // SAFETY: termios was populated above. The original is restored after capture.
    unsafe { libc::cfmakeraw(&mut raw) };
    if unsafe { libc::tcsetattr(0, libc::TCSANOW, &raw) } != 0 {
        return Err(io::Error::last_os_error().into());
    }
    let result = (|| -> Result<()> {
        // Alternate screen keeps dictated text out of the terminal's scrollback.
        write!(
            out,
            "\x1b]2;{title}\x07\x1b[?1049hTell {agent}\r\nListening… let go to stop.\r\n\r\n"
        )?;
        out.flush()?;
        // The parent's focus check starts only after the title has been written.
        let mut stream = UnixStream::connect(path)?;
        let mut command = [0];
        stream.set_read_timeout(Some(FOCUS_WAIT * 2))?;
        stream.read_exact(&mut command)?;
        if command != [b's'] {
            return Ok(());
        }
        stream.set_read_timeout(None)?;
        let mut capture = Capture {
            released: None,
            last_text: None,
            bytes: Vec::new(),
            review: mode == "review",
        };
        let mut reviewing = false;
        loop {
            let now = Instant::now();
            if let Some(outcome) = capture.ready(now) {
                return finish(stream, outcome);
            }
            if !reviewing && capture.review_ready(now) {
                reviewing = true;
                write!(out, "\r\n\r\nA / Enter · Send    B / Esc · Cancel\r\n")?;
                out.flush()?;
                stream.write_all(b"v")?;
            }
            let mut fds = [
                libc::pollfd {
                    fd: stream.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
                libc::pollfd {
                    fd: 0,
                    events: libc::POLLIN,
                    revents: 0,
                },
            ];
            // SAFETY: fds contains two initialized descriptors.
            if unsafe { libc::poll(fds.as_mut_ptr(), 2, 40) } < 0 {
                let e = io::Error::last_os_error();
                if e.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(e.into());
            }
            if fds[0].revents != 0 {
                match stream.read(&mut command)? {
                    0 => {
                        let began = Instant::now();
                        while began.elapsed() < QUIET {
                            let mut stdin = libc::pollfd {
                                fd: 0,
                                events: libc::POLLIN,
                                revents: 0,
                            };
                            // SAFETY: stdin points to one initialized descriptor.
                            if unsafe { libc::poll(&mut stdin, 1, 40) } > 0 {
                                let mut discard = [0; 4096];
                                if io::stdin().read(&mut discard)? == 0 {
                                    break;
                                }
                            }
                        }
                        if actions::focused_title(actions::gdbus_output)
                            .is_ok_and(|focused| focused == title)
                        {
                            vibeconsole_core::listen_probe::activate_title(
                                previous,
                                actions::gdbus_output,
                            )?;
                        }
                        return Ok(());
                    }
                    _ if command == [b'r'] => capture.released = Some(Instant::now()),
                    _ => return Ok(()),
                }
            }
            if fds[1].revents != 0 {
                let mut bytes = [0; 4096];
                let n = io::stdin().read(&mut bytes)?;
                match &bytes[..n] {
                    [] => return Ok(()),
                    [0x1b] | [0x03] if reviewing => return finish(stream, Outcome::Cancelled),
                    [b'\r'] if reviewing => return finish(stream, capture.send()),
                    [0x1b] | [0x03] | [b'\r'] => continue,
                    _ if reviewing => continue,
                    chunk if capture.bytes.len() + chunk.len() <= MAX_BYTES => {
                        // The terminal can coalesce Enter with the last pasted bytes.
                        capture
                            .bytes
                            .extend(chunk.iter().copied().filter(|&byte| byte != b'\r'));
                        capture.last_text = Some(Instant::now());
                        for c in String::from_utf8_lossy(chunk).chars() {
                            match c {
                                '\n' => out.write_all(b"\r\n")?,
                                '\t' => out.write_all(b"\t")?,
                                c if !c.is_control() => write!(out, "{c}")?,
                                _ => {}
                            }
                        }
                        out.flush()?;
                    }
                    _ => {
                        stream.write_all(b"e")?;
                        return Ok(());
                    }
                }
            }
        }
    })();
    // SAFETY: original is still the initialized termios snapshot.
    unsafe { libc::tcsetattr(0, libc::TCSANOW, &original) };
    let _ = out.write_all(b"\x1b[?1049l");
    let _ = out.flush();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_send_waits_for_release_and_the_last_text() {
        let at = Instant::now();
        let mut capture = Capture {
            released: None,
            last_text: Some(at),
            bytes: b"hello".to_vec(),
            review: false,
        };
        assert!(capture.ready(at + FIRST).is_none());
        capture.released = Some(at + FIRST);
        capture.last_text = Some(at + FIRST + QUIET);
        assert!(capture.ready(at + FIRST + QUIET).is_none());
        assert!(
            matches!(capture.ready(at + FIRST + QUIET * 2), Some(Outcome::Send(text)) if text == "hello")
        );
        capture.review = true;
        assert!(capture.ready(at + FIRST + QUIET * 2).is_none());
        assert!(capture.review_ready(at + FIRST + QUIET * 2));
        capture.last_text = None;
        capture.bytes.clear();
        assert!(matches!(
            capture.ready(at + FIRST * 2),
            Some(Outcome::Empty)
        ));
    }
}

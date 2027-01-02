use crate::Result;
use std::collections::VecDeque;
use std::fs::{self, DirBuilder};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use vibeconsole_core::system::files;
use vibeconsole_core::system::sockets::{UnixListener, UnixStream};

const LINE: usize = 256;
const CLIENTS: usize = 32;
const ACCEPTS: usize = 64;
const SECOND: Duration = Duration::from_secs(1);

struct Client {
    stream: UnixStream,
    bytes: Vec<u8>,
    expires: Instant,
}

impl Client {
    fn line(&mut self, now: Instant) -> Option<Result<&str>> {
        if now >= self.expires {
            return Some(Err("request timed out".into()));
        }
        let mut buf = [0; LINE + 1];
        let n = match self.stream.read(&mut buf) {
            Ok(0) => return Some(Err("expected a newline-terminated request".into())),
            Ok(n) => n,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                return None;
            }
            Err(e) => return Some(Err(format!("read request: {e}").into())),
        };
        self.bytes.extend_from_slice(&buf[..n]);
        let Some(end) = self.bytes.iter().position(|&b| b == b'\n') else {
            return (self.bytes.len() > LINE).then(|| Err("request is too long".into()));
        };
        Some(if end > LINE {
            Err("request is too long".into())
        } else if end + 1 != self.bytes.len() {
            Err("expected one request per connection".into())
        } else {
            std::str::from_utf8(&self.bytes[..end])
                .map(|line| line.strip_suffix('\r').unwrap_or(line))
                .map_err(|_| "request must be UTF-8".into())
        })
    }
}

pub struct Server {
    path: PathBuf,
    identity: (u64, u64),
    listener: UnixListener,
    clients: Vec<Client>,
    requests: VecDeque<Instant>,
    /// A bounded drain may need more than one turn. It must finish before any new action.
    refusing: Option<&'static str>,
}

/// Makes sure the runtime folder `dir` is there and only this user can enter it.
pub fn private_dir(dir: &Path) -> Result<()> {
    let runtime = dir
        .parent()
        .filter(|p| p.is_absolute())
        .ok_or("invalid runtime directory")?;
    let parent = fs::symlink_metadata(runtime)?;
    if !parent.is_dir() || !files::is_private(&parent) {
        return Err("XDG_RUNTIME_DIR must be a private directory owned by this user".into());
    }
    match files::owner_only_dir(&mut DirBuilder::new()).create(dir) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(format!("VibeConsole runtime directory: {e}").into()),
    }
    let meta =
        fs::symlink_metadata(dir).map_err(|e| format!("VibeConsole runtime directory: {e}"))?;
    if !meta.is_dir() || !files::only_i_write(&meta) {
        return Err(
            "VibeConsole runtime directory must be owned and writable only by this user".into(),
        );
    }
    // 0755 is writable only by this user, but other local users can still enter it.
    if !files::is_private(&meta) {
        files::make_dir_owner_only(dir)
            .map_err(|e| format!("VibeConsole runtime directory: {e}"))?;
        let meta =
            fs::symlink_metadata(dir).map_err(|e| format!("VibeConsole runtime directory: {e}"))?;
        if !meta.is_dir() || !files::is_private(&meta) {
            return Err(
                "VibeConsole runtime directory must be private and owned by this user".into(),
            );
        }
    }
    Ok(())
}

/// Removes a leftover owned socket, or refuses a path that is live or not ours.
fn clear_stale_socket(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if files::is_socket(&meta) && files::is_mine(&meta) => {
            match UnixStream::connect(path) {
                Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => fs::remove_file(path)?,
                _ => return Err("control.sock is already in use".into()),
            }
        }
        Ok(_) => return Err("control.sock exists and is not an owned socket".into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    Ok(())
}

/// Binds `path` so that name is owner-only from the moment it exists.
/// The listener is bound under `.{filename}`, chmodded to `0600`, then renamed to `path`.
pub(crate) fn bind_published(path: &Path, stage: &str) -> Result<UnixListener> {
    let dir = path
        .parent()
        .ok_or_else(|| format!("{stage}: invalid socket path"))?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| format!("{stage}: invalid socket path"))?;
    let pending = dir.join(format!(".{name}"));
    let listener = UnixListener::bind(&pending).map_err(|e| format!("{stage}: bind: {e}"))?;
    if let Err(e) = files::make_owner_only(&pending) {
        let _ = fs::remove_file(&pending);
        return Err(format!("{stage}: permissions: {e}").into());
    }
    if let Err(e) = fs::rename(&pending, path) {
        let _ = fs::remove_file(&pending);
        return Err(format!("{stage}: {e}").into());
    }
    Ok(listener)
}

impl Server {
    pub fn bind(dir: &Path) -> Result<Self> {
        private_dir(dir)?;
        let path = dir.join("control.sock");
        clear_stale_socket(&path)?;
        // Bind under a private name, chmod, then rename so `control.sock` never appears
        // with the umask-dependent mode `bind` gives a new Unix socket.
        let pending = dir.join(".control.sock");
        clear_stale_socket(&pending)?;
        let listener = bind_published(&path, "control socket")?;
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(e) => {
                let _ = fs::remove_file(&path);
                return Err(format!("control socket: {e}").into());
            }
        };
        let server = Self {
            path,
            identity: files::identity(&meta),
            listener,
            clients: Vec::new(),
            requests: VecDeque::new(),
            refusing: None,
        };
        server.listener.set_nonblocking(true)?;
        Ok(server)
    }

    pub fn refuse(&mut self, reason: &'static str) {
        self.refusing = Some(reason);
        for client in self.clients.drain(..) {
            refuse(client.stream, reason);
        }
        self.drain_refused();
    }

    fn drain_refused(&mut self) {
        let Some(reason) = self.refusing else {
            return;
        };
        for _ in 0..ACCEPTS {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    if stream.set_nonblocking(true).is_ok() {
                        refuse(stream, reason);
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    if e.kind() == io::ErrorKind::WouldBlock {
                        self.refusing = None;
                    }
                    break;
                }
            }
        }
    }

    pub fn poll(&mut self, mut handle: impl FnMut(&str, &Path) -> Result<String>) {
        if self.refusing.is_some() {
            self.drain_refused();
            return;
        }
        let now = Instant::now();
        for _ in 0..ACCEPTS {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    if stream.set_nonblocking(true).is_err() {
                        continue;
                    }
                    if self.clients.len() == CLIENTS {
                        refuse(stream, "too many open requests");
                        continue;
                    }
                    self.clients.push(Client {
                        stream,
                        bytes: Vec::new(),
                        expires: now + SECOND,
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        let dir = self.path.parent().expect("bound in a directory");
        let mut pending = Vec::new();
        for mut client in self.clients.drain(..) {
            let now = Instant::now();
            let Some(line) = client.line(now) else {
                pending.push(client);
                continue;
            };
            while self
                .requests
                .front()
                .is_some_and(|&then| now.duration_since(then) >= SECOND)
            {
                self.requests.pop_front();
            }
            let result = if self.requests.len() == 10 {
                Err("rate limit: 10 requests per second".into())
            } else {
                self.requests.push_back(now);
                line.and_then(|line| handle(line, dir))
            };
            reply(client.stream, result);
        }
        self.clients = pending;
    }
}

fn refuse(mut stream: UnixStream, reason: &'static str) {
    // Consume a normal pending line before closing so the client can read the refusal.
    let _ = stream.read(&mut [0; LINE + 1]);
    reply(stream, Err(reason.into()));
}

fn reply(mut stream: UnixStream, result: Result<String>) {
    let response = match result {
        Ok(line) => line,
        Err(e) => format!("error {e}"),
    };
    let mut line: String = response
        .chars()
        .take(512)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    line.push('\n');
    let _ = stream.write_all(line.as_bytes());
}

impl Drop for Server {
    fn drop(&mut self) {
        if fs::symlink_metadata(&self.path).is_ok_and(|m| files::identity(&m) == self.identity) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn scratch() -> PathBuf {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "vibeconsole-control-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        dir
    }

    fn mode(path: &Path) -> u32 {
        fs::symlink_metadata(path).unwrap().permissions().mode() & 0o777
    }

    /// Other local users must not enter the runtime folder or open the control socket.
    #[test]
    fn bind_keeps_the_runtime_folder_and_socket_private() {
        let runtime = scratch();
        let dir = runtime.join("vibeconsole");
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(mode(&dir), 0o755);
        let server = Server::bind(&dir).expect("bind control socket");
        assert_eq!(mode(&dir), 0o700, "runtime folder");
        assert_eq!(mode(&dir.join("control.sock")), 0o600, "control socket");
        assert!(!dir.join(".control.sock").exists());
        drop(server);
        fs::remove_dir_all(&runtime).unwrap();
    }

    #[test]
    fn bind_creates_a_missing_runtime_folder_as_private() {
        let runtime = scratch();
        let dir = runtime.join("vibeconsole");
        let server = Server::bind(&dir).expect("bind control socket");
        assert_eq!(mode(&dir), 0o700, "runtime folder");
        assert_eq!(mode(&dir.join("control.sock")), 0o600, "control socket");
        drop(server);
        fs::remove_dir_all(&runtime).unwrap();
    }

    #[test]
    fn bind_refuses_a_runtime_folder_others_can_write() {
        let runtime = scratch();
        let dir = runtime.join("vibeconsole");
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o775)).unwrap();
        let Err(error) = Server::bind(&dir) else {
            panic!("group-writable runtime folder was accepted");
        };
        assert!(
            error.to_string().contains(
                "VibeConsole runtime directory must be owned and writable only by this user"
            ),
            "{error}"
        );
        fs::remove_dir_all(&runtime).unwrap();
    }
}

//! v7.9 ticket 141: app-server agents. Ensure agent starts one `codex app-server --listen
//! unix://<socket>` per agent and starts its thread. The socket carries JSON-RPC as WebSocket
//! text frames (RFC 6455); [`connect`] does the client side, and the calls reuse
//! `codex_probe`'s stage-named requests. Agent output is never kept: messages go to a
//! channel no one reads until turns arrive (ticket 142).
use crate::Result;
use crate::codex_probe::{self, LIMIT, Tokens};
use serde_json::json;
use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// A thread id VibeConsole keeps or passes on: letters, digits and `-`.
pub fn valid_thread(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}
/// The agent's socket in the state folder (the name is a validated agent name).
pub fn socket_path(dir: &Path, agent: &str) -> PathBuf {
    dir.join(format!("app-server-{agent}.sock"))
}
/// The agent's saved thread id, beside its state file.
pub fn thread_path(dir: &Path, agent: &str) -> PathBuf {
    dir.join(format!("thread-{agent}"))
}

/// `initialize`, `initialized`, then `thread/start` in `cwd` (workspace-write, never asks,
/// kept on disk). The thread id is checked, then saved atomically in `dir`; nothing is saved
/// when a stage fails.
pub fn start_thread(
    agent: &str,
    cwd: &str,
    dir: &Path,
    from: &Receiver<io::Result<String>>,
    to: &mut impl Write,
    limit: Duration,
) -> Result<String> {
    let mut tokens = Tokens::default();
    let client =
        json!({"clientInfo": {"name": "vibeconsole", "version": env!("CARGO_PKG_VERSION")}});
    codex_probe::call(from, to, 1, "initialize", client, &mut tokens, limit)?;
    codex_probe::send(to, &json!({"method": "initialized"}), "initialized")?;
    let params = json!({"cwd": cwd, "sandbox": "workspace-write", "approvalPolicy": "never", "ephemeral": false});
    let reply = codex_probe::call(from, to, 2, "thread/start", params, &mut tokens, limit)?;
    let id = (reply["thread"]["id"].as_str())
        .filter(|id| valid_thread(id))
        .ok_or("thread/start: no valid thread id in the reply (letters, digits and - only)")?;
    let saved = (std::fs::create_dir_all(dir).map_err(Into::into))
        .and_then(|()| crate::actions::write_atomic(&thread_path(dir, agent), &format!("{id}\n")));
    saved.map_err(|e| format!("thread/start: save the thread id: {e}"))?;
    Ok(id.to_owned())
}

/// One running app-server agent. The connection is kept for its turns (ticket 142).
struct Session {
    child: Child,
    thread: String,
    _to: Frames,
    _from: Receiver<io::Result<String>>,
}
/// The sessions this process started (the one holding the owner lock runs Ensure agent).
static SESSIONS: Mutex<BTreeMap<String, Session>> = Mutex::new(BTreeMap::new());

/// Ensure agent for an app-server agent: its running session, else a new server and thread in
/// `folder`. Returns the thread id and whether it started now.
pub fn ensure(agent: &str, folder: &str, cancelled: &dyn Fn() -> bool) -> Result<(String, bool)> {
    let mut sessions = SESSIONS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(session) = sessions.get_mut(agent) {
        if matches!(session.child.try_wait(), Ok(None)) {
            return Ok((session.thread.clone(), false));
        }
    }
    // ponytail: an exited server starts a new thread; ticket 144 resumes the saved one.
    if let Some(mut old) = sessions.remove(agent) {
        let _ = old.child.kill();
        let _ = old.child.wait();
    }
    let session = start(
        crate::program("codex"),
        agent,
        folder,
        &crate::status::state_dir()?,
        cancelled,
    )?;
    let thread = session.thread.clone();
    sessions.insert(agent.to_owned(), session);
    Ok((thread, true))
}

/// Start `program app-server --listen unix://<socket>` in `folder`, wait for its socket and
/// start the thread. On any failure the child is stopped and its socket removed.
fn start(
    mut program: Command,
    agent: &str,
    folder: &str,
    dir: &Path,
    cancelled: &dyn Fn() -> bool,
) -> Result<Session> {
    let stage = |e: &dyn std::fmt::Display| format!("start codex app-server: {e}");
    if !crate::mappings::simple_name(agent) {
        return Err(stage(&"invalid agent name").into());
    }
    if !Path::new(folder).is_dir() {
        return Err(
            format!("agent directory {folder} is missing; fix it in Settings or Agents").into(),
        );
    }
    std::fs::create_dir_all(dir)
        .and_then(|()| std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)))
        .map_err(|e| stage(&format!("state folder {}: {e}", dir.display())))?;
    let socket = socket_path(dir, agent);
    let url = format!(
        "unix://{}",
        socket
            .to_str()
            .ok_or_else(|| stage(&"socket path is not UTF-8"))?
    );
    // Unix socket paths hold 107 bytes.
    if url.len() - "unix://".len() > 107 {
        return Err(stage(&format!(
            "the socket path {url} is over 107 bytes; use a shorter agent name"
        ))
        .into());
    }
    // A socket left by an earlier run: only this process starts this agent's server.
    let _ = std::fs::remove_file(&socket);
    let mut child = program
        .args(["app-server", "--listen", &url])
        .current_dir(folder)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| stage(&e))?;
    let started = (|| -> Result<(String, Frames, Receiver<io::Result<String>>)> {
        let since = Instant::now();
        let (mut to, from) = loop {
            if let Some(status) = child.try_wait()? {
                return Err(
                    stage(&format!("it exited before its socket opened ({status})")).into(),
                );
            }
            if cancelled() {
                return Err(stage(&"cancelled").into());
            }
            match connect(&socket, LIMIT) {
                Ok(connection) => break connection,
                Err(e) if since.elapsed() >= LIMIT => {
                    return Err(stage(&format!("no socket in {} s: {e}", LIMIT.as_secs())).into());
                }
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        };
        std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| stage(&e))?;
        let thread = start_thread(agent, folder, dir, &from, &mut to, LIMIT)?;
        Ok((thread, to, from))
    })();
    match started {
        Ok((thread, to, from)) => Ok(Session {
            child,
            thread,
            _to: to,
            _from: from,
        }),
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_file(&socket);
            Err(error)
        }
    }
}

/// The client half of a WebSocket: each flush sends what was written as one masked text
/// frame (without the trailing newline `codex_probe::send` writes).
pub struct Frames {
    out: Arc<Mutex<UnixStream>>,
    buf: Vec<u8>,
}
impl Write for Frames {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.buf.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        let text = std::mem::take(&mut self.buf);
        let text = text.strip_suffix(b"\n").unwrap_or(&text);
        let mut out = self.out.lock().unwrap_or_else(PoisonError::into_inner);
        out.write_all(&frame(0x1, text, true))
    }
}

/// Connect to `socket` and upgrade to WebSocket; the messages arrive on their own thread.
pub fn connect(
    socket: &Path,
    limit: Duration,
) -> io::Result<(Frames, Receiver<io::Result<String>>)> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(limit))?;
    // ponytail: a fixed key and Sec-WebSocket-Accept unchecked: an owner-only local socket
    // with no proxy in between; check it if the server ever sits behind one.
    stream.write_all(
        b"GET / HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
          Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n",
    )?;
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() > 8192 {
            return Err(io::Error::other("the upgrade reply is too long"));
        }
        let mut byte = [0];
        stream.read_exact(&mut byte)?;
        head.push(byte[0]);
    }
    if !head.starts_with(b"HTTP/1.1 101") {
        let line = String::from_utf8_lossy(&head);
        return Err(io::Error::other(format!(
            "upgrade refused: {}",
            line.lines().next().unwrap_or_default()
        )));
    }
    stream.set_read_timeout(None)?;
    let out = Arc::new(Mutex::new(stream.try_clone()?));
    let (tx, rx) = std::sync::mpsc::channel();
    let pong = out.clone();
    std::thread::spawn(move || {
        loop {
            let message = read_message(&mut stream, &pong).transpose();
            let last = !matches!(message, Some(Ok(_)));
            if message.is_none_or(|m| tx.send(m).is_err()) || last {
                break;
            }
        }
    });
    Ok((
        Frames {
            out,
            buf: Vec::new(),
        },
        rx,
    ))
}

/// One frame: FIN set, the payload length, and (from a client) a mask.
fn frame(opcode: u8, payload: &[u8], masked: bool) -> Vec<u8> {
    let bit = if masked { 0x80 } else { 0 };
    let mut frame = vec![0x80 | opcode];
    match payload.len() {
        n if n < 126 => frame.push(bit | n as u8),
        n if n <= 0xffff => {
            frame.push(bit | 126);
            frame.extend((n as u16).to_be_bytes());
        }
        n => {
            frame.push(bit | 127);
            frame.extend((n as u64).to_be_bytes());
        }
    }
    let mask = if masked {
        use std::hash::{BuildHasher, Hasher};
        let key = std::hash::RandomState::new().build_hasher().finish() as u32;
        frame.extend(key.to_be_bytes());
        key.to_be_bytes()
    } else {
        [0; 4]
    };
    frame.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    frame
}

/// The next text message (its fragments joined); a ping is answered on `out`. None: the
/// server closed the connection.
fn read_message(from: &mut impl Read, out: &Mutex<UnixStream>) -> io::Result<Option<String>> {
    const MOST: u64 = 64 << 20;
    let mut text = Vec::new();
    loop {
        let mut head = [0; 2];
        match from.read_exact(&mut head) {
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
            read => read?,
        }
        let len = match head[1] & 0x7f {
            126 => {
                let mut n = [0; 2];
                from.read_exact(&mut n)?;
                u64::from(u16::from_be_bytes(n))
            }
            127 => {
                let mut n = [0; 8];
                from.read_exact(&mut n)?;
                u64::from_be_bytes(n)
            }
            n => u64::from(n),
        };
        if len + text.len() as u64 > MOST {
            return Err(io::Error::other("a message over 64 MiB"));
        }
        let mut mask = [0; 4];
        if head[1] & 0x80 != 0 {
            from.read_exact(&mut mask)?;
        }
        let mut payload = vec![0; len as usize];
        from.read_exact(&mut payload)?;
        payload
            .iter_mut()
            .enumerate()
            .for_each(|(i, b)| *b ^= mask[i % 4]);
        match head[0] & 0x0f {
            0x8 => return Ok(None),
            0x9 => {
                let pong = frame(0xA, &payload, true);
                out.lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .write_all(&pong)?;
            }
            0xA => {}
            _ => {
                text.extend(payload);
                if head[0] & 0x80 != 0 {
                    return String::from_utf8(text).map(Some).map_err(io::Error::other);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("vibeconsole-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
    fn recorded(lines: &[&str]) -> Receiver<io::Result<String>> {
        codex_probe::lines(io::Cursor::new(lines.join("\n").into_bytes()))
    }

    /// Recorded replies (shaped as codex-cli 0.172.0 sends them): initialize, initialized,
    /// thread/start with workspace-write, never and not ephemeral; the thread id is saved.
    /// Each failing stage is named and saves nothing; a bad thread id is refused.
    #[test]
    fn start_thread_sends_the_three_messages_and_saves_the_thread() {
        let dir = folder("app-server-start");
        let start = r#"{"id":2,"result":{"thread":{"id":"019a-b7c2"},"approvalPolicy":"never","sandbox":{"type":"workspaceWrite"}}}"#;
        let mut sent = Vec::new();
        let replies = recorded(&[
            r#"{"id":1,"result":{}}"#,
            r#"{"method":"thread/started","params":{}}"#,
            start,
        ]);
        let id = start_thread("cx", "/w", &dir, &replies, &mut sent, LIMIT).unwrap();
        assert_eq!(id, "019a-b7c2");
        assert_eq!(
            std::fs::read_to_string(thread_path(&dir, "cx")).unwrap(),
            "019a-b7c2\n"
        );
        let sent: Vec<Value> = String::from_utf8(sent)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let methods: Vec<_> = sent.iter().map(|m| m["method"].as_str().unwrap()).collect();
        assert_eq!(methods, ["initialize", "initialized", "thread/start"]);
        assert_eq!(
            sent[2]["params"],
            json!({"cwd": "/w", "sandbox": "workspace-write", "approvalPolicy": "never", "ephemeral": false})
        );

        let fails = |replies: &[&str]| {
            let _ = std::fs::remove_file(thread_path(&dir, "cx"));
            let limit = Duration::from_millis(50);
            let error = start_thread("cx", "/w", &dir, &recorded(replies), &mut Vec::new(), limit)
                .unwrap_err();
            assert!(!thread_path(&dir, "cx").exists(), "nothing saved: {error}");
            error.to_string()
        };
        assert_eq!(fails(&[]), "initialize: codex app-server exited first");
        let refused = r#"{"id":1,"error":{"message":"bad client"}}"#;
        assert_eq!(fails(&[refused]), r#"initialize: "bad client""#);
        let error = r#"{"id":2,"error":{"code":-32600,"message":"not logged in"}}"#;
        assert_eq!(
            fails(&[r#"{"id":1,"result":{}}"#, error]),
            r#"thread/start: "not logged in""#
        );
        let bad = r#"{"id":2,"result":{"thread":{"id":"t1; rm -rf ~"}}}"#;
        assert!(
            fails(&[r#"{"id":1,"result":{}}"#, bad])
                .starts_with("thread/start: no valid thread id")
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The real socket path, end to end: a stand-in server upgrades the connection, reads the
    /// client's masked frames, answers in unmasked (one long, one fragmented) frames and pings;
    /// the client answers the ping and starts the thread.
    #[test]
    fn websocket_client_starts_a_thread_over_a_unix_socket() {
        let dir = folder("app-server-ws");
        let socket = socket_path(&dir, "cx");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                stream.read_exact(&mut byte).unwrap();
                head.push(byte[0]);
            }
            let head = String::from_utf8(head).unwrap();
            assert!(
                head.starts_with("GET / HTTP/1.1\r\n") && head.contains("Upgrade: websocket"),
                "{head}"
            );
            stream.write_all(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n").unwrap();
            let out = Mutex::new(stream.try_clone().unwrap());
            let mut got = vec![read_message(&mut stream, &out).unwrap().unwrap()];
            // A ping first; the long reply (over 125 bytes) arrives in two fragments.
            stream.write_all(&frame(0x9, b"hi", false)).unwrap();
            let long = format!(
                r#"{{"id":1,"result":{{"userAgent":"{}"}}}}"#,
                "x".repeat(300)
            );
            let (a, b) = long.as_bytes().split_at(100);
            let mut first = frame(0x1, a, false);
            first[0] &= 0x7f; // not the last fragment
            stream.write_all(&first).unwrap();
            stream.write_all(&frame(0x0, b, false)).unwrap();
            let mut pong = [0; 8];
            stream.read_exact(&mut pong).unwrap();
            got.push(read_message(&mut stream, &out).unwrap().unwrap());
            got.push(read_message(&mut stream, &out).unwrap().unwrap());
            let start = r#"{"id":2,"result":{"thread":{"id":"t-9"}}}"#;
            stream
                .write_all(&frame(0x1, start.as_bytes(), false))
                .unwrap();
            (pong, got)
        });
        let (mut to, from) = connect(&socket, LIMIT).unwrap();
        let id = start_thread("cx", "/w", &dir, &from, &mut to, LIMIT).unwrap();
        assert_eq!(id, "t-9");
        let (pong, got) = server.join().unwrap();
        assert_eq!(pong[0], 0x8A, "a final pong");
        assert_eq!(pong[1], 0x80 | 2, "masked, its payload the ping's");
        let methods: Vec<String> = got
            .iter()
            .map(|t| {
                serde_json::from_str::<Value>(t).unwrap()["method"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            })
            .collect();
        assert_eq!(methods, ["initialize", "initialized", "thread/start"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The `start codex app-server` stage, without real Codex: a program that can't start, or
    /// one that exits before its socket opens, is named; a missing folder is refused first.
    #[test]
    fn start_names_its_stage_and_leaves_no_socket() {
        let dir = folder("app-server-spawn");
        let work = dir.to_str().unwrap();
        let no = || false;
        let error = start(Command::new("/nonexistent/codex"), "cx", work, &dir, &no)
            .err()
            .unwrap();
        assert!(
            error.to_string().starts_with("start codex app-server: "),
            "{error}"
        );
        let error = start(Command::new("true"), "cx", work, &dir, &no)
            .err()
            .unwrap();
        assert!(
            error
                .to_string()
                .starts_with("start codex app-server: it exited before its socket opened"),
            "{error}"
        );
        assert!(!socket_path(&dir, "cx").exists());
        let error = start(Command::new("true"), "cx", "/nonexistent/w", &dir, &no)
            .err()
            .unwrap();
        assert_eq!(
            error.to_string(),
            "agent directory /nonexistent/w is missing; fix it in Settings or Agents"
        );
        let long = "a".repeat(80);
        let error = start(Command::new("true"), &long, work, &dir, &no)
            .err()
            .unwrap();
        assert!(error.to_string().contains("is over 107 bytes"), "{error}");
        std::fs::remove_dir_all(dir).unwrap();
    }
}

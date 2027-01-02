//! v7.9 ticket 20: throwaway prototype. One Codex session through `codex app-server` (its
//! JSON-RPC over stdio, one JSON object per line, no `jsonrpc` field): `initialize`,
//! `initialized`, `thread/start`, `turn/start` with one prompt, then read until
//! `turn/completed`. It answers whether sessions VibeConsole starts can move to app-server.
//! Only method names, ids, the turn status, its duration and token counts are read; the
//! agent's own output is never kept or printed.
use serde_json::{Value, json};
use std::io::{BufRead, Write};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::Duration;

/// Ticket 72: how long Codex may send nothing before the probe gives up (ticket 135:
/// `--limit` changes it).
pub const LIMIT: Duration = Duration::from_secs(120);

/// Ticket 135: `codex-probe`'s words after the command, `[--limit <seconds>] <prompt>`: the
/// limit (whole seconds, 1 to 3600; else 120 s) and the prompt. Checked before anything starts.
pub fn options(words: &[String]) -> crate::Result<(Duration, &str)> {
    match words {
        [prompt] if prompt != "--limit" => Ok((LIMIT, prompt)),
        [flag, seconds, prompt] if flag == "--limit" => match seconds.parse::<u64>() {
            Ok(n @ 1..=3600) => Ok((Duration::from_secs(n), prompt)),
            _ => Err(format!(
                "codex-probe: --limit: whole seconds from 1 to 3600, not \"{seconds}\"; nothing started"
            )
            .into()),
        },
        _ => Err("codex-probe: usage: vibeconsole codex-probe [--limit <seconds>] \"<prompt>\"".into()),
    }
}

/// What one turn came back with.
#[derive(Debug, PartialEq)]
pub struct Turn {
    /// `completed`, `interrupted` or `failed` (the app-server's `TurnStatus`).
    pub status: String,
    pub duration_ms: Option<i64>,
    /// The last `thread/tokenUsage/updated` total for this thread.
    pub tokens: Tokens,
}

/// Ticket 73: a `tokenUsage` total, its numbers only; a missing one stays `None`.
#[derive(Debug, PartialEq, Default)]
pub struct Tokens {
    pub total: Option<i64>,
    pub input: Option<i64>,
    pub cached: Option<i64>,
    pub output: Option<i64>,
    pub reasoning: Option<i64>,
}

impl std::fmt::Display for Tokens {
    /// `9025 tokens (input 9000, cached input 8000, output 25, reasoning output 20)`, "?" for
    /// a missing part.
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let n = |v: Option<i64>| v.map_or("?".into(), |v| v.to_string());
        write!(
            f,
            "{} tokens (input {}, cached input {}, output {}, reasoning output {})",
            n(self.total),
            n(self.input),
            n(self.cached),
            n(self.output),
            n(self.reasoning)
        )
    }
}

/// Runs one turn over `from` (the app-server's stdout lines, see [`lines`]) and `to` (its
/// stdin). Errors name the stage; `limit` with no line from Codex is an error too. The thread is read-only and never asks for approval, so the prototype answers no
/// server request; one arriving is an error naming its method.
pub fn one_turn(
    prompt: &str,
    cwd: &str,
    from: &Receiver<std::io::Result<String>>,
    to: &mut impl Write,
    limit: Duration,
) -> crate::Result<Turn> {
    let mut tokens = Tokens::default();
    call(
        from,
        to,
        1,
        "initialize",
        json!({"clientInfo": {"name": "vibeconsole", "version": env!("CARGO_PKG_VERSION")}}),
        &mut tokens,
        limit,
    )?;
    send(to, &json!({"method": "initialized"}), "initialized")?;
    let thread = call(
        from,
        to,
        2,
        "thread/start",
        json!({"cwd": cwd, "sandbox": "read-only", "approvalPolicy": "never", "ephemeral": true}),
        &mut tokens,
        limit,
    )?;
    let thread_id = thread["thread"]["id"]
        .as_str()
        .ok_or("thread/start: no thread id in the reply")?
        .to_owned();
    call(
        from,
        to,
        3,
        "turn/start",
        json!({"threadId": thread_id, "input": [{"type": "text", "text": prompt}]}),
        &mut tokens,
        limit,
    )?;
    loop {
        let message = read(from, "turn/completed", limit, &|| false)?;
        if message["method"] == "turn/completed" && message["params"]["threadId"] == thread_id {
            let turn = &message["params"]["turn"];
            return Ok(Turn {
                status: turn["status"].as_str().unwrap_or("unknown").to_owned(),
                duration_ms: turn["durationMs"].as_i64(),
                tokens,
            });
        }
        note(&message, &mut tokens, "turn/completed")?;
    }
}

/// A request, then its reply; notifications before it are noted.
pub(crate) fn call(
    from: &Receiver<std::io::Result<String>>,
    to: &mut impl Write,
    id: i64,
    method: &str,
    params: Value,
    tokens: &mut Tokens,
    limit: Duration,
) -> crate::Result<Value> {
    call_or_cancel(
        from,
        to,
        id,
        method,
        params,
        tokens,
        limit,
        &|| false,
        &|_| {},
    )
}

/// v7.9 ticket 148: [`call`] that also ends, as "<method>: cancelled", once `cancelled` says so.
#[allow(clippy::too_many_arguments)]
pub(crate) fn call_or_cancel(
    from: &Receiver<std::io::Result<String>>,
    to: &mut impl Write,
    id: i64,
    method: &str,
    params: Value,
    tokens: &mut Tokens,
    limit: Duration,
    cancelled: &dyn Fn() -> bool,
    stale: &dyn Fn(&Value),
) -> crate::Result<Value> {
    send(
        to,
        &json!({"id": id, "method": method, "params": params}),
        method,
    )?;
    loop {
        let message = read(from, method, limit, cancelled)?;
        if message.get("id") == Some(&json!(id)) {
            if let Some(error) = message.get("error") {
                return Err(format!("{method}: {}", error["message"]).into());
            }
            return Ok(message["result"].clone());
        }
        // A reply to an earlier request (it arrived after that call gave up).
        if message.get("id").is_some() && message.get("method").is_none() {
            stale(&message);
            continue;
        }
        note(&message, tokens, method)?;
    }
}

pub(crate) fn send(to: &mut impl Write, message: &Value, stage: &str) -> crate::Result<()> {
    writeln!(to, "{message}")
        .and_then(|()| to.flush())
        .map_err(|e| format!("{stage}: write: {e}").into())
}

/// A timeout, told apart by its type (never by text Codex could also send) so only it is
/// journalled (ticket 136).
struct Silent(String);
impl std::fmt::Display for Silent {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
/// As the plain text error it replaces: `main` prints `Error: "…"`.
impl std::fmt::Debug for Silent {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        std::fmt::Debug::fmt(&self.0, f)
    }
}
impl std::error::Error for Silent {}

/// The next message within `limit`, checking `cancelled` every 20 ms, as `actions::wait` does (v7.9 ticket 148).
fn read(
    from: &Receiver<std::io::Result<String>>,
    stage: &str,
    limit: Duration,
    cancelled: &dyn Fn() -> bool,
) -> crate::Result<Value> {
    let since = std::time::Instant::now();
    let line = loop {
        // Before each wait too: a stream of notifications never times out.
        if cancelled() {
            return Err(format!("{stage}: cancelled").into());
        }
        let slice = limit
            .saturating_sub(since.elapsed())
            .min(Duration::from_millis(20));
        match from.recv_timeout(slice) {
            Ok(line) => break line.map_err(|e| format!("{stage}: read: {e}"))?,
            Err(RecvTimeoutError::Timeout) if since.elapsed() >= limit => {
                let wait = limit.as_secs_f64();
                return Err(Silent(format!("{stage}: no reply in {wait} s")).into());
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                return Err(format!("{stage}: codex app-server exited first").into());
            }
        }
    };
    serde_json::from_str(&line).map_err(|e| format!("{stage}: not JSON: {e}").into())
}

/// Reads `from` on its own thread, one line per message, so [`read`] can stop waiting. The
/// thread ends when `from` ends (the app-server exited or was killed).
pub fn lines(from: impl BufRead + Send + 'static) -> Receiver<std::io::Result<String>> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in from.lines() {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    rx
}

/// A notification: keep the token total. A server request: the prototype answers none.
fn note(message: &Value, tokens: &mut Tokens, stage: &str) -> crate::Result<()> {
    if message.get("id").is_some() {
        return Err(format!(
            "{stage}: codex asked for {} (the prototype answers no requests)",
            message["method"]
        )
        .into());
    }
    if message["method"] == "thread/tokenUsage/updated" {
        let total = &message["params"]["tokenUsage"]["total"];
        *tokens = Tokens {
            total: total["totalTokens"].as_i64(),
            input: total["inputTokens"].as_i64(),
            cached: total["cachedInputTokens"].as_i64(),
            output: total["outputTokens"].as_i64(),
            reasoning: total["reasoningOutputTokens"].as_i64(),
        };
    }
    Ok(())
}

/// Ticket 136: [`one_turn`]; when Codex stays silent past `limit`, the same line (stage and
/// wait, never the prompt or Codex's output) also goes to `journal`. A failed journal write is
/// dropped: the timeout error stays.
pub fn logged_turn(
    prompt: &str,
    cwd: &str,
    from: &Receiver<std::io::Result<String>>,
    to: &mut impl Write,
    limit: Duration,
    journal: &mut dyn FnMut(&str) -> crate::Result<()>,
) -> crate::Result<Turn> {
    let turn = one_turn(prompt, cwd, from, to, limit);
    if let Err(error) = &turn
        && error.downcast_ref::<Silent>().is_some()
    {
        let _ = journal(&format!("codex-probe: {error}"));
    }
    turn
}

/// `vibeconsole codex-probe [--limit <seconds>] "<prompt>"`: starts the real `codex
/// app-server` in `cwd` and runs [`logged_turn`]. Never used by tests.
pub fn run(
    prompt: &str,
    cwd: &str,
    limit: Duration,
    journal: &mut dyn FnMut(&str) -> crate::Result<()>,
) -> crate::Result<String> {
    let started = std::time::Instant::now();
    let mut child = crate::program("codex")
        .arg("app-server")
        .current_dir(cwd)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("start codex app-server: {e}"))?;
    let mut to = child
        .stdin
        .take()
        .ok_or("start codex app-server: no stdin")?;
    let from = lines(std::io::BufReader::new(
        child.stdout.take().ok_or("start: no stdout")?,
    ));
    // A timeout returns here too: the kill below leaves nothing running.
    let turn = logged_turn(prompt, cwd, &from, &mut to, limit, journal);
    drop(to);
    let _ = child.kill();
    let _ = child.wait();
    let turn = turn?;
    Ok(format!(
        "turn {} · {} ms in the turn, {} ms in all · {}",
        turn.status,
        turn.duration_ms.map_or("?".into(), |ms| ms.to_string()),
        started.elapsed().as_millis(),
        turn.tokens,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Recorded replies, read the way `run` reads the app-server's stdout.
    fn recorded(text: &str) -> Receiver<std::io::Result<String>> {
        lines(std::io::Cursor::new(text.to_owned().into_bytes()))
    }

    /// Ticket 72: a Codex that never answers ends with the stage and the wait, not a hang.
    #[test]
    fn silent_codex_gives_up_naming_the_stage_and_the_wait() {
        let (_still_open, silent) = std::sync::mpsc::channel();
        let started = std::time::Instant::now();
        let limit = Duration::from_millis(50);
        let failed = one_turn("x", "/w", &silent, &mut Vec::new(), limit).unwrap_err();
        assert_eq!(failed.to_string(), "initialize: no reply in 0.05 s");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );

        // Silent after the turn started: the stage is the turn's end.
        let (talk, silent) = std::sync::mpsc::channel();
        for line in [
            r#"{"id":1,"result":{}}"#,
            r#"{"id":2,"result":{"thread":{"id":"t1"}}}"#,
            r#"{"id":3,"result":{}}"#,
        ] {
            talk.send(Ok(line.to_owned())).unwrap();
        }
        let failed = one_turn("x", "/w", &silent, &mut Vec::new(), limit).unwrap_err();
        assert_eq!(failed.to_string(), "turn/completed: no reply in 0.05 s");
    }

    /// Recorded app-server replies (shaped as codex-cli 0.172.0 sends them) give one
    /// finished turn; the requests go out in order with the prompt, read-only and no approvals.
    #[test]
    fn recorded_replies_give_one_finished_turn() {
        let replies = [
            r#"{"id":1,"result":{"userAgent":"codex_cli_rs/0.172.0"}}"#,
            r#"{"method":"thread/started","params":{"thread":{"id":"t1"}}}"#,
            r#"{"id":2,"result":{"thread":{"id":"t1"},"model":"m","modelProvider":"openai","cwd":"/w","approvalPolicy":"never","approvalsReviewer":"user","sandbox":{"type":"readOnly"}}}"#,
            r#"{"id":3,"result":{"turn":{"id":"u1","items":[],"status":"inProgress"}}}"#,
            r#"{"method":"turn/started","params":{"threadId":"t1","turn":{"id":"u1","items":[],"status":"inProgress"}}}"#,
            r#"{"method":"thread/tokenUsage/updated","params":{"threadId":"t1","turnId":"u1","tokenUsage":{"last":{"cachedInputTokens":0,"inputTokens":9000,"outputTokens":5,"reasoningOutputTokens":0,"totalTokens":9005},"total":{"cachedInputTokens":8000,"inputTokens":9000,"outputTokens":25,"reasoningOutputTokens":20,"totalTokens":9025}}}}"#,
            r#"{"method":"turn/completed","params":{"threadId":"t1","turn":{"id":"u1","items":[],"status":"completed","durationMs":2100}}}"#,
        ]
        .join("\n");
        let mut sent = Vec::new();
        let turn = one_turn("Reply ok.", "/w", &recorded(&replies), &mut sent, LIMIT).unwrap();
        assert_eq!(
            turn,
            Turn {
                status: "completed".into(),
                duration_ms: Some(2100),
                tokens: Tokens {
                    total: Some(9025),
                    input: Some(9000),
                    cached: Some(8000),
                    output: Some(25),
                    reasoning: Some(20),
                }
            }
        );
        // Ticket 73: what `codex-probe` prints after the timings.
        assert_eq!(
            turn.tokens.to_string(),
            "9025 tokens (input 9000, cached input 8000, output 25, reasoning output 20)"
        );
        let sent: Vec<Value> = String::from_utf8(sent)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let methods: Vec<_> = sent.iter().map(|m| m["method"].as_str().unwrap()).collect();
        assert_eq!(
            methods,
            ["initialize", "initialized", "thread/start", "turn/start"]
        );
        assert_eq!(sent[2]["params"]["sandbox"], "read-only");
        assert_eq!(sent[2]["params"]["approvalPolicy"], "never");
        assert_eq!(sent[3]["params"]["threadId"], "t1");
        assert_eq!(sent[3]["params"]["input"][0]["text"], "Reply ok.");

        // Errors name their stage: an error reply, a server request, an early exit.
        let error = r#"{"id":1,"result":{}}
{"id":2,"error":{"code":-32600,"message":"not logged in"}}"#;
        let failed = one_turn("x", "/w", &recorded(error), &mut Vec::new(), LIMIT).unwrap_err();
        assert!(failed.to_string().starts_with("thread/start: "), "{failed}");
        let asks = format!(
            "{}\n{}\n{}\n{}",
            r#"{"id":1,"result":{}}"#,
            r#"{"id":2,"result":{"thread":{"id":"t1"}}}"#,
            r#"{"id":3,"result":{}}"#,
            r#"{"id":0,"method":"item/commandExecution/requestApproval","params":{}}"#
        );
        let failed = one_turn("x", "/w", &recorded(&asks), &mut Vec::new(), LIMIT).unwrap_err();
        assert!(
            failed
                .to_string()
                .contains("turn/completed: codex asked for \"item/commandExecution"),
            "{failed}"
        );
        let early = one_turn("x", "/w", &recorded(""), &mut Vec::new(), LIMIT).unwrap_err();
        assert_eq!(
            early.to_string(),
            "initialize: codex app-server exited first"
        );
    }

    /// Ticket 73: a total without the split, or no token notification at all, shows "?"
    /// for each missing part, never a guess.
    #[test]
    fn a_reply_without_the_split_shows_a_question_mark_for_each_part() {
        let start = [
            r#"{"id":1,"result":{}}"#,
            r#"{"id":2,"result":{"thread":{"id":"t1"}}}"#,
            r#"{"id":3,"result":{}}"#,
        ]
        .join("\n");
        let done = r#"{"method":"turn/completed","params":{"threadId":"t1","turn":{"status":"completed"}}}"#;
        let only_total = format!(
            "{start}\n{}\n{done}",
            r#"{"method":"thread/tokenUsage/updated","params":{"threadId":"t1","tokenUsage":{"total":{"totalTokens":9005}}}}"#
        );
        let turn = one_turn("x", "/w", &recorded(&only_total), &mut Vec::new(), LIMIT).unwrap();
        assert_eq!(
            turn.tokens.to_string(),
            "9005 tokens (input ?, cached input ?, output ?, reasoning output ?)"
        );
        let none = format!("{start}\n{done}");
        let turn = one_turn("x", "/w", &recorded(&none), &mut Vec::new(), LIMIT).unwrap();
        assert_eq!(
            turn.tokens.to_string(),
            "? tokens (input ?, cached input ?, output ?, reasoning output ?)"
        );
    }

    /// Ticket 135: `--limit` takes whole seconds from 1 to 3600; anything else is refused,
    /// naming `--limit`, before anything starts. Without it the limit is 120 s.
    #[test]
    fn limit_option_is_validated_before_anything_starts() {
        let words = |list: &[&str]| list.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        assert_eq!(
            options(&words(&["Reply ok."])).unwrap(),
            (LIMIT, "Reply ok.")
        );
        assert_eq!(
            options(&words(&["--limit", "300", "Reply ok."])).unwrap(),
            (Duration::from_secs(300), "Reply ok.")
        );
        for bad in ["0", "abc", "99999", "1.5", "-3", ""] {
            let error = options(&words(&["--limit", bad, "x"]))
                .unwrap_err()
                .to_string();
            assert!(error.starts_with("codex-probe: --limit:"), "{bad}: {error}");
            assert!(error.contains("1 to 3600"), "{bad}: {error}");
        }
        for wrong in [&[][..], &["--limit", "5"][..], &["a", "b"][..]] {
            let error = options(&words(wrong)).unwrap_err().to_string();
            assert!(
                error.starts_with("codex-probe: usage:"),
                "{wrong:?}: {error}"
            );
        }
    }

    /// Tickets 135, 136: the limit given reaches the turn; a silent Codex ends naming it, and
    /// the same line (stage and wait, never the prompt) goes to the journal once. A failed
    /// journal write still gives the timeout.
    #[test]
    fn a_silent_turn_names_its_limit_and_journals_one_line() {
        let (_still_open, silent) = std::sync::mpsc::channel();
        let limit = Duration::from_millis(70);
        let mut logged = Vec::new();
        let mut journal = |line: &str| -> crate::Result<()> {
            logged.push(line.to_owned());
            Ok(())
        };
        let failed = logged_turn(
            "secret prompt",
            "/w",
            &silent,
            &mut Vec::new(),
            limit,
            &mut journal,
        )
        .unwrap_err();
        assert_eq!(failed.to_string(), "initialize: no reply in 0.07 s");
        assert_eq!(logged, ["codex-probe: initialize: no reply in 0.07 s"]);

        let mut broken = |_: &str| -> crate::Result<()> { Err("journal: no socket".into()) };
        let failed =
            logged_turn("x", "/w", &silent, &mut Vec::new(), limit, &mut broken).unwrap_err();
        assert_eq!(failed.to_string(), "initialize: no reply in 0.07 s");

        // Not a timeout: Codex exited, or its own error says "no reply in": nothing is journalled.
        logged.clear();
        let mut journal = |line: &str| -> crate::Result<()> {
            logged.push(line.to_owned());
            Ok(())
        };
        logged_turn(
            "x",
            "/w",
            &recorded(""),
            &mut Vec::new(),
            limit,
            &mut journal,
        )
        .unwrap_err();
        let lookalike = r#"{"id":1,"error":{"message":"no reply in 5 s"}}"#;
        logged_turn(
            "x",
            "/w",
            &recorded(lookalike),
            &mut Vec::new(),
            limit,
            &mut journal,
        )
        .unwrap_err();
        assert!(logged.is_empty(), "{logged:?}");
    }
}

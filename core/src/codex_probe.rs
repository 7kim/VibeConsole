//! v7.9 ticket 20: throwaway prototype. One Codex session through `codex app-server` (its
//! JSON-RPC over stdio, one JSON object per line, no `jsonrpc` field): `initialize`,
//! `initialized`, `thread/start`, `turn/start` with one prompt, then read until
//! `turn/completed`. It answers whether sessions VibeConsole starts can move to app-server.
//! Only method names, ids, the turn status, its duration and token counts are read; the
//! agent's own output is never kept or printed.
use serde_json::{Value, json};
use std::io::{BufRead, Write};

/// What one turn came back with.
#[derive(Debug, PartialEq)]
pub struct Turn {
    /// `completed`, `interrupted` or `failed` (the app-server's `TurnStatus`).
    pub status: String,
    pub duration_ms: Option<i64>,
    /// The last `thread/tokenUsage/updated` total for this thread.
    pub tokens: Option<i64>,
}

/// Runs one turn over `from` (the app-server's stdout) and `to` (its stdin). Errors name the
/// stage. The thread is read-only and never asks for approval, so the prototype answers no
/// server request; one arriving is an error naming its method.
pub fn one_turn(
    prompt: &str,
    cwd: &str,
    from: &mut impl BufRead,
    to: &mut impl Write,
) -> crate::Result<Turn> {
    let mut tokens = None;
    call(
        from,
        to,
        1,
        "initialize",
        json!({"clientInfo": {"name": "vibeconsole", "version": env!("CARGO_PKG_VERSION")}}),
        &mut tokens,
    )?;
    send(to, &json!({"method": "initialized"}), "initialized")?;
    let thread = call(
        from,
        to,
        2,
        "thread/start",
        json!({"cwd": cwd, "sandbox": "read-only", "approvalPolicy": "never", "ephemeral": true}),
        &mut tokens,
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
    )?;
    loop {
        let message = read(from, "turn/completed")?;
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
fn call(
    from: &mut impl BufRead,
    to: &mut impl Write,
    id: i64,
    method: &str,
    params: Value,
    tokens: &mut Option<i64>,
) -> crate::Result<Value> {
    send(
        to,
        &json!({"id": id, "method": method, "params": params}),
        method,
    )?;
    loop {
        let message = read(from, method)?;
        if message.get("id") == Some(&json!(id)) {
            if let Some(error) = message.get("error") {
                return Err(format!("{method}: {}", error["message"]).into());
            }
            return Ok(message["result"].clone());
        }
        note(&message, tokens, method)?;
    }
}

fn send(to: &mut impl Write, message: &Value, stage: &str) -> crate::Result<()> {
    writeln!(to, "{message}")
        .and_then(|()| to.flush())
        .map_err(|e| format!("{stage}: write: {e}").into())
}

fn read(from: &mut impl BufRead, stage: &str) -> crate::Result<Value> {
    let mut line = String::new();
    if from
        .read_line(&mut line)
        .map_err(|e| format!("{stage}: read: {e}"))?
        == 0
    {
        return Err(format!("{stage}: codex app-server exited first").into());
    }
    serde_json::from_str(&line).map_err(|e| format!("{stage}: not JSON: {e}").into())
}

/// A notification: keep the token total. A server request: the prototype answers none.
fn note(message: &Value, tokens: &mut Option<i64>, stage: &str) -> crate::Result<()> {
    if message.get("id").is_some() {
        return Err(format!(
            "{stage}: codex asked for {} (the prototype answers no requests)",
            message["method"]
        )
        .into());
    }
    if message["method"] == "thread/tokenUsage/updated" {
        *tokens = message["params"]["tokenUsage"]["total"]["totalTokens"].as_i64();
    }
    Ok(())
}

/// `vibeconsole codex-probe "<prompt>"`: starts the real `codex app-server` in `cwd` and runs
/// [`one_turn`]. Never used by tests.
pub fn run(prompt: &str, cwd: &str) -> crate::Result<String> {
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
    let mut from = std::io::BufReader::new(child.stdout.take().ok_or("start: no stdout")?);
    let turn = one_turn(prompt, cwd, &mut from, &mut to);
    drop(to);
    let _ = child.kill();
    let _ = child.wait();
    let turn = turn?;
    Ok(format!(
        "turn {} · {} ms in the turn, {} ms in all · {} tokens",
        turn.status,
        turn.duration_ms.map_or("?".into(), |ms| ms.to_string()),
        started.elapsed().as_millis(),
        turn.tokens.map_or("?".into(), |t| t.to_string()),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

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
            r#"{"method":"thread/tokenUsage/updated","params":{"threadId":"t1","turnId":"u1","tokenUsage":{"last":{"cachedInputTokens":0,"inputTokens":9000,"outputTokens":5,"reasoningOutputTokens":0,"totalTokens":9005},"total":{"cachedInputTokens":0,"inputTokens":9000,"outputTokens":5,"reasoningOutputTokens":0,"totalTokens":9005}}}}"#,
            r#"{"method":"turn/completed","params":{"threadId":"t1","turn":{"id":"u1","items":[],"status":"completed","durationMs":2100}}}"#,
        ]
        .join("\n");
        let mut sent = Vec::new();
        let turn = one_turn("Reply ok.", "/w", &mut replies.as_bytes(), &mut sent).unwrap();
        assert_eq!(
            turn,
            Turn {
                status: "completed".into(),
                duration_ms: Some(2100),
                tokens: Some(9005)
            }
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
        let failed = one_turn("x", "/w", &mut error.as_bytes(), &mut Vec::new()).unwrap_err();
        assert!(failed.to_string().starts_with("thread/start: "), "{failed}");
        let asks = format!(
            "{}\n{}\n{}\n{}",
            r#"{"id":1,"result":{}}"#,
            r#"{"id":2,"result":{"thread":{"id":"t1"}}}"#,
            r#"{"id":3,"result":{}}"#,
            r#"{"id":0,"method":"item/commandExecution/requestApproval","params":{}}"#
        );
        let failed = one_turn("x", "/w", &mut asks.as_bytes(), &mut Vec::new()).unwrap_err();
        assert!(
            failed
                .to_string()
                .contains("turn/completed: codex asked for \"item/commandExecution"),
            "{failed}"
        );
        let early = one_turn("x", "/w", &mut "".as_bytes(), &mut Vec::new()).unwrap_err();
        assert_eq!(
            early.to_string(),
            "initialize: codex app-server exited first"
        );
    }
}

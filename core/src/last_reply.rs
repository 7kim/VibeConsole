//! v9 ticket 189: the last reply of a Claude or Codex session, from the session file its program
//! keeps. Read only when a catch-up asks, and only that one reply: no prompt, tool result or
//! thinking is given out, and nothing is saved or logged. Neither format is promised: what isn't
//! known gives the reason, never a guess.

use crate::numbers::{codex_file_as, valid_id};
use crate::status::rfc3339;
use crate::system::files;
use serde_json::Value;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// A session file is read from its end, this much of it at most.
// ponytail: a last turn that ends in a longer line isn't known; read further back if one does.
const END: u64 = 8 << 20;

/// The reply that ended a session's last turn, and when.
#[derive(Debug, PartialEq)]
pub struct Reply {
    pub text: String,
    pub at: SystemTime,
}
type Said = Result<Reply, &'static str>;

pub const NOT_FOUND: &str = "its session file wasn't found";
const COMPRESSED: &str = "its session file is compressed";
const OUTSIDE: &str = "its session file isn't a plain file in its program's own folder";
const UNREAD: &str = "its session file can't be read";
const UNKNOWN: &str = "its session file has no turn VibeConsole knows";
pub const RUNNING: &str = "its turn hasn't ended";
const STOPPED: &str = "its turn was stopped";
const FAILED: &str = "its turn ended with an error";
pub const WORDLESS: &str = "its turn ended without one";

/// Of Claude session `id`, under Claude's `projects` folder: `<project>/<id>.jsonl`.
pub fn claude(projects: &Path, id: &str) -> Said {
    let name = valid_id(id).then(|| format!("{id}.jsonl"));
    let name = name.ok_or(NOT_FOUND)?;
    let folders = std::fs::read_dir(projects).map_err(|_| NOT_FOUND)?;
    let file = (folders.flatten().map(|folder| folder.path().join(&name)))
        .find(|file| file.symlink_metadata().is_ok())
        .ok_or(NOT_FOUND)?;
    claude_said(&end_of(projects, &file)?, id)
}
/// Of Codex session `id`, under Codex's `sessions` folder.
pub fn codex(sessions: &Path, id: &str) -> Said {
    match codex_file_as(sessions, id, "jsonl") {
        Some(file) => codex_said(&end_of(sessions, &file)?),
        None if codex_file_as(sessions, id, "jsonl.zst").is_some() => Err(COMPRESSED),
        None => Err(NOT_FOUND),
    }
}
/// The whole lines at the end of `file`, which must be a plain file inside `folder`, links
/// resolved. A line still being written is left out.
fn end_of(folder: &Path, file: &Path) -> Result<Vec<u8>, &'static str> {
    let real = |path: &Path| -> Result<PathBuf, _> { path.canonicalize().map_err(|_| UNREAD) };
    let (folder, file) = (real(folder)?, real(file)?);
    let there = file.symlink_metadata().map_err(|_| UNREAD)?;
    if !file.starts_with(&folder) || !there.is_file() {
        return Err(OUTSIDE);
    }
    let mut options = std::fs::File::options();
    let mut file = (files::never_waits(options.read(true)).open(&file)).map_err(|_| UNREAD)?;
    // Another one may have taken its place since.
    let open = file.metadata().map_err(|_| UNREAD)?;
    if files::identity(&open) != files::identity(&there) {
        return Err(OUTSIDE);
    }
    let mut read = || -> std::io::Result<Vec<u8>> {
        let from = open.len().saturating_sub(END);
        file.seek(SeekFrom::Start(from))?;
        let mut end = Vec::new();
        (&mut file).take(END).read_to_end(&mut end)?;
        end.truncate(end.iter().rposition(|b| *b == b'\n').map_or(0, |at| at + 1));
        if from > 0 {
            let first = end.iter().position(|b| *b == b'\n').map_or(0, |at| at + 1);
            end.drain(..first);
        }
        Ok(end)
    };
    read().map_err(|_| UNREAD)
}
/// The lines that hold one of `words`, the last first.
fn lines<'a>(end: &'a [u8], words: &'a [&str]) -> impl Iterator<Item = Value> + 'a {
    let holds = |line: &[u8], word: &str| line.windows(word.len()).any(|w| w == word.as_bytes());
    (end.rsplit(|b| *b == b'\n'))
        .filter(move |line| words.iter().any(|word| holds(line, word)))
        .filter_map(|line| serde_json::from_slice(line).ok())
}
fn time(line: &Value) -> Option<SystemTime> {
    rfc3339(line["timestamp"].as_str()?)
}
fn reply(text: &str, at: Option<SystemTime>) -> Said {
    match (text.trim(), at) {
        ("", _) => Err(WORDLESS),
        (_, None) => Err(UNKNOWN),
        (text, Some(at)) => Ok(Reply {
            text: text.into(),
            at,
        }),
    }
}
/// How Claude Code starts what a command that is no turn leaves behind (seen in 2.1.358).
const LOCAL: [&str; 5] = [
    "<local-command-",
    "<command-name>",
    "<bash-input>",
    "<bash-stdout>",
    "<bash-stderr>",
];
/// Claude Code writes a message's parts (thinking, text, a tool's call) as a line each, all with
/// the message's ID (seen in 2.1.358). Its last message ends the turn, or asks for a tool.
fn claude_said(end: &[u8], id: &str) -> Said {
    let mut lines = lines(end, &["\"assistant\"", "\"user\""]).filter(|line| {
        // Not a subagent's lines, nor a command the user ran since, as `/model`.
        let said = line["message"]["content"].as_str().unwrap_or_default();
        ["assistant", "user"]
            .iter()
            .any(|kind| line["type"] == *kind)
            && line["isSidechain"] != true
            && !LOCAL.iter().any(|tag| said.starts_with(tag))
    });
    let last = lines.next().ok_or(UNKNOWN)?;
    if last["sessionId"] != id {
        return Err(UNKNOWN);
    }
    if last["type"] == "user" {
        return Err(RUNNING);
    }
    if last["isApiErrorMessage"] == true {
        return Err(FAILED);
    }
    let message = last["message"]["id"].as_str().ok_or(UNKNOWN)?;
    match last["message"]["stop_reason"].as_str() {
        Some("end_turn" | "stop_sequence" | "max_tokens" | "refusal") => {}
        Some("tool_use" | "pause_turn") | None => return Err(RUNNING),
        Some(_) => return Err(UNKNOWN),
    }
    let at = time(&last);
    let mut texts = Vec::new();
    for line in std::iter::once(last.clone())
        .chain(lines)
        .take_while(|line| line["type"] == "assistant" && line["message"]["id"] == message)
    {
        let parts = line["message"]["content"].as_array().ok_or(UNKNOWN)?;
        let said = parts.iter().rev().filter(|part| part["type"] == "text");
        texts.extend(said.filter_map(|part| part["text"].as_str().map(str::to_owned)));
    }
    texts.reverse();
    reply(&texts.join("\n"), at)
}
/// Codex marks each turn's start and end; the end holds the reply (seen in codex-cli 0.180.0).
fn codex_said(end: &[u8]) -> Said {
    // Its `protocol.rs` also takes `turn_*` for `task_*`.
    let kinds = ["\"task_", "\"turn_"];
    for line in lines(end, &kinds).filter(|line| line["type"] == "event_msg") {
        let turn = &line["payload"];
        return match turn["type"].as_str() {
            Some("task_complete" | "turn_complete") => match turn.get("last_agent_message") {
                Some(Value::String(text)) => reply(text, time(&line)),
                Some(Value::Null) => Err(WORDLESS),
                _ => Err(UNKNOWN),
            },
            Some("task_started" | "turn_started") => Err(RUNNING),
            Some("turn_aborted") => Err(STOPPED),
            _ => continue,
        };
    }
    Err(UNKNOWN)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;
    use std::time::{Duration, Instant};

    /// Never in a reply: what the user typed, what a tool gave and what Claude thought.
    pub(crate) const OTHERS: [&str; 3] = ["PROMPT WORDS", "TOOL WORDS", "THINKING WORDS"];
    const ID: &str = "0198c0de-0000-7000-8000-000000000001";
    pub(crate) const NOW: &str = "2026-01-02T03:04:05.000Z";

    fn text(lines: &[Value]) -> String {
        lines.iter().map(|line| format!("{line}\n")).collect()
    }
    fn message(id: &str, stop: &str, part: Value) -> Value {
        json!({"type": "assistant", "sessionId": ID, "isSidechain": false, "timestamp": NOW,
            "message": {"id": id, "role": "assistant", "stop_reason": stop, "content": [part]}})
    }
    fn user(part: Value) -> Value {
        json!({"type": "user", "sessionId": ID, "isSidechain": false, "timestamp": NOW,
            "message": {"role": "user", "content": part}})
    }
    /// A made-up Claude session `id` whose last turn ended with `reply` at `at`.
    pub(crate) fn claude_file(id: &str, reply: &str, at: &str) -> String {
        let side = message("m9", "end_turn", json!({"type": "text", "text": OTHERS[1]}));
        let mut lines = vec![
            user(json!(OTHERS[0])),
            message(
                "m1",
                "tool_use",
                json!({"type": "text", "text": "Looking."}),
            ),
            message(
                "m1",
                "tool_use",
                json!({"type": "tool_use", "input": OTHERS[1]}),
            ),
            user(json!([{"type": "tool_result", "content": OTHERS[1]}])),
            message(
                "m2",
                "end_turn",
                json!({"type": "thinking", "thinking": OTHERS[2]}),
            ),
            message("m2", "end_turn", json!({"type": "text", "text": reply})),
            side,
            user(json!("<local-command-caveat>Caveat")),
            user(json!("<command-name>/model</command-name>")),
            user(json!("<local-command-stdout>Set</local-command-stdout>")),
            json!({"type": "system", "subtype": "stop_hook_summary"}),
            json!({"type": "last-prompt", "lastPrompt": OTHERS[0], "of": "user"}),
        ];
        lines[6]["isSidechain"] = true.into();
        lines[7]["isMeta"] = true.into();
        for line in &mut lines {
            (line["sessionId"], line["timestamp"]) = (id.into(), at.into());
        }
        text(&lines)
    }
    fn event(payload: Value, at: &str) -> Value {
        json!({"type": "event_msg", "timestamp": at, "payload": payload})
    }
    /// A made-up Codex session whose last turn ended with `reply` at `at`.
    pub(crate) fn codex_text(reply: &str, at: &str) -> String {
        text(&[
            json!({"type": "session_meta", "payload": {"id": "x"}}),
            event(json!({"type": "task_started"}), at),
            json!({"type": "response_item", "payload": {"role": "user", "text": OTHERS[0]}}),
            json!({"type": "response_item", "payload": {"output": format!("{} \"task_started\"", OTHERS[1])}}),
            json!({"type": "response_item", "payload": {"type": "reasoning", "text": OTHERS[2]}}),
            event(
                json!({"type": "task_complete", "last_agent_message": reply}),
                at,
            ),
            event(json!({"type": "thread_settings_applied"}), at),
        ])
    }
    fn folder(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("vibeconsole-reply-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
    fn said(reply: &str) -> Said {
        Ok(Reply {
            text: reply.into(),
            at: rfc3339(NOW).unwrap(),
        })
    }

    #[test]
    fn only_the_reply_that_ended_the_last_turn_is_read() {
        let whole = claude_file(ID, "All done.\nTests pass.", NOW);
        assert_eq!(
            claude_said(whole.as_bytes(), ID),
            said("All done.\nTests pass.")
        );
        let whole = codex_text("Moved it.", NOW);
        assert_eq!(codex_said(whole.as_bytes()), said("Moved it."));
    }
    #[test]
    fn a_turn_that_runs_was_stopped_or_failed_and_an_unknown_one_give_the_reason() {
        let done = message("m2", "end_turn", json!({"type": "text", "text": "Old."}));
        let after = |line: Value| claude_said(text(&[done.clone(), line]).as_bytes(), ID);
        let tool = message(
            "m3",
            "tool_use",
            json!({"type": "text", "text": "Now I look."}),
        );
        let mut failed = message(
            "m3",
            "stop_sequence",
            json!({"type": "text", "text": "API"}),
        );
        failed["isApiErrorMessage"] = true.into();
        let mut other = done.clone();
        other["sessionId"] = "another".into();
        // A Stop hook that sent it on.
        let mut hook = user(json!("Stop hook feedback: go on"));
        hook["isMeta"] = true.into();
        let mut untimed = done.clone();
        untimed["timestamp"] = "soon".into();
        for (line, why) in [
            (user(json!("next")), RUNNING),
            (hook, RUNNING),
            (tool, RUNNING),
            (failed, FAILED),
            (
                message("m3", "new_reason", json!({"type": "text", "text": "?"})),
                UNKNOWN,
            ),
            (
                message(
                    "m3",
                    "end_turn",
                    json!({"type": "thinking", "thinking": "hm"}),
                ),
                WORDLESS,
            ),
            (other, UNKNOWN),
            (untimed, UNKNOWN),
        ] {
            assert_eq!(after(line), Err(why));
        }
        let done = event(
            json!({"type": "task_complete", "last_agent_message": "Old."}),
            NOW,
        );
        for (turn, why) in [
            (json!({"type": "task_started"}), RUNNING),
            (json!({"type": "turn_aborted"}), STOPPED),
            (json!({"type": "task_complete"}), UNKNOWN),
            (
                json!({"type": "task_complete", "last_agent_message": null}),
                WORDLESS,
            ),
            (
                json!({"type": "task_complete", "last_agent_message": [1]}),
                UNKNOWN,
            ),
        ] {
            let lines = text(&[done.clone(), event(turn, NOW)]);
            assert_eq!(codex_said(lines.as_bytes()), Err(why));
        }
        for none in ["", "not json\n", "{\"type\":\"event_msg\"}\n"] {
            assert_eq!(codex_said(none.as_bytes()), Err(UNKNOWN));
            assert_eq!(claude_said(none.as_bytes(), ID), Err(UNKNOWN));
        }
    }
    #[test]
    fn a_file_is_found_by_its_id_and_only_inside_its_programs_folder() {
        let dir = folder("found");
        let (projects, sessions) = (dir.join("projects"), dir.join("sessions"));
        let day = sessions.join("2026/01/02");
        std::fs::create_dir_all(projects.join("-w-app")).unwrap();
        std::fs::create_dir_all(&day).unwrap();
        let ours = projects.join(format!("-w-app/{ID}.jsonl"));
        let theirs = day.join(format!("rollout-2026-01-02T03-04-05-{ID}.jsonl"));
        // The newest file of the folder is another session's.
        std::fs::write(
            projects.join("-w-app/newer.jsonl"),
            claude_file("newer", "No.", NOW),
        )
        .unwrap();
        assert_eq!(claude(&projects, ID), Err(NOT_FOUND));
        assert_eq!(claude(&projects, "../-w-app/newer"), Err(NOT_FOUND));
        assert_eq!(codex(&sessions, ID), Err(NOT_FOUND));
        std::fs::write(theirs.with_extension("jsonl.zst"), "packed").unwrap();
        assert_eq!(codex(&sessions, ID), Err(COMPRESSED));
        // A line still being written is no line yet.
        std::fs::write(&ours, claude_file(ID, "Done.", NOW) + "{\"type\":\"user\"").unwrap();
        std::fs::write(
            &theirs,
            codex_text("Done.", NOW) + "{\"type\":\"event_msg\"",
        )
        .unwrap();
        assert_eq!(claude(&projects, ID), said("Done."));
        assert_eq!(codex(&sessions, ID), said("Done."));
        // The same files, elsewhere, behind a link.
        for (file, read) in [
            (&ours, &(|| claude(&projects, ID)) as &dyn Fn() -> Said),
            (&theirs, &|| codex(&sessions, ID)),
        ] {
            let outside = dir.join("outside.jsonl");
            std::fs::rename(file, &outside).unwrap();
            std::os::unix::fs::symlink(&outside, file).unwrap();
            assert_eq!(read(), Err(OUTSIDE));
            std::fs::remove_file(file).unwrap();
            std::fs::create_dir(file).unwrap();
            assert_eq!(read(), Err(OUTSIDE));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
    /// 200 MB, all but its end a hole: read whole, it would take far longer than its end does.
    #[test]
    fn only_the_end_of_a_big_file_is_read() {
        use std::io::Write;
        let dir = folder("big");
        std::fs::create_dir_all(dir.join("p")).unwrap();
        let file = dir.join(format!("p/{ID}.jsonl"));
        let mut big = std::fs::File::create(&file).unwrap();
        big.set_len(200 << 20).unwrap();
        big.seek(SeekFrom::End(0)).unwrap();
        write!(big, "\n{}", claude_file(ID, "Done.", NOW)).unwrap();
        assert!(end_of(&dir, &file).unwrap().len() < 1 << 20);
        let began = Instant::now();
        assert_eq!(claude(&dir, ID), said("Done."));
        assert!(
            began.elapsed() < Duration::from_secs(2),
            "{:?}",
            began.elapsed()
        );
        // One turn longer than what is read: its words can't be known.
        let long = message(
            "m3",
            "end_turn",
            json!({"type": "text", "text": "x".repeat(9 << 20)}),
        );
        writeln!(big, "{long}").unwrap();
        assert_eq!(claude(&dir, ID), Err(UNKNOWN));
        std::fs::remove_dir_all(dir).unwrap();
    }
}

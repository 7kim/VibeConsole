//! v9 ticket 23: the Codex app (OpenAI's ChatGPT desktop app) and the Claude app, opened by the
//! links they document. A link fills the prompt in; only the user can send it.
//! <https://learn.chatgpt.com/docs/reference/commands#deep-links>,
//! <https://support.claude.com/en/articles/14729294-open-claude-desktop-with-a-link>

use crate::Result;
use crate::numbers::{codex_days, newest_first, start_time};
use crate::status::{one_line, rfc3339};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::SystemTime;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChatApp {
    Codex,
    Claude,
}
/// One argument of a program is at most 128 KiB on Linux, and the link is one.
const LONGEST_LINK: usize = 120_000;
/// The Claude app cuts a prompt at "roughly 14,000 characters": refused well before that.
const LONGEST_CLAUDE_PROMPT: usize = 13_000;

impl ChatApp {
    pub const ALL: [Self; 2] = [Self::Codex, Self::Claude];
    /// As it is saved, and the scheme of its links.
    pub fn word(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Claude => "claude",
        }
    }
    pub fn parse(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|app| app.word() == word)
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Codex => "Codex app",
            Self::Claude => "Claude app",
        }
    }
    /// What to say when nothing opens its links.
    pub fn missing(self) -> &'static str {
        match self {
            Self::Codex => {
                "the Codex app isn't installed (it is in the ChatGPT desktop app: learn.chatgpt.com/docs/linux/linux-app)"
            }
            Self::Claude => {
                "the Claude app isn't installed; Anthropic offers it for Ubuntu and Debian, not for Fedora"
            }
        }
    }
    /// The link to a new session in `folder` with `prompt` filled in. Too long: refused, not cut.
    pub fn new_session(self, prompt: &str, folder: &str) -> Result<String> {
        let characters = prompt.encode_utf16().count();
        if self == Self::Claude && characters > LONGEST_CLAUDE_PROMPT {
            return Err(format!(
                "the prompt is {characters} characters; the Claude app cuts one over about {LONGEST_CLAUDE_PROMPT}, so nothing was opened"
            )
            .into());
        }
        let (prompt, folder) = (encoded(prompt), encoded(folder));
        let link = match self {
            Self::Codex => format!("codex://new?prompt={prompt}&path={folder}"),
            Self::Claude => format!("claude://code/new?q={prompt}&folder={folder}"),
        };
        if link.len() > LONGEST_LINK {
            return Err(format!(
                "the prompt is too long for a link to the {}: {} characters once encoded, at most {LONGEST_LINK}; nothing was opened",
                self.name(),
                link.len()
            )
            .into());
        }
        Ok(link)
    }
}
/// `text` as one value of a link: everything but RFC 3986's unreserved characters as `%XX`.
fn encoded(text: &str) -> String {
    use std::fmt::Write;
    text.bytes().fold(String::new(), |mut out, b| {
        match b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            true => out.push(char::from(b)),
            false => write!(out, "%{b:02X}").expect("a String takes any text"),
        }
        out
    })
}
pub(crate) fn codex_chat_link(id: &str) -> String {
    format!("codex://threads/{id}")
}
/// A chat's ID: a UUID, so `new` and other pages of the app are never taken for a chat.
pub(crate) fn valid_chat(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}
/// The chat's ID in what the Codex app's "Copy chat deep link" copies, or the ID itself.
pub fn pasted_chat(text: &str) -> Result<String> {
    let text = text.trim();
    let id = text.strip_prefix("codex://threads/").unwrap_or(text);
    match valid_chat(id) {
        true => Ok(id.to_ascii_lowercase()),
        false => Err("a chat's link looks like codex://threads/ and its ID; copy it in the Codex app with Ctrl+Alt+L".into()),
    }
}

/// v9 ticket 170: a chat Codex saved on this computer. Its name and folder are the user's own:
/// shown in the list, never saved, counted, logged or sent.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CodexChat {
    pub id: String,
    pub name: Option<String>,
    /// None: its session file can't be read, or is compressed (codex-cli 0.179.0 keeps older
    /// ones as `.jsonl.zst`); its name is then from Codex's index.
    pub folder: Option<String>,
    pub started: SystemTime,
}
/// The `most` newest chats in Codex's folder `home` (`$CODEX_HOME` or `~/.codex`), newest
/// first. Only read, and of a session file only its first line. What can't be read is skipped.
pub fn codex_chats(home: &Path, most: usize) -> Vec<CodexChat> {
    chats(home, most, &mut first_line)
}
fn chats(
    home: &Path,
    most: usize,
    read: &mut dyn FnMut(&Path) -> Option<Vec<u8>>,
) -> Vec<CodexChat> {
    let sessions = home.join("sessions");
    let named = names(home);
    let mut seen = BTreeSet::new();
    let mut unread = BTreeSet::new();
    let mut chats = Vec::new();
    for file in codex_days(&sessions).flat_map(|day| newest_first(&day)) {
        if chats.len() == most {
            break;
        }
        let Some(name) = (file.file_name().and_then(|n| n.to_str()))
            .and_then(|name| name.strip_prefix("rollout-"))
        else {
            continue;
        };
        let line = name.ends_with(".jsonl").then(|| read(&file)).flatten();
        match line.and_then(|line| session(&line)) {
            Some((chat, users)) => {
                if seen.insert(chat.id.clone()) && users {
                    chats.push(chat);
                }
            }
            None => {
                let id = name
                    .split('.')
                    .next()
                    .and_then(|n| n.get(n.len().checked_sub(36)?..));
                unread.extend(id.filter(|id| valid_chat(id)).map(str::to_ascii_lowercase));
            }
        }
    }
    // What the index knows of a chat whose file is there but can't be read. Its time is when the
    // chat began, from its ID: the index's own is newer once the chat is renamed.
    for id in unread.difference(&seen) {
        if let Some((_, at)) = named.get(id)
            && let Some(started) = start_time(id).or(*at)
        {
            chats.push(CodexChat {
                id: id.clone(),
                name: None,
                folder: None,
                started,
            });
        }
    }
    chats.sort_by_key(|chat| std::cmp::Reverse(chat.started));
    chats.truncate(most);
    for chat in &mut chats {
        chat.name = named.get(&chat.id).and_then(|(name, _)| name.clone());
    }
    chats
}
/// Each chat's name and the time of its line in `session_index.jsonl`; the last line counts.
fn names(home: &Path) -> BTreeMap<String, (Option<String>, Option<SystemTime>)> {
    let path = home.join("session_index.jsonl");
    let text = match path.is_file() {
        true => std::fs::read(path).unwrap_or_default(),
        false => Vec::new(),
    };
    (text.split(|b| *b == b'\n'))
        .filter_map(|line| {
            let line: Value = serde_json::from_slice(line).ok()?;
            let name = Some(one_line(line["thread_name"].as_str()?)).filter(|n| !n.is_empty());
            let at = line["updated_at"].as_str().and_then(rfc3339);
            Some((chat_id(&line["id"])?, (name, at)))
        })
        .collect()
}
fn chat_id(id: &Value) -> Option<String> {
    (id.as_str().filter(|id| valid_chat(id))).map(str::to_ascii_lowercase)
}
/// The chat a session file's first line starts, and whether it is the user's: not a subagent's,
/// Codex's own, or `codex exec`'s.
fn session(line: &[u8]) -> Option<(CodexChat, bool)> {
    let line: Value = serde_json::from_slice(line).ok()?;
    let meta = (line["type"] == "session_meta").then_some(&line["payload"])?;
    let source = &meta["source"];
    let users = source != "exec"
        && source.get("subagent").is_none()
        && source.get("internal").is_none()
        && meta["thread_source"] != "subagent";
    let chat = CodexChat {
        id: chat_id(&meta["id"])?,
        name: None,
        folder: (meta["cwd"].as_str().map(one_line)).filter(|folder| !folder.is_empty()),
        started: rfc3339(meta["timestamp"].as_str()?)?,
    };
    Some((chat, users))
}
/// The first line is long (the model's instructions, 30 KB in codex-cli 0.179.0); one over
/// 4 MiB is cut, so it isn't JSON and is skipped. A pipe is never opened: it would wait.
fn first_line(path: &Path) -> Option<Vec<u8>> {
    use std::io::{BufRead, BufReader, Read};
    if !path.is_file() {
        return None;
    }
    let mut line = Vec::new();
    let file = std::fs::File::open(path).ok()?.take(4 << 20);
    BufReader::new(file).read_until(b'\n', &mut line).ok()?;
    Some(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uuid(n: u32) -> String {
        format!("0199a213-81c0-7800-8aa1-{n:012x}")
    }
    fn home(name: &str) -> std::path::PathBuf {
        let home = std::env::temp_dir().join(format!("vibeconsole-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        home
    }
    /// A session file of `day` (`2026/01/02`), begun at `clock`, with a line after its first.
    fn session_file(home: &Path, day: &str, clock: &str, id: &str, source: &str) {
        let dir = home.join("sessions").join(day);
        std::fs::create_dir_all(&dir).unwrap();
        let date = day.replace('/', "-");
        std::fs::write(
            dir.join(format!("rollout-{date}T{}-{id}.jsonl", clock.replace(':', "-"))),
            format!(
                "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{id}\",\"timestamp\":\"{date}T{clock}.000Z\",\"cwd\":\"/work/{}\",\"source\":{source}}}}}\nnot read\n",
                &id[34..]
            ),
        )
        .unwrap();
    }
    fn packed(home: &Path, day: &str, id: &str) {
        let dir = home.join("sessions").join(day);
        std::fs::create_dir_all(&dir).unwrap();
        let date = day.replace('/', "-");
        let file = format!("rollout-{date}T10-00-00-{id}.jsonl.zst");
        std::fs::write(dir.join(file), "compressed").unwrap();
    }
    fn named(id: &str, name: &str, at: &str) -> String {
        format!("{{\"id\":\"{id}\",\"thread_name\":\"{name}\",\"updated_at\":\"{at}\"}}\n")
    }
    fn listed(chats: &[CodexChat]) -> Vec<(String, Option<&str>, Option<&str>)> {
        (chats.iter())
            .map(|c| (c.id.clone(), c.name.as_deref(), c.folder.as_deref()))
            .collect()
    }

    #[test]
    fn only_the_users_chats_are_listed_each_once_whatever_else_is_there() {
        let home = home("codex-chats");
        let user = "\"cli\"";
        let subagent = r#"{"subagent":{"thread_spawn":{"depth":1}}}"#;
        session_file(&home, "2026/01/02", "10:00:00", &uuid(1), user);
        session_file(&home, "2026/01/02", "11:00:00", &uuid(2), subagent);
        session_file(&home, "2026/01/02", "12:00:00", &uuid(3), "\"exec\"");
        session_file(&home, "2026/01/03", "09:00:00", &uuid(4), "\"vscode\"");
        session_file(&home, "2026/01/03", "10:00:00", &uuid(1), user); // the chat again
        session_file(
            &home,
            "2026/01/03",
            "11:00:00",
            &uuid(8),
            r#"{"internal":"x"}"#,
        );
        let day = home.join("sessions/2026/01/03");
        std::fs::write(
            day.join("rollout-broken.jsonl"),
            "{\"type\":\"session_meta\"",
        )
        .unwrap();
        std::fs::write(day.join("rollout-binary.jsonl"), [0xff, 0xfe, b'\n']).unwrap();
        std::fs::write(day.join("rollout-empty.jsonl"), "").unwrap();
        std::fs::create_dir(day.join("rollout-folder.jsonl")).unwrap();
        // Compressed: listed by its name, never as an unnamed row (a subagent's has none either).
        packed(&home, "2026/01/01", &uuid(5));
        packed(&home, "2026/01/01", &uuid(9));
        let bad = "../../settings-7800-8aa1-bbab2a035a53";
        let bad_file = format!(
            "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{bad}\",\"timestamp\":\"2026-01-03T00:00:00Z\",\"cwd\":\"/w\",\"source\":\"cli\"}}}}\n"
        );
        std::fs::write(day.join("rollout-bad.jsonl"), bad_file).unwrap();
        let index = [
            named(&uuid(1), "First name", "2026-01-02T10:00:00.5Z"),
            "{\"id\": broken\n\n".into(),
            named(bad, "Bad ID", "2026-01-04T10:00:00Z"),
            named(&uuid(3), "An exec run", "2026-01-04T10:00:00Z"),
            // Only in the index: its file is compressed.
            named(
                &uuid(5),
                "Tab\\there \\u001b[31mred\\u202e",
                "2026-01-01T10:00:00Z",
            ),
            named(&uuid(6), "No time", "yesterday"),
            named(&uuid(1), "Renamed", "2026-01-05T10:00:00Z"),
        ]
        .concat();
        let index = [index.as_bytes(), b"\xff\xfe\n"].concat();
        std::fs::write(home.join("session_index.jsonl"), index).unwrap();
        assert_eq!(
            listed(&codex_chats(&home, 30)),
            [
                (uuid(1), Some("Renamed"), Some("/work/01")),
                (uuid(4), None, Some("/work/04")),
                (uuid(5), Some("Tab here [31mred"), None),
            ]
        );
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn thousands_of_sessions_are_read_only_until_the_list_is_full() {
        let home = home("codex-many");
        for n in 0..3000 {
            let day = format!("2026/{:02}/{:02}", 1 + n / 280, 1 + n / 10 % 28);
            let source = if n % 10 == 9 { "\"exec\"" } else { "\"cli\"" };
            session_file(
                &home,
                &day,
                &format!("10:00:{:02}", n % 10),
                &uuid(n),
                source,
            );
        }
        // Compressed chats: their IDs say when they began (2026-01-01 10:00, 2026-11-28 10:00),
        // so the old one, renamed since, is no newer for it.
        let old = "019b78ff-f900-7800-8aa1-000000000007";
        let recent = "01a22198-ed00-7800-8aa1-000000000008";
        packed(&home, "2026/01/01", old);
        packed(&home, "2026/11/28", recent);
        let index = named(old, "Old", "2026-12-01T10:00:00Z")
            + &named(recent, "Recent", "2026-11-28T10:00:00Z");
        std::fs::write(home.join("session_index.jsonl"), index).unwrap();
        let mut read = 0;
        let found = chats(&home, 30, &mut |file| {
            read += 1;
            first_line(file)
        });
        let mut newest = vec![recent.to_owned()];
        newest.extend((0..3000).rev().filter(|n| n % 10 != 9).map(uuid).take(29));
        assert_eq!(
            found.iter().map(|c| c.id.clone()).collect::<Vec<_>>(),
            newest
        );
        // 30 rows' files and the 4 `exec` runs' among them.
        assert_eq!(read, 34);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn links_carry_the_prompt_and_folder_safely_encoded() {
        let prompt = "Say \"hi\" & it's 100%\n?a=b#c + é";
        let encoded = "Say%20%22hi%22%20%26%20it%27s%20100%25%0A%3Fa%3Db%23c%20%2B%20%C3%A9";
        assert_eq!(
            ChatApp::Codex.new_session(prompt, "/work/a b&c").unwrap(),
            format!("codex://new?prompt={encoded}&path=%2Fwork%2Fa%20b%26c")
        );
        assert_eq!(
            ChatApp::Claude.new_session(prompt, "/work/a b&c").unwrap(),
            format!("claude://code/new?q={encoded}&folder=%2Fwork%2Fa%20b%26c")
        );
    }

    #[test]
    fn a_prompt_too_long_for_a_link_is_refused_not_cut() {
        let fits = |app: ChatApp, prompt: &str| app.new_session(prompt, "/w");
        assert!(fits(ChatApp::Claude, &"a".repeat(13_000)).is_ok());
        let error = fits(ChatApp::Claude, &"a".repeat(13_001)).unwrap_err();
        assert!(error.to_string().contains("13001 characters"), "{error}");
        // Encoded, a character can take three times its bytes.
        assert!(fits(ChatApp::Codex, &"a".repeat(100_000)).is_ok());
        let error = fits(ChatApp::Codex, &"&".repeat(41_000)).unwrap_err();
        assert!(error.to_string().contains("too long for a link"), "{error}");
    }

    #[test]
    fn a_chat_is_its_copied_link_or_its_id() {
        let id = "0199a213-81c0-7800-8aa1-bbab2a035a53";
        for text in [
            id.to_owned(),
            format!(" codex://threads/{id}\n"),
            id.to_uppercase(),
        ] {
            assert_eq!(pasted_chat(&text).unwrap(), id);
        }
        for text in [
            "",
            "new",
            "codex://threads/new",
            "codex://settings",
            "https://x.example/",
        ] {
            assert!(pasted_chat(text).is_err(), "{text}");
        }
        assert!(pasted_chat(&format!("codex://threads/{id}/../../settings")).is_err());
    }
}

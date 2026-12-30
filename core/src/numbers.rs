//! v9 ticket 03: each agent session's numbers for the Live page, by session ID: context,
//! tokens, cost, model and its account's limits. Claude's come from its status line
//! (`vibeconsole statusline`, written by the session ID in its JSON); Codex's from its own
//! session file, where only `session_meta`, `turn_context` and `token_count` lines are read,
//! for numbers and the model name. No prompt or reply is ever kept.

use crate::Result;
use std::path::{Path, PathBuf};

/// One limit window of an account: `5h` or `week` (other windows by hours), percent used,
/// and when it resets (Unix seconds).
#[derive(Clone, Debug, PartialEq)]
pub struct Limit {
    pub name: String,
    pub used: u8,
    pub resets: u64,
}

/// What a session reported. `account` names whose limits these are (`claude:<config dir>`,
/// `codex:<account id>`); limits belong to it, never to the session.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Numbers {
    pub model: Option<String>,
    pub used: Option<u8>,
    pub size: Option<u64>,
    pub tokens: Option<u64>,
    pub cost: Option<f64>,
    pub account: Option<String>,
    pub limits: Vec<Limit>,
    /// Claude's transcript, whose per-message usage sums the session's tokens.
    pub transcript: Option<PathBuf>,
}

/// `<dir>/numbers-<session id>`.
fn numbers_file(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("numbers-{id}"))
}

/// A session ID as hooks and status lines give it: letters, digits, `-` and `_`.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && (id.chars()).all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// A model name as shown: printable, one line, at most 40 characters.
fn model_name(name: &str) -> Option<String> {
    let name: String = (name.chars())
        .filter(|c| !c.is_control())
        .take(40)
        .collect();
    Some(name.trim().to_owned()).filter(|n| !n.is_empty())
}

fn percent(value: &serde_json::Value) -> Option<u8> {
    let p = value.as_f64().filter(|p| p.is_finite())?;
    Some(p.clamp(0.0, 100.0).round() as u8)
}

/// Claude's `rate_limits`: `five_hour` and `seven_day`, each `used_percentage` and
/// `resets_at`; an absent window is left out.
fn claude_limits(json: &serde_json::Value) -> Vec<Limit> {
    [("five_hour", "5h"), ("seven_day", "week")]
        .into_iter()
        .filter_map(|(key, name)| {
            let window = &json["rate_limits"][key];
            Some(Limit {
                name: name.into(),
                used: percent(&window["used_percentage"])?,
                resets: window["resets_at"].as_u64()?,
            })
        })
        .collect()
}

/// v9 ticket 03: Claude Code's status line JSON (`input`) to `<dir>/numbers-<session_id>`,
/// atomically, for any session (an Orca pane's as much as a tmux agent's). `account` is the
/// Claude config folder the status line runs under.
pub fn write_claude(input: &str, account: &str, dir: &Path) -> Result<()> {
    let json: serde_json::Value = serde_json::from_str(input)?;
    let id = (json["session_id"].as_str())
        .filter(|id| valid_id(id))
        .ok_or("session_id is missing or not letters, digits, - and _")?;
    let window = &json["context_window"];
    let cost = (json["cost"]["total_cost_usd"].as_f64()).filter(|c| c.is_finite() && *c >= 0.0);
    let limits = claude_limits(&json)
        .into_iter()
        .map(|l| serde_json::json!([l.name, l.used, l.resets]))
        .collect::<Vec<_>>();
    let kept = serde_json::json!({
        "account": format!("claude:{account}"),
        "model": json["model"]["display_name"].as_str().and_then(model_name),
        "used": percent(&window["used_percentage"]),
        "size": window["context_window_size"].as_u64(),
        "cost": cost,
        "limits": limits,
        // v9 ticket 25: ours, from an agent with no transcript to sum (OpenCode).
        "tokens": json["total_tokens"].as_u64(),
        "transcript": json["transcript_path"].as_str().filter(|p| p.starts_with('/')),
    });
    std::fs::create_dir_all(dir)?;
    crate::actions::write_atomic(&numbers_file(dir, id), &format!("{kept}\n"))
}

/// What Claude's status line last wrote for session `id`, and when.
pub fn read_claude(dir: &Path, id: &str) -> Option<(Numbers, std::time::SystemTime)> {
    if !valid_id(id) {
        return None;
    }
    let file = numbers_file(dir, id);
    let at = std::fs::metadata(&file).ok()?.modified().ok()?;
    let json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(file).ok()?).ok()?;
    let limits = (json["limits"].as_array().into_iter().flatten())
        .filter_map(|l| {
            Some(Limit {
                name: l[0]
                    .as_str()
                    .filter(|n| matches!(*n, "5h" | "week"))?
                    .into(),
                used: u8::try_from(l[1].as_u64()?).ok().filter(|u| *u <= 100)?,
                resets: l[2].as_u64()?,
            })
        })
        .collect();
    let numbers = Numbers {
        model: json["model"].as_str().and_then(model_name),
        used: json["used"]
            .as_u64()
            .and_then(|u| u8::try_from(u).ok())
            .filter(|u| *u <= 100),
        size: json["size"].as_u64(),
        tokens: json["tokens"].as_u64(),
        cost: json["cost"].as_f64().filter(|c| c.is_finite() && *c >= 0.0),
        account: json["account"].as_str().map(str::to_owned),
        limits,
        transcript: (json["transcript"].as_str())
            .filter(|p| p.starts_with('/'))
            .map(PathBuf::from),
    };
    Some((numbers, at))
}

/// When a Codex session began, from its ID (a UUIDv7 begins with 48 bits of Unix milliseconds).
/// None for an ID of another form.
pub(crate) fn start_time(id: &str) -> Option<std::time::SystemTime> {
    let hex = id.replace('-', "");
    if hex.len() != 32 || hex.as_bytes()[12] != b'7' {
        return None;
    }
    let ms = u64::from_str_radix(&hex[..12], 16).ok()?;
    std::time::UNIX_EPOCH.checked_add(std::time::Duration::from_millis(ms))
}

/// v9 ticket 60: the day folders a Codex session's file can be in, from the start time in its ID.
/// Codex files by local day, so the UTC day and the ones either side.
fn start_days(id: &str) -> Option<[String; 3]> {
    let began = start_time(id)?.duration_since(std::time::UNIX_EPOCH).ok()?;
    let day = (began.as_secs() / (24 * 3600)) as i64;
    Some([day, day - 1, day + 1].map(|day| {
        let (y, m, d) = crate::usage::civil(day);
        format!("{y:04}/{m:02}/{d:02}")
    }))
}

/// What is in `dir`, last name first; nothing when it can't be read.
pub(crate) fn newest_first(dir: &Path) -> Vec<PathBuf> {
    let mut entries = (std::fs::read_dir(dir).into_iter().flatten().flatten())
        .map(|e| e.path())
        .collect::<Vec<_>>();
    entries.sort_by(|a, b| b.cmp(a));
    entries
}
/// Codex's day folders under `sessions`, newest first, each listed only when it is reached.
pub(crate) fn codex_days(sessions: &Path) -> impl Iterator<Item = PathBuf> {
    (newest_first(sessions).into_iter())
        .flat_map(|year| newest_first(&year))
        .flat_map(|month| newest_first(&month))
}

/// v9 ticket 03: Codex's session file for session `id` under `sessions`
/// (`<CODEX_HOME>/sessions/<year>/<month>/<day>/rollout-<time>-<id>.jsonl`): its start day's
/// folder first (ticket 60), then newest day first.
pub fn codex_file(sessions: &Path, id: &str) -> Option<PathBuf> {
    codex_file_as(sessions, id, "jsonl")
}
/// The same, with another ending: Codex compresses older ones to `jsonl.zst`.
pub(crate) fn codex_file_as(sessions: &Path, id: &str, ending: &str) -> Option<PathBuf> {
    if !valid_id(id) {
        return None;
    }
    let end = format!("-{id}.{ending}");
    let started = (start_days(id).into_iter().flatten()).map(|day| sessions.join(day));
    // Review: else only the newest 31 day folders (a rollout is filed under its start day).
    // ponytail: an ID with no start time in it shows no numbers past those 31.
    for day in started.chain(codex_days(sessions).take(31)) {
        let found = (newest_first(&day).into_iter()).find(|file| {
            (file.file_name().and_then(|n| n.to_str()))
                .is_some_and(|n| n.starts_with("rollout-") && n.ends_with(&end))
        });
        if found.is_some() {
            return found;
        }
    }
    None
}

/// Where a Codex session file was read to, and what it said so far.
#[derive(Clone, Debug, Default)]
pub struct CodexRead {
    read: u64,
    pub numbers: Numbers,
}

/// v9 ticket 03: a Codex session file's new complete lines into `cache`. Only lines whose
/// type is `session_meta` (the account), `turn_context` (the model) or `token_count`
/// (tokens, context, limits) are kept from; a `token_count` without limits keeps the last.
/// Review: read a line at a time (a rollout can be hundreds of MB); a half-written last line
/// waits for its end, and only lines naming a kept type are parsed.
/// Review: at most `READ_EACH` bytes a call (a first read of a long session spreads over
/// refreshes), and a line over `LINE_MOST` (a compacted history, an image) is skipped
/// without being held.
pub fn read_codex(path: &Path, cache: &mut CodexRead) -> std::io::Result<()> {
    use std::io::{BufRead, Read, Seek, SeekFrom};
    const READ_EACH: u64 = 8 << 20;
    const LINE_MOST: u64 = 4 << 20;
    let mut file = std::fs::File::open(path)?;
    if file.metadata()?.len() < cache.read {
        *cache = CodexRead::default(); // a new file in the same place
    }
    file.seek(SeekFrom::Start(cache.read))?;
    let mut reader = std::io::BufReader::new(file);
    let mut line = Vec::new();
    let start = cache.read;
    // With no account ID, the account is the Codex home (`<home>/sessions/<y>/<m>/<d>/…`).
    let home = path.ancestors().nth(5).and_then(Path::to_str).unwrap_or("");
    while cache.read - start < READ_EACH {
        line.clear();
        let read = (&mut reader).take(LINE_MOST).read_until(b'\n', &mut line)?;
        if read == 0 {
            return Ok(());
        }
        if line.last() != Some(&b'\n') {
            if (read as u64) < LINE_MOST {
                return Ok(()); // a line still being written
            }
            // Too long to keep: skip to its end, or wait for it.
            let mut skipped = read as u64;
            loop {
                line.clear();
                let more = (&mut reader).take(LINE_MOST).read_until(b'\n', &mut line)?;
                if more == 0 {
                    return Ok(());
                }
                skipped += more as u64;
                if line.last() == Some(&b'\n') {
                    break;
                }
            }
            cache.read += skipped;
            continue;
        }
        cache.read += read as u64;
        let kept = [
            &b"\"session_meta\""[..],
            b"\"turn_context\"",
            b"\"token_count\"",
        ];
        if !kept.iter().any(|k| line.windows(k.len()).any(|w| w == *k)) {
            continue;
        }
        let Ok(json) = serde_json::from_slice::<serde_json::Value>(&line) else {
            continue;
        };
        let payload = &json["payload"];
        let numbers = &mut cache.numbers;
        match (json["type"].as_str(), payload["type"].as_str()) {
            (Some("session_meta"), _) => {
                let account = (payload["creator_account_id"].as_str())
                    .filter(|a| valid_id(a))
                    .map_or_else(|| format!("codex:{home}"), |a| format!("codex:{a}"));
                numbers.account = Some(account);
            }
            (Some("turn_context"), _) => {
                if let Some(model) = payload["model"].as_str().and_then(model_name) {
                    numbers.model = Some(model);
                }
            }
            (Some("event_msg"), Some("token_count")) => {
                let info = &payload["info"];
                // Review: cache reads are the same tokens read again; Claude's count leaves
                // them out, so Codex's does too.
                let usage = &info["total_token_usage"];
                if let Some(total) = usage["total_tokens"].as_u64() {
                    let cached = usage["cached_input_tokens"].as_u64().unwrap_or(0);
                    numbers.tokens = Some(total.saturating_sub(cached));
                }
                let window = info["model_context_window"].as_u64().filter(|w| *w > 0);
                if let (Some(window), Some(last)) =
                    (window, info["last_token_usage"]["total_tokens"].as_u64())
                {
                    numbers.size = Some(window);
                    numbers.used = Some((last.min(window) * 100 / window) as u8);
                }
                // Review: only the account's main bucket (`codex`); another (`premium`) has
                // limits of its own.
                let bucket = payload["rate_limits"]["limit_id"].as_str();
                let limits = (["primary", "secondary"].iter())
                    .filter(|_| bucket.is_none_or(|b| b == "codex"))
                    .filter_map(|key| {
                        let limit = &payload["rate_limits"][key];
                        let minutes = limit["window_minutes"].as_u64()?;
                        let name = match minutes {
                            300 => "5h".to_owned(),
                            10080 => "week".to_owned(),
                            m => format!("{}h", m / 60),
                        };
                        Some(Limit {
                            name,
                            used: percent(&limit["used_percent"])?,
                            resets: limit["resets_at"].as_u64()?,
                        })
                    })
                    .collect::<Vec<_>>();
                if !limits.is_empty() {
                    numbers.limits = limits;
                }
            }
            _ => {}
        }
    }
    Ok(()) // the rest waits for the next refresh
}

/// v9 ticket 198: the settings folder session (`id`, `program`) runs with: the one its hook saw
/// (`home` when it saw none). With a file from before that ticket: its launch line's, else its
/// process's (when `ask`ed), else `home`. `agent`: the name and launch line of the agent it is,
/// when VibeConsole starts that one itself.
pub(crate) fn session_home(
    dir: &Path,
    (id, program): (&str, &str),
    agent: Option<(&str, &str)>,
    home: &Path,
    ask: bool,
) -> PathBuf {
    let tool = (crate::status::TOOLS.iter()).find(|tool| tool.program == program);
    let variable = tool.map_or("", |tool| tool.folder_variable);
    let kept = || crate::status::last_folder_in(dir, agent?.0, id, home);
    let named = || {
        (agent?.1.split_whitespace())
            .find_map(|word| word.strip_prefix(variable)?.strip_prefix('='))
            .filter(|folder| folder.starts_with('/'))
            .map(PathBuf::from)
    };
    kept().or_else(named).unwrap_or_else(|| {
        match crate::status::session_pid_in(dir, id).filter(|pid| ask && *pid > 0) {
            Some(pid) => home_of(pid, variable, home),
            None => home.to_owned(),
        }
    })
}
/// v9 ticket 03 review: the settings folder process `pid` runs with: the one `variable` (Codex's
/// `CODEX_HOME`) names there, else `home`. A second account usually runs under its own.
fn home_of(pid: u32, variable: &str, home: &Path) -> PathBuf {
    (crate::system::process::environment(pid).iter())
        .find_map(|var| var.strip_prefix(variable.as_bytes())?.strip_prefix(b"="))
        .filter(|dir| dir.first() == Some(&b'/'))
        .and_then(|dir| std::str::from_utf8(dir).ok())
        .map_or_else(|| home.to_owned(), PathBuf::from)
}

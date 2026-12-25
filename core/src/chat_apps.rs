//! v9 ticket 23: the Codex app (OpenAI's ChatGPT desktop app) and the Claude app, opened by the
//! links they document. A link fills the prompt in; only the user can send it.
//! <https://learn.chatgpt.com/docs/reference/commands#deep-links>,
//! <https://support.claude.com/en/articles/14729294-open-claude-desktop-with-a-link>

use crate::Result;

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

#[cfg(test)]
mod tests {
    use super::*;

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

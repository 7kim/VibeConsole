//! The action families: which a control may use, which one an assignment belongs to, and the
//! starred ones.

use crate::mappings::{self, Mapping};

pub const FAMILY_WORDS: [&str; FAMILIES.len()] = [
    "shortcut",
    "app",
    "music",
    "prompt",
    "command",
    "sequence",
    "choice",
    "value",
    "orca",
    "t3",
    "herdr",
    "prompt-sequence",
    "terminal",
    "favourites",
    "your-families",
    "tmux",
    "mouse",
    "fedora",
    "browser",
    "agent-knob",
    "voice",    // v7.9 ticket 33
    "agents",   // v7.9 ticket 36
    "password", // v9 ticket 01
    "apps",     // v9 ticket 23
    "rex",      // v9 ticket 166
];
pub fn family_star(family: usize) -> String {
    format!("family:{}", FAMILY_WORDS[family])
}
pub fn action_star(family: usize, label: &str) -> String {
    format!("action:{}:{label}", FAMILY_WORDS[family])
}
/// v7.8 ticket 18: what a starred action names: (family, row label).
pub fn starred_action(key: &str) -> Option<(usize, &str)> {
    let (word, label) = key.strip_prefix("action:")?.split_once(':')?;
    Some((FAMILY_WORDS.iter().position(|w| *w == word)?, label))
}

/// v7.9 ticket 01: Favourites' rows (label, star): starred families first, as their own
/// group, then each starred action under its family ("Music & Sound → Next track"), in
/// family order. A star whose family is gone is skipped; profile stars belong to 6 Apps &
/// profiles. (Before, only action stars counted, so family stars showed "Favourites (0)".)
pub fn favourite_rows(config: &mappings::Config) -> Vec<(String, String)> {
    let migrated = migrated_stars(config);
    let stars = migrated.as_deref().unwrap_or(&config.favourites);
    let families = stars.iter().filter_map(|key| {
        let word = key.strip_prefix("family:")?;
        let family = FAMILY_WORDS.iter().position(|w| *w == word)?;
        Some((family, format!("★ {}", FAMILIES[family]), key.clone()))
    });
    let mut actions = stars
        .iter()
        .filter_map(|key| {
            let (family, label) = starred_action(key)?;
            Some((
                family,
                format!("★ {} → {label}", FAMILIES[family]),
                key.clone(),
            ))
        })
        .collect::<Vec<_>>();
    actions.sort_by_key(|(family, _, _)| *family);
    let mut rows = families.collect::<Vec<_>>();
    rows.sort_by_key(|(family, _, _)| *family);
    rows.into_iter()
        .chain(actions)
        .map(|(_, label, key)| (label, key))
        .collect()
}

pub fn migrated_stars(config: &mappings::Config) -> Option<Vec<String>> {
    // v7.9 ticket 83: a star on "Run command in tmux" moves to Terminal command.
    let merged = |k: &String| k == "family:command" || k.starts_with("action:command:");
    let old = |k: &String| {
        merged(k)
            || !["family:", "action:", "profile:"]
                .iter()
                .any(|p| k.starts_with(p))
    };
    if !config.favourites.iter().any(old) {
        return None;
    }
    let mut stars = Vec::new();
    for key in &config.favourites {
        let new = match old(key) {
            false => vec![key.clone()],
            true if merged(key) => vec![key.replacen("command", "terminal", 1)],
            true => config
                .mappings
                .iter()
                .find(|m| mappings::favourite_key(m) == *key)
                .map(|m| {
                    let family = action_family(m);
                    let row = action_row_label(m);
                    std::iter::once(family_star(family))
                        .chain(row.map(|label| action_star(family, &label)))
                        .collect()
                })
                .unwrap_or_default(),
        };
        for star in new {
            if !stars.contains(&star) {
                stars.push(star);
            }
        }
    }
    Some(stars)
}
/// The row an assignment's action has in its family's list, where that list can be starred.
pub fn action_row_label(mapping: &Mapping) -> Option<String> {
    use crate::actions::Action;
    match &mapping.action {
        Action::Volume { up: true, .. } => Some("Output volume up".into()),
        Action::Volume { up: false, .. } => Some("Output volume down".into()),
        Action::OutputMute => Some("Output mute".into()),
        Action::MicrophoneMute => Some("Microphone mute".into()),
        Action::Media(m) => Some(m.label().into()),
        Action::SoundCombo(_) => Some("Use sound combo".into()),
        Action::System(s) if crate::actions::System::FIXED.contains(s) => Some(s.label()),
        Action::System(crate::actions::System::EmptyTrash) => Some("Empty trash".into()),
        Action::Shortcut if mappings::mouse_action(&mapping.keys) => mappings::MOUSE_KEYS
            .iter()
            .find(|(k, _)| mapping.keys == [*k])
            .map(|(_, l)| l.to_string()),
        _ => None,
    }
}
/// Action families (indexes into `FAMILIES`) a control can use; others are not offered.
pub fn families(input: mappings::Input) -> Vec<usize> {
    let mut offered = match input {
        // v7.9 ticket 83: no 4; every command is held, so Terminal command (12) is the one.
        mappings::Input::Pad | mappings::Input::Piano | mappings::Input::Pedal => {
            vec![0, 1, 2, 3, 5, 8, 9, 10, 11, 12]
        }
        mappings::Input::Knob { .. } => vec![0, 2, 6, 7, 19], // v7.9 ticket 107: 19
        mappings::Input::RelativeKnob { .. } => vec![0, 2],
        mappings::Input::Joystick { .. } => vec![0],
    };
    offered.push(16); // v7.8 ticket 11: Mouse Actions, wherever a shortcut can go
    // v7.7 ticket 169: the families made in 0 AI hold press actions.
    if input.press() {
        offered.push(14);
        offered.push(15); // v7.7 ticket 182
        offered.push(17); // v7.8 ticket 12
        offered.push(18); // v7.8 ticket 14
        offered.push(20); // v7.9 ticket 33: Voice
        offered.push(21); // v7.9 ticket 36: Agents
        offered.push(22); // v9 ticket 01: Saved password
        offered.push(23); // v9 ticket 23: Codex and Claude apps
        offered.push(24); // v9 ticket 166: Rex agent
    }
    offered
}

/// The family (index into `FAMILIES`) a saved assignment's action belongs to: the one
/// /configure opens on when it's edited (v7 ticket 55). Orca's "needs me" is a key
/// sequence, recognised as Orca's.
pub fn action_family(mapping: &Mapping) -> usize {
    use crate::actions::Action;
    match &mapping.action {
        Action::OrcaKeys(_) => 8,
        Action::Shortcut if mappings::mouse_action(&mapping.keys) => 16,
        Action::Shortcut => 0,
        // v7.8 ticket 12: the ready-made updates edit in Fedora System.
        Action::Command { .. } if mapping.risky && mapping.action.holds_sequence() => 17,
        Action::Command { .. } if mapping.risky => 12,
        Action::Command { .. } => 4,
        Action::Prompt { .. } => 3,
        Action::Sequence(_) | Action::PressSequence(_) => 5,
        Action::Choice(_) => 6,
        Action::Value { .. } => 7,
        Action::AgentKnob { .. } => 19,
        Action::OrcaJump { .. } => 8,
        Action::T3(_) => 9,
        Action::HerdrFocus(_) | Action::HerdrWindow(_) => 10,
        Action::TmuxJump(_) => 15,
        Action::RexAttach(_) => 24,
        Action::PromptSequence(_) | Action::SavedSequence(_) => 11,
        Action::Media(_) | Action::SoundCombo(_) => 2,
        Action::System(_) => 17,
        Action::Browser { .. } | Action::Playwright(_) => 18,
        Action::HoldToTalk | Action::OpenWhisprAssistant | Action::TellAgent { .. } => 20,
        Action::Answer | Action::WhatNeedsMe | Action::Project(_) => 21,
        Action::Password { .. } => 22,
        Action::NewChat { .. } | Action::CodexChat(_) => 23,
        action if action.audio() => 2,
        _ => 1, // launchers, hold to quit, Wispr Flow
    }
}

pub const FAMILIES: [&str; 25] = [
    "Keyboard shortcut",
    "Launch application",
    "Music & Sound", // v7.8 ticket 10: was "Fedora system action" (volume and mute only)
    "Prompt",
    "Run command in tmux", // v7.9 ticket 83: merged into 12, never offered; kept so indexes stay
    "Sequence of steps",
    "Choice knob (one prompt per zone)",
    "Value knob (number written to a file)",
    "Orca (needs me, jump to an agent, its shortcuts)",
    "T3 Code (keys from its own key file)",
    "herdr (focus an agent, next agent, new tab, sidebar)",
    "Prompt sequence (tap 1 sends prompt 1, tap 2 prompt 2, …)",
    "Terminal command (runs in tmux, hold 1 second)", // v7.9 ticket 83: the one command family
    "Favourites (the same action as a starred assignment)",
    "Your families (named groups made in 0 AI)",
    "tmux agent (go to its window)",
    "Mouse Actions (click, hold to drag, scroll)", // v7.8 ticket 11
    "Fedora System (updates, lock, suspend, Wi-Fi, Bluetooth, …)", // v7.8 ticket 12
    "Browser (Firefox, Google Chrome: tabs, open a URL)", // v7.8 ticket 14
    "Agent knob (/effort or /model per zone, typed while the agent waits)", // v7.9 ticket 107
    "Voice (Hold to talk and Tell an agent)",      // v7.9 ticket 33
    "Agents and projects (answer the waiting agent, start my project)", // v7.9 ticket 36
    "Saved password (typed into its allowed windows, after your PIN)", // v9 ticket 01
    "Codex and Claude apps (new session with a prompt, back to a chat)", // v9 ticket 23
    "Rex agent (open it in a terminal)",           // v9 ticket 166
];

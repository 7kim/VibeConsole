//! The skills VibeConsole ships, and where those the user made with it are kept.

use crate::{Result, Stage, mappings, staged as stage};
use std::fs;
use std::path::{Path, PathBuf};

/// v7.7 ticket 158: the VibeConsole skills (the hub, the focused ones, one per Ask), embedded at build time: (path under
/// `~/.claude/skills`, text). A test keeps this list equal to the repo's `.claude/skills`.
pub const SKILLS: [(&str, &str); 35] = [
    // v7.8 ticket 31: adding a new MIDI device or gamepad.
    (
        "vibeconsole-add-controller/SKILL.md",
        include_str!("../../.claude/skills/vibeconsole-add-controller/SKILL.md"),
    ),
    (
        "vibeconsole-agents/SKILL.md",
        include_str!("../../.claude/skills/vibeconsole-agents/SKILL.md"),
    ),
    (
        "vibeconsole-doctor/SKILL.md",
        include_str!("../../.claude/skills/vibeconsole-doctor/SKILL.md"),
    ),
    (
        "vibeconsole-hardware-test/SKILL.md",
        include_str!("../../.claude/skills/vibeconsole-hardware-test/SKILL.md"),
    ),
    (
        "vibeconsole-lights/SKILL.md",
        include_str!("../../.claude/skills/vibeconsole-lights/SKILL.md"),
    ),
    (
        "vibeconsole-profiles/SKILL.md",
        include_str!("../../.claude/skills/vibeconsole-profiles/SKILL.md"),
    ),
    (
        "vibeconsole-recipes/SKILL.md",
        include_str!("../../.claude/skills/vibeconsole-recipes/SKILL.md"),
    ),
    (
        "vibeconsole-release/SKILL.md",
        include_str!("../../.claude/skills/vibeconsole-release/SKILL.md"),
    ),
    (
        "vibeconsole-safety-review/SKILL.md",
        include_str!("../../.claude/skills/vibeconsole-safety-review/SKILL.md"),
    ),
    (
        "vibeconsole-why-silent/SKILL.md",
        include_str!("../../.claude/skills/vibeconsole-why-silent/SKILL.md"),
    ),
    (
        "vibeconsole/SKILL.md",
        include_str!("../../.claude/skills/vibeconsole/SKILL.md"),
    ),
    (
        "vibeconsole/examples/browser-tabs.profile",
        include_str!("../../.claude/skills/vibeconsole/examples/browser-tabs.profile"),
    ),
    (
        "vibeconsole/examples/editor.profile",
        include_str!("../../.claude/skills/vibeconsole/examples/editor.profile"),
    ),
    (
        "vibeconsole/examples/orca.profile",
        include_str!("../../.claude/skills/vibeconsole/examples/orca.profile"),
    ),
    (
        "vibeconsole/reference/actions.md",
        include_str!("../../.claude/skills/vibeconsole/reference/actions.md"),
    ),
    (
        "vibeconsole/reference/controls.md",
        include_str!("../../.claude/skills/vibeconsole/reference/controls.md"),
    ),
    (
        "vibeconsole/reference/formats.md",
        include_str!("../../.claude/skills/vibeconsole/reference/formats.md"),
    ),
    (
        "vibeconsole/reference/safety-rules.md",
        include_str!("../../.claude/skills/vibeconsole/reference/safety-rules.md"),
    ), // v7.7 ticket 184: one skill for each Ask.
    (
        "vibeconsole-ask-about/SKILL.md",
        include_str!("../../.claude/skills/vibeconsole-ask-about/SKILL.md"),
    ),
    (
        "vibeconsole-ask-family/SKILL.md",
        include_str!("../../.claude/skills/vibeconsole-ask-family/SKILL.md"),
    ),
    (
        "vibeconsole-ask-improve/SKILL.md",
        include_str!("../../.claude/skills/vibeconsole-ask-improve/SKILL.md"),
    ),
    (
        "vibeconsole-ask-map-agents/SKILL.md",
        include_str!("../../.claude/skills/vibeconsole-ask-map-agents/SKILL.md"),
    ),
    (
        "vibeconsole-ask-mappings/SKILL.md",
        include_str!("../../.claude/skills/vibeconsole-ask-mappings/SKILL.md"),
    ),
    (
        "vibeconsole-ask-preset/SKILL.md",
        include_str!("../../.claude/skills/vibeconsole-ask-preset/SKILL.md"),
    ),
    (
        "vibeconsole-ask-profile/SKILL.md",
        include_str!("../../.claude/skills/vibeconsole-ask-profile/SKILL.md"),
    ),
    (
        "vibeconsole-ask-prompt/SKILL.md",
        include_str!("../../.claude/skills/vibeconsole-ask-prompt/SKILL.md"),
    ),
    (
        "vibeconsole-ask-recommendations/SKILL.md",
        include_str!("../../.claude/skills/vibeconsole-ask-recommendations/SKILL.md"),
    ),
    (
        "vibeconsole-ask-report/SKILL.md",
        include_str!("../../.claude/skills/vibeconsole-ask-report/SKILL.md"),
    ),
    (
        "vibeconsole-ask-sequence/SKILL.md",
        include_str!("../../.claude/skills/vibeconsole-ask-sequence/SKILL.md"),
    ),
    (
        "vibeconsole-ask-setup/SKILL.md",
        include_str!("../../.claude/skills/vibeconsole-ask-setup/SKILL.md"),
    ),
    (
        "vibeconsole-ask-setup-agents/SKILL.md",
        include_str!("../../.claude/skills/vibeconsole-ask-setup-agents/SKILL.md"),
    ),
    (
        "vibeconsole-create-skill/SKILL.md",
        include_str!("../../.claude/skills/vibeconsole-create-skill/SKILL.md"),
    ),
    // v9 ticket 107: made with the skill creator, only the name's start added.
    (
        "vibeconsole-what-needs-me/SKILL.md",
        include_str!("../../.claude/skills/vibeconsole-what-needs-me/SKILL.md"),
    ),
    (
        "vibeconsole-add-agent/SKILL.md",
        include_str!("../../.claude/skills/vibeconsole-add-agent/SKILL.md"),
    ),
    (
        "vibeconsole-catch-me-up/SKILL.md",
        include_str!("../../.claude/skills/vibeconsole-catch-me-up/SKILL.md"),
    ),
];
/// v7.9 ticket 85: Claude Code's skills folder, then the one Codex and Oh My Pi read.
pub fn skill_roots(home: &Path) -> [PathBuf; 2] {
    [home.join(".claude/skills"), home.join(".agents/skills")]
}
/// v7.7 ticket 158: installed means every skill file is there and equal, in both folders.
pub fn skills_installed(home: &Path) -> bool {
    skill_roots(home).iter().all(|root| {
        SKILLS
            .iter()
            .all(|(path, text)| fs::read(root.join(path)).is_ok_and(|old| old == text.as_bytes()))
    })
}
pub fn valid_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && !name.starts_with('-')
        && !name.ends_with('-')
        && !name.contains("--")
        && (name.bytes()).all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}
/// Where the skills made with VibeConsole are kept: `skills/` beside the config.
pub fn folder(config: &Path) -> Result<PathBuf> {
    let dir = config.parent().ok_or("configuration directory missing")?;
    // A link needs a full path.
    std::path::absolute(dir.join("skills")).map_err(stage(Stage::FileIo))
}
/// v9 ticket 98: where deleted skills wait to be restored.
pub fn aside(config: &Path) -> Result<PathBuf> {
    Ok(folder(config)?.with_file_name("skills-deleted"))
}
/// The skills made with VibeConsole: each name and its description. Never another skill.
pub fn mine(config: &Path) -> Vec<(String, String)> {
    let mut all = folder(config).map_or(Vec::new(), |dir| mappings::every_skill_in(&dir));
    all.retain(|(name, _)| valid_name(name));
    all
}
/// The deleted skills, as they are kept aside (`name`, or `name.2` for a second one).
pub fn deleted(config: &Path) -> Vec<String> {
    let all = aside(config).map_or(Vec::new(), |dir| mappings::every_skill_in(&dir));
    (all.into_iter().map(|(name, _)| name))
        .filter(|name| valid_name(deleted_name(name)))
        .collect()
}
pub fn deleted_name(kept: &str) -> &str {
    kept.split_once('.').map_or(kept, |(name, _)| name)
}

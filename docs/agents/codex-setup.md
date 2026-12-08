# Codex setup (one time, per machine)

Codex CLI 0.172.0 was used for this setup. Start a fresh Codex session from the VibeConsole
root so it loads [AGENTS.md](../../AGENTS.md).

## Client conventions

The root guide is shared. When the repo's Claude-facing docs name a Claude Code tool or command, use these equivalents in Codex:

- **Skills:** use `$skill-name` or `/skills`. Run `` !`cmd` `` steps before using their output, and
  substitute the user's arguments for `$ARGUMENTS`. Invoke `disable-model-invocation: true` skills
  only when asked by name. For ticket skills, use their corresponding `tickets` command.
- **Tracing:** use an LSP when available. Otherwise trace callers with `rg`, use
  `cargo check --message-format short` when a type check is needed, and disclose that LSP was not used.
- **Decisions and UI:** for `AskUserQuestion`, ask in one plain-text message. Ask before page or window UI
  work; Claude-only design artifacts are not required in Codex. Spawn Codex agents only when asked.
- **Approvals and commits:** keep project confirmations regardless of approval mode. Don't add a Claude
  attribution trailer unless asked.

## Skills: one shared set

Codex reads skills from `$REPO_ROOT/.agents/skills` (repo) and `$HOME/.agents/skills` (user),
and follows symlinked skill folders. Claude Code reads `.claude/skills` (repo) and
`~/.claude/skills` (user). Keep one copy and link the other side to it:

| Skills | Real location (edit here) | Codex sees it through |
|---|---|---|
| Project skills (`vibeconsole*`, `to-spec`, `to-tickets`) | `<repo>/.claude/skills/` | `<repo>/.agents/skills` → `../.claude/skills` |
| Ticket skills (`ticket-*`) | `~/.local/share/claude-scripts/skills/` | Individual links in `~/.agents/skills/` |
| Orca skills (`orca-cli`, `orca-computer-use`, `orchestration`) | `~/.agents/skills/` | Claude Code already links here |
| Personal skills (`21st-ai`, `21st-video`, `readme-style-match`, `ui-ux-pro-max`) | `~/.claude/skills/` | Individual links in `~/.agents/skills/` |
| Installed VibeConsole skills (`vibeconsole*`), outside the repo | `<repo>/.claude/skills/` | Real copies in `~/.agents/skills/` (and `~/.claude/skills/`), written by `vibeconsole install-skills`; `mise run install` runs it |

Edit a `vibeconsole*` skill in the repo, then run `vibeconsole install-skills`. It replaces
an installed copy that differs and keeps the old one beside it as `*.bak-vibeconsole-<time>`,
so an edit made to the installed copy does not last. The loop below skips these names.

```sh
mkdir -p .agents ~/.agents/skills
[ -L .agents/skills ] || ln -sT ../.claude/skills .agents/skills
for skill in ~/.local/share/claude-scripts/skills/ticket-* ~/.claude/skills/*; do
  [ -f "$skill/SKILL.md" ] || continue
  name=${skill##*/}
  [ -d ".claude/skills/$name" ] && continue
  dest=~/.agents/skills/$name
  [ -e "$dest" ] || [ -L "$dest" ] || ln -sT "$skill" "$dest"
done
```

Run the commands from the repo root. This version of Codex follows the repo-level link
and also discovers older copies under `~/.codex/skills`. In `~/.codex/config.toml`,
`[[skills.config]]` entries disable the five older copies by absolute path.
`21st-ai`, `21st-video`, and `readme-style-match` use the shared personal links.
`to-spec` and `to-tickets` use the shared project link and are available inside
VibeConsole. The old copies remain on disk. Claude Code plugins and account-synced
skills have their own installation. Codex uses its installed `ponytail@ponytail` plugin.

The ticket skills are invoked by name. Codex reads the shared skill and runs its `` !`cmd` ``
step explicitly, passing supplied arguments to `tickets`.
[Codex skills documentation](https://learn.chatgpt.com/docs/skills-and-plugins)

## Status line

Claude Code runs `vibeconsole statusline` (settings `statusLine`, `refreshInterval: 15`),
which writes the agent's context file and then runs the saved command
`~/.config/vibeconsole/statusline-command` = `~/.local/share/claude-scripts/statusline` =
Orca's status hook + `tickets status`. Besides its own events, it re-runs every 15 seconds,
so an idle session picks up ticket changes made elsewhere.

Codex 0.172.0 uses the `tickets_statusline` MCP provider from claude-scripts
(`~/.local/share/claude-scripts/codex-statusline.py`). The user config enables
`features.tui_extensions_statusline` and selects the provider with
`tui.status_line_provider`. Start a fresh CLI after changing the provider config.
claude-scripts' `install.py` sets both up on another machine; it keeps
`vibeconsole statusline` when it finds it and saves the tickets line as its command.

The footer shows model and reasoning, approval mode, Git branch, and context used.
In a project with a tracker, it adds the working version, next ticket, triage and
developer-test counts from `tickets status`. Ticket and branch data run again only when a
file under `docs/` or the checked-out branch changes (checked at most once a second).
Once Codex reports context usage, `ctx` shows the percentage used and adds
`start a new session?` above 50%, as in Claude Code.

Use `/statusline` → **Choose a status line provider** → **Default status line**
to return to the built-in footer. Run `echo '{}' | tickets status` for the ticket
summary on demand. `/model` selects the model and reasoning, `Ctrl+R` searches
past prompts, and `/resume` opens a saved conversation.
[Codex CLI commands](https://learn.chatgpt.com/docs/developer-commands?surface=cli)

## Hooks (agent status for VibeConsole's lights)

`~/.codex/hooks.json` reports `thinking` on UserPromptSubmit and PostToolUse,
`needs-input` on PermissionRequest, `finished` on Stop, and `ended` on SessionEnd.
It also contains the Orca hooks. Claude Code's `needs-decision` hook matches its
`AskUserQuestion` tool.

The Codex plugin's trusted SessionStart and UserPromptSubmit hooks are enabled.
Ponytail starts at Full with the current local defaults. Say `stop ponytail` or
`normal mode` to turn it off for the session. Use `/hooks` to inspect their status.
[Codex hooks documentation](https://learn.chatgpt.com/docs/hooks)

## Memory

Claude Code's memory for this repo is `~/.claude/projects/<repo path, / as ->/memory/`
(`MEMORY.md` index + one file per fact, frontmatter `name`, `description`, `metadata.type`).
The [root guide](../../AGENTS.md) tells agents to read the index at session start. When asked to share
a new fact, check for an existing entry first; use the same format and add one line to `MEMORY.md`.

## Docs lookup (CLAUDE.md, Research first)

Claude Code uses the `context7` and `firecrawl` MCP servers. `codex mcp list` shows neither
today; add them with `codex mcp add` if wanted, else Codex reads official docs on the web.

## Permissions

Claude Code runs in auto mode (`permissions.defaultMode = "auto"`). Choose Codex's approval and
sandbox settings to match; CLAUDE.md's confirms (risky root steps, controller writes, real
keyboard output) still apply whatever the mode.

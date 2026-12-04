# VibeConsole: instructions for Codex

Codex loads this file at session start. The full text of [CLAUDE.md](CLAUDE.md) is embedded below.
Follow it with the Codex-specific instructions above the embedded copy taking precedence.
Before sending a final reply, check it against the embedded **Reply format**, including section
order, omitted empty sections, and any required closing line.

For one-time machine setup (skills, status line, hooks, memory, MCP), read
[docs/agents/codex-setup.md](docs/agents/codex-setup.md) when asked to set up Codex or when
something below is missing.

## Start of a session

1. Read the embedded VibeConsole agent instructions in full.
2. Read the shared memory index: `~/.claude/projects/<this repo>/memory/MEMORY.md`, where
   `<this repo>` is the repo's absolute path with every `/` replaced by `-`. Open a memory file
   only when its one-line hook is relevant. These are the user's standing rules (e.g. never
   `rm` the config, isolate MIDI in ad-hoc runs, commit straight to master).
3. Load the `ponytail` skill at level **full** (CLAUDE.md asks for it; Claude Code loads it with
   a session hook). "stop ponytail" or "normal mode" turns it off.
4. `echo '{}' | tickets status` gives the status line Claude Code shows (see below).

## Claude Code words in CLAUDE.md, for Codex

| CLAUDE.md says | In Codex |
|---|---|
| "load the `x` skill", "the Skill tool", `/x` | `$x` (or `/skills`); a skill is `SKILL.md` in one of the shared skill folders |
| `` !`cmd` `` inside a SKILL.md | Run `cmd` first; its output is the skill's input (Claude Code runs it before the skill loads; Codex doesn't) |
| `$ARGUMENTS` inside a SKILL.md | The text the user typed after the skill name |
| `disable-model-invocation: true` | Only when the user asks for it by name; never on your own |
| `/ticket-next`, `/ticket-show`, … | The `ticket-*` skills; each runs one `tickets …` command (`tickets` prints its own help) |
| "the LSP tool", "load the LSP (`ToolSearch select:LSP`)" | `rg`, `cargo check --message-format short`, reading the code; say the LSP wasn't used |
| `context7` / `firecrawl` MCP | Use them if `/mcp` lists them; else read the official docs on the web and name the URLs |
| AskUserQuestion | Ask in plain text, one message, all questions together |
| Design artifacts (Front end) | Claude-only; ask the user before any UI work |
| Subagents | Codex agents only when the user asks |
| "auto mode" | Your approval policy; never use it to skip a confirm CLAUDE.md or a memory asks for |
| Commit attribution | Don't sign commits as Claude; no attribution trailer unless the user asks |

## The project's scripts (the same for Claude Code and Codex)

All are on PATH (`~/.local/bin`, linked to `~/.local/share/claude-scripts`, its own git repo).
Every run of `tickets`, `cargo-gate` and `version-end` is logged to
`~/.local/state/claude-scripts/usage.tsv`, so use the scripts, not hand-made
equivalents: the user checks the log.

- `tickets next|show NN --spec|close|file|set|left|human|agent|blocked|triage|check|use` —
  the tracker under `docs/<version>/` (git-ignored). Start a ticket with
  `tickets show NN --spec` (ticket, Safety Rules, its spec sections).
- `cargo-gate` — `cargo fmt --check`, `check --locked`, `test --locked`; one line on pass.
- `version-end` — the end-of-version audit (only when a version ends).
- `mise run install` (build, stop, install, restart the login service), `mise run pty`
  (PTY, installation and emulator checks), `uv run scripts/emulate/check-xbox.py` /
  `check-akai.py` (the real binary against emulated controllers; never the real ones).

**Closing a ticket, in this order** (CLAUDE.md, Order of work): `cargo-gate` →
`tickets close NN …` (it warns if you committed first) → re-read the ticket →
commit with `v<version> ticket NN:` in the message → push. If `~/.local/share/claude-scripts`
changed, commit and push that repo too, with the same ticket number.

## Status line

`echo '{}' | tickets status` prints the ticket summary on demand. For the shared
Claude Code and Codex footer setup, see [Status line](docs/agents/codex-setup.md#status-line).

## Don't

- Don't edit `CLAUDE.md`, the memory files, skills or `~/.claude*` unless the user asks.
- Don't run real hardware or desktop output in tests (CLAUDE.md, Project rules).

---

<!-- Embedded CLAUDE.md starts below. Update CLAUDE.md first, then refresh this copy verbatim. -->

# VibeConsole agent instructions

Ponytail full (session-start hook). No "PONYTAIL MODE ACTIVE" at start → load the `ponytail` skill at **full** before any work, for the whole session. "stop ponytail" or "normal mode" ends it.

## Research first

Library, framework, SDK, API or CLI behaviour → its docs in the `context7` MCP, matched to `Cargo.lock`. `firecrawl` only if context7 is missing or stale, or for recent changes (down → say so, use WebFetch). Answer only what you verified; name the URLs.

## Reply format

Sections in this order, empty ones skipped:

- **The idea**: ≤5 bullets.
- **What we agreed on**: ≤5 bullets.
- **How we will do it**: ≤3 bullets.
- **Next ticket**: the `tickets next` box. When I ask what's left: **Still open**, the `tickets left` boxes. Output as is.
- **What needs to be done**: ≤3 bullets.
- **What we can do to make this better**: ≤5 numbered items, each ending with its priority (very high, high, medium, low or very low: how much it's worth, weighing value against effort), e.g. `… Priority: high.`

Rules:

- Short sentences, one idea per bullet, no preamble or conclusion.
- "How does X work?" → ASCII/UML diagram.
- "What needs to be done" only after `approved`, `implement`, `go ahead` or a direct ask. One go-ahead, one ticket.
- `x` files every "make this better" item as a ticket, `x 2` only item 2; build nothing. How: "Filing with `x`" in `docs/agents/issue-tracker.md`.
- Before the closing lines: what you skipped or didn't check, and any risk.
- Closing lines, nothing after: `Reply x to file all as tickets, or x 2 for one.` with a "make this better", then `Say approved to start.` with a "What needs to be done".

## Start here

- Ticket: `tickets begin NN`. No ticket: `tickets spec <heading>`. Queue: `tickets next`, `agent`, `blocked`, `triage`; don't read other tickets. "Known limitations" in [docs/README.md](docs/README.md) stay closed.
- Trace callers first: load the LSP (`ToolSearch select:LSP`) before reading code, then follow [docs/agents/tracing.md](docs/agents/tracing.md): ready check, callers, `grep` every time. Spec status lines are history; verify against the tree.

## Project rules

- Rust terminal app. Never simplify away input validation, config integrity or held-key cleanup.
- Recheck the connected device and desktop session before hardware or keyboard-output experiments; ports and permissions change.
- Device-specific messages only through the spec's controller-write and restoration gates.
- Automated checks inject no real desktop shortcuts.
- Report hardware and desktop effects only when seen. A build or simulated test isn't a pass; an emulator run showing every box of a developer test is (agreed 25 Nov 2026). Record unsupported or inconclusive results honestly.
- Release held keys before every transition (start, pause, resume, reconnect, program change, quit, error).
- A pad fires on the first note-on after a transition. Queued MIDI is drained during it; a release without a seen press is ignored. No replay.
- Risky controls fire after a one-second hold; release, pause or clear cancels.
- Hardware feedback (pad lights, octave, tempo): only on a verified program, restored on exit.
- Atomic config saves: a failed save keeps the last valid file. A format change bumps the config version; old configs load with safe defaults.
- Every shown error names its stage. A failure saves nothing partial, releases held keys, restores owned feedback.
- Desktop IDs are identifiers, never shell commands. Names (prompts, variables) are validated and stay in their directory.
- Unprovable desktop behaviour (e.g. minimizing another app's window on GNOME Wayland) is reported unavailable. Never guess.

## Testing seams

- A good test drives VibeConsole as a user does and checks what they'd see or what was saved, never private helper structure.
- Menu flows: **terminal** scripted menu tests (scripted keys, fake controller, temp config).
- Pad events: the **keyboard** state machine, simulated events.
- External processes (gio, tmux, Flow, systemctl, terminal): an injected runner; tests never start or stop the real ones.
- Config migration and atomic save: **mappings** round-trip tests. PTY smoke check: `scripts/check-terminal.py`.

## Agent skills

Read `docs/agents/issue-tracker.md` before writing a spec, ticket or test. New work goes in the working version (`tickets use`); a new version only when I say so. Domain: `docs/agents/domain.md`. Triage labels: `docs/agents/triage-labels.md`.

- **Developer tests:** write them when a ticket is code-complete. Run every box you can (emulators in `scripts/emulate/`, PTY checks, installed build's output, files on disk); close each test a run fully shows with `tickets done NN --run "…"`. Hand me only real hardware effects (lights, rumble, sound heard, Bluetooth, battery, the real device's own bytes or timing), keys reaching a real app, logins, reboots and judgement calls. Offer only those when I ask which test to do; never ask otherwise. Template and run order: `docs/agents/live-tests.md`.

### Order of work

1. After a go-ahead: one `ready-for-agent` ticket from `tickets next`, test-first, then stop. Stop before any spec-gated controller write or real keyboard output.
2. Close: `cargo-gate` → `tickets close` (my passes: `--user-said`) → re-read → commit and push (`claude-scripts` too if it changed).
3. Version end: agent tests → developer tests (above) → `tickets check` silent → `mise run install`, even if VibeConsole runs → `version-end`, whose last step pushes the closed version to GitHub (`tickets push`).

## Front end

Before changing any page or window UI (none yet), load the `front-end` skill.

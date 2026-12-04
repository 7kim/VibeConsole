# Oh My Pi setup (one time, per machine)

Oh My Pi (`omp`) 19.4.0 was used for this setup. It reads [AGENTS.md](../../AGENTS.md) at
session start.

## Skills: nothing to install

Oh My Pi loads, by default:

- the repo's `.claude/skills` and `.agents/skills` (the project skills);
- `~/.agents/skills` (the ticket, Orca and personal links made for Codex in
  [codex-setup.md](codex-setup.md#skills-one-shared-set)).

`~/.claude/skills` loads only after opting in through `enabledProviders`, so
`vibeconsole install-skills` writes `~/.agents/skills` too (v7.9 ticket 85), which reaches
Oh My Pi and Codex outside this repo.
Identical copies of one skill load once.

From 19.4.0, Oh My Pi no longer reads Claude Code's user folder (`$CLAUDE_CONFIG_DIR`, which
Orca sets) and asks once whether to keep its skills in `~/.omp/agent` (symlinked or copied).
Claude Code plugins (`ponytail@ponytail` among them) stop loading too; install them again
with `/marketplace install`.

## Status hooks and status line

VibeConsole → Agents → **Oh My Pi status hooks** → Install writes VibeConsole's extension to
`~/.omp/agent/extensions/vibeconsole.ts` (`$PI_CODING_AGENT_DIR/extensions/` when set). An
edited copy shows as out of date and is backed up before an update. `vibeconsole doctor`
reports it with the Claude Code and Codex hooks. Restart running `omp` sessions to load it.

The extension does two things, for the main session only (never subagents):

- **Status lights:** `agent_start` (thinking), the `ask` tool (needs a decision),
  `tool_approval_requested` (needs input), `tool_result` (thinking), `agent_end` (finished)
  and `session_shutdown` (ended) go to `vibeconsole agent-event omp`, one at a time and in
  order. Only the event name, session id and folder are sent.
- **Status line:** `vibeconsole statusline` gets Claude Code's status line JSON (folder,
  context window, transcript), so it writes the context file of an agent VibeConsole started,
  then runs the saved status line command. Its output shows under Oh My Pi's status bar, for
  example `v7.9 · next 54 · 2 triage · 5 of 71 to test`. It runs when the session starts,
  after each turn, and when a file under the project's `docs/` folder changes. The JSON also
  carries `host_shows_context: true`, so `tickets status` leaves out `ctx N%` (Oh My Pi's bar
  shows it) and adds `ctx N% · start a new session?` only above 50%.

Oh My Pi's own bar already shows the model, thinking level, mode, path, Git branch and
context, so its settings stay as they are (`statusLine.showHookStatus` is on by default).
Run `echo '{}' | tickets status` for the ticket summary on demand.

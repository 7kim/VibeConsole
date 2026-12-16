# VibeConsole agent guide

VibeConsole is a Rust terminal app for mapping controllers to desktop and agent actions.
Claude and Codex both read this file; Claude's `CLAUDE.md` imports it and adds only Claude's own parts.

## Start here

- Use Ponytail **full** if not already active and use your client's native tools.
  See [OMP setup](docs/agents/omp-setup.md) when needed; Codex follows its [client conventions](docs/agents/codex-setup.md#client-conventions).
- At session start, read `~/.claude/projects/<repo-path-with-slashes-replaced-by-hyphens>/memory/MEMORY.md`.
  Open only the entries relevant to the task. Don't edit `AGENTS.md`, `CLAUDE.md`, memory, skills, or `~/.claude*` unless asked.
- Before reading Rust code, trace callers with your LSP, then follow [the tracing checklist](docs/agents/tracing.md):
  ready check, callers, `grep` every time. Spec status lines are history; verify against the tree.
  For library and CLI behavior, use version-matched docs (see [research](CLAUDE.md#research-first)).
- Before changing any page or window UI (none yet), load `front-end`.
- Use the [repo reply format](CLAUDE.md#reply-format) only for ticket work or when asking for approval.
  Otherwise, answer directly and note verification and risks when relevant.

## Project rules

- Never simplify away input validation, config integrity or held-key cleanup.
- Recheck the connected device and desktop session before hardware or keyboard-output experiments;
  ports and permissions change. Isolate ad-hoc runs like `scripts/check-terminal.py`.
- Automated checks never trigger real hardware or desktop output and inject no real desktop shortcuts.
  Stop before spec-gated controller writes or real keyboard output; pass these limits to any helper.
- Device-specific messages only through the spec's controller-write and restoration gates. Hardware feedback
  (pad lights, octave, tempo) only on a verified program, restored on exit or failure.
- Report hardware and desktop effects only when seen. A build or simulated test isn't a pass; an emulator run
  showing every box of a developer test is (agreed 25 Nov 2026). Record unsupported or inconclusive results honestly.
- Release held keys before every transition (start, pause, resume, reconnect, program change, quit, error).
  A pad fires on the first note-on after a transition: queued MIDI is drained during it, a release without a
  seen press is ignored, and nothing replays.
- Risky controls fire after a one-second hold; release, pause or clear cancels it.
- Save config atomically and keep the last valid file on failure; never delete it. A format change bumps the
  config version; old configs load with safe defaults.
- Every shown error names its stage. A failure saves nothing partial, releases held keys and restores owned feedback.
- Desktop IDs are identifiers, never shell commands. Names (prompts, variables) are validated and stay in their directory.
- Unprovable desktop behaviour (e.g. minimizing another app's window on GNOME Wayland) is reported unavailable. Never guess.

## Testing seams

- A good test drives VibeConsole as a user does and checks what they'd see or what was saved, never private helper structure.
- Menu flows: **terminal** scripted menu tests (scripted keys, fake controller, temp config).
- Pad events: the **keyboard** state machine, simulated events.
- External processes (gio, tmux, Flow, systemctl, terminal): an injected runner; tests never start or stop the real ones.
- Config migration and atomic save: **mappings** round-trip tests. PTY smoke check: `scripts/check-terminal.py`
  (`mise run pty`), or the scoped check that covers the change.

## Work and verify

- Use the repo scripts on PATH (`tickets`, `cargo-gate`, `version-end`), not substitutes.
  Ticket: `tickets begin NN`. No ticket: `tickets spec <heading>`. Queue: `tickets next`, `agent`, `blocked`, `triage`;
  don't read other tickets. "Known limitations" in [docs/README.md](docs/README.md) stay closed.
- Read the [tracker guide](docs/agents/issue-tracker.md) before writing a spec, ticket or test.
  New work goes in the working version (`tickets use`); a new version only when the user says so.
  Domain: [docs/agents/domain.md](docs/agents/domain.md). Triage labels: [docs/agents/triage-labels.md](docs/agents/triage-labels.md).
  `x` files ideas only; it doesn't start implementation.
- After a go-ahead: one `ready-for-agent` ticket from `tickets next`, test-first, then stop.
- Review a change with `git diff --stat` first, then `git diff -U1 -- <file>` for the files that matter.
- **Developer tests:** write them when a ticket is code-complete ([template and run order](docs/agents/live-tests.md)).
  Run every box you can (emulators in `scripts/emulate/`, PTY checks, the installed build's output, files on disk);
  close each test a run fully shows with `tickets done NN --run "…"`. Hand the user only real hardware effects
  (lights, rumble, sound heard, Bluetooth, battery, the real device's own bytes or timing), keys reaching a real app,
  logins, reboots and judgement calls. Offer only those when the user asks which test to do; never ask otherwise.
- Close in order: `cargo-gate` → `tickets close NN` (use `--user-said` for the user's passes) → re-read the ticket →
  commit with `v<version> ticket NN:` → push. If changed, commit and push `claude-scripts` with the same ticket number.
- End a version only after agent and developer tests: `tickets check` clean → `mise run install` even if already running →
  `version-end` (its last step, `tickets push`, pushes the closed version to GitHub).

## Credit

Everything in this repo is authored by 7kim alone. In commits, PRs, issues and comments:

- Never add a `Co-Authored-By` line naming Claude, Codex or any other AI.
- Never add "Generated with Claude Code", "Generated by Claude Code" or any similar footer.
- Commit with the repo's usual git identity, never an AI name or `noreply@anthropic.com`.

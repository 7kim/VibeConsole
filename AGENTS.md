# VibeConsole agent guide

VibeConsole is a Rust terminal app for mapping controllers to desktop and agent actions.

## Start here

- Use Ponytail **full** if not already active and use your client's native tools.
  See [OMP setup](docs/agents/omp-setup.md) when needed; Codex follows its [client conventions](docs/agents/codex-setup.md#client-conventions).
- At session start, read `~/.claude/projects/<repo-path-with-slashes-replaced-by-hyphens>/memory/MEMORY.md`.
  Open only the entries relevant to the task. Don't edit `CLAUDE.md`, memory, skills, or `~/.claude*` unless asked.
- Before Rust edits, trace callers with your LSP, then grep; follow [the tracing checklist](docs/agents/tracing.md).
  Verify the tree, not old spec status. For library and CLI behavior, use version-matched docs (see [research](CLAUDE.md#research-first)).
- Before page or window UI work, load `front-end`.
- Use the [repo reply format](CLAUDE.md#reply-format) only for ticket work or when asking for approval.
  Otherwise, answer directly and note verification and risks when relevant.

## Safety

- Never trigger real hardware or desktop output in automated tests. Isolate ad-hoc runs like
  `scripts/check-terminal.py`. Recheck the device and desktop session before live experiments.
  Stop before spec-gated controller writes or real keyboard output; pass these limits to any helper.
- Release held keys on every transition, including error paths. Drain queued MIDI during transitions;
  fire on the first new note-on, ignore unmatched releases, and never replay queued events.
  Risky controls require a one-second hold; release, pause, or clear cancels it.
- Write device-specific feedback only through the spec's gates and on a verified program. Restore it on exit or failure.
- Save config atomically and keep the last valid file on failure; never delete it. Bump the format version
  for schema changes and load old configs with safe defaults. Errors must name the failing stage.
- Treat desktop IDs as identifiers, never shell commands. Validate prompt and variable names and keep them in their directories.
  Report only observed desktop or hardware effects; don't guess when a capability can't be verified.

## Work and verify

- Use the repo scripts on PATH (`tickets`, `cargo-gate`, `version-end`), not substitutes.
  Start a ticket with `tickets begin NN`; on a queue go-ahead, take one ready ticket via `tickets next`, test-first.
  For spec lookup without a ticket, use `tickets spec <heading>`. Leave known limitations and unrelated tickets alone.
- Read the [tracker guide](docs/agents/issue-tracker.md) before writing specs, tickets, or tests.
  Work in the current version unless asked to start another. `x` files ideas only; it doesn't start implementation.
- Test observable behavior using scripted menus, simulated pad events, injected process runners, and temporary
  configs. Use `mise run pty` or the scoped check that covers the change.
- For ticket work, follow [developer-test instructions](docs/agents/live-tests.md). Run what can be observed safely;
  an emulator counts only for what it shows. Record complete passes with `tickets done NN --run "…"`.
  Park checks only the user can perform; don't ask them to run those unless they ask which test to do.
- Close in order: `cargo-gate` → `tickets close NN` (use `--user-said` for user passes) → re-read the ticket →
  commit with `v<version> ticket NN:` → push. If changed, commit and push `claude-scripts` with the same ticket number.
- End a version only after agent and developer tests: `tickets check` clean → `mise run install` even if already running →
  `version-end` (includes `tickets push`).

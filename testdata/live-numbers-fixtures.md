# codex-rollout-fedora44.jsonl

v9 ticket 03. Lines 4 and 5 are real Codex `token_count` events, recorded 21 Dec 2026 on
Fedora 44 (Codex CLI, plan `plus`). Line 4 has the limits; line 5, written right after with
`limit_id` `premium`, has `primary` and `secondary` null, so a null must keep the last limits.
Lines 1 to 3 are made up: `session_meta` with a fake account ID, `turn_context` with the
recorded model only, and a user prompt that must never be read out.

# claude-statusline.json

v9 ticket 62. A real Claude Code status line input, recorded 22 Dec 2026 on Fedora 44 with
Claude Code 2.1.354 (plan Pro), after one short prompt in an empty folder. Every field name is
as sent. Replaced: the session and prompt IDs, the session's name, every path, and what tests
fill (SESSION, MODEL, COST, USED, FIVE, WEEK and RESET); the other values are as recorded.
The session's first input had no `rate_limits`. Its `used_percentage` was 15
at 60,290 input tokens of a 1,000,000 `context_window_size`, so it isn't their ratio.
Its docs: https://code.claude.com/docs/en/statusline.

# pi-session.jsonl, pi-transcript.jsonl, opencode-session.jsonl

v9 ticket 25. Real runs, recorded 25 Dec 2026 on Fedora 44 with Pi 1.11.0 and OpenCode 2.6.7, in
a sandbox with no network and a stand-in model: one plain prompt, then one whose command had to be
allowed. Each `-session` line is one call VibeConsole's extension (`core/agents/`) made: `args` after
`vibeconsole`, and `input` on stdin. `pi-transcript.jsonl` is that Pi session's own file without its
system prompt. Only the paths are replaced.

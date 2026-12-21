# codex-rollout-fedora44.jsonl

v9 ticket 03. Lines 4 and 5 are real Codex `token_count` events, recorded 21 Dec 2026 on
Fedora 44 (Codex CLI, plan `plus`). Line 4 has the limits; line 5, written right after with
`limit_id` `premium`, has `primary` and `secondary` null, so a null must keep the last limits.
Lines 1 to 3 are made up: `session_meta` with a fake account ID, `turn_context` with the
recorded model only, and a user prompt that must never be read out.

# claude-statusline.json

v9 ticket 03. Claude Code's status line input as its docs give it
(https://code.claude.com/docs/en/statusline: `session_id`, `model.display_name`,
`cost.total_cost_usd`, `context_window`, `rate_limits.five_hour` and `seven_day` with
`used_percentage` and `resets_at`). Tests fill SESSION, MODEL, COST, USED, FIVE, WEEK and RESET.

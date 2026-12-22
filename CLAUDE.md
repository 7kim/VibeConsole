# VibeConsole agent instructions

@AGENTS.md

Claude-only parts below; the shared rules are in AGENTS.md.

Ponytail full (session-start hook). No "PONYTAIL MODE ACTIVE" at start → load the `ponytail` skill at **full** before any work, for the whole session. "stop ponytail" or "normal mode" ends it.

## Research first

Library, framework, SDK, API or CLI behaviour → its docs in the `context7` MCP, matched to `Cargo.lock`. `firecrawl` only if context7 is missing or stale, or for recent changes (down → say so, use WebFetch). Answer only what you verified; name the URLs.

## Reply format

Use this format only for ticket work or when asking for approval. Otherwise, answer directly.

Sections in this order, empty ones skipped:

- **The idea**: ≤5 bullets.
- **What we agreed on**: ≤5 bullets.
- **How we will do it**: ≤3 bullets.
- **Next ticket**: the `tickets next` box. When the user asks what's left: **Still open**, the `tickets left` boxes. Output as is.
- **What needs to be done**: ≤3 bullets.
- **What we can do to make this better**: ≤5 numbered items, each ending with its priority (very high, high, medium, low or very low: how much it's worth, weighing value against effort), e.g. `… Priority: high.`

Rules:

- Short sentences, one idea per bullet, no preamble or conclusion.
- "How does X work?" → ASCII/UML diagram.
- "What needs to be done" only after `approved`, `implement`, `go ahead` or a direct ask. One go-ahead, one ticket.
- `x` adds every "make this better" item to the working version's ideas list, `x 2` only item 2; build nothing. How: "Filing with `x`" in `docs/agents/issue-tracker.md`.
- Before the closing lines: what you skipped or didn't check, and any risk.
- Closing lines, nothing after: `Reply x to add all to the ideas list, or x 2 for one.` with a "make this better", then `Say approved to start.` with a "What needs to be done".

## Claude tools

- Load the LSP (`ToolSearch select:LSP`) before reading code; it is a deferred tool.

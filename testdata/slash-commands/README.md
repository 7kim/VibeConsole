# Slash commands sent to real agents (v9 ticket 50)

Recorded 21 Dec 2026 on Fedora 44 by `scripts/record-slash-commands.py`. That script sends, through tmux, the keys VibeConsole sends a tmux agent: `load-buffer` of the prompt file, `paste-buffer -d -p` (a bracketed paste), then Enter. Each agent ran in a tmux server and scratch folder of its own, with its hooks writing to a scratch run folder. VibeConsole wasn't run.

- Claude Code 2.1.353, Codex CLI 0.179.0.
- Cases: `/mcp`, `/mcp` plus a newline (as some saved prompts end), `/clear`, `/exit`. Each starts from an empty input box with no dialog open; the script stops otherwise.
- For each case, `<agent>-<case>-pasted.txt` is `tmux capture-pane -p` two seconds after the paste, before Enter: the text in the input box. `<agent>-<case>.txt` is six seconds after Enter.
- Claude's MCP dialog was closed with one Escape, and seen to close, before the next case. Codex's `/mcp` prints into the transcript and needs no key. So the two Claude `/mcp` panes after Enter are the same dialog opened twice; the newline case's `-pasted` pane shows the dialog closed in between.
- Every tmux call that sends must succeed, or the run stops. Claude's folder-trust question got one Enter, and only with a "Yes" row selected.

Scrubbed: the scratch paths (`/tmp/vc-slash`), session IDs (all zeros), the pane's death time, the plan name, the MCP server lists (cut to one `example-server` row), and Claude's slash-command menu (only its selected built-in row kept). Read by `recorded_slash_commands_ran_in_claude_and_codex` in `core/src/actions.rs`.

Run again the same evening, after the script began checking before Enter that the paste is alone in the box, with no question open and the highlighted menu row being that command. Same results: the MCP list or dialog in each `/mcp` case, Codex's MCP output gone after `/clear`, and both panes ended by `/exit`.

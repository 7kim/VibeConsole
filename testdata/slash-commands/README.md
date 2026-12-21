# Slash commands sent to real agents (v9 ticket 50)

Recorded on Fedora 44 by `scripts/record-slash-commands.py`. After an agent update, `mise run slash-commands` records again and compares; with `--save` it replaces these files and the versions below. That script sends, through tmux, the keys VibeConsole sends a tmux agent: `load-buffer` of the prompt file, `paste-buffer -d -p` (a bracketed paste), then Enter. Each agent ran in a tmux server and scratch folder of its own, with its hooks writing to a scratch run folder. VibeConsole wasn't run.

- Recorded 22 Dec 2026 with Claude Code 2.1.354 and Codex CLI 0.179.0.
- Cases: `/mcp`, `/mcp` plus a newline (as some saved prompts end), `/clear`, `/exit`. Each starts from an empty input box with no dialog open; the script stops otherwise.
- For each case, `<agent>-<case>-pasted.txt` is `tmux capture-pane -p` two seconds after the paste, before Enter: the text in the input box. `<agent>-<case>.txt` is six seconds after Enter.
- Claude's MCP dialog was closed with one Escape, and seen to close, before the next case. Codex's `/mcp` prints into the transcript and needs no key. So the two Claude `/mcp` panes after Enter are the same dialog opened twice; the newline case's `-pasted` pane shows the dialog closed in between.
- Every tmux call that sends must succeed, or that agent's cases stop and the run fails. Claude's folder-trust question got one Enter, and only with a "Yes" row selected.

Scrubbed by `scripts/slash-commands.py`, which keeps only the lines it lists: every other line (MCP servers, the user's slash commands, notices) becomes `[removed]`, with any text the test looks for. In the kept lines the scratch paths (`/tmp/vc-slash`), session IDs (all zeros), the pane's death time and the plan name are replaced. Read by `recorded_slash_commands_ran_in_claude_and_codex` in `core/src/actions.rs`.

The recorder checks before Enter that the paste is alone in the box, with no question open and the highlighted menu row being that command. Results: the MCP list or dialog in each `/mcp` case, Codex's MCP output gone after `/clear`, and both panes ended by `/exit`.

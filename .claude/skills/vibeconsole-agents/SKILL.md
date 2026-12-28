---
name: vibeconsole-agents
description: Use when the user asks about agent states, status lights, which agent is working or needs input, agent apps (Orca IDE, T3 Code, herdr, Rex, tmux) or how a hook reports a state.
---

# Agents and states

- An agent reports one of five states: `idle`, `thinking`, `needs-input`, `finished`, `needs-decision`. Hooks call `vibeconsole agent-event claude` (or `codex`) with the event's JSON on stdin; VibeConsole keeps only the event name, session id and folder, never prompt text. `vibeconsole agent-status <agent> <state>` sets a state by hand.
- Sources: agents started in the tmux session `vibe` (`tmux attach -t vibe`), Claude Code and Codex hooks, and hosted agents in Orca IDE, T3 Code, herdr and Rex.
- A state becomes a light pattern per device; see `vibeconsole-lights`.
- `STATUS UNKNOWN` with an age: the last report is older than 3 Agents › Status light patterns › Agent status unknown after (30 minutes as shipped) and the agent's app does not confirm the agent is there. It lights nothing; the next report clears it.
- `finished` clears once the user looks at that agent's window.
- Hooks are installed by `vibeconsole install`; `vibeconsole doctor` says whether they are.

When an agent is missing or its state is wrong, load `vibeconsole-doctor`: `vibeconsole doctor --all` names the one cause and its fix for each agent. When only its light is wrong, check in this order: `vibeconsole doctor` (hooks), the agent's name in `vibeconsole agent-status`, then the Status lights setting.

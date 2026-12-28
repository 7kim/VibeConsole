---
name: vibeconsole-catch-me-up
description: "Use when the user says \"catch me up\", \"what did I miss\" or \"what are my agents doing\" and wants one short summary of what finished, what failed and what waits on them."
---

# Catch me up

1. Run `vibeconsole catch-up` once. Use only what it prints.
2. If the command is missing or fails, say so, give its error in one line and stop. Don't guess what the agents did.
3. If it prints nothing or shows no agents, say there is nothing to catch up on. Still do step 7.
4. Put each agent in one group only. If it fits more than one, use the first that fits:
   - **Waits on you:** it needs an answer, a permission or a decision.
   - **Failed:** it stopped with an error.
   - **Finished:** its work is done.
5. If an agent appears more than once, merge its entries into one line that shows its latest state. If an agent is still working, name it in one last line, "Still working".
6. Write one short line per agent: its name, its project if shown, and what happened or what it needs from the user. Leave out empty groups.
7. End with "Could not read:" and name each agent, session or source the output says it could not read, with the reason if given. If there is none, leave this line out.
8. Only report. Don't answer an agent, retry a failure or change a file unless the user asks.

A good answer fits on one screen, puts what waits on the user first, names each agent once, and never presents something unread as finished or fine.

Example of the shape:

```text
Waits on you
- Claude (shop): asks if it may run the database migration.

Failed
- Codex (blog): the build stopped on a missing package.

Finished
- Oh My Pi (notes): added the search page, tests pass.

Could not read: Codex (api), its log was missing.
```

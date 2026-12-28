---
name: vibeconsole-what-needs-me
description: "Use when the user asks \"what needs me?\", \"who is waiting on me?\" or \"which agents need me?\" and wants the agents and bots that wait on them, then what finished, then what is paused."
---

# What needs me

1. Run `vibeconsole needs-me` once. Use only what it prints, not memory or an earlier run.
2. If the command is missing or fails, say so, show its error, and stop. Don't guess who is waiting.
3. If it prints nothing, say that it gave no output, and stop. Don't read that as "nothing needs you".
4. Answer in this order, and leave out a group that has no entries:
   - **Waiting on you:** each agent and bot that waits on the user, the oldest wait first.
   - **Finished:** what is done.
   - **Paused:** what is paused.
   - **Unknown:** whatever the output calls unknown.
5. Keep unknown as unknown. Don't move it to another group or guess its state, its age or its reason. If a wait has no known age, put it last under "Waiting on you" and say the age is unknown.
6. If the output shows that nothing waits on the user, say that first, then give the other groups.
7. Only report. Don't answer, resume, stop or close any agent or bot unless the user asks.

## A good answer

- It starts with how many wait on the user, then the list.
- It has one short line for each entry: its name, what it waits for and how long it has waited, as far as the output says.
- It uses the names from the output, so the user can find each agent.
- It adds nothing that the output doesn't say.

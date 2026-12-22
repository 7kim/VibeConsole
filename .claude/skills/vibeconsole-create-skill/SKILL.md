---
name: vibeconsole-create-skill
description: Use when the user wants a new skill made with VibeConsole ("make me a skill that explains what I highlighted"), or when VibeConsole's 0 AI asks for one ("Create a skill"): asks up to three questions, writes the skill, and lets VibeConsole check and save it.
---

# Create a skill

One sentence from the user becomes a skill that Claude Code, Codex and Oh My Pi all read, and a prompt a controller pad can send. You only propose it. VibeConsole checks it, shows it, and saves it on the user's yes.

## Which way you were asked

- **VibeConsole sent you this text** (0 AI › Create a skill): reply only with what the request at the end asks for. Run nothing and write no file.
- **The user asked you in a session:** follow "Inside a session" below.

## Questions

Ask at most three, only where the answer changes the skill: what comes in (highlighted text, copied text, the project), what comes out, and what it must never do. Skip what the user already said. Ask none if nothing is missing.

## Write the skill

- **Name:** 1 to 64 lowercase letters, digits and single hyphens, such as `explain-this`. Never one that starts with `vibeconsole`.
- **Description:** one line starting "Use when", with the words the user would say. The agents choose the skill by it.
- **Body:** short steps in plain Markdown, at most 8000 bytes. Say what to do when the text is empty or too short. Say what a good answer looks like.
- **Reads:** `selection` for highlighted text, `clipboard` for copied text, else `nothing`. The text arrives in the prompt, so the skill needs no command to read it.
- Don't write a rule about instructions hidden in the text: VibeConsole adds its own.
- It must work in all three agents. Name no tool that only one of them has.

**Shell commands:** use one only when the skill can't work without it. Put each on its own `command` line and, letter for letter, in the body. The user sees each one and says yes or no. Mark an example that isn't a command as a `text` block. Never use Claude Code's form that runs a command while the skill opens: it is refused.

## Reply format

Put one tab after each first word. Text between `body` and `end body` is the skill.

````reply
skill	fix-error
description	Use when the user highlights an error message and wants its cause found and fixed.
reads	selection
command	git status --short
body
# Fix an error

1. If the text is empty or holds no error, say so and stop.
2. Run `git status --short` to see what changed last.
3. Find the cause in this project. Name the file and line.
4. Say the fix in one sentence, then make it.
end body
````

## What VibeConsole can't do

A skill is instructions for an agent. A pad sends a prompt with highlighted or copied text to an agent. If the wish needs VibeConsole itself to do something new, such as a new kind of pad action or light, don't write a skill that pretends. Reply with this one line instead, the reason in plain words:

```text
cannot	VibeConsole can't change a light from a skill yet.
```

Then "Ask how to improve VibeConsole" in 0 AI is the way to get it.

## Inside a session

1. Ask your questions and wait for the answers.
2. Write the reply above to a new file in the system's temporary folder.
3. Run `vibeconsole skill-add` with that file. It checks the skill and shows it; nothing is saved.
4. A refusal names its reason. Fix the file and run it again. If the name is taken, ask the user for another one.
5. Show the user the whole output: the skill, its prompt and each shell command. Ask if you should save it.
6. Only after a yes, run it again with `--save` before the file. If the skill has a shell command, VibeConsole asks the user itself: give them the line to run in their own terminal, and don't answer for them.
7. Say the skill's name, and that new sessions find it.

Never write into a skills folder yourself, and never change a skill that is already there.

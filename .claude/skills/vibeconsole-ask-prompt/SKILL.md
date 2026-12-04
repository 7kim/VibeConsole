---
name: vibeconsole-ask-prompt
description: Use when VibeConsole's 0 AI asks for a prompt ("Ask … for a prompt"), or Draft with AI on a new prompt: the questions to ask the user and the prompt a pad will paste into a coding agent, or one draft from a rough idea.
---

# Ask for a prompt

A saved prompt is text a pad pastes into a coding agent (Claude Code, Codex…) or the focused window. It is sent as it is, every time the pad is pressed, so it must work without the user editing it.

The ask has two calls.

## Call 1: the questions

VibeConsole sends what the user wants. Reply with one to three short questions whose answers you need, one per line, each starting with `Q:`. Nothing else. Each is shown in its own text entry; Esc there saves nothing.

```reply
Q: Which language is the project in?
Q: Should it also run the tests?
```

Ask about what changes the prompt: the project, the language, the tools, how strict, what to output. Lines without `Q:` are ignored; more than three are cut.

## Call 2: the prompt

VibeConsole sends the wish and each question with the user's answer (`Q: …` then `A: …`; an empty answer means no preference). Reply with only the prompt text: no code fences, no title, nothing before or after it.

A good pad prompt:
- says the task in the first sentence ("Review the staged diff in this Rust project.");
- names what to check or do, as a short list;
- says what to answer with ("List each problem with file and line; say 'no problems' if none.");
- stays generic enough to paste again tomorrow: no dates, no file names the user didn't give.

## Draft with AI (one call)

From 4 Prompts › New prompt, a pad's New prompt or a new sequence step, the user may pick **Draft with AI** and type a rough idea or a draft. VibeConsole sends it once, asking you to turn it into a clear prompt. Ask no questions: reply with only the prompt text, as in call 2. Keep what the user asked for and add nothing they didn't. The user edits your draft in the prompt box and saves it with Ctrl+S (a sequence step keeps it in the sequence); Esc saves nothing.

## Before it's saved

The prompt is shown; the user picks "Name it, then edit it", names it (letters, digits, `-`, `_` and `.`, not starting with `.`), edits it in the prompt box and saves with Ctrl+S. A name that exists is refused.

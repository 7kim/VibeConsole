# /// script
# requires-python = ">=3.12"
# dependencies = []
# ///
"""v9 ticket 66: after a Claude Code or Codex update, does a slash command sent by VibeConsole
still run as a command?

Records new panes (record-slash-commands.py), scrubs them, runs the fixture test on them and says
for each agent and case: ran or left as text (or not seen to run), and whether the pane changed from the one in
testdata/slash-commands/. With --save the new panes replace those, and the README's versions.

It starts the real claude and codex, so it is run by hand only: never from cargo-gate or CI.
The scrub's own check, which starts nothing: scripts/check-slash-scrub.py.

Run: mise run slash-commands [--save]
"""
from datetime import date
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile

REPO = Path(__file__).resolve().parent.parent
FIXTURES = REPO / "testdata/slash-commands"
AGENTS = ("claude", "codex")
CASES = ("mcp", "mcp-newline", "clear", "exit")
RULE = "─" * 160

# The scrub is a list of what may stay, so text nobody foresaw is removed, not kept. A line that
# matches (whole) becomes the second item; None keeps it as it is.
KEEP = [(re.compile(pattern), to) for pattern, to in [
    (r"[\s⠀-⣿]*|▔+", None),  # blank, and Codex's logo
    (r"─{10,}.*", RULE),  # may carry a session's name
    (r"( ▐▛███▛█   Claude Code v[\d.]+)", None),
    (r"(▝▜██████▀  (?:Opus|Sonnet|Haiku|Fable) [\d.]+) · .*", r"\1 · Claude plan"),
    (r"( ▝▝   ▝▝   |     )/tmp/vc-slash[^/ ]*/work-(claude|codex)", r"\1/tmp/vc-slash/work-\2"),
    (r"  >_ OpenAI Codex \(v[\w.-]+\)", None),
    (r"  GPT-[\d.]+(-(Sol|Terra|Luna|Codex|Mini))? (low|medium|high|xhigh) · Granular approval", None),
    # The input box, and the command menu's highlighted row.
    (r"\s*[❯›]\s*(/(mcp|clear|exit))?", None),
    (r"  ❯ /mcp +Manage MCP servers", None),
    (r"  ❯ /clear +Start a new session with empty context; loops carry over, and the old one stays in /resume", None),
    (r"  ❯ /exit +Exit the CLI", None),
    (r"› /mcp  list MCP tools; /mcp verbose or /mcp login <name> \[--environment <id>\]", None),
    (r"› /clear  clear the terminal and start a new chat", None),
    (r"› /exit  exit Codex", None),
    (r"› Ask Codex to do anything", None),
    (r"  To get started, describe a task or try one of these commands:", None),
    (r"  /init - create an AGENTS\.md file with instructions for Codex", None),
    (r"  /status - show current session configuration", None),
    (r"  /permissions - choose what Codex is allowed to do", None),
    (r"  /model - choose what model and reasoning effort to use", None),
    (r"  /review - review any changes and find issues", None),
    (r"  ⏵⏵ auto mode on \(shift\+tab to cycle\)", None),
    (r"(  ← for agents · \? for shortcuts).*", r"\1"),
    (r"  Local  \^x b cycle", None),
    # What the commands print.
    (r"  MCP servers|/mcp|🔌  MCP Tools|  Use /mcp verbose for tools and resources\.", None),
    (r"  Learn more: https://code\.claude\.com/docs/en/mcp", None),
    (r"  ↑/↓ to navigate · enter to view · esc to close", None),
    (r"Resume this session with:", None),
    (r"(claude --resume|  codex resume) [0-9a-f-]{36}", r"\1 00000000-0000-0000-0000-000000000000"),
    (r"(Pane is dead \(status \d+), .*\)", r"\1, Mon Dec 21 21:00:00 2026)"),
]]
# What the fixture test looks for: kept from a removed line too, so removing it can't turn a
# command left as text into one that ran.
TEST_MARKERS = re.compile(r"/mcp|/clear|/exit|MCP servers|MCP Tools|esc to close|Pane is dead \(status \d+"
                  r"|claude --resume|codex resume")


def scrub_line(line):
    for pattern, to in KEEP:
        if found := pattern.fullmatch(line):
            return line if to is None else found.expand(to)
    mark = re.match(r"\s*[❯›]\s?", line)
    return " ".join([(mark[0] if mark else "") + "[removed]", *TEST_MARKERS.findall(line)])


def scrub(pane):
    return "".join(scrub_line(line) + "\n" for line in pane.split("\n")[:-1])


def shape(pane):
    """A scrubbed pane without what changes from day to day: versions, model, removed lines."""
    lines = [re.sub(r"\(?v\d[\w.-]*\)?", "vN", line.strip()) for line in pane.splitlines()]
    return [line for line in lines if line and not line.startswith("[removed]")
            and not line.endswith(("· Claude plan", "· Granular approval"))]


def compare(old, new):
    """How a scrubbed pane differs from its fixture. Removed lines are only counted: an MCP server
    more or a notice moves the count, and so does an agent's new error."""
    if shape(old) != shape(new):
        return "changed"
    more = new.count("[removed]") - old.count("[removed]")
    return f"unchanged but for {more:+} unrecognised lines" if more else "unchanged"


def versions(panes):
    found = (re.search(r"Claude Code v([\d.]+)", panes.get("claude-mcp-pasted.txt", "")),
             re.search(r"OpenAI Codex \(v([\w.-]+)\)", panes.get("codex-mcp-pasted.txt", "")))
    return tuple(f[1] if f else None for f in found)


def save(panes, recorded):
    today = date.today()
    line = (f"- Recorded {today.day} {today:%b %Y} with Claude Code {recorded[0]} "
            f"and Codex CLI {recorded[1]}.")
    readme = FIXTURES / "README.md"
    text, found = re.subn(r"^- Recorded .* with Claude Code .* and Codex CLI .*$", line, readme.read_text(), flags=re.M)
    if found != 1 or None in recorded:
        raise SystemExit("save: a version isn't shown in the panes, or the README has no one line for them; nothing saved")
    # All written before any is replaced, the README last.
    new = {**panes, "README.md": text}
    try:
        for name, content in new.items():
            (FIXTURES / f"{name}.new").write_text(content)
        for name in new:
            os.replace(FIXTURES / f"{name}.new", FIXTURES / name)
    finally:
        for name in new:
            (FIXTURES / f"{name}.new").unlink(missing_ok=True)


def main():
    if sys.argv[1:] not in ([], ["--save"]):
        raise SystemExit("usage: mise run slash-commands [--save]")
    raw = Path(tempfile.mkdtemp(prefix="slash-panes-"))  # private: not scrubbed
    print(f"Recording claude and codex, about 90 seconds. Unscrubbed panes: {raw}", flush=True)
    recorder = subprocess.run([sys.executable, Path(__file__).with_name("record-slash-commands.py"), raw])
    names = [f"{agent}-{case}{when}.txt" for agent in AGENTS for case in CASES for when in ("-pasted", "")]
    # An agent that left a command as text stops its own recording: judge what there is.
    panes = {name: scrub((raw / name).read_text()) for name in names if (raw / name).exists()}
    recorded = versions(panes)
    print("Claude Code {}, Codex CLI {}".format(*(v or "(version not shown)" for v in recorded)))

    with tempfile.TemporaryDirectory(prefix="slash-scrubbed-") as scrubbed:
        for name, pane in panes.items():
            Path(scrubbed, name).write_text(pane)
        test = subprocess.run(
            ["cargo", "test", "--locked", "-q", "-p", "vibeconsole-core", "--lib",
             "recorded_slash_commands_ran_in_claude_and_codex", "--", "--nocapture"],
            cwd=REPO, env={**os.environ, "VIBECONSOLE_SLASH_PANES": scrubbed}, capture_output=True, text=True)
    verdicts = dict(re.findall(r"^slash (\S+ \S+): (ran|left as text|not seen to run|not recorded)$", test.stdout, flags=re.M))
    changed = False
    for agent in AGENTS:
        for case in CASES:
            found = {when: compare((FIXTURES / f"{agent}-{case}{when}.txt").read_text(),
                                   panes.get(f"{agent}-{case}{when}.txt", "")) for when in ("-pasted", "")}
            changed |= any(f != "unchanged" for f in found.values())
            print(f"{agent} {case}: {verdicts.get(f'{agent} {case}', 'not checked')}; "
                  f"pasted pane {found['-pasted']}, pane after Enter {found['']}")
    if recorder.returncode:
        raise SystemExit(f"recorder: failed as shown above; nothing saved. Unscrubbed panes: {raw}")
    if test.returncode or len(verdicts) != len(AGENTS) * len(CASES):
        print(test.stdout + test.stderr, file=sys.stderr)
        raise SystemExit(f"fixture test: failed; nothing saved. Unscrubbed panes: {raw}")
    if "--save" in sys.argv:
        save(panes, recorded)
        print(f"Saved to {FIXTURES.relative_to(REPO)}; look at git diff before committing.")
    elif changed:
        print(f"Look at {raw}, then --save records again and replaces the fixtures.")
        return
    shutil.rmtree(raw)


if __name__ == "__main__":
    main()

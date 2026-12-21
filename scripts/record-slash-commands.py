"""v9 ticket 50: what Claude Code and Codex do with a slash command sent the way VibeConsole
sends a prompt to a tmux agent (core/src/actions.rs, prompt_tmux_args): the prompt file
through load-buffer, a bracketed paste (paste-buffer -d -p), then Enter.

The real `claude` and `codex` (their own logins), each in a tmux server of this run's own
(TMUX_TMPDIR), in a scratch folder; their hooks write to a scratch XDG_RUNTIME_DIR, never the
login service's. VibeConsole itself isn't run. Before any key goes in, the pane must show the
agent's input box and no dialog (the Codex update offer was once accepted by a scripted Enter).
Each case starts at an empty input box with no dialog open. The pane is saved after the paste
(OUT/<agent>-<case>-pasted.txt: the text arrived) and after Enter (OUT/<agent>-<case>.txt),
then scrubbed before going into testdata/. A failed tmux call stops the run.

Run: python3 scripts/record-slash-commands.py OUT
"""
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time

CASES = [("mcp", "/mcp"), ("mcp-newline", "/mcp\n"), ("clear", "/clear"), ("exit", "/exit")]


def tmux(*args, check=True):
    done = subprocess.run(["tmux", *args], capture_output=True, text=True)
    if check and done.returncode != 0:
        raise SystemExit(f"tmux {' '.join(args)}: {done.stderr.strip()}")
    return done.stdout


def pane(target):
    return tmux("capture-pane", "-p", "-t", target)


def until(what, ok, seconds):
    end = time.time() + seconds
    while time.time() < end:
        if ok():
            return
        time.sleep(0.3)
    raise SystemExit(f"timed out waiting for {what}")


def input_box(screen, mark):
    """The agent's input box: a line starting with its mark just under a ─── rule."""
    lines = screen.splitlines()
    boxes = [b for a, b in zip(lines, lines[1:]) if a.startswith("─" * 10) and b.lstrip().startswith(mark)]
    return boxes[-1].strip() if boxes else None


# VibeConsole's keys for a tmux prompt with Enter (prompt_tmux_args in core/src/actions.rs);
# recorded_slash_commands_ran_in_claude_and_codex fails when the two differ.
def keys(path, target):
    return [
        ["load-buffer", "-b", "vibeconsole-prompt", path],
        ["paste-buffer", "-d", "-p", "-b", "vibeconsole-prompt", "-t", target],
        ["send-keys", "-t", target, "Enter"],
    ]


def record(agent, command, ready, dialogs, out, root):
    work = root / f"work-{agent}"
    work.mkdir()
    target = f"=rec:={agent}"
    tmux("new-window", "-d", "-t", "=rec", "-n", agent, "-c", str(work), *command(work))
    tmux("set-option", "-w", "-t", target, "remain-on-exit", "on")
    until(f"{agent}'s screen", lambda: ready(pane(target)) or dialogs(pane(target)), 60)
    time.sleep(3)
    # Claude's folder-trust question for the scratch folder only, and only with a Yes selected.
    if agent == "claude" and "trust" in pane(target).lower():
        screen = pane(target)
        selected = [l for l in screen.splitlines() if l.lstrip().startswith("❯")]
        if "update" in screen.lower() or not selected or "Yes" not in selected[0]:
            (out / "claude-refused.txt").write_text(screen)
            raise SystemExit(f"claude: not the trust question with Yes selected; nothing typed:\n{screen}")
        tmux("send-keys", "-t", target, "Enter")
        until("claude's input box", lambda: ready(pane(target)), 60)
        time.sleep(3)
    screen = pane(target)
    if dialogs(screen) or not ready(screen):
        (out / f"{agent}-refused.txt").write_text(screen)
        raise SystemExit(f"{agent}: a dialog or no input box; nothing typed:\n{screen}")
    # Empty: an input box with no slash in it (agents show a changing placeholder there).
    mark = "❯" if agent == "claude" else "›"
    prompt = root / "prompt"
    for case, text in CASES:
        screen = pane(target)
        box = input_box(screen, mark)
        if box is None or "/" in box or "esc to close" in screen:
            (out / f"{agent}-{case}-refused.txt").write_text(screen)
            raise SystemExit(f"{agent} {case}: input box not empty or a dialog open; nothing sent")
        prompt.write_text(text)
        load, paste, enter = keys(str(prompt), target)
        tmux(*load)
        tmux(*paste)
        time.sleep(2)
        screen = pane(target)
        (out / f"{agent}-{case}-pasted.txt").write_text(screen)  # before Enter
        # Enter only on the paste itself: the box holds it, no question is open, and the
        # command menu's highlighted row (if any) is that same command.
        command = text.strip()
        box = input_box(screen, mark)
        rows = [l.split()[1] for l in screen.splitlines()
                if l.startswith(("  ❯ /", "› /")) and l.strip() != (box or "").strip() and len(l.split()) > 1]
        if (box is None or command not in box or dialogs(screen) or "esc to close" in screen
                or any(row != command for row in rows)):
            (out / f"{agent}-{case}-refused.txt").write_text(screen)
            raise SystemExit(f"{agent} {case}: the paste isn't alone in the box; no Enter sent")
        tmux(*enter)
        time.sleep(6)
        (out / f"{agent}-{case}.txt").write_text(pane(target))
        print(f"{agent} {case}: saved")
        if agent == "claude" and case.startswith("mcp"):
            tmux("send-keys", "-t", target, "Escape")
            until("claude's MCP dialog to close", lambda: "esc to close" not in pane(target), 10)
            time.sleep(1)


def main():
    out = Path(sys.argv[1]).resolve()
    out.mkdir(parents=True, exist_ok=True)
    root = Path(tempfile.mkdtemp(prefix="vc-slash-"))
    run = root / "run"
    run.mkdir(mode=0o700)
    for name in [n for n in os.environ if n.startswith(("CLAUDE", "ORCA_", "TMUX", "VIBECONSOLE"))]:
        del os.environ[name]
    os.environ["TMUX_TMPDIR"] = str(root)
    os.environ["XDG_RUNTIME_DIR"] = str(run)
    os.environ["XDG_CONFIG_HOME"] = str(root / "config")
    tmux("new-session", "-d", "-s", "rec", "-n", "shell", "-x", "160", "-y", "45")
    try:
        record(
            "claude",
            lambda work: ["claude"],
            lambda s: "❯" in s and "trust" not in s.lower(),
            lambda s: "trust" in s.lower() or "update" in s.lower(),
            out,
            root,
        )
        record(
            "codex",
            lambda work: ["codex", "-c", f'projects."{work}".trust_level="trusted"'],
            lambda s: "›" in s and "update" not in s.lower(),
            lambda s: "update" in s.lower() or "trust" in s.lower() or "[y/n]" in s.lower(),
            out,
            root,
        )
    finally:
        tmux("kill-server", check=False)
        shutil.rmtree(root, ignore_errors=True)


if __name__ == "__main__":
    main()

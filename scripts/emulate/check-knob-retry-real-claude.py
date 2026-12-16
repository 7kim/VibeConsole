# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v7.9 developer test 320 with a real Claude Code (real_codex.py: the real binary, not --emulated,
isolated; stop the login service first and start it again after).
Run: uv run scripts/emulate/check-knob-retry-real-claude.py

Its own tmux server (TMUX_TMPDIR in the run folder), session vibe, window claude, running the real
`claude` with the real ~/.claude; its hooks report into the run's state folder. VibeConsole's tmux
goes through a wrapper that logs each call and, when told, fails the next paste-buffer or holds the
next load-buffer 3 s (before anything is typed). Knob 1 of a non-Akai emulated MIDI port is an
Effort knob for claude.

1. Failed: the paste fails; Live says "Effort … not sent"; resting on high sends nothing more.
2. A touch (a move inside high) sends /effort high once; Claude says "Set effort level to high".
3. A touch after that success sends nothing.
4. Cancelled: the load is held, Pause cancels it before it typed, Resume; a touch on high sends
   it once. (A Pause in the 200 ms between paste and Enter leaves the line typed but unsent, and
   the next touch adds a second copy: paste_into_tmux, 16 Dec. Not what this checks.)
Claude's effortLevel in ~/.claude/settings.json is put back as it was.
"""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
import akai  # noqa: E402
import real_codex  # noqa: E402

RAM = akai.load_programs()[0]
KNOB = {"context": 240, "label": "Knob 1", "input": "knob:4", "message": "cc", "channel": 1, "id": RAM[0x55],
        "direction": 1, "behavior": "trigger", "keys": None, "octave": None, "tempo": None, "arp": None,
        "action": "agent-knob:effort:claude:low,medium,high,xhigh,max", "risky": False, "status": False}
SETTINGS = Path.home() / ".claude/settings.json"


def tmux(*args):
    return subprocess.run(["tmux", *args], capture_output=True, text=True).stdout


def pane():
    return tmux("capture-pane", "-p", "-J", "-S", "-200", "-t", "=vibe:=claude")


def until(what, ok, seconds):
    end = time.monotonic() + seconds
    while not ok():
        assert time.monotonic() < end, f"timed out: {what}"
        time.sleep(0.2)


def pick(r, label, seconds=5):
    """Move the `> ` cursor up to the row holding `label`, then Enter (never Enter elsewhere:
    on an agent's row Enter is Go to)."""
    end = time.monotonic() + seconds
    while not any("> " in l and label in l for l in r.screen()):
        assert time.monotonic() < end, "\n".join(r.screen())
        r.type("up")
    r.type("enter")


def rest(r, value, seconds=1.5):
    for _ in range(int(seconds / 0.1)):
        r.midi.knob(1, value)
        time.sleep(0.1)


def pastes(log):
    return [l for l in log.read_text().splitlines() if "paste-buffer" in l] if log.exists() else []


def main():
    saved = json.loads(SETTINGS.read_text())
    root = Path(tempfile.mkdtemp(prefix="vc-claude-"))
    home, work = root / "home", root / "work"
    (home / "run").mkdir(parents=True, mode=0o700)
    (home / "bin").mkdir()
    work.mkdir()
    log, fail, hold = home / "tmux-calls.log", home / "fail-next-paste", home / "hold-next-paste"
    real = subprocess.run(["sh", "-c", "command -v tmux"], capture_output=True, text=True).stdout.strip()
    (home / "bin/tmux").write_text(
        f'#!/bin/sh\necho "$(date +%s.%N) $*" >> {log}\ncase "$*" in *paste-buffer*)\n'
        f'  [ -e {fail} ] && {{ rm {fail}; echo "test: paste refused" >&2; exit 1; }}\n'
        f'  ;;\n*load-buffer*) [ -e {hold} ] && {{ rm {hold}; sleep 3; }};;\nesac\nexec {real} "$@"\n')
    (home / "bin/tmux").chmod(0o755)
    # Not this shell's own Claude or Orca: their variables would point the test Claude's hooks
    # (and Orca's) at the pane this script runs in, and set its effort.
    for name in [n for n in os.environ if n.startswith(("CLAUDE", "ORCA_", "TMUX"))]:
        del os.environ[name]
    os.environ["TMUX_TMPDIR"] = str(root)
    # As VibeConsole's own start of the agent: its hooks name it and read the run's config.
    env = os.environ | {"XDG_RUNTIME_DIR": str(home / "run"), "XDG_CONFIG_HOME": str(home / ".config"),
                        "VIBECONSOLE_AGENT": "claude"}
    subprocess.run(["tmux", "new-session", "-d", "-s", "vibe", "-n", "claude", "-c", str(work), "-x", "160",
                    "-y", "40", "claude"], env=env, check=True)
    agents = [{"name": "claude", "launch": "claude", "window": "claude", "dir": str(work), "octave": 1, "host": "tmux"}]
    r = real_codex.Real(home, agents, [KNOB], {})
    try:
        r.connect()
        # A new folder: Claude asks whether to trust it first.
        until("Claude's start", lambda: "trust" in pane().lower() or "❯" in pane(), 60)
        time.sleep(1)
        if "trust" in pane().lower():
            tmux("send-keys", "-t", "=vibe:=claude", "Enter")
        until("Claude's prompt", lambda: "trust" not in pane().lower() and "❯" in pane(), 60)
        time.sleep(2)
        # No hook reports a fresh Claude: one real turn, so its Stop hook says finished.
        tmux("send-keys", "-t", "=vibe:=claude", "-l", "Reply with the single word: ready")
        time.sleep(0.5)
        tmux("send-keys", "-t", "=vibe:=claude", "Enter")
        states = home / "run/vibeconsole"
        until("Claude's Stop hook", lambda: (states / "agent-claude").is_file()
              and (states / "agent-claude").read_text() == "finished\n", 90)
        until("claude finished on Live", lambda: any("claude" in l and "NOT RUNNING" not in l
                                                     and "work" in l for l in r.screen()), 15)
        for v in range(0, 40, 5):  # low, then rest on low: sent (Claude at low)
            r.midi.knob(1, v)
            time.sleep(0.02)
        rest(r, 10)
        until("low sent", lambda: "Set effort level to low" in pane(), 15)

        # 1. A failed send.
        fail.touch()
        mark = len(r.data)
        for v in range(10, 65, 5):
            r.midi.knob(1, v)
            time.sleep(0.02)
        rest(r, 64)
        r.wait("not sent", 5, since=mark)
        line = next(l for l in r.screen() if "not sent" in l)
        print("1 failed: Live:", " ".join(line.split()))
        n = len(pastes(log))
        rest(r, 64, 2)  # resting there, jitter included: nothing by itself
        rest(r, 65, 1)
        assert len(pastes(log)) == n, pastes(log)[n:]
        assert "Set effort level to high" not in pane()
        print("1 ok: no Claude high; resting on high (and 1 value of jitter) sent nothing more")

        # 2. A touch inside high sends it once.
        rest(r, 70)
        until("Claude high", lambda: "Set effort level to high" in pane(), 15)
        time.sleep(2)
        assert pane().count("Set effort level to high") == 1, pane()
        print("2 ok: touch → Claude:", next(l.strip() for l in pane().splitlines() if "Set effort level to high" in l))

        # 3. A touch after that success sends nothing.
        n = len(pastes(log))
        rest(r, 64, 2)
        assert len(pastes(log)) == n, pastes(log)[n:]
        print("3 ok: a touch after the success sent nothing")

        # 4. Cancelled by Pause before it typed; after Resume a touch sends it once.
        for v in range(64, 5, -5):  # back to low (sent, Claude at low again)
            r.midi.knob(1, v)
            time.sleep(0.02)
        rest(r, 10)
        until("low again", lambda: pane().count("Set effort level to low") == 2, 15)
        hold.touch()
        for v in range(10, 65, 5):
            r.midi.knob(1, v)
            time.sleep(0.02)
        rest(r, 64, 0.6)
        until("held load", lambda: not hold.exists(), 5)
        pick(r, "❚❚ Pause")
        until("paused", lambda: any("▶ Resume" in l for l in r.screen()), 5)
        time.sleep(4)
        assert pane().count("Set effort level to high") == 1, "the cancelled line typed"
        prompt = [l.strip() for l in pane().splitlines() if l.startswith("❯")][-1]
        assert prompt == "❯" or prompt.startswith('❯ Try "'), prompt  # nothing left typed
        print("4 cancelled: Pause during the held load; Claude shows no second high, its prompt is empty")
        pick(r, "▶ Resume")
        time.sleep(1)
        rest(r, 70)
        until("Claude high again", lambda: pane().count("Set effort level to high") == 2, 15)
        time.sleep(2)
        assert pane().count("Set effort level to high") == 2, pane()
        print("4 ok: after Resume a touch sent /effort high once more")
    except BaseException:
        print("\n".join(l for l in r.screen() if l.strip("│ ")), "\n--- claude pane:\n", pane()[-1500:])
        print("--- state folder:", {p.name: p.read_text()[:120] for p in (home / "run/vibeconsole").iterdir() if p.is_file()}
              if (home / "run/vibeconsole").is_dir() else "none")
        raise
    finally:
        r.close()
        tmux("kill-server")
        now = json.loads(SETTINGS.read_text())
        if now.get("effortLevel") != saved.get("effortLevel"):
            if "effortLevel" in saved:
                now["effortLevel"] = saved["effortLevel"]
            else:
                now.pop("effortLevel", None)
            tmp = SETTINGS.with_suffix(".json.vc-tmp")
            tmp.write_text(json.dumps(now, indent=2, ensure_ascii=False) + "\n")
            tmp.replace(SETTINGS)
        print("Claude effortLevel restored:", json.loads(SETTINGS.read_text()).get("effortLevel", "(unset)"))
        print("tmux calls:", log)


if __name__ == "__main__":
    main()

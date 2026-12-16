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
   it once.
5. Ticket 327: the paste is held, Pause lands while it pastes: its Enter still follows, so Claude
   sets max once, nothing is left typed or sent by itself. (Resume reconnects, and a reconnected
   knob's next rest sends its level: ticket 297.)
Claude's effortLevel in ~/.claude/settings.json is put back as it was.
"""
import json
from pathlib import Path
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
import akai  # noqa: E402
import real_codex  # noqa: E402
from real_codex import pane, pick, until  # noqa: E402

RAM = akai.load_programs()[0]
KNOB = {"context": 240, "label": "Knob 1", "input": "knob:4", "message": "cc", "channel": 1, "id": RAM[0x55],
        "direction": 1, "behavior": "trigger", "keys": None, "octave": None, "tempo": None, "arp": None,
        "action": "agent-knob:effort:claude:low,medium,high,xhigh,max", "risky": False, "status": False}
SETTINGS = Path.home() / ".claude/settings.json"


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
    log, fail, hold = home / "tmux-calls.log", home / "fail-next-paste", home / "hold-next-paste"
    hold_paste = home / "hold-next-paste-buffer"
    agents = real_codex.claude(root, home, work, (
        f'*paste-buffer*) [ -e {fail} ] && {{ rm {fail}; echo "test: paste refused" >&2; exit 1; }}; '
        f'[ -e {hold_paste} ] && {{ rm {hold_paste}; sleep 3; }};;\n'
        f'*load-buffer*) [ -e {hold} ] && {{ rm {hold}; sleep 3; }};;\n'))
    r = real_codex.Real(home, agents, [KNOB], {})
    try:
        r.connect()
        real_codex.claude_ready(r, home)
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

        # 5. Ticket 327: Pause while it pastes; its Enter follows; the touch after sends nothing.
        hold_paste.touch()
        for v in range(70, 128, 5):
            r.midi.knob(1, v)
            time.sleep(0.02)
        rest(r, 127, 0.6)
        until("held paste", lambda: not hold_paste.exists(), 5)
        pick(r, "❚❚ Pause")
        until("paused", lambda: any("▶ Resume" in l for l in r.screen()), 5)
        until("Claude max", lambda: "Set effort level to max" in pane(), 15)
        time.sleep(2)
        assert pane().count("Set effort level to max") == 1, pane()
        assert "/effort max/effort" not in pane(), pane()
        prompt = [l.strip() for l in pane().splitlines() if l.startswith("❯")][-1]
        assert prompt == "❯" or prompt.startswith('❯ Try "'), prompt
        print("5 paused mid-paste: Claude:", next(l.strip() for l in pane().splitlines() if "Set effort level to max" in l),
              "; prompt empty")
        n = len(pastes(log))
        time.sleep(3)
        assert len(pastes(log)) == n and pane().count("Set effort level to max") == 1, pastes(log)[n:]
        print("5 ok: one /effort max, nothing more by itself while paused")
        pick(r, "▶ Resume")
    except BaseException:
        print("\n".join(l for l in r.screen() if l.strip("│ ")), "\n--- claude pane:\n", pane()[-1500:])
        print("--- state folder:", {p.name: p.read_text()[:120] for p in (home / "run/vibeconsole").iterdir() if p.is_file()}
              if (home / "run/vibeconsole").is_dir() else "none")
        raise
    finally:
        r.close()
        real_codex.tmux("kill-server")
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

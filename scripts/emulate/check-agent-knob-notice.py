# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v7.9 ticket 183: the real binary's Effort knob notice says what it typed.
Run: uv run scripts/emulate/check-agent-knob-notice.py (VIBECONSOLE_BINARY=… for the installed build)

Checks, in drive.py's sandbox (--emulated, bwrap; the Akai emulator; tmux recorded in tools.log,
answered from answers.tsv; no Claude run): knob 1 on Program 1 is an Effort knob for claude. With
claude finished and its window answered alive, turning the knob and holding it on high sends
`/effort high` once, and the notice names "/effort high", never "Prompt effort" or "Edited in this
sequence". With claude idle and no tmux session, holding it on low sends nothing and says
"Effort not sent: …", starting nothing (no new tmux session or window).
"""
import json
from pathlib import Path
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from akai import load_programs  # noqa: E402
from drive import Drive  # noqa: E402
from run import screen  # noqa: E402

# Program 1 is context 0 (context 1 lists as "Program 2"); its knob 1 sends CC 16, not RAM slot 0's 70.
KNOB = {"context": 0, "label": "Knob 1", "input": "knob:4", "message": "cc", "channel": 1,
        "id": load_programs()[1][0x55], "direction": 1, "behavior": "trigger", "keys": None, "octave": None,
        "tempo": None, "arp": None, "action": "agent-knob:effort:claude:low,medium,high,xhigh,max",
        "risky": False, "status": False}
WINDOWS = json.dumps(["tmux", "list-windows", "-t", "=vibe", "-F", "#{window_id}\t#{window_name}"])
PANES = json.dumps(["tmux", "list-panes", "-t", "@1", "-F", "#{pane_dead}"])
# v11 holds agent-knob (a v1 file has no contexts); claude a tmux agent, as the shipped agents.json.
FILES = {"mappings.json": {"version": 11, "vars": [], "mappings": [KNOB], "profiles": [], "lock": None,
                           "favourites": [], "sequences": [], "step_sequences": []},
         "agents.json": {"version": 3, "default_agent": "Claude Code", "agent_model": "", "agent_installer": "auto",
                         "agent_dir": None, "agents": [{"name": "claude", "launch": "claude", "window": "claude",
                                                        "dir": None, "octave": 1, "host": "tmux"}]}}


def since(d, mark):
    """Everything drawn after `mark`, so a notice later replaced still counts."""
    return " ".join(screen(d.run.data[mark:]).split())


def hold(d, value, seconds=1.5):
    """A turn up to `value` from where it is, then rest there."""
    for v in range(0, value + 1, 5):
        d.akai.knob(1, v)
        time.sleep(0.02)
    for _ in range(int(seconds / 0.1)):
        d.akai.knob(1, value)
        time.sleep(0.1)


def sent(d, before):
    return [l for l in d.recorded("tools.log")[before:] if "/effort" in l or "paste-buffer" in l]


def main():
    with Drive(akai=True, files=FILES, size=(160, 40)) as d:
        d.wait("Pads fire on their next press", 15)
        (d.run.dir / "answers.tsv").write_text(f"{WINDOWS}\t@1\tclaude\n{PANES}\t0\n")
        state = d.run.dir / "run/vibeconsole/agent-claude"
        state.parent.mkdir(parents=True, exist_ok=True)
        state.write_text("finished\n")
        time.sleep(1.5)  # a status refresh reads it
        before = len(d.recorded("tools.log"))
        mark = d.mark()
        hold(d, 70)  # low…high, then rest on high (zones of 25.6: 70 is high)
        d.wait("/effort high", 5, since=mark)
        time.sleep(1)
        notice = since(d, mark)
        print("finished: tools.log:", sent(d, before))
        assert "Prompt effort" not in notice and "Edited in this sequence" not in notice, notice
        line = next(l for l in d.screen() if "/effort high" in l)
        print("finished: notice:", " ".join(line.split()))
        typed = [l for l in d.recorded("tools.log")[before:] if "load-buffer" in l]
        assert len(typed) == 1, d.recorded("tools.log")[before:]
        print("ok: one /effort high sent; the notice names it, not Prompt effort or Edited in this sequence")
        (d.run.dir / "answers.tsv").write_text("")  # no tmux session
        state.write_text("idle\n")
        time.sleep(1.5)
        before = len(d.recorded("tools.log"))
        mark = d.mark()
        for _ in range(15):  # back down to low and rest there
            d.akai.knob(1, 0)
            time.sleep(0.1)
        d.wait("Effort not sent:", 5, since=mark)
        line = next(l for l in d.screen() if "Effort not sent:" in l)
        print("idle: notice:", " ".join(line.split()))
        idle = d.recorded("tools.log")[before:]
        assert not [l for l in idle if any(w in l for w in ("load-buffer", "new-session", "new-window"))], idle
        print("ok: idle with no session: nothing sent or started, Effort not sent: …")


if __name__ == "__main__":
    main()

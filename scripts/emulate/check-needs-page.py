# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v9 ticket 188: the real binary opens "What needs me?" from a pad, in 3 Agents.
Run: uv run scripts/emulate/check-needs-page.py (VIBECONSOLE_BINARY=… for the installed build)

Checks, in drive.py's sandbox (--emulated, bwrap; herdr and tmux are recorded, never run). From another tab a
pad opens the page: who waits first, then the finished one, whose state looking doesn't clear. Over an open
screen the press is refused and says why. `--needs-me`, what the login service's press starts, opens on it.
The service itself has no emulated run: tests with a stand-in terminal cover what it starts.
"""
import json
from pathlib import Path
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from akai import load_programs  # noqa: E402
from drive import Drive  # noqa: E402

RAM = load_programs()[1]  # Program 1
PAD = {"context": 0, "label": "Bank A Pad 1", "input": "pad", "message": "note", "channel": RAM[0x10] + 1,
       "id": RAM[0x24], "direction": 0, "behavior": "trigger", "keys": None, "octave": None, "tempo": None,
       "arp": None, "action": "what-needs-me", "risky": False, "status": False}
AGENTS = [{"name": n, "launch": "claude", "window": n, "dir": "/usr", "octave": o, "host": "herdr"}
          for n, o in (("done", 1), ("asks", 2))]
FILES = {"mappings.json": {"version": 11, "vars": [], "mappings": [PAD], "profiles": [], "lock": None,
                           "favourites": [], "sequences": [], "step_sequences": []},
         "agents.json": {"version": 3, "default_agent": "Claude Code", "agent_model": "", "agent_installer": "auto",
                         "agent_dir": None, "agents": AGENTS}}


def states(d):
    folder = d.run.dir / "run/vibeconsole"
    folder.mkdir(parents=True, exist_ok=True)
    for name, state in (("done", "finished"), ("asks", "needs-input")):
        (folder / f"agent-{name}").write_text(state + "\n")
    return folder


def page(d):
    deadline = time.monotonic() + 10
    while True:
        text = "\n".join(d.screen())
        if all(p in text for p in ("Waits on you", "asks · ", "Finished", "done · ")):
            assert text.index("asks · ") < text.index("done · "), text
            return text
        assert time.monotonic() < deadline, text
        time.sleep(0.1)


def main():
    with Drive(akai=True, files=FILES, size=(160, 45)) as d:
        d.wait("RUNNING", 20)
        folder = states(d)
        time.sleep(1.5)
        d.type("8")
        d.akai.pad(1)
        page(d)
        assert (folder / "agent-done").read_text() == "finished\n"
        print("ok: from 8 System the pad opened the page: who waits, then the finished one, still FINISHED")
        d.type("enter")
        d.wait("Go to it")
        mark = d.mark()
        d.akai.pad(1)
        d.wait("What needs me? not opened", 8, since=mark)
        print("ok: over an open screen the press is refused, and says why")
        d.type("esc")
        page(d)
        d.type("esc")
        time.sleep(0.5)
        assert "Waits on you" not in "\n".join(d.screen())
        print("ok: Esc goes back to the page, then to 3 Agents")
    with Drive(akai=True, files=FILES, command=("--needs-me",), size=(160, 45)) as d:
        states(d)
        page(d)
        assert b"lists no agent" not in d.run.data, "an empty list was shown first"
        d.wait("RUNNING", 20)
        print("ok: --needs-me starts on the page, running")


if __name__ == "__main__":
    main()

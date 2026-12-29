# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v9 ticket 190: bots stay known while Orca takes 4 seconds for its list of them (a paired computer is off).
Run: uv run scripts/emulate/check-slow-bots.py (VIBECONSOLE_BINARY=… for the installed build)

First `needs-me`, `catch-up` and `agent-add`, on the made-up home of check-needs-me.py, whose Orca sleeps
before it tells. Then a session in drive.py's sandbox (Orca is never run): the list is read from a named pipe
that this check fills 4 seconds after it is opened. The bot's row follows; the terminal agent beside it
follows at once; no second question runs beside the first; Add agent lists the bots, and Esc stops the wait.
"""
from importlib import import_module
from pathlib import Path
import json
import os
import subprocess
import sys
import tempfile
import threading
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from drive import Drive  # noqa: E402

day, plain = import_module("check-needs-me"), import_module("check-orca-bots")
SLOW = 4.2
LIST = '["timeout", "--kill-after=1", "10", '


def commands():
    with tempfile.TemporaryDirectory(prefix="vc-slow-") as folder:
        home = Path(folder)
        tool = day.make(home)
        shim = home / ".config/orca/linux-orca-cli-shim/orca"
        shim.write_text(shim.read_text().replace("'bot list') ", f"'bot list') sleep {SLOW}; "))

        def run(*args):
            return subprocess.run([tool, *args], capture_output=True, text=True, timeout=30).stdout

        said = {}
        asks = [threading.Thread(target=lambda a=a: said.update({a[0]: run(*a)}))
                for a in (("needs-me",), ("catch-up", "--today"))]
        for ask in asks:
            ask.start()
        for ask in asks:
            ask.join()
        assert "Paused:\n- night" in said["needs-me"] and "Orca gave" not in said["needs-me"], said
        assert "Failed:\n- site" in said["catch-up"] and "Orca gave" not in said["catch-up"], said
        print("ok: needs-me and catch-up tell what the bots of a slow Orca do")
        shim.write_text("#!/bin/sh\nexit 1\n")
        start = time.monotonic()
        assert "No usable answer from Orca yet" in run("needs-me")
        assert time.monotonic() - start < 2
        print("ok: an Orca that fails says so at once")


def session():
    recorded = json.loads((plain.ROOT / "testdata/orca-bots.json").read_text())
    bots, ps = recorded["list"], recorded["ps"]
    agents = json.loads(json.dumps(plain.AGENTS))
    agents["agents"].append({"name": "bug", "launch": "claude", "window": "bug", "dir": None, "octave": 2,
                             "host": "orca-bot", "session": "b-working"})
    agents["version"] = 8
    agents["projects"] = [{"name": "app", "folder": "/work/app", "light": None, "colour": None}]
    for agent in agents["agents"]:
        agent["project"] = "app" if agent.pop("dir") else None
        agent.setdefault("session", None)
    told, slow = [], [SLOW]
    with Drive(akai=True, files={"agents.json": agents}, size=(160, 45)) as d:
        pipe = d.run.dir / "bots.pipe"
        os.mkfifo(pipe)

        def orca():  # opened for writing: a question reads; it gets its answer SLOW seconds later
            while not done.is_set():
                try:
                    end = os.open(pipe, os.O_WRONLY | os.O_NONBLOCK)
                except OSError:
                    time.sleep(0.02)
                    continue
                asked = sum(LIST in line for line in d.recorded("tools.log"))
                done.wait(slow[0])
                now = sum(LIST in line for line in d.recorded("tools.log"))
                told.append((asked, now))
                os.set_blocking(end, True)
                try:
                    os.write(end, json.dumps(bots).encode())
                except BrokenPipeError:
                    pass
                os.close(end)
                time.sleep(0.1)

        done = threading.Event()
        d.wait("RUNNING", 20)
        place = plain.program(d)
        plain.answer(d, place, "file:bots.pipe", ps)
        threading.Thread(target=orca, daemon=True).start()
        try:
            d.type("3")
            plain.follows(d, "bug", "Bug investigation", "WORKING")
            count = len(told)
            while len(told) == count:  # the next question has just begun
                time.sleep(0.02)
            ps["result"]["worktrees"][0]["agents"][0]["state"] = "waiting"
            bots["result"]["bots"][1]["name"] = ps["result"]["worktrees"][2]["bot"] = "Bug hunter"
            plain.answer(d, place, "file:bots.pipe", ps)
            start = time.monotonic()
            plain.follows(d, "own", "NEEDS INPUT")
            took = time.monotonic() - start
            assert took < 7, took
            print(f"ok: the terminal agent followed after {took:.1f} s")
            plain.follows(d, "bug", "Bug hunter", "WORKING")
            assert all(now == asked for asked, now in told), told
            print(f"ok: {len(told)} questions, never two at once")
            # The pipe serves one reader: the menu asks between two of the refresh's questions.
            slow[0] = 1.5
            for stop in (True, False):
                d.pick("Add agent")
                d.wait("Agent name")
                d.type(*"two", "enter")
                d.wait("Where does this agent live?")
                d.pick("Orca bot (one of the bots", key="")
                mark, count = d.mark(), len(told)
                while len(told) < count + 2:
                    time.sleep(0.02)
                d.type("enter")
                d.wait("Asking Orca for its bots", since=mark)
                if stop:
                    d.type("esc")
                    deadline = time.monotonic() + 1
                    while any("Asking Orca" in line for line in d.screen()):
                        assert time.monotonic() < deadline, "\n".join(d.screen())
                        time.sleep(0.05)
                    print("ok: the wait can be stopped")
                else:
                    d.wait("Which Orca bot?", 12, since=mark)
                    d.wait("Bug hunter · claude", since=mark)
                    print("ok: Add agent lists the bots of a slow Orca")
        finally:
            done.set()


if __name__ == "__main__":
    commands()
    session()

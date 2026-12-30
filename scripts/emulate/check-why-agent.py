# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v9 ticket 106: the real binary's `doctor --all` names why each agent is missing or looks wrong.
Run: uv run scripts/emulate/check-why-agent.py (VIBECONSOLE_BINARY=… for the installed build)
     uv run scripts/emulate/check-why-agent.py --keep DIR   leaves the made-up home in DIR, with bin/vibeconsole
                                                            in it, to try the skill in a real agent

v9 ticket 192: then a real session on the same home: Enter on an agent in 3 Agents says the same cause and fix,
at once, also while Rex, herdr and T3 Code (scripts that sleep) don't answer, and it writes nothing.
v9 ticket 201: the agent's row says it too.
v9 ticket 193: with no agent at all, Orca's terminals and bots are listed too.

The home of check-needs-me.py, with more agents. No USB device, MIDI port, service, agent or Orca of yours is asked.
"""
from importlib import import_module
from pathlib import Path
import json
import os
import pty
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
from types import SimpleNamespace

import pyte

sys.path.insert(0, str(Path(__file__).resolve().parent))
from drive import Drive  # noqa: E402
from run import hide  # noqa: E402

day = import_module("check-needs-me")


def make(home):
    tool = day.make(home)
    for name in ("lsusb", "systemctl", "journalctl", "tmux"):  # no real controller, service or tmux is asked
        (home / "bin" / name).write_text("#!/bin/sh\nexit 1\n")
        (home / "bin" / name).chmod(0o755)
    tool.write_text(tool.read_text().replace("PATH=/usr/bin:/bin", f"PATH={home}/bin:/usr/bin:/bin"))
    ps = json.loads((home / "ps.json").read_text())

    def pane(kind, id):
        return {"agentType": kind, "orcaSessionId": id, "paneKey": f"t:{id}", "state": "working", "hasLivePty": True}

    ps["result"]["worktrees"][0]["agents"] += [pane("opencode", "2a"), pane("opencode", "2b"), pane("omp", "3a"),
                                               pane("codex", "4a") | {"state": "dreaming"}, pane("pi", "5a")]
    (home / "ps.json").write_text(json.dumps(ps))
    file = home / ".config/vibeconsole/agents.json"
    config = json.loads(file.read_text())
    config["projects"] = [{"name": "site", "folder": str(home), "light": None, "colour": None}]
    config["agents"] += [
        {"name": n, "launch": k, "window": n, "project": p, "octave": 1, "host": h, "session": s}
        for n, k, p, h, s in (("asleep", "gemini", None, "orca", None), ("away", "omp", "site", "orca", None),
                              ("many", "opencode", None, "orca", None), ("ended", "claude", None, "orca", "gone"),
                              ("mute", "codex", None, "orca", None), ("deleted", "claude", None, "orca-bot", "b-gone"))]
    file.write_text(json.dumps(config))
    return tool


class Session(Drive):
    """The session itself on the made-up home, without --emulated: its own scripts answer, nothing real."""
    def __init__(self, tool):
        self.size = (300, 60)
        master, end = pty.openpty()
        os.set_blocking(master, True)
        subprocess.run(["stty", "cols", "300", "rows", "60"], stdin=end, check=True)
        self.run = SimpleNamespace(master=master, data=b"")
        self.shown, self.fed = pyte.Screen(*self.size), 0
        self.stream = pyte.ByteStream(self.shown)
        self.process = subprocess.Popen(
            [*hide(), "--tmpfs", "/dev/snd", "--ro-bind", "/dev/null", "/dev/uinput", "--unshare-net", "--unshare-pid",
             "--proc", "/proc", "--die-with-parent", tool], stdin=end, stdout=end, stderr=end, start_new_session=True)
        os.close(end)
        threading.Thread(target=self.read, daemon=True).start()

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.process.kill()  # bwrap's own process namespace ends with it
        self.process.wait(10)

    def read(self):
        while True:
            try:
                self.run.data += os.read(self.run.master, 65536)
            except OSError:
                return

    def screen(self):  # only what is new: the whole output again would count in the times below
        data = self.run.data
        self.stream.feed(data[self.fed:])
        self.fed = len(data)
        return [row.rstrip() for row in self.shown.display]

    def see(self, *words, seconds=8):
        end = time.monotonic() + seconds
        while not all(word in (shown := "\n".join(self.screen())) for word in words):
            assert time.monotonic() < end, f"no {words}:\n{shown}"
            time.sleep(0.05)
        return shown

    def agents(self):
        """v9 ticket 200: 3 Agents opens at once, whatever Orca does."""
        start = time.monotonic()
        os.write(self.run.master, b"3")
        self.see("Add agent")
        took = time.monotonic() - start
        assert took < 1, took
        return took

    def row(self, name):
        """Its row in 3 Agents."""
        return next(" ".join(line.split()) for line in self.screen() if f" {name} · " in line)

    def menu(self, name):
        """Its menu, how long it took to open, and closed again."""
        self.pick(name, key="")
        start = time.monotonic()
        os.write(self.run.master, b"\r")
        shown = self.see("Go to it", "Choose session" if name in ("many", "ended", "away") else "Remove")
        took = time.monotonic() - start
        self.type("esc")
        self.see("Add agent")
        return shown, took


SILENT = {"tee": "t3-code", "rexy": "rex", "herd": "herdr"}  # T3 Code first: it is given up after 5 seconds


def lines(tool, *args):
    said = subprocess.run([*hide(), "--tmpfs", "/dev/snd", "--unshare-net", tool, "doctor", *args],
                          capture_output=True, text=True, timeout=60, check=True).stdout
    return said.splitlines()


def session(home, tool):
    # The finished agent's window is there, and nobody looked at it since.
    (home / "bin/tmux").write_text("#!/bin/sh\ncase $1 in list-windows) printf '@0\\tcl\\n';; list-panes) echo 0;; *) exit 1;; esac\n")
    said = lines(tool, "--all")
    for name in ("rex", "herdr-core", "t3"):
        (home / "bin" / name).write_text("#!/bin/sh\nexec sleep 60\n")
        (home / "bin" / name).chmod(0o755)
    (home / "run/herdr-core").mkdir()
    herdr = socket.socket(socket.AF_UNIX)  # its server runs, and tells nothing
    herdr.bind(str(home / "run/herdr-core/default.sock"))
    herdr.listen()
    file = home / ".config/vibeconsole/agents.json"
    config = json.loads(file.read_text())
    config["agents"] += [{"name": n, "launch": "claude", "window": n, "project": None, "octave": 1, "host": h, "session": None}
                         for n, h in (("rexy", "rex"), ("herd", "herdr"))]
    file.write_text(json.dumps(config))

    def kept():
        files = [*(home / ".config/vibeconsole").rglob("*"), *(home / "run/vibeconsole").glob("agent-*")]
        return {p: p.read_bytes() for p in files if p.is_file()}

    with Session(tool) as s:
        s.see("Release all", seconds=20)
        s.agents()
        slowest = 0
        for name, app in SILENT.items():
            shown, took = s.menu(name)
            assert f"not known yet: waiting for {app}; look again in a moment" in shown, shown
            slowest = max(slowest, took)
        s.see("deleted · Orca bot claude · — · GONE")
        time.sleep(9)
        before = kept()
        for name, app in SILENT.items():
            shown, took = s.menu(name)
            assert f"its app gave no answer: {app} · fix: open that app" in shown, shown
            slowest = max(slowest, took)
        print(f"ok: Rex, herdr and T3 Code silent: not known yet, then no answer; the slowest menu took {slowest:.2f} s")
        for name in ("own", "asleep", "away", "many", "ended", "night", "deleted", "mute", "cl"):
            line, = [line for line in said if line.startswith(f"Agent {name} (")]
            shown, took = s.menu(name)
            slowest = max(slowest, took)
            if " · fix: " not in line:
                assert "fix: " not in shown and "not known yet" not in shown, shown
                print(f"ok: {name}: nothing to fix, nothing said")
                continue
            head, fix = line.rsplit(" · fix: ", 1)
            told = f"{head.rsplit(' · ', 1)[1]} · fix: {fix}"
            assert told in shown, f"{told}\n{shown}"
            print("ok:", name, "·", told.replace(str(home), "~"))
        assert slowest < 1, slowest
        # v9 ticket 201: the row says the cause too, where the session knows it and the state doesn't say it.
        for name, state, cause in (("many", "STATUS UNKNOWN", "several sessions match"), ("away", "OTHER FOLDER", None),
                                   ("asleep", "NOT RUNNING", None), ("deleted", "GONE", None), ("night", "PAUSED", None),
                                   ("ended", "STATUS UNKNOWN", None), ("mute", "STATUS UNKNOWN", None), ("own", "WORKING", None)):
            row = s.row(name)
            assert state in row or name == "own", row
            assert f"{state} · ⚠ {cause}" in row if cause else "⚠" not in row.split(state)[-1], row
        print("ok: the rows say the cause as well:", s.row("many").strip("│ "))
        assert kept() == before and (home / "run/vibeconsole/agent-cl").read_text() == "finished\n"
        print("ok: looking wrote nothing, and the finished agent still says so")
    (home / ".config/orca/linux-orca-cli-shim/orca").write_text("#!/bin/sh\nexec sleep 60\n")
    (home / "bin/tmux").write_text("#!/bin/sh\nexec sleep 60\n")
    with Session(tool) as s:
        s.see("Release all", seconds=20)
        took = s.agents()
        s.see("checking Orca folders…", seconds=1)
        s.see("Orca folders weren't checked: Orca didn't answer (is it running?)")
        print(f"ok: 3 Agents opened in {took:.2f} s with an Orca that sleeps, and said so later")
        for name, app in (("own", "orca"), ("night", "orca-bot")):
            shown, took = s.menu(name)
            assert f"not known yet: waiting for {app}; look again in a moment" in shown and took < 1, (took, shown)
        shown, took = s.menu("cx")
        assert "cause unknown: tmux didn't answer" in shown and took < 1.5, (took, shown)
        time.sleep(8)
        for name in ("own", "night"):
            shown, took = s.menu(name)
            assert "its app gave no answer: Orca · fix: open that app" in shown and took < 1, (took, shown)
            assert "⚠ its app gave no answer" in s.row(name), s.row(name)
        print("ok: Orca silent: not known yet, then no answer, at once; a tmux that hangs is given up after a second")


def nobody(home):
    """v9 ticket 193: no agent at all: Orca's terminals and bots are listed all the same."""
    tool = make(home)
    file = home / ".config/vibeconsole/agents.json"
    file.write_text(json.dumps(json.loads(file.read_text()) | {"agents": []}))
    (home / "asked.log").unlink(missing_ok=True)

    def orca():
        return [line for line in lines(tool, "--all") if line.startswith("Orca ") or line.startswith("Orca:")]

    said = orca()
    for bot in ("Quiet one", "Bug investigation", "Site Architect", "Night watch"):
        line, = [line for line in said if line.startswith(f'Orca bot "{bot}": ')]
        assert line.endswith(f'· not in 3 Agents · fix: tell an agent "add the {bot} bot as an agent", or add it in 3 Agents'), line
    assert sum(line.startswith("Orca pi in /work/app: ") for line in said) == 1, said
    asked = sorted((home / "asked.log").read_text().splitlines())
    assert asked == ["bot list --json", "worktree ps --json"], asked
    print(f"ok: no agent: Orca's terminals and 4 bots are listed ({len(said)} lines), each list asked for once")
    shim = home / ".config/orca/linux-orca-cli-shim/orca"
    shim.write_text("#!/bin/sh\nexit 1\n")
    said = orca()
    assert said == ["Orca: its terminals and bots couldn't be listed: it gave no usable answer"], said
    print("ok:", said[0])
    shim.unlink()
    (home / "bin/orca").write_text(f"#!/bin/sh\ntouch {home}/screen-reader\n")  # GNOME's has the same name
    (home / "bin/orca").chmod(0o755)
    assert orca() == [] and not (home / "screen-reader").exists()
    print("ok: without Orca IDE no line, and the screen reader isn't started")


def main():
    if sys.argv[1:2] == ["--keep"]:
        print(make(Path(sys.argv[2]).resolve()))
        return
    with tempfile.TemporaryDirectory(prefix="vc-why-") as folder:
        home = Path(folder)
        tool = make(home)

        def check(said, **causes):
            for name, cause in causes.items():
                line, = [line for line in said if line.startswith(f"Agent {name} (")]
                assert cause in line, line
                print("ok:", line.replace(str(home), "~"))

        def files():
            return {p: p.read_bytes() for p in home.rglob("*") if p.is_file() and p.name != "asked.log"}

        before = files()
        said = lines(tool, "--all")
        check(said, own="nothing wrong found", asleep="· not running ·", away="· runs only in another folder",
              many="· several sessions match", night="· the bot is paused", deleted="· the bot is deleted",
              mute="· hooks missing")
        assert any(line.startswith("Orca pi in /work/app: WORKING · not in 3 Agents") for line in said), said
        assert files() == before, set(files()) ^ set(before)
        print("ok: a terminal no agent stands for is named, and nothing was written")
        copy = Path(folder) / "copy"  # the session's own, with the silent apps
        session(copy, make(copy))
        shutil.rmtree(copy)
        (home / "asked.log").unlink()
        assert not any(line.startswith("Agent own") for line in lines(tool)) and not (home / "asked.log").exists()
        print("ok: without --all Orca isn't asked")
        (home / ".config/orca/linux-orca-cli-shim/orca").write_text("#!/bin/sh\nexit 1\n")
        check(lines(tool, "--all"), own="its app gave no answer: Orca", night="its app gave no answer: Orca")
        nobody(Path(folder) / "nobody")


if __name__ == "__main__":
    main()

# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v9 ticket 105: agents added, renamed and removed by asking, with the real binary.
Run: uv run scripts/emulate/check-agent-change.py (VIBECONSOLE_BINARY=… for the installed build)

A session runs in drive.py's sandbox (--emulated: nothing reaches the desktop). `vibeconsole agent-add`
and its kin run beside it as processes of their own, in the same made-up home, where Orca is a script
that prints the replies of testdata/orca-bots.json. `--self` runs under a script called `claude` in a
terminal of its own: no real agent and no real Orca is started or read.
"""
from pathlib import Path
import json
import os
import pty
import shlex
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from drive import Drive  # noqa: E402
from run import BINARY  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]
TAKEN = "Took in a change to your agents: "  # 3 Agents reads the disk; this is the session itself
AGENTS = {"version": 3, "default_agent": "Claude Code", "agent_model": "", "agent_installer": "auto",
          "agent_dir": None, "agents": [{"name": "own", "launch": "claude", "window": "own", "dir": None, "octave": 1,
                                         "host": "tmux"}]}
BINARY = str(Path(BINARY).resolve())


class Home:
    def __init__(self, folder):
        self.dir = Path(folder)
        self.config = self.dir / ".config/vibeconsole"
        said = json.loads((ROOT / "testdata/orca-bots.json").read_text())
        said["ps"]["result"]["worktrees"][0]["agents"][0]["orcaSessionId"] = "s-own"
        shim = self.dir / ".config/orca/linux-orca-cli-shim/orca"
        shim.parent.mkdir(parents=True, exist_ok=True)
        for name in ("list", "ps"):
            (self.dir / f"{name}.json").write_text(json.dumps(said[name]))
        at = shlex.quote(str(self.dir))
        shim.write_text(f"""#!/bin/sh
case "$1 $2" in 'bot list') cat {at}/list.json;; 'worktree ps') cat {at}/ps.json;; *) exit 1;; esac
""")
        shim.chmod(0o755)
        self.env = {"PATH": "/usr/bin:/bin", "HOME": str(self.dir), "XDG_RUNTIME_DIR": str(self.dir / "run")}

    def run(self, *args, ok=True):
        done = subprocess.run([BINARY, *args], capture_output=True, text=True, timeout=20, env=self.env,
                              stdin=subprocess.DEVNULL)
        said = done.stdout + done.stderr
        assert (done.returncode == 0) == ok, (args, said)
        return said

    def in_claude(self, pane, *args):
        """The command as a tool call of an agent in an Orca terminal; an answer 'y' is never typed."""
        tool = self.dir / "claude"
        line = " ".join(map(shlex.quote, (BINARY, *args)))
        tool.write_text(f"#!/bin/sh\n{line} > {shlex.quote(str(self.dir / 'said'))} 2>&1 < /dev/null\nexit 0\n")
        tool.chmod(0o755)
        pid, fd = pty.fork()
        if pid == 0:
            os.execve(tool, ["claude"], self.env | {"ORCA_AGENT_PANE": pane})
        deadline = time.monotonic() + 20
        while os.waitpid(pid, os.WNOHANG)[0] == 0:
            assert time.monotonic() < deadline
            time.sleep(0.05)
        os.close(fd)
        return (self.dir / "said").read_text()

    def names(self):
        return [a["name"] for a in json.loads((self.config / "agents.json").read_text())["agents"]]

    def texts(self):
        return {p.name: p.read_text() for p in self.config.glob("*.json")}


def shows(d, *names, gone=(), seconds=10):
    deadline = time.monotonic() + seconds
    while True:
        text = "\n".join(d.screen())
        if all(n in text for n in names) and not any(n in text for n in gone):
            return print("ok: the running session shows", ", ".join(names))
        assert time.monotonic() < deadline, text
        time.sleep(0.2)


def main():
    with Drive(akai=True, files={"agents.json": AGENTS},
               size=(160, 45)) as d:
        d.wait("RUNNING", 20)
        home = Home(d.run.dir)
        d.type("3")
        shows(d, "own · ")
        before = home.texts()
        said = home.run("agent-add", "--bot", "Bug investigation")
        assert "Nothing saved yet" in said and home.texts() == before, said
        print("ok: without --save it only shows:", said.splitlines()[0])
        mark = d.mark()
        home.run("agent-add", "--save", "--bot", "Bug investigation")
        d.wait(TAKEN + "own, Bug-investigation.", since=mark)
        shows(d, "Bug-investigation")
        assert "PAUSED" not in "\n".join(d.screen())
        for args, why in ((("--bot", "Bug investigation"), "already agent Bug-investigation"),
                          (("--bot", "Nobody"), "Orca has no bot Nobody"),
                          (("--self",), "can't be told for certain")):
            before = home.texts()
            said = home.run("agent-add", "--save", *args, ok=False)
            assert why in said and home.texts() == before, said
            print("ok: refused:", why)
        mark = d.mark()
        said = home.in_claude("tab:leaf", "agent-add", "--save", "--self")
        d.wait(TAKEN + "own, Bug-investigation, app-claude.", since=mark)
        assert "this session in Orca, in project app (new): /work/app" in said and "Saved." in said, said
        shows(d, "app-claude", "Bug-investigation")
        assert "already agent app-claude" in home.in_claude("tab:leaf", "agent-add", "--self")
        assert "can't be told for certain" in home.in_claude("tab:elsewhere", "agent-add", "--self")
        print("ok: a session adds itself once, and one Orca doesn't show is refused")

        # With a menu open the session waits; what it saves itself stays, and so does the command's.
        d.pick("Add agent")
        d.wait("Agent name")
        home.run("agent-rename", "--save", "Bug-investigation", "bug")
        time.sleep(1)
        assert "Agent name" in "\n".join(d.screen())
        mark = d.mark()
        d.type("esc")
        d.wait(TAKEN + "own, bug, app-claude.", since=mark)
        shows(d, "bug · ", gone=("Bug-investigation",))
        d.type("3")
        d.pick("Add agent")
        d.wait("Agent name")
        mark = d.mark()
        d.type(*"mine", "enter")
        d.wait("Where does this agent live?", since=mark)
        d.pick("tmux (VibeConsole starts it")
        d.type(*"claude", "enter", *"mine", *["enter"] * 3)  # program, window, folder, octave
        deadline = time.monotonic() + 8
        while "mine" not in home.names():
            assert time.monotonic() < deadline, "\n".join(d.screen())
            time.sleep(0.2)
        assert home.names() == ["own", "bug", "app-claude", "mine"], home.names()
        print("ok: the session's own save keeps every change:", ", ".join(home.names()))
        mark = d.mark()
        home.run("agent-remove", "--save", "app-claude")
        d.wait(TAKEN + "own, bug, mine.", since=mark)
        shows(d, "mine", gone=("app-claude",))

        # A change by anyone else still waits for Reload.
        file, mark = home.config / "agents.json", d.mark()
        file.write_text(file.read_text().replace('"mine"', '"theirs"'))
        time.sleep(2)
        try:
            d.wait(TAKEN, 1, since=mark)
        except AssertionError:
            pass
        else:
            raise AssertionError("another program's change was taken in")
        print("ok: another program's change isn't taken in by itself")
        # A save that can't be written changes nothing.
        home.config.chmod(0o500)
        before = home.texts()
        said = home.run("agent-rename", "--save", "own", "other", ok=False)
        assert home.texts() == before, said
        home.config.chmod(0o700)
        print("ok: a failed save changes nothing:", said.strip().splitlines()[-1][:90])


if __name__ == "__main__":
    main()

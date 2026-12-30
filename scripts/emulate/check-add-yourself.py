# /// script
# requires-python = ">=3.12"
# ///
"""v9 ticket 191: "add yourself" in a real tmux, herdr-core and Rex, with the real binary.
v9 ticket 199: a tmux window that can rename itself is added with a warning.
Run: uv run scripts/emulate/check-add-yourself.py (VIBECONSOLE_BINARY=… for the installed build)

Each case has a made-up home with servers of its own, so the user's tmux, herdr and Rex are never asked.
The agent is a script called `claude` that reports itself idle, runs `vibeconsole agent-add --save --self`
and stays: no real agent is started. A program that isn't installed is skipped, and said so.
"""
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import json
import shutil
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from run import BINARY  # noqa: E402

BINARY = str(Path(BINARY).resolve())
CLAUDE = """#!/bin/sh
printf '\\033]7501;state=idle:app=standin\\033\\\\'
say() {{ echo '{{"hook_event_name":"'$1'","session_id":"s1","cwd":"{home}/work"}}' | {binary} agent-event claude; }}
say UserPromptSubmit
sleep 0.5
env -C / {binary} agent-add --save --self > {home}/said.tmp 2>&1 < /dev/null
say Stop
mv {home}/said.tmp {home}/said
sleep 60
"""
AGENTS = {"version": 3, "default_agent": "Claude Code", "agent_model": "", "agent_installer": "auto",
          "agent_dir": None, "agents": []}


class Home:
    def __init__(self, agents=()):
        self.dir = Path(tempfile.mkdtemp(prefix="vc191-"))
        self.work = self.dir / "work"
        self.config = self.dir / ".config/vibeconsole"
        for folder in (self.work, self.config, self.dir / "run", self.dir / "bin"):
            folder.mkdir(parents=True)
        (self.dir / "run").chmod(0o700)
        (self.config / "agents.json").write_text(json.dumps(AGENTS | {"agents": list(agents)}))
        self.claude = self.dir / "bin/claude"
        self.claude.write_text(CLAUDE.format(binary=BINARY, home=self.dir))
        self.claude.chmod(0o755)
        for name in ("herdr-core", "rex"):
            if found := shutil.which(name):
                (self.dir / "bin" / name).symlink_to(Path(found).resolve())
        self.env = {"PATH": f"{self.dir}/bin:/usr/bin:/bin", "HOME": str(self.dir), "SHELL": "/bin/sh",
                    "XDG_RUNTIME_DIR": str(self.dir / "run"), "TMUX_TMPDIR": str(self.dir / "run"),
                    "TERM": "xterm-256color", "LANG": "C.UTF-8"}

    def __enter__(self):
        return self

    def __exit__(self, *_):
        for stop in (("tmux", "kill-server"), ("herdr-core", "server", "stop"), ("rex", "server", "stop")):
            if shutil.which(stop[0], path=self.env["PATH"]):
                subprocess.run(stop, env=self.env, capture_output=True, timeout=20)
        shutil.rmtree(self.dir, ignore_errors=True)

    def run(self, *args):
        done = subprocess.run(args, env=self.env, cwd=self.work, capture_output=True, text=True, timeout=30,
                              stdin=subprocess.DEVNULL)
        assert done.returncode == 0, (args, done.stdout + done.stderr)
        return done.stdout

    def said(self):
        file, deadline = self.dir / "said", time.monotonic() + 25
        while not file.exists():
            assert time.monotonic() < deadline, "the agent never answered"
            time.sleep(0.05)
        text = file.read_text()
        file.unlink()
        return text

    def agents(self):
        return json.loads((self.config / "agents.json").read_text())["agents"]

    def added(self, case, host, window, name="work-claude", renames=(False, False)):
        said = self.said()
        assert "Saved." in said and f"this session in {host}, in project work (new): {self.work}" in said, said
        agent = self.agents()[-1]
        assert (agent["name"], agent["host"], agent["window"]) == (name, host, window), agent
        # Its row finds the same session running.
        row = [line for line in self.run(BINARY, "needs-me").splitlines() if name in line]
        # In tmux only its hooks tell: they report for the agent now, and no longer for a session.
        assert row and any(state in row[0] for state in ("FINISHED", "IDLE")[:1 if host == "tmux" else 2]), row
        assert host != "tmux" or not list(self.dir.rglob("session-s1")), "it is told twice"
        # v9 ticket 199: only a window that can rename itself.
        fixes = [fix in said for fix in ("name the window yourself", "turn allow-rename off")]
        assert fixes == list(renames) and (f"window {window}" in said) == any(renames), said
        return f"ok: {case}: added{' with the warning' if any(renames) else ''}; its row: {row[0].strip()}"

    def refused(self, case, why):
        said = self.said()
        assert why in said and "Saved." not in said and self.agents() == [], said
        return f"ok: {case}: refused: {said.strip()[:150]}"


def tmux(session, name, *command):
    return ("tmux", "new-session", "-d", "-s", session, "-n", name, *command)


def nested_tmux(h):
    """Named by its socket folder: a terminal that starts clean would open one on the user's own server."""
    return "env", f"TMUX_TMPDIR={h.env['TMUX_TMPDIR']}", *map(str, tmux("mine", "api", h.claude))


def herdr(*command, name=None):
    named = ("--name", name) if name else ()
    return ("herdr-core", "run", "--json", "--bg", "--no-parent", *named, "--", *command)


def in_vibe():
    with Home() as h:
        h.run(*tmux("vibe", "api", h.claude))
        first = h.added("a window of vibe", "tmux", "api")
        h.run("tmux", "respawn-window", "-k", "-t", "=vibe:=api", str(h.claude))
        assert "already agent work-claude" in h.said()
        return first + "; again: already an agent"


def in_vibe_of_another():
    """tmux hands the first agent's name to every window opened in its session later."""
    first = {"name": "first", "launch": "claude", "window": "first", "dir": None, "octave": 2, "host": "tmux"}
    with Home([first]) as h:
        h.run(*tmux("vibe", "first", "-e", "VIBECONSOLE_AGENT=first", "sleep", "60"))
        h.run("tmux", "new-window", "-d", "-t", "=vibe:", "-n", "api", str(h.claude))
        said = h.added("a window opened by hand beside an agent", "tmux", "api")
        assert any("first" in line and "NOT RUNNING" in line for line in h.run(BINARY, "needs-me").splitlines())
        return said


def in_unnamed_window():
    """A shell's window, as tmux makes one without a name: tmux calls it after the program in front."""
    with Home() as h:
        h.run(*tmux("vibe", "first", "sleep", "60"))
        h.run("tmux", "new-window", "-d", "-t", "=vibe:", str(h.claude))
        window = h.run("tmux", "display-message", "-p", "-t", "=vibe:1", "#{window_name}").strip()
        return h.added("a window without a name", "tmux", window, renames=(True, False))


def in_renamable_window():
    with Home() as h:
        h.run(*tmux("vibe", "first", "sleep", "60"))
        h.run("tmux", "set-option", "-g", "allow-rename", "on")
        h.run("tmux", "new-window", "-d", "-t", "=vibe:", "-n", "api", str(h.claude))
        return h.added("a window its program can rename", "tmux", "api", renames=(False, True))


def in_other_tmux():
    with Home() as h:
        h.run(*tmux("mine", "api", h.claude))
        return h.refused("another tmux session", "only its own session vibe")


def in_split():
    with Home() as h:
        h.run(*tmux("vibe", "api", "sleep", "60"))
        h.run("tmux", "split-window", "-d", "-t", "=vibe:=api", str(h.claude))
        return h.refused("a split window", "is split")


def in_herdr():
    with Home() as h:
        h.run(*herdr(h.claude, name="api"))
        return h.added("a named terminal in herdr", "herdr", "api")


def in_unnamed_herdr():
    with Home() as h:
        h.run(*herdr(h.claude))
        return h.refused("an unnamed terminal in herdr", "no name in herdr")


def in_tmux_in_herdr():
    with Home() as h:
        h.run(*herdr(*nested_tmux(h), name="api"))
        return h.refused("a tmux started in herdr", "only its own session vibe")


def rex(h, *mark):
    h.run("rex", "new", "--json", "--cwd", str(h.work), "vibe-api", "--", "env", *mark, str(h.claude))


def in_rex():
    with Home() as h:
        rex(h, "VIBECONSOLE_REX=api", "VIBECONSOLE_AGENT=old-name")
        return h.added("a marked session in Rex", "rex", "api", "old-name")


def in_unmarked_rex():
    with Home() as h:
        rex(h)
        return h.refused("a session VibeConsole didn't start in Rex", "it didn't start this")


def in_tmux_in_rex():
    with Home() as h:
        line = " ".join(nested_tmux(h))
        h.run("rex", "new", "--json", "vibe-api", "--", "env", "VIBECONSOLE_REX=api", "/bin/sh", "-c",
              f"{line}; sleep 60")
        return h.refused("a tmux started in Rex", "only its own session vibe")


def main():
    cases = {"tmux": [in_vibe, in_vibe_of_another, in_unnamed_window, in_renamable_window, in_other_tmux, in_split], "herdr-core": [in_herdr, in_unnamed_herdr, in_tmux_in_herdr],
             "rex": [in_rex, in_unmarked_rex, in_tmux_in_rex]}
    there = {name: shutil.which(name) for name in cases}
    with ThreadPoolExecutor(3) as pool:
        for said in pool.map(lambda case: case(), [c for name in cases if there[name] for c in cases[name]]):
            print(said)
    for name in (name for name in cases if not there[name]):
        print(f"not checked: {name} isn't installed")


if __name__ == "__main__":
    main()

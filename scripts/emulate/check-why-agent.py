# /// script
# requires-python = ">=3.12"
# ///
"""v9 ticket 106: the real binary's `doctor --all` names why each agent is missing or looks wrong.
Run: python3 scripts/emulate/check-why-agent.py (VIBECONSOLE_BINARY=… for the installed build)
     python3 scripts/emulate/check-why-agent.py --keep DIR   leaves the made-up home in DIR, with bin/vibeconsole
                                                            in it, to try the skill in a real agent

The home of check-needs-me.py, with more agents. No USB device, MIDI port, service, agent or Orca of yours is asked.
"""
from importlib import import_module
from pathlib import Path
import json
import os
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parent))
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


def main():
    if sys.argv[1:2] == ["--keep"]:
        print(make(Path(sys.argv[2]).resolve()))
        return
    with tempfile.TemporaryDirectory(prefix="vc-why-") as folder:
        home = Path(folder)
        tool = make(home)

        def lines(*args):
            said = subprocess.run([*hide(), "--tmpfs", "/dev/snd", "--unshare-net", tool, "doctor", *args],
                                  capture_output=True, text=True, timeout=60, check=True).stdout
            return said.splitlines()

        def check(said, **causes):
            for name, cause in causes.items():
                line, = [line for line in said if line.startswith(f"Agent {name} (")]
                assert cause in line, line
                print("ok:", line.replace(str(home), "~"))

        def files():
            return {p: p.read_bytes() for p in home.rglob("*") if p.is_file() and p.name != "asked.log"}

        before = files()
        said = lines("--all")
        check(said, own="nothing wrong found", asleep="· not running ·", away="· runs only in another folder",
              many="· several sessions match", night="· the bot is paused", deleted="· the bot is deleted",
              mute="· hooks missing")
        assert any(line.startswith("Orca pi in /work/app: WORKING · not in 3 Agents") for line in said), said
        assert files() == before, set(files()) ^ set(before)
        print("ok: a terminal no agent stands for is named, and nothing was written")
        (home / "asked.log").unlink()
        assert not any(line.startswith("Agent own") for line in lines()) and not (home / "asked.log").exists()
        print("ok: without --all Orca isn't asked")
        (home / ".config/orca/linux-orca-cli-shim/orca").write_text("#!/bin/sh\nexit 1\n")
        check(lines("--all"), own="its app gave no answer: Orca", night="its app gave no answer: Orca")


if __name__ == "__main__":
    main()

# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v7.9 ticket 319: the real binary's Live says when Codex's status hooks are missing.
Run: uv run scripts/emulate/check-codex-hooks-note.py (VIBECONSOLE_BINARY=… for the installed build)

Checks, in drive.py's sandbox (--emulated, bwrap; no emulator started, nothing sent, no Codex run):
an app-server agent with no ~/.codex/hooks.json in the emulated home shows, under Live's agents,
that turns typed in Codex's terminal aren't seen; after Agents › Codex › Install (merge, with
backup) writes the hooks there, Live says they're unavailable until Codex reports (ticket 322:
Codex runs them only once trusted); after a report from Codex (written as `agent-event codex`
would, in the emulated state folder), no note.
"""
from pathlib import Path
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from drive import Drive  # noqa: E402

NOTE = "cx-319: turns typed in Codex's terminal aren't seen"
AGENTS = {"version": 3, "default_agent": "Codex", "agent_model": "", "agent_installer": "auto",
          "agent_dir": "/usr", "agents": [{"name": "cx-319", "launch": "codex", "window": "cx-319",
                                           "dir": "/usr", "octave": 1, "host": "app-server"}]}


def flat(d):
    return " ".join(" ".join(d.screen()).split())


def main():
    with Drive(files={"agents.json": AGENTS}, size=(220, 40)) as d:
        d.wait("1 Live", 15)
        d.wait(NOTE, 10)
        assert NOTE in flat(d), f"no note with hooks missing:\n{chr(10).join(d.screen())}"
        assert "Agents → Status hooks installs them" in flat(d), flat(d)
        print("ok: hooks missing: Live says turns typed in Codex's terminal aren't seen")
        d.type("3")
        d.pick("Codex · CLI")
        d.pick("Install (merge, with backup)")
        time.sleep(1)
        hooks = d.run.dir / ".codex/hooks.json"
        assert hooks.is_file(), f"not installed:\n{chr(10).join(d.screen())}"
        d.type("esc", "1")
        waiting = "cx-319: turns typed in Codex's terminal: unavailable until Codex reports"
        d.wait(waiting, 10)
        assert NOTE not in flat(d), f"still not seen:\n{chr(10).join(d.screen())}"
        print(f"ok: hooks installed ({hooks.name} in the emulated home), no report: unavailable until Codex reports")
        report = d.run.dir / "run/vibeconsole/report-codex"
        report.parent.mkdir(parents=True, exist_ok=True)
        report.write_text("finished\n")
        time.sleep(2)  # a refresh or two
        assert "1 Live" in flat(d) and "Codex's terminal" not in flat(d), \
            f"note still shown:\n{chr(10).join(d.screen())}"
        print("ok: a report from Codex newer than the hooks: no note")


if __name__ == "__main__":
    main()

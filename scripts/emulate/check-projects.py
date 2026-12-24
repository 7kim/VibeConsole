# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v9 ticket 17: Start my project on the real binary, from an Akai pad.
Run: uv run scripts/emulate/check-projects.py (VIBECONSOLE_BINARY=… for the installed build)

In drive.py's sandbox (--emulated, bwrap; Orca is recorded, never run). One pad starts a project:
Orca is asked if it runs, then for the project's workspace, then for its agent; the project is on the status line and in 3 Agents › Projects. When Orca doesn't know the
folder, the notice says which step failed.
"""
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from akai import load_programs  # noqa: E402
from drive import Drive  # noqa: E402

RAM = load_programs()[1]  # Program 1, as check-agent-state.py
ROOT = Path(__file__).resolve().parents[2]
PAD = {"context": 0, "label": "Bank A Pad 1", "input": "pad", "message": "note", "channel": RAM[0x10] + 1,
       "id": RAM[0x24], "direction": 0, "behavior": "trigger", "keys": None, "octave": None, "tempo": None,
       "arp": None, "action": "project:site", "risky": False, "status": False}


def main():
    defaults = {name: json.loads((ROOT / f"core/defaults/{name}.json").read_text()) for name in ("mappings", "agents")}
    # A Git folder that is there in the sandbox: this repo's own, only looked at.
    site = {"name": "site", "folder": str(ROOT), "light": None, "colour": "#ff0000"}
    orc = {"name": "orc", "launch": "claude", "window": "orc", "project": "site", "octave": 2, "host": "orca",
           "session": None}
    mappings = {"version": 11, "vars": [], "mappings": [PAD], "profiles": [], "lock": None, "favourites": [],
                "sequences": [], "step_sequences": []}
    agents = defaults["agents"] | {"projects": [site], "agents": [orc]}
    with Drive(akai=True, files={"mappings.json": mappings, "agents.json": agents}, size=(180, 45)) as d:
        d.wait("RUNNING", 20)
        d.wait("Project site")
        print("ok: the only project is on the status line")
        ask = next(c for c in map(json.loads, d.recorded("tools.log")) if c[-3:] == ["worktree", "ps", "--json"])
        program = ask[ask.index("worktree") - 1]
        status = [program, "status", "--json"]
        activate = [program, "worktree", "activate", "--worktree", f"path:{ROOT}", "--json"]
        # The agent runs there already, so nothing is started.
        runs = {"ok": True, "result": {"terminals": [
            {"handle": "term_9", "worktreePath": str(ROOT), "agentIdentity": "claude"}]}}
        up = {"ok": True, "result": {"runtime": {"reachable": True}}}
        gone = {"ok": False, "error": {"code": "selector_not_found", "message": "no such workspace"}}
        for reply, says in [(gone, "start site: Orca workspace:"), ({"ok": True, "result": {}}, "Project site: Orca workspace open; orc ")]:
            answers = {json.dumps(status): up, json.dumps(activate): reply,
                       json.dumps([program, "terminal", "list", "--json"]): runs}
            (d.run.dir / "answers.tsv").write_text("".join(f"{k}\t{json.dumps(v)}\n" for k, v in answers.items()))
            before, mark = len(d.recorded("tools.log")), d.mark()
            d.akai.pad(1)
            try:
                d.wait(says, 10, since=mark)
            except AssertionError:
                ran = [line for line in d.recorded("tools.log")[before:] if program in line]
                print("\n".join([*ran, *d.screen()]))
                raise
            ran = [c for c in map(json.loads, d.recorded("tools.log")[before:]) if c in (status, activate)]
            assert ran == [status, activate], ran
            print(f"ok: {says}")
        d.type("3")
        d.pick("Projects (1)")
        d.wait("site")
        print("ok: 3 Agents lists it")


if __name__ == "__main__":
    main()

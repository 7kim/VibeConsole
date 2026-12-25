# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v9 ticket 17: Start my project on the real binary, from an Akai pad.
Run: uv run scripts/emulate/check-projects.py (VIBECONSOLE_BINARY=… for the installed build)

In drive.py's sandbox (--emulated, bwrap; Orca is recorded, never run). One pad starts a project:
Orca is asked if it runs, then for the project's workspace, then for its agent; the project is on the status line and in 3 Agents › Projects. When Orca doesn't know the
folder, the notice says which step failed.
v9 ticket 158: another pad sends a prompt to the project, which has two tmux agents (recorded, never
run). An agent sent one gets no second until its own newer report, is free at once when the send
failed, and is asked about after 30 seconds without a report.
"""
import json
import os
from pathlib import Path
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from akai import load_programs  # noqa: E402
from drive import Drive  # noqa: E402

RAM = load_programs()[1]  # Program 1, as check-agent-state.py
ROOT = Path(__file__).resolve().parents[2]
PAD = {"context": 0, "label": "Bank A Pad 1", "input": "pad", "message": "note", "channel": RAM[0x10] + 1,
       "id": RAM[0x24], "direction": 0, "behavior": "trigger", "keys": None, "octave": None, "tempo": None,
       "arp": None, "action": "project:site", "risky": False, "status": False}


def waits_for_reports(defaults, site):
    """v9 ticket 158, about 45 s: 30 of them are the longest wait itself."""
    pad = PAD | {"action": "prompt:hello:@project:enter"}
    mappings = {"version": 11, "vars": [], "mappings": [pad], "profiles": [], "lock": None, "favourites": [],
                "sequences": [], "step_sequences": []}
    names = {"tea": "@3", "tee": "@4"}  # their windows
    agents = [{"name": name, "launch": "claude", "window": name, "project": "site", "octave": 2, "host": "tmux",
               "session": None} for name in names]
    files = {"mappings.json": mappings, "agents.json": defaults["agents"] | {"projects": [site], "agents": agents}}
    with Drive(akai=True, files=files, size=(180, 45)) as d:
        d.wait("RUNNING", 20)
        prompt = d.run.dir / ".config/vibeconsole/prompts/hello"
        prompt.parent.mkdir(exist_ok=True)
        prompt.write_text("Say hello\n")
        # An answer is one line, so tmux lists tea only: tee is started for each send (4 s).
        panes = ["tmux", "list-panes", "-t", "@3", "-F"]
        lines = [(["tmux", "list-windows", "-t", "=vibe", "-F", "#{window_id}\t#{window_name}"], "@3\ttea"),
                 ([*panes, "#{pane_id}"], "%5"), ([*panes, "#{pane_dead}"], "0"),
                 (["tmux", "new-window", "-t", "=vibe:", "-P", "-F", "#{window_id}", "-n", "tee", "-c", str(ROOT), "-e",
                   "VIBECONSOLE_AGENT=tee", "claude"], "@4")]
        (d.run.dir / "answers.tsv").write_text("".join(f"{json.dumps(c)}\t{out}\n" for c, out in lines))
        reports = d.run.dir / "run/vibeconsole"
        reports.mkdir(parents=True, exist_ok=True)

        def says(name, state, ago=0):
            staged = reports / f"staged-{name}"
            staged.write_text(state + "\n")
            os.utime(staged, (time.time() - ago,) * 2)
            staged.rename(reports / f"agent-{name}")
            time.sleep(1.2)  # two status refreshes

        def went():
            calls = [c for c in map(json.loads, d.recorded("tools.log")) if c[:2] == ["tmux", "paste-buffer"]]
            return [name for c in calls for name, window in names.items() if window in c]

        def press(says_then, now_went):
            mark = d.mark()
            d.akai.pad(1)
            d.wait(says_then, 12, since=mark)
            assert went() == now_went, (went(), d.screen())

        for name in names:
            says(name, "idle", 60)
        prompt.rename(prompt.with_name("away"))
        press("Action failed", [])
        prompt.with_name("away").rename(prompt)
        press("sent to tea", ["tea"])
        began = time.monotonic()
        print("ok: a send that failed left tea free for the next press")
        press("sent to tee", ["tea", "tee"])
        press("tea: just got a prompt", ["tea", "tee"])
        says("tee", "idle", 60)
        d.akai.pad(1)  # the same notice again: nothing new is drawn
        time.sleep(1)
        assert went() == ["tea", "tee"], (went(), d.screen())
        print("ok: both were sent one: a third press is refused, after an older report too")
        says("tee", "finished")
        press("sent to tee", ["tea", "tee", "tee"])
        print("ok: tee's newer report says finished: it gets the next one")
        time.sleep(max(0, began + 31 - time.monotonic()))
        press("send it to which?", ["tea", "tee", "tee"])
        shown = "\n".join(d.screen())
        assert "tea: no report since its prompt under a minute ago" in shown, shown
        d.pick("tea")
        d.wait("sent to tea", 8)
        assert went() == ["tea", "tee", "tee", "tea"], went()
        d.akai.pad(1)
        time.sleep(1)
        assert went() == ["tea", "tee", "tee", "tea"], (went(), d.screen())
        print("ok: 30 s without a report: tea is asked about, never picked; the pick by hand counts as a send")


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
    waits_for_reports(defaults, site)


if __name__ == "__main__":
    main()

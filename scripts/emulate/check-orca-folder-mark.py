# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v7.9 tickets 126 and 194: the real binary marks an Orca agent whose folder Orca refuses.
Run: uv run scripts/emulate/check-orca-folder-mark.py (VIBECONSOLE_BINARY=… for the installed build)

Checks, in drive.py's sandbox (--emulated, bwrap; Orca is never run: the recorder answers
`orca worktree show` from the run's answers.tsv). Two Orca agents: docs on /srv/Documents (Orca:
selector_not_found) and proj on /srv/proj (Orca: ok). 3 Agents shows "⚠ folder isn't an Orca
workspace" on docs only, and Orca is asked once per folder. With docs moved to /srv/work (Orca: ok)
the mark goes. With no answer at all, no agent is marked and the list says the folders weren't
checked.
"""
from pathlib import Path
import json
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from drive import Drive  # noqa: E402

MARK = "⚠ folder isn't an Orca workspace"
REFUSED = '{"ok":false,"error":{"code":"selector_not_found","message":"selector_not_found"}}'
OK = '{"ok":true,"result":{}}'


def agents(docs):
    return {"version": 3, "default_agent": "Claude Code", "agent_model": "", "agent_installer": "auto",
            "agent_dir": None,
            "agents": [{"name": "docs", "launch": "claude", "window": "docs", "dir": docs, "octave": 1, "host": "orca"},
                       {"name": "proj", "launch": "claude", "window": "proj", "dir": "/srv/proj", "octave": 2,
                        "host": "orca"}]}


def row(d, name):
    return next((" ".join(l.split()) for l in d.screen() if f"{name} · Orca claude" in l), "")


def orca(d):
    deadline = time.monotonic() + 10
    while True:
        calls = [json.loads(l) for l in d.recorded("tools.log") if '"worktree"' in l]
        if calls:
            return calls[0][3]
        assert time.monotonic() < deadline, d.recorded("tools.log")
        time.sleep(0.2)


def show(program, folder):
    return json.dumps(["timeout", "--signal=KILL", "3", program, "worktree", "show", "--worktree", f"path:{folder}",
                       "--json"])


def main():
    with Drive(akai=True, files={"agents.json": agents("/srv/Documents")}, size=(160, 40)) as d:
        d.wait("RUNNING", 20)
        program = orca(d)
        answers = {show(program, "/srv/Documents"): REFUSED, show(program, "/srv/proj"): OK,
                   show(program, "/srv/work"): OK}
        (d.run.dir / "answers.tsv").write_text("".join(f"{k}\t{v}\n" for k, v in answers.items()))
        d.type("3")
        d.wait(MARK, 8)
        time.sleep(1)
        docs, proj = row(d, "docs"), row(d, "proj")
        assert MARK in docs and MARK not in proj, (docs, proj)
        print("ok:", docs, "|", proj)
        asked = [l for l in d.recorded("tools.log") if '"show"' in l]
        assert sorted(asked) == sorted(set(asked)), asked
        print(f"ok: Orca asked {len(asked)} times, once per folder")
        config = d.run.dir / ".config/vibeconsole/agents.json"
        config.write_text(json.dumps(agents("/srv/work")))
        deadline = time.monotonic() + 10
        while MARK in " ".join(d.screen()) or "/srv/work" not in row(d, "docs"):
            assert time.monotonic() < deadline, "\n".join(d.screen())
            time.sleep(0.2)
        print("ok: docs moved to /srv/work (a workspace):", row(d, "docs"))
    with Drive(akai=True, files={"agents.json": agents("/srv/Documents")}, size=(160, 40)) as d:
        d.wait("RUNNING", 20)
        d.type("3")
        d.wait("Orca folders weren't checked", 8)
        assert MARK not in " ".join(d.screen()), "\n".join(d.screen())
        note = next(" ".join(l.split()) for l in d.screen() if "weren't checked" in l)
        print("ok: Orca not answering: no mark,", note)


if __name__ == "__main__":
    main()

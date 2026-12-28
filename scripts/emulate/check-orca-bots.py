# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v9 ticket 103: the real binary has Orca's bots as agents.
Run: uv run scripts/emulate/check-orca-bots.py [bot-list.json worktree-ps.json]
(VIBECONSOLE_BINARY=… for the installed build; with two files, replies saved from your own Orca)

Checks, in drive.py's sandbox (--emulated, bwrap; Orca is never run: the recorder gives the replies of
testdata/orca-bots.json). 3 Agents › Add agent › Orca bot lists the bots by name; the second one is
picked and saved by its ID with no folder asked. Its row shows Orca's name and state; then it is
renamed, paused and deleted in Orca, and the row follows. The terminal agent beside it stays WORKING.
"""
from pathlib import Path
import json
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from drive import Drive  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]
AGENTS = {"version": 3, "default_agent": "Claude Code", "agent_model": "", "agent_installer": "auto", "agent_dir": None,
          "agents": [{"name": "own", "launch": "claude", "window": "own", "dir": "/work/app", "octave": 1,
                      "host": "orca"}]}


def program(d):
    deadline = time.monotonic() + 10
    while True:
        calls = [json.loads(line) for line in d.recorded("tools.log") if '"worktree"' in line]
        if calls:
            return calls[0][3]
        assert time.monotonic() < deadline, d.recorded("tools.log")
        time.sleep(0.2)


def answer(d, orca, bots, ps):
    lines = []
    # The list of bots; what they do, for the status refresh and the menus. `bots` may name a file.
    bots = bots if isinstance(bots, str) else json.dumps(bots)
    for limit, args, reply in (("10", ["bot", "list"], bots), ("2", ["worktree", "ps"], json.dumps(ps)),
                               ("10", ["worktree", "ps"], json.dumps(ps))):
        call = ["timeout", "--kill-after=1", limit, orca, *args, "--json"]
        lines.append(f"{json.dumps(call)}\t{reply}\n")
    (d.run.dir / "answers.tsv").write_text("".join(lines))


def row(d, name):
    return next((" ".join(line.split()) for line in d.screen() if f"{name} · Orca" in line), "")


def follows(d, name, *words):
    deadline = time.monotonic() + 15
    while not all(word in row(d, name) for word in words):
        assert time.monotonic() < deadline, (words, "\n".join(d.screen()))
        time.sleep(0.2)
    print("ok:", row(d, name))


def main():
    live = len(sys.argv) == 3
    if live:
        bots, ps = (json.loads(Path(p).read_text()) for p in sys.argv[1:])
    else:
        recorded = json.loads((ROOT / "testdata/orca-bots.json").read_text())
        bots, ps = recorded["list"], recorded["ps"]
    picked = bots["result"]["bots"][0 if live else 1]
    with Drive(akai=True, files={"agents.json": AGENTS}, size=(160, 45)) as d:
        d.wait("RUNNING", 20)
        orca = program(d)
        answer(d, orca, bots, ps)
        d.type("3")
        d.pick("Add agent")
        d.wait("Agent name")
        d.type(*"bug", "enter")
        d.wait("Where does this agent live?")
        d.pick("Orca bot")
        d.wait("Which Orca bot?")
        for bot in bots["result"]["bots"]:
            line = next(" ".join(x.split()) for x in d.screen() if f"{bot['name']} · " in x)
            print("ok: listed:", line)
        d.pick(picked["name"])
        d.wait("Status light octave")
        d.type("enter")
        deadline = time.monotonic() + 8
        config = d.run.dir / ".config/vibeconsole/agents.json"
        while len(json.loads(config.read_text())["agents"]) < 2:
            assert time.monotonic() < deadline, "\n".join(d.screen())
            time.sleep(0.2)
        saved = json.loads(config.read_text())["agents"][1]
        assert (saved["host"], saved["session"], saved["project"]) == ("orca-bot", picked["id"], None), saved
        print("ok: saved as", saved["host"], "by its ID, no folder")
        follows(d, "bug", picked["name"], "PAUSED" if picked["paused"] else "WORKING")
        if live:
            return
        follows(d, "own", "WORKING")
        home = next(w for w in ps["result"]["worktrees"] if w.get("bot") == picked["name"])
        picked["name"] = home["bot"] = "Bug hunter"
        home["agents"][0].update(state="done", updatedAt=int(time.time() * 1000))
        answer(d, orca, bots, ps)
        follows(d, "bug", "Bug hunter", "FINISHED")
        home["agents"][0]["updatedAt"] -= 86_400_000  # a day ago: read long since
        answer(d, orca, bots, ps)
        follows(d, "bug", "Bug hunter", "IDLE")
        picked["paused"] = True
        answer(d, orca, bots, ps)
        follows(d, "bug", "Bug hunter", "PAUSED")
        bots["result"]["bots"].remove(picked)
        answer(d, orca, bots, ps)
        follows(d, "bug", "GONE")
        follows(d, "own", "WORKING")
        sent = [line for line in d.recorded("tools.log") if '"send"' in line or '"launch"' in line]
        assert not sent, sent
        print("ok: nothing was sent to Orca or started in it")


if __name__ == "__main__":
    main()

# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v9 ticket 20: the real binary runs an agent in herdr-core.
Run: uv run scripts/emulate/check-herdr-agent.py (VIBECONSOLE_BINARY=… for the installed build)

Checks, in drive.py's sandbox (--emulated, bwrap; `herdr-core`, `herdr-app` and the terminal are
recorded, never run; the answers are the real 0.1.23's, from testdata/herdr-agent.json). A pad's prompt
starts the agent once, then goes to it; the shell herdr brings back after a crash gets none. 1 Live shows
each state the events give; Enter there shows its terminal in the app's window; a pad gives the window a
command. A jump pad starts it when it is stopped, and shows it (v9 ticket 182). 3 Agents reads its screen and
closes it.
"""
import json
from pathlib import Path
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from akai import load_programs  # noqa: E402
from drive import Drive  # noqa: E402
from run import hold_enter  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]
RAM = load_programs()[1]  # Program 1


def pad(k, action):
    return {"context": 0, "label": f"Bank A Pad {k + 1}", "input": "pad", "message": "note", "channel": RAM[0x10] + 1,
            "id": RAM[0x24 + 3 * k], "direction": 0, "behavior": "trigger", "keys": None, "octave": None, "tempo": None,
            "arp": None, "action": action, "risky": False, "status": False}


FILES = {"mappings.json": {"version": 11, "vars": [], "mappings": [pad(0, "prompt:hello:tee:enter"),
                                                                  pad(1, "herdr:sidebar"), pad(2, "herdr-focus:tee")],
                           "profiles": [], "lock": None, "favourites": [], "sequences": [], "step_sequences": []},
         "agents.json": {"version": 3, "default_agent": "Claude Code", "agent_model": "", "agent_installer": "auto",
                         "agent_dir": None, "agents": [{"name": "tee", "launch": "claude --model opus", "window": "tee",
                                                        "dir": "/usr", "octave": 1, "host": "herdr"}]}}
SAID = json.loads((ROOT / "testdata/herdr-agent.json").read_text())
HC, NONE = "herdr-core", {"terminals": []}
LABEL = [HC, "ls", "--json", "--label", "vibeconsole=tee"]
SEND = [HC, "send", "--json", "t9", "--", "Say hello"]
NEW = [HC, "run", "--json", "--bg", "--no-parent", "--label", "vibeconsole=tee", "--name", "tee", "--cwd", "/usr", "--",
       "env", "VIBECONSOLE_AGENT=tee", "VIBECONSOLE_HERDR=tee", "/bin/sh", "-c", "claude --model opus"]
READ = [HC, "read", "--json", "--lines", "500", "t9"]
KILL = [HC, "kill", "--json", "t9"]
FOCUS = ["herdr-app", "do", "agent.focus", "--terminal", "t9"]
KEEP = ["herdr-app", "do", "terminal.keep", "--terminal", "t9"]
SIDEBAR = ["herdr-app", "do", "layout.toggle", "--id", "sidebar"]


def main():
    with Drive(akai=True, files=FILES, size=(160, 40)) as d:
        check(d)


def check(d):
    prompts = d.run.dir / ".config/vibeconsole/prompts"
    prompts.mkdir(exist_ok=True)
    (prompts / "hello").write_text("Say hello\n")

    def answer(get, status=None):
        said = SAID[get] | ({"status": status, "status_ms": int(time.time() * 1000)} if status else {})
        listed = SAID["ls"] if get != "get_ended" else NONE
        lines = [(LABEL, listed), ([HC, "ls", "--json"], NONE), ([HC, "get", "--json", "t9"], said),
                 ([HC, "events", "--json"], {"channel": None, "seq": 1, "terminals": [said]}), (NEW, SAID["run"]),
                 (SEND, SAID["send"]), (READ, SAID["read"]), (KILL, SAID["kill"]), (FOCUS, {"ok": True}),
                 (KEEP, {"ok": True}), (SIDEBAR, {"ok": True})]
        (d.run.dir / "answers.tsv").write_text("".join(f"{json.dumps(c)}\t{json.dumps(s)}\n" for c, s in lines))

    def did(what):
        return [c for c in map(json.loads, d.recorded("tools.log")) if c == what]

    def press(k, says):
        mark = d.mark()
        d.akai.pad(k)
        d.wait(says, 12, since=mark)

    answer("get_restored")
    d.wait("RUNNING", 20)
    time.sleep(1)
    press(1, "claude --model opus ended at once")
    assert did(NEW) and not did(SEND), d.recorded("tools.log")
    print("ok: the shell herdr brought back got no prompt; the agent was started")
    answer("get_lost")
    press(1, "try again")
    assert len(did(NEW)) == 1 and not did(SEND), d.recorded("tools.log")
    print("ok: a lost agent got no prompt, and wasn't started beside itself")
    answer("get")
    press(1, "sent to tee in herdr")
    assert len(did(NEW)) == 1 and len(did(SEND)) == 1, d.recorded("tools.log")
    print("ok: a running agent got the prompt, and wasn't started again")
    answer("get_ended")
    started, shown = len(did(NEW)), len(did(FOCUS))
    mark = d.mark()
    d.akai.pad(3)
    deadline = time.monotonic() + 8
    while len(did(NEW)) == started:
        assert time.monotonic() < deadline, d.recorded("tools.log")
        time.sleep(0.05)
    answer("get")
    d.wait("Started tee; herdr's window shows tee", 12, since=mark)
    assert (len(did(NEW)), len(did(FOCUS))) == (started + 1, shown + 1), d.recorded("tools.log")
    print("ok: the jump pad started the stopped agent once, then showed it in herdr's window")
    press(2, "Show or hide the sidebar")
    assert len(did(SIDEBAR)) == 1
    print("ok: a pad gave herdr's window a command")
    d.type("1")
    for status, word in [({"state": "working", "msg": "Reading"}, "WORKING"),
                         ({"state": "blocked", "kind": "permission", "msg": "Apply 3 to add?"}, "DECISION"),
                         ({"state": "blocked", "kind": "question"}, "INPUT"), ({"state": "done"}, "FINISHED")]:
        answer("get", status)
        deadline = time.monotonic() + 12
        while not any("tee" in line and word in line for line in d.screen()):
            assert time.monotonic() < deadline, f"no {word}:\n" + "\n".join(d.screen())
            time.sleep(0.2)
        print("ok:", next(" ".join(line.split()) for line in d.screen() if "tee" in line and word in line))
    mark = d.mark()
    d.type("\r")
    d.pick("Go to it")  # v9 ticket 24: Enter offers what to do
    d.wait("window shows tee", 8, since=mark)
    assert (len(did(KEEP)), len(did(FOCUS))) == (3, 2), d.recorded("tools.log")  # the jump pad's too
    print("ok: Go to asked herdr's window for its terminal")
    d.type("3")
    d.pick("tee")
    d.pick("Read its screen")
    d.wait("stand-in ready", 8)
    print("ok: its screen is read")
    d.type("esc")
    d.pick("tee")
    d.pick("Close now")  # v9 ticket 173: as on 1 Live
    d.wait("Hold Enter")
    hold_enter(d.run.master, 0.5)
    time.sleep(0.5)
    assert not did(KILL), "closed before Enter was held one second"
    hold_enter(d.run.master)
    deadline = time.monotonic() + 8
    while len(did(KILL)) != 1:
        assert time.monotonic() < deadline, "\n".join(d.screen())
        time.sleep(0.1)
    print("ok: closed once Enter was held one second")


if __name__ == "__main__":
    main()

# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v9 ticket 22: the real binary runs an agent in Rex.
Run: uv run scripts/emulate/check-rex-agent.py (VIBECONSOLE_BINARY=… for the installed build)

Checks, in drive.py's sandbox (--emulated, bwrap; `rex` and the terminal are recorded, never run; the
answers are the real `rex` 1.0.1's, from testdata/rex-agent.json, with the id of a process that carries
the agent's mark). The agent is one with no hook of ours (`aider`, v9 ticket 25): it starts, and its
state comes from Rex. A pad's prompt starts the agent once, then goes to it; a terminal
that isn't the agent's gets no prompt (the shell of a restart: check-rex-real.py). 1 Live shows each state the event stream
gives; Enter there opens exactly its terminal with zrex. A second pad (v9 ticket 166) opens that terminal
too, once for two quick presses, and nothing when the program can't be read; one that isn't running
(v9 ticket 182) it starts once and then shows. 3 Agents reads its screen and closes it.
"""
import json
import os
from pathlib import Path
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from akai import load_programs  # noqa: E402
from drive import Drive  # noqa: E402
from run import hold_enter  # noqa: E402
from xbox import vibeconsoles  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]
RAM = load_programs()[1]  # Program 1
PAD = {"context": 0, "label": "Bank A Pad 1", "input": "pad", "message": "note", "channel": RAM[0x10] + 1,
       "id": RAM[0x24], "direction": 0, "behavior": "trigger", "keys": None, "octave": None, "tempo": None,
       "arp": None, "action": "prompt:hello:tee:enter", "risky": False, "status": False}
JUMP = {**PAD, "label": "Bank A Pad 2", "id": RAM[0x24 + 3], "action": "rex-attach:tee"}
FILES = {"mappings.json": {"version": 11, "vars": [], "mappings": [PAD, JUMP], "profiles": [], "lock": None,
                           "favourites": [], "sequences": [], "step_sequences": []},
         "agents.json": {"version": 3, "default_agent": "Claude Code", "agent_model": "", "agent_installer": "auto",
                         "agent_dir": None, "agents": [{"name": "tee", "launch": "aider --model opus", "window": "tee",
                                                        "dir": "/usr", "octave": 1, "host": "rex"}]}}
REX = json.loads((ROOT / "testdata/rex-agent.json").read_text())
SESSION = REX["ls"]["sessions"][0]["session_id"]
BLOCK = REX["blocks"]["blocks"][0]["block_id"]
OFF = "--autostart=false"
LS, EVENTS = ["rex", "ls", OFF, "--json"], ["rex", "events", OFF, "--all", "--json"]
SEND = ["rex", "send", OFF, "-b", BLOCK, "--", "\x1b[200~Say hello\x1b[201~\r"]
NEW = ["rex", "new", "--json", "--cwd", "/usr", "vibe-tee", "--", "env", "VIBECONSOLE_AGENT=tee", "VIBECONSOLE_REX=tee",
       "/bin/sh", "-c", "aider --model opus"]
ZREX = ["zrex", "-S", "local", "attach", SESSION, "--block", BLOCK]
CAPTURE = ["rex", "capture", OFF, "-b", BLOCK, "--trim", "--unwrap"]
KILL = ["rex", "kill", OFF, SESSION]


def call(method):
    return ["rex", "block", OFF, "call", "-b", BLOCK, method]


def record(state, **more):
    return {"id": "", "record": {"state": state, "app": "standin", **more,
                                 "updated_at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())}}


def calls(d):
    """Rust writes an escape as \\u{1b}, JSON doesn't."""
    return [json.loads(line.replace("\\u{1b}", "\\u001b")) for line in d.recorded("tools.log")]


def main():
    # The sandbox sees no mark on a process outside it, so the run itself is the marked one.
    os.environ["VIBECONSOLE_REX"] = "tee"
    with Drive(akai=True, files=FILES, size=(160, 40)) as d:
        check(d, next(int(pid) for pid, _, of in vibeconsoles() if of == str(d.run.dir)))


def check(d, pid):
    prompts = d.run.dir / ".config/vibeconsole/prompts"
    prompts.mkdir(exist_ok=True)
    (prompts / "hello").write_text("Say hello\n")
    ours = json.loads(json.dumps(REX["process"]))
    ours["child"]["pid"] = pid
    unread = json.loads(json.dumps(REX["process_restored"]))
    unread["child"]["pid"] = os.getpid()  # outside the sandbox: alive, but can't be read
    other = {**REX["process_restored"], "child": None}

    def answer(process, change=None):
        event = json.loads(json.dumps(next(e for e in REX["events"] if "program_status_changed" in json.dumps(e))))
        event["payload"]["event"]["payload"]["payload"] = change or record("idle")
        calls = [(LS, REX["ls"]), (["rex", "block", OFF, "ls", "-s", SESSION, "--json"], REX["blocks"]),
                 (call("process"), process), (call("modes"), REX["modes"]),
                 (call("program_status"), {"records": []}), (EVENTS, event), (NEW, REX["new"]),
                 (CAPTURE, REX["capture"])]
        lines = [f"{json.dumps(c)}\t{said if isinstance(said, str) and c != CAPTURE else json.dumps(said)}\n"
                 for c, said in calls]
        (d.run.dir / "answers.tsv").write_text("".join(lines))

    def did(what):
        return [c for c in calls(d) if c == what]

    def opened():
        return [c[-7:] for c in calls(d) if "attach" in c]

    answer(unread)
    d.wait("RUNNING", 20)
    time.sleep(1)
    answer(unread)
    mark = d.mark()
    d.akai.pad(2)
    d.wait("tee: the program in Rex's session", 8, since=mark)
    assert not opened() and not did(NEW), d.recorded("tools.log")
    print("ok: the jump pad opened nothing and started nothing, and said why")
    answer(other)
    mark = d.mark()
    for _ in range(3):
        d.akai.pad(2, hold=0.01)
    deadline = time.monotonic() + 8
    while not did(NEW):
        assert time.monotonic() < deadline, d.recorded("tools.log")
        time.sleep(0.05)
    answer(ours)
    d.wait("Started tee; Opened tee in a terminal", 12, since=mark)
    time.sleep(1.5)
    assert len(did(NEW)) == 1 and opened() == [ZREX], d.recorded("tools.log")
    print("ok: three quick presses of the jump pad started the stopped agent once, then opened it once")
    answer(ours)
    mark = d.mark()
    d.akai.pad(2, hold=0.01)
    d.akai.pad(2, hold=0.01)
    d.wait("Opened tee in a terminal", 8, since=mark)
    time.sleep(1.5)  # a second one would open by now
    assert opened() == [ZREX] * 2, opened()
    assert len(did(NEW)) == 1, d.recorded("tools.log")
    print("ok: two quick presses of the jump pad opened", " ".join(ZREX), "once")
    answer(unread)
    mark = d.mark()
    d.akai.pad(1)
    d.wait("can't be read", 8, since=mark)
    assert len(did(NEW)) == 1 and not did(SEND), d.recorded("tools.log")
    print("ok: a program that can't be read got no prompt, and nothing was started")
    answer(other)
    mark = d.mark()
    d.akai.pad(1)
    d.wait("aider --model opus ended at once", 12, since=mark)
    assert len(did(NEW)) == 2 and not did(SEND), d.recorded("tools.log")
    print("ok: a terminal that isn't the agent's got no prompt; the agent was started")
    answer(ours)
    mark = d.mark()
    d.akai.pad(1)
    d.wait("sent to tee in Rex", 8, since=mark)
    assert len(did(NEW)) == 2 and len(did(SEND)) == 1, d.recorded("tools.log")
    print("ok: a running agent got the prompt, and wasn't started again")
    d.type("1")
    for change, word in [(record("working", msg="Reading"), "WORKING"),
                         (record("blocked", kind="permission", msg="Apply 3 to add?"), "DECISION"),
                         (record("blocked", kind="question", msg="Which one?"), "INPUT"),
                         (record("done", msg="Said hello"), "FINISHED")]:
        answer(ours, change)
        deadline = time.monotonic() + 12
        while not any("tee" in line and word in line for line in d.screen()):
            assert time.monotonic() < deadline, f"no {word}:\n" + "\n".join(d.screen())
            time.sleep(0.2)
        print("ok:", next(" ".join(line.split()) for line in d.screen() if "tee" in line and word in line))
    mark = d.mark()
    d.type("\r")
    d.pick("Go to it")  # v9 ticket 24: Enter offers what to do
    d.wait("Opened tee in a terminal", 8, since=mark)
    assert opened() == [ZREX] * 3, opened()
    print("ok: opened", " ".join(ZREX))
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

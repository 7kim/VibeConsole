# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v9 ticket 21: the real binary runs an agent in T3 Code.
Run: uv run scripts/emulate/check-t3-agent.py (VIBECONSOLE_BINARY=… for the installed build)

Checks, in drive.py's sandbox (--emulated, bwrap; `t3` and `gio` are recorded, never run; the answers
are the real `t3` 0.1.17's, from testdata/t3-threads.json). A pad's prompt starts the agent's thread
once, in its folder; the next goes to that thread. 1 Live shows its working, permission, question and
finished states; Enter there asks for exactly its thread by link. 3 Agents reads its last reply.
A Codex that works for it in T3 Code (v9 ticket 163: the real hook, run under programs that only have the
names `t3` and `codex`) has no row of its own; one in a terminal in the same folder has.
Then Configure gives an Xbox button T3's unbound New chat: Esc at Review leaves T3's key file byte for
byte and saves nothing; saving writes the free key, with a backup, and the mapping.
"""
from datetime import UTC, datetime
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from akai import load_programs  # noqa: E402
from drive import Drive  # noqa: E402
from run import BINARY  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]
RAM = load_programs()[1]  # Program 1
PAD = {"context": 0, "label": "Bank A Pad 1", "input": "pad", "message": "note", "channel": RAM[0x10] + 1,
       "id": RAM[0x24], "direction": 0, "behavior": "trigger", "keys": None, "octave": None, "tempo": None,
       "arp": None, "action": "prompt:hello:tee:enter", "risky": False, "status": False}
FILES = {"mappings.json": {"version": 11, "vars": [], "mappings": [PAD], "profiles": [], "lock": None,
                           "favourites": [], "sequences": [], "step_sequences": []},
         "agents.json": {"version": 3, "default_agent": "Claude Code", "agent_model": "", "agent_installer": "auto",
                         "agent_dir": None, "agents": [{"name": "tee", "launch": "codex/gpt-5.5", "window": "tee",
                                                        "dir": "/srv/app", "octave": 1, "host": "t3-code"}]}}
T3 = json.loads((ROOT / "testdata/t3-threads.json").read_text())
LIGHTS = json.loads((ROOT / "core/defaults/lights.json").read_text())
LIGHTS["other"]["on"] = True  # a folder row for every session outside the list
FILES["lights.json"] = LIGHTS
THREAD = T3["start"]["threadId"]
START = ["t3", "thread", "start", "--json", "--provider", "codex", "--model", "gpt-5.5", "--", "/srv/app", "Say hello"]
SEND = ["t3", "thread", "send", "--json", "--", THREAD, "Say hello"]


def show(messages):
    return ["t3", "thread", "show", "--json", "--messages", messages, "--", THREAD]


def codex(d, session, server):
    """A program named codex, under one named `server`, whose hook says it asks something in /srv/app."""
    names = d.run.dir / "names"
    names.mkdir(exist_ok=True)
    for name in {server, "codex"}:
        if not (names / name).exists():
            shutil.copy(shutil.which("bash"), names / name)
    env = {k: v for k, v in os.environ.items() if not k.startswith(("VIBECONSOLE_", "TMUX", "ORCA_"))}
    env |= {"HOME": str(d.run.dir), "XDG_CONFIG_HOME": str(d.run.dir / ".config"),
            "XDG_RUNTIME_DIR": str(d.run.dir / "run")}
    hook = json.dumps({"session_id": session, "cwd": "/srv/app", "hook_event_name": "PermissionRequest"})
    inner = 'printf %s "$1" | "$2" agent-event codex && echo told; read -r end; true'
    outer = '"$1" -c "$2" codex "$3" "$4"; true'
    child = subprocess.Popen([names / server, "-c", outer, server, names / "codex", inner, hook, BINARY], env=env,
                             stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    assert child.stdout.readline() == "told\n"
    return child


def one_row(d):
    running = json.loads(json.dumps(T3["running"]))
    running["thread"]["providerInstanceId"] = "codex"

    def told_now():
        """T3 Code's thread as it is while its agent works: its last event is just now."""
        running["thread"]["updatedAt"] = datetime.now(UTC).isoformat(timespec="milliseconds").replace("+00:00", "Z")
        calls = [(START, T3["start"]), (show("0"), running)]
        (d.run.dir / "answers.tsv").write_text(
            "".join(f"{json.dumps(call)}\t{json.dumps(said)}\n" for call, said in calls))

    told_now()
    prompts = d.run.dir / ".config/vibeconsole/prompts"
    prompts.mkdir(exist_ok=True)
    (prompts / "hello").write_text("Say hello\n")
    d.wait("RUNNING", 20)
    time.sleep(1)
    d.akai.pad(1)
    d.wait("sent to tee in T3 Code · new thread started", 8)
    d.type("1")

    def rows(agent, outside):
        """`agent`: the word on tee's row; `outside`: whether the folder has a row that asks."""
        deadline = time.monotonic() + 14
        while True:
            lines = d.screen()
            if any("tee" in line and agent in line for line in lines) and outside == any(
                    "tee" not in line and "app" in line and "INPUT" in line for line in lines):
                return
            assert time.monotonic() < deadline, f"not {agent}, {outside}:\n" + "\n".join(lines)
            time.sleep(0.2)

    rows("WORKING", False)
    started = []
    try:
        started.append(codex(d, "in-terminal", "bash"))
        rows("WORKING", True)
        started.append(codex(d, "in-t3", "t3"))
        told_now()
        rows("WORKING", True)
        time.sleep(6)  # asked every 5 s
        print("ok: a Codex in a terminal in the agent's folder has its own row, also beside the agent's own")
        started[0].communicate("\n", timeout=10)
        rows("WORKING", False)
        for _ in range(20):  # it never shows, not even for a moment
            assert not any("tee" not in line and "app" in line and "INPUT" in line for line in d.screen())
            time.sleep(0.2)
        assert started[1].poll() is None
        print("ok: only the Codex under t3 left: one row, T3 Code's word")
    finally:
        for child in started:
            if child.poll() is None:
                child.communicate("\n", timeout=10)


def main():
    with Drive(akai=True, files=FILES, size=(160, 40)) as d:
        prompts = d.run.dir / ".config/vibeconsole/prompts"
        prompts.mkdir(exist_ok=True)
        (prompts / "hello").write_text("Say hello\n")

        def answer(thread):
            calls = [(START, T3["start"]), (SEND, T3["send"]), (show("0"), thread), (show("1"), thread)]
            text = "".join(f"{json.dumps(call)}\t{json.dumps(said)}\n" for call, said in calls)
            (d.run.dir / "answers.tsv").write_text(text)

        def calls(words):
            return [c for c in map(json.loads, d.recorded("tools.log")) if c[: len(words)] == words]

        d.wait("RUNNING", 20)
        time.sleep(1)
        answer(T3["running"])
        for says in ["new thread started", "turn started"]:
            mark = d.mark()
            d.akai.pad(1)
            d.wait(f"sent to tee in T3 Code · {says}", 8, since=mark)
            print(f"ok: {says}")
        assert calls(["t3", "thread", "start"]) == [START], calls(["t3"])
        assert calls(["t3", "thread", "send"]) == [SEND], calls(["t3"])
        asks = json.loads(json.dumps(T3["permission"]))
        asks["thread"]["pendingQuestionRequestIds"] = ["r1"]
        d.type("1")
        for thread, word in [(T3["running"], "WORKING"), (T3["permission"], "DECISION"), (asks, "INPUT"),
                             (T3["done"], "FINISHED")]:
            answer(thread)
            deadline = time.monotonic() + 14
            while not any("tee" in line and word in line for line in d.screen()):
                assert time.monotonic() < deadline, f"no {word}:\n" + "\n".join(d.screen())
                time.sleep(0.2)
            print("ok:", next(" ".join(line.split()) for line in d.screen() if "tee" in line and word in line))
        mark = d.mark()
        d.type("\r")
        d.pick("Go to it")  # v9 ticket 24: Enter offers what to do
        d.wait("Asked T3 Code to open tee's thread.", 8, since=mark)
        opened = [c for c in map(json.loads, d.recorded("tools.log")) if "open" in c]
        link = T3["done"]["thread"]["link"].replace("https://app.t3.codes/", "t3code://")
        assert opened and opened[-1][-1] == link, opened
        print("ok: opened", link)
        time.sleep(7)  # T3 still says completed: going to it keeps it cleared
        assert not any("tee" in line and "FINISHED" in line for line in d.screen()), "\n".join(d.screen())
        for state in d.run.dir.rglob("agent-tee"):
            state.unlink()  # as after a reboot, which clears the runtime folder
        time.sleep(7)
        assert not any("tee" in line and "FINISHED" in line for line in d.screen()), "\n".join(d.screen())
        print("ok: gone to, it stays cleared, also after a reboot")
        d.type("3")
        d.pick("tee")
        d.pick("Read last reply")
        d.wait("Hello from the stand-in.", 8)
        print("ok: its last reply is read")
    with Drive(akai=True, files=FILES, size=(160, 40)) as d:
        one_row(d)


KEYS = '[ {"key":"mod+alt+a",  "command":"x"} ]\n'  # as no rewrite would leave it


def free_key():
    with Drive(xbox=True, size=(160, 40)) as d:
        keys = d.run.dir / ".t3/userdata/keybindings.json"
        keys.parent.mkdir(parents=True)
        keys.write_text(KEYS)
        d.wait("RUNNING", 20)
        time.sleep(1)

        def to_review():
            d.pick("Learn an Xbox button")
            time.sleep(0.5)
            d.xbox.tap("Y")
            d.pick("Use observed control")
            d.pick("Layer 1")
            d.pick("T3 Code (keys")
            d.pick("New chat (not bound)")
            d.pick("Add Ctrl+Alt+B for New chat")
            d.pick("Pressed")
            d.wait("Review: ")

        def saved():
            return "t3:chat.new" in (d.run.dir / ".config/vibeconsole/mappings.json").read_text()

        d.type("2")
        d.pick("/configure")
        to_review()
        assert keys.read_text() == KEYS, "written before the save"
        mark = d.mark()
        d.type("\x1b")
        d.wait("Fire when", since=mark)
        time.sleep(0.3)
        mark = d.mark()
        d.type("\x1b")
        d.wait("Action family", since=mark)
        time.sleep(0.3)
        mark = d.mark()
        d.type("\x1b")
        d.wait("Learn an Xbox button", since=mark)
        assert keys.read_text() == KEYS and not saved()
        print("ok: cancelled at Review: T3's key file is byte for byte the same, nothing saved")
        to_review()
        d.pick("Save and finish")
        deadline = time.monotonic() + 8
        while not saved():
            assert time.monotonic() < deadline, "\n".join(d.screen())
            time.sleep(0.2)
        assert {"key": "mod+alt+b", "command": "chat.new"} in json.loads(keys.read_text())
        assert keys.with_name("keybindings.json.vibeconsole-backup").read_text() == KEYS
        print("ok: saved: the key is in T3's file, a backup beside it, and the button uses it")


if __name__ == "__main__":
    main()
    free_key()

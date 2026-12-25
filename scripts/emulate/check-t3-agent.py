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
Then Configure gives an Xbox button T3's unbound New chat: Esc at Review leaves T3's key file byte for
byte and saves nothing; saving writes the free key, with a backup, and the mapping.
"""
import json
from pathlib import Path
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from akai import load_programs  # noqa: E402
from drive import Drive  # noqa: E402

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
THREAD = T3["start"]["threadId"]
START = ["t3", "thread", "start", "--json", "--provider", "codex", "--model", "gpt-5.5", "--", "/srv/app", "Say hello"]
SEND = ["t3", "thread", "send", "--json", "--", THREAD, "Say hello"]


def show(messages):
    return ["t3", "thread", "show", "--json", "--messages", messages, "--", THREAD]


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

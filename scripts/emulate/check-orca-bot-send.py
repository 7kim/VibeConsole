# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v9 ticket 104: the real binary sends a prompt to an Orca bot, and opens its chat.
Run: uv run scripts/emulate/check-orca-bot-send.py (VIBECONSOLE_BINARY=… for the installed build)

Checks, in drive.py's sandbox (--emulated, bwrap; Orca is never run: the recorder gives the replies of
testdata/orca-bot-chat.json). Pad 1 sends a prompt whose text a shell would run: it reaches Orca as one
argument, once, and the notice says accepted, or that it waits. With no chat, with the bot gone and with
no answer, the notice says so and nothing is sent. Pad 2 opens the bot's chat, or says there is none.
"""
from pathlib import Path
import json
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from akai import load_programs  # noqa: E402
from drive import Drive  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]
RAM = load_programs()[1]  # Program 1
PAD = {"context": 0, "label": "Bank A Pad 1", "input": "pad", "message": "note", "channel": RAM[0x10] + 1,
       "id": RAM[0x24], "direction": 0, "behavior": "trigger", "keys": None, "octave": None, "tempo": None,
       "arp": None, "action": "prompt:hello:bug:enter", "risky": False, "status": False}
JUMP = {**PAD, "label": "Bank A Pad 2", "id": RAM[0x24 + 3], "action": "orca-jump:@bug:/"}
FILES = {"mappings.json": {"version": 11, "vars": [], "mappings": [PAD, JUMP], "profiles": [], "lock": None,
                           "favourites": [], "sequences": [], "step_sequences": []},
         "agents.json": {"version": 8, "default_agent": "Claude Code", "agent_model": "", "agent_installer": "auto",
                         "agent_dir": None, "projects": [],
                         "agents": [{"name": "bug", "launch": "claude", "window": "bug", "project": None, "octave": 1,
                                     "host": "orca-bot", "session": "b-working"}]}}
SAID = json.loads((ROOT / "testdata/orca-bot-chat.json").read_text())
TEXT = "--json $(touch /tmp/x); `id` it's"
CHATS = ["bot", "chats", "--bot=b-working", "--json"]
SEND = ["agent", "send", "--id=orca_session_id:chat-1", f"--text={TEXT}", "--json"]
OPEN = ["bot", "chats", "open", "chat-1", "--bot=b-working", "--focus", "--json"]


def calls(d):
    return [json.loads(line.replace("\\u{1b}", "\\u001b")) for line in d.recorded("tools.log")]


def program(d):
    deadline = time.monotonic() + 10
    while True:
        asked = [c for c in calls(d) if "bot" in c and "list" in c]
        if asked:
            return asked[0][3]
        assert time.monotonic() < deadline, d.recorded("tools.log")
        time.sleep(0.2)


def main():
    with Drive(akai=True, files=FILES, size=(160, 45)) as d:
        prompts = d.run.dir / ".config/vibeconsole/prompts"
        prompts.mkdir(exist_ok=True)
        (prompts / "hello").write_text(TEXT + "\n")
        d.wait("RUNNING", 20)
        orca = program(d)

        def press(pad, says, chats=None, send=None):
            """Pad `pad` with these replies; how often each of the bot's commands ran."""
            replies = [(["status", "--json"], {"ok": True, "result": {"runtime": {"state": "ready"}}}),
                       (OPEN, SAID["opened"])]
            replies += [(CHATS, chats)] if chats else []
            replies += [(SEND, send)] if send else []
            (d.run.dir / "answers.tsv").write_text(
                "".join(f"{json.dumps([orca, *args])}\t{json.dumps(said)}\n" for args, said in replies))
            before, mark = len(calls(d)), d.mark()
            d.akai.pad(pad)
            d.wait(says, 12, since=mark)
            time.sleep(1.2)  # a second send would be there by now
            new = [c[1:] for c in calls(d)[before:] if c[0] == orca]
            print("ok:", says)
            return new.count(SEND), new.count(OPEN)

        assert press(1, "accepted by bug in Orca", SAID["chats"], SAID["accepted"]) == (1, 0), calls(d)
        assert press(1, "waits behind its current turn", SAID["chats"], SAID["queued"]) == (1, 0)
        assert press(1, "nothing was sent", SAID["chats"], SAID["unknown_chat"]) == (1, 0)
        assert press(1, "say whether it took the prompt", SAID["chats"]) == (1, 0)
        assert press(1, "bug has no chat yet", {"ok": True, "result": {"chats": []}}, SAID["accepted"]) == (0, 0)
        assert press(1, "bug is gone", SAID["gone_bot"], SAID["accepted"]) == (0, 0)
        assert press(2, "opened bug's chat", SAID["chats"]) == (0, 1), calls(d)
        assert press(2, "bug has no chat yet", {"ok": True, "result": {"chats": []}}) == (0, 0)
        assert not any(c[0] in ("sh", "bash") and TEXT in " ".join(c) for c in calls(d))
        print("ok: the text reached Orca as one argument, once a press")


if __name__ == "__main__":
    main()

# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v9 ticket 23: the real binary opens the Codex and Claude apps by their links.
Run: uv run scripts/emulate/check-chat-apps.py (VIBECONSOLE_BINARY=… for the installed build)

Checks, in drive.py's sandbox (--emulated, bwrap; `gio` is recorded, never run). A pad opens a new chat in
the Codex app with the prompt encoded in the link, as one argument; another returns to a chat. The Claude
app, which nothing opens here, is named and gets no link; so is a prompt too long for a link.
"""
import json
from pathlib import Path
import sys
from urllib.parse import parse_qs, urlsplit

sys.path.insert(0, str(Path(__file__).resolve().parent))
from akai import load_programs  # noqa: E402
from drive import Drive  # noqa: E402

RAM = load_programs()[1]  # Program 1
CHAT = "0199a213-81c0-7800-8aa1-bbab2a035a53"
PROMPT = 'Say "hi" & 100% done?\nThen a=b #c + é'


def pad(k, action):
    return {"context": 0, "label": f"Bank A Pad {k + 1}", "input": "pad", "message": "note", "channel": RAM[0x10] + 1,
            "id": RAM[0x24 + 3 * k], "direction": 0, "behavior": "trigger", "keys": None, "octave": None, "tempo": None,
            "arp": None, "action": action, "risky": False, "status": False}


ACTIONS = ["new-chat:codex:hello:/usr", f"codex-chat:{CHAT}", "new-chat:claude:hello:/usr", "new-chat:codex:long:/usr"]
FILES = {"mappings.json": {"version": 11, "vars": [], "mappings": [pad(k, a) for k, a in enumerate(ACTIONS)],
                           "profiles": [], "lock": None, "favourites": [], "sequences": [], "step_sequences": []}}


def main():
    with Drive(akai=True, files=FILES, size=(200, 40)) as d:
        prompts = d.run.dir / ".config/vibeconsole/prompts"
        prompts.mkdir(exist_ok=True)
        (prompts / "hello").write_text(PROMPT + "\n")
        (prompts / "long").write_text("&" * 50_000)
        asked = json.dumps(["gio", "mime", "x-scheme-handler/codex"])
        (d.run.dir / "answers.tsv").write_text(f"{asked}\tDefault application: chatgpt.desktop\n")

        def opened():
            calls = map(json.loads, d.recorded("tools.log"))
            return [c for c in calls if c[:2] == ["gio", "open"]]

        def press(k, says):
            mark = d.mark()
            d.akai.pad(k)
            d.wait(says, 12, since=mark)

        d.wait("RUNNING", 20)
        press(1, "press send there")
        [[_, _, link]] = opened()
        url = urlsplit(link)
        assert (url.scheme, url.netloc) == ("codex", "new"), link
        assert parse_qs(url.query, strict_parsing=True) == {"prompt": [PROMPT], "path": ["/usr"]}, link
        print("ok: a pad opened a new Codex chat; the link gives back the exact prompt and folder")
        press(2, "Asked the Codex app to open the chat")
        assert opened()[1:] == [["gio", "open", f"codex://threads/{CHAT}"]], opened()
        print("ok: a pad went back to the chat")
        press(3, "the Claude app isn't installed")
        press(4, "too long for a link")
        assert len(opened()) == 2, opened()
        print("ok: the missing app was named, the long prompt refused, and nothing was opened")


if __name__ == "__main__":
    main()

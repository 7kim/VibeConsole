# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v9 ticket 06: 8 System › Check that speech becomes text, on the real binary, and a push-to-talk
shortcut per dictation app over a restart.
Run: uv run scripts/emulate/check-speech-text.py (VIBECONSOLE_BINARY=… for the installed build)

No microphone and no dictation app: this script types into the session's terminal what such an app
would. The words asked for pass; silence, an older text and one stopped halfway never do; another
window in front ends it. Nothing typed is in any file of the run afterwards.
"""
from pathlib import Path
import json
import re
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from drive import Drive  # noqa: E402

OLD, HALF = "zebrafish telescope", "marmalade"


def start(d):
    """Opens the check, and gives the three words it asks for."""
    d.type("8")
    d.pick("Check that speech becomes text")
    d.wait("You say three words")
    assert "servers" in " ".join(d.screen()), "where Wispr Flow turns speech into text"
    return begin(d)


def begin(d):
    mark = d.mark()
    d.type("enter")
    d.wait("Nothing has arrived yet", since=mark)
    found = [m[0] for row in d.screen() for m in re.finditer(r"(?<=    )[a-z]+ [a-z]+ [a-z]+(?=  |│)", row)]
    assert len(found) == 1, (found, "\n".join(d.screen()))
    return found[0]


def speech():
    with Drive(akai=True, size=(120, 40)) as d:
        folder = Path(d._tmp.name)
        d.wait("Pads fire on their next press")
        words = start(d)
        d.type(words.capitalize() + ".")
        d.wait("Passed: the words you were asked to say")
        print(f"ok: passed on the words asked for ({words})")

        d.pick("Check again", key="")
        other = begin(d)
        assert not set(words.split()) & set(other.split()), (words, other)
        d.type(words)  # the dictation before, pasted again
        d.wait("Text arrived, but not the words asked for")
        d.type("enter")
        d.wait("Not passed: text arrived, but not what you said")
        print("ok: the dictation before doesn't pass again")

        d.pick("Check again", key="")
        begin(d)
        d.type(OLD)
        d.wait("Did you say this just now?")
        d.pick("Yes, I just said this")
        d.wait("You confirmed it")
        print("ok: your own word is told apart from what was found")

        d.pick("Check again", key="")
        begin(d)
        d.type(HALF)
        d.type("\x1b[O")
        d.wait("Not checked: another window came in front")
        d.type("\x1b[I")
        print("ok: another window in front ends it")

        d.pick("Check again", key="")
        begin(d)
        d.type(HALF, "esc")
        time.sleep(0.5)
        d.type("late text\r")  # the rest of it: no menu gets it
        time.sleep(3)
        assert "└─" in "\n".join(d.screen()) and "Details" not in "\n".join(d.screen())
        assert HALF not in "\n".join(d.screen())
        print("ok: Esc stops it, and late text opens nothing")

        d.pick("Check that speech becomes text")
        until = time.monotonic() + 5
        while not any("You say three words" in row for row in d.screen()):
            assert time.monotonic() < until, "\n".join(d.screen())
            time.sleep(0.1)
        began = time.monotonic()
        begin(d)
        d.wait("Not passed: no text arrived in 45 seconds", 50)
        print(f"ok: silence doesn't pass ({time.monotonic() - began:.0f} s)")
        d.type("esc")

        for path in folder.rglob("*"):
            if path.is_file():
                data = path.read_bytes().decode(errors="replace").lower()
                for typed in (words, OLD, HALF):
                    assert typed not in data, f"{typed!r} is in {path}"
        print("ok: no file of the run holds what was typed")


def shortcuts():
    saved = json.loads((Path(__file__).resolve().parents[2] / "core/defaults/settings.json").read_text())
    saved.update(dictation="handy", flow_shortcut=["Ctrl", "Space"], app_shortcuts={"handy": ["Ctrl", "F9"]})
    with Drive(akai=True, size=(120, 40), files={"settings.json": saved}) as d:
        d.wait("Pads fire on their next press")
        d.type("8")
        d.wait("Push-to-talk shortcut · Ctrl+F9 (Handy's")
        d.pick("Dictation app · Handy")
        d.wait("Each app keeps its own")
        d.type("enter")  # Wispr Flow, the first row
        d.wait("Push-to-talk shortcut · Ctrl+Space (Wispr Flow's")
        saved = json.loads(next(Path(d._tmp.name).rglob("settings.json")).read_text())
    with Drive(akai=True, size=(120, 40), files={"settings.json": saved}) as d:
        d.wait("Pads fire on their next press")
        d.type("8")
        d.wait("Push-to-talk shortcut · Ctrl+Space (Wispr Flow's")
        d.pick("Dictation app · Wispr Flow")
        d.wait("Each app keeps its own")
        d.type("down", "enter")  # Handy
        d.wait("Push-to-talk shortcut · Ctrl+F9 (Handy's")
    print("ok: each app's shortcut came back after switching and a restart")


if __name__ == "__main__":
    speech()
    shortcuts()

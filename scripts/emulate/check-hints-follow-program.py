# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v7.9 ticket 104: the real binary's hint line shows the new Xbox program's buttons at once.
Run: uv run scripts/emulate/check-hints-follow-program.py (VIBECONSOLE_BINARY=… for the installed build)

Checks, in drive.py's sandbox (--emulated, bwrap; both emulators; keys go to output.log): Program 2
saves Y as Escape and Program 1's layer 2 saves X as Escape. After an Xbox press the hint line says
"Ⓑ Back"; LB held, the first screen saying "in use: Layer 2" (polled every 10 ms, well inside the 500 ms
status refresh) says "Ⓧ Back"; View + LT picks Program 2, and the first screen that says so
already says "Ⓑ / Ⓨ Back". Then, in a second run, a profile change: the focus probe (gdbus, recorded
in tools.log) is answered from answers.tsv, first with no app, then with Text Editor, whose profile
"Editor" saves Program 1's Y as Escape; the first screen naming Editor already says "Ⓑ / Ⓨ Back".
"""
import json
from pathlib import Path
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from drive import Drive  # noqa: E402
from run import mapping  # noqa: E402

X, Y = 2, 3  # gamepad::BUTTONS
PROGRAM_1, PROGRAM_2, LAYER_2 = 239, 239 - 2, 238  # mappings::xbox_context(1|2, 1), xbox_context(1, 2)
EDITOR = "org.gnome.TextEditor.desktop"
FOCUSED = json.dumps(["gdbus", "call", "--session", "--timeout", "2", "--dest", "org.vibeconsole.Windows",
                      "--object-path", "/org/vibeconsole/Windows", "--method", "org.vibeconsole.Windows.Focused"])


def hint(d):
    return " ".join(" ".join(d.screen()[-2:]).split())  # it may wrap


def first_screen_with(d, text):
    start = time.monotonic()
    while not any(text in l for l in d.screen()):
        assert time.monotonic() - start < 3, "\n".join(d.screen())
        time.sleep(0.01)
    return hint(d), time.monotonic() - start


def main():
    with Drive(akai=True, xbox=True, mappings=[mapping(PROGRAM_2, "Y", "button", 1, Y, "Escape", "tap"),
                                              mapping(LAYER_2, "X", "button", 1, X, "Escape", "tap")],
               size=(160, 40)) as d:
        d.wait("RUNNING", 20)
        time.sleep(1)
        d.xbox.tap("X")  # an Xbox press: the hint line follows the Xbox
        time.sleep(1)
        before = hint(d)
        print("Program 1 hint:", before)
        assert "Ⓑ Back" in before, before
        d.xbox.press("LB")
        layer, took = first_screen_with(d, "in use: Layer 2 (LB held)")
        print(f"first screen with Layer 2 (after {took * 1000:.0f} ms):", layer)
        assert "· Ⓧ Back" in layer, layer  # layer 2 holds only X
        d.xbox.release("LB")
        first_screen_with(d, "in use: Layer 1 ")
        print("ok: the hint line changed on the same screen as the layer")
        d.xbox.press("View")
        d.xbox.trigger("LT", 1.0)
        first, took = first_screen_with(d, "Program 2")
        d.xbox.trigger("LT", 0.0)
        d.xbox.release("View")
        print(f"first screen with Program 2 (after {took * 1000:.0f} ms):", first)
        assert "Ⓑ / Ⓨ Back" in first, first
        print("ok: the hint line changed on the same screen as the program")
    profile()


def profile():
    config = {"version": 7, "vars": [], "lock": None, "favourites": [], "sequences": [], "mappings": [],
              "profiles": [{"name": "Editor", "apps": [EDITOR],
                            "mappings": [mapping(PROGRAM_1, "Y", "button", 1, Y, "Escape", "tap")]}]}
    with Drive(akai=True, xbox=True, files={"mappings.json": config}, size=(160, 40)) as d:
        answers = d.run.dir / "answers.tsv"
        answers.write_text(f"{FOCUSED}\t('',)\n")  # focus reported: no app, so Default
        d.wait("RUNNING", 20)
        time.sleep(1)
        d.xbox.tap("X")
        time.sleep(1)
        before = hint(d)
        print("Default hint:", before)
        assert "Ⓑ Back" in before and "Ⓑ / Ⓨ Back" not in before, before
        assert any(l.endswith("| Default") for l in d.screen()), "\n".join(d.screen())
        answers.write_text(f"{FOCUSED}\t('{EDITOR}',)\n")
        first, took = first_screen_with(d, "await release | Editor")
        print(f"first screen with profile Editor (after {took * 1000:.0f} ms):", first)
        assert "Ⓑ / Ⓨ Back" in first, first
        print("ok: the hint line changed on the same screen as the profile")


if __name__ == "__main__":
    main()

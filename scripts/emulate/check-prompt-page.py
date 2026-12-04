# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v7.9 ticket 07: the real binary with the Akai and Xbox emulators together on the prompt-writing
page (4 Prompts › New prompt › Write your own). Run:
uv run scripts/emulate/check-prompt-page.py

Checks: the page names each device's New line, Save, Cancel and Editor controls; the control
saved as Ctrl+S saves the prompt (Akai pad, Xbox Ⓨ; v7.9 ticket 94: Menu, hinted "on release", only
once let go), Enter's adds a new line (Ⓐ, a pad),
Escape's cancels (Ⓑ, a pad) and saves nothing; other presses (a pad saved as F1, Ⓧ Backspace,
the D-pad) change nothing; output.log records no key the whole time on the page. Both emulators
are isolated (drive.py: --emulated, bwrap, recorded keys).
"""
from pathlib import Path
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from akai import load_programs  # noqa: E402
from drive import Drive  # noqa: E402
from run import mapping  # noqa: E402

GAMEPAD, Y, MENU = 239, 3, 9  # mappings::GAMEPAD_CONTEXT, gamepad::BUTTONS' Y and Menu


def main():
    ram = load_programs()[1]  # the program the Akai emulator selects
    pad = lambda n, keys: mapping(0, f"Bank A Pad {n}", "note", ram[0x10] + 1, ram[0x24 + 3 * (n - 1)], keys, "tap")
    mappings = [pad(1, "Ctrl+S"), pad(2, "Enter"), pad(3, "Escape"), pad(4, "F1"),
                mapping(GAMEPAD, "Xbox Y", "button", 1, Y, "Ctrl+S", "tap"),
                mapping(GAMEPAD, "Xbox Menu", "button", 1, MENU, "Ctrl+S", "tap")]
    with Drive(akai=True, xbox=True, mappings=mappings) as d:
        d.wait("Pads fire on their next press", 15)
        d.run.xbox_ready(d.xbox)
        prompts = d.run.dir / ".config/vibeconsole/prompts"

        def page(name):
            """Open 4 Prompts › New prompt › Write your own for `name`."""
            d.type("4")
            d.pick("New prompt")
            d.wait("New prompt name")
            d.type(*name, "enter")
            d.pick("Write your own")
            d.wait(f"Prompt {name}")
            time.sleep(0.3)  # the page's open drops queued presses; press after it

        def saved(name, text, seconds=5):
            deadline = time.monotonic() + seconds
            while not (prompts / name).exists():
                assert time.monotonic() < deadline, f"{name} not saved:\n" + "\n".join(d.screen())
                time.sleep(0.05)
            assert (prompts / name).read_text() == text, (prompts / name).read_text()

        page("akai")
        screen = "\n".join(d.screen())
        for hint in ["Xbox: Ⓐ New line · Ⓨ / Menu (on release) Save · Ⓑ Cancel · ", "Akai: Bank A Pad 2 New line · ",
                     "Bank A Pad 1 Save · Bank A Pad 3 Cancel · "]:
            assert hint in screen, f"{hint!r} not on the page:\n{screen}"
        print("ok: the page names each device's New line, Save, Cancel and Editor controls")

        def akai_page():
            d.type("h", "i")
            d.akai.pad(2)          # Enter: a new line
            d.type("x")
            d.xbox.tap("A")        # Enter (built-in default): a new line
            d.type("y")
            d.akai.pad(4)          # F1: nothing on the page
            d.xbox.tap("X")        # Backspace (built-in default): nothing
            d.xbox.dpad("down")
            d.xbox.dpad(None)      # Down (built-in default): nothing
            time.sleep(0.5)
            d.akai.pad(1)          # Ctrl+S: saved
            saved("akai", "hi\nx\ny")
        keys = d.keys_during(akai_page)
        assert not keys, f"output.log recorded {keys}, not nothing"
        print("ok: Akai pad saved as Ctrl+S saved 'hi\\nx\\ny'; Enter's pad and Ⓐ added new lines; "
              "F1's pad, Ⓧ and the D-pad changed nothing; no key recorded")

        page("xbox")
        keys = d.keys_during(lambda: (d.type("o", "k"), d.xbox.tap("Y"), saved("xbox", "ok")))  # Ⓨ: Ctrl+S, saved
        assert not keys, f"output.log recorded {keys}, not nothing"
        print("ok: Xbox Ⓨ saved as Ctrl+S saved 'ok'; no key recorded")

        # v7.9 ticket 94: Menu fires on release, as its hint says.
        page("menu")

        def menu_page():
            d.type("m")
            d.xbox.press("Menu")
            time.sleep(0.5)
            assert not (prompts / "menu").exists(), "Menu saved while still held"
            d.xbox.release("Menu")
            saved("menu", "m")
        keys = d.keys_during(menu_page)
        assert not keys, f"output.log recorded {keys}, not nothing"
        print("ok: Menu (on release) saved 'm' only when let go; no key recorded")

        for name, cancel in [("padgone", lambda: d.akai.pad(3)), ("xboxgone", lambda: d.xbox.tap("B"))]:
            page(name)
            mark = d.mark()
            keys = d.keys_during(lambda: (d.type("z"), cancel(), d.wait("New prompt", since=mark)))
            assert not (prompts / name).exists(), f"{name} saved on cancel"
            assert not keys, f"output.log recorded {keys}, not nothing"
        print("ok: the Akai pad saved as Escape and Xbox Ⓑ cancelled; nothing saved, no key recorded")


if __name__ == "__main__":
    main()

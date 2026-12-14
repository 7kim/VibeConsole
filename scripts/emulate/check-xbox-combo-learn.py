# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v7.9 ticket 304: the real binary learns an Xbox combo from both buttons pressed together.
Run: uv run scripts/emulate/check-xbox-combo-learn.py (VIBECONSOLE_BINARY=… for the installed build)

Checks, in drive.py's sandbox (--emulated, bwrap; both emulators; keys go to output.log, nothing
reaches the desktop): 2 Mappings › /configure › Learn an Xbox button, X and Y pressed together and
released: the review says "Observed Xbox combo: X + Y". Use observed control › Layer 1 › Keyboard
shortcut F9, one tap, Pressed, Save and finish. In Live: X+Y and Y+X each type F9 once; X and Y
tapped apart never type F9. (The first X+Y right after /configure is only reported.)
"""
from pathlib import Path
import json
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from drive import Drive  # noqa: E402


def flat(d):
    return " ".join(" ".join(d.screen()).split())


def both(d, first, second):
    d.xbox.press(first)
    time.sleep(0.005)  # together: 5 ms apart (40 ms apart fired each button alone, 15 Dec)
    d.xbox.press(second)
    time.sleep(0.15)
    d.xbox.release(first)
    d.xbox.release(second)


def f9(keys):
    return sum(1 for k in keys if k == "key KEY_F9 down")


def main():
    with Drive(akai=True, xbox=True, size=(160, 40)) as d:
        d.wait("RUNNING", 20)
        time.sleep(1)
        d.type("/configure", "enter")
        d.pick("/configure")
        d.pick("Learn an Xbox button")
        d.wait("press then release one control")
        both(d, "X", "Y")
        d.wait("Observed Xbox combo: X + Y", 5)
        print("ok: Learn: 'Observed Xbox combo: X + Y'")
        d.pick("Use observed control")
        d.pick("Layer 1")
        d.pick("Keyboard shortcut")
        d.pick("Select keys")
        d.pick("Function keys")
        d.pick("F9", "space")
        d.type("enter")
        d.pick("Done selecting")
        d.pick("one tap")
        d.pick("Pressed")
        d.pick("Save and finish")
        time.sleep(1)
        saved = json.loads((d.run.dir / ".config/vibeconsole/mappings.json").read_text())["mappings"]
        combos = [m for m in saved if "F9" in json.dumps(m)]
        assert combos, saved
        print("ok: saved:", json.dumps(combos[0])[:200])
        d.type("1")
        time.sleep(1)
        # The first press after leaving /configure (a transition) is reported, not asserted:
        # on 15 Dec it typed only Y's Tab.
        first = d.keys_during(lambda: both(d, "X", "Y"), settle=1.0)
        print("   first X+Y after /configure:", first)
        for first, second in (("X", "Y"), ("Y", "X")):
            keys = d.keys_during(lambda: both(d, first, second), settle=1.0)
            assert f9(keys) == 1, (first, second, keys)
            print(f"ok: {first} then {second} together: F9 once")
        for button in ("X", "Y"):
            keys = d.keys_during(lambda: d.xbox.tap(button), settle=1.0)
            assert f9(keys) == 0, (button, keys)
            time.sleep(0.5)
        print("ok: X and Y tapped apart: no F9")


if __name__ == "__main__":
    main()

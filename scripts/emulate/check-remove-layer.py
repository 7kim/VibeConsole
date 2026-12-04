# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v7.9 ticket 113 (ticket 59's held-key rule): the real binary with both emulators, layers 2
and 3 on LB and RB, and B on layer 3 held as Backspace. Hold RB and B, then remove layer 3 in
7 Xbox › Layer buttons, moving its assignments to layer 2. Run:
uv run scripts/emulate/check-remove-layer.py

Checks: before any press, the login service's journal shows no "Xbox controller connected"
(the emulator's guard in xbox.py has passed); the removal releases Backspace (output.log); RB
and B held across it fire nothing, and their releases send nothing; B pressed again does its
layer 1 key, not Backspace; RB pressed again enters no layer; with LB held, B sends Backspace
(its new layer 2 home). Isolated: drive.py's --emulated, bwrap and recorded keys; the config is
the run folder's, never the real one.
"""
from pathlib import Path
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from drive import Drive  # noqa: E402
from run import mapping, screen  # noqa: E402

B, LAYER_3 = 1, 223  # gamepad::BUTTONS' B; mappings::xbox_context(1, 3)


def keys_after(d, start):
    return [line for line in d.recorded()[start:] if line.startswith("key ")]


def settle(d, start, seconds=1.0):
    """The key lines recorded since `start`, after `seconds` with nothing else done."""
    time.sleep(seconds)
    return keys_after(d, start)


def main():
    since = time.strftime("%Y-%m-%d %H:%M:%S")
    backspace = mapping(LAYER_3, "Xbox B", "button", 1, B, "Backspace")
    with Drive(xbox=True, akai=True, mappings=[backspace], tuning={"layer_buttons": ["LB", "RB"]}) as d:
        # The device exists and nothing was pressed: the login service must not have seen it.
        time.sleep(2)
        journal = subprocess.run(["journalctl", "--user", "USER_UNIT=vibeconsole.service", "--since", since,
                                  "--no-pager", "-o", "cat"], capture_output=True, text=True).stdout
        assert "Xbox controller connected" not in journal, f"the login service saw the emulator:\n{journal}"
        print("ok: guard passed; the login service's journal shows no Xbox controller connected")

        d.run.xbox_ready(d.xbox)
        start = len(d.recorded())
        d.xbox.press("RB")
        d.wait("Xbox layer 3 (RB held)", 5)
        d.xbox.press("B")
        d.wait_recorded("key KEY_BACKSPACE down")
        print("ok: RB and B held: Backspace down (layer 3)")

        d.type("7")
        d.pick("Layer buttons")
        d.pick("Remove a layer")
        d.pick("Layer 3")
        d.pick("Move them to layer 2")
        d.wait("held keys released", 8)
        d.wait_recorded("key KEY_BACKSPACE up")
        sent = settle(d, start)
        assert sent == ["key KEY_BACKSPACE down", "key KEY_BACKSPACE up"], sent
        print("ok: removing layer 3 released Backspace; nothing else was sent while RB and B stayed held")

        mark = len(d.recorded())
        d.xbox.release("B")
        d.xbox.release("RB")
        assert settle(d, mark) == [], "a release without a seen press sent something"
        print("ok: letting go of RB and B sent nothing")

        mark = d.mark()
        d.xbox.press("RB")
        time.sleep(0.5)
        d.xbox.release("RB")
        time.sleep(0.5)
        assert "Xbox layer" not in screen(d.run.data[mark:]), "RB entered a layer"
        start = len(d.recorded())
        d.xbox.tap("B")
        sent = settle(d, start)
        assert sent and "key KEY_BACKSPACE down" not in sent, f"B on layer 1 sent {sent}"
        print(f"ok: RB pressed again enters no layer; B pressed again does its layer 1 key ({sent[0]})")

        start = len(d.recorded())
        d.xbox.press("LB")
        d.wait("Xbox layer 2 (LB held)", 5)
        d.xbox.tap("B")
        d.wait_recorded("key KEY_BACKSPACE up")
        d.xbox.release("LB")
        assert settle(d, start) == ["key KEY_BACKSPACE down", "key KEY_BACKSPACE up"], keys_after(d, start)
        print("ok: with LB held, B sends Backspace from its new layer 2 home")


if __name__ == "__main__":
    main()

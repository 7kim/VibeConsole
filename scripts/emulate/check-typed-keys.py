# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v9 ticket 15: keys, clicks and focus reports as a terminal sends them, on the real binary.
Run: uv run scripts/emulate/check-typed-keys.py

- A half-sent or unknown key (Alt+[ sends the start of one) never stops the session: a pad pressed
  right after it still sends its key. (crossterm drops the next key typed with the half one; the
  one after it works.)
- Keys that arrive together (a paste) all count, in order.
- A click opens the tab it is on. (The Xbox bumpers: check-controller-menus.py.)
- A terminal that closes ends the run, with a held key let go.
"""
import os
from pathlib import Path
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from akai import load_programs  # noqa: E402
from drive import Drive  # noqa: E402
from run import mapping  # noqa: E402

HALF = {"Alt+[": b"\x1b[", "Alt+O": b"\x1bO", "a stray byte": b"\xff", "half a character": b"\xc3",
        "the mouse's back button": b"\x1b[<128;3;3M", "Ctrl+Tab, xterm's way": b"\x1b[27;5;9~"}


def keys():
    ram = load_programs()[1]
    pad = mapping(0, "Bank A Pad 1", "note", ram[0x10] + 1, ram[0x24], "Shift")
    with Drive(akai=True, mappings=[pad]) as d:
        d.wait("Pads fire on their next press", 15)
        for name, sent in HALF.items():
            os.write(d.run.master, sent)
            time.sleep(0.1)
            before = len(d.recorded())
            d.akai.pad_down(1)
            deadline = time.monotonic() + 1
            while len(d.recorded()) == before and time.monotonic() < deadline:
                time.sleep(0.01)
            assert d.recorded()[before:] == ["key KEY_LEFTSHIFT down"], f"{name}: the pad waited for a key"
            d.akai.pad_up(1)
            d.type("x")  # ends what was half sent; Live has nothing on x
        print(f"ok: a pad still fires after {', '.join(HALF)}")
        d.type("2")
        d.wait("[2 Mappings]")
        column = next(row for row in d.screen() if "8 System" in row).index("8 System") + 1
        d.type(f"\x1b[<0;{column};1M", f"\x1b[<0;{column};1m")
        d.wait("[8 System")
        print("ok: a key and a click open their tabs")
        d.type("1")
        mark = d.mark()
        os.write(d.run.master, b"/configure")
        d.wait("/configure", since=mark)
        d.type("esc")
        # The terminal goes: the reader below still holds it until the pad's press is drawn.
        gone = os.open("/dev/null", os.O_RDWR)
        os.dup2(gone, d.run.master)
        os.close(gone)
        before = len(d.recorded())
        d.akai.pad_down(1)
        code = d.run.child.wait(timeout=5)
        assert code != 0, code
        sent = d.recorded()[before:]
        assert sent in ([], ["key KEY_LEFTSHIFT down", "key KEY_LEFTSHIFT up"]), sent
    print("ok: keys sent together all arrived; a closed terminal ended the run with nothing held")


if __name__ == "__main__":
    keys()

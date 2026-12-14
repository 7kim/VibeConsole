# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v7.9 ticket 301: the real binary restores the chosen Xbox program after a quit and reopen.
Run: uv run scripts/emulate/check-xbox-program-restore.py (VIBECONSOLE_BINARY=… for the installed build)

Checks, in drive.py's sandbox (--emulated, bwrap; both emulators; keys go to output.log): X types F6
on Program 1 and F7 on Program 6. 5 Devices › /prog-select (Xbox) › Program 6, then 1 Live › Quit.
Started again from the saved config, X types F7 (Program 6 kept). The same through the Xbox row of
the shared 5 Devices › /prog-select (Program 3, X types F8 after a reopen); /prog-select (Xbox) ›
Program 1 puts the original back.
"""
from pathlib import Path
import json
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from drive import Drive  # noqa: E402
from run import mapping  # noqa: E402

X = 2  # gamepad::BUTTONS
PROGRAM_1, PROGRAM_3, PROGRAM_6 = 239, 239 - 2 * 2, 239 - 2 * 5  # mappings::xbox_context(p, 1)
MAPPINGS = [mapping(PROGRAM_1, "X", "button", 1, X, "F6", "tap"),
            mapping(PROGRAM_3, "X", "button", 1, X, "F8", "tap"),
            mapping(PROGRAM_6, "X", "button", 1, X, "F7", "tap")]
CONFIG = ["mappings.json", "devices.json", "settings.json", "lights.json", "agents.json"]


def flat(d):
    return " ".join(" ".join(d.screen()).split())


def quit_and_save(d):
    d.type("1")
    d.pick("Quit")
    time.sleep(3)
    config = d.run.dir / ".config/vibeconsole"
    return {f: json.loads((config / f).read_text()) for f in CONFIG if (config / f).exists()}


def only(keys, key):
    return keys and all(key in k for k in keys)


def x_types(d):
    keys = d.keys_during(lambda: d.xbox.tap("X"), settle=1.0)
    return [k for k in keys if any(f in k for f in ("F6", "F7", "F8"))]


def main():
    with Drive(akai=True, xbox=True, mappings=MAPPINGS, size=(160, 40)) as d:
        d.wait("RUNNING", 20)
        time.sleep(2)
        first = x_types(d)
        assert first and all("F6" in k for k in first), first
        print("ok: Program 1: X types F6")
        d.type("5")
        d.pick("/prog-select (Xbox)")
        time.sleep(0.5)
        d.pick("Program 6")
        time.sleep(1)
        d.type("1")
        time.sleep(1)
        picked = x_types(d)
        assert picked and all("F7" in k for k in picked), picked
        print("ok: after /prog-select (Xbox) › Program 6: X types F7")
        d.pick("Quit")
        time.sleep(3)
        config = d.run.dir / ".config/vibeconsole"
        saved = {f: json.loads((config / f).read_text()) for f in CONFIG if (config / f).exists()}
    with Drive(akai=True, xbox=True, files=saved, size=(160, 40)) as d:
        d.wait("RUNNING", 20)
        time.sleep(2)
        shown = [" ".join(l.split()) for l in d.screen() if "Xbox" in l and ("Program" in l or "·" in l)]
        print("   reopened: Live's Xbox lines:", " | ".join(shown[:3]))
        again = x_types(d)
        assert again and all("F7" in k for k in again), again
        print("ok: reopened: X types F7 (Program 6's mapping)")
        # The Xbox row of the shared /prog-select.
        d.type("5")
        d.pick("/prog-select")
        time.sleep(0.5)
        d.pick("Program 3 · Xbox")
        time.sleep(1.5)
        d.type("1")
        time.sleep(1)
        typed = x_types(d)
        assert only(typed, "F8"), f"Program 3 not active: {typed}"
        saved = quit_and_save(d)
    with Drive(akai=True, xbox=True, files=saved, size=(160, 40)) as d:
        d.wait("RUNNING", 20)
        time.sleep(2)
        assert only(x_types(d), "F8"), "Program 3 not kept"
        print("ok: shared /prog-select › Program 3 · Xbox, quit, reopen: X types F8")
        d.type("5")
        d.pick("/prog-select (Xbox)")
        time.sleep(0.5)
        d.pick("Program 1")
        time.sleep(1)
        d.type("1")
        time.sleep(1)
        assert only(x_types(d), "F6"), "Program 1 not back"
        print("ok: /prog-select (Xbox) › Program 1 puts the original back: X types F6")


if __name__ == "__main__":
    main()

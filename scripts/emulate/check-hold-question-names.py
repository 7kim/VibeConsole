# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v7.9 ticket 98: the real binary with the Akai emulator's verified program names a pad in the
"Hold every pad that runs it" question by its own name. Run: uv run scripts/emulate/check-hold-question-names.py
(VIBECONSOLE_BINARY=… for the installed build)

Checks: Bank A Pad 2 runs saved step sequence ctl; adding a Suspend step to ctl asks "… without the
hold: Bank A Pad 2", with no "unverified"; Cancel leaves mappings.json unchanged. With no
Akai, the pad keeps its honest unverified name, never its saved label. Both emulators are isolated
(drive.py: --emulated, bwrap, recorded keys); nothing is suspended.
"""
from pathlib import Path
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from akai import load_programs  # noqa: E402
from drive import Drive  # noqa: E402
from run import mapping  # noqa: E402


def ask(d):
    """Open ctl from /configure's step editor, add a Suspend step, Done: the hold question."""
    d.type("/configure", "enter")
    d.pick("/configure")
    d.pick("Learn an Xbox button")
    d.wait("press then release one control")
    d.xbox.tap("Y")
    d.pick("Use observed control")
    d.pick("Layer 1")
    d.pick("Sequence of steps")
    d.pick("Saved step sequences (1)")
    d.pick("ctl")
    d.pick("Edit steps")
    d.pick("Add step")
    d.pick("Fedora System")
    d.pick("Suspend (hold 1 second)")
    mark = d.mark()
    d.pick("Done")
    d.wait("ctl now holds a step", since=mark)
    time.sleep(0.3)
    pane = [row.split("││")[-1].rstrip("│ ") for row in d.screen() if "││" in row]
    return " ".join(" ".join(pane).split())


def main():
    ram = load_programs()[1]  # the program the Akai emulator selects
    pad = mapping(0, "Bank A Pad 2", "note", ram[0x10] + 1, ram[0x24 + 3], None, "trigger", "sequence:run:ctl")
    config = {"version": 15, "vars": [], "mappings": [pad], "profiles": [], "lock": None, "favourites": [],
              "sequences": [], "step_sequences": [{"name": "ctl", "steps": "sequence:keys:F1"}], "single_use": []}
    files = {"mappings.json": config}
    with Drive(akai=True, xbox=True, files=files) as d:
        d.wait("Pads fire on their next press", 15)
        saved = d.run.dir / ".config/vibeconsole/mappings.json"
        before = saved.read_bytes()
        screen = ask(d)
        assert "without the hold: Bank A Pad 2." in screen, "\n".join(d.screen())
        assert "unverified" not in screen, "\n".join(d.screen())
        print("ok: verified, the hold question names Bank A Pad 2")
        d.pick("Cancel")
        time.sleep(0.3)
        assert saved.read_bytes() == before, "Cancel changed mappings.json"
        print("ok: Cancel changes nothing")
    with Drive(xbox=True, files=files) as d:
        time.sleep(3)
        screen = ask(d)
        honest = f"Note ch{ram[0x10] + 1} #{ram[0x24 + 3]} (Program 1 unverified)"
        assert honest in screen and "Bank A Pad 2" not in screen, honest + "\n" + "\n".join(d.screen())
        print(f"ok: unverified, the hold question says {honest}, not the saved label")
        d.pick("Cancel")


if __name__ == "__main__":
    main()

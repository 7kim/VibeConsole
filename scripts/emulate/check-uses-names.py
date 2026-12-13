# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v7.9 ticket 55: the real binary with the Akai emulator's verified program names a pad in
Delete's list of uses by its own name. Run: uv run scripts/emulate/check-uses-names.py

Checks: deleting saved sequence notes, run by the program's first pad, asks "Used by: Program 1
Bank A Pad 1" (ticket 309: and a cleared step's Pad 3), with no "unverified" label; Cancel leaves mappings.json unchanged. Both emulators
are isolated (drive.py: --emulated, bwrap, recorded keys).
"""
from pathlib import Path
import json
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from akai import load_programs  # noqa: E402
from drive import Drive  # noqa: E402
from run import mapping  # noqa: E402


def main():
    ram = load_programs()[1]  # the program the Akai emulator selects
    pad = mapping(0, "Bank A Pad 1", "note", ram[0x10] + 1, ram[0x24], None, "trigger", "saved-sequence:notes")
    # v7.9 ticket 306: a pad's hold keeps its gesture in the name.
    hold = mapping(0, "Bank A Pad 2 hold", "note", ram[0x10] + 1, ram[0x24 + 3], None, "trigger",
                   "saved-sequence:notes") | {"direction": 2}
    # v7.9 ticket 309: a next-prompt step the delete clears names its pad too.
    step = mapping(0, "Bank A Pad 3", "note", ram[0x10] + 1, ram[0x24 + 6], None, "trigger",
                   "sequence:next-prompt:notes\x1fwait:100")
    config = {"version": 15, "vars": [], "mappings": [pad, hold, step], "profiles": [], "lock": None, "favourites": [],
              "sequences": [{"name": "notes", "sequence": "prompts:prompt:plan:claude:paste"}],
              "step_sequences": [], "single_use": []}
    # v7.9 ticket 308: a preset on the same program (a preset wraps its config files).
    preset = {"version": 1, "files": {"mappings.json": config | {"mappings": [pad]}}}
    files = {"mappings.json": config, "presets/Stream.preset": preset}
    with Drive(akai=True, xbox=True, files=files) as d:
        d.wait("Pads fire on their next press", 15)
        saved = d.run.dir / ".config/vibeconsole/mappings.json"
        before = saved.read_bytes()
        d.type("4")
        d.pick("notes")
        mark = d.mark()
        d.pick("Delete")
        d.wait("Delete sequence notes?", since=mark)
        time.sleep(0.3)
        pane = [row.split("││")[-1].rstrip("│ ") for row in d.screen() if "││" in row]
        screen = " ".join(" ".join(pane).split())
        assert "Used by: Program 1 Bank A Pad 1, Program 1 Bank A Pad 2 hold" in screen, "\n".join(d.screen())
        assert "Program 1 Bank A Pad 3 step 1" in screen, "\n".join(d.screen())
        assert "preset Stream: Program 1 Bank A Pad 1" in screen, "\n".join(d.screen())
        assert "unverified" not in screen, "\n".join(d.screen())
        print("ok: Delete's list names Bank A Pad 1, Bank A Pad 2 hold, Bank A Pad 3 step 1 and preset Stream's pad")
        d.pick("Cancel")
        time.sleep(0.3)
        assert saved.read_bytes() == before, "Cancel changed mappings.json"
        assert json.loads(before)["sequences"], "notes is still saved"
        print("ok: Cancel changes nothing")
    # v7.9 ticket 310: with no Akai the program is unverified; the honest label keeps the hold.
    with Drive(xbox=True, files=files) as d:
        time.sleep(3)
        d.type("4")
        d.pick("notes")
        mark = d.mark()
        d.pick("Delete")
        d.wait("Delete sequence notes?", since=mark)
        time.sleep(0.3)
        pane = [row.split("││")[-1].rstrip("│ ") for row in d.screen() if "││" in row]
        screen = " ".join(" ".join(pane).split())
        held = f"Note ch{ram[0x10] + 1} #{ram[0x24 + 3]} hold (Program 1 unverified)"
        assert held in screen, held + "\n" + "\n".join(d.screen())
        print(f"ok: unverified, Delete's list keeps the hold: {held}")
        d.pick("Cancel")


if __name__ == "__main__":
    main()

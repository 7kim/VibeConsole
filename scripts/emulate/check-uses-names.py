# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v7.9 ticket 55: the real binary with the Akai emulator's verified program names a pad in
Delete's list of uses by its own name. Run: uv run scripts/emulate/check-uses-names.py

Checks: deleting saved sequence notes, run by the program's first pad, asks "Used by: Program 1
Bank A Pad 1", with no "unverified" label; Cancel leaves mappings.json unchanged. Both emulators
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
    config = {"version": 11, "vars": [], "mappings": [pad], "profiles": [], "lock": None, "favourites": [],
              "sequences": [{"name": "notes", "sequence": "prompts:prompt:plan:claude:paste"}],
              "step_sequences": []}
    with Drive(akai=True, xbox=True, files={"mappings.json": config}) as d:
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
        assert "Used by: Program 1 Bank A Pad 1" in screen, "\n".join(d.screen())
        assert "unverified" not in screen, "\n".join(d.screen())
        print("ok: Delete's list names the pad Bank A Pad 1 on the verified program")
        d.pick("Cancel")
        time.sleep(0.3)
        assert saved.read_bytes() == before, "Cancel changed mappings.json"
        assert json.loads(before)["sequences"], "notes is still saved"
        print("ok: Cancel changes nothing")


if __name__ == "__main__":
    main()

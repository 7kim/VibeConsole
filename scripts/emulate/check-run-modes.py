# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v9 ticket 12: on the real binary, the Akai's program changes while Configure is open and it stays
open; Practice lists presses of both controllers and sends no key. Ticket 125: the journal lines
(journal.log beside output.log) say why each mode changed.
Run: uv run scripts/emulate/check-run-modes.py (VIBECONSOLE_BINARY=… for the installed build)

In drive.py's sandbox (--emulated, bwrap; both emulators; keys go to output.log).
"""
from pathlib import Path
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from akai import Akai  # noqa: E402
from drive import Drive  # noqa: E402
from run import mapping  # noqa: E402


SECOND = "VSCode"  # its name on the emulated Akai


def pad(program, keys):
    with Akai() as a:
        a.program(program)
        return mapping(program - 1, "Bank A Pad 1", "note", a.ram[0x10] + 1, a.ram[0x24], keys, "tap")


def see(d, text, seconds=8):
    deadline = time.monotonic() + seconds
    while text not in " ".join(" ".join(d.screen()).split()):
        assert time.monotonic() < deadline, f"{text!r} not on:\n" + "\n".join(d.screen())
        time.sleep(0.05)


def main():
    saved = [pad(1, "F5"), pad(2, "F9"), mapping(239, "A", "button", 1, 0, "Ctrl+S", "tap")]
    with Drive(akai=True, xbox=True, mappings=saved, size=(160, 40)) as d:
        see(d, "Detected Program 1", 20)
        see(d, "RUNNING")
        d.type("2")
        d.pick("/configure")
        time.sleep(1.5)
        rows = d.screen()
        d.akai.program(2)
        see(d, SECOND + " (hardware/RAM verified)", 15)
        assert "Learn" in " ".join(d.screen()), "\n".join(d.screen())
        assert "PAUSED" not in " ".join(d.screen()), "\n".join(d.screen())
        cursor = [next(r for r in rows if "> " in r).split("> ")[1][:20] for rows in (rows, d.screen())]
        assert cursor[0] == cursor[1], cursor
        print("ok: Configure stayed open, on the same row, for Program 2")
        keys = d.keys_during(lambda: d.akai.pad(1))
        assert any("F9" in k for k in keys), keys
        print("ok: Pad 1 there fires Program 2's F9:", keys)
        d.type("esc")
        time.sleep(1)

        d.type("5")
        d.pick("/practice")
        see(d, "what it would do is listed")

        def presses():
            d.akai.pad(1)
            time.sleep(0.3)
            d.xbox.tap("A")
            time.sleep(0.5)
        d.no_keys_during(presses, what="Practice")
        see(d, "Program 2 · F9")
        see(d, "Xbox controller · Ctrl+S")
        print("ok: Practice lists both presses and sends no key")
        d.type("esc")
        see(d, "RUNNING")
        keys = d.keys_during(lambda: d.akai.pad(1))
        assert any("F9" in k for k in keys), keys
        print("ok: after Back, Pad 1 fires again")

        changes = [l.removeprefix("Mode: ").split(" | ")[0] for l in d.recorded("journal.log") if l.startswith("Mode: ")]
        print("\n".join(changes))
        for change in changes:
            assert change.endswith(")"), f"no cause: {change}"
        for wanted in (
            "(Program 1 detected)",
            "running → configuring (/configure opened)",
            "configuring → configuring (the Akai's program changed)",
            "configuring → configuring (Program 2 detected)",
            "configuring → running (/configure closed)",
            "running → practicing (/practice opened)",
            "practicing → running (/practice closed)",
        ):
            assert any(wanted in change for change in changes), wanted
        print("ok: each mode change says why")


main()

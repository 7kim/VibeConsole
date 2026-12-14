# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v7.9 ticket 206: the real binary's menu command errors name their stage.
Run: uv run scripts/emulate/check-menu-errors-stage.py (VIBECONSOLE_BINARY=… for the installed build)

Checks, in drive.py's sandbox (--emulated, bwrap; both emulators, nothing pressed, no device written):
with the run's mappings.json made unparsable, 5 Devices › /prog-select (Xbox) (command 19) and
2 Mappings › Reload from disk (command 25) each pause with "PAUSED (file I/O failed)" and say
"file I/O: …", never "operation failed"; with the file restored and the save's staging files
blocked, 5 Devices › /program-name (Xbox) (command 20) does the same. The config is unchanged.
Then, running again: the Akai going away while the Xbox runs shows "Error: MIDI input: device
disconnected"; with the Akai alone, the same error while it waits for the device ("RUNNING
(detecting program; actions inactive)"): a disconnect is a reconnect, not a pause.
"""
from pathlib import Path
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from drive import Drive  # noqa: E402

FILES = ["settings.json", "devices.json", "lights.json", "mappings.json", "agents.json"]


def flat(d):
    return " ".join(" ".join(d.screen()).split())


def failed(d, name):
    """The command's failure: its dialog names file I/O; after Back, the pause names it."""
    d.wait("Operation failed: file I/O", 8)
    screen = flat(d)
    assert "operation failed:" not in screen.lower().replace("operation failed: file i/o", ""), screen
    d.type("enter")  # Back
    time.sleep(0.5)
    d.wait("PAUSED (file I/O failed)", 5)
    print(f"ok: {name}: 'Operation failed: file I/O: …', then PAUSED (file I/O failed)")


def main():
    with Drive(akai=True, xbox=True, size=(160, 40)) as d:
        d.wait("1 Live", 15)
        config = d.run.dir / ".config/vibeconsole"
        mappings = config / "mappings.json"
        good = mappings.read_text()
        mappings.write_text("{ not json")
        d.type("5")
        d.pick("/prog-select (Xbox)")
        failed(d, "19 /prog-select (Xbox), mappings.json unparsable")
        d.type("2")
        d.pick("Reload from disk")
        failed(d, "25 Reload from disk, mappings.json unparsable")
        mappings.write_text(good)
        before = {f: (config / f).read_bytes() for f in FILES if (config / f).exists()}
        staging = [config / f"{f}.tmp" for f in FILES]
        for s in staging:
            s.mkdir()
        d.type("5")
        d.pick("/program-name (Xbox)")
        d.type("enter")  # Program 1
        time.sleep(0.5)
        d.type("Browser", "enter")
        failed(d, "20 /program-name (Xbox), the save's staging files blocked")
        for s in staging:
            s.rmdir()
        after = {f: (config / f).read_bytes() for f in FILES if (config / f).exists()}
        assert after == before, "the config changed"
        print("ok: the config is unchanged")
        # With the Xbox still there, losing the Akai keeps the run going; the error names it.
        d.type("1")
        d.pick("Resume")
        time.sleep(2)
        mark = d.mark()
        d.akai.close()
        d.wait("MIDI input: device disconnected", 10, since=mark)
        print("ok: Akai lost while the Xbox runs: 'Error: MIDI input: device disconnected'")
    # The Akai alone: a disconnect waits for it (reconnect), naming MIDI input; no pause.
    with Drive(akai=True, size=(160, 40)) as d:
        d.wait("RUNNING", 15)
        time.sleep(1)
        mark = d.mark()
        d.akai.close()
        d.wait("MIDI input: device disconnected", 10, since=mark)
        time.sleep(1)
        assert "actions inactive" in flat(d), flat(d)
        print("ok: the Akai alone, lost while running: 'Error: MIDI input: device disconnected', "
              "RUNNING (detecting program; actions inactive)")

if __name__ == "__main__":
    main()

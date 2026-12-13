# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v7.9 ticket 96: the real binary with the Xbox emulator, before any focus report (the PTY sends
none and the sandbox has no window extension): after an Xbox press the hint line ends with
"menus: unavailable (no focus report)"; the terminal's first focus report (ESC [ I) takes it away.
Run: uv run scripts/emulate/check-menus-unavailable-hint.py (VIBECONSOLE_BINARY=… for the installed build)

Paused the whole time, so no mapping fires; isolated by drive.py (--emulated, bwrap, recorded keys).
"""
from pathlib import Path
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from drive import Drive  # noqa: E402

NOTE = "menus: unavailable (no focus report)"


def main():
    with Drive(xbox=True, size=(220, 30)) as d:
        d.run.xbox_ready(d.xbox)
        d.pick("Pause")
        d.wait("▶ Resume")
        assert not any(NOTE in r for r in d.screen()), "\n".join(d.screen())
        print("ok: no note before an Xbox press")
        d.no_keys_during(lambda: (d.xbox.tap("X"), d.wait(NOTE)), what="the paused X press")
        row = next(r for r in d.screen() if NOTE in r)
        assert row.rstrip().endswith(NOTE), row
        print(f"ok: after an Xbox press the hint line ends with the note: {row.strip()}")
        d.type("\x1b[I")  # the terminal reports focus
        deadline = time.monotonic() + 5
        while any(NOTE in r for r in d.screen()):
            assert time.monotonic() < deadline, "note still shown:\n" + "\n".join(d.screen())
            time.sleep(0.05)
        print("ok: the first focus report takes the note away")
        print("ok: no key recorded for the X press")


if __name__ == "__main__":
    main()

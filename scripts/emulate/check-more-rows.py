# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v7.9 ticket 313: on a short terminal the real binary's /configure › Action family list says
rows are hidden below ("↓ N more"), and above ("↑ N more") once Voice, near the end, is reached.
Run: uv run scripts/emulate/check-more-rows.py (VIBECONSOLE_BINARY=… for the installed build)

The Xbox emulator is isolated (drive.py: --emulated, bwrap, recorded keys); nothing is saved and
no key fires.
"""
from pathlib import Path
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from drive import Drive  # noqa: E402


def main():
    with Drive(xbox=True, size=(110, 24)) as d:
        time.sleep(3)
        saved = d.run.dir / ".config/vibeconsole/mappings.json"
        before = saved.read_bytes() if saved.exists() else None
        d.type("/configure", "enter")
        d.pick("/configure")
        d.pick("Learn an Xbox button")
        d.wait("press then release one control")
        d.xbox.tap("Y")
        d.pick("Use observed control")
        d.pick("Layer 2 (while LB is held)")
        d.wait("Action family")
        time.sleep(0.3)
        top = "\n".join(d.screen())
        assert "↓ " in top and " more" in top and "↑ " not in top, top
        assert "Voice" not in top, top
        print("ok: Action family opens with '↓ N more' and Voice hidden")
        for _ in range(40):  # move down until the cursor sits on Voice
            if any("> Voice" in r for r in d.screen()):
                break
            d.type("down")
            time.sleep(0.1)
        bottom = "\n".join(d.screen())
        assert "> Voice" in bottom and "↑ " in bottom, bottom
        print("ok: moving down reaches Voice, with '↑ N more' above")
        d.type("escape", "escape", "escape")
        time.sleep(0.5)
        after = saved.read_bytes() if saved.exists() else None
        assert after == before, "mappings.json changed"
        print("ok: nothing saved")


if __name__ == "__main__":
    main()

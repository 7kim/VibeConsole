# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v7.9 ticket 315: the real binary tells a tap-only Xbox button config once that a hold locks.
Run: uv run scripts/emulate/check-xbox-lock-notice.py (VIBECONSOLE_BINARY=… for the installed build)

Checks, in drive.py's sandbox (--emulated, bwrap; no emulator started, nothing sent): a config from
before the update (settings.json v7) with only the Xbox button's tap mapped shows the notice at start
and saves settings.json with seen_xbox_lock true; started again from that saved config, no notice;
one with its hold mapped, or nothing mapped, shows none.
"""
from pathlib import Path
import json
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from drive import Drive  # noqa: E402
from run import ROOT, mapping  # noqa: E402

GAMEPAD, XBOX = 239, 10  # mappings::GAMEPAD_CONTEXT, gamepad::BUTTONS' Xbox
NOTICE = "holding it 1 s now locks the profile"


def press(label, direction):
    m = mapping(GAMEPAD, label, "button", 1, XBOX, "F6", "tap")
    m["direction"] = direction  # 0 tap, 2 hold (gamepad::Press)
    return m


def v7_settings():
    """The shipped settings.json as the build before this ticket wrote it."""
    settings = json.loads((ROOT / "core/defaults/settings.json").read_text())
    del settings["seen_xbox_lock"]
    return settings | {"version": 7}


def start(mappings, settings):
    """Start, wait for the menu, return (screen text, saved settings.json)."""
    saved_mappings = {"version": 7, "vars": [], "profiles": [], "lock": None, "favourites": [], "sequences": [],
                      "mappings": mappings}  # version 7: the first that saves a hold
    with Drive(files={"mappings.json": saved_mappings, "settings.json": settings}, size=(220, 30)) as d:
        d.wait("1 Live", 15)
        time.sleep(1)  # the start's notices are drawn
        screen = "\n".join(d.screen())
        saved = json.loads((d.run.dir / ".config/vibeconsole/settings.json").read_text())
    return screen, saved


def main():
    tap_only = [press("Xbox tap", 0)]
    screen, saved = start(tap_only, v7_settings())
    assert NOTICE in " ".join(screen.split()), f"no notice for a tap-only config:\n{screen}"
    assert saved["seen_xbox_lock"] is True and saved["version"] == 8, saved
    print("ok: tap only, first start after the update: notice shown, seen_xbox_lock saved")
    screen, _ = start(tap_only, saved)
    assert NOTICE not in " ".join(screen.split()), f"shown again:\n{screen}"
    print("ok: tap only, next start: no notice")
    for name, mappings in [("hold mapped", [press("Xbox tap", 0), press("Xbox hold", 2)]), ("nothing mapped", [])]:
        screen, saved = start(mappings, v7_settings())
        assert NOTICE not in " ".join(screen.split()), f"{name}: notice shown:\n{screen}"
        assert saved["seen_xbox_lock"] is True, saved
        print(f"ok: {name}: no notice")


if __name__ == "__main__":
    main()

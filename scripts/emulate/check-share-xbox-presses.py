# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v7.9 ticket 31: Share and the Xbox button take a tap, hold and double-tap on the real binary.
Run: uv run scripts/emulate/check-share-xbox-presses.py (VIBECONSOLE_BINARY=… for the installed build)

Checks, with the Xbox emulator in drive.py's sandbox (keys recorded to output.log, none sent):
Share's and the Xbox button's tap, hold and double-tap each record their own key once; with a
custom hold the Xbox button's one-second hold records it and never locks; with only a tap, the tap
records and a one-second hold locks the profile; Xbox + D-pad right cycles to the next profile.
"""
from pathlib import Path
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from drive import Drive  # noqa: E402
from run import mapping  # noqa: E402

GAMEPAD, XBOX, SHARE = 239, 10, 133  # mappings::GAMEPAD_CONTEXT, gamepad::BUTTONS' Xbox, gamepad::SHARE


def press(label, id, direction, key):
    m = mapping(GAMEPAD, label, "button", 1, id, key, "tap")
    m["direction"] = direction  # 0 tap, 2 hold, 3 double-tap (gamepad::Press)
    return m


def config(mappings):  # version 7: the first that saves a hold or double-tap
    return {"version": 7, "vars": [], "lock": None, "favourites": [], "sequences": [], "mappings": mappings,
            "profiles": [{"name": "Editor", "apps": ["org.gnome.TextEditor.desktop"], "mappings": []}]}


def keys(d, gesture):
    return [line.split()[1] for line in d.keys_during(gesture, settle=0.8) if line.endswith(" down")]


def tap(d, button, hold=0.05):
    d.xbox.tap(button, hold=hold)


def double(d, button):
    tap(d, button)
    time.sleep(0.1)
    tap(d, button)


def main():
    every = [press("Xbox Share", SHARE, 0, "F3"), press("Xbox Share hold", SHARE, 2, "F4"),
             press("Xbox Share double-tap", SHARE, 3, "F5"), press("Xbox Xbox", XBOX, 0, "F6"),
             press("Xbox Xbox hold", XBOX, 2, "F7"), press("Xbox Xbox double-tap", XBOX, 3, "F8")]
    with Drive(xbox=True, files={"mappings.json": config(every)}) as d:
        d.wait("Xbox controller")
        time.sleep(3)
        for button, (t, h, dbl) in (("Share", ("F3", "F4", "F5")), ("Xbox", ("F6", "F7", "F8"))):
            assert keys(d, lambda: tap(d, button)) == [f"KEY_{t}"], button
            assert keys(d, lambda: tap(d, button, hold=0.6)) == [f"KEY_{h}"], button
            assert keys(d, lambda: double(d, button)) == [f"KEY_{dbl}"], button
            print(f"ok: {button}'s tap, hold and double-tap record {t}, {h} and {dbl}, once each")
        mark = d.mark()
        assert keys(d, lambda: tap(d, "Xbox", hold=1.2)) == ["KEY_F7"]
        assert b"Locked on" not in d.run.data[mark:], "a custom hold replaces the lock"
        print("ok: with a custom hold, a one-second Xbox hold records F7 and never locks")
    with Drive(xbox=True, files={"mappings.json": config([press("Xbox Xbox", XBOX, 0, "F6")])}) as d:
        d.wait("Xbox controller")
        time.sleep(3)
        assert keys(d, lambda: tap(d, "Xbox", hold=1.2)) == ["KEY_F6"]
        d.wait("Locked on Default")
        print("ok: with only a tap, the tap records F6 and a one-second hold locks the profile")
        mark = d.mark()

        def cycle():
            d.xbox.press("Xbox")
            time.sleep(0.1)
            d.xbox.dpad("right")
            time.sleep(0.1)
            d.xbox.dpad(None)
            d.xbox.release("Xbox")

        cycle()
        d.wait("Editor", since=mark)
        print("ok: Xbox + D-pad right cycles to the next profile (Editor)")


if __name__ == "__main__":
    main()

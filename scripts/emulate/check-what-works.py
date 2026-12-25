# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v9 ticket 28: the real binary on a made-up GNOME and a made-up KDE session: 8 System › What
works here says per feature what works and why not, offers a step only where one helps, and
opening it runs nothing but reads (tools.log). Run: uv run scripts/emulate/check-what-works.py

Isolated: drive.py's --emulated and bwrap; every program call is recorded in tools.log, not run,
and answers.tsv holds what the desktop would answer.
"""
import json
import os
from pathlib import Path
import sys
import time

import pyte

sys.path.insert(0, str(Path(__file__).resolve().parent))
from drive import Drive  # noqa: E402

DBUS = ["gdbus", "call", "--session", "--dest", "org.freedesktop.DBus", "--object-path", "/org/freedesktop/DBus", "--method"]
NAMES = "(['org.freedesktop.Notifications', 'org.freedesktop.secrets'],)"
# What a read looks like in tools.log; anything else would be a launch or a change.
READS = ('"gsettings", "get"', '"gsettings", "list-recursively"', '"org.freedesktop.DBus.Properties.Get"',
         '"org.freedesktop.DBus.NameHasOwner"', '"org.freedesktop.DBus.ListNames"',
         '"org.freedesktop.DBus.ListActivatableNames"', '"org.freedesktop.DBus.GetNameOwner"',
         '"org.vibeconsole.Windows.', '"org.gnome.ScreenSaver.GetActive"', '"is-enabled"', '"gio", "mime"',
         '"list", "source-outputs"', '"herdr-core", "events"', '"logirgb", "profiles"', '"busctl"', '"lsusb"')


def page(desktop, extension):
    """Every row of the page on `desktop`, and what ran while it was open."""
    os.environ["XDG_CURRENT_DESKTOP"] = desktop
    with Drive(akai=True, xbox=True, size=(150, 45)) as d:
        folder = Path(d.run.dir)
        answers = {tuple(DBUS + ["org.freedesktop.DBus.NameHasOwner", "org.vibeconsole.Windows"]): f"({extension},)",
                   tuple(DBUS + ["org.freedesktop.DBus.ListNames"]): NAMES}
        (folder / "answers.tsv").write_text("".join(f"{json.dumps(list(call))}\t{said}\n" for call, said in answers.items()))
        d.wait("Pads fire on their next press")
        d.type("8")
        time.sleep(1)
        tools = folder / "tools.log"
        before = len(tools.read_text().splitlines()) if tools.exists() else 0
        d.pick("What works here")
        d.wait("need a step (Enter offers it)", 15)
        # Fed once: Drive.screen() replays the whole output each time.
        stream, fed, rows = pyte.ByteStream(screen := pyte.Screen(*d.size)), 0, []
        for _ in range(110):
            data = d.run.data
            stream.feed(data[fed:])
            fed = len(data)
            shown = [row.rstrip() for row in screen.display]
            rows += [row for row in shown if row not in rows]
            if any("> Back" in row for row in shown):
                break
            os.write(d.run.master, b"\x1b[B")
            time.sleep(0.06)
        else:
            raise AssertionError("never reached Back:\n" + "\n".join(shown))
        ran = tools.read_text().splitlines()[before:]
        d.type("esc")
    changes = sorted({c for c in ran if not any(r in c for r in READS)})
    assert not changes, f"not a read: {changes}"
    return "\n".join(rows)


def main():
    seen = {"GNOME": page("GNOME", "true"), "KDE": page("KDE", "false")}
    if "-v" in sys.argv:
        print("\n".join(seen.values()))
    for desktop, said, there in [
        ("GNOME", "✓ App profiles follow the app in front", True),
        ("GNOME", "✓ Night light", True),
        ("GNOME", "this desktop is", False),
        ("KDE", "✗ App profiles follow the app in front: it needs the window extension, which is GNOME Shell's", True),
        ("KDE", "✗ Night light: it is GNOME's own, and this desktop is KDE", True),
        ("KDE", "Window extension off", False),
        *[(desktop, said, True) for desktop in seen for said in
          ("✓ Launch application", "✓ Wi-Fi", "✓ Notifications", "✓ rex", "✓ Xbox controller: connected", "── AI")],
    ]:
        assert (said in seen[desktop]) == there, f"{desktop}: {said!r} {'missing' if there else 'shown'}:\n{seen[desktop]}"
    print("PASS: GNOME and KDE each say what works; only reads were run")


if __name__ == "__main__":
    main()

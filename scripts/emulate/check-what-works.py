# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v9 ticket 28: the real binary on a made-up GNOME and a made-up KDE session: 8 System › What
works here says per feature what works and why not, offers a step only where one helps, and
opening it runs nothing but reads (tools.log). v9 ticket 175: `vibeconsole what-works`, piped, prints
the same rows beside that session, and runs only reads too. Run: uv run scripts/emulate/check-what-works.py

Isolated: drive.py's --emulated and bwrap; every program call is recorded in tools.log, not run,
and answers.tsv holds what the desktop would answer.
"""
import json
import os
import re
import subprocess
from pathlib import Path
import sys
import time

import pyte

sys.path.insert(0, str(Path(__file__).resolve().parent))
from drive import Drive  # noqa: E402
from run import BINARY, hide, without_bus  # noqa: E402

DBUS = ["gdbus", "call", "--session", "--dest", "org.freedesktop.DBus", "--object-path", "/org/freedesktop/DBus", "--method"]
NAMES = "(['org.freedesktop.Notifications', 'org.freedesktop.secrets'],)"
# What a read looks like in tools.log; anything else would be a launch or a change.
READS = ('"gsettings", "get"', '"gsettings", "list-recursively"', '"org.freedesktop.DBus.Properties.Get"',
         '"org.freedesktop.DBus.NameHasOwner"', '"org.freedesktop.DBus.ListNames"',
         '"org.freedesktop.DBus.ListActivatableNames"', '"org.freedesktop.DBus.GetNameOwner"',
         '"org.vibeconsole.Windows.', '"org.gnome.ScreenSaver.GetActive"', '"is-enabled"', '"gio", "mime"',
         '"list", "source-outputs"', '"herdr-core", "events"', '"logirgb", "profiles"', '"busctl"', '"lsusb"')


def page(desktop, extension):
    """The page's rows on `desktop`, and what `vibeconsole what-works` prints there."""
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
        # Fed once: Drive.screen() replays the whole output each time. The row the cursor is on,
        # from the first to Back: each of the page's rows once, in order.
        stream, fed, rows, at = pyte.ByteStream(screen := pyte.Screen(*d.size)), 0, [], None
        while not (rows and rows[-1] == "Back"):
            deadline = time.monotonic() + 3
            while True:
                data = d.run.data
                stream.feed(data[fed:])
                fed = len(data)
                now = [(y, row.split("││")[1].strip("│ ")[2:]) for y, row in enumerate(screen.display)
                       if "││ > " in row]
                if len(now) == 1 and now[0] != at:
                    break
                assert time.monotonic() < deadline, "the cursor didn't move:\n" + "\n".join(screen.display)
                time.sleep(0.02)
            at = now[0]
            rows.append(at[1])
            os.write(d.run.master, b"\x1b[B")
        ran = tools.read_text().splitlines()[before:]
        d.type("esc")
        only_reads(ran)
        files = snapshot(folder)
        before = len(tools.read_text().splitlines())
        done = subprocess.run([*hide(d.xbox.node), BINARY, "--emulated", str(folder), "what-works"],
                              capture_output=True, text=True, env=without_bus(TERM="xterm-256color"), timeout=30)
        assert done.returncode == 0 and not done.stderr, done
        ran = tools.read_text().splitlines()[before:]
        assert ran, "the command asked nothing"
        only_reads(ran)
        assert snapshot(folder) == files, "a config or state file changed"
    return rows, done.stdout


def snapshot(folder):
    """What is saved under the run's config and state folders."""
    return {str(f): f.read_bytes() for part in (".config", ".local") for f in (folder / part).rglob("*") if f.is_file()}


def only_reads(ran):
    changes = sorted({c for c in ran if not any(r in c for r in READS)})
    assert not changes, f"not a read: {changes}"


def same(desktop, rows, text):
    """The command's lines are the page's: the same features, marks, words and order."""
    assert not re.search(r"[\x00-\x09\x0b-\x1f\x7f]", text), f"control codes: {text!r}"
    version, counts, *lines = text.splitlines()
    assert version.startswith("vibeconsole "), version
    lines = [line for line in lines if line]
    for mark, said in zip("✓!✗", re.findall(r"\d+", counts), strict=True):
        assert sum(line.startswith(mark) for line in lines) == int(said), f"{mark}: {counts}"
    assert all((" → " in line) == line.startswith("!") for line in lines), text
    # The page wraps a long line over rows: without their spaces, the two are the same text.
    page, printed = (re.sub(r"\s", "", "".join(text)) for text in (rows, [line.split(" → ")[0] for line in lines]))
    assert page == printed + "RefreshBack", f"{desktop}: the page says\n{page}\nthe command\n{printed}"


def main():
    seen = {}
    for desktop, extension in (("GNOME", "true"), ("KDE", "false")):
        rows, text = page(desktop, extension)
        same(desktop, rows, text)
        seen[desktop] = text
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
    print("PASS: GNOME and KDE each say what works, the page and the command alike; only reads were run")


if __name__ == "__main__":
    main()

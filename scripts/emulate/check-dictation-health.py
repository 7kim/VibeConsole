# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v9 ticket 05: the real binary with both emulators: 8 System › Hold to talk › Dictation health
shows doctor's dictation lines, naming what it can't read, and opening it, Refresh and Back run
nothing but reads (tools.log). Run: uv run scripts/emulate/check-dictation-health.py

Isolated: drive.py's --emulated and bwrap; every program call is recorded in tools.log, not run.
"""
from pathlib import Path
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from drive import Drive  # noqa: E402

# What a read looks like in tools.log; anything else would be a launch, a quit or a change. The
# session's own polls (the window extension, the login service's state) are reads too.
READS = ('"gsettings", "get"', '"gsettings", "list-recursively"', '"org.freedesktop.DBus.Properties.Get"',
         '"list", "source-outputs"', '"org.freedesktop.DBus.NameHasOwner"', '"org.vibeconsole.Windows.Version"',
         '"org.vibeconsole.Windows.Focused"', '"org.vibeconsole.Windows.FocusedTitle"',
         '"org.gnome.ScreenSaver.GetActive"', '"is-enabled"', '"herdr-core", "events"')


def main():
    with Drive(akai=True, xbox=True, size=(120, 34)) as d:
        tools = Path(d.run.dir) / "tools.log"
        d.wait("Pads fire on their next press")
        before = tools.read_text().splitlines() if tools.exists() else []
        d.type("8")
        d.pick("Dictation health")
        d.wait("Last repair")
        time.sleep(0.5)
        shown = "\n".join(d.screen())
        d.type("enter")  # Refresh
        time.sleep(0.8)
        d.type("esc")
        time.sleep(0.5)
        after = tools.read_text().splitlines() if tools.exists() else []
        ran = after[len(before):]
        print(shown)
        print("--- run while the screen was open:")
        print("\n".join(sorted(set(ran))) or "(nothing)")
        for said in ["Dictation health", "uinput", "Dictation app: Wispr Flow", "Wispr Flow version:",
                     "Last repair: none in this session"]:
            assert said in shown, f"missing {said!r}"
        assert "unavailable" in shown, "nothing labelled unavailable in the sandbox"
        assert "Not ready:" in shown, "Flow is missing in the sandbox: not ready"
        changes = [c for c in ran if not any(r in c for r in READS)]
        assert not changes, f"not a read: {changes}"
        print("PASS: every field shown; only reads were run")


if __name__ == "__main__":
    main()

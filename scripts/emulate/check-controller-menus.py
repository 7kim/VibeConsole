# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v7.9 ticket 26: the real binary with the Xbox emulator, its screen in focus (the PTY sends the
terminal's focus report, ESC [ I), driven from the controller while paused. Run:
uv run scripts/emulate/check-controller-menus.py

Checks: RB and LB page the tabs; Ⓑ on the tab menu never quits; on /configure the D-pad moves
the cursor and A opens Learn an Xbox button; B held one second leaves Learn and Detect, a B tap
on Detect stays; B goes back from /configure; before any focus report a paused A shows the notice
naming both the terminal and the window extension (ticket 102); output.log records no key the whole time (no
mapping fired). Isolated: drive.py's --emulated, bwrap and recorded keys.
"""
from pathlib import Path
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from drive import Drive  # noqa: E402


def main():
    with Drive(xbox=True) as d:
        d.run.xbox_ready(d.xbox)
        d.pick("Pause")
        d.wait("▶ Resume")

        def on_screen(text, seconds=5):
            deadline = time.monotonic() + seconds
            while not any(text in row for row in d.screen()):
                assert time.monotonic() < deadline, f"{text!r} not on screen:\n" + "\n".join(d.screen())
                time.sleep(0.05)

        def gone(text, seconds=5):
            deadline = time.monotonic() + seconds
            while any(text in row for row in d.screen()):
                assert time.monotonic() < deadline, f"{text!r} still on screen:\n" + "\n".join(d.screen())
                time.sleep(0.05)

        def cursor():
            return next((r for r in d.screen() if "> " in r), "")

        def unavailable():
            """Ticket 102: no focus report and no window extension in the sandbox: a paused A says why."""
            d.xbox.tap("A")
            on_screen("neither this terminal nor the window")
            print("ok: a paused A before any focus report names the terminal and the window extension")

        def focused():
            """Every controller step while the screen has focus; keys_during counts from before the focus report."""
            d.type("\x1b[I")  # the terminal reports focus
            time.sleep(0.3)

            d.xbox.tap("RB")
            on_screen("[2 Mappings]")
            d.xbox.tap("LB")
            on_screen("[1 Live]")
            print("ok: RB and LB page the tabs while paused")

            d.xbox.tap("B")
            on_screen("Ⓑ doesn't quit")
            print("ok: Ⓑ on the tab menu never quits")

            d.type("/configure", "enter")
            d.pick("/configure")
            on_screen("Learn an Xbox button")
            first = cursor()
            for _ in range(12):  # the D-pad moves down to the row, A opens it
                if "> Learn an Xbox button" in cursor():
                    break
                before = cursor()
                d.xbox.dpad("down")
                d.xbox.dpad(None)
                deadline = time.monotonic() + 3
                while cursor() == before:
                    assert time.monotonic() < deadline, "the D-pad didn't move the cursor"
                    time.sleep(0.05)
            assert "> Learn an Xbox button" in cursor(), "\n".join(d.screen())
            assert cursor() != first
            d.xbox.tap("A")
            on_screen("press then release one control")
            print("ok: the D-pad moved to Learn an Xbox button and A opened it")
            d.xbox.press("B")
            time.sleep(1.3)
            d.xbox.release("B")
            gone("press then release one control")
            on_screen("Learn an Xbox button")
            print("ok: B held one second left Learn an Xbox button")
            d.xbox.tap("B")
            gone("Learn an Xbox button")
            print("ok: B went back from /configure to the tabs")

            d.type("/detect", "enter")
            d.pick("/detect")
            on_screen("Right stick x")
            d.xbox.tap("B")  # a tap is shown, never leaves
            time.sleep(1.3)
            on_screen("Right stick x")
            d.xbox.press("B")
            time.sleep(1.3)
            d.xbox.release("B")
            gone("Right stick x")
            print("ok: on Detect a B tap stays; B held one second left")

        keys = d.keys_during(unavailable)
        assert keys == [], f"output.log recorded {keys} while paused"
        keys = d.keys_during(focused)
        assert keys == [], f"output.log recorded {keys}, not nothing"
        print("ok: output.log recorded no key: no mapping fired while the screen had focus")

        # Focus lost (ESC [ O) and running again: A is an ordinary control, its built-in Enter.
        d.type("\x1b[O", "1")
        d.pick("Resume")
        d.wait("❚❚ Pause")
        time.sleep(0.5)
        d.xbox.tap("A")
        d.wait_recorded("key KEY_ENTER up")
        print("ok: focus lost, A fired its own mapping (Enter recorded)")


if __name__ == "__main__":
    main()

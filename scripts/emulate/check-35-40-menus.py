# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v7.9 ticket 312: after the PR stack (411–414) moved the terminal code, the real binary still
reaches ticket 35's Tell an agent and ticket 40's Add a button device.
Run: uv run scripts/emulate/check-35-40-menus.py (VIBECONSOLE_BINARY=… for the installed build)

Checks: /configure on a learned Xbox button saves Tell an agent (claude, review, dictation only)
to the run's own mappings.json; 5 Devices › Add a button device, with no button input in the
sandbox, is refused with its stage named and saves nothing. The Xbox emulator is isolated (drive.py: --emulated,
bwrap, recorded keys); no Flow starts and no key fires.
"""
from pathlib import Path
import json
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from drive import Drive  # noqa: E402
from run import saved_mappings  # noqa: E402


def main():
    with Drive(xbox=True) as d:
        time.sleep(3)
        saved = d.run.dir / ".config/vibeconsole/mappings.json"

        def tell_agent():
            d.type("/configure", "enter")
            d.pick("/configure")
            d.pick("Learn an Xbox button")
            d.wait("press then release one control")
            d.xbox.tap("Y")
            d.pick("Use observed control")
            d.pick("Layer 2 (while LB is held)")
            d.pick("Voice (Hold to talk and Tell an agent)")
            d.pick("Tell an agent (Wispr Flow)")
            d.wait("who receives the words?")
            d.pick("claude")
            d.pick("Review with A / B")
            d.pick("Dictation only")
            d.pick("Pressed")
            d.wait("Tell an agent")
            d.pick("Save and finish")
            time.sleep(0.5)

        d.no_keys_during(tell_agent, what="configuring Tell an agent")
        actions = [m["action"] for m in saved_mappings(saved)]
        told = [a for a in actions if "claude" in str(a) and ("tell" in str(a).lower() or "agent" in str(a).lower())]
        assert told, f"no Tell an agent saved: {actions}"
        print(f"ok: /configure saved Tell an agent for claude: {told[0]}")

        before = saved.read_bytes()

        # The sandbox shows no button input (the gamepad is never one), so Add is refused with
        # its stage named, and nothing is saved (AGENTS.md: errors name their stage).
        def add_device():
            d.type("5")
            mark = d.mark()
            d.pick("Add a button device")
            d.wait("validation: no readable USB or Bluetooth button device found", since=mark)
            d.wait("Saved configuration preserved; held keys released; paused.", since=mark)

        d.no_keys_during(add_device, what="Add a button device")
        assert saved.read_bytes() == before, "Add a button device changed mappings.json"
        print("ok: with no button input, Add a button device names its stage, pauses and saves nothing")


if __name__ == "__main__":
    main()

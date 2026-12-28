# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v9 tickets 137, 181 and 182: the real binary brings T3 Code to the front, then sends its button's key.
Run: uv run scripts/emulate/check-t3-front.py (VIBECONSOLE_BINARY=… for the installed build)

Checks, in drive.py's sandbox (--emulated, bwrap; the Xbox emulator; keys go to output.log): Y runs
T3 Code's chat.new, bound to Ctrl+N in the sandbox's own T3 key file. The window extension (gdbus)
is answered from answers.tsv. Minimized or behind: State, then Apply restore, then Focused, then the
key. In front: Apply count instead. Two windows, focus that never comes and an unreadable answer
send nothing, and the screen says why. Closed: three quick presses launch its entry once, no key is
sent, and the next press sends it; one that never opens is given up after 20 seconds.
"""
import json
from pathlib import Path
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from drive import Drive  # noqa: E402
from run import mapping  # noqa: E402

Y, PROGRAM_1 = 3, 239  # gamepad::BUTTONS, mappings::xbox_context(1, 1)
T3, EDITOR = "com.t3tools.T3Code.desktop", "org.gnome.TextEditor.desktop"
WHY = "T3 Code wasn't brought to the front ("


def call(method, *args):
    return ["gdbus", "call", "--session", "--timeout", "2", "--dest", "org.vibeconsole.Windows",
            "--object-path", "/org/vibeconsole/Windows", "--method", f"org.vibeconsole.Windows.{method}", *args]


def main():
    button = mapping(PROGRAM_1, "Y", "button", 1, Y, None, "trigger", "t3:chat.new")
    with Drive(xbox=True, mappings=[button], size=(160, 40)) as d:
        keys = d.run.dir / ".t3/userdata/keybindings.json"
        keys.parent.mkdir(parents=True)
        keys.write_text('[{"key":"mod+n","command":"chat.new"}]')
        answers = d.run.dir / "answers.tsv"
        entry = d.run.dir / ".local/share/applications" / T3  # HOME is the run's folder
        entry.parent.mkdir(parents=True, exist_ok=True)
        entry.write_text("[Desktop Entry]\nType=Application\nName=T3 Code\nExec=true\n")

        def answer(state, windows, focused):
            replies = [(call("State", T3), f"('{state}',)"), (call("Apply", T3, "restore"), f"(uint32 {windows},)"),
                       (call("Apply", T3, "count"), f"(uint32 {windows},)"), (call("Focused"), focused)]
            answers.write_text("".join(f"{json.dumps(c)}\t{r}\n" for c, r in replies))

        answer("none", 0, "('',)")
        d.wait("RUNNING", 20)
        time.sleep(1)
        front = f"('{T3}',)"
        for state, windows, focused, says in [
                ("minimized", 1, front, None), ("background", 1, front, None), ("focused", 1, front, None),
                ("focused", 2, front, WHY + "it has 2 windows"),
                ("background", 1, f"('{EDITOR}',)", WHY + "its window didn't take focus"),
                ("minimized", 1, "garbage", WHY + "focused app unavailable")]:
            answer(state, windows, focused)
            time.sleep(1)  # the status refresh sees the new app too
            mark = d.mark()
            sent = d.keys_during(lambda: d.xbox.tap("Y"), 2)
            d.wait(says or "T3 Code: chat.new (Ctrl+N)", 3, since=mark)
            assert bool(sent) == (says is None), f"{state} {focused}: sent {sent}"
            assert says or {"key KEY_LEFTCTRL down", "key KEY_N down"} <= set(sent), sent
            print(f"ok: {state}, {windows} window(s), {focused}: {says or 'Ctrl+N sent'}")

        def launches():
            return [c for c in map(json.loads, d.recorded("tools.log")) if c[-2:] == ["launch", str(entry)]]

        def quick():
            for _ in range(3):
                d.xbox.tap("Y")

        answer("none", 0, "('',)")
        time.sleep(1)
        mark = d.mark()

        def closed():
            quick()
            deadline = time.monotonic() + 5
            while not launches():
                assert time.monotonic() < deadline, d.recorded("tools.log")
                time.sleep(0.05)
            time.sleep(1)
            answer("background", 1, front)

        sent = d.keys_during(closed, 3)
        d.wait("Started T3 Code, it wasn't running", 5, since=mark)
        assert not sent and len(launches()) == 1, (sent, launches())
        print("ok: closed: three quick presses started it once and sent no key")
        sent = d.keys_during(lambda: d.xbox.tap("Y"), 2)
        assert {"key KEY_LEFTCTRL down", "key KEY_N down"} <= set(sent), sent
        print("ok: pressed again: Ctrl+N sent")
        answer("none", 0, "('',)")
        time.sleep(1)
        mark = d.mark()
        sent = d.keys_during(lambda: d.xbox.tap("Y"), 2)
        d.wait("its window didn't open within 20 seconds; nothing sent", 25, since=mark)
        assert not sent and len(launches()) == 2, (sent, launches())
        print("ok: it never opened: given up after 20 seconds, no key")


if __name__ == "__main__":
    main()

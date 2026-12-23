# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v9 ticket 137: the real binary sends a T3 Code button's key only while T3 Code is in front.
Run: uv run scripts/emulate/check-t3-front.py (VIBECONSOLE_BINARY=… for the installed build)

Checks, in drive.py's sandbox (--emulated, bwrap; the Xbox emulator; keys go to output.log): Y runs
T3 Code's chat.new, bound to Ctrl+N in the sandbox's own T3 key file. The focus probe (gdbus) is
answered from answers.tsv: T3 Code's own entry and its AppImage one get the key; Text Editor, no
app and an unreadable answer get nothing, and the screen says why.
"""
import json
from pathlib import Path
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from drive import Drive  # noqa: E402
from run import mapping  # noqa: E402

Y, PROGRAM_1 = 3, 239  # gamepad::BUTTONS, mappings::xbox_context(1, 1)
FOCUSED = json.dumps(["gdbus", "call", "--session", "--timeout", "2", "--dest", "org.vibeconsole.Windows",
                      "--object-path", "/org/vibeconsole/Windows", "--method", "org.vibeconsole.Windows.Focused"])
AWAY = "T3 Code isn't focused; nothing sent"


def main():
    button = mapping(PROGRAM_1, "Y", "button", 1, Y, None, "trigger", "t3:chat.new")
    with Drive(xbox=True, mappings=[button], size=(160, 40)) as d:
        keys = d.run.dir / ".t3/userdata/keybindings.json"
        keys.parent.mkdir(parents=True)
        keys.write_text('[{"key":"mod+n","command":"chat.new"}]')
        answers = d.run.dir / "answers.tsv"
        answers.write_text(f"{FOCUSED}\t('',)\n")
        d.wait("RUNNING", 20)
        time.sleep(1)
        for reply, says in [("('com.t3tools.T3Code.desktop',)", None),
                            ("('org.gnome.TextEditor.desktop',)", AWAY),
                            ("('appimagekit_99c9-T3_Code__Nightly_.desktop',)", None),
                            ("('',)", AWAY),
                            ("garbage", "focused app unavailable")]:
            answers.write_text(f"{FOCUSED}\t{reply}\n")
            time.sleep(1)  # the status refresh sees the new app too
            mark = d.mark()
            sent = d.keys_during(lambda: d.xbox.tap("Y"), 1)
            d.wait(says or "T3 Code: chat.new (Ctrl+N)", 3, since=mark)
            assert bool(sent) == (says is None), f"{reply}: sent {sent}"
            assert says or {"key KEY_LEFTCTRL down", "key KEY_N down"} <= set(sent), sent
            print(f"ok: {reply}: {says or 'Ctrl+N sent'}")


if __name__ == "__main__":
    main()

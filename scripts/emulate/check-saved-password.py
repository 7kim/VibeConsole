# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v9 ticket 01: the real binary with both emulators (Resume needs the Akai): a test password typed by key steps on
L1+R1 is moved from 8 System › Saved passwords, then L1+R1 asks for the PIN and types it. Run:
uv run scripts/emulate/check-saved-password.py

Checks: the move asks for a PIN twice and cleans a hand-made backup; L1+R1 asks for the PIN, its
presses fire nothing, the password is typed, the next press needs no PIN; a window that isn't
allowed types nothing; a pause asks again; a wrong PIN says how long to wait. Then no file of the
run (config, history, backup, output.log, tools.log, the --record file) and no screen holds the
password, its keys or the PIN's presses. Isolated: drive.py's --emulated, bwrap, recorded keys and
an in-memory password store; the desktop's answers come from answers.tsv.
"""
import json
from pathlib import Path
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from drive import Drive  # noqa: E402
from run import mapping  # noqa: E402

US = "\x1f"
TEXT = "Test7pass!"
CHORDS = ["Shift+T", "E+S", "T", "7", "P", "A", "S", "S", "Shift+1"]
PIN = ["A", "B", "X", "Y", "A", "B"]
APP = "org.vibeconsole.Allowed.desktop"


def rust(args):
    """`args` as tools.log writes them."""
    return "[" + ", ".join('"' + a.replace("\\", "\\\\").replace('"', '\\"') + '"' for a in args) + "]"


def answers(directory, app, locked=False):
    """What the desktop says from now on: the window in front, the lock, the layout."""
    call = ["gdbus", "call", "--session"]
    windows = [c for c in (directory / "tools.log").read_text().splitlines() if "Windows.Focused\"]" in c]
    lines = [f"{windows[0]}\t('{app}',)"] if windows else []
    saver = [*call, "--timeout", "2", "--dest", "org.gnome.ScreenSaver", "--object-path", "/org/gnome/ScreenSaver",
             "--method", "org.gnome.ScreenSaver.GetActive"]
    lines.append(f"{rust(saver)}\t({str(locked).lower()},)")
    layout = ["gsettings", "get", "org.gnome.desktop.input-sources", "sources"]
    lines.append(f"{rust(layout)}\t[('xkb', 'us')]")
    part = directory / "answers.part"
    part.write_text("\n".join(lines) + "\n")
    part.rename(directory / "answers.tsv")


def main():
    spelled = "sequence:" + US.join(f"keys:{c}" for c in CHORDS)
    rb = mapping(238, "Xbox RB", "button", 1, 5, None, "trigger", spelled)
    with Drive(akai=True, xbox=True, mappings=[rb], command=("--record", "/tmp/vibeconsole-record-check")) as d:
        run = d.run.dir
        record = Path("/tmp/vibeconsole-record-check")
        try:
            check(d, run, record)
        finally:
            record.unlink(missing_ok=True)


def check(d, run, record):
    config = run / ".config/vibeconsole"
    apps = run / ".local/share/applications"
    apps.mkdir(parents=True)
    (apps / APP).write_text("[Desktop Entry]\nType=Application\nName=AAA Allowed\nExec=true\n")
    (config / "mappings.json.bak-old").write_text((config / "mappings.json").read_text())
    d.run.xbox_ready(d.xbox)
    deadline = time.monotonic() + 10
    while "Windows.Focused" not in (run / "tools.log").read_text():
        assert time.monotonic() < deadline, "the focused window was never asked"
        time.sleep(0.05)
    answers(run, APP)

    def on_screen(text, seconds=15):  # an unoptimized build hashes the PIN for seconds
        deadline = time.monotonic() + seconds
        while not any(text in row for row in d.screen()):
            assert time.monotonic() < deadline, f"{text!r} not on screen:\n" + "\n".join(d.screen())
            time.sleep(0.05)

    def said(text, seconds=15):
        """The desktop notification of the last press (letting LB go can replace its notice)."""
        deadline = time.monotonic() + seconds
        while not any("Notifications.Notify" in c and text in c for c in calls()[said.since:]):
            assert time.monotonic() < deadline, (text, calls()[-6:], "\n".join(d.screen()))
            time.sleep(0.05)

    def calls():
        return (run / "tools.log").read_text().splitlines()

    def pin(buttons=PIN):
        for button in buttons:
            d.xbox.tap(button)
            time.sleep(0.08)

    def press():
        said.since = len(calls())
        d.xbox.press("LB")
        time.sleep(0.15)
        d.xbox.tap("RB")
        time.sleep(0.15)
        d.xbox.release("LB")

    def typed(count, seconds=15):
        deadline = time.monotonic() + seconds
        while d.run.recorded().count("saved password typed") < count:
            assert time.monotonic() < deadline, f"typed {count} never came:\n" + "\n".join(d.screen())
            time.sleep(0.05)

    d.type("8")
    d.pick("Saved passwords", seconds=15)
    d.pick("Move a password typed by keys")
    on_screen("These type text key by key")
    d.type("enter")
    on_screen("Choose your PIN")
    pin()
    on_screen("The same PIN again")
    pin()
    on_screen("Its name")
    d.type(*"login", "enter")
    on_screen("Next: the app")
    d.type("enter")
    d.pick("AAA Allowed")
    d.pick("Move it")
    on_screen("login is moved; ")
    on_screen("Now change that password")
    d.type("enter", "esc")
    saved = json.loads((config / "mappings.json").read_text())
    assert [m["action"] for m in saved["mappings"]] == ["password:login"], "the mapping holds the name"
    print("ok: moved; the mapping holds password:login")

    time.sleep(0.5)
    d.run.no_keys_during(press, what="L1+R1 before the PIN")
    said("enter your PIN")
    d.run.no_keys_during(lambda: pin(PIN[:5]), what="PIN presses")
    pin(PIN[5:])
    typed(1)
    print("ok: L1+R1 asked for the PIN, its presses fired nothing, the password was typed")
    press()
    typed(2, 5)
    print("ok: the next L1+R1 typed it with no PIN")

    answers(run, "firefox.desktop")
    press()
    said("firefox.desktop isn't one of its allowed windows")
    assert d.run.recorded().count("saved password typed") == 2
    print("ok: another window: nothing typed, and the notification says why")

    answers(run, APP)
    d.type("1")
    d.pick("Pause")
    on_screen("PAUSED")
    time.sleep(0.4)  # a second Enter sooner than this counts as the first one held
    d.pick("Resume")
    on_screen("RUNNING", 8)
    time.sleep(0.5)
    press()
    said("enter your PIN")
    pin(["A"] * 6)
    said("wrong PIN; try again in 5 s")
    assert d.run.recorded().count("saved password typed") == 2
    print("ok: a pause asks again; a wrong PIN types nothing and names the wait")

    time.sleep(0.3)
    texts = {str(p): p.read_text(errors="replace") for p in run.rglob("*") if p.is_file()}
    texts["record"] = record.read_text()
    texts["screens"] = d.run.data.decode(errors="replace")
    steps = [US.join(f"keys:{c}" for c in CHORDS[:3]), "\\u001f".join(f"keys:{c}" for c in CHORDS[:3]),
             "\\\\u001f".join(f"keys:{c}" for c in CHORDS[:3])]
    for where, text in texts.items():
        for secret in [TEXT, "Test7", "button.0.1", "key KEY_7", *steps]:
            assert secret not in text, f"{secret!r} is in {where}"
    presses = [json.loads(line) for line in texts["record"].splitlines()]
    assert presses and not any(p["control"] in ("West", "North", "X", "Y") for p in presses), "a PIN press was recorded"
    print(f"ok: {len(texts)} files, logs, the recording and every screen hold neither password nor PIN")


if __name__ == "__main__":
    main()

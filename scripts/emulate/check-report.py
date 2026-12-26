# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v9 ticket 18: Learn joystick, Detect's press line, Insights and the usage report on the real binary.
Run: uv run scripts/emulate/check-report.py (VIBECONSOLE_BINARY=… for the installed build)

In drive.py's sandbox (--emulated, bwrap; nothing sent to the desktop or an agent). Program 1's
joystick sends CC80 and CC81: moved on Learn a pad, it opens Learn joystick, is saved, and Detect
then shows it as Configure saved it. A pad's press is counted; Insights lists its shortcut, and the
report's tables hold the same number. Plannotator is recorded, never run: only its approval opens
the agent picker, and only Send sends. REPORT_COPY=<file> keeps a copy of the report.
v9 ticket 159, a second run with day files made up here, one of them in the older format: Insights
shows one project alone, and the report lists what wasn't used and compares the last 7 days with
the 7 before. REPORT_COPY_159=<file> keeps a copy of that report.
"""
from datetime import date, timedelta
import json
import os
from pathlib import Path
import shutil
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from akai import load_programs  # noqa: E402
from drive import Drive  # noqa: E402
from run import saved_mappings  # noqa: E402

RAM = load_programs()[1]
ROOT = Path(__file__).resolve().parents[2]
PAD = {"context": 0, "label": "Bank A Pad 1", "input": "pad", "message": "note", "channel": RAM[0x10] + 1,
       "id": RAM[0x24], "direction": 0, "behavior": "tap", "keys": "F9", "octave": None, "tempo": None,
       "arp": None, "action": "shortcut", "risky": False, "status": False}


def learn_and_detect(d):
    d.type("2")
    d.pick("/configure")
    d.pick("Learn a pad")
    d.wait("press then release one control")
    d.akai.joystick(0.0, 0.0)
    d.akai.joystick(0.0, 0.4)
    mark = d.mark()
    d.wait("Move ONE joystick axis", since=mark)
    for y in (0.0, 0.5, 1.0, 0.5, 0.0, -0.5, -1.0, -0.5, 0.0):
        d.akai.joystick(0.0, y)
        time.sleep(0.03)
    time.sleep(0.3)
    d.type("enter")
    print("ok: the joystick moved on Learn a pad opens Learn joystick")
    d.pick("Confirm endpoints, neutral, independent axes")
    time.sleep(0.4)
    until(d, "Action family")  # the axis' first side, and the sizes it proposes
    d.pick("Keyboard shortcut")
    for row in ("Select keys", "Modifiers"):
        d.pick(row)
    d.pick("[ ] Ctrl", "space")
    d.type("enter")
    d.pick("Done selecting")
    until(d, "Save and finish", "enter")
    d.pick("Save and finish")
    time.sleep(0.5)
    saved = [m for m in saved_mappings(d.run.dir / ".config/vibeconsole/mappings.json") if m["message"] == "cc"]
    assert [(m["id"], m["input"].split(":")[0], m["keys"]) for m in saved] == [(81, "joystick", "Ctrl")], saved
    print("ok: it is saved as the joystick, CC81")
    # Detect shows the same control and what it does; it presses nothing.
    d.type("5")
    d.pick("/detect")
    time.sleep(0.5)
    mark = d.mark()

    def moved():
        for y in (0.2, 0.6, 1.0):
            d.akai.joystick(0.0, y)
            time.sleep(0.05)
        d.wait("Moved: Joystick Y", since=mark)
        d.wait("Fires: Ctrl", since=mark)
        d.akai.joystick(0.0, 0.0)
        d.akai.pad(1, velocity=60)
        d.wait("Press: Bank A Pad 1 · soft (hit 60, hard from 100) · tap", since=mark)
        d.wait("Fires: F9", since=mark)

    d.no_keys_during(moved, what="Detect")
    seen(d, "Joystick Y · CC 81")
    print("ok: Detect names the joystick and the pad as saved, with what each does")
    d.type("esc")


def seen(d, text, seconds=5):
    """Wait for `text` on the screen as it is now (a changed cell alone never spells it)."""
    end = time.monotonic() + seconds
    while not any(text in row for row in d.screen()):
        assert time.monotonic() < end, f"{text!r} not on screen:\n" + "\n".join(d.screen())
        time.sleep(0.1)


def until(d, text, key="enter"):
    """Press `key` on each question's proposal until `text` is on screen."""
    for _ in range(12):
        time.sleep(0.3)
        if any(text in row for row in d.screen()):
            return
        d.type(key)
    raise AssertionError(f"{text!r} never came:\n" + "\n".join(d.screen()))


def report(d):
    folder = d.run.dir / "my reports"
    folder.mkdir()
    d.type("1")
    time.sleep(0.4)
    for _ in range(3):
        d.akai.pad(1)
        time.sleep(0.15)
    d.wait_recorded("key KEY_F9 down")
    d.type("9")
    d.pick("Range: last 30 days")  # reads what was pressed just now
    for _ in range(5):
        d.pick("Range")
        time.sleep(0.2)
    seen(d, "Range: last 30 days")
    seen(d, "Bank A Pad 1 · 4 · F9 ×3")  # the one in Detect fired nothing
    d.pick("shortcut")
    seen(d, "F9 · 3")
    d.type("esc")
    print("ok: Insights lists the shortcut with its count")

    d.pick("What do you know about me?")
    seen(d, "Which time should the report cover?")
    d.type("enter")  # the last 30 days
    d.pick("VibeConsole alone: send nothing")
    d.pick("Another folder…")
    d.type(str(folder), "enter")
    d.wait("Report saved:")
    [file] = folder.glob("*.md")
    text = file.read_text()
    for row in ("| Presses | 4 |", "| F9 | 3 |", "| Bank A Pad 1 | 4 | F9 ×3 |"):
        assert row in text, (row, text)
    print("ok: the report's tables hold the same counts")
    if copy := os.environ.get("REPORT_COPY"):
        shutil.copyfile(file, copy)

    call = json.dumps(["plannotator", "annotate", str(file), "--gate", "--json", "--require-approval"])
    answers = d.run.dir / "answers.tsv"
    for reply, says in (("", "it said nothing"), ('{"decision":"dismissed"}', "don't agree")):
        answers.write_text(f"{call}\t{reply}\n")
        mark = d.mark()
        d.pick("Review with Plannotator")
        d.wait(says, since=mark)
    answers.write_text(call + '\t{"decision":"approved"}\n')
    d.pick("Review with Plannotator")
    d.wait("Which agent gets it?")
    d.type("esc")
    d.wait("Nothing sent")
    sent = [line for line in d.recorded("tools.log") if "approved this report" in line]
    assert not sent, sent
    print("ok: only an approval opens the agent picker, and leaving it sends nothing")
    d.pick("Approve and send to an agent…")
    d.pick("helper")
    d.wait("Extra prompt for the agent")
    d.type("enter")
    d.wait("Send this to helper?")
    mark = d.mark()
    d.pick("Send")
    d.wait("Sending to helper", since=mark)
    print("ok: Send hands it to the agent")


def day_file(d, back, rows):
    folder = d.run.dir / ".local/state/vibeconsole/usage"
    folder.mkdir(parents=True, exist_ok=True)
    day = date.today() - timedelta(days=back)
    (folder / f"{day}.tsv").write_text("".join("\t".join(map(str, row)) + "\n" for row in rows))


def fired(pad, word, n, *project):
    return [("press", pad, n, *project), ("family", "shortcut", n, *project),
            ("fired", f"shortcut: {word}", n, *project), ("control", f"{pad} → {word}", n, *project)]


def one_project_and_the_time_before(d):
    day_file(d, 20, fired("Bank A Pad 1", "F9", 1))  # so counting began before both ranges
    day_file(d, 9, fired("Bank A Pad 1", "F9", 8) + fired("Bank A Pad 4", "F4", 2))
    day_file(d, 3, fired("Bank A Pad 1", "F9", 5) + fired("Bank A Pad 3", "F8", 1))  # as written before ticket 159
    d.type("1")
    time.sleep(0.4)
    for _ in range(4):
        d.akai.pad(1)
        time.sleep(0.15)
    d.wait_recorded("key KEY_F9 up")
    d.type("9")
    for _ in range(5):
        d.pick("Range")
        time.sleep(0.3)
    seen(d, "Range: last 7 days")
    seen(d, "Presses 10 · today 4")
    d.pick("Project: All projects")
    for row in ("All projects · presses 10", "site · presses 4", "No project · presses 0"):
        seen(d, row)
    d.pick("site · presses 4")
    for row in ("Project: site", "Presses 4 · today 4", "Presses only in All projects: 6",
                "Bank A Pad 1 · 4 · F9 ×4", "always every project"):
        seen(d, row)
    assert not any("F8" in row for row in d.screen()), d.screen()
    d.pick("Project: site")
    d.pick("No project")
    seen(d, "Presses 0 · today 0")
    d.pick("Project: No project")
    d.pick("All projects")
    seen(d, "Presses 10 · today 4")
    [today] = (d.run.dir / ".local/state/vibeconsole/usage").glob(f"{date.today()}.tsv")
    rows = [line.split("\t") for line in today.read_text().splitlines()]
    assert ["control", "Bank A Pad 1 → F9", "4", "site"] in rows, rows
    print("ok: Insights shows one project's counts, and an older day file only in All projects")

    folder = d.run.dir / "my reports"
    folder.mkdir()
    d.pick("What do you know about me?")
    seen(d, "Which time should the report cover?")
    d.type("up", "enter")  # from the last 30 days; pick would find the page's own Range row
    d.pick("VibeConsole alone: send nothing")
    d.pick("Another folder…")
    d.type(str(folder), "enter")
    d.wait("Report saved:")
    [file] = folder.glob("*.md")
    text = file.read_text()
    if copy := os.environ.get("REPORT_COPY_159"):
        shutil.copyfile(file, copy)
    for row in ("| Presses | 10 | 10 | same |", "| F9 | 9 | 8 | up 12% |", "| F8 | 1 | 0 | new |",
                "| F4 | 0 | 2 | down 100% |", "| Bank A Pad 4 | 0 |  | 2 | down 100% |",
                "| Program 1 | Bank A Pad 2 | F10 |  |", "| Bank A Pad 3 | 1 | F8 | Program 1 or Program 2 |"):
        assert row in text, (row, text)
    assert "| Bank A Pad 1 | F9 |  |" not in text, text
    print("ok: the report lists what wasn't used and compares the 7 days with the 7 before")


def main():
    agents = json.loads((ROOT / "core/defaults/agents.json").read_text())
    agent = {"name": "helper", "launch": "claude", "window": "helper", "project": None, "octave": 2, "host": "tmux",
             "session": None}
    mappings = {"version": 11, "vars": [], "mappings": [PAD], "profiles": [], "lock": None, "favourites": [],
                "sequences": [], "step_sequences": []}
    files = {"mappings.json": mappings, "agents.json": agents | {"agents": [agent]}}
    with Drive(akai=True, files=files, size=(150, 50)) as d:
        d.wait("RUNNING", 20)
        learn_and_detect(d)
        report(d)
    # A folder that is there in the sandbox: this repo's own, only looked at.
    site = {"name": "site", "folder": str(ROOT), "light": None, "colour": None}
    pads = [PAD | {"label": f"Bank A Pad {n}", "id": RAM[0x24 + 3 * (n - 1)], "keys": keys, "context": program}
            for n, keys, program in ((1, "F9", 0), (2, "F10", 0), (3, "F8", 0), (3, "F8", 1))]
    files = {"mappings.json": mappings | {"mappings": pads}, "agents.json": agents | {"projects": [site], "agents": []}}
    with Drive(akai=True, files=files, size=(150, 60)) as d:
        d.wait("RUNNING", 20)
        d.wait("Project site")
        one_project_and_the_time_before(d)


if __name__ == "__main__":
    main()

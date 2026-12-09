# /// script
# requires-python = ">=3.12"
# dependencies = []
# ///
"""Check real terminal navigation/restoration with isolated files and no desktop output.
uv run scripts/check-terminal.py (or mise run pty). It builds the binary first, so it never
tests stale code (v7.9 ticket 137).
"""
import fcntl
import json
import os
from pathlib import Path
import pty
import re
import select
import shutil
import signal
import struct
import subprocess
import tempfile
import termios
import time

binary = Path(__file__).resolve().parents[1] / "target/debug/vibeconsole"
# v7.9 ticket 139: stamped like install.sh's build; its --version line prints first.
if subprocess.run([binary.parents[2] / "scripts/build-debug.sh"]).returncode:
    raise SystemExit("build: scripts/build-debug.sh failed (its error is above); nothing started")
# v7.7 ticket 150: each tab's rows that open something, by the tab's number key (headings
# are skipped). v7.7 ticket 205: the session starts on 1 Live with the top agent selected
# (claude, from the old config's default agents, once its row appears), else Release all;
# never on Pause. No scenario presses Enter on an agent: that would run the real tmux.
TABS = {
    b"1": ["▶ Resume", "Release all", "Quit"],
    b"2": ["/configure", "/list", "Presets", "Undo last change", "History…", "⚠ Reset settings"],
    # v7.7 ticket 152: 3 Agents, 4 Prompts, 6 and 7 list the config's own items; `go` opens none
    # (long_lists types 4 and 7 itself).
    b"5": ["/prog-select", "/program-name", "/feedback-idle", "/feedback-check", "/prog-select (Xbox)",
           "/program-name (Xbox)", "/detect", "/get", "MIDI device"],
    b"8": ["Start at login", "Start Wispr Flow with VibeConsole", "Start or repair Wispr Flow", "Sound combos", "Startup variables", "User variables"],
}
# A connected Xbox controller (or any input device) must not reach a scenario: it could run
# the session and send real shortcuts. bwrap hides /dev/input from the app (v7.7 ticket 150).
# v7.7 ticket 178: without bwrap nothing runs, unless the user opts out on a machine with no
# input devices and takes the risk.
# v7.7 ticket 252: its own network namespace, so its copies (which never open a device:
# fake lsusb below) don't meet the login service's per-user lock and run while it does.
# v7.7 ticket 203: nor the real journal: every scenario runs with no journal socket, so each
# also checks that a run without a journal starts and shows no error.
HIDE_INPUT = ["bwrap", "--dev-bind", "/", "/", "--unshare-net", "--tmpfs", "/dev/input", "--tmpfs", "/run/systemd/journal"] if shutil.which("bwrap") else []
if not HIDE_INPUT:
    if os.environ.get("VIBECONSOLE_PTY_NO_BWRAP") != "1":
        raise SystemExit(
            "bwrap not found: a connected controller could reach these scenarios and send real "
            "shortcuts, so nothing was run. Install it: sudo dnf install bubblewrap "
            "(or set VIBECONSOLE_PTY_NO_BWRAP=1 on a machine with no input devices)."
        )
    print("VIBECONSOLE_PTY_NO_BWRAP=1: running without bwrap; any connected controller can reach "
          "these scenarios. You take that risk.")
# The names scenarios use for Live's buttons (v7.7 ticket 151 relabelled them).
LIVE = {"Run": "▶ Resume", "Pause": "❚❚ Pause", "/release-all": "Release all", "/quit": "Quit",
        "Reset settings": "⚠ Reset settings"}
RESUME, PAUSE = "> ▶ Resume".encode(), "> ❚❚ Pause".encode()
# The command screen's hint line ("Tab ←→ 1–0: tabs" or "Tab 1–0 · …"): back at the tabs.
MENU = "1–0".encode()


def go(master, source, target):
    """Open the target row by name: its tab's number key, then Down until it is highlighted
    (v7.7 ticket 177: a tab opens on the row it was left on, so the row is found by name, not
    counted from the first), then Enter; `source` is the highlighted row. Flow commands would
    launch the real application, so no scenario may open them."""
    assert target != "Start or repair Wispr Flow", target
    if source == target:  # already highlighted, and an unchanged row isn't redrawn
        os.write(master, b"\r")
        return
    name = LIVE.get("Run" if target == "Pause" else target, target)
    key = next(key for key, rows in TABS.items() if name in rows)
    os.write(master, key)
    pick(master, LIVE.get(target, target))


def signal_app(child, number):
    """Signal VibeConsole itself: under bwrap, `child` is bwrap and the app is its child."""
    found = subprocess.run(["pgrep", "-P", str(child.pid)], capture_output=True, text=True).stdout.split()
    for pid in [int(pid) for pid in found] if HIDE_INPUT else [child.pid]:
        os.kill(pid, number)


def read_until_any(master, tokens, seconds=3):
    data = b""
    deadline = time.monotonic() + seconds
    while not any(t in data for t in tokens) and time.monotonic() < deadline:
        if select.select([master], [], [], 0.1)[0]:
            data += os.read(master, 65536)
    assert any(t in data for t in tokens), (tokens, data)
    return data


def preserved(before, config):
    """v7.7 ticket 197: mappings.tsv is moved into JSON files once and kept as it was, and
    every old mapping is in mappings.json with its control and keys."""
    if (config / "mappings.tsv").read_bytes() != before:
        return False
    saved = json.loads((config / "mappings.json").read_text())["mappings"]
    # An old line `device kind channel id behaviour keys …` keeps its control and its keys.
    lines = [line.split(b"\t") for line in before.splitlines()[1:] if line.startswith(b"09e8:1049\t")]
    kept = all(any(m["message"] == f[1].decode() and m["channel"] == int(f[2]) and m["id"] == int(f[3])
                   and m["behavior"] == f[4].decode() and m["keys"] == f[5].decode() for m in saved) for f in lines)
    return kept


def read_until(master, token, seconds=3):
    data = b""
    deadline = time.monotonic() + seconds
    while token not in data and time.monotonic() < deadline:
        if select.select([master], [], [], 0.1)[0]:
            data += os.read(master, 65536)
    assert token in data, (token, data)
    return data


def highlighted(data, label):
    """v7.9 ticket 170: the row `> label` is highlighted, as a whole label: after it, past
    spaces on the same row, comes no letter or digit (a border, "(", "·" or the row's end)."""
    return re.search(b"> " + re.escape(label.encode()) + rb"(?! *\w)", data) is not None


# v7.9 ticket 170: the whole label, not a prefix: "Run" isn't "> Run all" or "> Running…".
assert not highlighted(b"\x1b[1m> Run all   \xe2\x94\x82", "Run")
assert not highlighted("> Running…".encode(), "Run")
assert highlighted("> Run   │".encode(), "Run") and highlighted(b"> Run (fires at once)", "Run")
assert highlighted("\x1b[1m> Run\x1b[0m\r\nall".encode(), "Run")  # the next row's text isn't its own


def pick(master, label, limit=20):
    """Press Down until the row named `label` is highlighted, then Enter. Finds the row by its
    label, so a menu that gains rows doesn't send the check somewhere else (v8 ticket 135).
    Returns everything it read (v7.9 ticket 217: `drawn` needs the whole output)."""
    read = b""
    for _ in range(limit):
        data, deadline = b"", time.monotonic() + 0.5
        while not highlighted(data, label) and time.monotonic() < deadline:
            if select.select([master], [], [], 0.1)[0]:
                data += os.read(master, 65536)
        read += data
        if highlighted(data, label):
            break
        os.write(master, b"\x1b[B")
    else:
        raise AssertionError(f"no row named {label!r} within {limit} rows")
    os.write(master, b"\r")
    return read


def drawn(data, rows):
    """v7.9 ticket 217: the screen as last drawn, one plain row each. The app draws a whole
    frame after a resize (`2J H`, then its rows) and otherwise each changed row (`row;1H … K`)."""
    screen = [""] * rows
    at = None
    for part in re.split(rb"(\x1b\[2J\x1b\[H|\x1b\[\d+;1H)", data):
        if part == b"\x1b[2J\x1b[H":
            at = "all"
        elif row := re.fullmatch(rb"\x1b\[(\d+);1H", part):
            at = int(row[1]) - 1
        else:
            text = re.sub(rb"\x1b\[[0-9;?]*[A-Za-z]", b"", part).decode(errors="replace")
            if at == "all":
                lines = re.split(r"\r?\n", text)[:rows]
                screen = lines + [""] * (rows - len(lines))
            elif at is not None and at < rows:
                screen[at] = text
            at = None
    return screen


def pane_text(screen):
    """The words of the screen's boxed rows (inside the │ borders), as one line: wrapped text
    reads as it would unwrapped."""
    inside = [row.strip().strip("│").strip() for row in screen if row.strip().startswith("│")]
    return " ".join(" ".join(inside).split())


# v7.9 ticket 217: a full frame, then one changed row.
assert drawn(b"\x1b[2J\x1b[Hab\r\n\x1b[1mcd\x1b[0m\r\nef\x1b[2;1Hxy\x1b[K", 3) == ["ab", "xy", "ef"]
assert pane_text(["│ Mouse right: for │", "│ which programs? │", "x"]) == "Mouse right: for which programs?"

# v7.9 ticket 217 (long_lists): 80×24, programs on different mouse sticks and 12 assignments on
# layer 3 (RB), written fresh here (never the real config). Program names and keys as the screen
# lists them. v7.9 ticket 237: and prompt review used by 16 pads (ticket 216's check).
LONG_LISTS_PROGRAMS = ["Program 2 (now left)", "Program 3 (now left)", "Program 4 (now off)",
                       "Games (now left)", "Program 6 (now left)", "Video editing (now left)",
                       "Program 8 (now left)"]
LAYER_3_BUTTONS = [0, 1, 2, 3, 7, 8, 9, 10, 11, 12, 13, 14]  # every button but LB, RB and LT
REVIEW_PADS = range(36, 52)  # 16 pads (notes) sending prompt review


def seed_long_lists(config):
    root = Path(__file__).resolve().parents[1]
    entry = lambda n, button: {  # noqa: E731
        "context": 223, "label": f"Xbox {button}", "input": "pad", "message": "button", "channel": 1,
        "id": button, "direction": 0, "behavior": "hold", "keys": f"Ctrl+Shift+F{n}", "octave": None,
        "tempo": None, "arp": None, "action": "shortcut", "risky": False, "status": False}
    (config / "mappings.json").write_text(json.dumps({
        "version": 1, "vars": [], "profiles": [], "lock": None, "favourites": [], "sequences": [],
        "mappings": [entry(n, b) for n, b in enumerate(LAYER_3_BUTTONS, 1)]
        + [{**entry(0, 0), "context": 0, "label": f"Bank A Pad {n - 35}", "message": "note", "channel": 10,
            "id": n, "behavior": "trigger", "keys": None, "action": "prompt:review:claude:paste"}
           for n in REVIEW_PADS]}))
    (config / "prompts").mkdir()
    (config / "prompts/review").write_text("Review it.\n")
    devices = json.loads((root / "core/defaults/devices.json").read_text())
    devices["xbox_mouse"] = ["right", "left", "left", "off", "left", "left", "left", "left"]
    devices["xbox_programs"] = ["", "", "", "", "Games", "", "Video editing", ""]
    devices["tuning"]["layer_buttons"] = ["LB", "RB"]
    (config / "devices.json").write_text(json.dumps(devices))


# v7.7 ticket 213: what the shell may leave queued when VibeConsole starts: the Enter that
# started it, a CRLF, a kitty key-release report, or a held Enter's repeats (31 ms apart).
STARTUP = {"startup_cr": b"\r", "startup_crlf": b"\r\n", "startup_kitty_release": b"\x1b[13;1:3u",
           "startup_enter_held": b"\r" * 10}
for ending in (*STARTUP, "quit", "sigint", "ctrl_c_key", "sigterm", "configuration_error", "current_settings", "contexts", "default_running", "run_subcommand", "toggle_run_pause", "modified_navigation", "flow_setting", "panes", "narrow_resize", "toggle_panel", "idle_no_device", "unverified_run", "long_lists"):
    with tempfile.TemporaryDirectory(prefix="vibeconsole-pty-") as directory:
        config = Path(directory) / "vibeconsole"
        config.mkdir()
        path = config / "mappings.tsv"
        contents = b"vibeconsole-mappings-v1\n09e8:1049\tnote\t10\t36\thold\tShift\n"
        if ending == "default_running" or ending in STARTUP:
            contents = b"vibeconsole-mappings-v4\nidle\t-\t-\t-\n"
        if ending == "current_settings":
            contents = b"vibeconsole-mappings-v2\nidle\t0\t240\ton\n09e8:1049\tnote\t10\t36\ttoggle\tShift\tabsolute:1\t240\ton\n"
        if ending == "toggle_panel":
            contents = b"vibeconsole-mappings-v1\n09e8:1049\tnote\t10\t36\ttoggle\tShift\n09e8:1049\tnote\t10\t37\ttoggle\tCtrl+K\n"
        if ending == "long_lists":
            seed_long_lists(config)
        else:
            path.write_bytes(contents)
        # No PTY scenario may reach real MIDI, even on a connected developer desktop.
        bin_dir = Path(directory) / "bin"
        bin_dir.mkdir()
        (bin_dir / "lsusb").write_text("#!/bin/sh\nexit 1\n")
        (bin_dir / "lsusb").chmod(0o755)
        # Nor the real login service: Quit asks whether it starts at login (v7.7 ticket 153).
        # The fake says no and logs every call.
        (bin_dir / "systemctl").write_text('#!/bin/sh\necho "$@" >> "$(dirname "$0")/systemctl.log"\nexit 1\n')
        (bin_dir / "systemctl").chmod(0o755)
        if ending == "configuration_error":
            # Every config file's staging file is taken, so a save fails (v7.7 ticket 197). A
            # folder, since a save clears a stale staging file but can't remove a folder.
            for name in ("settings", "devices", "lights", "mappings", "agents"):
                (config / f"{name}.json.tmp").mkdir()
        master, slave = pty.openpty()
        original = termios.tcgetattr(slave)
        os.write(master, STARTUP.get(ending, b""))  # typed before the first frame
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 24, 80 if ending == "long_lists" else 100, 0, 0))
        child = subprocess.Popen(
            [*HIDE_INPUT, binary, *(["run"] if ending == "run_subcommand" else [] if ending in ("default_running", "toggle_run_pause", "idle_no_device", *STARTUP) else ["--paused"])], stdin=slave, stdout=slave, stderr=slave,
            env=dict(os.environ, PATH=str(bin_dir) + os.pathsep + os.environ["PATH"], XDG_CONFIG_HOME=directory, XDG_RUNTIME_DIR=directory, XDG_DATA_HOME=directory, XDG_DATA_DIRS=directory, XDG_STATE_HOME=directory, TERM="xterm-256color", **({"NO_COLOR": "1"} if ending == "narrow_resize" else {})),
            # v7.9 ticket 46: the PTY is the app's controlling terminal, as a real window is,
            # so the Ctrl+C key becomes SIGINT for its foreground group (bwrap and the app).
            **({"start_new_session": True, "preexec_fn": lambda: fcntl.ioctl(0, termios.TIOCSCTTY, 0)}
               if ending == "ctrl_c_key" else {}),
        )
        try:
            # v7.7 ticket 155: these configs are older than 7.7, so What moved shows first; Esc
            # closes it and marks it seen.
            initial_screen = read_until_any(master, [MENU, b"What moved in 7.7"])
            if ending in STARTUP:
                if ending == "startup_enter_held":  # still held after the first frame
                    for _ in range(32):
                        os.write(master, b"\r")
                        # Read while typing, as a terminal does: unread output fills the PTY, the
                        # app blocks mid-redraw and the queued repeats then look like new presses
                        # (v7.8 ticket 73).
                        end = time.monotonic() + 0.031
                        while (left := end - time.monotonic()) > 0:
                            if select.select([master], [], [], left)[0]:
                                initial_screen += os.read(master, 65536)
                # Nothing queued reached a screen: What moved is still open, nothing paused.
                time.sleep(0.3)
                while select.select([master], [], [], 0.2)[0]:
                    initial_screen += os.read(master, 65536)
                assert b"What moved in 7.7" in initial_screen, initial_screen[-300:]
                assert b"PAUSED" not in initial_screen, initial_screen[-300:]
            if b"What moved in 7.7" in initial_screen:
                os.write(master, b"\x1b")
                initial_screen += read_until(master, MENU)
            if ending in STARTUP:
                assert PAUSE not in initial_screen and b"RUNNING" in initial_screen
                assert b"PAUSED" not in initial_screen
                # Idle on Live: nothing changes, so nothing is written between ticks.
                time.sleep(1)
                while select.select([master], [], [], 0)[0]:
                    os.read(master, 65536)
                assert not select.select([master], [], [], 2)[0], "wrote while idle"
                go(master, "Pause", "/quit")
            elif ending == "long_lists":
                before = {f.name: f.read_bytes() for f in sorted(config.glob("*.json"))}
                stream = initial_screen
                # 7 Xbox › Mouse › Program 1 › Right stick: the scope question's title names every
                # program the cut "Every Xbox program" row would change.
                os.write(master, b"7")
                stream += pick(master, "Mouse stick per Xbox program")
                stream += pick(master, "Program 1")
                stream += pick(master, "Right stick")
                stream += read_until(master, b"for which programs?")
                time.sleep(0.3)
                while select.select([master], [], [], 0.2)[0]:
                    stream += os.read(master, 65536)
                shown = pane_text(drawn(stream, 24))
                assert "Mouse right: for which programs?" in shown, "\n".join(drawn(stream, 24))
                for program in LONG_LISTS_PROGRAMS:
                    assert program in shown, f"{program!r} not named:\n" + "\n".join(drawn(stream, 24))
                os.write(master, b"\x1b")  # nothing chosen, nothing saved
                stream += read_until(master, b"Mouse stick per Xbox program")
                # Layer buttons › Remove a layer… › Layer 3: See every assignment (12) lists all 12.
                stream += pick(master, "Layer buttons")
                stream += pick(master, "Remove a layer…")
                stream += pick(master, "Layer 3")
                stream += read_until(master, b"See every assignment (12)")
                stream += pick(master, "See every assignment (12)")
                stream += read_until(master, b"See every assignment:")
                listed = set()
                for _ in range(len(LAYER_3_BUTTONS) + 2):  # down the list, reading every row
                    time.sleep(0.15)
                    while select.select([master], [], [], 0.1)[0]:
                        stream += os.read(master, 65536)
                    shown = pane_text(drawn(stream, 24))
                    listed |= {n for n in range(1, 13) if re.search(rf"Ctrl\+Shift\+F{n}(?!\d)", shown)}
                    os.write(master, b"\x1b[B")
                missing = sorted(set(range(1, 13)) - listed)
                assert not missing, f"not listed: {['Ctrl+Shift+F%d' % n for n in missing]}\n" + "\n".join(drawn(stream, 24))
                # v7.9 ticket 237 (215's check): Back asks again on the See row; Enter opens the
                # list again.
                os.write(master, b"\x1b")  # Back: the question again
                back = read_until(master, b"See every assignment (12)")
                time.sleep(0.3)
                while select.select([master], [], [], 0.2)[0]:
                    back += os.read(master, 65536)
                assert highlighted(back, "See every assignment (12)"), "\n".join(drawn(stream + back, 24))
                os.write(master, b"\r")
                read_until(master, b"See every assignment:")
                os.write(master, b"\x1b")  # Back
                read_until(master, b"See every assignment (12)")
                os.write(master, b"\x1b")  # no answer: nothing moved, cleared or saved
                read_until(master, b"> Layer buttons")
                # v7.9 ticket 237 (216's check): 4 Prompts › review › Delete: the cut title offers
                # See every use (16), whose list names all 16 pads; Cancel keeps the prompt file.
                os.write(master, b"4")
                stream = pick(master, "review")
                stream += pick(master, "Delete")
                stream += read_until(master, b"See every use (16)")
                stream += pick(master, "See every use (16)")
                stream += read_until(master, b"See every use:")
                listed = set()
                for _ in range(len(REVIEW_PADS) * 2 + 2):  # down the list (two rows a use), reading every row
                    time.sleep(0.15)
                    while select.select([master], [], [], 0.1)[0]:
                        stream += os.read(master, 65536)
                    shown = pane_text(drawn(stream, 24))
                    listed |= {n for n in REVIEW_PADS if re.search(rf"#{n}(?!\d)", shown)}
                    os.write(master, b"\x1b[B")
                missing = sorted(set(REVIEW_PADS) - listed)
                assert not missing, f"uses not listed: {missing}\n" + "\n".join(drawn(stream, 24))
                os.write(master, b"\x1b")  # Back: the question again
                read_until(master, b"See every use (16)")
                pick(master, "Cancel")
                time.sleep(0.5)
                assert (config / "prompts/review").read_bytes() == b"Review it.\n", "the prompt file changed"
                os.write(master, b"\x1b")  # review's own menu (Edit, Delete …) back to the prompts
                read_until(master, b"> review")
                go(master, "Run", "/quit")
            elif ending == "unverified_run":
                go(master, "Release all", "Run")
                notice = read_until(master, b"Select /prog-select before running")
                assert b"Operation failed" not in notice
                assert b"PAUSED" in initial_screen
                assert b"RUNNING" not in notice
                assert b"Registered VibeConsole keyboard" not in notice
                os.write(master, b"\r")
                read_until(master, MENU)
                go(master, "Run", "/quit")
            elif ending == "toggle_run_pause":
                assert b"RUNNING (detecting program" in initial_screen
                assert PAUSE not in initial_screen and "❚❚ Pause".encode() in initial_screen
                go(master, "Release all", "Pause")
                paused = read_until(master, RESUME)
                assert b"PAUSED" in paused
                go(master, "Run", "Run")
                read_until(master, b"Select /prog-select before running")
                os.write(master, b"\r")
                read_until(master, MENU)
                go(master, "Run", "/quit")
            elif ending == "modified_navigation":
                # Shift+Up until Resume: Live starts on the top agent once its row is
                # there, else on Release all (v7.7 ticket 205).
                for _ in range(10):
                    os.write(master, b"\x1b[1;2A")  # Shift+Up
                    try:
                        read_until(master, RESUME, seconds=0.5)
                        break
                    except AssertionError:
                        pass
                else:
                    raise AssertionError("Shift+Up never reached Resume")
                os.write(master, b"\x1b[1;5B")  # Ctrl+Down
                read_until(master, b"> Release all")
                os.write(master, b"\x1b[1;3A")  # Alt+Up
                read_until(master, RESUME)
                os.write(master, b"\x1b[13;5u")  # Ctrl+Enter
                read_until(master, b"Select /prog-select before running")
                os.write(master, b"\x1b[27;3u")  # Alt+Esc
                read_until(master, RESUME)
                go(master, "Run", "Reset settings")
                read_until(master, b"Type reset")
                os.write(master, b"ReSeT\r")
                read_until(master, "> ⚠ Reset settings".encode())
                assert not list(config.glob("mappings.tsv.bak-*"))
                go(master, "Reset settings", "/quit")
            elif ending == "flow_setting":
                assert b"Wispr Flow not installed" in initial_screen
                go(master, "Run", "Start Wispr Flow with VibeConsole")
                read_until(master, "Start Wispr Flow with VibeConsole · Off".encode())
                assert b'"start_flow": false' in (config / "settings.json").read_bytes()
                go(master, "Start Wispr Flow with VibeConsole", "/quit")
            elif ending == "idle_no_device":
                go(master, "Run", "/feedback-idle")
                read_until(master, b"> No hardware feedback")
                os.write(master, b"\x1b")
                read_until(master, b"> /feedback-idle")
                go(master, "/feedback-idle", "/quit")
            elif ending in ("default_running", "run_subcommand"):
                assert b"RUNNING (detecting program" in initial_screen
                # Startup retains intent, but no output is created before verified selection.
                go(master, "Pause", "/prog-select")
                failure = read_until(master, b"Operation failed")
                if b"unavailable" not in failure:  # error notice, pinned below in the details pane
                    read_until(master, b"unavailable")
                os.write(master, b"\r")
                read_until(master, MENU)
                go(master, "/prog-select", "/quit")
            elif ending == "quit":
                go(master, "Run", "/quit")
            elif ending == "configuration_error":
                go(master, "Run", "/configure")
                read_until(master, b"Configure controls")
                pick(master, "Remove saved assignment")
                read_until(master, b"Saved assignments")
                os.write(master, b"\r")
                pick(master, "Remove assignment")
                read_until(master, b"Operation failed")
                assert path.read_bytes() == contents
                assert b'"keys": "Shift"' in (config / "mappings.json").read_bytes()
                os.write(master, b"\r")
                read_until(master, MENU)
                go(master, "/configure", "/quit")
            elif ending in ("panes", "narrow_resize"):
                go(master, "Run", "/configure")
                wide = read_until(master, b"Tab / Left / Right")
                assert b"Learn a piano key" in wide and b"Learn a knob" in wide
                # v7 ticket 109: a MIDI keyboard pane (with its Xbox controller part) beside the saved one.
                assert re.search(rb"MIDI keyboard[^\n]*Saved assignments", wide)
                assert b"Learn an Xbox button" in wide
                # The cursor row is bold, filled with the accent (9e09296 replaced v7.7 ticket 150's
                # selection background; v7.8 ticket 73).
                assert b";1;38;2;26;27;38;48;2;122;162;247m" in wide or ending == "narrow_resize" or "NO_COLOR" in os.environ
                if ending == "narrow_resize":
                    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 18, 50, 0, 0))
                    narrow = read_until(master, b"Tab / Left / Right")
                    assert not re.search(rb"\x1b\[[0-9;]*m", narrow)
                    frame = narrow.rsplit(b"\x1b[H", 1)[-1]
                    plain = re.sub(rb"\x1b\[[0-9;?]*[A-Za-z]", b"", frame).decode()
                    # Tiled panes and the unclipped notice leave Configure in its scrolling short mode here.
                    assert "> Learn a pad" in plain and "Ctrl+C: quit" in plain, plain
                    assert len(plain.splitlines()) == 18
                    assert all(len(line) < 50 for line in plain.splitlines())
                    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 12, 30, 0, 0))
                    read_until(master, b"Resize terminal")
                    os.write(master, b"\t\t\r")  # Confirm is suppressed below the minimum size.
                    time.sleep(0.1)
                    # 19 rows: the tab bar (v7.7 ticket 150) takes one; at 18 Configure is short.
                    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 19, 100, 0, 0))
                    restored = read_until(master, b"Tab / Left / Right")
                    assert b"> Learn a pad" in restored and b"Finish" in restored
                    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 24, 100, 0, 0))
                    read_until(master, b"Tab / Left / Right")
                    os.write(master, b"\t\x1b[B")
                    read_until(master, b"> Remove saved assignment")
                    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 16, 50, 0, 0))
                    # 50×16 with the tab bar: the rows scroll with the selection; the pane
                    # hint line is below them.
                    read_until(master, b"> Remove saved assignment")
                    os.write(master, b"\x1b")
                    read_until(master, b"/configure")
                    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 24, 100, 0, 0))
                    read_until(master, b"> /configure")
                    os.write(master, b"\r")
                    read_until(master, b"Tab / Left / Right")
                os.write(master, b"\t\r")  # Saved pane -> Edit, without MIDI.
                read_until(master, b"Saved assignments")
                os.write(master, b"\x1b")
                read_until(master, b"Tab / Left / Right")
                os.write(master, b"\t\t\r")  # Finish centered below both panes.
                read_until(master, MENU)
                go(master, "/configure", "/quit")
            elif ending == "toggle_panel":
                if b"Ctrl+K" not in initial_screen:  # Toggles is Live's last pane (v7.7 ticket 151)
                    initial_screen += read_until(master, b"Ctrl+K")
                assert b"Release all" in initial_screen and "Toggles · 0 of 2 on".encode() in initial_screen
                assert b"Shift" in initial_screen and b"Ctrl+K" in initial_screen
                assert "[○] Toggle 1:".encode() in initial_screen and "[○] Toggle 2:".encode() in initial_screen
                fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 18, 50, 0, 0))
                # Long raw names wrap rather than truncate; the pane shows what fits and points to /list.
                # 50 columns: the Toggles pane stays, its rows cut to fit.
                narrow = read_until(master, "Toggles · 0 of 2 on".encode())
                assert "[○] Toggle 1:".encode() in narrow
                # v7.9 ticket 84: Live's Akai header names the hard-press level and still fits.
                frame = narrow.rsplit(b"\x1b[H", 1)[-1]
                plain = re.sub(rb"\x1b\[[0-9;?]*[A-Za-z]", b"", frame).decode()
                assert re.search(r"hard\s+press\s+from\s+\d+", plain), plain
                assert all(len(line) < 50 for line in plain.splitlines()), plain
                fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 24, 100, 0, 0))
                read_until(master, b"Release all")
                go(master, "Run", "/quit")
            elif ending == "contexts":
                go(master, "Run", "/prog-select")
                failure = read_until(master, b"Operation failed")
                if b"unavailable" not in failure:  # error notice, pinned below in the details pane
                    read_until(master, b"unavailable")
                os.write(master, b"\r")
                read_until(master, MENU)
                go(master, "/prog-select", "/quit")
            elif ending == "current_settings":
                go(master, "Run", "/feedback-idle")
                read_until(master, b"> Octave")
                os.write(master, b"\r")
                read_until(master, b"> Absolute octave")
                os.write(master, b"\r")
                read_until(master, b"Value: 0")
                os.write(master, b"\r")
                read_until(master, b"> Octave")
                pick(master, "Tempo")
                read_until(master, b"> Set BPM")
                os.write(master, b"\r")
                read_until(master, b"Value: 240")
                os.write(master, b"\x1b")
                read_until(master, b"> Tempo")
                pick(master, "Arpeggiator")
                read_until(master, b"> On")
                os.write(master, b"\x1b")
                read_until(master, b"> Arpeggiator")
                pick(master, "No hardware feedback")
                read_until(master, b"> Cancel")
                # Ticket 223: a different process edits a mapping before Save is confirmed.
                mappings_file = config / "mappings.json"
                external = json.loads(mappings_file.read_text())
                external["mappings"][0]["label"] = "Renamed outside the session"
                mappings_file.write_text(json.dumps(external))
                before = {f.name: f.read_bytes() for f in config.glob("*.json")}
                pick(master, "Save")
                rows = drawn(read_until(master, b"> Back"), 24)
                details = " ".join(row.split("││", 1)[1].strip(" │") for row in rows if "││" in row)
                refusal = details.partition("Saved configuration preserved")[0].strip()
                assert refusal.endswith("file I/O: mappings changed externally; reload before saving idle feedback "
                                        "(Mappings › Reload from disk)"), refusal
                assert {f.name: f.read_bytes() for f in config.glob("*.json")} == before
                os.write(master, b"\r")
                read_until(master, b"> /feedback-idle")
                go(master, "/feedback-idle", "/quit")
            else:
                go(master, "Run", "/configure")
                read_until(master, b"Configure controls")
                if ending == "ctrl_c_key":
                    pressed = time.monotonic()
                    os.write(master, b"\x03")  # the Ctrl+C key itself
                else:
                    signal_app(child, signal.SIGINT if ending == "sigint" else signal.SIGTERM)
            # Drain full-screen frames while quitting; a PTY is a bounded output buffer.
            restored = read_until(master, b"\x1b[?1049l")
            assert b"\x1b[?25h" in restored
            # v7.7 ticket 159: mouse reporting was on while drawn and is off on every exit.
            assert b"\x1b[?1000h" in initial_screen or ending in ("sigint", "sigterm", "ctrl_c_key")
            assert b"\x1b[?1000l" in restored, restored[-200:]
            assert b"journal" not in initial_screen + restored  # no journal: no error shown
            child.wait(timeout=3)
            if ending == "ctrl_c_key":
                # Quit within 2 s, the app's own clean exit (restored above); bwrap itself
                # takes the terminal's SIGINT (-2); without bwrap the app exits 1, as on SIGINT.
                assert time.monotonic() - pressed < 2, time.monotonic() - pressed
                assert child.returncode == (-signal.SIGINT if HIDE_INPUT else 1), child.returncode
            else:
                assert child.returncode == (1 if ending in ("sigint", "sigterm") else 0)
            assert termios.tcgetattr(slave) == original
            if ending == "flow_setting":
                assert b'"start_flow": false' in (config / "settings.json").read_bytes()
                assert path.read_bytes() == contents
            elif ending == "long_lists":
                after = {f.name: f.read_bytes() for f in sorted(config.glob("*.json"))}
                assert after == before, "the long_lists scenario saved a config file"
            else:
                assert preserved(contents, config)
            calls = (bin_dir / "systemctl.log").read_text() if (bin_dir / "systemctl.log").exists() else ""
            assert " start " not in f" {calls} ", calls
            print(f"{ending}: PASS (terminal restored, saved mappings preserved)")
        finally:
            if child.poll() is None:
                child.terminate()
                try:
                    read_until(master, b"\x1b[?1049l")
                    child.wait(timeout=3)
                finally:
                    if child.poll() is None:
                        child.kill()
                        child.wait(timeout=3)
            os.close(master)
            os.close(slave)


# v8 ticket 203: the user closes the terminal window of a session that paused the login service.
# A stand-in "service" holds the per-user lock (inside bwrap's own network namespace, so never the
# real one); the fake systemctl reports it active and `stop` ends it, so the session takes over
# (ticket 20). Closing the PTY's master is the closed window: every write then fails (EIO). The
# session must exit without aborting and start the service again, as Ctrl+C does.
HOLDER = ("import os, socket, sys, time\n"
          "s = socket.socket(socket.AF_UNIX); s.bind('\\0vibeconsole-owner-%d' % os.geteuid()); s.listen(1)\n"
          "open(sys.argv[1], 'w').write(str(os.getpid())); time.sleep(60)\n")
with tempfile.TemporaryDirectory(prefix="vibeconsole-pty-") as directory:
    config = Path(directory) / "vibeconsole"
    config.mkdir()
    contents = b"vibeconsole-mappings-v4\nidle\t-\t-\t-\n"
    (config / "mappings.tsv").write_bytes(contents)
    bin_dir = Path(directory) / "bin"
    bin_dir.mkdir()
    (bin_dir / "lsusb").write_text("#!/bin/sh\nexit 1\n")
    (bin_dir / "lsusb").chmod(0o755)
    (bin_dir / "holder.py").write_text(HOLDER)
    (bin_dir / "systemctl").write_text(
        '#!/bin/sh\nd="$(dirname "$0")"\necho "$@" >> "$d/systemctl.log"\n[ "$1" = --user ] && shift\ncase "$1" in\n'
        '  is-active) [ -e "$d/holder.pid" ] && exit 0; exit 3;;\n'
        '  stop) kill "$(cat "$d/holder.pid")"; rm -f "$d/holder.pid"; sleep 0.3; exit 0;;\n'
        '  start) exit 0;;\nesac\nexit 1\n')
    (bin_dir / "systemctl").chmod(0o755)
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 24, 100, 0, 0))
    script = ('python3 "$0/holder.py" "$0/holder.pid" & '
              'while [ ! -e "$0/holder.pid" ]; do sleep 0.05; done; '
              '"$1"; echo $? > "$0/exit"')
    child = subprocess.Popen(
        [*HIDE_INPUT, "sh", "-c", script, str(bin_dir), str(binary)], stdin=slave, stdout=slave, stderr=slave,
        env=dict(os.environ, PATH=str(bin_dir) + os.pathsep + os.environ["PATH"], XDG_CONFIG_HOME=directory, XDG_RUNTIME_DIR=directory, XDG_DATA_HOME=directory, XDG_DATA_DIRS=directory, XDG_STATE_HOME=directory, TERM="xterm-256color"),
    )
    try:
        screen = read_until_any(master, [MENU, b"What moved in 7.7"], seconds=8)
        assert b"Login service paused for this session" in screen, screen[-300:]
        os.close(master)  # the window closes
        child.wait(timeout=10)
        status = (bin_dir / "exit").read_text().strip()
        assert status in ("0", "1"), f"exit status {status} (134 is SIGABRT: a panic during cleanup)"
        calls = (bin_dir / "systemctl.log").read_text()
        assert "start vibeconsole.service" in calls, calls
        print("terminal_closed: PASS (no crash, the paused login service started again)")
    finally:
        if child.poll() is None:
            child.kill()
            child.wait(timeout=3)
        os.close(slave)

# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""A driver for developer-test runs with the emulators (v7.8 ticket 67): it starts the real
binary with `--emulated` (inside `hide()`'s bwrap, nothing sent to the desktop), renders its
screen, types keys as a user does, waits for text on screen or in the output history, and picks
a menu row by its label, so a test's steps become a short list.

    uv run scripts/emulate/drive.py          # replays developer test 17 (one-per-press sequence)

    with Drive(akai=True) as d:              # or xbox=True, or both; real_config=True starts
                                             # from a copy of ~/.config/vibeconsole
        d.wait("Pads fire on their next press")
        d.type("/configure", "enter"); d.pick("/configure"); d.pick("Learn a pad")
        d.akai.pad(1); d.recorded()          # output.log: the keys it would have sent
        d.keys_during(lambda: d.akai.pad(1)) # the key lines sent from before the press

It never starts or stops the login service, and checks afterwards that no `--emulated` process
is left.
"""
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import time

import pyte

sys.path.insert(0, str(Path(__file__).resolve().parent))
from run import Run, hide, real_config as real_folder  # noqa: E402

COLUMNS, ROWS = 110, 30  # run.Run's PTY size
KEYS = {"up": "\x1b[A", "down": "\x1b[B", "right": "\x1b[C", "left": "\x1b[D", "enter": "\r", "esc": "\x1b",
        "tab": "\t", "space": " ", "backspace": "\x7f"}


def row_of(rows, label):
    """The first menu row with `label` as a whole word: after a border (or the line start)
    comes `> `, two spaces or `• `, maybe a `[ ]`/`[x]` box, then text in that pane. Titles and
    notices (one space after the border) never match (ticket 90)."""
    row = re.compile(r"(?:^|│ )(?:> |  |• )(?:\[[ x]\] )?[^│]*?(?<!\w)" + re.escape(label) + r"(?!\w)")
    return next((i for i, r in enumerate(rows) if row.search(r)), None)


def emulated_left():
    """Pids of `vibeconsole --emulated` processes still running."""
    pids = subprocess.run(["pgrep", "-x", "vibeconsole"], capture_output=True, text=True).stdout.split()
    return [p for p in pids if b"--emulated" in Path(f"/proc/{p}/cmdline").read_bytes().split(b"\0")]


class Drive:
    def __init__(self, akai=False, xbox=False, mappings=(), command=(), devices=None, tuning=None, files=None,
                 real_config=False):
        assert shutil.which("bwrap"), "bwrap not found: install it (sudo dnf install bubblewrap)"
        assert not emulated_left(), f"an emulated run is already running: {emulated_left()}"
        self.real = real_folder() if real_config else None  # ticket 91: before anything starts
        self.akai_on, self.xbox_on, self.mappings, self.command = akai, xbox, list(mappings), command
        self.devices, self.tuning, self.files = devices, tuning, files

    def __enter__(self):
        self.run = None
        try:
            return self._start()
        except BaseException:
            self.__exit__()  # what did start (an emulator, the temp folder) is closed again
            raise

    def _start(self):
        self._tmp = tempfile.TemporaryDirectory()
        directory = Path(self._tmp.name)
        run_dir = directory / "run"
        run_dir.mkdir()
        self.akai = self.xbox = None
        if self.akai_on:
            from akai import Akai
            self.akai = Akai().__enter__()
            self.akai.program(1)
        if self.xbox_on:
            from xbox import Xbox
            self.xbox = Xbox(log=run_dir / "output.log").__enter__()  # its rumbles (ticket 79)
        sandbox = hide(*([self.xbox.node] if self.xbox else []))
        path = os.environ["PATH"]
        if not self.akai:  # Xbox only: a fake lsusb so no real Akai is looked for
            bin_dir = directory / "bin"
            bin_dir.mkdir()
            (bin_dir / "lsusb").write_text("#!/bin/sh\nexit 1\n")
            (bin_dir / "lsusb").chmod(0o755)
            path = f"{bin_dir}{os.pathsep}{path}"
        old = os.environ["PATH"]
        os.environ["PATH"] = path  # run.Run passes the environment on
        try:
            self.run = Run(str(run_dir), self.mappings, sandbox, self.command, self.tuning,
                           self.devices, self.files, self.real).__enter__()
        finally:
            os.environ["PATH"] = old
        return self

    def __exit__(self, *exc):
        try:
            if self.run:
                self.run.__exit__(*exc)
        finally:
            for device in (getattr(self, "xbox", None), getattr(self, "akai", None)):
                if device:
                    device.__exit__(*exc)
            if hasattr(self, "_tmp"):
                self._tmp.cleanup()
        left = emulated_left()
        assert not left, f"emulated run left running: {left}"

    def screen(self):
        """The screen as the user sees it now, one string per row."""
        stream = pyte.ByteStream(screen := pyte.Screen(COLUMNS, ROWS))
        stream.feed(self.run.data)
        return [row.rstrip() for row in screen.display]

    def show(self):
        print("\n".join(self.screen()))

    def type(self, *keys):
        """Type text, or named keys (`up`, `enter`, `esc` …), as a user does."""
        for key in keys:
            os.write(self.run.master, KEYS.get(key, key).encode())
            time.sleep(0.15)

    def wait(self, text, seconds=8, since=0):
        """Wait for `text` in the output history after the mark `since` (a later notice can
        replace an earlier one on screen)."""
        self.run.read_until(text, seconds, since)

    def mark(self):
        return self.run.mark()

    def pick(self, label, key="enter", seconds=5):
        """Move the `> ` cursor to the first menu row with `label` as a whole word (`row_of`;
        scrolling down to it when it's off screen), then press `key` (`space` toggles a
        checkbox row)."""
        deadline = time.monotonic() + seconds
        while True:
            rows = self.screen()
            at = next((i for i, r in enumerate(rows) if re.search(r"(^|[│ ])> ", r)), None)
            want = row_of(rows, label)
            if at is not None and want is not None and at == want:
                return self.type(key)
            if time.monotonic() > deadline:
                raise AssertionError(f"no row {label!r} under the cursor:\n" + "\n".join(rows))
            if at is None:
                time.sleep(0.1)
                continue
            # A label below the visible rows of a long list: move down until it scrolls in.
            self.type("down" if want is None or want > at else "up")

    def recorded(self, file="output.log"):
        return self.run.recorded(file)

    def wait_recorded(self, line, seconds=5):
        self.run.wait_recorded(line, seconds)

    def keys_during(self, action, settle=0.5):
        """Run `action`, wait `settle` seconds, and return the `key …` lines (down and up)
        output.log recorded from before it started, so a key sent during the action itself (a
        double-tap's, on the second press) is never missed (ticket 101)."""
        before = len(self.recorded())
        action()
        time.sleep(settle)
        return [line for line in self.recorded()[before:] if line.startswith("key ")]


def test_17():
    """Developer test 17: a 3-step One per press sequence built in /configure; three presses
    run steps 1, 2, 3; holding a second at the end starts it over."""
    with Drive(akai=True) as d:
        d.wait("Pads fire on their next press", 15)
        d.type("/configure", "enter")
        d.pick("/configure")
        d.pick("Learn a pad")
        d.akai.pad(1)
        d.pick("Use observed control")
        d.pick("Normal / soft press")  # v7.9: a pad asks which press (soft or hard)
        d.pick("Sequence of steps")
        for key in ("F5", "F6", "F7"):
            d.pick("Add step")
            d.pick("Shortcut")
            d.pick("Select keys")
            d.pick("Function keys")
            d.pick(key, "space")
            d.type("enter")
            d.pick("Done selecting")
        d.pick("Done")
        d.pick("One per press")
        d.pick("Pressed")
        d.pick("Save and finish")
        d.wait("Sequence, one")
        time.sleep(0.5)
        for key in ("F5", "F6", "F7"):
            d.akai.pad(1)
            d.wait_recorded(f"key KEY_{key} up")
        mark = d.mark()
        held = d.keys_during(lambda: (d.akai.pad(1, hold=1.4), d.wait("sequence starts over at step 1", 5, since=mark)))
        assert held == [], f"the hold sent {held}, not nothing"
        sent = d.keys_during(lambda: d.akai.pad(1), 1)  # F5 up is already logged from step 1: settle, don't wait_recorded
        assert sent == ["key KEY_F5 down", "key KEY_F5 up"], f"the next press sent {sent or 'nothing'}"
    print("ok: test 17: presses 1, 2, 3 sent F5, F6, F7; the 1 s hold started over; the next press sent F5")


def check_rows():
    """Ticket 90: `pick` finds the menu row, never a title or notice with the same word."""
    screen = ["┌─ Prompts ─────────┐", "│ Delete prompt X?  │", "│ It can't be undone│",
              "│   Cancel          │", "│ > Delete          │", "└───────────────────┘"]
    assert row_of(screen, "Delete") == 4, row_of(screen, "Delete")
    assert row_of(screen, "Cancel") == 3
    screen = ["│ Already assigned: F5", "│ Replace it? Nothing changes until you save.",
              "│ > Keep it", "│   Replace"]
    assert row_of(screen, "Replace") == 3
    rows = ["│   ❚❚ Pause", "│ > [x] Pressed (fires at once)", "• Done selecting", "│   Pressedly"]
    assert [row_of(rows, w) for w in ("Pause", "Pressed", "Done selecting")] == [0, 1, 2]
    assert row_of(["│   Cancel   │ │ Delete prompt X? │"], "Delete") is None, "a title in another pane"
    print("ok: pick finds rows, not titles")


def check_real_config():
    """Ticket 91: `real_config=True` starts from a copy of the real config folder (here a
    fixture named by VIBECONSOLE_REAL_CONFIG): its Favourites show, history isn't copied, and
    the fixture is byte-for-byte unchanged afterwards."""
    import hashlib

    def snapshot(folder):
        return {p.relative_to(folder): hashlib.sha256(p.read_bytes()).hexdigest()
                for p in sorted(folder.rglob("*")) if p.is_file()}

    with tempfile.TemporaryDirectory() as directory:
        real = Path(directory)
        (real / "mappings.json").write_text(json.dumps({
            "version": 10, "vars": [], "mappings": [], "profiles": [], "lock": None,
            "favourites": ["family:browser", "family:mouse"], "sequences": [], "step_sequences": []}))
        (real / "prompts").mkdir()
        (real / "prompts/review.md").write_text("Review this.\n")
        (real / "history").mkdir()
        (real / "history/old.json").write_text("{}")
        before = snapshot(real)
        os.environ["VIBECONSOLE_REAL_CONFIG"] = str(real)
        try:
            # v7.9 ticket 172: an Akai emulator; once closed its ALSA client is gone, so
            # test_17's own Akai, later in this process, is the one the run finds.
            with Drive(akai=True, real_config=True) as d:
                d.wait("Pads fire on their next press", 15)
                d.type("2")
                d.wait("Favourites (2)")
                copied = d.run.dir / ".config/vibeconsole"
                assert (copied / "prompts/review.md").read_text() == "Review this.\n"
                assert not (copied / "history").exists(), "history is not copied"
        finally:
            del os.environ["VIBECONSOLE_REAL_CONFIG"]
        assert snapshot(real) == before, "the real folder changed"
        missing = real / "gone"
        os.environ["VIBECONSOLE_REAL_CONFIG"] = str(missing)
        try:
            with Drive(real_config=True):
                raise AssertionError("a missing real config started a run")
        except SystemExit as stop:
            assert "no real config" in str(stop), stop
        finally:
            del os.environ["VIBECONSOLE_REAL_CONFIG"]
        assert not missing.exists(), "nothing is created for a missing folder"
    print("ok: real_config copied Favourites (2) and prompts, not history; the real folder is unchanged")


if __name__ == "__main__":
    check_rows()
    check_real_config()
    test_17()

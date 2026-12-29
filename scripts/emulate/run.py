"""The emulated run, for the emulator checks (v7.8 tickets 01, 02): start the real binary in a
PTY with `--emulated <dir>`, read its screen, read what it recorded, stop it. Importing it
builds the binary first (once per script run), so a run never tests stale code (v7.9 ticket 137),
and takes this check's own copy of it (v9 ticket 151)."""
import fcntl
import json
import os
from pathlib import Path
import pty
import re
import shutil
import signal
import struct
import subprocess
import sys
import termios
import threading
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from program import program  # noqa: E402
import turns  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]
BINARY = program()  # VIBECONSOLE_BINARY picks another build, e.g. the installed one
ANSI = re.compile(rb"\x1b\[[0-9;?]*[A-Za-z]|\x1b\][^\x07]*\x07|\x1b[()][A-Z0-9]")


def hide(*nodes, late=None):
    """bwrap: no input device but `nodes` (an emulator's own), no journal, and no system or
    session bus: the emulated run records every program instead of running it, and should one
    ever slip through (systemctl suspend, gsettings), it reaches nothing (v7.8 ticket 12).
    v7.9 ticket 281: `late`, an empty folder, is the run's /dev/input instead, so a node made
    after the start can be shown with `expose(late, node)`; the real /dev/input sits at
    /dev/input/host, where nothing looks (scans read only /dev/input/event*)."""
    binds = [arg for node in nodes for arg in ("--dev-bind", str(node), str(node))]
    bus = os.environ.get("XDG_RUNTIME_DIR", f"/run/user/{os.getuid()}") + "/bus"
    inputs = ["--bind", str(late), "/dev/input", "--dev-bind", "/dev/input", "/dev/input/host"] if late \
        else ["--tmpfs", "/dev/input"]
    return ["bwrap", "--dev-bind", "/", "/", *inputs, *binds, "--tmpfs", "/run/systemd/journal",
            "--tmpfs", "/run/dbus", "--ro-bind", "/dev/null", bus]


def expose(late, node):
    """v7.9 ticket 281: show `node` (an emulator's, made after the run started) in a run hidden
    with `hide(…, late=late)`: a link to the real node under /dev/input/host."""
    (Path(late) / Path(node).name).symlink_to(f"host/{Path(node).name}")


def hold_enter(master, seconds=1.5):
    """Enter held, as a terminal gives it: a press again and again."""
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        os.write(master, b"\r")
        time.sleep(0.03)


def mapping(context, label, message, channel, id, keys, behavior="hold", action="shortcut"):
    """One mappings.json entry: a shortcut (`keys`), or another action word with no keys."""
    return {"context": context, "label": label, "input": "pad", "message": message, "channel": channel,
            "id": id, "direction": 0, "behavior": behavior, "keys": keys, "octave": None, "tempo": None,
            "arp": None, "action": action, "risky": False, "status": False}


def screen(data):
    return ANSI.sub(b" ", data).decode(errors="replace")


def without_bus(**extra):
    env = {k: v for k, v in os.environ.items() if k != "DBUS_SESSION_BUS_ADDRESS"}
    return env | extra


# What VibeConsole reads from its config folder; never history, logs or other apps' folders.
REAL_FILES = ("mappings.json", "devices.json", "agents.json", "lights.json", "settings.json", "prompts", "presets")


def real_config():
    """The real config folder: VIBECONSOLE_REAL_CONFIG, else ~/.config/vibeconsole (ticket 91)."""
    real = Path(os.environ.get("VIBECONSOLE_REAL_CONFIG") or Path.home() / ".config/vibeconsole")
    if not real.is_dir():
        raise SystemExit(f"no real config at {real}: nothing was started")
    return real


def saved_mappings(config):
    """Every Default mapping in a saved mappings.json (its path or text): v25 (v9 ticket 11)
    holds them by program, older files as one list."""
    config = json.loads(config.read_text() if isinstance(config, Path) else config)
    if "mappings" in config:
        return config["mappings"]
    programs = config["akai"]["programs"] + [layer for p in config["xbox"]["programs"] for layer in p["layers"]]
    groups = [g["mappings"] for g in programs + config["midi"] + config["legacy"]]
    return [m for group in [*groups, config["buttons"], config["answer"]] for m in group]


# What devices.json held until v14 (v9 ticket 11 moved it to mappings.json).
NO_IDLE = {"octave": None, "tempo": None, "arp": None}
OLD_DEVICES = {"version": 14, "idle": NO_IDLE, "program_idle": {str(n): NO_IDLE for n in range(1, 8)},
               "xbox_programs": [""] * 8, "xbox_mouse": ["off"] * 8}


class Run:
    def __init__(self, directory, mappings, sandbox, command=(), tuning=None, devices=None, files=None,
                 real=None, size=(110, 30)):
        if real and mappings:  # the copied mappings.json would silently drop them
            raise ValueError("mappings and a real config together: put them in the real config instead")
        self.dir = Path(directory)
        config = self.dir / ".config/vibeconsole"
        config.mkdir(parents=True)
        (config / "mappings.json").write_text(json.dumps({
            "version": 1, "vars": [], "profiles": [], "lock": None, "favourites": [], "sequences": [],
            "mappings": mappings}))
        for name in REAL_FILES if real else ():  # a copy of the real config (only read); tuning,
            source = real / name                 # devices and files still override it
            if source.is_dir():
                shutil.copytree(source, config / name)
            elif source.is_file():
                shutil.copyfile(source, config / name)
        if tuning or devices:  # the shipped devices.json with these values (v7.8 tickets 23, 51, 53)
            shipped = json.loads((ROOT / "core/defaults/devices.json").read_text())
            shipped["tuning"] |= tuning or {}
            old = OLD_DEVICES if OLD_DEVICES.keys() & (devices or {}).keys() else {}
            devices = shipped | old | (devices or {})
            (config / "devices.json").write_text(json.dumps(devices))
        for name, value in (files or {}).items():  # other config files, e.g. lights.json (ticket 94)
            (config / name).parent.mkdir(parents=True, exist_ok=True)  # e.g. presets/ (ticket 307)
            (config / name).write_text(json.dumps(value))
        self.master, self.slave = pty.openpty()
        columns, rows = size  # ticket 236: set before start, so the first screen has it too
        fcntl.ioctl(self.slave, termios.TIOCSWINSZ, struct.pack("HHHH", rows, columns, 0, 0))
        self._give_back = turns.take(akai=False)  # v9 ticket 151: not beside another check's Akai
        self.child = subprocess.Popen([*sandbox, BINARY, "--emulated", directory, *command], stdin=self.slave,
                                      stdout=self.slave, stderr=self.slave,
                                      env=without_bus(TERM="xterm-256color"), start_new_session=True)
        self.data = b""
        # Read the screen all the time: a full PTY blocks the app's next draw (and its loop).
        self._lock = threading.Lock()
        threading.Thread(target=self._read, daemon=True).start()

    def _read(self):
        while True:
            try:
                chunk = os.read(self.master, 65536)
            except OSError:
                return
            if not chunk:
                return
            with self._lock:
                self.data += chunk

    def __enter__(self):
        return self

    def __exit__(self, *_):
        # v7.8 ticket 65: bwrap dies on SIGINT without passing it on, which left the app (an
        # emulated detect) running. The run has its own process group (bwrap and the app, only
        # what this Run started), so SIGINT goes to both: the app quits cleanly, releasing keys.
        group = self.child.pid
        try:
            os.killpg(group, signal.SIGINT)
            deadline = time.monotonic() + 5
            while time.monotonic() < deadline:
                self.child.poll()  # reap bwrap, or the group never empties
                os.killpg(group, 0)
                time.sleep(0.05)
            os.killpg(group, signal.SIGKILL)
            self.child.wait()  # reap bwrap: no zombie left behind
            raise TimeoutError(f"the emulated run didn't quit within 5 s of SIGINT: {self.child.args}")
        except ProcessLookupError:
            pass  # the group is empty: everything it started has quit
        finally:
            os.close(self.slave)
            time.sleep(0.1)
            os.close(self.master)
            self._give_back()

    def mark(self):
        """Where the screen is now, for `read_until(since=…)`."""
        return len(self.data)

    def read_until(self, token, seconds=8, since=0):
        """Wait for `token` on screen (only in what's drawn after the mark `since`)."""
        flat = lambda text: " ".join(text.split())  # a screen's spacing is layout, not content
        deadline = time.monotonic() + seconds
        while flat(token) not in flat(screen(self.data[since:])) and time.monotonic() < deadline:
            time.sleep(0.05)
        assert flat(token) in flat(screen(self.data[since:])), (token, flat(screen(self.data[since:]))[-1500:])

    def xbox_ready(self, xbox, seconds=15):
        """Tap A until the run records its Enter (the built-in default): the controller is open
        and startup is over. Not a notice: gilrs sends no Connected for a controller already
        there; the startup notice is "Xbox controller ready" (v7.8 tickets 68, 72)."""
        deadline = time.monotonic() + seconds
        while "key KEY_ENTER up" not in self.recorded():
            assert time.monotonic() < deadline, ("the run never read the Xbox emulator", screen(self.data)[-1500:])
            xbox.tap("A")
            ends = time.monotonic() + 1
            while "key KEY_ENTER up" not in self.recorded() and time.monotonic() < ends:
                time.sleep(0.05)

    def recorded(self, file="output.log"):
        path = self.dir / file
        return path.read_text().splitlines() if path.exists() else []

    def wait_recorded(self, line, seconds=5):
        deadline = time.monotonic() + seconds
        while line not in self.recorded() and time.monotonic() < deadline:
            time.sleep(0.05)
        assert line in self.recorded(), (line, self.recorded())

    def keys_during(self, action, settle=0.5, prefix="key "):
        """Run `action`, wait `settle` seconds, and return the `key …` lines (down and up)
        output.log recorded from before it started, so a key sent during the action itself (a
        double-tap's, on the second press) is never missed (tickets 101, 177). `prefix="rumble "`
        returns the rumbles instead, a tuple both (ticket 178)."""
        before = len(self.recorded())
        action()
        time.sleep(settle)
        return [line for line in self.recorded()[before:] if line.startswith(prefix)]

    def no_keys_during(self, action, settle=0.5, what="the action"):
        """Run `action` (as `keys_during`) and fail naming the keys it sent, if any (ticket 179).
        Not an assert: `python -O` would skip the action too."""
        if keys := self.keys_during(action, settle):
            raise AssertionError(f"{what} sent {keys}, not nothing")


def service():
    """The real login service's state, process ID and run state; read only."""
    shown = subprocess.run(["systemctl", "--user", "show", "vibeconsole.service", "-p", "ActiveState,SubState,MainPID"],
                           capture_output=True, text=True).stdout.split()
    runtime = os.environ.get("XDG_RUNTIME_DIR", f"/run/user/{os.getuid()}")
    state = Path(runtime) / "vibeconsole/run-state"
    return shown, state.read_text() if state.exists() else None


def describe(sandbox):
    """A normal (not emulated) run's view of the devices; read-only, opens nothing."""
    return subprocess.run([*sandbox, BINARY, "describe"], capture_output=True, text=True,
                          env=without_bus(NO_COLOR="1")).stdout

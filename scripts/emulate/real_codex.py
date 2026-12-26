"""The real binary with a real Codex (15 Dec 2026, developer tests 152 and 316): NOT --emulated,
which would replace `codex` with the recorder. Isolated: bwrap (hide(): no session bus, no journal;
/dev/input an empty folder showing only its own "VibeConsole …" nodes), a temp HOME and
XDG_RUNTIME_DIR, a fake lsusb, Wispr Flow's start off, and a non-Akai emulated MIDI port as the
active device (pads only, no shortcut mapped, so its uinput keyboard types nothing). Codex is the
real one with the real ~/.codex (its sessions land there), through a wrapper that logs each launch
and may add one flag or delay one agent's start. The login service must be stopped first
(`vibeconsole startup-stop`; the run refuses beside it), and started again after."""
import json, os, pty, re, shutil, signal, subprocess, sys, tempfile, threading, time, fcntl, termios, struct
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parent))
import akai
import xbox
from run import BINARY, hide, screen, expose, mapping
import pyte

NAME = "Emulated other keyboard"
DEVICE = f"{NAME}:{NAME}"
CODEX = shutil.which("codex")


class Real:
    def __init__(self, folder, agents, mappings, prompts, size=(160, 40), flag=True, slow=None, extra=None,
                 pad=None):
        """`folder`: the run's HOME, kept by the caller (a second run reuses its state). `extra`:
        more mappings.json fields (e.g. a newer version and single_use). `pad`: `gamepad()`'s, which
        the run reads too; give it `silent_buttons()` as mappings."""
        self.size = size
        self.dir = Path(folder)
        cfg = self.dir / ".config/vibeconsole"
        (cfg / "prompts").mkdir(parents=True, exist_ok=True)
        for name, text in prompts.items():
            (cfg / "prompts" / name).write_text(text)  # prompt files have no extension
        (cfg / "mappings.json").write_text(json.dumps({"version": 11, "vars": [], "mappings": mappings, "profiles": [],
                                                       "lock": None, "favourites": [], "sequences": [], "step_sequences": []}
                                                      | (extra or {})))
        (cfg / "agents.json").write_text(json.dumps({"version": 3, "default_agent": "Codex", "agent_model": "",
                                                     "agent_installer": "auto", "agent_dir": None, "agents": agents}))
        settings = json.loads(Path(__file__).resolve().parents[2].joinpath("core/defaults/settings.json").read_text())
        (cfg / "settings.json").write_text(json.dumps(settings | {"start_flow": False}))  # never start Wispr Flow
        shipped = json.loads(Path(__file__).resolve().parents[2].joinpath("core/defaults/devices.json").read_text())
        (cfg / "devices.json").write_text(json.dumps(shipped | {"midi_devices": [DEVICE], "midi_active": DEVICE}))
        run = self.dir / "run"
        run.mkdir(mode=0o700, exist_ok=True)
        bin_dir = self.dir / "bin"
        bin_dir.mkdir(exist_ok=True)  # may hold the caller's own wrappers (claude(): tmux)
        (bin_dir / "lsusb").write_text("#!/bin/sh\nexit 1\n")
        extra = " --enable default_mode_request_user_input" if flag else ""
        # `slow`: this agent's real Codex starts 5 s late (its socket path names it).
        delay = f'case "$*" in *app-server-{slow}.sock*) sleep 5;; esac\n' if slow else ""
        (bin_dir / "codex").write_text(f'#!/bin/sh\necho "$(date +%s.%N) $@" >> {self.dir}/codex-calls.log\n{delay}exec {CODEX} "$@"{extra}\n')
        for f in ("lsusb", "codex"):
            (bin_dir / f).chmod(0o755)
        real, akai.NAME = akai.NAME, NAME
        try:
            self.midi = akai.Akai()
        finally:
            akai.NAME = real
        # /dev/input hidden (no real controller reaches it): an empty folder of the run's own, where
        # only nodes named "VibeConsole …" (its own virtual keyboard, with the login service
        # stopped) are shown, so it can register its keyboard. /dev/uinput kept: the keyboard
        # types only shortcut mappings, and this config has none.
        late = self.dir / "input"
        late.mkdir(exist_ok=True)
        for old in late.iterdir():
            old.unlink()
        if pad:
            expose(late, pad.node)
        self.exposed = []
        before = {p.name for p in Path("/dev/input").glob("event*")}
        def watch():
            while not getattr(self, "done", False):
                for node in Path("/dev/input").glob("event*"):
                    if node.name in before or node.name in self.exposed:
                        continue
                    try:
                        name = Path(f"/sys/class/input/{node.name}/device/name").read_text().strip()
                    except OSError:
                        continue
                    before.add(node.name)
                    if name.startswith("VibeConsole"):
                        expose(late, node)
                        self.exposed.append(node.name)
                time.sleep(0.01)
        threading.Thread(target=watch, daemon=True).start()
        sandbox = hide(late=late)
        if pad:  # with a controller it may drive lights: the user's own real one gets none
            sandbox += ["--ro-bind", "/sys", "/sys", "--tmpfs", "/dev/bus/usb"]
        env = {k: v for k, v in os.environ.items() if k != "DBUS_SESSION_BUS_ADDRESS"}
        env |= {"HOME": str(self.dir), "XDG_RUNTIME_DIR": str(run), "TERM": "xterm-256color",
                "CODEX_HOME": str(Path.home() / ".codex"), "PATH": f"{bin_dir}:{os.environ['PATH']}"}
        env.pop("XDG_CONFIG_HOME", None)
        self.master, self.slave = pty.openpty()
        fcntl.ioctl(self.slave, termios.TIOCSWINSZ, struct.pack("HHHH", size[1], size[0], 0, 0))
        trace = ["strace", "-f", "-e", "trace=execve", "-e", "signal=none", "-o", str(self.dir / "strace.log")] \
            if os.environ.get("TRACE") else []
        self.child = subprocess.Popen([*trace, *sandbox, str(BINARY)], stdin=self.slave, stdout=self.slave, stderr=self.slave,
                                      env=env, start_new_session=True)
        self.data = b""
        threading.Thread(target=self._read, daemon=True).start()

    def _read(self):
        while True:
            try:
                chunk = os.read(self.master, 65536)
            except OSError:
                return
            if not chunk:
                return
            self.data += chunk

    def screen(self):
        s = pyte.Screen(*self.size); pyte.ByteStream(s).feed(self.data)
        return [r.rstrip() for r in s.display]

    def flat(self, since=0):
        return " ".join(screen(self.data[since:]).split())

    def wait(self, text, seconds=10, since=0):
        end = time.monotonic() + seconds
        while " ".join(text.split()) not in self.flat(since):
            assert time.monotonic() < end, (text, self.flat(since)[-2000:])
            time.sleep(0.05)

    def type(self, *keys):
        K = {"enter": "\r", "esc": "\x1b", "down": "\x1b[B", "up": "\x1b[A"}
        for k in keys:
            os.write(self.master, K.get(k, k).encode()); time.sleep(0.15)

    def connect(self):
        """The run is up and reading the device (its pads fire from the start since 15 Dec)."""
        self.wait("| RUNNING", 20)
        self.wait(f"MIDI 💡 ON connected {DEVICE}", 10)

    def quit(self):
        try:
            os.killpg(self.child.pid, signal.SIGINT)
            end = time.monotonic() + 15
            while time.monotonic() < end:
                self.child.poll(); os.killpg(self.child.pid, 0); time.sleep(0.05)
            os.killpg(self.child.pid, signal.SIGKILL); self.child.wait()
            raise TimeoutError("didn't quit in 15 s")
        except ProcessLookupError:
            pass

    def close(self):
        try:
            self.quit()
        finally:
            self.done = True
            self.midi.close()
            os.close(self.slave); time.sleep(0.1); os.close(self.master)


def gamepad():
    """v9 ticket 164: an emulated Xbox controller for a run that isn't --emulated, which reads no
    device named as an emulator. So any other VibeConsole would read this one: none may run."""
    if running := list(xbox.vibeconsoles()):
        raise SystemExit(f"VibeConsole runs ({running}) and would read this controller; stop it first. "
                         "Nothing was created.")
    real, xbox.NAME = xbox.NAME, "Emulated other Xbox Controller"
    try:
        return xbox.Xbox()
    finally:
        xbox.NAME = real


def silent_buttons(**actions):
    """Every Xbox button of layer 1 does nothing (`actions`: A="answer" …): the run's keyboard is
    real, and the built-in layout would type on the desktop."""
    names = ["A", "B", "X", "Y", "LB", "RB", "LT", "RT", "View", "Menu", "Xbox", "LS", "RS",
             "up", "down", "left", "right"]
    return [mapping(239, name, "button", 1, i, None, "trigger", actions.get(name, "nothing"))
            for i, name in enumerate(names) if name not in ("LB", "Xbox")]


def answer(r, controller, keys, says="Answering tee (needs a decision)"):
    """v9 ticket 164: Y starts Answer mode on `tee`, D-pad down moves, A accepts only held for one
    second. `keys()`: what the stand-in read so far, as it prints it."""
    before, mark = len(keys()), len(r.data)
    controller.tap("Y")
    r.wait(says, 8, since=mark)
    controller.dpad("down")
    controller.dpad(None)
    until("the arrow", lambda: len(keys()) == before + 1, 8)
    mark = len(r.data)
    controller.tap("A")
    r.wait("hold 1 s to accept", 5, since=mark)
    assert len(keys()) == before + 1, keys()
    mark = len(r.data)
    controller.tap("A", hold=1.4)
    until("Enter", lambda: len(keys()) == before + 2, 8)
    r.wait("No agent waits any more", 10, since=mark)
    controller.dpad("down")  # Answer mode is over
    controller.dpad(None)
    time.sleep(1)
    print("ok: the Xbox controller answered it:", keys()[before:])
    assert len(keys()) == before + 2 and "[B" in keys()[before], keys()


def pad(ram, k=0):
    return {"context": 240, "label": f"Pad {k + 1}", "input": "pad", "message": "note", "channel": ram[0x10] + 1,
            "id": ram[0x24 + 3 * k], "direction": 0, "behavior": "trigger", "keys": None, "octave": None,
            "tempo": None, "arp": None, "action": None, "risky": False, "status": False}




def tmux(*args):
    return subprocess.run(["tmux", *args], capture_output=True, text=True).stdout


def pane():
    return tmux("capture-pane", "-p", "-J", "-S", "-200", "-t", "=vibe:=claude")


def until(what, ok, seconds):
    end = time.monotonic() + seconds
    while not ok():
        assert time.monotonic() < end, f"timed out: {what}"
        time.sleep(0.2)


def pick(r, label, seconds=5):
    """drive.py's pick: move the `> ` cursor to the first menu row with `label` (row_of), then
    Enter. Never Enter elsewhere: on an agent's row Enter is Go to."""
    from drive import row_of
    end = time.monotonic() + seconds
    while True:
        rows = r.screen()
        at = next((i for i, row in enumerate(rows) if re.search(r"(^|[│ ])> ", row)), None)
        want = row_of(rows, label)
        if at is not None and at == want:
            return r.type("enter")
        assert time.monotonic() < end, f"no row {label!r} under the cursor:\n" + "\n".join(rows)
        if at is None:
            time.sleep(0.1)
            continue
        r.type("down" if want is None or want > at else "up")


def claude(root, home, work, cases=""):
    """16 Dec 2026 (developer tests 320, 15): the real `claude` (real ~/.claude) in a tmux server
    of the run's own (TMUX_TMPDIR=root), session vibe, window claude, in `work`; VibeConsole's tmux
    goes through a wrapper logging each call to home/tmux-calls.log, `cases` its extra shell case
    arms. Returns the agents list for Real. Call before Real (it inherits os.environ)."""
    (home / "run").mkdir(parents=True, mode=0o700)
    (home / "bin").mkdir()
    work.mkdir()
    real = shutil.which("tmux")
    (home / "bin/tmux").write_text(f'#!/bin/sh\necho "$(date +%s.%N) $*" >> {home}/tmux-calls.log\n'
                                   f'case "$*" in\n{cases}esac\nexec {real} "$@"\n')
    (home / "bin/tmux").chmod(0o755)
    # Not this shell's own Claude or Orca: their variables would point the test Claude's hooks
    # (and Orca's) at the pane the script runs in, and set its effort.
    for name in [n for n in os.environ if n.startswith(("CLAUDE", "ORCA_", "TMUX"))]:
        del os.environ[name]
    os.environ["TMUX_TMPDIR"] = str(root)
    # As VibeConsole's own start of the agent: its hooks name it and read the run's config.
    env = os.environ | {"XDG_RUNTIME_DIR": str(home / "run"), "XDG_CONFIG_HOME": str(home / ".config"),
                        "VIBECONSOLE_AGENT": "claude"}
    subprocess.run(["tmux", "new-session", "-d", "-s", "vibe", "-n", "claude", "-c", str(work), "-x", "160",
                    "-y", "40", "claude"], env=env, check=True)
    return [{"name": "claude", "launch": "claude", "window": "claude", "dir": str(work), "octave": 1, "host": "tmux"}]


def claude_ready(r, home):
    """Past Claude's trust question, then one real turn: no hook reports a fresh Claude, its Stop
    hook says finished. Waits until Live shows claude running."""
    until("Claude's start", lambda: "trust" in pane().lower() or "❯" in pane(), 60)
    time.sleep(1)
    if "trust" in pane().lower():
        tmux("send-keys", "-t", "=vibe:=claude", "Enter")
    until("Claude's prompt", lambda: "trust" not in pane().lower() and "❯" in pane(), 60)
    time.sleep(2)
    tmux("send-keys", "-t", "=vibe:=claude", "-l", "Reply with the single word: ready")
    time.sleep(0.5)
    tmux("send-keys", "-t", "=vibe:=claude", "Enter")
    state = home / "run/vibeconsole/agent-claude"
    until("Claude's Stop hook", lambda: state.is_file() and state.read_text() == "finished\n", 90)
    until("claude running on Live", lambda: any("claude" in l and "NOT RUNNING" not in l and "work" in l
                                                for l in r.screen()), 15)

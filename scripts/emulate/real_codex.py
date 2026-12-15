"""The real binary with a real Codex (15 Dec 2026, developer tests 152 and 316): NOT --emulated,
which would replace `codex` with the recorder. Isolated: bwrap (hide(): no session bus, no journal;
/dev/input an empty folder showing only its own "VibeConsole …" nodes), a temp HOME and
XDG_RUNTIME_DIR, a fake lsusb, Wispr Flow's start off, and a non-Akai emulated MIDI port as the
active device (pads only, no shortcut mapped, so its uinput keyboard types nothing). Codex is the
real one with the real ~/.codex (its sessions land there), through a wrapper that logs each launch
and may add one flag or delay one agent's start. The login service must be stopped first
(`vibeconsole startup-stop`; the run refuses beside it), and started again after."""
import json, os, pty, shutil, signal, subprocess, sys, tempfile, threading, time, fcntl, termios, struct
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parent))
import akai
from run import BINARY, hide, screen, expose
from drive import Drive
import pyte

NAME = "Emulated other keyboard"
DEVICE = f"{NAME}:{NAME}"
CODEX = shutil.which("codex")


class Real:
    def __init__(self, folder, agents, mappings, prompts, size=(160, 40), flag=True, slow=None):
        """`folder`: the run's HOME, kept by the caller (a second run reuses its state)."""
        self.size = size
        self.dir = Path(folder)
        cfg = self.dir / ".config/vibeconsole"
        (cfg / "prompts").mkdir(parents=True, exist_ok=True)
        for name, text in prompts.items():
            (cfg / "prompts" / name).write_text(text)  # prompt files have no extension
        (cfg / "mappings.json").write_text(json.dumps({"version": 11, "vars": [], "mappings": mappings, "profiles": [],
                                                       "lock": None, "favourites": [], "sequences": [], "step_sequences": []}))
        (cfg / "agents.json").write_text(json.dumps({"version": 3, "default_agent": "Codex", "agent_model": "",
                                                     "agent_installer": "auto", "agent_dir": None, "agents": agents}))
        settings = json.loads(Path(__file__).resolve().parents[2].joinpath("core/defaults/settings.json").read_text())
        (cfg / "settings.json").write_text(json.dumps(settings | {"start_flow": False}))  # never start Wispr Flow
        shipped = json.loads(Path(__file__).resolve().parents[2].joinpath("core/defaults/devices.json").read_text())
        (cfg / "devices.json").write_text(json.dumps(shipped | {"midi_devices": [DEVICE], "midi_active": DEVICE}))
        run = self.dir / "run"
        run.mkdir(mode=0o700, exist_ok=True)
        bin_dir = self.dir / "bin"
        bin_dir.mkdir(exist_ok=True)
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

    def pick(self, label):
        Drive.pick(self, label)

    def connect(self):
        """A non-Akai device's pads stay dead at start until Pause and Resume (found 15 Dec)."""
        self.wait("| RUNNING |", 20)
        time.sleep(1)
        self.pick("Pause"); time.sleep(1); self.pick("Resume")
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


def pad(ram, k=0):
    return {"context": 240, "label": f"Pad {k + 1}", "input": "pad", "message": "note", "channel": ram[0x10] + 1,
            "id": ram[0x24 + 3 * k], "direction": 0, "behavior": "trigger", "keys": None, "octave": None,
            "tempo": None, "arp": None, "action": None, "risky": False, "status": False}



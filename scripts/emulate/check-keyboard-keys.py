#!/usr/bin/python3
"""v7.9 ticket 333: the real window extension and VibeConsole's real key catching, in an
isolated headless GNOME Shell (own home, session bus, empty system bus, no input devices).
Keys are injected into that GNOME only; the desktop in use is never touched.

Shown: a picked key reaches VibeConsole (once, no repeat) and not the window in front, also
after it was let go with Shift down; other keys, and the picked key with Shift, reach the window; the key types again when
VibeConsole is killed, and when the extension is turned off (as the lock screen does); the
extension itself refuses Enter. Not shown: how long a key is held, which VibeConsole reads
from the real keyboard (here there is none, so each press is a tap).

Run: scripts/emulate/check-keyboard-keys.py (system Python: needs its gi, GTK 4, gnome-shell
and bwrap). About 25 s after the build.
"""
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
UUID = "vibeconsole@vibeconsole.local"
ONE, KP7, KP8, B, SHIFT = 2, 71, 72, 48, 42
STALLED = 3  # exit code: GNOME never finished starting


def client():
    """The window in front: says each key it gets (X keycode minus 8)."""
    import gi

    gi.require_version("Gtk", "4.0")
    from gi.repository import Gtk

    def start(app):
        window = Gtk.ApplicationWindow(application=app, title="check")
        keys = Gtk.EventControllerKey()
        keys.connect("key-pressed", lambda _c, _v, code, _s: print("KEY", code - 8, "down", flush=True))
        keys.connect("key-released", lambda _c, _v, code, _s: print("KEY", code - 8, "up", flush=True))
        window.add_controller(keys)
        window.present()

    app = Gtk.Application(application_id="org.vibeconsole.check")
    app.connect("activate", start)
    app.run([])


class Heard:
    """A child's output lines, read as they come."""

    def __init__(self, name, argv, root, **env):
        self.path = root / f"{name}.log"
        self.child = subprocess.Popen(argv, stdin=subprocess.PIPE, text=True,
                                      stdout=self.path.open("wb"), stderr=subprocess.STDOUT,
                                      env={**os.environ, **env})
        self.seen = 0

    def new(self):
        lines = [line for line in self.path.read_text().splitlines() if line.startswith("KEY ")]
        fresh, self.seen = lines[self.seen:], len(lines)
        return [line[4:] for line in fresh]

    def wait(self, text, seconds=15):
        until = time.monotonic() + seconds
        while text not in self.path.read_text():
            if time.monotonic() > until:
                raise SystemExit(f"FAIL: no {text!r} in {self.path.name}:\n{self.path.read_text()[-3000:]}")
            time.sleep(0.05)


def session(root, binary):
    """Inside the isolated session."""
    import gi

    gi.require_version("Gio", "2.0")
    from gi.repository import Gio, GLib

    setting = ["gsettings", "set", "org.gnome.shell"]
    subprocess.run([*setting, "enabled-extensions", f"['{UUID}']"], check=True)
    subprocess.run([*setting, "welcome-dialog-last-shown-version", "999"], check=True)
    shell = Heard("shell", ["gnome-shell", "--headless", "--no-x11", "--wayland-display", "wl-check",
                            "--virtual-monitor", "1280x720"], root)
    bus = Gio.bus_get_sync(Gio.BusType.SESSION)

    def call(name, path, interface, method, args=None):
        return bus.call_sync(name, path, interface, method, args, None, 0, 5000, None).unpack()

    def ready(name):
        until = time.monotonic() + 45
        while not call("org.freedesktop.DBus", "/", "org.freedesktop.DBus", "NameHasOwner",
                       GLib.Variant("(s)", (name,)))[0]:
            if time.monotonic() > until:
                raise SystemExit(f"FAIL: {name} never came:\n{shell.path.read_text()[-3000:]}")
            time.sleep(0.1)

    ready("org.vibeconsole.Windows")
    remote = "org.gnome.Mutter.RemoteDesktop"
    ready(remote)
    device = call(remote, "/org/gnome/Mutter/RemoteDesktop", remote, "CreateSession")[0]
    call(remote, device, f"{remote}.Session", "Start")

    def key(code, down):
        call(remote, device, f"{remote}.Session", "NotifyKeyboardKeycode", GLib.Variant("(ub)", (code, down)))

    def tap(code, hold=0.05):
        key(code, True)
        time.sleep(hold)
        key(code, False)
        time.sleep(0.25)

    def catching():
        heard = Heard("vibeconsole", [binary, "--ignored", "--exact", "--nocapture",
                                      "keyboard_keys::tests::catches_in_an_isolated_gnome"], root,
                      VIBECONSOLE_ISOLATED_GNOME="1")
        heard.wait("CATCHING refused=[]")
        return heard

    def same(what, got, wanted):
        if got != wanted:
            logs = "\n".join(f"-- {log.name}\n{log.read_text()[-1500:]}" for log in sorted(root.glob("*.log")))
            raise SystemExit(f"{logs}\nFAIL: {what}: {got}, not {wanted}")
        print(f"ok: {what}", flush=True)

    ours = catching()  # GNOME is still starting, as when the login service asks at login
    # GNOME opens in the overview; closing it before it is open would stop GNOME's startup.
    overview = ("org.gnome.Shell", "/org/gnome/Shell", "org.freedesktop.DBus.Properties")
    until = time.monotonic() + 10
    while not call(*overview, "Get", GLib.Variant("(ss)", ("org.gnome.Shell", "OverviewActive")))[0]:
        if time.monotonic() > until:
            raise SystemExit(STALLED)
        time.sleep(0.1)
    time.sleep(1)  # it counts as open a moment before GNOME has finished starting
    call(*overview, "Set", GLib.Variant("(ssv)", ("org.gnome.Shell", "OverviewActive", GLib.Variant("b", False))))
    window = Heard("window", ["/usr/bin/python3", __file__, "client"], root,
                   WAYLAND_DISPLAY="wl-check", GDK_BACKEND="wayland")
    # A window takes the keyboard only once there is one.
    until = time.monotonic() + 15
    while "48 up" not in window.new():
        if time.monotonic() > until:
            raise SystemExit(f"FAIL: the window gets no keys:\n{window.path.read_text()[-1500:]}")
        time.sleep(0.5)
        tap(B)
    time.sleep(0.3)
    window.new()

    tap(KP7)
    tap(KP7, hold=1.0)
    same("a picked key arrives once, also held", ours.new(),
         ["71 down", "71 up"] * 2)
    same("the window in front doesn't get it", window.new(), [])
    tap(ONE)
    same("nor the digit 1, whose keycode is one hex digit", (ours.new(), window.new()), (["2 down", "2 up"], []))
    tap(KP8)
    tap(B)
    key(SHIFT, True)
    tap(KP7)
    key(SHIFT, False)
    time.sleep(0.2)
    same("other keys, and the picked key with Shift, reach the window", window.new(),
         ["72 down", "72 up", "48 down", "48 up", "42 down", "71 down", "71 up", "42 up"])
    same("and VibeConsole gets none of those", ours.new(), [])
    key(KP7, True)
    key(SHIFT, True)
    key(KP7, False)
    key(SHIFT, False)
    time.sleep(0.2)
    window.new()
    ours.new()
    tap(KP7)
    same("let go with Shift down, it still arrives the next time", (ours.new(), window.new()),
         (["71 down", "71 up"], []))
    # v9 ticket 117: a caught key never reaches the window, whichever keyboard sends it, so
    # VibeConsole takes it out of the catch before it presses it, and puts it back after.
    def ask(keys):
        ours.child.stdin.write(f"{keys}\n")
        ours.child.stdin.flush()
        ours.wait(f"ASKED {keys}\n")

    ask("2 67")
    for code in (KP7, B, KP7, KP7):
        tap(code)
    same("a key given back is typed, in order, once each, and fires nothing", (window.new(), ours.new()),
         ([f"{code} {way}" for code in (KP7, B, KP7, KP7) for way in ("down", "up")], []))
    tap(ONE)
    same("the other picked keys stay caught", (ours.new(), window.new()), (["2 down", "2 up"], []))
    key(KP7, True)
    time.sleep(0.05)
    ask("2 67 71")
    key(KP7, False)
    time.sleep(0.2)
    same("let go after it is caught again, the window still gets the release", (window.new(), ours.new()),
         (["71 down", "71 up"], []))
    tap(KP7)
    same("and then it is caught as before", (ours.new(), window.new()), (["71 down", "71 up"], []))
    try:
        call("org.vibeconsole.Windows", "/org/vibeconsole/Windows", "org.vibeconsole.Windows",
             "CatchKeys", GLib.Variant("(aus)", ([28], f"{os.environ['XDG_RUNTIME_DIR']}/vibeconsole/x")))
        said = "caught"
    except GLib.Error as error:
        said = error.message
    same("the extension refuses to catch Enter, and keeps what it caught",
         ("never caught" in said, ours.child.poll()), (True, None))
    left = [p.name for p in Path(os.environ["XDG_RUNTIME_DIR"], "vibeconsole").iterdir()]
    same("the socket's file is gone", left, [])

    ours.child.kill()
    ours.child.wait()
    time.sleep(0.3)
    tap(KP7)
    same("VibeConsole killed: the key types again", window.new(), ["71 down", "71 up"])

    ours = catching()
    subprocess.run(["gnome-extensions", "disable", UUID], check=True)
    ours.wait("LET GO")
    tap(KP7)
    same("the extension turned off: VibeConsole is told and the key types again", window.new(),
         ["71 down", "71 up"])
    log = shell.path.read_text()
    same("no error from the extension", [line for line in log.splitlines() if UUID in line
                                             and "CatchKeys@" not in line], [])  # Enter, above
    shell.child.terminate()


def main():
    for tool in ("bwrap", "gnome-shell", "dbus-run-session", "cargo"):
        if not shutil.which(tool):
            raise SystemExit(f"needs {tool}")
    build = subprocess.run(["cargo", "test", "--locked", "--no-run", "--bin", "vibeconsole",
                            "--message-format", "json"], cwd=REPO, check=True, stdout=subprocess.PIPE, text=True)
    binary = next(r["executable"] for r in map(json.loads, build.stdout.splitlines())
                  if r.get("executable") and r["target"]["name"] == "vibeconsole")
    # A headless GNOME 50.6 often stalls while starting: 6 of 12 runs without this extension and
    # without catching anything, 10 of 18 with (19 Dec 2026). A new one is started then.
    for _ in range(6):
        if check(binary) != STALLED:
            return
        print("GNOME stalled while starting; starting a new one", flush=True)
    raise SystemExit("FAIL: GNOME never finished starting")


def check(binary):
    with tempfile.TemporaryDirectory(prefix="vibeconsole-keys-") as folder:
        root = Path(folder)
        extension = root / "data/gnome-shell/extensions" / UUID
        shutil.copytree(REPO / "extension", extension)
        (root / "run").mkdir(mode=0o700)
        (root / "bus.conf").write_text(
            f"""<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig><type>system</type><listen>unix:path={root}/run/system</listen><policy context="default">
<allow send_destination="*" eavesdrop="true"/><allow eavesdrop="true"/><allow own="*"/></policy></busconfig>""")
        env = {"PATH": "/usr/bin", "HOME": str(root), "XDG_RUNTIME_DIR": f"{root}/run",
               "XDG_CONFIG_HOME": f"{root}/config", "XDG_DATA_HOME": f"{root}/data",
               "XDG_CACHE_HOME": f"{root}/cache", "GSETTINGS_BACKEND": "keyfile", "LANG": "C.UTF-8",
               "DBUS_SYSTEM_BUS_ADDRESS": f"unix:path={root}/run/system"}
        # --dev: no /dev/input, /dev/uinput or graphics card; /run/dbus hidden: no real system bus.
        run = subprocess.run(
            ["bwrap", "--dev-bind", "/", "/", "--dev", "/dev", "--tmpfs", "/run/dbus", "--unshare-pid",
             "--die-with-parent", "--chdir", str(root), "timeout", "120", "dbus-run-session", "--",
             "sh", "-c", 'dbus-daemon --config-file=bus.conf --fork --nopidfile && exec "$@"', "sh",
             "/usr/bin/python3", __file__, "session", str(root), binary],
            env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        print(run.stdout, end="")
        if run.returncode not in (0, STALLED):
            raise SystemExit(f"{run.stderr[-9000:]}\nFAIL (exit {run.returncode})")
        return run.returncode


if __name__ == "__main__":
    if sys.argv[1:2] == ["client"]:
        client()
    elif sys.argv[1:2] == ["session"]:
        session(Path(sys.argv[2]), sys.argv[3])
    else:
        main()

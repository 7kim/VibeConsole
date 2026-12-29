# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v9 ticket 195: the login service's own loop (`--emulated <dir> daemon`) on the Akai emulator.
Run: uv run scripts/emulate/check-login-service.py (VIBECONSOLE_BINARY=… for the installed build)

Checks, in drive.py's sandbox: a pad press fires its shortcut; What needs me? and Open VibeConsole each record one
terminal start and run nothing; SIGTERM, as systemd sends it, releases a held key and removes the run state file.
The real login service, if one runs, keeps its state and process ID; it is only read.
"""
import ast
import os
from pathlib import Path
import signal
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from akai import load_programs  # noqa: E402
from drive import Drive  # noqa: E402
from run import mapping, service  # noqa: E402
from xbox import vibeconsoles  # noqa: E402

RAM = load_programs()[1]  # Program 1


def pad(n, keys, action="shortcut"):
    return mapping(0, f"Bank A Pad {n}", "note", RAM[0x10] + 1, RAM[0x24 + 3 * (n - 1)], keys,
                   "hold" if keys else "trigger", action)


def terminals(d):
    """The starts of VibeConsole's own program recorded so far, each its list of words."""
    calls = [ast.literal_eval(line) for line in d.recorded("tools.log")]
    return [call for call in calls if any(word.startswith("/") and word.endswith("/vibeconsole") for word in call)]


def opens(d, n, count):
    d.akai.pad(n)
    deadline = time.monotonic() + 8
    while len(terminals(d)) < count:
        assert time.monotonic() < deadline, (d.recorded("tools.log"), "\n".join(d.screen()))
        time.sleep(0.05)
    time.sleep(0.5)  # a second one would be recorded by now
    assert len(terminals(d)) == count, terminals(d)
    return terminals(d)[-1]


def main():
    before = service()
    pads = [pad(1, "F5"), pad(2, None, "what-needs-me"), pad(3, None, "open-vibeconsole"),
            pad(4, "Shift")]
    with Drive(akai=True, mappings=pads, command=("daemon",), size=(300, 60)) as d:
        started = time.monotonic()  # its turn has come
        apps = d.run.dir / ".local/share/applications"  # a machine without a terminal app has this one
        apps.mkdir(parents=True)
        (apps / "check-terminal.desktop").write_text(
            "[Desktop Entry]\nType=Application\nName=Check terminal\nExec=check-terminal\nCategories=TerminalEmulator;\n")
        state = d.run.dir / "run/vibeconsole/run-state"
        while not (state.exists() and state.read_text().startswith("running")):
            assert d.run.child.poll() is None and time.monotonic() - started < 20, "\n".join(d.screen())
            time.sleep(0.05)
        print(f"ok: the service runs after {time.monotonic() - started:.1f} s, and waits for no Wispr Flow")
        sent = d.keys_during(lambda: (d.akai.pad(1), d.wait_recorded("key KEY_F5 up")))
        assert sent == ["key KEY_F5 down", "key KEY_F5 up"], sent
        print("ok: a pad press fired its shortcut")
        call = opens(d, 2, 1)
        assert call[:2] == ["systemd-run", "--user"] and "--scope" in call, call  # it outlives the service
        assert call[-1] == "--needs-me", call
        print("ok: What needs me? records one terminal start:", call)
        call = opens(d, 3, 2)
        assert call[0] == "systemd-run" and call[-1].endswith("/vibeconsole"), call
        print("ok: Open VibeConsole records one:", call)
        d.akai.pad_down(4)
        d.wait_recorded("key KEY_LEFTSHIFT down")
        assert "key KEY_LEFTSHIFT up" not in d.recorded()
        [pid] = [int(pid) for pid, _, of in vibeconsoles() if of == d.folder]
        os.kill(pid, signal.SIGTERM)  # the service itself, as KillMode=mixed does
        assert d.run.child.wait(timeout=10) == 0
        try:  # before `Drive` ends what it finds
            os.killpg(d.run.child.pid, 0)
            raise AssertionError(f"a process of the run outlived SIGTERM: group {d.run.child.pid}")
        except ProcessLookupError:
            pass
        assert d.recorded()[-1] == "key KEY_LEFTSHIFT up", d.recorded()
        assert not state.exists(), state.read_text()
        print("ok: SIGTERM released the held Shift, removed the run state file and ended with 0")
    after = service()  # its run state may change with a screen lock or a program: shown, not compared
    assert after[0] == before[0], (before, after)
    print("ok: nothing of the run is left")
    if "MainPID=0" in after[0] or not after[0]:
        print("not shown: no real login service runs here, so none was seen to stay as it was")
    else:
        print("ok: the real login service is the same process:", *after)


if __name__ == "__main__":
    main()

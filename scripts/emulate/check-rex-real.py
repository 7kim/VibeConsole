# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v9 ticket 22 with a real Rex server and a real zrex (real_codex.py's isolated run: the real binary,
not --emulated; stop the login service first and start it again after). Needs no Rex installed: give
the two programs, e.g. unpacked from their release archives.
Run: REX=/path/rex ZREX=/path/zrex uv run scripts/emulate/check-rex-real.py

VibeConsole starts Rex's server itself, in the run's own HOME. The agent is a stand-in that sends the
status signal (OSC 7501); a stand-in `ptyxis` runs what Go to opens in a terminal of the run's own. A
pad starts the agent and gives it a prompt; Live shows its states; Go to shows its terminal; an Xbox
controller answers its question (v9 ticket 164); after the
server restarts, the shell Rex brought back gets no prompt; 3 Agents reads its screen and closes it.
"""
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
import akai  # noqa: E402
import real_codex  # noqa: E402
from run import hold_enter  # noqa: E402

STANDIN = r'''import base64, os, sys, time, tty
def say(state, **more):
    more = {k: base64.b64encode(v.encode()).decode() if k == "msg" else v for k, v in more.items()}
    pairs = ":".join(["state=" + state, "app=standin"] + [f"{k}={v}" for k, v in more.items()])
    sys.stdout.write(f"\x1b]7501;{pairs}\x1b\\"); sys.stdout.flush()
sys.stdout.write("\x1b[?2004h"); say("idle"); print("stand-in ready", flush=True)
tty.setcbreak(0)
typed = b""
while True:
    typed += os.read(0, 4096)
    if typed.endswith((b"\r", b"\n")) and b"\x1b[201~" in typed:
        print("got:", repr(typed), flush=True)
        text, typed = typed, b""
        say("working", msg="Reading"); time.sleep(2.5)
        if b"ask" in text:
            say("blocked", kind="permission", msg="Apply 3 to add?")
            key = b""
            while key not in (b"\r", b"\n"):
                key = os.read(0, 64); print("key:", repr(key), end="\r\n", flush=True)
        say("done", msg="Said hello")
'''
PTYXIS = r'''#!/usr/bin/env python3
import fcntl, os, pty, struct, sys, termios
pid, fd = pty.fork()
if not pid:
    os.execvp(sys.argv[2], sys.argv[2:])
fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", 30, 100, 0, 0))
with open(LOG, "ab", buffering=0) as log:
    log.write((" ".join(sys.argv[2:]) + "\n").encode())
    try:
        while data := os.read(fd, 4096):
            log.write(data)
    except OSError:
        pass
'''


def main(root):
    home, work = root / "home", root / "work"
    (home / "bin").mkdir(parents=True)
    work.mkdir()
    (root / "standin.py").write_text(STANDIN)
    log = root / "terminal.log"
    clean = "env -u XDG_STATE_HOME -u XDG_DATA_HOME -u XDG_CACHE_HOME"
    wrappers = {"rex": f'#!/bin/sh\necho "$*" >> {root}/rex-calls.log\nexec {clean} {os.environ["REX"]} "$@"\n',
                "zrex": f'#!/bin/sh\nexec {clean} {os.environ["ZREX"]} "$@"\n',
                "ptyxis": PTYXIS.replace("LOG", repr(str(log)))}
    for name, text in wrappers.items():
        (home / "bin" / name).write_text(text)
        (home / "bin" / name).chmod(0o755)
    env = os.environ | {"HOME": str(home), "XDG_RUNTIME_DIR": str(home / "run"), "REX_AUTOSTART": "0"}
    env.pop("XDG_CONFIG_HOME", None)

    def rex(*args):
        return subprocess.run([home / "bin/rex", *args], env=env, capture_output=True, text=True).stdout

    ram = akai.load_programs()[0]
    pads = [real_codex.pad(ram, k) for k in range(2)]
    for pad, prompt in zip(pads, ["hello", "ask"]):
        pad["action"] = f"prompt:{prompt}:tee:enter"
    agents = [{"name": "tee", "launch": f"python3 {root}/standin.py --x 'a b'", "window": "tee", "dir": str(work),
               "octave": 1, "host": "rex"}]
    for name in ("INVOCATION_ID", "REX_SERVER"):
        os.environ.pop(name, None)
    controller = real_codex.gamepad()
    pads += real_codex.silent_buttons(Y="answer")
    r = real_codex.Real(home, agents, pads, {"hello": "Say hello\n$(touch x); second line\n", "ask": "ask me\n"},
                        flag=False, pad=controller)

    def row(word, seconds=10):
        real_codex.until(f"tee {word}\n" + "\n".join(r.screen()),
                         lambda: any("tee" in line and word in line for line in r.screen()), seconds)
        print(f"ok: Live: {word}")

    def press(k, says, seconds=25):
        mark = len(r.data)
        r.midi.pad(k, velocity=60)
        r.wait(says, seconds, since=mark)

    try:
        r.connect()
        r.type("1")
        row("NOT RUNNING")
        press(1, "sent to tee in Rex")
        print("ok: the pad started Rex's server and the agent, and sent the prompt")
        row("WORKING")
        row("FINISHED")
        said = rex("capture", "-s", "vibe-tee", "--trim", "--unwrap")
        assert r"\x1b[200~Say hello\n$(touch x); second line\x1b[201~" in said, said
        assert not list(work.iterdir()), "a prompt ran as a command"
        press(2, "sent to tee in Rex")
        row("DECISION")
        for _ in range(12):  # down to its row
            if any("> ● tee" in line for line in r.screen()):
                break
            r.type("down")
            time.sleep(0.3)
        assert any("> ● tee" in line for line in r.screen())
        r.type("enter")
        real_codex.pick(r, "Go to it")  # v9 ticket 24: Enter offers what to do
        r.wait("Opened tee in a terminal", 10)
        real_codex.until("zrex to show the agent", lambda: log.exists() and b"stand-in ready" in log.read_bytes(), 10)
        assert rex("ls", "--json").count("vibe-tee") == 1, "zrex made a session"
        print("ok: Go to:", log.read_bytes().split(b"\n")[0].decode())

        def keys():
            said = rex("capture", "-s", "vibe-tee", "--trim", "--unwrap")
            return [line for line in said.splitlines() if line.startswith("key:")]

        real_codex.answer(r, controller, keys)
        row("FINISHED")
        press(2, "sent to tee in Rex")
        row("DECISION")
        (home / "bin/zrex").rename(home / "bin/zrex.off")
        real_codex.answer(r, controller, keys, "tee isn't shown: zrex isn't installed")
        print("ok: without zrex it was answered too, and the screen said why it isn't shown")
        (home / "bin/zrex.off").rename(home / "bin/zrex")
        row("FINISHED")

        rex("server", "stop")
        row("NOT RUNNING", 15)
        # The pad starts the server again, which brings the old session back with a shell.
        press(1, "sent to tee in Rex")
        row("FINISHED")
        press(2, "sent to tee in Rex")
        row("DECISION")
        both = [line for line in rex("ls").splitlines() if "vibe-tee" in line]
        assert len(both) == 2 and not list(work.iterdir()), both
        old = rex("ls", "-q", "--short=false").split()[0]
        assert "second line" not in rex("capture", "-s", old, "--trim"), "typed into the shell"
        print("ok: after a server restart, the shell Rex brought back got nothing; a new agent did")

        r.type("3")
        real_codex.pick(r, "tee")
        real_codex.pick(r, "Read its screen")
        r.wait("stand-in ready", 8)
        r.type("esc")
        real_codex.pick(r, "tee")
        real_codex.pick(r, "Close now")
        r.wait("Hold Enter")
        mark = len(r.data)
        hold_enter(r.master)
        r.wait("Closed tee", 10, since=mark)
        assert len([line for line in rex("ls").splitlines() if "vibe-tee" in line]) == 1
        print("ok: 3 Agents read its screen and closed it; the shell beside it stayed")
    except BaseException:
        print("\n".join(r.screen()))
        raise
    finally:
        r.close()
        controller.close()
        rex("server", "stop")
        subprocess.run(["pkill", "-f", f"{home}/bin/ptyxis"])  # zrex would wait for the server


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="vc-rex-", ignore_cleanup_errors=True) as folder:
        main(Path(folder))

# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v9 ticket 20 with a real herdr-core and, when given, the real desktop app on a private X display
(real_codex.py's isolated run: the real binary, not --emulated; stop the login service first and start it
again after). Needs no herdr installed: give the programs, e.g. unpacked from their release archives.
Run: HERDR_CORE=/path/herdr-core [HERDR_APP=/path/herdr-app] uv run scripts/emulate/check-herdr-real.py

VibeConsole starts herdr-core's server itself, in the run's own HOME. The agent is a stand-in that sends the
status signal (OSC 7501); a stand-in `ptyxis` runs what Go to opens in a terminal of the run's own. A pad
starts the agent and gives it a prompt; Live shows its states; Go to shows its terminal; an Xbox controller answers its
question (v9 ticket 164); after the agent is killed, the shell herdr brought back gets no prompt; its hook reports for it, not for another session; 3 Agents reads its screen and closes it.
"""
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
import akai  # noqa: E402
import real_codex  # noqa: E402
from run import hold_enter  # noqa: E402

STANDIN = r'''import json, os, subprocess, sys, time, tty
def say(state, **more):
    pairs = ":".join(["state=" + state, "app=standin"] + [f"{k}={v}" for k, v in more.items()])
    sys.stdout.write(f"\x1b]7501;{pairs}\x1b\\"); sys.stdout.flush()
sys.stdout.write("\x1b[?2004h"); say("idle"); print("stand-in ready", flush=True)
tty.setraw(0)
typed = b""
while True:
    typed += os.read(0, 4096)
    if typed.endswith(b"\r") and b"\x1b[201~" in typed:
        print("got:", repr(typed), end="\r\n", flush=True)
        text, typed = typed, b""
        say("working"); time.sleep(2.5)
        if b"ask" in text:
            say("blocked", kind="permission")
            key = b""
            while key not in (b"\r", b"\n"):
                key = os.read(0, 64); print("key:", repr(key), end="\r\n", flush=True)
        say("done")
        if b"ask" not in text:  # as Claude's own hook does
            event = {"hook_event_name": "Stop", "session_id": "s1", "cwd": os.getcwd()}
            subprocess.run([sys.argv[1], "agent-event", "claude"], input=json.dumps(event).encode(), capture_output=True)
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
    log, calls = root / "terminal.log", root / "app-calls.log"
    clean = "env -u XDG_STATE_HOME -u XDG_DATA_HOME -u XDG_CACHE_HOME -u XDG_CONFIG_HOME"
    app = os.environ.get("HERDR_APP")
    quiet = "DO_NOT_TRACK=1 HERDR_TELEMETRY=0 HERDR_APP_NO_UPDATE=1"
    scripts = {"herdr-core": f'#!/bin/sh\nexec {clean} {os.environ["HERDR_CORE"]} "$@"\n',
               "ptyxis": PTYXIS.replace("LOG", repr(str(log)))}
    if app:
        scripts["herdr-app"] = f'#!/bin/sh\necho "$*" >> {calls}\nexec {clean} {quiet} {app} "$@"\n'
    for name, text in scripts.items():
        (home / "bin" / name).write_text(text)
        (home / "bin" / name).chmod(0o755)
    (home / "bin/claude").symlink_to(Path(sys.executable).resolve())  # a hook looks for its agent by name
    env = {k: v for k, v in os.environ.items() if k not in
           ("XDG_CONFIG_HOME", "WAYLAND_DISPLAY", "DBUS_SESSION_BUS_ADDRESS", "HC_TERMINAL_ID", "HC_SOCKET", "HC_SESSION")}
    env |= {"HOME": str(home), "XDG_RUNTIME_DIR": str(home / "run"), "PATH": f"{home}/bin:{os.environ['PATH']}"}

    def hc(*args):
        return subprocess.run([home / "bin/herdr-core", *args], env=env, capture_output=True, text=True,
                              timeout=20).stdout

    def terminals():
        return json.loads(hc("ls", "--json"))["terminals"]

    ram = akai.load_programs()[0]
    pads = [real_codex.pad(ram, k) for k in range(3)]
    for pad, action in zip(pads, ["prompt:hello:tee:enter", "prompt:ask:tee:enter", "herdr:sidebar"]):
        pad["action"] = action
    agents = [{"name": "tee", "launch": f"{home}/bin/claude {root}/standin.py {real_codex.BINARY} --x 'a b'", "window": "tee", "dir": str(work),
               "octave": 1, "host": "herdr"}]
    for name in ("INVOCATION_ID", "HC_TERMINAL_ID", "HC_SOCKET", "HC_SESSION"):
        os.environ.pop(name, None)
    controller = real_codex.gamepad()
    pads += real_codex.silent_buttons(Y="answer")
    r = real_codex.Real(home, agents, pads, {"hello": "Say hello\n$(touch x); second line\n", "ask": "ask me\n"},
                        flag=False, pad=controller)
    windows = []

    def row(word, seconds=10):
        real_codex.until(f"tee {word}\n" + "\n".join(r.screen()),
                         lambda: any("tee" in line and word in line for line in r.screen()), seconds)
        print(f"ok: Live: {word}")

    def press(k, says, seconds=25):
        mark = len(r.data)
        r.midi.pad(k, velocity=60)
        r.wait(says, seconds, since=mark)

    def go_to(says):
        for _ in range(12):  # down to its row
            if any("> ● tee" in line for line in r.screen()):
                break
            r.type("down")
            time.sleep(0.3)
        mark = len(r.data)
        r.type("enter")
        real_codex.pick(r, "Go to it")  # v9 ticket 24: Enter offers what to do
        r.wait(says, 12, since=mark)

    try:
        r.connect()
        r.type("1")
        row("NOT RUNNING")
        assert not (home / "run/herdr-core").exists(), "asking for a state started herdr's server"
        press(1, "sent to tee in herdr")
        print("ok: the pad started herdr's server and the agent, and sent the prompt")
        row("WORKING")
        row("FINISHED")
        at = terminals()[0]["address"]
        said = hc("read", at)
        assert "Say hello" in said and "second line" in said and not list(work.iterdir()), said
        states = home / "run/vibeconsole"
        real_codex.until("the hook's report", lambda: (states / "agent-tee").exists(), 5)
        assert not list(states.glob("session-*")), "its hook counted as another session"
        print("ok: its hook reports for the agent:", (states / "agent-tee").read_text().strip())
        press(2, "sent to tee in herdr")
        row("DECISION")
        press(1, "answer in herdr")
        assert hc("read", at).count("got:") == 2, "a prompt reached an agent that waits"
        print("ok: a waiting agent gets no prompt")
        go_to("Opened tee in a terminal")
        real_codex.until("the terminal to show the agent",
                         lambda: log.exists() and b"stand-in ready" in log.read_bytes(), 10)
        print("ok: Go to, no window:", log.read_bytes().split(b"\n")[0].decode().split("/")[-1])
        if app:
            screen = subprocess.Popen(["Xvfb", "-displayfd", "1", "-screen", "0", "1200x800x24"], stdout=subprocess.PIPE,
                                      stderr=subprocess.DEVNULL, text=True)
            windows.append(screen)
            display = ":" + screen.stdout.readline().strip()
            windows.append(subprocess.Popen([home / "bin/herdr-app"], env=env | {"DISPLAY": display}, cwd=work,
                                            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL))
            real_codex.until("herdr's window", lambda: subprocess.run(
                [home / "bin/herdr-app", "status"], env=env, capture_output=True).returncode == 0, 20)
            go_to("window shows tee")
            press(3, "Show or hide the sidebar")
            print("ok: with herdr's window open, Go to and a pad's command reach it:",
                  [c for c in calls.read_text().splitlines() if c.startswith("do")][-2:])

        real_codex.answer(r, controller, lambda: [line.strip() for line in hc("read", at).splitlines()
                                                  if line.strip().startswith("key:")])
        row("FINISHED")

        hc("keep", at)
        os.kill(json.loads(hc("get", "--json", at))["pid"], signal.SIGKILL)
        real_codex.until("the shell herdr brings back", lambda: json.loads(hc("get", "--json", at))["argv"][0] != "env"
                         and json.loads(hc("get", "--json", at))["pid"], 15)
        row("NOT RUNNING", 15)
        press(1, "sent to tee in herdr")
        row("FINISHED")
        assert len(terminals()) == 2 and not list(work.iterdir()), terminals()
        assert "second line" not in hc("read", at).split("$")[-1], "typed into the shell"
        print("ok: after a crash, the shell herdr brought back got nothing; a new agent did")

        press(2, "sent to tee in herdr")
        row("DECISION")  # a finished one's row "Close when finished" names Close now too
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
        real_codex.until("only the shell to stay", lambda: [t["address"] for t in terminals()] == [at], 5)
        print("ok: 3 Agents read its screen and closed it; the shell beside it stayed")
    except BaseException:
        print("\n".join(r.screen()))
        raise
    finally:
        r.close()
        controller.close()
        for window in reversed(windows):
            window.terminate()
            window.wait(10)
        hc("server", "stop")
        subprocess.run(["pkill", "-f", f"{home}/bin/ptyxis"])


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="vc-herdr-", ignore_cleanup_errors=True) as folder:
        main(Path(folder))

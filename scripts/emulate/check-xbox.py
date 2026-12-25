# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v7.8 ticket 02: the real binary, run with --emulated, against the emulated Xbox controller.
Run: uv run scripts/emulate/check-xbox.py

Checks: A (built-in default Enter) records Enter in output.log; RT mapped to F2 and pulled
straight to full fires once and lets go on release; Share mapped to F3 fires it once (v7.9
ticket 18: read from the emulator's own event node, KEY_RECORD as xone and xpad send it); a normal run beside the
emulator never lists it; 7 Xbox's Test rumble reaches the emulator with its strength and length
(ticket 79), and so do agent rumbles, short and long (ticket 94), tmux agents' too (ticket 95); Detect drops a controller that leaves mid-test (ticket 97); with the Xbox alone (no
verified MIDI program) View + Menu pauses and resumes it, and A fires after (v7.9 ticket 169); over
Bluetooth, Share's late "… Keyboard" device is found by the look-again and fires once, no reconnect
(v7.9 ticket 281; needs xbox.py's RULE installed, so the desktop never reads its F12). The run sees only the emulator's own event node (bwrap hides the rest).
The emulator refuses to start while a VibeConsole older than ticket 01 runs (see xbox.py).
"""
import contextlib
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from akai import Akai  # noqa: E402
from drive import Drive, check_ended  # noqa: E402
from run import BINARY, Run, describe, expose, hide, mapping, screen, without_bus  # noqa: E402
import turns  # noqa: E402
from turns import clash  # noqa: E402
from xbox import NAME, Xbox, refuse_unless_safe  # noqa: E402

if not shutil.which("bwrap"):
    raise SystemExit("bwrap not found: install it (sudo dnf install bubblewrap); nothing was run.")
REPO = Path(__file__).resolve().parents[2]
GAMEPAD, RT, SHARE = 239, 7, 133  # mappings::GAMEPAD_CONTEXT, gamepad::BUTTONS' RT, gamepad::SHARE


def main():
    refuse_unless_safe()  # before any wait for another check's turn
    left_behind()
    take_turns()
    with tempfile.TemporaryDirectory() as directory, Xbox() as xbox:
        sandbox = hide(xbox.node)
        share = mapping(GAMEPAD, "Xbox Share", "button", 1, SHARE, "F3")
        with Run(directory, [mapping(GAMEPAD, "Xbox RT", "button", 1, RT, "F2"), share], sandbox) as run:
            # v7.8 ticket 72: a controller there at startup says so (gilrs sends no Connected).
            run.read_until(f"Xbox controller ready: {NAME}", 15)
            print("ok: the controller there at startup shows Xbox controller ready")
            run.xbox_ready(xbox)
            assert run.recorded()[:2] == ["key KEY_ENTER down", "key KEY_ENTER up"], run.recorded()
            print("ok: xbox.tap('A') records Enter in output.log")
            xbox.trigger("RT", 1.0)
            run.wait_recorded("key KEY_F2 down")
            for pull in (0.8, 0.6):
                xbox.trigger("RT", pull)
                time.sleep(0.1)
            assert run.recorded().count("key KEY_F2 down") == 1, run.recorded()
            assert "key KEY_F2 up" not in run.recorded(), run.recorded()
            xbox.trigger("RT", 0.0)
            run.wait_recorded("key KEY_F2 up")
            f2 = [line for line in run.recorded() if line.startswith("key KEY_F2 ")]
            assert f2 == ["key KEY_F2 down", "key KEY_F2 up"], f2
            print("ok: RT pulled straight to full fires once and lets go on release")
            xbox.tap("Share")
            run.wait_recorded("key KEY_F3 up")
            f3 = [line for line in run.recorded() if line.startswith("key KEY_F3 ")]
            assert f3 == ["key KEY_F3 down", "key KEY_F3 up"], f3
            print("ok: Share mapped to F3 fires it once (read from the emulator's event node)")
            # The built-in defaults name each button's key (gamepad::default_layout).
            for button, key in [("B", "ESC"), ("X", "BACKSPACE"), ("Y", "TAB")]:
                xbox.tap(button)
                run.wait_recorded(f"key KEY_{key} up")
            for direction in ("up", "down", "left", "right"):
                xbox.dpad(direction)
                time.sleep(0.05)
                xbox.dpad(None)
                run.wait_recorded(f"key KEY_{direction.upper()} up")
            print("ok: B, X, Y and the D-pad fire their built-in keys")
            assert "emulator" not in describe(sandbox).lower()
            print("ok: a normal run beside the emulator ignores it")
    # Detect shows the analog controls and the Xbox button as VibeConsole reads them.
    with tempfile.TemporaryDirectory() as directory, Xbox() as xbox:
        with Run(directory, [], hide(xbox.node), ["detect"]) as detect:
            detect.read_until("Microsoft Xbox One", 15)  # the saved Detect name
            time.sleep(0.5)
            for act, token in [(lambda: xbox.trigger("LT", 0.5), "LT 50%"),
                               (lambda: xbox.trigger("RT", 1.0), "RT 100%"),
                               (lambda: xbox.stick("left", 1.0, 0.0), "Left stick x +1.00 y +0.00"),
                               (lambda: xbox.stick("left", 0.0, 1.0), "Left stick x +0.00 y +1.00"),
                               (lambda: xbox.stick("right", -1.0, 0.0), "Right stick x -1.00"),
                               (lambda: xbox.press("Xbox"), "💡 ON Xbox")]:
                mark = detect.mark()
                act()
                detect.read_until(token, 5, since=mark)
            print("ok: Detect reads LT, RT, both sticks (up is up) and the Xbox button")
    bluetooth()
    layer_button()
    high_fire_point()
    hard_pull()
    test_rumble()
    agent_rumble()
    tmux_agent_rumble()
    detect_follows_the_controller()
    combo_resumes_xbox_alone()


def left_behind():
    """v9 ticket 94: after a run, only a process of that run's own folder counts. One that ends
    within the limit passes, one that stays is named, another check's run is left alone. The
    stand-in is a script called `vibeconsole` that only sleeps."""
    with tempfile.TemporaryDirectory() as directory:
        script = Path(directory) / "vibeconsole"
        script.write_text('#!/bin/sh\nsleep "$3"\n')
        script.chmod(0o755)
        ours, other = f"{directory}/ours", f"{directory}/other"

        def ends(folder, seconds, check=lambda: check_ended(ours)):
            """What `check` fails with while a stand-in for `folder` runs."""
            child = subprocess.Popen([script, "--emulated", folder, str(seconds)], start_new_session=True)
            try:
                deadline = time.monotonic() + 5
                while Path(f"/proc/{child.pid}/comm").read_text() != "vibeconsole\n":
                    assert time.monotonic() < deadline, "the stand-in never started"
                    time.sleep(0.01)
                # An ended child stays a zombie until reaped, which no longer has a command line.
                check()
                return None
            except AssertionError as error:
                assert str(child.pid) in str(error), error
                return str(error)
            finally:
                os.killpg(child.pid, signal.SIGKILL)
                child.wait()

        assert ends(ours, 0.7) is None
        print("ok: a run's process that ends within the limit passes")
        said = ends(ours, 30)
        assert said and ours in said and "parent" in said and "group" in said and "state" in said, said
        print(f"ok: one that stays fails and is named: {said}")
        assert ends(other, 30) is None
        print("ok: another check's emulated run, beside this one, doesn't count")

        def starts():
            assert not clash(akai=False), clash(akai=False)
            why = clash(akai=True)
            assert why and other in why, why
        give_back = turns.take(akai=True)  # v9 ticket 151: no other check's run or Akai meanwhile
        try:
            assert ends(other, 30, starts) is None
            with Akai():
                assert "Akai emulator" in (clash(akai=False) or "")
            assert not clash(akai=False), clash(akai=False)
        finally:
            give_back()
        print("ok: beside another emulated run only an Akai emulator's MIDI port, which both see, stops a start")


def take_turns():
    """v9 ticket 151: an Akai emulator waits for another check's, however that check ends; past the
    limit it fails, naming the process. Runs without an Akai go side by side."""
    @contextlib.contextmanager
    def other(use):
        """Another check that has its turn (it may wait for a real one first, and says so)."""
        code = f"import time, turns, akai; held = {use}; print('has it', flush=True); time.sleep(600)"
        with subprocess.Popen([sys.executable, "-c", code], cwd=Path(__file__).resolve().parent,
                              stdout=subprocess.PIPE, text=True) as child:
            try:
                assert "has it\n" in iter(child.stdout.readline, ""), "the other check never had its turn"
                yield child
            finally:
                child.kill()

    def refused(start, child):
        """`start` gives up after a second, naming `child`."""
        limit, turns.LIMIT = turns.LIMIT, 1
        try:
            start()
        except SystemExit as stop:
            assert f"pid {child.pid} " in str(stop) and "waited 1 s" in str(stop), stop
        else:
            raise AssertionError("started out of turn")
        finally:
            turns.LIMIT = limit

    with other("akai.Akai()") as child:
        refused(Akai, child)
        refused(lambda: turns.take(akai=False), child)
        print("ok: past the limit a run fails, naming the process it waited for")
        threading.Timer(1, child.kill).start()
        with Akai():
            assert child.wait(5) == -signal.SIGKILL
        print("ok: a check killed in its turn doesn't block the next one")
    with other("turns.take(akai=False)") as child:
        turns.take(akai=False)()
        refused(Akai, child)
        print("ok: runs without an Akai go side by side; an Akai emulator waits for them")


def combo_resumes_xbox_alone():
    """v7.9 ticket 169 (ticket 89's one-off run): the Xbox alone, so no MIDI program is
    verified. View + Menu pauses, View + Menu again resumes the Xbox (not refused as an
    "unverified program transition"), and A records Enter after the resume."""
    def combo(xbox):
        xbox.press("View")
        xbox.press("Menu")
        time.sleep(0.15)  # a tap: a two-second hold is the panic hold
        xbox.release("View")
        xbox.release("Menu")

    with tempfile.TemporaryDirectory() as directory, Xbox() as xbox:
        with Run(directory, [], hide(xbox.node)) as run:
            run.read_until("No verified MIDI program", 15)
            run.xbox_ready(xbox)
            print("ok: the Xbox alone runs on an unverified program")
            mark = run.mark()
            combo(xbox)
            run.read_until("Paused (View + Menu)", 5, since=mark)
            print("ok: View + Menu pauses")
            mark = run.mark()
            combo(xbox)
            run.read_until("Running again (View + Menu)", 5, since=mark)
            shown = screen(run.data[mark:])
            assert "unverified program transition" not in shown, shown[-1500:]
            print("ok: View + Menu again resumes: Running again (View + Menu)")
            fires(run, "A after the resume", lambda: xbox.tap("A"), "ENTER")
            print("ok: A records Enter after the resume")


def detect_follows_the_controller():
    """v7.8 ticket 97: Detect's Xbox row follows the controller. The stick test starts, the
    controller leaves halfway: the row goes, the test ends, and nothing is kept (a result is
    kept only under the connection it was measured on)."""
    with Drive(xbox=True, command=["detect"]) as d:
        d.wait("T: move the right stick", 15)
        time.sleep(1)
        d.type("t")
        end, x = time.monotonic() + 1.2, 1.0
        while time.monotonic() < end:
            d.xbox.stick("right", x, 0.0)
            x = -x
            time.sleep(0.01)
        mark = d.mark()
        d.xbox.close()
        d.wait(f"Xbox controller disconnected: {NAME}", 8, since=mark)
        time.sleep(3.5)  # past the test's 3 s
        rows = "\n".join(d.screen())
        row = [r for r in d.screen() if "Microsoft Xbox One" in r and "disconnected" not in r]
        assert not row and "right stick" not in rows, rows  # only the notice names it
        kept = d.run.dir / ".config/vibeconsole/speed-tests.tsv"
        assert not kept.exists() or "Microsoft Xbox One" not in kept.read_text(), kept.read_text()
    print("ok: a controller that leaves mid-test drops its Detect row; nothing is kept")


def tmux_agent_rumble():
    """v7.8 ticket 95: a tmux agent's window answered alive (the run's answers.tsv: the
    recorder prints that call's fixed answer and still runs nothing) keeps its needs-decision
    state and rumbles short; answered gone, its state goes back to idle, as a normal run's."""
    tuning = {"rumble": True, "rumble_strength": "light", "rumble_ms": 200}
    with Drive(xbox=True, tuning=tuning) as d:
        d.run.xbox_ready(d.xbox)
        # v7.9 ticket 246: since ticket 201 the window is found by its id first, then its panes.
        windows = json.dumps(["tmux", "list-windows", "-t", "=vibe", "-F", "#{window_id}\t#{window_name}"])
        alive = json.dumps(["tmux", "list-panes", "-t", "@1", "-F", "#{pane_dead}"])
        answers = d.run.dir / "answers.tsv"
        answers.write_text(f"{windows}\t@1\tclaude\n{alive}\t0\n")
        env = without_bus(HOME=str(d.run.dir), XDG_RUNTIME_DIR=str(d.run.dir / "run"))
        subprocess.run([BINARY, "agent-status", "claude", "needs-decision"], env=env, check=True)
        assert rumbles(d, 1)[0][:2] == (20_000, 0) and abs(rumbles(d, 1)[0][2] - 200) <= 60, rumbles(d, 1)
        state = d.run.dir / "run/vibeconsole/agent-claude"
        time.sleep(2.5)  # a few status refreshes
        assert state.read_text() == "needs-decision\n", state.read_text()
        assert alive in d.recorded("tools.log"), d.recorded("tools.log")[-5:]
        print(f"ok: a tmux agent answered alive stays needs-decision and rumbled {rumbles(d, 1)[0]}")
        answers.write_text("")
        deadline = time.monotonic() + 5
        while state.read_text() != "idle\n":
            assert time.monotonic() < deadline, state.read_text()
            time.sleep(0.1)
        assert len(rumbles(d, 1)) == 1, d.recorded()
        print("ok: answered gone, it goes back to idle without another rumble")


def fires(run, what, action, key):
    """`action` sends exactly one `key` down and up, counted from before it (ticket 177): it
    waits for that key's up after the action, then `keys_during`'s settle catches any extra."""
    def act():
        start = len(run.recorded())
        action()
        deadline = time.monotonic() + 5
        while f"key KEY_{key} up" not in run.recorded()[start:] and time.monotonic() < deadline:
            time.sleep(0.05)
    sent = run.keys_during(act)
    if sent != [f"key KEY_{key} down", f"key KEY_{key} up"]:
        raise AssertionError(f"{what} sent {sent or 'nothing'}, not {key}")


def rumbles(d, count, seconds=5):
    """The first `count` rumbles the emulator logged, as (strong, weak, ms)."""
    deadline = time.monotonic() + seconds
    while len(played := [line.split() for line in d.recorded() if line.startswith("rumble ")]) < count:
        assert time.monotonic() < deadline, d.recorded()
        time.sleep(0.05)
    return [(int(p[2]), int(p[4]), int(p[5])) for p in played]


def agent_rumble():
    """v7.8 ticket 94: with rumble for agents on (light, 200 ms) and finished set to rumble
    long, an agent newly needing a decision rumbles short (200 ms) and one newly finished long
    (600 ms). Each state comes from the hook command an agent outside VibeConsole's tmux runs,
    pointed at the run's own folder (--emulated keeps its states there). Tmux agents: see
    tmux_agent_rumble."""
    lights = json.loads((REPO / "core/defaults/lights.json").read_text())
    lights["xbox"]["states"]["finished"]["rumble"] = "long"
    lights["other"]["on"] = True  # light every folder, not only listed ones
    tuning = {"rumble": True, "rumble_strength": "light", "rumble_ms": 200}
    with Drive(xbox=True, tuning=tuning, files={"lights.json": lights}) as d:
        d.run.xbox_ready(d.xbox)
        env = without_bus(HOME=str(d.run.dir), XDG_RUNTIME_DIR=str(d.run.dir / "run"))
        env.pop("VIBECONSOLE_AGENT", None)
        # v7.9 ticket 49: as installed hooks report now: the event's JSON into agent-event.
        for count, (session, event, state, ms) in enumerate([("one", "PreToolUse", "needs-decision", 200),
                                                             ("two", "Stop", "finished", 600)], 1):
            hook = json.dumps({"hook_event_name": event, "session_id": session, "cwd": f"/srv/{session}"})
            subprocess.run([BINARY, "agent-event", "claude"], input=hook, text=True, env=env, check=True)
            strong, weak, length = rumbles(d, count)[-1]
            assert (strong, weak) == (20_000, 0) and abs(length - ms) <= 60, (session, state, rumbles(d, count))
            print(f"ok: an agent newly {state} rumbled {strong} for {length} ms (set: {ms} ms)")
        time.sleep(1.5)
        assert len(rumbles(d, 2)) == 2, d.recorded()  # a state that stays rumbles once
        print("ok: a state that stays doesn't rumble again")


def test_rumble():
    """v7.8 ticket 79: 7 Xbox's Test rumble, as developer test 24 sets it (light 200 ms, then
    strong 1000 ms), plays that strength and length on the emulator. Length is measured from the
    first play to the last on gilrs's 50 ms ticks, so it may be one tick off."""
    for word, magnitude, ms in [("light", 20_000, 200), ("strong", 65_535, 1000)]:
        with Drive(xbox=True, tuning={"rumble_strength": word, "rumble_ms": ms}) as d:
            d.run.xbox_ready(d.xbox)
            d.type("7")
            d.wait(f"Rumble strength: {word}")
            d.wait(f"Rumble length: {ms} ms")
            d.pick("Test rumble")
            d.wait(f"Rumble sent: {word}, {ms} ms")
            deadline = time.monotonic() + ms / 1000 + 3
            while not (played := [line for line in d.recorded() if line.startswith("rumble ")]):
                assert time.monotonic() < deadline, d.recorded()
                time.sleep(0.05)
            time.sleep(0.5)
            played = [line.split() for line in d.recorded() if line.startswith("rumble ")]
            assert len(played) == 1, played
            _, _, strong, _, weak, length, _ = played[0]
            assert (int(strong), int(weak)) == (magnitude, 0), played
            assert abs(int(length) - ms) <= 60, played
            print(f"ok: Test rumble at {word}, {ms} ms played: {' '.join(played[0])}")


def high_fire_point():
    """v7.8 ticket 53: with RT's fire point at 90% (hard point 91, the default above it), a
    pull to 80% sends nothing; full travel sends one key-down, rest one key-up."""
    rt = mapping(GAMEPAD, "Xbox RT", "button", 1, RT, "F2")
    with tempfile.TemporaryDirectory() as directory, Xbox() as xbox:
        with Run(directory, [rt], hide(xbox.node), tuning={"trigger": 90, "hard_point": 91}) as run:
            run.xbox_ready(xbox)
            f2 = lambda: [line for line in run.recorded() if line.startswith("key KEY_F2 ")]
            run.no_keys_during(lambda: xbox.trigger("RT", 0.8), 1, "RT pulled to 80%")
            xbox.trigger("RT", 1.0)
            run.wait_recorded("key KEY_F2 down")
            xbox.trigger("RT", 0.0)
            run.wait_recorded("key KEY_F2 up")
            time.sleep(0.3)
            assert f2() == ["key KEY_F2 down", "key KEY_F2 up"], f2()
    print("ok: with RT firing at 90%, 80% sends nothing; full sends one down, rest one up")


def hard_pull():
    """v9 ticket 118: after a quiet second the kernel stamps the first report with an older
    rumble write's time; a quick full pull is still a hard one. The replay's own mappings: RT
    F6, RT hard F7."""
    mappings = json.loads((REPO / "testdata/replay/triggers-and-sticks/mappings.json").read_text())
    with tempfile.TemporaryDirectory() as directory, Xbox() as xbox:
        with Run(directory, [], hide(xbox.node), files={"mappings.json": mappings}) as run:
            run.xbox_ready(xbox)

            def pull():
                time.sleep(1)
                xbox.trigger("RT", 0.5)
                time.sleep(0.02)
                xbox.trigger("RT", 1.0)
                time.sleep(0.2)
                xbox.trigger("RT", 0.0)
            for _ in range(3):
                keys = run.keys_during(pull)
                assert keys == ["key KEY_F7 down", "key KEY_F7 up"], keys
    print("ok: a quick full RT pull after a quiet second fires the hard press, three times")


def layer_button():
    """v7.8 ticket 23: with RB as the layer 2 button, LB fires its own mapping, RB held gives
    A its layer 2 mapping, and let go A does its default again. v7.9 ticket 11: Y is the layer
    3 button: Y held gives A its layer 3 mapping; RB pressed meanwhile changes nothing (the
    first held wins), and once Y is let go, RB still held does nothing: A does its default."""
    LB, RB, Y, A, LAYER_2, LAYER_3 = 4, 5, 3, 0, 238, 223  # BUTTONS indexes; xbox_context(1, 2|3)
    rows = [mapping(GAMEPAD, "Xbox LB", "button", 1, LB, "F3"), mapping(LAYER_2, "Xbox A", "button", 1, A, "F4"),
            mapping(LAYER_3, "Xbox A", "button", 1, A, "F5")]
    with tempfile.TemporaryDirectory() as directory, Xbox() as xbox:
        with Run(directory, rows, hide(xbox.node), tuning={"layer_buttons": ["RB", "Y"]}) as run:
            run.xbox_ready(xbox)
            def held(*buttons, release=()):
                """Press `buttons`, let go of `release`, then tap A: one step's action."""
                def act():
                    for button in buttons:
                        xbox.press(button)
                    for button in release:
                        xbox.release(button)
                    time.sleep(0.2)
                    xbox.tap("A")
                return act
            # ticket 177: each step's keys, counted from before it, exactly one key down and up.
            fires(run, "LB", lambda: xbox.tap("LB"), "F3")
            fires(run, "RB + A", held("RB"), "F4")
            fires(run, "A after RB is let go", held(release=["RB"]), "ENTER")
            fires(run, "Y + A", held("Y"), "F5")
            fires(run, "Y + RB + A", held("RB"), "F5")
            fires(run, "A after Y is let go, RB still held", held(release=["Y"]), "ENTER")
            run.no_keys_during(lambda: xbox.release("RB"), what="letting go of RB")
    print("ok: RB layer 2 and Y layer 3; the first held layer button wins; let go, layer 1")


def bluetooth():
    """v7.8 ticket 04: the same controller over Bluetooth under xpadneo (its ids pick SDL's
    "Xbox One Elite 2" line in gilrs): Detect reads LT, RT and the right stick, and a mapping
    on RT fires."""
    with tempfile.TemporaryDirectory() as directory, Xbox("bluetooth") as xbox:
        with Run(directory, [], hide(xbox.node), ["detect"]) as detect:
            detect.read_until("Xbox One Elite 2", 15)
            time.sleep(0.5)
            for act, token in [(lambda: xbox.trigger("LT", 0.5), "LT 50%"),
                               (lambda: xbox.trigger("RT", 1.0), "RT 100%"),
                               (lambda: xbox.stick("right", -1.0, 0.0), "Right stick x -1.00"),
                               (lambda: xbox.stick("right", 0.0, 1.0), "Right stick x +0.00 y +1.00")]:
                mark = detect.mark()
                act()
                detect.read_until(token, 5, since=mark)
    print("ok: over Bluetooth (xpadneo's ids) Detect reads LT, RT and the right stick")
    with tempfile.TemporaryDirectory() as directory, Xbox("bluetooth") as xbox:
        with Run(directory, [mapping(GAMEPAD, "Xbox RT", "button", 1, RT, "F2")], hide(xbox.node)) as run:
            run.xbox_ready(xbox)
            for pull in (0.1, 0.5, 0.8, 1.0, 0.6):
                xbox.trigger("RT", pull)
                time.sleep(0.1)
            xbox.trigger("RT", 0.0)
            run.wait_recorded("key KEY_F2 up")
            assert run.recorded().count("key KEY_F2 down") == 1, run.recorded()
    print("ok: over Bluetooth a mapping on RT fires once and lets go on release")
    late_share()


def late_share():
    """v7.9 ticket 281: over Bluetooth xpadneo's "… Keyboard" device (Share, KEY_F12) can appear
    a moment after the controller. The run starts with the controller alone; the Keyboard device
    appears 3 s later; VibeConsole's look-again (ticket 247: every 2 s while none is found) finds
    it, and Share mapped to F3 fires once, with no reconnect. The device is made only once udev
    marks it LIBINPUT_IGNORE_DEVICE (xbox.py), so the desktop never reads its F12."""
    with tempfile.TemporaryDirectory() as directory, tempfile.TemporaryDirectory() as late:
        share = mapping(GAMEPAD, "Xbox Share", "button", 1, SHARE, "F3")
        with Xbox("bluetooth", share_after=3, on_share=lambda node: expose(late, node)) as xbox:
            with Run(directory, [share], hide(xbox.node, late=late)) as run:
                run.xbox_ready(xbox)
                xbox.start_share()  # after the run read the controller: only the look-again finds it
                node = xbox.wait_share()
                sys_dir = Path("/sys/class/input") / node.name / "device"
                ids = tuple((sys_dir / f"id/{part}").read_text().strip() for part in ("bustype", "vendor", "product"))
                assert ids == ("0005", "045e", "028e"), ids
                assert (sys_dir / "name").read_text().strip() == "VibeConsole emulator · Xbox Controller Keyboard"
                print(f"ok: the Share device ({node.name}, Bluetooth ids, F12) appeared after the controller")
                mark = run.mark()
                deadline = time.monotonic() + 8  # the look-again runs every 2 s
                while "key KEY_F3 up" not in run.recorded():
                    assert time.monotonic() < deadline, ("Share never fired", run.recorded())
                    xbox.tap("Share")
                    time.sleep(1)
                time.sleep(0.5)
                f3 = [line for line in run.recorded() if line.startswith("key KEY_F3 ")]
                assert f3 == ["key KEY_F3 down", "key KEY_F3 up"], f3
                shown = " ".join(screen(run.data[mark:]).split())
                for notice in ("Xbox controller connected", "Xbox controller disconnected"):
                    assert notice not in shown, (notice, shown[-1500:])
                print("ok: Share over Bluetooth fires F3 once after its late device appears, no reconnect")
        assert not node.exists(), f"{node} still there after close"
    print("ok: the Share device goes with the emulator")


if __name__ == "__main__":
    main()

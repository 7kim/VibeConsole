# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v9 ticket 123: the real binary, made to crash, lets go of a held Shift and gives the Akai its
octave and tempo back. Run: uv run scripts/emulate/check-crash.py

A `crash` file in the emulated run's folder, holding `session`, `worker` or `lights`, makes the
session panic, a new thread beside it, or (ticket 132) the worker that writes the Akai's octave and
tempo; only `--emulated` reads it. In drive.py's sandbox: no login service, no real config, no
journal, so the run's journal lines are read from journal.log beside output.log.
Ticket 131: an Akai that stops answering is waited for only after the key is up, not for long,
and the crash line then doesn't say its lights are restored.
"""
from pathlib import Path
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from akai import load_programs  # noqa: E402
from drive import Drive  # noqa: E402
from run import mapping  # noqa: E402

OCTAVE, TEMPO = 0x13, slice(0x1B, 0x1D)  # in the program's payload, as VibeConsole reads it
IDLE = {"octave": 2, "tempo": 90, "arp": True}


def crash(thread, silent=False):
    ram = load_programs()[1]
    pad = mapping(0, "Bank A Pad 1", "note", ram[0x10] + 1, ram[0x24], "Shift")
    with Drive(akai=True, mappings=[pad], devices={"idle": IDLE}) as d:
        akai, run = d.akai, d.run
        before = bytes(akai.ram)
        d.wait("Pads fire on their next press", 15)
        deadline = time.monotonic() + 10
        while akai.ram[OCTAVE] == before[OCTAVE] or akai.ram[TEMPO] == before[TEMPO]:
            assert time.monotonic() < deadline, "the run never changed the octave and tempo"
            time.sleep(0.05)
        akai.pad_down(1)
        d.wait_recorded("key KEY_LEFTSHIFT down")
        assert d.recorded() == ["key KEY_LEFTSHIFT down"], d.recorded()
        mark = d.mark()
        if silent:
            akai._answer = lambda frame: None
        # Whole at once: the run never reads a half-written word.
        (run.dir / "crash.new").write_text(thread)
        (run.dir / "crash.new").rename(run.dir / "crash")
        d.wait_recorded("key KEY_LEFTSHIFT up", 1)  # sooner than the Akai's 2 s are up
        if silent:
            assert run.child.poll() is None, "the run ended before it could wait for the Akai"
        code = run.child.wait(timeout=10)
        assert code == 1, code
        d.wait('Error: "crash: ', since=mark)
        assert d.recorded() == ["key KEY_LEFTSHIFT down", "key KEY_LEFTSHIFT up"], d.recorded()
        assert silent or bytes(akai.ram) == before, "the Akai isn't as it was"
        lights = "the Akai's lights aren't confirmed: " if silent else "the Akai's lights restored and read back"
        [line] = [l for l in d.recorded("journal.log") if l.startswith("Crash: ")]
        for part in (" | mode: running | ", "last event: ", "Pad 1", "held keys released, " + lights):
            assert part in line, (part, line)
        name = {"session": "main", "worker": "unnamed", "lights": "akai-lights"}[thread]
        assert f"(thread {name})" in line, line
    print(f"ok: a {thread} crash let go of Shift; {'a silent' if silent else 'the'} Akai: {line}")


if __name__ == "__main__":
    crash("session")
    crash("worker")
    crash("lights")
    crash("session", silent=True)

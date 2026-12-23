# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v9 ticket 09 (v7.10 enhancement 3): how long a press takes to become a key, emulated.
Run: mise run press-times [RUNS] [PRESSES]    (about 25 s a run)

The release build runs with the emulated Akai and Xbox. The time starts just before the
emulator sends the press and ends when output.log, where an emulated run writes its keys, holds
the key's down line. A pad and an Xbox button take turns, both plain holds (no tap, double-tap
or risky wait). A press with no key, or with more than one, fails the run: it can't pass for a
fast one. Results are emulated; real controllers add their own time.
"""
import os
from pathlib import Path
import platform
import random
import statistics
import sys
import time

ROOT = Path(__file__).resolve().parents[2]
os.environ.setdefault("VIBECONSOLE_BINARY", str(ROOT / "target/release/vibeconsole"))
sys.path.insert(0, str(Path(__file__).resolve().parent))
from drive import Drive  # noqa: E402
from run import mapping  # noqa: E402

XBOX_PROGRAM_1 = 239


def percentile(times, part):
    """The smallest time that at least `part` of the presses did not exceed (nearest rank)."""
    return sorted(times)[max(0, -int(-len(times) * part // 1) - 1)]


def one_run(presses):
    ms = {"Akai pad": [], "Xbox button": []}
    pads = [mapping(0, "Bank A Pad 1", "note", 2, 5, "F1"), mapping(XBOX_PROGRAM_1, "Xbox X", "button", 1, 2, "F2")]
    with Drive(akai=True, xbox=True, mappings=pads) as d:
        d.wait("Pads fire on their next press", 15)
        d.run.xbox_ready(d.xbox)
        time.sleep(1)
        with open(Path(d.folder) / "output.log") as log:
            log.seek(0, os.SEEK_END)

            def until(line, act):
                started = time.perf_counter_ns()
                act()
                got = ""
                while not got.endswith("\n"):  # the line and its end are two writes
                    if time.perf_counter_ns() - started > 1e9:
                        raise SystemExit(f"no {line!r} within a second: a press was lost")
                    time.sleep(0.00005)
                    got += log.readline()
                took = (time.perf_counter_ns() - started) / 1e6
                assert got == line + "\n", f"wanted {line!r}, got {got!r}"
                return took

            for _ in range(presses):
                for name, key, down, up in (
                    ("Akai pad", "KEY_F1", lambda: d.akai.pad_down(1), lambda: d.akai.pad_up(1)),
                    ("Xbox button", "KEY_F2", lambda: d.xbox.press("X"), lambda: d.xbox.release("X")),
                ):
                    # A random wait, so presses land anywhere in the session's loop.
                    time.sleep(random.uniform(0.004, 0.02))
                    ms[name].append(until(f"key {key} down", down))
                    time.sleep(random.uniform(0.004, 0.02))
                    until(f"key {key} up", up)
            time.sleep(0.2)
            assert log.read() == "", "a key nobody pressed"
    return ms


def show(run, name, times):
    print(f"{run:<5} {name:<12} {statistics.median(times):8.2f} {percentile(times, 0.99):8.2f} {max(times):8.2f}", flush=True)


def main():
    runs, presses = (int(a) for a in (sys.argv[1:] + ["2", "500"][len(sys.argv) - 1:])[:2])
    print(f"emulated · release build · {presses} presses each per run · {platform.release()} · {os.cpu_count()} CPUs")
    print(f"{'':>5} {'':<12} {'median':>8} {'p99':>8} {'max':>8}  ms")
    every = {}
    for run in range(1, runs + 1):
        for name, times in one_run(presses).items():
            every.setdefault(name, []).append(times)
            show(f"run {run}", name, times)
    for name, parts in every.items():
        show("all", name, sum(parts, []))


assert [percentile(range(1, 501), p) for p in (0.5, 0.99, 1)] == [250, 495, 500]
if __name__ == "__main__":
    main()

"""Emulated runs take turns (v9 ticket 151). Standard library only.

An Akai emulator is a MIDI port every emulated run sees, so it is alone: it waits until no other
check's run or Akai emulator is left, and they wait for it. Runs without one go side by side.
`Akai()` and `Run()` take the turn themselves; no check does.

The turn is a lock (flock) on one file for every check of this user: the kernel drops it when its
holder ends, however it ends. `clash` also sees what holds no lock: a killed check's run on its way
out, or one started by hand."""
import fcntl
import os
from pathlib import Path
import time

from xbox import vibeconsoles

AKAI = "VibeConsole emulator · MPK mini 3"
LIMIT = 300  # seconds; the longest checks hold one turn for about a minute
_held = []  # this process's turn: [the locked file, with an Akai, how many use it]


def emulated_left(folder=None):
    """The `vibeconsole --emulated` processes still running, each described; with `folder`, only
    that run's (another check, an agent's say, may run its own beside it: v9 ticket 94)."""
    left = []
    for pid, _, of in vibeconsoles():
        if of is None or folder not in (None, of):
            continue
        try:  # the fields after the name, which may hold spaces: state, parent, group, session
            state, parent, group, session = Path(f"/proc/{pid}/stat").read_text().rpartition(") ")[2].split()[:4]
        except (FileNotFoundError, ProcessLookupError):
            continue  # ended meanwhile
        left.append(f"pid {pid} (parent {parent}, group {group}, session {session}, state {state}) --emulated {of}")
    return left


def clash(akai):
    """Why a run (with an Akai emulator of its own: `akai`) can't start beside what runs now;
    None when it can. An Akai emulator is a MIDI port every emulated run sees, and two of them
    leave none chosen; an Xbox emulator is seen only by its own run (`hide`)."""
    if akai and (left := emulated_left()):
        return f"another emulated run would see this one's Akai: {'; '.join(left)}"
    clients = Path("/proc/asound/seq/clients")
    if clients.exists() and AKAI in clients.read_text():
        return f"another check's Akai emulator is running ({AKAI}): this run would read it"
    return None


def _holders(file):
    """The processes that hold the lock on `file`, each described."""
    inode, found = str(os.fstat(file.fileno()).st_ino), []
    for line in Path("/proc/locks").read_text().splitlines():
        _, kind, _, _, pid, place = line.split()[:6]  # "1: FLOCK ADVISORY WRITE 4711 00:3b:98 0 EOF"
        if kind == "FLOCK" and place.rpartition(":")[2] == inode:
            try:
                command = Path(f"/proc/{pid}/cmdline").read_bytes().decode(errors="replace").replace("\0", " ")
            except (FileNotFoundError, ProcessLookupError):
                continue  # ended meanwhile
            found.append(f"pid {pid} ({' '.join(command.split())[:200] or 'ending'})")
    return found


def _wait(akai):
    """The locked file, once nothing clashes; past LIMIT, fail naming what is in the way."""
    file = open(Path(os.environ.get("XDG_RUNTIME_DIR", f"/run/user/{os.getuid()}")) / "vibeconsole-emulators.lock", "a")
    started = said = time.monotonic()
    locked = False
    while True:
        if not locked:
            try:
                fcntl.flock(file, (fcntl.LOCK_EX if akai else fcntl.LOCK_SH) | fcntl.LOCK_NB)
                locked = True
            except BlockingIOError:
                pass
        why = clash(akai)
        if locked and not why:
            if said != started:
                print(f"waited {time.monotonic() - started:.0f} s for its turn", flush=True)
            return file
        if not locked:
            why = f"{why or 'another check has its turn'}; the turn is held by {'; '.join(_holders(file)) or 'a check just ending'}"
        now = time.monotonic()
        if now - started > LIMIT:
            file.close()
            raise SystemExit(f"{why}; waited {LIMIT} s for it, and nothing was started")
        if said == started and now - started > 1:  # not for one just on its way out
            said = now
            print(f"waiting up to {LIMIT} s for another check: {why}", flush=True)
        time.sleep(0.05)


def take(akai):
    """Wait for this process's turn (`akai`: to make an Akai emulator); returns what gives it back.
    A run beside its own check's Akai emulator shares that turn."""
    if _held:
        assert _held[1] or not akai, "make the Akai emulator before the run that reads it"
        _held[2] += 1
    else:
        _held[:] = [_wait(akai), akai, 1]
    given = False

    def give_back():
        nonlocal given
        if given:  # a check may close its Akai before the end does
            return
        given = True
        _held[2] -= 1
        if not _held[2]:
            _held[0].close()
            _held.clear()
    return give_back

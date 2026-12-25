"""The program a terminal or emulator check runs (v9 ticket 151). Standard library only."""
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
_folder = None  # kept until this process ends; removed then


def program():
    """The debug build just made, as this check's own copy, so a `cargo test` beside it can't swap
    the program under it. Its --version line prints first. The copy goes when the check ends, also
    on a failure, Ctrl+C, SIGTERM or a closed terminal. VIBECONSOLE_BINARY names another build instead (v7.9 ticket
    307), used where it is."""
    global _folder
    if chosen := os.environ.get("VIBECONSOLE_BINARY"):
        binary = Path(chosen).resolve()  # Path("./x") alone would be looked up on PATH
        subprocess.run([binary, "--version"], check=True)
        return binary
    for number in (signal.SIGTERM, signal.SIGHUP):  # without a handler nothing is cleaned up
        if signal.getsignal(number) != signal.SIG_IGN:  # nohup
            signal.signal(number, lambda number, _: sys.exit(128 + number))
    # Beside the build, not in /tmp: 230 MB would be memory there, and here it can share the disk's.
    target = ROOT / os.environ.get("CARGO_TARGET_DIR", "target")
    target.mkdir(parents=True, exist_ok=True)
    _folder = tempfile.TemporaryDirectory(prefix="vibeconsole-check-", dir=target)
    copy = Path(_folder.name) / "vibeconsole"  # the name process checks look for
    if subprocess.run([ROOT / "scripts/build-debug.sh", copy]).returncode:
        raise SystemExit("build: scripts/build-debug.sh failed (its error is above); nothing started")
    return copy
